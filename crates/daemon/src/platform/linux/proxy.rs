//! Transparent HTTPS/HTTP filter (Linux).
//!
//! nftables redirects user web traffic (TCP 443/80) to these listeners,
//! which find the original destination with `SO_ORIGINAL_DST`. The site name
//! is read by [`crate::webfilter`]. Nothing is decrypted. Blocked
//! connections are closed (HTTPS) or answered with a small block page
//! (HTTP); everything else is connected to the original destination and
//! relayed. Plain HTTP is checked request by request. The site name must
//! lead to the destination (see [`sites`]), and connections are closed when
//! their site gets blocked.
//!
//! The filter fails closed: a connection that doesn't name its site (TLS
//! without SNI, e.g. to a bare IP address), a request it can't read, and
//! connections beyond its limit (also per user, see [`owner`]) are refused,
//! never passed on unchecked.

mod lookup;
mod owner;
mod reactor;
mod sites;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
#[cfg(test)]
use std::io::{Read, Write};
use std::mem::MaybeUninit;
#[cfg(test)]
use std::net::{IpAddr, Shutdown};
use std::net::{
    Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, TcpListener, TcpStream,
};
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
#[cfg(test)]
use std::sync::mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use deepwork_core::doh::is_doh_host;

use self::lookup::LookupPool;
use self::reactor::EventFd;
use self::sites::{Names, is_name};
use super::netfilter::FilterPorts;
use crate::platform::{AttributedBlockedWebsiteCounts, BlockedWebsiteCounts};
#[cfg(test)]
use crate::webfilter::HttpGate;
use crate::webfilter::{BlockMeta, SiteBlockEvent, Sites, WebRules, matched_domain};

/// Mark set on the proxy's own outgoing connections so the firewall never
/// redirects them back to the proxy.
pub const MARK: u32 = 0x4457;

/// Time a client gets to say which site it wants.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// A connection with no traffic either way for this long is closed.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// Website traffic inactivity timeout before daily usage metering pauses.
pub const USAGE_INACTIVITY_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// Minimum interval between metered-activity touches from a single relayed connection.
const METER_TOUCH_INTERVAL_MS: u64 = 1_000;
/// Per-domain cooldown between emitted blocked-site refusal events.
const REFUSAL_COOLDOWN: Duration = Duration::from_secs(30);
/// Maximum buffered refusal events waiting for the daemon loop to drain.
const MAX_REFUSAL_EVENTS: usize = 64;
/// Upper bound on tracked per-domain cooldown timestamps.
const MAX_COOLDOWN_ENTRIES: usize = 512;
/// Upper bound on distinct `(domain, block_id)` entries tracked per tick before
/// excess refusals are aggregated into `overflow` (aligned with
/// `state::MAX_STATS_WEBSITES_PER_DAY`).
const MAX_BLOCKED_COUNT_DOMAINS: usize = crate::state::MAX_STATS_WEBSITES_PER_DAY;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Tls,
    Http,
}

#[derive(Debug, Clone, PartialEq)]
struct HostMatch {
    rule: String,
    meta: Option<BlockMeta>,
}

#[derive(Default)]
struct BlockedState {
    rules: WebRules,
    meta: HashMap<String, BlockMeta>,
}

impl BlockedState {
    fn is_active(&self) -> bool {
        self.rules.is_active()
    }

    fn match_host(&self, host: &str) -> Option<HostMatch> {
        if let Some(rule) = matched_domain(host, &self.rules.blocked) {
            return Some(HostMatch {
                rule: rule.to_string(),
                meta: self.meta.get(rule).cloned(),
            });
        }
        let mut excluding_ids: Vec<&str> = Vec::new();
        let mut merged_meta: Option<BlockMeta> = None;
        for allow in &self.rules.allowlists {
            if matched_domain(host, &allow.domains).is_none() {
                excluding_ids.push(allow.id.as_str());
                match &mut merged_meta {
                    Some(existing) => existing.merge(&allow.meta),
                    None => merged_meta = Some(allow.meta.clone()),
                }
            }
        }
        if excluding_ids.is_empty() {
            return None;
        }
        excluding_ids.sort_unstable();
        excluding_ids.dedup();
        Some(HostMatch {
            rule: format!("allowlist:{}", excluding_ids.join(",")),
            meta: merged_meta,
        })
    }
}

impl Sites for BlockedState {
    fn blocked(&self, host: &str) -> bool {
        self.rules.is_blocked(host)
    }
}

struct RefusalTracker {
    cooldown: Duration,
    last_emitted: HashMap<String, Instant>,
    queue: VecDeque<SiteBlockEvent>,
}

impl RefusalTracker {
    fn new(cooldown: Duration) -> Self {
        Self {
            cooldown,
            last_emitted: HashMap::new(),
            queue: VecDeque::new(),
        }
    }

    fn record_at(&mut self, now: Instant, key: &str, host: &str, meta: Option<BlockMeta>) {
        if let Some(&last) = self.last_emitted.get(key)
            && now.saturating_duration_since(last) < self.cooldown
        {
            return;
        }
        if self.last_emitted.len() >= MAX_COOLDOWN_ENTRIES {
            self.last_emitted
                .retain(|_, t| now.saturating_duration_since(*t) < self.cooldown);
            if self.last_emitted.len() >= MAX_COOLDOWN_ENTRIES
                && let Some(oldest_key) = self
                    .last_emitted
                    .iter()
                    .min_by_key(|(_, t)| *t)
                    .map(|(k, _)| k.clone())
            {
                self.last_emitted.remove(&oldest_key);
            }
        }
        self.last_emitted.insert(key.to_string(), now);
        let normalized_host = host.trim_end_matches('.').to_ascii_lowercase();
        self.queue.push_back(SiteBlockEvent {
            host: normalized_host,
            meta,
        });
        while self.queue.len() > MAX_REFUSAL_EVENTS {
            self.queue.pop_front();
        }
    }

    fn drain(&mut self) -> Vec<SiteBlockEvent> {
        self.queue.drain(..).collect()
    }
}

struct Shared {
    blocked: RwLock<Arc<BlockedState>>,
    /// Block id -> website rules being metered (observed without blocking).
    metered: RwLock<Arc<HashMap<String, WebRules>>>,
    /// Block id -> last time active traffic was observed for that block's websites.
    metered_activity: Mutex<HashMap<String, Instant>>,
    refused: AtomicU64,
    refusals: Mutex<RefusalTracker>,
    /// Per-`(domain, block_id)` counts of matched blocklist refusals since the last drain,
    /// bounded to [`MAX_BLOCKED_COUNT_DOMAINS`] entries with excess counts in `overflow`.
    blocked_counts: Mutex<AttributedBlockedWebsiteCounts>,
    /// Our own listening ports (connections to them aren't relayed).
    ports: Vec<u16>,
    /// Connections being handled, and how many may be: in all, and per user
    /// ([`Shared::per_user`]).
    slots: Mutex<Slots>,
    max: usize,
    busy_warned: AtomicBool,
    names: Names,
    /// Monotonic generation bumped on every [`Proxy::set_blocked`] update.
    blocked_gen: AtomicU64,
    /// Registered reactor `eventfd` handles woken on rule updates and shutdown.
    reactors: Mutex<Vec<Arc<EventFd>>>,
    /// Shared blocking lookup pool (shut down when [`Shared`] is dropped).
    lookup: Mutex<Option<Arc<LookupPool>>>,
    /// Set to `true` when the proxy is shutting down.
    shutdown: AtomicBool,
    /// Number of currently active relayed connections across all reactors.
    active_relays: AtomicUsize,
}

#[derive(Default)]
struct Slots {
    total: usize,
    per_user: HashMap<u32, usize>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Shared {
    fn new(ports: Vec<u16>, max: usize) -> Shared {
        Self::with_cooldown(ports, max, REFUSAL_COOLDOWN)
    }

    fn with_cooldown(ports: Vec<u16>, max: usize, cooldown: Duration) -> Shared {
        Shared {
            blocked: RwLock::new(Arc::new(BlockedState::default())),
            metered: RwLock::new(Arc::new(HashMap::new())),
            metered_activity: Mutex::new(HashMap::new()),
            refused: AtomicU64::new(0),
            refusals: Mutex::new(RefusalTracker::new(cooldown)),
            blocked_counts: Mutex::new(AttributedBlockedWebsiteCounts::default()),
            ports,
            slots: Mutex::new(Slots::default()),
            max,
            busy_warned: AtomicBool::new(false),
            names: Names::default(),
            blocked_gen: AtomicU64::new(0),
            reactors: Mutex::new(Vec::new()),
            lookup: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            active_relays: AtomicUsize::new(0),
        }
    }

    fn blocked(&self) -> Arc<BlockedState> {
        self.blocked
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn metered(&self) -> Arc<HashMap<String, WebRules>> {
        self.metered
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_metered(&self, rules: HashMap<String, WebRules>) {
        let mut activity = self
            .metered_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        activity.retain(|id, _| rules.contains_key(id));
        drop(activity);
        *self.metered.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(rules);
    }

    fn record_metered_host(&self, host: &str) {
        self.record_metered_host_at(host, Instant::now());
    }

    fn record_metered_hosts(&self, hosts: &[String]) {
        if hosts.is_empty() {
            return;
        }
        let metered = self.metered();
        if metered.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut matched = Vec::new();
        for (id, rules) in metered.iter() {
            if hosts.iter().any(|h| rules.is_blocked(h)) {
                matched.push(id.clone());
            }
        }
        if !matched.is_empty() {
            let mut activity = self
                .metered_activity
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for id in matched {
                activity.insert(id, now);
            }
        }
    }

    fn record_metered_host_at(&self, host: &str, now: Instant) {
        let metered = self.metered();
        if metered.is_empty() {
            return;
        }
        let mut matched = Vec::new();
        for (id, rules) in metered.iter() {
            if rules.is_blocked(host) {
                matched.push(id.clone());
            }
        }
        if !matched.is_empty() {
            let mut activity = self
                .metered_activity
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for id in matched {
                activity.insert(id, now);
            }
        }
    }

    fn active_metered_blocks_at(&self, now: Instant, timeout: Duration) -> HashSet<String> {
        let metered = self.metered();
        if metered.is_empty() {
            return HashSet::new();
        }
        let mut activity = self
            .metered_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        activity.retain(|id, last| {
            metered.contains_key(id) && now.saturating_duration_since(*last) <= timeout
        });
        activity.keys().cloned().collect()
    }

    fn record_refusal(&self, host: &str, rule: &str, meta: Option<BlockMeta>) {
        if let Ok(mut tracker) = self.refusals.lock() {
            tracker.record_at(Instant::now(), rule, host, meta);
        }
    }

    fn drain_refusals(&self) -> Vec<SiteBlockEvent> {
        self.refusals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
    }

    fn record_blocked(&self, domain: &str, block_id: Option<&str>) {
        if is_doh_host(domain) {
            return;
        }
        let normalized_block_id = block_id.filter(|id| !id.is_empty());
        let key = (domain.to_string(), normalized_block_id.map(str::to_string));
        let mut counts = self
            .blocked_counts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = counts.domains.get_mut(&key) {
            *entry = entry.saturating_add(1);
        } else if counts.domains.len() < MAX_BLOCKED_COUNT_DOMAINS {
            counts.domains.insert(key, 1);
        } else {
            counts.overflow = counts.overflow.saturating_add(1);
            if let Some(bid) = normalized_block_id {
                if let Some(entry) = counts.overflow_by_block.get_mut(bid) {
                    *entry = entry.saturating_add(1);
                } else if counts.overflow_by_block.len() < MAX_BLOCKED_COUNT_DOMAINS {
                    counts.overflow_by_block.insert(bid.to_string(), 1);
                }
            }
        }
    }

    fn record_blocked_host(&self, host: &str, rules: &WebRules, block_id: Option<&str>) {
        if let Some(domain) = matched_domain(host, &rules.blocked) {
            self.record_blocked(domain, block_id);
        } else {
            let normalized = host.trim_end_matches('.').to_ascii_lowercase();
            if is_name(&normalized) {
                self.record_blocked(&normalized, block_id);
            }
        }
    }

    fn drain_blocked_counts_attributed(&self) -> AttributedBlockedWebsiteCounts {
        std::mem::take(
            &mut *self
                .blocked_counts
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    fn drain_blocked_counts(&self) -> BlockedWebsiteCounts {
        let attributed = self.drain_blocked_counts_attributed();
        let mut domains: BTreeMap<String, u32> = BTreeMap::new();
        for ((domain, _), count) in attributed.domains {
            let entry = domains.entry(domain).or_default();
            *entry = entry.saturating_add(count);
        }
        BlockedWebsiteCounts {
            domains,
            overflow: attributed.overflow,
        }
    }

    /// Connections one user may have: most, but never all, so others can
    /// still browse.
    fn per_user(&self) -> usize {
        self.max - self.max / 4
    }

    /// Log the busy warning once per saturation episode across concurrent
    /// acceptor and worker threads.
    fn warn_busy(&self) {
        if !self.busy_warned.swap(true, Ordering::Relaxed) {
            eprintln!(
                "deepwork: web filter busy ({} connections, {} per user), refusing new ones",
                self.max,
                self.per_user()
            );
        }
    }

    fn blocked_gen(&self) -> u64 {
        self.blocked_gen.load(Ordering::Acquire)
    }

    fn register_reactor(&self, wake: Arc<EventFd>) {
        self.reactors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(wake);
    }

    fn unregister_reactor(&self, wake: &Arc<EventFd>) {
        self.reactors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|w| !Arc::ptr_eq(w, wake));
    }

    fn wake_reactors(&self) {
        let wakes: Vec<Arc<EventFd>> = self
            .reactors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for w in wakes {
            w.notify();
        }
    }

    fn set_lookup_pool(&self, pool: Arc<LookupPool>) {
        *self.lookup.lock().unwrap_or_else(|e| e.into_inner()) = Some(pool);
    }

    fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(pool) = self.lookup.lock().unwrap_or_else(|e| e.into_inner()).take() {
            pool.shutdown();
        }
        self.wake_reactors();
    }

    fn inc_active_relays(&self) {
        self.active_relays.fetch_add(1, Ordering::Relaxed);
    }

    fn dec_active_relays(&self) {
        self.active_relays.fetch_sub(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    fn active_relays(&self) -> usize {
        self.active_relays.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    fn leads_to(&self, host: &str, dst: IpAddr, by_address: bool) -> bool {
        match sites::ip_literal(host) {
            Some(ip) => {
                by_address && ip.to_canonical() == dst.to_canonical() && sites::local_network(dst)
            }
            None => is_name(host) && self.names.has(host, dst),
        }
    }
}

#[derive(Clone)]
pub struct Proxy {
    shared: Arc<Shared>,
    ports: FilterPorts,
}

/// Whether binding failed because this system has no IPv6 loopback.
fn no_ipv6(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::AddrNotAvailable || e.raw_os_error() == Some(libc::EAFNOSUPPORT)
}

/// How many connections may be relayed at once: each takes two open files
/// and two threads. Leaves room for the service's other files.
fn max_connections_for(files: usize) -> usize {
    let floor = 32.min(files / 2);
    (files.saturating_sub(256) / 2).clamp(floor, 4096)
}

fn max_connections() -> usize {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: valid pointer to an rlimit.
    let files = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0 {
        usize::try_from(limit.rlim_cur).unwrap_or(usize::MAX)
    } else {
        1024
    };
    max_connections_for(files)
}

impl Proxy {
    /// Bind the listeners on 127.0.0.1 and ::1 and start accepting. Port 0
    /// (the default) takes any free port, so no other user can occupy the
    /// filter's ports beforehand.
    pub fn start(tls_port: u16, http_port: u16) -> io::Result<Proxy> {
        let mut listeners = vec![];
        let mut v4 = [0u16; 2];
        let mut v6 = Some([0u16; 2]);
        for (i, (port, kind)) in [(tls_port, Kind::Tls), (http_port, Kind::Http)]
            .into_iter()
            .enumerate()
        {
            let l = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
            v4[i] = l.local_addr()?.port();
            listeners.push((l, kind));
            match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
                Ok(l) => {
                    if let Some(v6) = &mut v6 {
                        v6[i] = l.local_addr()?.port();
                    }
                    listeners.push((l, kind));
                }
                // No IPv6 here: the firewall refuses IPv6 web traffic instead.
                Err(e) if no_ipv6(&e) => v6 = None,
                Err(e) => return Err(e),
            }
        }
        let ports = FilterPorts {
            v4: (v4[0], v4[1]),
            v6: v6.map(|p| (p[0], p[1])),
        };
        let shared = Arc::new(Shared::new(
            listeners
                .iter()
                .filter_map(|(l, _)| l.local_addr().ok())
                .map(|a| a.port())
                .collect(),
            max_connections(),
        ));
        reactor::start_pool(listeners, &shared)?;
        Ok(Proxy { shared, ports })
    }

    /// Where the filter listens, for the firewall's redirect.
    pub fn ports(&self) -> FilterPorts {
        self.ports
    }

    /// Also closes the connections being relayed for sites that are
    /// blocked now: cutting connections by address can miss some.
    pub fn set_blocked(&self, rules: WebRules, meta: HashMap<String, BlockMeta>) {
        *self
            .shared
            .blocked
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Arc::new(BlockedState { rules, meta });
        self.shared.blocked_gen.fetch_add(1, Ordering::Release);
        self.shared.wake_reactors();
    }

    pub fn refused(&self) -> u64 {
        self.shared.refused.load(Ordering::Relaxed)
    }

    pub fn drain_refusals(&self) -> Vec<SiteBlockEvent> {
        self.shared.drain_refusals()
    }

    pub fn drain_blocked_counts(&self) -> BlockedWebsiteCounts {
        self.shared.drain_blocked_counts()
    }

    pub fn drain_blocked_counts_attributed(&self) -> AttributedBlockedWebsiteCounts {
        self.shared.drain_blocked_counts_attributed()
    }

    pub fn set_metered(&self, rules: HashMap<String, WebRules>) {
        self.shared.set_metered(rules);
    }

    pub fn active_metered_blocks(&self) -> HashSet<String> {
        self.shared
            .active_metered_blocks_at(Instant::now(), USAGE_INACTIVITY_TIMEOUT)
    }
}

/// One of the [`Shared::max`] connections, optionally bound to a user;
/// freed when dropped.
struct Slot {
    shared: Arc<Shared>,
    uid: Option<u32>,
}

impl Slot {
    /// Reserve a global slot before spawning a worker thread.
    fn take_global(shared: &Arc<Shared>) -> Option<Slot> {
        let mut slots = shared.slots.lock().unwrap_or_else(|e| e.into_inner());
        if slots.total >= shared.max {
            return None;
        }
        slots.total += 1;
        Some(Slot {
            shared: shared.clone(),
            uid: None,
        })
    }

    /// Upgrade a global slot with the resolved user UID, enforcing the
    /// per-user quota. Returns `false` if the user is already at their limit.
    fn assign_user(&mut self, uid: u32) -> bool {
        if self.uid.is_some() {
            return false;
        }
        let mut slots = self.shared.slots.lock().unwrap_or_else(|e| e.into_inner());
        let mine = slots.per_user.get(&uid).copied().unwrap_or(0);
        if mine >= self.shared.per_user() {
            return false;
        }
        slots.per_user.insert(uid, mine + 1);
        self.uid = Some(uid);
        true
    }

    #[cfg(test)]
    fn take(shared: &Arc<Shared>, uid: u32) -> Option<Slot> {
        let mut slot = Slot::take_global(shared)?;
        slot.assign_user(uid).then_some(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut slots = self.shared.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.total -= 1;
        if let Some(uid) = self.uid
            && let Some(n) = slots.per_user.get_mut(&uid)
        {
            *n -= 1;
            if *n == 0 {
                slots.per_user.remove(&uid);
            }
        }
    }
}

#[cfg(test)]
fn handle(client: TcpStream, kind: Kind, dst: SocketAddr, shared: &Arc<Shared>) -> io::Result<()> {
    reactor::run_single(
        shared,
        reactor::IncomingConn::Handle { client, kind, dst },
        reactor::ReactorTimeouts::default(),
    )
}

#[cfg(test)]
fn relay(
    client: TcpStream,
    upstream: TcpStream,
    gate: Option<HttpGate>,
    dst: IpAddr,
    hosts: Vec<String>,
    shared: &Arc<Shared>,
) {
    let _ = reactor::run_single(
        shared,
        reactor::IncomingConn::Relay {
            client,
            upstream,
            gate,
            dst_ip: dst,
            hosts,
        },
        reactor::ReactorTimeouts::default(),
    );
}

/// Where the client was originally connecting to before the redirect.
fn original_dst(s: &TcpStream) -> io::Result<SocketAddr> {
    const SO_ORIGINAL_DST: libc::c_int = 80; // same value for IPv4 and IPv6
    let fd = s.as_raw_fd();
    if s.local_addr()?.is_ipv4() {
        let mut addr = MaybeUninit::<libc::sockaddr_in>::zeroed();
        let mut len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_IP,
                SO_ORIGINAL_DST,
                addr.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        let a = unsafe { addr.assume_init() };
        Ok(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)),
            u16::from_be(a.sin_port),
        )))
    } else {
        let mut addr = MaybeUninit::<libc::sockaddr_in6>::zeroed();
        let mut len = std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_IPV6,
                SO_ORIGINAL_DST,
                addr.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        let a = unsafe { addr.assume_init() };
        Ok(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::from(a.sin6_addr.s6_addr),
            u16::from_be(a.sin6_port),
            a.sin6_flowinfo,
            a.sin6_scope_id,
        )))
    }
}

#[cfg(test)]
mod tests;

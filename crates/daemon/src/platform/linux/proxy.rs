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
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use deepwork_core::doh::is_doh_host;
use deepwork_core::lock;
use socket2::SockRef;

use self::lookup::LookupPool;
use self::sites::{Names, is_name};
use super::epoll::EventFd;
use super::netfilter::FilterPorts;
use crate::platform::{AttributedBlockedWebsiteCounts, BlockedWebsiteCounts};
use crate::webfilter::{BlockMeta, SiteBlockEvent, WebRules, matched_domain};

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
const METER_TOUCH_INTERVAL: Duration = Duration::from_secs(1);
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
            let meta = self.meta.get(rule).cloned();
            return Some(HostMatch {
                rule: rule.to_string(),
                meta,
            });
        }
        let excluding = self.rules.allowlists.iter();
        let excluding = excluding.filter(|allow| matched_domain(host, &allow.domains).is_none());
        let (mut ids, metas): (Vec<_>, Vec<_>) = excluding
            .map(|allow| (allow.id.as_str(), &allow.meta))
            .unzip();
        let (first, others) = metas.split_first()?;
        let mut meta = (*first).clone();
        others.iter().for_each(|other| meta.merge(other));
        ids.sort_unstable();
        ids.dedup();
        let rule = format!("allowlist:{}", ids.join(","));
        Some(HostMatch {
            rule,
            meta: Some(meta),
        })
    }

    fn any(&self, hosts: &[String]) -> bool {
        hosts.iter().any(|host| self.rules.is_blocked(host))
    }
}

#[cfg(test)]
impl crate::webfilter::Sites for BlockedState {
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
        let recent = |at: &Instant| now.saturating_duration_since(*at) < self.cooldown;
        if self.last_emitted.get(key).is_some_and(recent) {
            return;
        }
        if self.last_emitted.len() >= MAX_COOLDOWN_ENTRIES {
            self.last_emitted.retain(|_, at| recent(at));
        }
        if self.last_emitted.len() >= MAX_COOLDOWN_ENTRIES {
            let oldest = self.last_emitted.iter().min_by_key(|(_, at)| *at);
            if let Some(oldest) = oldest.map(|(key, _)| key.clone()) {
                self.last_emitted.remove(&oldest);
            }
        }
        self.last_emitted.insert(key.to_string(), now);
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.queue.push_back(SiteBlockEvent { host, meta });
        if self.queue.len() > MAX_REFUSAL_EVENTS {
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

/// Count one more of `key`, unless there are too many different ones.
fn count<K: Ord>(counts: &mut BTreeMap<K, u32>, key: K) -> bool {
    if counts.len() >= MAX_BLOCKED_COUNT_DOMAINS && !counts.contains_key(&key) {
        return false;
    }
    let n = counts.entry(key).or_default();
    *n = n.saturating_add(1);
    true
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
            blocked: RwLock::default(),
            metered: RwLock::default(),
            metered_activity: Mutex::default(),
            refused: AtomicU64::default(),
            refusals: Mutex::new(RefusalTracker::new(cooldown)),
            blocked_counts: Mutex::default(),
            ports,
            slots: Mutex::default(),
            max,
            busy_warned: AtomicBool::default(),
            names: Names::default(),
            blocked_gen: AtomicU64::default(),
            reactors: Mutex::default(),
            lookup: Mutex::default(),
            shutdown: AtomicBool::default(),
            active_relays: AtomicUsize::default(),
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
        lock(&self.metered_activity).retain(|id, _| rules.contains_key(id));
        *self.metered.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(rules);
    }

    /// Note the use of `hosts` for the blocks that measure it.
    fn record_metered(&self, hosts: &[impl AsRef<str>], now: Instant) {
        for (id, rules) in self.metered().iter() {
            if hosts.iter().any(|h| rules.is_blocked(h.as_ref())) {
                lock(&self.metered_activity).insert(id.clone(), now);
            }
        }
    }

    fn active_metered_blocks_at(&self, now: Instant, timeout: Duration) -> HashSet<String> {
        let metered = self.metered();
        let mut activity = lock(&self.metered_activity);
        activity.retain(|id, last| {
            metered.contains_key(id) && now.saturating_duration_since(*last) <= timeout
        });
        activity.keys().cloned().collect()
    }

    fn record_refusal(&self, host: &str, rule: &str, meta: Option<BlockMeta>) {
        lock(&self.refusals).record_at(Instant::now(), rule, host, meta);
    }

    fn drain_refusals(&self) -> Vec<SiteBlockEvent> {
        lock(&self.refusals).drain()
    }

    fn record_blocked(&self, domain: &str, block_id: Option<&str>) {
        if is_doh_host(domain) {
            return;
        }
        let block_id = block_id.filter(|id| !id.is_empty()).map(str::to_string);
        let key = (domain.to_string(), block_id.clone());
        let counts = &mut *lock(&self.blocked_counts);
        if !count(&mut counts.domains, key) {
            counts.overflow = counts.overflow.saturating_add(1);
            if let Some(id) = block_id {
                count(&mut counts.overflow_by_block, id);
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
        std::mem::take(&mut *lock(&self.blocked_counts))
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
        lock(&self.reactors).push(wake);
    }

    fn unregister_reactor(&self, wake: &Arc<EventFd>) {
        lock(&self.reactors).retain(|w| !Arc::ptr_eq(w, wake));
    }

    fn wake_reactors(&self) {
        let wakes: Vec<Arc<EventFd>> = lock(&self.reactors).clone();
        for w in wakes {
            w.notify();
        }
    }

    fn set_lookup_pool(&self, pool: Arc<LookupPool>) {
        *lock(&self.lookup) = Some(pool);
    }

    fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(pool) = lock(&self.lookup).take() {
            pool.shutdown();
        }
        self.wake_reactors();
    }

    #[cfg(test)]
    fn active_relays(&self) -> usize {
        self.active_relays.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    fn leads_to(&self, host: &str, dst: std::net::IpAddr, by_address: bool) -> bool {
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
        reactor::start_pool(listeners, &shared, reactor::reactor_count())?;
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
        let mut slots = lock(&shared.slots);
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
        let mut slots = lock(&self.shared.slots);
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
        let mut slots = lock(&self.shared.slots);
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

/// Where the client was originally connecting to before the redirect.
fn original_dst(s: &TcpStream) -> io::Result<SocketAddr> {
    let socket = SockRef::from(s);
    let dst = match s.local_addr()? {
        SocketAddr::V4(_) => socket.original_dst_v4()?,
        SocketAddr::V6(_) => socket.original_dst_v6()?,
    };
    dst.as_socket()
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

#[cfg(test)]
mod tests;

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

mod owner;
mod sites;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, SocketAddrV6, TcpListener,
    TcpStream,
};
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, mpsc};
use std::time::{Duration, Instant};

use deepwork_core::doh::is_doh_host;
use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use self::sites::{Names, ip_literal, is_name, local_network};
use super::netfilter::FilterPorts;
use crate::platform::{AttributedBlockedWebsiteCounts, BlockedWebsiteCounts};
use crate::webfilter::{
    BlockMeta, HttpGate, SiteBlockEvent, Sites, Stop, WebRules, block_response, matched_domain,
    read_client_hello,
};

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
/// How often a waiting relay checks whether its connection went idle.
const POLL: Duration = Duration::from_secs(30);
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
    /// Connections being relayed, by number.
    relays: Mutex<HashMap<u64, Relayed>>,
    next_relay: AtomicU64,
}

#[derive(Default)]
struct Slots {
    total: usize,
    per_user: HashMap<u32, usize>,
}

/// A relayed connection: the sites it is for, and both of its sockets.
struct Relayed {
    hosts: Vec<String>,
    sockets: [Arc<TcpStream>; 2],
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
            relays: Mutex::new(HashMap::new()),
            next_relay: AtomicU64::new(0),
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

    fn relays(&self) -> MutexGuard<'_, HashMap<u64, Relayed>> {
        self.relays.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a request for `host` may go to `dst`: the name must lead
    /// there. A bare address only counts for plain HTTP on a local network
    /// (`by_address`); an HTTPS client always sends a name.
    fn leads_to(&self, host: &str, dst: IpAddr, by_address: bool) -> bool {
        match ip_literal(host) {
            Some(ip) => by_address && ip.to_canonical() == dst.to_canonical() && local_network(dst),
            None => is_name(host) && self.names.has(host, dst),
        }
    }
}

/// The active website rules, and where a plain-HTTP connection goes.
struct Route<'a> {
    shared: &'a Shared,
    blocked: Arc<BlockedState>,
    dst: IpAddr,
}

impl<'a> Route<'a> {
    fn new(shared: &'a Shared, dst: IpAddr) -> Self {
        Route {
            shared,
            blocked: shared.blocked(),
            dst,
        }
    }
}

impl Sites for Route<'_> {
    fn blocked(&self, host: &str) -> bool {
        self.blocked.rules.is_blocked(host)
    }

    fn reaches(&self, host: &str) -> bool {
        self.shared.leads_to(host, self.dst, true)
    }

    fn observed(&self, host: &str) {
        self.shared.record_metered_host(host);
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
        for (l, kind) in listeners {
            spawn_acceptor(l, kind, shared.clone());
        }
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
        let blocked = self.shared.blocked();
        for relayed in self.shared.relays().values() {
            if relayed.hosts.iter().any(|h| blocked.rules.is_blocked(h)) {
                for s in &relayed.sockets {
                    let _ = s.shutdown(Shutdown::Both);
                }
            }
        }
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

fn spawn_acceptor(listener: TcpListener, kind: Kind, shared: Arc<Shared>) {
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else {
                // Out of files or memory: don't spin.
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let Ok(dst) = original_dst(&conn) else {
                continue;
            };
            // Cap total worker threads here; ownership lookup and per-user
            // quota enforcement run inside the worker so /proc reads never
            // stall the accept loop.
            let Some(mut slot) = Slot::take_global(&shared) else {
                shared.warn_busy();
                continue;
            };
            let _ = std::thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn(move || {
                    // Over the limit (or whose it is unknown), the connection
                    // is closed: refused, not let through.
                    let uid = conn
                        .peer_addr()
                        .ok()
                        .and_then(|from| owner::owner(from, dst));
                    let Some(uid) = uid else {
                        return;
                    };
                    if !slot.assign_user(uid) {
                        slot.shared.warn_busy();
                        return;
                    }
                    slot.shared.busy_warned.store(false, Ordering::Relaxed);
                    let _ = handle(conn, kind, dst, &slot.shared);
                    drop(slot);
                });
        }
    });
}

/// Reads from a socket until `until`, then fails.
struct Deadline<'a> {
    socket: &'a TcpStream,
    until: Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self
            .until
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        self.socket.set_read_timeout(Some(left))?;
        (&*self.socket).read(buf)
    }
}

fn refuse(
    client: &TcpStream,
    shared: &Shared,
    page: Option<(&str, Option<&BlockMeta>, &WebRules)>,
) {
    shared.refused.fetch_add(1, Ordering::Relaxed);
    if let Some((host, meta, rules)) = page {
        let resp = block_response(host, meta, rules, deepwork_core::now());
        let _ = (&*client).write_all(resp.as_bytes());
    }
    let _ = client.shutdown(Shutdown::Both);
}

fn handle(client: TcpStream, kind: Kind, dst: SocketAddr, shared: &Arc<Shared>) -> io::Result<()> {
    client.set_nodelay(true).ok();
    if dst.ip().is_loopback() && shared.ports.contains(&dst.port()) {
        return Ok(()); // someone connected to the proxy directly
    }
    let mut hello = Deadline {
        socket: &client,
        until: Instant::now() + HANDSHAKE,
    };
    match kind {
        Kind::Tls => {
            let (head, info) = read_client_hello(&mut hello)?;
            // Without a site name — or with Encrypted Client Hello hiding the
            // real one while blocking is active — the filter can't tell which
            // site this is.
            let blocked = shared.blocked();
            if info.has_ech && blocked.is_active() {
                refuse(&client, shared, None);
                return Ok(());
            }
            let Some(host) = info.sni else {
                refuse(&client, shared, None);
                return Ok(());
            };
            if blocked.rules.is_blocked(&host) {
                let (rule, meta) = match blocked.match_host(&host) {
                    Some(m) => (m.rule, m.meta),
                    None => (host.clone(), None),
                };
                let block_id = meta.as_ref().map(|m| m.block_id.as_str());
                shared.record_blocked_host(&host, &blocked.rules, block_id);
                shared.record_refusal(&host, &rule, meta);
                refuse(&client, shared, None);
                return Ok(());
            }
            if !shared.leads_to(&host, dst.ip(), false) {
                refuse(&client, shared, None);
                return Ok(());
            }
            shared.record_metered_host(&host);
            let upstream = connect_marked(dst)?;
            (&upstream).write_all(&head)?;
            relay(client, upstream, None, dst.ip(), vec![host], shared);
        }
        Kind::Http => {
            // The first request decides before anything is connected, so a
            // blocked site gets a block page instead.
            let mut gate = HttpGate::default();
            let mut out = vec![];
            let mut buf = [0u8; 4096];
            while !gate.started() {
                let n = hello.read(&mut buf)?;
                if n == 0 {
                    return Ok(());
                }
                let route = Route::new(shared, dst.ip());
                match gate.feed(&buf[..n], &route, &mut out) {
                    Ok(()) => {}
                    Err(Stop::Blocked(host)) => {
                        let (rule, meta) = match route.blocked.match_host(&host) {
                            Some(m) => (m.rule, m.meta),
                            None => (host.clone(), None),
                        };
                        let block_id = meta.as_ref().map(|m| m.block_id.as_str());
                        shared.record_blocked_host(&host, &route.blocked.rules, block_id);
                        shared.record_refusal(&host, &rule, meta.clone());
                        refuse(
                            &client,
                            shared,
                            Some((&host, meta.as_ref(), &route.blocked.rules)),
                        );
                        return Ok(());
                    }
                    Err(Stop::Invalid) => {
                        refuse(&client, shared, None);
                        return Ok(());
                    }
                }
            }
            let upstream = connect_marked(dst)?;
            (&upstream).write_all(&out)?;
            let hosts = gate.first_hosts().to_vec();
            relay(client, upstream, Some(gate), dst.ip(), hosts, shared);
        }
    }
    Ok(())
}

/// When either direction of a connection last carried data.
struct Activity {
    start: Instant,
    last_ms: AtomicU64,
    last_meter_ms: AtomicU64,
    shared: Arc<Shared>,
    hosts: Vec<String>,
}

impl Activity {
    fn touch(&self) {
        let ms = self.start.elapsed().as_millis() as u64;
        self.last_ms.store(ms, Ordering::Relaxed);
        let prev = self.last_meter_ms.load(Ordering::Relaxed);
        if ms.saturating_sub(prev) >= METER_TOUCH_INTERVAL_MS
            && self
                .last_meter_ms
                .compare_exchange(prev, ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            self.shared.record_metered_hosts(&self.hosts);
        }
    }

    fn idle(&self) -> bool {
        let ms = self.start.elapsed().as_millis() as u64;
        ms.saturating_sub(self.last_ms.load(Ordering::Relaxed)) > IDLE.as_millis() as u64
    }
}

/// Read some bytes, waking up now and then to see whether the whole
/// connection has gone idle. `Ok(0)`: the other side is done.
fn read_some(from: &TcpStream, buf: &mut [u8], activity: &Activity) -> io::Result<usize> {
    loop {
        match (&*from).read(buf) {
            Ok(n) => {
                activity.touch();
                return Ok(n);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                if activity.idle() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Copy `from` to `to`. With `upgrade`, report whether the first answer
/// is `101 Switching Protocols`.
fn pump(
    from: &TcpStream,
    to: &TcpStream,
    activity: &Activity,
    mut upgrade: Option<mpsc::Sender<bool>>,
) -> io::Result<()> {
    let mut buf = vec![0u8; 16 * 1024];
    let mut first = Vec::new();
    loop {
        let n = read_some(from, &mut buf, activity)?;
        if n == 0 {
            return Ok(());
        }
        if let Some(tx) = &upgrade {
            first.extend_from_slice(&buf[..n.min(16)]);
            if first.len() >= 12 {
                let _ = tx
                    .send(first.starts_with(b"HTTP/1.1 101") || first.starts_with(b"HTTP/1.0 101"));
                upgrade = None;
            }
        }
        (&*to).write_all(&buf[..n])?;
    }
}

/// Copy the client's requests to the server through the gate.
fn pump_http(
    client: &TcpStream,
    upstream: &TcpStream,
    activity: &Activity,
    gate: &mut HttpGate,
    upgrade: Option<mpsc::Receiver<bool>>,
    dst: IpAddr,
    shared: &Shared,
) -> io::Result<()> {
    let mut buf = vec![0u8; 16 * 1024];
    let mut out = Vec::new();
    loop {
        out.clear();
        let (result, blocked) = if gate.awaiting_upgrade() {
            let switched = upgrade
                .as_ref()
                .and_then(|rx| rx.recv_timeout(IDLE).ok())
                .ok_or(io::ErrorKind::TimedOut)?;
            let route = Route::new(shared, dst);
            let r = gate.upgrade_answered(switched, &route, &mut out);
            (r, route.blocked)
        } else {
            let n = read_some(client, &mut buf, activity)?;
            if n == 0 {
                return Ok(());
            }
            let route = Route::new(shared, dst);
            let r = gate.feed(&buf[..n], &route, &mut out);
            (r, route.blocked)
        };
        (&*upstream).write_all(&out)?;
        if let Err(stop) = result {
            // The client retries on a new connection, where it gets the
            // block page.
            if let Stop::Blocked(host) = stop {
                shared.refused.fetch_add(1, Ordering::Relaxed);
                let (rule, meta) = match blocked.match_host(&host) {
                    Some(m) => (m.rule, m.meta),
                    None => (host.clone(), None),
                };
                let block_id = meta.as_ref().map(|m| m.block_id.as_str());
                shared.record_blocked_host(&host, &blocked.rules, block_id);
                shared.record_refusal(&host, &rule, meta);
            }
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
}

/// Relays a connection for `hosts` until either side is done, or until one
/// of the sites gets blocked.
fn relay(
    client: TcpStream,
    upstream: TcpStream,
    gate: Option<HttpGate>,
    dst: IpAddr,
    hosts: Vec<String>,
    shared: &Arc<Shared>,
) {
    let client = Arc::new(client);
    let upstream = Arc::new(upstream);
    let id = shared.next_relay.fetch_add(1, Ordering::Relaxed);
    let _registered = Registered { shared, id };
    shared.relays().insert(
        id,
        Relayed {
            hosts: hosts.clone(),
            sockets: [Arc::clone(&client), Arc::clone(&upstream)],
        },
    );
    // Blocked since it was checked, before it was registered.
    let blocked = shared.blocked();
    if hosts.iter().any(|h| blocked.rules.is_blocked(h)) {
        return;
    }
    for s in [&client, &upstream] {
        let _ = s.set_read_timeout(Some(POLL));
        // A peer that stops reading can't hold the connection forever.
        let _ = s.set_write_timeout(Some(IDLE));
    }
    let activity = Arc::new(Activity {
        start: Instant::now(),
        last_ms: AtomicU64::new(0),
        last_meter_ms: AtomicU64::new(0),
        shared: Arc::clone(shared),
        hosts,
    });
    let (tx, rx) = mpsc::channel();
    let watch = gate.as_ref().is_some_and(HttpGate::awaiting_upgrade);
    let c2 = Arc::clone(&client);
    let u2 = Arc::clone(&upstream);
    let act = activity.clone();
    let back = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let result = pump(&u2, &c2, &act, watch.then_some(tx));
            match result {
                Ok(()) => {
                    let _ = c2.shutdown(Shutdown::Write);
                }
                Err(_) => {
                    let _ = c2.shutdown(Shutdown::Both);
                    let _ = u2.shutdown(Shutdown::Both);
                }
            }
        });
    if back.is_err() {
        return;
    }
    let result = match gate {
        Some(mut gate) => pump_http(
            &client,
            &upstream,
            &activity,
            &mut gate,
            Some(rx),
            dst,
            shared,
        ),
        None => pump(&client, &upstream, &activity, None),
    };
    match result {
        Ok(()) => {
            let _ = upstream.shutdown(Shutdown::Write);
        }
        Err(_) => {
            let _ = client.shutdown(Shutdown::Both);
            let _ = upstream.shutdown(Shutdown::Both);
        }
    }
    if let Ok(t) = back {
        let _ = t.join();
    }
}

/// Removes a relayed connection from [`Shared::relays`] when it ends.
struct Registered<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.shared.relays().remove(&self.id);
    }
}

fn connect_marked(dst: SocketAddr) -> io::Result<TcpStream> {
    let socket = Socket::new(Domain::for_address(dst), Type::STREAM, Some(Protocol::TCP))?;
    // Needs CAP_NET_ADMIN; without it (e.g. unprivileged tests) the uid rule
    // is what keeps the connection from being redirected again.
    let _ = socket.set_mark(MARK);
    socket.connect_timeout(&SockAddr::from(dst), Duration::from_secs(10))?;
    let s: TcpStream = socket.into();
    s.set_nodelay(true).ok();
    Ok(s)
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

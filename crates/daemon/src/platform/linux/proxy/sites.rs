//! Whether a site name leads where a connection goes.
//!
//! The filter only sees the name a client gives, so it also checks that the
//! name leads to the address the client connects to. Otherwise an allowed
//! name could carry a request to a blocked site's server, which picks the
//! site from the encrypted (HTTPS) or ignored (HTTP) name instead.

use std::collections::HashMap;
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

/// An address stays a name's this long after it was last among the name's
/// answers: browsers keep answers for a while too.
pub(super) const KEEP: Duration = Duration::from_secs(10 * 60);
/// A name whose known addresses don't have the one asked for is looked up
/// again, at most this often.
pub(super) const RETRY: Duration = Duration::from_secs(2);
/// Site names remembered at most; past that expired or least recently used
/// entries are evicted.
pub(super) const MAX_NAMES: usize = 1024;

struct Lookup {
    /// When the name was last looked up.
    at: Instant,
    /// Its addresses, and when each was last among the answers.
    ips: HashMap<IpAddr, Instant>,
    /// Monotonic recency counter updated on every cache hit and insert.
    used: AtomicU64,
}

struct InFlight {
    done: Mutex<bool>,
    ready: Condvar,
}

impl InFlight {
    fn new() -> Self {
        Self {
            done: Mutex::new(false),
            ready: Condvar::new(),
        }
    }

    fn wait(&self) {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            done = self.ready.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn finish(&self) {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        self.ready.notify_all();
    }
}

struct InFlightGuard<'a> {
    in_flight: &'a Mutex<HashMap<String, Arc<InFlight>>>,
    host: String,
    entry: Arc<InFlight>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        {
            let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if map
                .get(&self.host)
                .is_some_and(|e| Arc::ptr_eq(e, &self.entry))
            {
                map.remove(&self.host);
            }
        }
        self.entry.finish();
    }
}

/// The addresses of site names, as the system's resolver gives them (the
/// same answers browsers get: DeepWork turns their own encrypted DNS off).
#[derive(Default)]
pub struct Names {
    names: RwLock<HashMap<String, Lookup>>,
    in_flight: Mutex<HashMap<String, Arc<InFlight>>>,
    clock: AtomicU64,
}

impl Names {
    /// Whether `ip` is one of `host`'s addresses.
    pub fn has(&self, host: &str, ip: IpAddr) -> bool {
        self.has_with(host, ip, resolve)
    }

    /// Non-blocking cache probe: returns `Some(true)` on a fresh positive hit,
    /// `Some(false)` on a fresh negative retry window, or `None` on a cache miss
    /// that requires a blocking resolver lookup.
    pub(super) fn check_cached(&self, host: &str, ip: IpAddr) -> Option<bool> {
        self.lookup_cached(host, ip.to_canonical(), Instant::now())
    }

    pub(super) fn has_with(
        &self,
        host: &str,
        ip: IpAddr,
        resolve: impl Fn(&str) -> Vec<IpAddr>,
    ) -> bool {
        self.has_with_clock(host, ip, Instant::now, resolve)
    }

    pub(super) fn has_with_clock(
        &self,
        host: &str,
        ip: IpAddr,
        now: impl Fn() -> Instant,
        resolve: impl Fn(&str) -> Vec<IpAddr>,
    ) -> bool {
        let ip = ip.to_canonical();
        loop {
            if let Some(hit) = self.lookup_cached(host, ip, now()) {
                return hit;
            }

            let guard = {
                let mut in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = in_flight.get(host) {
                    let wait = Arc::clone(existing);
                    drop(in_flight);
                    wait.wait();
                    continue;
                }
                let entry = Arc::new(InFlight::new());
                in_flight.insert(host.to_string(), Arc::clone(&entry));
                InFlightGuard {
                    in_flight: &self.in_flight,
                    host: host.to_string(),
                    entry,
                }
            };

            if let Some(hit) = self.lookup_cached(host, ip, now()) {
                return hit;
            }

            let found = resolve(host);
            let resolved_at = now();
            let matched = {
                let mut names = self.names.write().unwrap_or_else(|e| e.into_inner());
                if names.len() >= MAX_NAMES && !names.contains_key(host) {
                    names.retain(|_, entry| {
                        resolved_at.saturating_duration_since(entry.at) < RETRY
                            || entry
                                .ips
                                .values()
                                .any(|t| resolved_at.saturating_duration_since(*t) < KEEP)
                    });
                    if names.len() >= MAX_NAMES
                        && let Some(oldest) = names
                            .iter()
                            .min_by_key(|(_, entry)| entry.used.load(Ordering::Relaxed))
                            .map(|(k, _)| k.clone())
                    {
                        names.remove(&oldest);
                    }
                }
                let tick = self.tick();
                let known = names.entry(host.to_string()).or_insert_with(|| Lookup {
                    at: resolved_at,
                    ips: HashMap::new(),
                    used: AtomicU64::new(tick),
                });
                known.at = resolved_at;
                known.used.store(tick, Ordering::Relaxed);
                known
                    .ips
                    .extend(found.into_iter().map(|a| (a.to_canonical(), resolved_at)));
                known
                    .ips
                    .retain(|_, t| resolved_at.saturating_duration_since(*t) < KEEP);
                known.ips.contains_key(&ip)
            };
            drop(guard);
            return matched;
        }
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    fn lookup_cached(&self, host: &str, ip: IpAddr, now: Instant) -> Option<bool> {
        let names = self.names.read().unwrap_or_else(|e| e.into_inner());
        let known = names.get(host)?;
        if known
            .ips
            .get(&ip)
            .is_some_and(|t| now.saturating_duration_since(*t) < KEEP)
        {
            known.used.store(self.tick(), Ordering::Relaxed);
            return Some(true);
        }
        if now.saturating_duration_since(known.at) < RETRY {
            return Some(false);
        }
        None
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.names.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    #[cfg(test)]
    pub(super) fn contains(&self, host: &str) -> bool {
        self.names
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(host)
    }
}

fn resolve(host: &str) -> Vec<IpAddr> {
    (host, 0)
        .to_socket_addrs()
        .map(|addrs| {
            addrs
                .map(|a| a.ip().to_canonical())
                .filter(|ip| !ip.is_unspecified())
                .collect()
        })
        .unwrap_or_default()
}

/// The address a site name is, if it is one: `192.0.2.1`, `[2001:db8::1]`.
pub fn ip_literal(host: &str) -> Option<IpAddr> {
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse().ok()
}

/// Whether `host` is an ordinary host name. Resolvers also take addresses in
/// other spellings (`16843009`, `0x1010101` and `1.65793` are 1.1.1.1,
/// `fe80::1%eth0` has a scope) and "resolve" them, so they would count as
/// names leading to any server. As in browsers, a name whose last label is a
/// number is an address.
pub fn is_name(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let last = host.rsplit('.').next().unwrap_or(host);
    let hex = last.strip_prefix("0x").or(last.strip_prefix("0X"));
    let number = last.bytes().all(|b| b.is_ascii_digit())
        || hex.is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
    !number
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// An address on a local network (private, link-local, or carrier-grade
/// NAT as VPNs like Tailscale use): a router's or a printer's page, reached
/// by address, and never a website's.
pub fn local_network(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private() || v4.is_link_local() || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
    }
}

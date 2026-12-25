//! nftables rules plus the transparent filter, as a [`NetGuard`].

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use deepwork_core::protocol::NetStatus;

use super::netfilter::{self, FilterPorts};
use super::proxy::Proxy;
use crate::platform::{
    AttributedBlockedWebsiteCounts, BlockedWebsiteCounts, NetGuard, NetWant, Options,
};
use crate::webfilter::{BlockMeta, SiteBlockEvent, WebRules};

/// How often to look whether the rules are still there.
const RECHECK: Duration = Duration::from_secs(10);

pub(super) trait Firewall: Send + 'static {
    fn matches(&self, cfg: &netfilter::Config, want: NetWant) -> bool;
    fn apply(&self, cfg: &netfilter::Config, want: NetWant) -> Result<(), String>;
    fn remove(&self);
    fn hides_names(&self) -> bool;
    fn hide_names(&self, names: &[String], uid_min: u32) -> Result<(), String>;
}

struct NftFirewall;

impl Firewall for NftFirewall {
    fn matches(&self, cfg: &netfilter::Config, want: NetWant) -> bool {
        netfilter::matches(cfg, want)
    }

    fn apply(&self, cfg: &netfilter::Config, want: NetWant) -> Result<(), String> {
        netfilter::apply(cfg, want)
    }

    fn remove(&self) {
        netfilter::remove();
    }

    fn hides_names(&self) -> bool {
        netfilter::hides_names()
    }

    fn hide_names(&self, names: &[String], uid_min: u32) -> Result<(), String> {
        netfilter::hide_names(names, uid_min)
    }
}

struct NetRequest {
    cfg: netfilter::Config,
    want: NetWant,
}

/// What to do about the names whose lookups are refused.
enum NamesTask {
    Set(Arc<[String]>),
    /// Set them again if the rules are gone.
    Check(Arc<[String]>),
}

struct NetWorkerState {
    pending: Option<NetRequest>,
    in_flight: Option<(NetWant, Option<FilterPorts>)>,
    applied: Option<NetWant>,
    applied_ports: Option<FilterPorts>,
    firewall_error: Option<String>,
    names: Option<NamesTask>,
    names_in_flight: bool,
    cleanup_requested: bool,
    shutdown: bool,
}

enum WorkerTask {
    Cleanup,
    Names(NamesTask),
    Apply { req: NetRequest, same: bool },
}

pub struct LinuxNet {
    uid_min: u32,
    /// Ports asked for on the command line (0: any free port).
    requested_ports: (u16, u16),
    proxy: Option<Proxy>,
    /// Why the web filter isn't running.
    proxy_error: Option<String>,
    last_proxy_try: Instant,
    rules: WebRules,
    blocked_meta: HashMap<String, BlockMeta>,
    metered: HashMap<String, WebRules>,
    last_check: Instant,
    names: Arc<[String]>,
    last_names_check: Instant,
    shared: Arc<(Mutex<NetWorkerState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
    #[cfg(test)]
    live_workers: Arc<std::sync::atomic::AtomicUsize>,
}

impl LinuxNet {
    pub fn new(opts: &Options) -> Self {
        let mut net = Self::with_firewall(opts, Box::new(NftFirewall));
        net.start_proxy();
        net
    }

    pub(super) fn with_firewall(opts: &Options, firewall: Box<dyn Firewall>) -> Self {
        let shared = Arc::new((
            Mutex::new(NetWorkerState {
                pending: None,
                in_flight: None,
                applied: None,
                applied_ports: None,
                firewall_error: None,
                names: None,
                names_in_flight: false,
                cleanup_requested: false,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        #[cfg(test)]
        let live_workers = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        #[cfg(test)]
        let worker_live = Arc::clone(&live_workers);
        let worker_shared = Arc::clone(&shared);
        let uid_min = opts.filter_uid_min;
        let worker = std::thread::spawn(move || {
            #[cfg(test)]
            struct LiveGuard(Arc<std::sync::atomic::AtomicUsize>);
            #[cfg(test)]
            impl Drop for LiveGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
            #[cfg(test)]
            let _guard = LiveGuard(worker_live);
            firewall_worker_loop(worker_shared, firewall, uid_min);
        });
        LinuxNet {
            uid_min: opts.filter_uid_min,
            requested_ports: opts.filter_ports,
            proxy: None,
            proxy_error: None,
            last_proxy_try: Instant::now(),
            rules: WebRules::default(),
            blocked_meta: HashMap::new(),
            metered: HashMap::new(),
            last_check: Instant::now(),
            names: Arc::new([]),
            last_names_check: Instant::now(),
            shared,
            worker: Some(worker),
            #[cfg(test)]
            live_workers,
        }
    }

    #[cfg(test)]
    pub(super) fn wait_idle(&self) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        while (state.pending.is_some()
            || state.in_flight.is_some()
            || state.names.is_some()
            || state.names_in_flight
            || state.cleanup_requested)
            && !state.shutdown
        {
            state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn start_proxy(&mut self) {
        self.last_proxy_try = Instant::now();
        let (tls, http) = self.requested_ports;
        match Proxy::start(tls, http) {
            Ok(p) => {
                p.set_blocked(self.rules.clone(), self.blocked_meta.clone());
                p.set_metered(self.metered.clone());
                self.proxy = Some(p);
                self.proxy_error = None;
            }
            Err(e) => {
                eprintln!("deepwork: HTTPS filter unavailable: {e}");
                self.proxy_error = Some(format!(
                    "HTTPS filter unavailable ({e}); web traffic is refused while it should be \
                     filtered"
                ));
            }
        }
    }
}

impl Drop for LinuxNet {
    fn drop(&mut self) {
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        state.shutdown = true;
        state.pending = None;
        state.cleanup_requested = false;
        drop(state);
        self.shared.1.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn firewall_worker_loop(
    shared: Arc<(Mutex<NetWorkerState>, Condvar)>,
    firewall: Box<dyn Firewall>,
    uid_min: u32,
) {
    let (lock, cvar) = &*shared;
    let mut names_error = None;
    loop {
        let task = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.shutdown {
                    return;
                }
                if state.cleanup_requested {
                    state.pending = None;
                    state.names = None;
                    break WorkerTask::Cleanup;
                }
                if let Some(task) = state.names.take() {
                    state.names_in_flight = true;
                    break WorkerTask::Names(task);
                }
                if let Some(req) = state.pending.take() {
                    let same = state.applied == Some(req.want)
                        && (!req.want.filter || req.cfg.filter == state.applied_ports);
                    state.in_flight = Some((req.want, req.cfg.filter));
                    break WorkerTask::Apply { req, same };
                }
                state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };

        match task {
            WorkerTask::Cleanup => {
                firewall.remove();
                let _ = firewall.hide_names(&[], uid_min);
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                state.applied = Some(NetWant::default());
                state.applied_ports = None;
                state.firewall_error = None;
                state.cleanup_requested = false;
                cvar.notify_all();
            }
            WorkerTask::Names(task) => {
                let result = match task {
                    NamesTask::Check(_) if firewall.hides_names() => Ok(()),
                    NamesTask::Check(names) | NamesTask::Set(names) => {
                        firewall.hide_names(&names, uid_min)
                    }
                };
                let error = result.err();
                if error != names_error {
                    if let Some(e) = &error {
                        eprintln!("deepwork: cannot refuse lookups of blocked websites: {e}");
                    }
                    names_error = error;
                }
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                state.names_in_flight = false;
                cvar.notify_all();
            }
            WorkerTask::Apply { req, same } => {
                let result = if same && firewall.matches(&req.cfg, req.want) {
                    None
                } else {
                    Some(firewall.apply(&req.cfg, req.want))
                };
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                state.in_flight = None;
                if let Some(res) = result {
                    match res {
                        Ok(()) => {
                            state.applied = Some(req.want);
                            state.applied_ports = req.cfg.filter;
                            state.firewall_error = None;
                        }
                        Err(e) => {
                            eprintln!("deepwork: firewall update failed: {e}");
                            state.firewall_error =
                                Some(format!("Firewall rules could not be applied: {e}"));
                            state.applied = None;
                        }
                    }
                }
                cvar.notify_all();
            }
        }
    }
}

impl NetGuard for LinuxNet {
    fn supported(&self) -> NetWant {
        // The web filter is retried if it couldn't start; until it runs,
        // the traffic it should check is refused.
        NetWant {
            doh: true,
            filter: true,
            tunnels: true,
        }
    }

    fn apply(&mut self, want: NetWant) {
        let want = want.and(self.supported());
        if want.filter
            && self.proxy.is_none()
            && self.last_proxy_try.elapsed() > Duration::from_secs(10)
        {
            self.start_proxy();
        }
        let ports = self.proxy.as_ref().map(Proxy::ports);
        // Somebody may have flushed or altered the ruleset; check now and then.
        let recheck = want.any() && self.last_check.elapsed() > RECHECK;
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        if !self.names.is_empty() && self.last_names_check.elapsed() > RECHECK {
            self.last_names_check = Instant::now();
            if state.names.is_none() {
                state.names = Some(NamesTask::Check(Arc::clone(&self.names)));
                self.shared.1.notify_all();
            }
        }
        let same_applied =
            state.applied == Some(want) && (!want.filter || ports == state.applied_ports);
        let same_queued = state
            .pending
            .as_ref()
            .is_some_and(|r| r.want == want && (!want.filter || r.cfg.filter == ports))
            || (state.pending.is_none()
                && state
                    .in_flight
                    .as_ref()
                    .is_some_and(|(w, p)| *w == want && (!want.filter || *p == ports)));
        if (same_applied || same_queued) && !recheck {
            return;
        }
        self.last_check = Instant::now();
        state.pending = Some(NetRequest {
            cfg: netfilter::Config {
                uid_min: self.uid_min,
                filter: ports,
            },
            want,
        });
        drop(state);
        self.shared.1.notify_all();
    }

    fn set_blocked(&mut self, rules: WebRules, meta: HashMap<String, BlockMeta>) {
        if let Some(p) = &self.proxy {
            p.set_blocked(rules.clone(), meta.clone());
        }
        self.rules = rules;
        self.blocked_meta = meta;
    }

    fn hide_names(&mut self, names: Vec<String>) {
        self.names = names.into();
        self.last_names_check = Instant::now();
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        state.names = Some(NamesTask::Set(Arc::clone(&self.names)));
        drop(state);
        self.shared.1.notify_all();
    }

    fn set_metered(&mut self, rules: HashMap<String, WebRules>) {
        if let Some(p) = &self.proxy {
            p.set_metered(rules.clone());
        }
        self.metered = rules;
    }

    fn active_metered_blocks(&self) -> HashSet<String> {
        self.proxy
            .as_ref()
            .map(Proxy::active_metered_blocks)
            .unwrap_or_default()
    }

    fn drain_site_blocks(&mut self) -> Vec<SiteBlockEvent> {
        self.proxy
            .as_ref()
            .map(Proxy::drain_refusals)
            .unwrap_or_default()
    }

    fn status(&self) -> NetStatus {
        let state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let applied = state.applied.unwrap_or_default();
        let firewall_error = state.firewall_error.clone();
        drop(state);
        NetStatus {
            firewall_available: true,
            doh_blocked: applied.doh,
            filtering: applied.filter,
            tunnels_blocked: applied.tunnels,
            filtered_connections: self.proxy.as_ref().map(|p| p.refused()).unwrap_or(0),
            error: firewall_error.or_else(|| self.proxy_error.clone()),
        }
    }

    fn drain_blocked_websites(&mut self) -> BlockedWebsiteCounts {
        self.proxy
            .as_ref()
            .map(Proxy::drain_blocked_counts)
            .unwrap_or_default()
    }

    fn drain_blocked_websites_attributed(&mut self) -> AttributedBlockedWebsiteCounts {
        self.proxy
            .as_ref()
            .map(Proxy::drain_blocked_counts_attributed)
            .unwrap_or_default()
    }

    fn cleanup(&mut self) {
        self.names = Arc::new([]);
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return;
        }
        state.pending = None;
        state.names = None;
        state.cleanup_requested = true;
        cvar.notify_all();
        while state.cleanup_requested && !state.shutdown {
            state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[cfg(test)]
mod tests;

//! nftables rules plus the transparent filter, as a [`NetGuard`].

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use deepwork_core::protocol::NetStatus;

use super::netfilter::{self, FilterPorts};
use super::proxy::Proxy;
use crate::platform::{NetGuard, NetWant, Options};
use crate::webfilter::{BlockMeta, SiteBlockEvent, WebRules};

trait Firewall: Send {
    fn matches(&self, cfg: &netfilter::Config, want: NetWant) -> bool;
    fn apply(&self, cfg: &netfilter::Config, want: NetWant) -> Result<(), String>;
    fn remove(&self);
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
    applied: Option<NetWant>,
    applied_ports: Option<FilterPorts>,
    last_check: Instant,
    firewall_error: Option<String>,
    firewall: Box<dyn Firewall>,
}

impl LinuxNet {
    pub fn new(opts: &Options) -> Self {
        let mut net = Self::with_firewall(opts, Box::new(NftFirewall));
        net.start_proxy();
        net
    }

    fn with_firewall(opts: &Options, firewall: Box<dyn Firewall>) -> Self {
        LinuxNet {
            uid_min: opts.filter_uid_min,
            requested_ports: opts.filter_ports,
            proxy: None,
            proxy_error: None,
            last_proxy_try: Instant::now(),
            rules: WebRules::default(),
            blocked_meta: HashMap::new(),
            applied: None,
            applied_ports: None,
            last_check: Instant::now(),
            firewall_error: None,
            firewall,
        }
    }

    fn start_proxy(&mut self) {
        self.last_proxy_try = Instant::now();
        let (tls, http) = self.requested_ports;
        match Proxy::start(tls, http) {
            Ok(p) => {
                p.set_blocked(self.rules.clone(), self.blocked_meta.clone());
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
        let recheck = want.any() && self.last_check.elapsed() > Duration::from_secs(10);
        let same = self.applied == Some(want) && (!want.filter || ports == self.applied_ports);
        if same && !recheck {
            return;
        }
        self.last_check = Instant::now();
        let cfg = netfilter::Config {
            uid_min: self.uid_min,
            filter: ports,
        };
        if same && self.firewall.matches(&cfg, want) {
            return;
        }
        match self.firewall.apply(&cfg, want) {
            Ok(()) => {
                self.applied = Some(want);
                self.applied_ports = ports;
                self.firewall_error = None;
            }
            Err(e) => {
                eprintln!("deepwork: firewall update failed: {e}");
                self.firewall_error = Some(format!("Firewall rules could not be applied: {e}"));
                self.applied = None;
            }
        }
    }

    fn set_blocked(&mut self, rules: WebRules, meta: HashMap<String, BlockMeta>) {
        if let Some(p) = &self.proxy {
            p.set_blocked(rules.clone(), meta.clone());
        }
        self.rules = rules;
        self.blocked_meta = meta;
    }

    fn drain_site_blocks(&mut self) -> Vec<SiteBlockEvent> {
        self.proxy
            .as_ref()
            .map(Proxy::drain_refusals)
            .unwrap_or_default()
    }

    fn status(&self) -> NetStatus {
        let applied = self.applied.unwrap_or_default();
        NetStatus {
            firewall_available: true,
            doh_blocked: applied.doh,
            filtering: applied.filter,
            tunnels_blocked: applied.tunnels,
            filtered_connections: self.proxy.as_ref().map(|p| p.refused()).unwrap_or(0),
            error: self
                .firewall_error
                .clone()
                .or_else(|| self.proxy_error.clone()),
        }
    }

    fn drain_blocked_websites(&mut self) -> BTreeMap<String, u32> {
        self.proxy
            .as_ref()
            .map(Proxy::drain_blocked_counts)
            .unwrap_or_default()
    }

    fn cleanup(&mut self) {
        self.firewall.remove();
        self.applied = Some(NetWant::default());
    }
}

#[cfg(test)]
mod tests;

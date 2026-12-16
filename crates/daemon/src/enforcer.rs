//! Applies a [`Plan`] to the system through the [`Platform`]. Features the
//! platform doesn't have are skipped.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::net::{IpAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use deepwork_core::doh::DOH_HOSTS;
use deepwork_core::protocol::{Capabilities, HardcoreStatus, NetStatus};

use crate::browser::Policies;
use crate::hosts;
use crate::platform::{NetWant, Options, Platform};
use crate::procs::Killer;
use crate::state::Plan;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HostsStat {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    ino: u64,
}

impl HostsStat {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let modified = meta.modified().ok()?;
        Some(Self {
            len: meta.len(),
            modified,
            #[cfg(unix)]
            ino: std::os::unix::fs::MetadataExt::ino(&meta),
        })
    }
}

pub struct Enforcer {
    platform: Platform,
    hosts_path: Option<PathBuf>,
    policies: Option<Policies>,
    killer: Option<Killer>,
    last_domains: Option<BTreeSet<String>>,
    last_priority: Option<Vec<String>>,
    last_doh: bool,
    cached_section: Option<String>,
    last_hosts_stat: Option<HostsStat>,
    last_hosts_check: Instant,
    last_lock: Option<Instant>,
    hardcore_until: f64,
    /// Addresses of newly blocked sites whose connections are being cut,
    /// since when, and how many of [`CUT_AT`] are done.
    cutting: Option<(BTreeSet<IpAddr>, Instant, usize)>,
}

/// When open connections to newly blocked sites are cut (seconds after the
/// block started). A page that reconnects right away may still reach the
/// site while DNS caches catch up with the hosts file, so it is repeated a
/// few times. Not more often: the addresses can be shared with other sites.
const CUT_AT: [u64; 6] = [0, 2, 5, 15, 30, 60];

impl Enforcer {
    pub fn new(mut platform: Platform, opts: &Options) -> Self {
        let policies = platform.browsers.take().map(|layout| Policies {
            layout,
            root: opts.root.clone(),
            state_dir: opts.state_dir.clone(),
            sandbox: opts.sandbox,
        });
        let killer = platform.processes.take().map(Killer::new);
        Self {
            hosts_path: platform.system.hosts_file(),
            platform,
            policies,
            killer,
            last_domains: None,
            last_priority: None,
            last_doh: false,
            cached_section: None,
            last_hosts_stat: None,
            last_hosts_check: Instant::now(),
            last_lock: None,
            hardcore_until: 0.0,
            cutting: None,
        }
    }

    /// What this platform supports (taken before the pieces were moved in).
    pub fn capabilities(&self) -> Capabilities {
        let mut caps = self.platform.capabilities();
        caps.browser_policies = self.policies.is_some();
        caps.apps = self.killer.is_some();
        caps.app_allowlist = self.killer.as_ref().is_some_and(Killer::knows_apps);
        caps
    }

    pub fn boot_id(&self) -> String {
        self.platform.system.boot_id().unwrap_or_default()
    }

    /// Returns `(app, block)` pairs that were just closed.
    pub fn apply(&mut self, plan: &Plan) -> Vec<(String, String)> {
        // The order matters too: it decides which domains get subdomains in
        // the hosts file and a place in Chromium's blocklist.
        let changed =
            self.last_priority.as_ref() != Some(&plan.priority) || self.last_doh != plan.block_doh;
        let force_hosts = changed || self.cached_section.is_none();
        if force_hosts || self.last_hosts_check.elapsed() > Duration::from_secs(5) {
            self.last_hosts_check = Instant::now();
            if force_hosts {
                let exact: &[&str] = if plan.block_doh { DOH_HOSTS } else { &[] };
                self.cached_section = Some(hosts::render_section(&plan.priority, exact));
            }
            // Resolve before the hosts file hides the real addresses, so open
            // connections to those sites can be cut afterwards.
            let ips = if changed {
                let added: BTreeSet<String> = match &self.last_domains {
                    Some(old) => plan.domains.difference(old).cloned().collect(),
                    None => plan.domains.clone(),
                };
                if !added.is_empty() {
                    resolve(&added)
                } else {
                    vec![]
                }
            } else {
                vec![]
            };
            match self.sync_hosts(force_hosts) {
                Ok(true) => self.platform.system.flush_dns(),
                Ok(false) => {}
                Err(e) => eprintln!("deepwork: cannot update the hosts file: {e}"),
            }
            if changed {
                if let Some(p) = &self.policies
                    && let Err(e) = p.apply(&plan.priority)
                {
                    eprintln!("deepwork: cannot update browser policies: {e}");
                }
                // Stop cutting once a site is unblocked again.
                if self
                    .last_domains
                    .as_ref()
                    .is_some_and(|old| !old.is_subset(&plan.domains))
                {
                    self.cutting = None;
                }
                if !ips.is_empty() {
                    let mut set = self.cutting.take().map(|c| c.0).unwrap_or_default();
                    set.extend(ips);
                    self.cutting = Some((set, Instant::now(), 0));
                }
                self.last_domains = Some(plan.domains.clone());
                self.last_priority = Some(plan.priority.clone());
                self.last_doh = plan.block_doh;
                if let Some(net) = self.platform.net.as_mut() {
                    let mut set: HashSet<String> = plan.domains.iter().cloned().collect();
                    if plan.block_doh {
                        set.extend(DOH_HOSTS.iter().map(|h| (*h).to_string()));
                    }
                    net.set_blocked(set);
                }
            }
        }
        if let Some((ips, since, done)) = &mut self.cutting
            && since.elapsed() >= Duration::from_secs(CUT_AT[*done])
        {
            let ips: Vec<IpAddr> = ips.iter().copied().collect();
            self.platform.system.cut_connections(&ips);
            *done += 1;
            if *done == CUT_AT.len() {
                self.cutting = None;
            }
        }
        if let Some(net) = self.platform.net.as_mut() {
            net.apply(NetWant {
                doh: plan.block_doh,
                filter: plan.https_filter,
                tunnels: plan.block_tunnels,
            });
        }
        if let Some(admin) = self.platform.admin.as_mut() {
            admin.apply(plan.hardcore_until);
        }
        self.hardcore_until = plan.hardcore_until;

        if plan.frozen
            && self
                .last_lock
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.last_lock = Some(Instant::now());
            self.platform.system.lock_screen();
        }

        match self.killer.as_mut() {
            Some(k) => k.enforce(&plan.apps),
            None => vec![],
        }
    }

    pub fn net_status(&self) -> NetStatus {
        self.platform
            .net
            .as_ref()
            .map(|n| n.status())
            .unwrap_or_default()
    }

    pub fn hardcore_status(&self) -> HardcoreStatus {
        HardcoreStatus {
            until: self.hardcore_until,
            warnings: self
                .platform
                .admin
                .as_ref()
                .map(|a| a.warnings())
                .unwrap_or_default(),
        }
    }

    /// Returns whether the file was rewritten. A file that can't be read is
    /// left alone, and one that isn't UTF-8 keeps its bytes.
    fn sync_hosts(&mut self, force: bool) -> std::io::Result<bool> {
        let Some(path) = &self.hosts_path else {
            return Ok(false);
        };
        if !force
            && let Some(prev) = self.last_hosts_stat
            && HostsStat::of(path) == Some(prev)
        {
            return Ok(false);
        }
        self.last_hosts_stat = None;
        let current = match fs::read(path) {
            Ok(bytes) => hosts::from_bytes(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let section = self.cached_section.as_deref().unwrap_or("");
        // Nothing of ours to add or take out: don't touch the file at all.
        if section.is_empty() && !hosts::has_section(&current) {
            self.last_hosts_stat = HostsStat::of(path);
            return Ok(false);
        }
        let wanted = hosts::apply_section(&current, section);
        if wanted == current {
            self.last_hosts_stat = HostsStat::of(path);
            return Ok(false);
        }
        crate::write_atomic(path, &hosts::to_bytes(&wanted), 0o644)?;
        self.last_hosts_stat = HostsStat::of(path);
        Ok(true)
    }

    /// Undo everything (service uninstall).
    pub fn cleanup(&mut self) -> std::io::Result<()> {
        if let Some(admin) = self.platform.admin.as_mut() {
            admin.release();
        }
        self.cached_section = None;
        self.last_hosts_stat = None;
        self.sync_hosts(true)?;
        self.last_hosts_stat = None;
        if let Some(net) = self.platform.net.as_mut() {
            net.cleanup();
        }
        match &self.policies {
            Some(p) => p.cleanup(),
            None => Ok(()),
        }
    }
}

fn resolve(domains: &BTreeSet<String>) -> Vec<IpAddr> {
    let (tx, rx) = mpsc::channel();
    let hosts: Vec<String> = domains
        .iter()
        .flat_map(|d| [d.clone(), format!("www.{d}")])
        .collect();
    std::thread::spawn(move || {
        let mut ips = BTreeSet::new();
        for h in hosts {
            if let Ok(addrs) = (h.as_str(), 443).to_socket_addrs() {
                ips.extend(
                    addrs
                        .map(|a| a.ip())
                        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified()),
                );
            }
        }
        let _ = tx.send(ips.into_iter().collect());
    });
    rx.recv_timeout(Duration::from_secs(3)).unwrap_or_default()
}

#[cfg(test)]
mod tests;

//! Applies a [`Plan`] to the system through the [`Platform`]. Features the
//! platform doesn't have are skipped.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::net::{IpAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

use deepwork_core::doh::DOH_HOSTS;
use deepwork_core::protocol::{BrowserPolicyStatus, Capabilities, HardcoreStatus, NetStatus};

use crate::browser::{Policies, PolicyOptions};
use crate::hosts;
use crate::platform::{
    AttributedBlockedWebsiteCounts, BlockedWebsiteCounts, NetWant, Options, Platform, UserActivity,
    WindowClose,
};
use crate::procs::Killer;
use crate::state::{Plan, PlanAllowlist};
use crate::webfilter::{AllowlistRule, BlockMeta, SiteBlockEvent, WebRules};

/// Enforcement events produced during a single [`Enforcer::apply_shared`] tick.
#[derive(Debug, Default)]
pub struct ApplyOutcome {
    /// `(app, block)` pairs that were just closed.
    pub kills: Vec<(String, String)>,
    /// Throttled blocked-site refusals drained from the web filter.
    pub site_blocks: Vec<SiteBlockEvent>,
    /// Usage-limited block ids with active app or website usage on this tick.
    pub active_metered_blocks: HashSet<String>,
    /// Throttled window-title close events produced by the platform window guard.
    pub window_closes: Vec<WindowClose>,
}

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

/// Maximum number of newly blocked domains resolved per cut cycle (selected in
/// [`Plan::priority`] order) so large imported blocklists cannot queue tens of
/// thousands of DNS lookups.
const MAX_RESOLVE_DOMAINS: usize = 100;

/// Upper bound on reusable DNS resolver worker threads.
const RESOLVER_WORKERS: usize = 8;

/// Maximum time newly added in-flight domains are deferred from `/etc/hosts`
/// while waiting for their real addresses to resolve for connection cutting.
const HOSTS_DEFER_DEADLINE: Duration = Duration::from_secs(2);

/// Maximum time workers continue pulling hostnames from a single resolve batch.
const RESOLVE_BATCH_DEADLINE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Default)]
struct PlanDiff {
    browser_priority_changed: bool,
    browser_exceptions_changed: bool,
    browser_options_changed: bool,
    allow_changed: bool,
    allowed_priority_changed: bool,
    doh_changed: bool,
    meta_changed: bool,
    meter_websites_changed: bool,
    changed: bool,
    unblocked: bool,
}

#[derive(Debug, Clone, Copy)]
struct DnsReconcileOutcome {
    added_deferred: bool,
    hosts_deferral_ended: bool,
}

#[derive(Default)]
struct PlanSnapshot {
    last_plan: Option<Arc<Plan>>,
    last_domains: Option<BTreeSet<String>>,
    last_domain_meta: Option<BTreeMap<String, BlockMeta>>,
    last_priority: Option<Vec<String>>,
    last_allow_domains: Option<Vec<PlanAllowlist>>,
    last_meter_websites: Option<HashMap<String, WebRules>>,
    last_doh: bool,
}

struct HostsSyncState {
    hosts_path: Option<PathBuf>,
    cached_section: Option<Vec<u8>>,
    last_hosts_stat: Option<HostsStat>,
    last_hosts_check: Instant,
}

impl HostsSyncState {
    fn new(hosts_path: Option<PathBuf>) -> Self {
        Self {
            hosts_path,
            cached_section: None,
            last_hosts_stat: None,
            last_hosts_check: Instant::now(),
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
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let section = self.cached_section.as_deref().unwrap_or(&[]);
        // Nothing of ours to add or take out: don't touch the file at all.
        if section.is_empty() && !hosts::has_section_bytes(&current) {
            self.last_hosts_stat = HostsStat::of(path);
            return Ok(false);
        }
        let wanted = hosts::apply_section_bytes(&current, section);
        if wanted == current {
            self.last_hosts_stat = HostsStat::of(path);
            return Ok(false);
        }
        crate::write_atomic(path, &wanted, 0o644)?;
        self.last_hosts_stat = HostsStat::of(path);
        Ok(true)
    }

    fn cleanup(&mut self) -> std::io::Result<()> {
        self.cached_section = None;
        self.last_hosts_stat = None;
        self.sync_hosts(true)?;
        self.last_hosts_stat = None;
        Ok(())
    }
}

struct PolicySyncState {
    policies: Option<Policies>,
    last_browser_priority: Option<Vec<String>>,
    last_browser_exceptions: Option<Vec<String>>,
    last_allowed_priority: Option<Vec<String>>,
    last_policy_options: Option<PolicyOptions>,
    last_policies_check: Instant,
    policies_dirty: bool,
}

impl PolicySyncState {
    fn new(policies: Option<Policies>) -> Self {
        Self {
            policies,
            last_browser_priority: None,
            last_browser_exceptions: None,
            last_allowed_priority: None,
            last_policy_options: None,
            last_policies_check: Instant::now(),
            policies_dirty: false,
        }
    }

    fn cleanup(&mut self) -> std::io::Result<()> {
        match &self.policies {
            Some(p) => {
                p.cleanup()?;
                self.policies_dirty = false;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

struct DnsCutState {
    resolver: Resolver,
    /// Generation of the active background lookup batch whose results are still
    /// accepted into `cutting`.
    active_resolve_gen: Option<u64>,
    /// Addresses of newly blocked sites whose connections are being cut,
    /// since when, and how many of [`CUT_AT`] are done.
    cutting: Option<(BTreeSet<IpAddr>, Instant, usize)>,
    /// Deadline until which `/etc/hosts` updates are deferred while the active
    /// background DNS lookup batch resolves newly added domains.
    deferred_hosts: Option<Instant>,
    hosts_defer_deadline: Duration,
}

impl DnsCutState {
    fn new(resolver: Resolver, hosts_defer_deadline: Duration) -> Self {
        Self {
            resolver,
            active_resolve_gen: None,
            cutting: None,
            deferred_hosts: None,
            hosts_defer_deadline,
        }
    }

    fn cancel(&mut self) {
        self.resolver.cancel();
        self.active_resolve_gen = None;
        self.deferred_hosts = None;
        self.cutting = None;
    }

    fn drain_resolver(&mut self, out: &mut Vec<IpAddr>) -> bool {
        let mut finished = false;
        while let Ok(msg) = self.resolver.try_recv() {
            match msg {
                ResolveMsg::Ips { generation, ips }
                    if Some(generation) == self.active_resolve_gen =>
                {
                    out.extend(ips);
                }
                ResolveMsg::Done { generation } if Some(generation) == self.active_resolve_gen => {
                    self.active_resolve_gen = None;
                    finished = true;
                }
                ResolveMsg::Ips { .. } | ResolveMsg::Done { .. } => {}
            }
        }
        finished
    }
}

pub struct Enforcer {
    platform: Platform,
    killer: Option<Killer>,
    plan_snapshot: PlanSnapshot,
    hosts: HostsSyncState,
    policies: PolicySyncState,
    dns_cut: DnsCutState,
    last_lock: Option<Instant>,
    last_lock_error: Option<String>,
    last_window_report: HashMap<(String, String), Instant>,
    hardcore_until: f64,
}

/// When open connections to newly blocked sites are cut (seconds after the
/// block started). A page that reconnects may still reach the site as long
/// as the browser remembers its address: for a minute, and Firefox on
/// Windows for as long as the site allows, which is rarely more than five
/// minutes. Firefox even uses an address once more after that time, hence
/// the cuts soon after each other at both points. Not more often: the
/// addresses can be shared with other sites.
const CUT_AT: [u64; 10] = [0, 2, 5, 15, 30, 62, 67, 125, 305, 310];

impl Enforcer {
    pub fn new(platform: Platform, opts: &Options) -> Self {
        Self::with_resolver(
            platform,
            opts,
            Resolver::new(
                Arc::new(system_lookup),
                RESOLVER_WORKERS,
                RESOLVE_BATCH_DEADLINE,
            ),
            HOSTS_DEFER_DEADLINE,
        )
    }

    fn with_resolver(
        mut platform: Platform,
        opts: &Options,
        resolver: Resolver,
        hosts_defer_deadline: Duration,
    ) -> Self {
        let policies = platform.browsers.take().map(|layout| {
            Policies::new(
                layout,
                opts.root.clone(),
                opts.state_dir.clone(),
                opts.sandbox,
            )
        });
        let killer = platform.processes.take().map(Killer::new);
        let hosts_path = platform.system.hosts_file();
        Self {
            platform,
            killer,
            plan_snapshot: PlanSnapshot::default(),
            hosts: HostsSyncState::new(hosts_path),
            policies: PolicySyncState::new(policies),
            dns_cut: DnsCutState::new(resolver, hosts_defer_deadline),
            last_lock: None,
            last_lock_error: None,
            last_window_report: HashMap::new(),
            hardcore_until: 0.0,
        }
    }

    /// What this platform supports (taken before the pieces were moved in).
    pub fn capabilities(&self) -> Capabilities {
        let mut caps = self.platform.capabilities();
        caps.chromium_policies = self
            .policies
            .policies
            .as_ref()
            .is_some_and(|p| p.layout.has_chromium());
        caps.firefox_policies = self
            .policies
            .policies
            .as_ref()
            .is_some_and(|p| p.layout.has_firefox());
        caps.browser_policies = caps.chromium_policies || caps.firefox_policies;
        caps.website_allowlist = caps.browser_policies || caps.https_filter;
        caps.website_allowlist_network = caps.https_filter;
        caps.apps = self.killer.is_some();
        caps.app_allowlist = self.killer.as_ref().is_some_and(Killer::knows_apps);
        caps.usage_limit_apps = caps.apps;
        caps.usage_limit_websites = caps.https_filter;
        caps
    }

    /// See [`Platform::refresh_session_capabilities`].
    pub fn refresh_session_capabilities(&self, caps: &mut Capabilities) {
        self.platform.refresh_session_capabilities(caps);
    }

    pub fn boot_id(&self) -> String {
        self.platform.system.boot_id().unwrap_or_default()
    }

    /// Current OS user activity (session lock and idle duration), if available.
    pub fn user_activity(&mut self) -> Option<UserActivity> {
        self.platform.system.user_activity().or_else(|| {
            self.platform
                .windows
                .as_mut()
                .and_then(|w| w.user_activity())
        })
    }

    /// Apply `plan` and return any newly closed apps and blocked-site refusals.
    #[cfg(test)]
    pub fn apply(&mut self, plan: &Plan) -> ApplyOutcome {
        self.plan_snapshot.last_plan = None;
        let diff = self.diff_plan(plan);
        self.apply_with_diff(plan, diff)
    }

    /// Apply a shared `Arc<Plan>`, skipping [`Self::diff_plan`] in `O(1)` when
    /// it points to the same cached plan as the previous tick.
    pub fn apply_shared(&mut self, plan: &Arc<Plan>) -> ApplyOutcome {
        if self
            .plan_snapshot
            .last_plan
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, plan))
        {
            return self.apply_with_diff(plan, PlanDiff::default());
        }
        let diff = self.diff_plan(plan);
        let outcome = self.apply_with_diff(plan, diff);
        self.plan_snapshot.last_plan = Some(Arc::clone(plan));
        outcome
    }

    fn apply_with_diff(&mut self, plan: &Plan, diff: PlanDiff) -> ApplyOutcome {
        let dns = self.reconcile_dns_resolution(plan, diff);
        self.reconcile_hosts(plan, diff, dns);
        self.reconcile_web_rules(plan, diff);
        self.reconcile_browser_policies(plan, diff);
        self.cut_due_connections();
        self.apply_platform_guards(plan)
    }

    fn diff_plan(&self, plan: &Plan) -> PlanDiff {
        // The order matters too: it decides which domains get subdomains in
        // the hosts file and a place in Chromium's blocklist.
        let browser_priority = plan.effective_browser_priority();
        let priority_changed = self.plan_snapshot.last_priority.as_ref() != Some(&plan.priority);
        let browser_priority_changed =
            self.policies.last_browser_priority.as_deref() != Some(browser_priority);
        let browser_exceptions_changed =
            self.policies.last_browser_exceptions.as_ref() != Some(&plan.browser_exceptions);
        let policy_options = PolicyOptions {
            defer_firefox_url_filter: plan.defer_firefox_url_filter,
        };
        let browser_options_changed = self.policies.last_policy_options != Some(policy_options);
        let allow_changed =
            self.plan_snapshot.last_allow_domains.as_ref() != Some(&plan.allow_domains);
        let allowed_priority_changed =
            self.policies.last_allowed_priority.as_ref() != Some(&plan.allowed_priority);
        let doh_changed = self.plan_snapshot.last_doh != plan.block_doh;
        let meta_changed = self.plan_snapshot.last_domain_meta.as_ref() != Some(&plan.domain_meta);
        let meter_websites_changed =
            self.plan_snapshot.last_meter_websites.as_ref() != Some(&plan.meter_websites);
        let changed = priority_changed || doh_changed;
        let unblocked = changed
            && self
                .plan_snapshot
                .last_domains
                .as_ref()
                .is_some_and(|old| !old.is_subset(&plan.domains));
        PlanDiff {
            browser_priority_changed,
            browser_exceptions_changed,
            browser_options_changed,
            allow_changed,
            allowed_priority_changed,
            doh_changed,
            meta_changed,
            meter_websites_changed,
            changed,
            unblocked,
        }
    }

    fn reconcile_dns_resolution(&mut self, plan: &Plan, diff: PlanDiff) -> DnsReconcileOutcome {
        let mut resolved_ips = Vec::new();
        let mut resolve_done = false;

        if diff.unblocked {
            // Stop cutting and cancel in-flight lookups once any site is unblocked.
            self.dns_cut.cancel();
            self.platform.system.cut_connections(&[]);
        } else {
            // Drain any results that arrived since the previous tick before
            // starting a new lookup batch that would supersede the current one.
            resolve_done = self.dns_cut.drain_resolver(&mut resolved_ips);
        }

        let mut added_deferred = false;
        if diff.changed {
            let added: Vec<String> = plan
                .priority
                .iter()
                .filter(|d| {
                    self.plan_snapshot
                        .last_domains
                        .as_ref()
                        .is_none_or(|old| !old.contains(*d))
                })
                .take(MAX_RESOLVE_DOMAINS)
                .cloned()
                .collect();
            if !added.is_empty() {
                // Start resolving before `/etc/hosts` hides the real addresses,
                // without blocking the enforcement loop.
                let generation = self.dns_cut.resolver.submit(&added);
                self.dns_cut.active_resolve_gen = Some(generation);
                self.dns_cut.deferred_hosts =
                    Some(Instant::now() + self.dns_cut.hosts_defer_deadline);
                added_deferred = true;
                resolve_done = self.dns_cut.drain_resolver(&mut resolved_ips);
            }
        }

        if !resolved_ips.is_empty() {
            match &mut self.dns_cut.cutting {
                Some((set, since, done)) => {
                    let prev_len = set.len();
                    set.extend(resolved_ips);
                    if set.len() > prev_len {
                        *since = Instant::now();
                        *done = 0;
                    }
                }
                None => {
                    let set: BTreeSet<IpAddr> = resolved_ips.into_iter().collect();
                    self.dns_cut.cutting = Some((set, Instant::now(), 0));
                }
            }
        }

        let mut hosts_deferral_ended = false;
        if let Some(deadline) = self.dns_cut.deferred_hosts
            && (resolve_done || Instant::now() >= deadline)
        {
            self.dns_cut.deferred_hosts = None;
            hosts_deferral_ended = true;
        }

        DnsReconcileOutcome {
            added_deferred,
            hosts_deferral_ended,
        }
    }

    fn reconcile_hosts(&mut self, plan: &Plan, diff: PlanDiff, dns: DnsReconcileOutcome) {
        let defer_hosts_write = self.dns_cut.deferred_hosts.is_some()
            && !diff.unblocked
            && !(diff.doh_changed && !dns.added_deferred);
        let force_hosts =
            diff.changed || dns.hosts_deferral_ended || self.hosts.cached_section.is_none();
        if !defer_hosts_write
            && (force_hosts || self.hosts.last_hosts_check.elapsed() > Duration::from_secs(5))
        {
            self.hosts.last_hosts_check = Instant::now();
            if force_hosts {
                self.dns_cut.deferred_hosts = None;
                let exact: &[&str] = if plan.block_doh { DOH_HOSTS } else { &[] };
                self.hosts.cached_section =
                    Some(hosts::render_section_bytes(&plan.priority, exact));
                if let Some(net) = self.platform.net.as_mut() {
                    net.hide_names(hosts::main_names(&plan.priority, exact));
                }
            }
            match self.hosts.sync_hosts(force_hosts) {
                Ok(true) => self.platform.system.flush_dns(),
                Ok(false) => {}
                Err(e) => eprintln!("deepwork: cannot update the hosts file: {e}"),
            }
        }
        if diff.changed {
            self.plan_snapshot.last_domains = Some(plan.domains.clone());
            self.plan_snapshot.last_priority = Some(plan.priority.clone());
            self.plan_snapshot.last_doh = plan.block_doh;
        }
    }

    fn reconcile_web_rules(&mut self, plan: &Plan, diff: PlanDiff) {
        if diff.changed || diff.allow_changed || diff.meta_changed {
            self.plan_snapshot.last_allow_domains = Some(plan.allow_domains.clone());
            self.plan_snapshot.last_domain_meta = Some(plan.domain_meta.clone());
            if let Some(net) = self.platform.net.as_mut() {
                let mut blocked: HashSet<String> = plan.domains.iter().cloned().collect();
                if plan.block_doh {
                    blocked.extend(DOH_HOSTS.iter().map(|h| (*h).to_string()));
                }
                let allowlists: Vec<AllowlistRule> = plan
                    .allow_domains
                    .iter()
                    .map(|allow| AllowlistRule {
                        id: allow.block_id.clone(),
                        domains: allow.domains.iter().cloned().collect(),
                        meta: allow.meta.clone(),
                    })
                    .collect();
                let meta: HashMap<String, BlockMeta> = plan
                    .domain_meta
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                net.set_blocked(
                    WebRules {
                        blocked,
                        allowlists,
                    },
                    meta,
                );
            }
        }
        if diff.meter_websites_changed {
            self.plan_snapshot.last_meter_websites = Some(plan.meter_websites.clone());
            if let Some(net) = self.platform.net.as_mut() {
                net.set_metered(plan.meter_websites.clone());
            }
        }
    }

    fn reconcile_browser_policies(&mut self, plan: &Plan, diff: PlanDiff) {
        let browser_priority = plan.effective_browser_priority();
        let allow_active = !plan.allow_domains.is_empty();
        let allowed_arg = allow_active.then_some(plan.allowed_priority.as_slice());
        let waits_for_firefox = self
            .policies
            .policies
            .as_ref()
            .is_some_and(Policies::waits_for_firefox);
        let periodic_policies = (!browser_priority.is_empty() || allow_active || waits_for_firefox)
            && self.policies.last_policies_check.elapsed() > Duration::from_secs(5);
        let policy_options = PolicyOptions {
            defer_firefox_url_filter: plan.defer_firefox_url_filter,
        };
        if let Some(p) = &self.policies.policies
            && (diff.browser_priority_changed
                || diff.browser_exceptions_changed
                || diff.browser_options_changed
                || diff.allow_changed
                || diff.allowed_priority_changed
                || self.policies.policies_dirty
                || periodic_policies)
        {
            self.policies.last_policies_check = Instant::now();
            let processes = self.killer.as_ref().map(Killer::process_table);
            match p.apply_with_options_and_processes(
                browser_priority,
                allowed_arg,
                &plan.browser_exceptions,
                policy_options,
                processes,
            ) {
                Ok(()) => {
                    self.policies.policies_dirty = false;
                    self.policies.last_browser_priority = Some(browser_priority.to_vec());
                    self.policies.last_browser_exceptions = Some(plan.browser_exceptions.clone());
                    self.policies.last_allowed_priority = Some(plan.allowed_priority.clone());
                    self.policies.last_policy_options = Some(policy_options);
                }
                Err(e) => {
                    self.policies.policies_dirty = true;
                    eprintln!("deepwork: cannot update browser policies: {e}");
                }
            }
        }
    }

    fn cut_due_connections(&mut self) {
        if let Some((ips, since, done)) = &mut self.dns_cut.cutting
            && since.elapsed() >= Duration::from_secs(CUT_AT[*done])
        {
            let ips: Vec<IpAddr> = ips.iter().copied().collect();
            self.platform.system.cut_connections(&ips);
            *done += 1;
            if *done == CUT_AT.len() {
                self.dns_cut.cutting = None;
            }
        }
    }

    fn apply_platform_guards(&mut self, plan: &Plan) -> ApplyOutcome {
        let (site_blocks, mut active_metered_blocks) = if let Some(net) = self.platform.net.as_mut()
        {
            net.apply(NetWant {
                doh: plan.block_doh,
                filter: plan.https_filter,
                tunnels: plan.block_tunnels,
            });
            let active = if plan.meter_websites.is_empty() {
                HashSet::new()
            } else {
                net.active_metered_blocks()
            };
            (net.drain_site_blocks(), active)
        } else {
            (Vec::new(), HashSet::new())
        };
        if let Some(admin) = self.platform.admin.as_mut() {
            admin.apply(plan.hardcore_until);
        }
        self.hardcore_until = plan.hardcore_until;

        if plan.frozen {
            if self
                .last_lock
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
            {
                self.last_lock = Some(Instant::now());
                let res = self.platform.system.lock_screen();
                if let Some(msg) = self.record_lock_result(res) {
                    eprintln!("deepwork: cannot lock the screen: {msg}");
                }
            }
        } else {
            self.last_lock = None;
            self.last_lock_error = None;
        }

        let foreground_pids = if !plan.meter_apps.is_empty() && plan.foreground_app_metering {
            self.platform
                .windows
                .as_mut()
                .and_then(|w| w.foreground_pids())
        } else {
            None
        };
        let (kills, active_app_blocks) = match self.killer.as_mut() {
            Some(k) => k.enforce_and_meter(&plan.apps, &plan.meter_apps, foreground_pids.as_ref()),
            None => (vec![], HashSet::new()),
        };
        active_metered_blocks.extend(active_app_blocks);
        let window_closes = self.enforce_window_titles(&plan.window_titles);
        ApplyOutcome {
            kills,
            site_blocks,
            active_metered_blocks,
            window_closes,
        }
    }

    fn enforce_window_titles(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
        const WINDOW_REPORT_THROTTLE: Duration = Duration::from_secs(10);
        if rules.is_empty() {
            self.last_window_report.clear();
            return Vec::new();
        }
        let Some(windows) = self.platform.windows.as_mut() else {
            return Vec::new();
        };
        let now = Instant::now();
        self.last_window_report
            .retain(|_, ts| now.duration_since(*ts) < WINDOW_REPORT_THROTTLE);
        let mut reported = Vec::new();
        for ev in windows.close_matching(rules) {
            let key = (ev.rule.to_lowercase(), ev.title.to_lowercase());
            let recent = self
                .last_window_report
                .get(&key)
                .is_some_and(|t| now.duration_since(*t) < WINDOW_REPORT_THROTTLE);
            if !recent {
                self.last_window_report.insert(key, now);
                reported.push(ev);
            }
        }
        reported
    }

    pub(crate) fn record_lock_result(&mut self, res: Result<(), String>) -> Option<&str> {
        match res {
            Ok(()) => {
                self.last_lock_error = None;
                None
            }
            Err(e) => {
                if self.last_lock_error.as_deref() == Some(e.as_str()) {
                    None
                } else {
                    self.last_lock_error = Some(e);
                    self.last_lock_error.as_deref()
                }
            }
        }
    }

    pub fn net_status(&self) -> NetStatus {
        self.platform
            .net
            .as_ref()
            .map(|n| n.status())
            .unwrap_or_default()
    }

    pub fn browser_policy_status(&self) -> BrowserPolicyStatus {
        self.policies
            .policies
            .as_ref()
            .map(Policies::status)
            .unwrap_or_default()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn drain_blocked_websites(&mut self) -> BlockedWebsiteCounts {
        self.platform
            .net
            .as_mut()
            .map(|n| n.drain_blocked_websites())
            .unwrap_or_default()
    }

    pub fn drain_blocked_websites_attributed(&mut self) -> AttributedBlockedWebsiteCounts {
        self.platform
            .net
            .as_mut()
            .map(|n| n.drain_blocked_websites_attributed())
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

    /// Undo everything (service uninstall).
    pub fn cleanup(&mut self) -> std::io::Result<()> {
        self.plan_snapshot.last_plan = None;
        self.dns_cut.cancel();
        self.platform.system.cut_connections(&[]);
        self.last_lock = None;
        self.last_lock_error = None;
        if let Some(admin) = self.platform.admin.as_mut() {
            admin.release();
        }
        self.hosts.cleanup()?;
        if let Some(net) = self.platform.net.as_mut() {
            net.cleanup();
        }
        self.policies.cleanup()
    }
}

type LookupFn = Arc<dyn Fn(&str) -> Vec<IpAddr> + Send + Sync>;

fn system_lookup(host: &str) -> Vec<IpAddr> {
    (host, 443)
        .to_socket_addrs()
        .map(|addrs| addrs.map(|a| a.ip()).collect())
        .unwrap_or_default()
}

struct ResolverState {
    queue: VecDeque<String>,
    generation: u64,
    deadline: Instant,
    remaining: usize,
    shutdown: bool,
}

enum ResolveMsg {
    Ips { generation: u64, ips: Vec<IpAddr> },
    Done { generation: u64 },
}

struct Resolver {
    shared: Arc<(Mutex<ResolverState>, Condvar)>,
    generation: Arc<AtomicU64>,
    tx: mpsc::Sender<ResolveMsg>,
    rx: mpsc::Receiver<ResolveMsg>,
    lookup: LookupFn,
    max_workers: usize,
    spawned_workers: usize,
    batch_deadline: Duration,
    #[cfg(test)]
    live_workers: Arc<std::sync::atomic::AtomicUsize>,
}

impl Resolver {
    fn new(lookup: LookupFn, max_workers: usize, batch_deadline: Duration) -> Self {
        let (tx, rx) = mpsc::channel();
        let state = ResolverState {
            queue: VecDeque::new(),
            generation: 0,
            deadline: Instant::now(),
            remaining: 0,
            shutdown: false,
        };
        Self {
            shared: Arc::new((Mutex::new(state), Condvar::new())),
            generation: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
            lookup,
            max_workers: max_workers.max(1),
            spawned_workers: 0,
            batch_deadline,
            #[cfg(test)]
            live_workers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    fn submit(&mut self, domains: &[String]) -> u64 {
        let hosts: VecDeque<String> = domains
            .iter()
            .flat_map(|d| [d.clone(), format!("www.{d}")])
            .collect();
        let needed = hosts.len().min(self.max_workers);
        while self.spawned_workers < needed {
            self.spawn_worker();
            self.spawned_workers += 1;
        }
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        state.generation = generation;
        state.deadline = Instant::now() + self.batch_deadline;
        state.remaining = hosts.len();
        state.queue = hosts;
        if state.remaining == 0 {
            let _ = self.tx.send(ResolveMsg::Done { generation });
        }
        drop(state);
        self.shared.1.notify_all();
        generation
    }

    fn cancel(&mut self) -> u64 {
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        state.generation = generation;
        state.queue.clear();
        state.remaining = 0;
        drop(state);
        while self.rx.try_recv().is_ok() {}
        generation
    }

    fn try_recv(&self) -> Result<ResolveMsg, mpsc::TryRecvError> {
        self.rx.try_recv()
    }

    fn spawn_worker(&self) {
        let shared = Arc::clone(&self.shared);
        let generation = Arc::clone(&self.generation);
        let tx = self.tx.clone();
        let lookup = Arc::clone(&self.lookup);
        #[cfg(test)]
        let live_workers = Arc::clone(&self.live_workers);
        #[cfg(test)]
        live_workers.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            #[cfg(test)]
            struct LiveGuard(Arc<std::sync::atomic::AtomicUsize>);
            #[cfg(test)]
            impl Drop for LiveGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            #[cfg(test)]
            let _guard = LiveGuard(live_workers);
            worker_loop(shared, generation, tx, lookup);
        });
    }
}

impl Drop for Resolver {
    fn drop(&mut self) {
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        self.generation.fetch_add(1, Ordering::SeqCst);
        state.shutdown = true;
        state.queue.clear();
        state.remaining = 0;
        drop(state);
        self.shared.1.notify_all();
    }
}

fn worker_loop(
    shared: Arc<(Mutex<ResolverState>, Condvar)>,
    generation: Arc<AtomicU64>,
    tx: mpsc::Sender<ResolveMsg>,
    lookup: LookupFn,
) {
    let (lock, cvar) = &*shared;
    loop {
        let (host, job_gen) = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(host) = state.queue.pop_front() {
                    if Instant::now() >= state.deadline {
                        let job_gen = state.generation;
                        let dropped = state.queue.len() + 1;
                        state.queue.clear();
                        state.remaining = state.remaining.saturating_sub(dropped);
                        if state.remaining == 0 {
                            let _ = tx.send(ResolveMsg::Done {
                                generation: job_gen,
                            });
                        }
                        continue;
                    }
                    break (host, state.generation);
                }
                state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };

        if generation.load(Ordering::Acquire) != job_gen {
            continue;
        }

        let ips: Vec<IpAddr> = lookup(&host)
            .into_iter()
            .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
            .collect();

        if generation.load(Ordering::Acquire) != job_gen {
            continue;
        }

        if !ips.is_empty() {
            let _ = tx.send(ResolveMsg::Ips {
                generation: job_gen,
                ips,
            });
        }

        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.generation == job_gen {
            state.remaining = state.remaining.saturating_sub(1);
            if state.remaining == 0 {
                let _ = tx.send(ResolveMsg::Done {
                    generation: job_gen,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;

//! Applies a [`Plan`] to the system through the [`Platform`]. Features the
//! platform doesn't have are skipped.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use deepwork_core::Held;
use deepwork_core::doh::DOH_HOSTS;
use deepwork_core::protocol::{BrowserPolicyStatus, Capabilities, HardcoreStatus, NetStatus};

use crate::browser::{Policies, Rules};
use crate::platform::{
    BlockedWebsiteCounts, NetWant, Options, Platform, UserActivity, WindowClose,
};
use crate::procs::{AppRules, Killer};
use crate::state::Plan;
use crate::webfilter::{AllowlistRule, SiteBlockEvent, WebRules};
use crate::{FileStamp, file_stamp, hosts};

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

/// How many newly blocked domains are looked up at once, the most important
/// ones first: large imported blocklists have tens of thousands.
const MAX_LOOKUPS: usize = 100;

/// How many threads look up domains.
const LOOKUP_WORKERS: usize = 8;

/// How long looking up a batch of domains may take, and how long the hosts
/// file waits for it.
const LOOKUP_TIME: Duration = Duration::from_secs(2);

/// How often files are checked while nothing changes.
const CHECK_EVERY: Duration = Duration::from_secs(5);

/// How often a frozen screen is locked again.
const LOCK_EVERY: Duration = Duration::from_secs(2);

/// How often closing the same window is reported.
const REPORT_WINDOW_EVERY: Duration = Duration::from_secs(10);

/// When open connections to newly blocked sites are cut (seconds after the
/// block started). A page that reconnects may still reach the site as long
/// as the browser remembers its address: for a minute, and Firefox on
/// Windows for as long as the site allows, which is rarely more than five
/// minutes. Firefox even uses an address once more after that time, hence
/// the cuts soon after each other at both points. Not more often: the
/// addresses can be shared with other sites.
const CUT_AT: [u64; 10] = [0, 2, 5, 15, 30, 62, 67, 125, 305, 310];

/// What is different in a plan.
#[derive(Clone, Copy, Default)]
struct Diff {
    /// The contents of the hosts file.
    hosts: bool,
    doh: bool,
    /// Some domain isn't blocked any more.
    unblocked: bool,
    web_rules: bool,
    metered: bool,
    browsers: bool,
}

impl Diff {
    fn new(old: Option<&Plan>, new: &Plan) -> Self {
        let changed = |same: fn(&Plan, &Plan) -> bool| old.is_none_or(|old| !same(old, new));
        let doh = old.is_some_and(|old| old.block_doh) != new.block_doh;
        // The order matters too: it decides which domains get subdomains in
        // the hosts file and a place in Chromium's blocklist.
        let hosts = doh || changed(|a, b| a.priority == b.priority);
        let allowed = changed(|a, b| a.allow_domains == b.allow_domains);
        let gone = |old: &Plan| !old.domains.is_subset(&new.domains);
        Self {
            hosts,
            doh,
            unblocked: hosts && old.is_some_and(gone),
            web_rules: hosts || allowed || changed(|a, b| a.domain_meta == b.domain_meta),
            metered: changed(|a, b| a.meter_websites == b.meter_websites),
            browsers: allowed
                || changed(|a, b| {
                    a.effective_browser_priority() == b.effective_browser_priority()
                        && a.browser_exceptions == b.browser_exceptions
                        && a.allowed_priority == b.allowed_priority
                        && a.defer_firefox_url_filter == b.defer_firefox_url_filter
                }),
        }
    }
}

/// Our part of the hosts file.
struct HostsFile {
    path: Option<PathBuf>,
    section: Vec<u8>,
    /// The file when it was last found in order.
    stamp: Option<FileStamp>,
    checked: Instant,
}

impl HostsFile {
    /// Returns whether the file was rewritten. A file that can't be read is
    /// left alone, and one that isn't UTF-8 keeps its bytes.
    fn sync(&mut self, force: bool) -> io::Result<bool> {
        let Some(path) = &self.path else {
            return Ok(false);
        };
        if !force && self.stamp.is_some() && self.stamp == file_stamp(path) {
            return Ok(false);
        }
        self.stamp = None;
        let current = match fs::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            read => read?,
        };
        let wanted = hosts::apply_section_bytes(&current, &self.section);
        // Nothing of ours to add or take out: don't touch the file at all.
        let ours = !self.section.is_empty() || hosts::has_section_bytes(&current);
        let write = ours && wanted != current;
        if write {
            crate::write_atomic(path, &wanted, 0o644)?;
        }
        self.stamp = file_stamp(path);
        Ok(write)
    }
}

pub struct Enforcer {
    platform: Platform,
    capabilities: Capabilities,
    killer: Option<Killer>,
    /// See [`Options::keep_apps`].
    keep_apps: bool,
    /// What was applied last.
    plan: Option<Arc<Plan>>,
    hosts: HostsFile,
    policies: Option<Policies>,
    policies_checked: Instant,
    policies_failed: bool,
    resolver: Resolver,
    /// Addresses of newly blocked sites whose connections are being cut,
    /// since when, and how many of [`CUT_AT`] are done.
    cutting: Option<(BTreeSet<IpAddr>, Instant, usize)>,
    /// Until when the hosts file waits for the addresses of new domains.
    hosts_wait: Option<Instant>,
    lookup_time: Duration,
    last_lock: Option<Instant>,
    last_lock_error: Option<String>,
    /// When which rule closed which window.
    closed_windows: HashMap<(String, String), Instant>,
}

impl Enforcer {
    pub fn new(platform: Platform, opts: &Options) -> Self {
        Self::with_lookup(platform, opts, Arc::new(system_lookup), LOOKUP_TIME)
    }

    fn with_lookup(
        mut platform: Platform,
        opts: &Options,
        lookup: LookupFn,
        lookup_time: Duration,
    ) -> Self {
        let capabilities = platform.capabilities();
        let policies = platform.browsers.take().map(|layout| {
            Policies::new(
                layout,
                opts.root.clone(),
                opts.state_dir.clone(),
                opts.sandbox,
            )
        });
        let killer = platform.processes.take().map(Killer::new);
        let hosts = HostsFile {
            path: platform.system.hosts_file(),
            section: Vec::new(),
            stamp: None,
            checked: Instant::now(),
        };
        Self {
            platform,
            capabilities,
            killer,
            keep_apps: opts.keep_apps,
            plan: None,
            hosts,
            policies,
            policies_checked: Instant::now(),
            policies_failed: false,
            resolver: Resolver::new(lookup),
            cutting: None,
            hosts_wait: None,
            lookup_time,
            last_lock: None,
            last_lock_error: None,
            closed_windows: HashMap::new(),
        }
    }

    /// What this platform supports.
    pub fn capabilities(&self) -> Capabilities {
        let mut caps = self.capabilities.clone();
        self.refresh_session_capabilities(&mut caps);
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
        let windows = &mut self.platform.windows;
        let activity = self.platform.system.user_activity();
        activity.or_else(|| windows.as_mut()?.user_activity())
    }

    /// Active desktop foreground window (PID, normalized app name, window title),
    /// or `None` when unsupported (e.g. Linux Wayland, locked screen).
    pub fn foreground_context(&mut self) -> Option<crate::coach::DesktopForeground> {
        let fg = self.platform.windows.as_mut()?.foreground_window()?;
        let app_id = self
            .killer
            .as_mut()
            .and_then(|k| k.resolve_app_id(fg.pid))
            .unwrap_or_else(|| format!("pid-{}", fg.pid));
        Some(crate::coach::DesktopForeground {
            pid: fg.pid,
            app_id,
            title: fg.title,
        })
    }

    /// Best-effort minimize visible windows owned by `pid` (Focus Coach Stage 2).
    pub fn minimize_window(&mut self, pid: u32) -> bool {
        let windows = self.platform.windows.as_mut();
        windows
            .filter(|_| !self.keep_apps)
            .is_some_and(|w| w.minimize_pid(pid))
    }

    #[cfg(test)]
    pub fn apply(&mut self, plan: &Plan) -> ApplyOutcome {
        self.apply_shared(&Arc::new(plan.clone()))
    }

    /// Apply `plan` and return any newly closed apps and blocked-site refusals.
    pub fn apply_shared(&mut self, plan: &Arc<Plan>) -> ApplyOutcome {
        let last = self.plan.replace(Arc::clone(plan));
        let diff = match &last {
            Some(last) if Arc::ptr_eq(last, plan) => Diff::default(),
            last => Diff::new(last.as_deref(), plan),
        };
        self.sync_hosts(last.as_deref(), plan, diff);
        self.sync_web_rules(plan, diff);
        self.sync_policies(plan, diff);
        self.cut_due_connections();
        self.apply_guards(plan)
    }

    fn sync_hosts(&mut self, last: Option<&Plan>, plan: &Plan, diff: Diff) {
        let mut found = Vec::new();
        let mut done = false;
        if diff.unblocked {
            self.stop_cutting();
        } else {
            done = self.resolver.take(&mut found);
        }
        let known = |site: &String| last.is_some_and(|last| last.domains.contains(site));
        let added = plan
            .priority
            .iter()
            .filter(|site| diff.hosts && !known(site));
        let added: Vec<&str> = added.take(MAX_LOOKUPS).map(String::as_str).collect();
        if !added.is_empty() {
            // Look them up before the hosts file hides the real addresses,
            // without waiting for it here.
            self.resolver.look_up(&added, self.lookup_time);
            self.hosts_wait = Some(Instant::now() + self.lookup_time);
            done = self.resolver.take(&mut found);
        }
        if !found.is_empty() {
            let cutting = self
                .cutting
                .get_or_insert_with(|| (BTreeSet::new(), Instant::now(), 0));
            let before = cutting.0.len();
            cutting.0.extend(found);
            if cutting.0.len() > before {
                (cutting.1, cutting.2) = (Instant::now(), 0);
            }
        }

        let waited = self
            .hosts_wait
            .is_some_and(|until| done || Instant::now() >= until);
        if waited || diff.unblocked || (diff.doh && added.is_empty()) {
            self.hosts_wait = None;
        }
        let write = diff.hosts || waited;
        let due = write || self.hosts.checked.elapsed() > CHECK_EVERY;
        if self.hosts_wait.is_some() || !due {
            return;
        }
        self.hosts.checked = Instant::now();
        if write {
            let exact: &[&str] = if plan.block_doh { DOH_HOSTS } else { &[] };
            self.hosts.section = hosts::render_section_bytes(&plan.priority, exact);
            if let Some(net) = self.platform.net.as_mut() {
                net.hide_names(hosts::main_names(&plan.priority, exact));
            }
        }
        match self.hosts.sync(write) {
            Ok(true) => self.platform.system.flush_dns(),
            Ok(false) => {}
            Err(e) => eprintln!("deepwork: cannot update the hosts file: {e}"),
        }
    }

    fn sync_web_rules(&mut self, plan: &Plan, diff: Diff) {
        let Some(net) = self.platform.net.as_mut() else {
            return;
        };
        if diff.web_rules {
            let mut blocked: HashSet<String> = plan.domains.iter().cloned().collect();
            if plan.block_doh {
                blocked.extend(DOH_HOSTS.iter().map(|h| (*h).to_string()));
            }
            let allowlists = plan.allow_domains.iter();
            let allowlists = allowlists
                .map(|allow| AllowlistRule::new(&allow.block_id, &allow.rules, &allow.meta))
                .collect();
            let meta = plan.domain_meta.clone().into_iter().collect();
            net.set_blocked(
                WebRules {
                    blocked,
                    allowlists,
                },
                meta,
            );
        }
        if diff.metered {
            net.set_metered(plan.meter_websites.clone());
        }
    }

    fn sync_policies(&mut self, plan: &Plan, diff: Diff) {
        let Some(policies) = &self.policies else {
            return;
        };
        let rules = plan.browser_rules();
        let check = (!rules.is_empty() || policies.waits_for_firefox())
            && self.policies_checked.elapsed() > CHECK_EVERY;
        if !(diff.browsers || self.policies_failed || check) {
            return;
        }
        self.policies_checked = Instant::now();
        let processes = self.killer.as_ref().map(Killer::process_table);
        let result = policies.apply(rules, plan.defer_firefox_url_filter, processes);
        self.policies_failed = result.is_err();
        if let Err(e) = result {
            eprintln!("deepwork: cannot update browser policies: {e}");
        }
    }

    fn stop_cutting(&mut self) {
        self.resolver.cancel();
        self.hosts_wait = None;
        self.cutting = None;
        self.platform.system.cut_connections(&[]);
    }

    fn cut_due_connections(&mut self) {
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
    }

    fn apply_guards(&mut self, plan: &Plan) -> ApplyOutcome {
        let mut outcome = ApplyOutcome::default();
        if let Some(net) = self.platform.net.as_mut() {
            net.apply(NetWant {
                doh: plan.block_doh,
                filter: plan.https_filter,
                tunnels: plan.block_tunnels,
            });
            if !plan.meter_websites.is_empty() {
                outcome.active_metered_blocks = net.active_metered_blocks();
            }
            outcome.site_blocks = net.drain_site_blocks();
        }
        if let Some(admin) = self.platform.admin.as_mut() {
            admin.apply(plan.hardcore_until);
        }

        if !plan.frozen {
            self.last_lock = None;
            self.last_lock_error = None;
        } else if self.last_lock.is_none_or(|t| t.elapsed() >= LOCK_EVERY) {
            self.last_lock = Some(Instant::now());
            let result = self.platform.system.lock_screen();
            if let Some(msg) = self.record_lock_result(result) {
                eprintln!("deepwork: cannot lock the screen: {msg}");
            }
        }

        if let Some(killer) = self.killer.as_mut() {
            let foreground = !plan.meter_apps.is_empty() && plan.foreground_app_metering;
            let windows = self.platform.windows.as_mut().filter(|_| foreground);
            let foreground = windows.and_then(|w| w.foreground_pids());
            let nothing = AppRules::default();
            let close = if self.keep_apps { &nothing } else { &plan.apps };
            let (kills, active) =
                killer.enforce_and_meter(close, &plan.meter_apps, foreground.as_ref());
            outcome.kills = kills;
            outcome.active_metered_blocks.extend(active);
        }
        if !self.keep_apps {
            outcome.window_closes = self.close_windows(&plan.window_titles);
        }
        outcome
    }

    /// Close windows by their titles. Returns those not reported yet.
    fn close_windows(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
        self.closed_windows
            .retain(|_, at| !rules.is_empty() && at.elapsed() < REPORT_WINDOW_EVERY);
        let windows = self.platform.windows.as_mut().filter(|_| !rules.is_empty());
        let mut closed = windows.map(|w| w.close_matching(rules)).unwrap_or_default();
        closed.retain(|window| {
            let key = (window.rule.to_lowercase(), window.title.to_lowercase());
            let new = !self.closed_windows.contains_key(&key);
            self.closed_windows.entry(key).or_insert_with(Instant::now);
            new
        });
        closed
    }

    /// Remember how locking the screen went. Returns an error to report: one
    /// that is different from the last time.
    pub(crate) fn record_lock_result(&mut self, result: Result<(), String>) -> Option<&str> {
        let error = result.err();
        if error == self.last_lock_error {
            return None;
        }
        self.last_lock_error = error;
        self.last_lock_error.as_deref()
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
            .as_ref()
            .map(Policies::status)
            .unwrap_or_default()
    }

    pub fn drain_blocked_websites(&mut self) -> BlockedWebsiteCounts {
        let net = self.platform.net.as_mut();
        net.map(|n| n.drain_blocked_websites()).unwrap_or_default()
    }

    pub fn hardcore_status(&self) -> HardcoreStatus {
        let admin = self.platform.admin.as_ref();
        HardcoreStatus {
            until: self.plan.as_ref().map_or(0.0, |plan| plan.hardcore_until),
            warnings: admin.map(|a| a.warnings()).unwrap_or_default(),
        }
    }

    /// Undo everything (service uninstall).
    pub fn cleanup(&mut self) -> io::Result<()> {
        self.plan = None;
        self.stop_cutting();
        self.last_lock = None;
        self.last_lock_error = None;
        if let Some(admin) = self.platform.admin.as_mut() {
            admin.release();
        }
        self.hosts.section.clear();
        self.hosts.sync(true)?;
        if let Some(net) = self.platform.net.as_mut() {
            net.cleanup();
        }
        let policies = self.policies.as_ref();
        policies.map_or(Ok(()), |p| p.apply(Rules::default(), false, None))
    }
}

type LookupFn = Arc<dyn Fn(&str) -> Vec<IpAddr> + Send + Sync>;

fn system_lookup(host: &str) -> Vec<IpAddr> {
    let addrs = (host, 443).to_socket_addrs();
    addrs
        .map(|addrs| addrs.map(|a| a.ip()).collect())
        .unwrap_or_default()
}

/// Looks up domains in the background, one batch at a time.
struct Resolver {
    lookup: LookupFn,
    queue: Arc<Mutex<Queue>>,
    /// The addresses of the current batch. It's done when nothing is left
    /// that could send any.
    answers: Option<mpsc::Receiver<IpAddr>>,
}

#[derive(Default)]
struct Queue {
    names: VecDeque<(String, Instant, mpsc::Sender<IpAddr>)>,
    /// How many threads work on it. They end when it's empty.
    workers: usize,
}

impl Resolver {
    fn new(lookup: LookupFn) -> Self {
        Self {
            lookup,
            queue: Arc::default(),
            answers: None,
        }
    }

    /// Look up `domains`, also with `www.`, for at most `time`. Replaces what
    /// is being looked up.
    fn look_up(&mut self, domains: &[&str], time: Duration) {
        self.cancel();
        let (tx, rx) = mpsc::channel();
        self.answers = Some(rx);
        let until = Instant::now() + time;
        let mut queue = self.queue.lock().held();
        for name in domains
            .iter()
            .flat_map(|d| [(*d).to_string(), format!("www.{d}")])
        {
            queue.names.push_back((name, until, tx.clone()));
        }
        while queue.workers < queue.names.len().min(LOOKUP_WORKERS) {
            queue.workers += 1;
            let (queue, lookup) = (Arc::clone(&self.queue), Arc::clone(&self.lookup));
            thread::spawn(move || work(&queue, &lookup));
        }
    }

    fn cancel(&mut self) {
        self.answers = None;
        self.queue.lock().held().names.clear();
    }

    /// Take the addresses found so far. Returns whether the batch is done now.
    fn take(&mut self, found: &mut Vec<IpAddr>) -> bool {
        while let Some(answers) = &self.answers {
            match answers.try_recv() {
                Ok(ip) => found.push(ip),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    self.answers = None;
                    return true;
                }
            }
        }
        false
    }
}

impl Drop for Resolver {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn work(queue: &Mutex<Queue>, lookup: &LookupFn) {
    loop {
        let (name, _, answers) = {
            let mut queue = queue.lock().held();
            let now = Instant::now();
            queue.names.retain(|(_, until, _)| now < *until);
            let Some(next) = queue.names.pop_front() else {
                queue.workers -= 1;
                return;
            };
            next
        };
        for ip in lookup(&name) {
            if !ip.is_loopback() && !ip.is_unspecified() {
                let _ = answers.send(ip);
            }
        }
    }
}

#[cfg(test)]
mod tests;

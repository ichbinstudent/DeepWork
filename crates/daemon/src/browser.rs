//! Browser enterprise policies.
//!
//! Chromium-based browsers re-read their policies while running, so a URL
//! blocklist takes effect immediately, covers all subdomains and shows a
//! proper "blocked" page. Policies also turn off DNS-over-HTTPS so browsers
//! can't route around the hosts file. Firefox reads its policies at start-up.
//!
//! The policy contents are the same everywhere; the platform supplies the
//! file locations as a [`Layout`].

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{BuildHasher, BuildHasherDefault};
use std::io;
use std::iter::successors;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use deepwork_core::Held;
use deepwork_core::model::{
    website_rule_covered_by, website_rule_has_narrower_conflict, website_rule_host,
    website_rule_overlaps, website_rule_parts,
};
use deepwork_core::protocol::BrowserEnforcementState::{
    self, Enforcing, Error, Idle, RestartRequired, SkippedNonAdmin,
};
use deepwork_core::protocol::{BrowserEntry, BrowserPolicyStatus};
use serde_json::{Value, json};

use crate::platform::ProcessTable;
use crate::procs::Proc;
use crate::{FileStamp, file_stamp};

pub const POLICY_FILE: &str = "deepwork.json";

/// The websites that the policies are about.
#[derive(Clone, Copy, Default, Hash)]
pub struct Rules<'a> {
    /// Blocked websites, the most important ones first: browsers only take so
    /// many, and the ones added later can't push out those that were locked
    /// already.
    pub blocked: &'a [String],
    /// Set while only some websites are allowed: these.
    pub allowed: Option<&'a [String]>,
    /// Pages of blocked websites that stay open. Not used with `allowed`.
    pub exceptions: &'a [String],
}

impl Rules<'_> {
    /// Nothing is blocked: browsers get back what they had before.
    pub fn is_empty(&self) -> bool {
        self.blocked.is_empty() && self.allowed.is_none()
    }

    /// A number that changes with the rules.
    pub fn fingerprint(&self) -> u64 {
        BuildHasherDefault::<DefaultHasher>::default().hash_one(self)
    }
}

/// A Chromium-based browser that reads JSON policy files from a directory.
pub struct ChromiumFlavor {
    /// Human-readable browser name (e.g. "Chrome", "Brave").
    pub name: &'static str,
    pub dir: &'static str,
    /// Files whose presence means the browser is installed.
    pub markers: &'static [&'static str],
}

/// Chromium policies kept somewhere other than JSON files (the Windows
/// registry), with the same contents as [`chromium_policy`].
pub trait PolicyStore: Send {
    /// Enforce the policies for `rules`. Empty ones restore what was there
    /// before.
    fn apply(&self, rules: Rules) -> io::Result<()>;

    /// Names of the installed browsers that read their policies here.
    fn browser_names(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Where browsers look for policies on an OS. Paths are absolute.
pub struct Layout {
    pub chromium: &'static [ChromiumFlavor],
    pub chromium_store: Option<Box<dyn PolicyStore>>,
    /// Firefox's `policies.json` and its install markers.
    pub firefox: Option<(&'static str, &'static [&'static str])>,
}

impl Layout {
    /// Whether this platform configures Chromium-based browser policies.
    pub fn has_chromium(&self) -> bool {
        !self.chromium.is_empty() || self.chromium_store.is_some()
    }
}

/// Chromium reads at most this many entries of `URLBlocklist`.
pub const CHROMIUM_MAX_ENTRIES: usize = 1000;

/// How many websites get into each of Firefox's lists, as two patterns each.
/// The hosts file still covers the rest.
const FIREFOX_MAX_ENTRIES: usize = CHROMIUM_MAX_ENTRIES;

/// All websites, for a block that allows only some. Unlike `*`, this leaves
/// local files and the browser's own tools alone.
const CHROMIUM_ALL_SITES: [&str; 2] = ["http://*", "https://*"];
const FIREFOX_ALL_SITES: &str = "*://*/*";

/// This computer. Blocks that allow only some websites don't cover it: it is
/// no website, and people can't add it to the ones that are allowed.
pub const LOCAL_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

/// How many blocked and how many open websites fit into Chromium's lists.
fn chromium_room(rules: Rules) -> (usize, usize) {
    if rules.allowed.is_none() {
        return (CHROMIUM_MAX_ENTRIES, CHROMIUM_MAX_ENTRIES);
    }
    let room = |ours: &[&str]| CHROMIUM_MAX_ENTRIES - ours.len();
    (room(&CHROMIUM_ALL_SITES), room(&LOCAL_HOSTS))
}

/// The first `room` entries of `list`, sorted.
fn first(list: &[String], room: usize) -> impl Iterator<Item = &str> {
    let sorted: BTreeSet<&str> = list.iter().take(room).map(String::as_str).collect();
    sorted.into_iter()
}

/// The match patterns of Firefox's `WebsiteFilter` for a website rule: one for
/// its host, one for the subdomains.
///
/// - `example.com`: `*://example.com/*` and `*://*.example.com/*`
/// - `youtube.com/shorts`: `*://youtube.com/shorts*` and the like
fn firefox_patterns(rule: &str) -> [String; 2] {
    let (host, path) = website_rule_parts(rule);
    let path = path.unwrap_or("/").trim_end_matches('*');
    ["", "*."].map(|subdomains| format!("*://{subdomains}{host}{path}*"))
}

/// Chromium's policies for `rules`.
pub fn chromium_policy(rules: Rules) -> Value {
    let (blocked_room, open_room) = chromium_room(rules);
    let blocked = first(rules.blocked, blocked_room);
    let mut policy = json!({"DnsOverHttpsMode": "off", "BuiltInDnsClientEnabled": false});
    if let Some(allowed) = rules.allowed {
        policy["URLBlocklist"] = CHROMIUM_ALL_SITES.into_iter().chain(blocked).collect();
        policy["URLAllowlist"] = first(allowed, open_room).chain(LOCAL_HOSTS).collect();
    } else {
        policy["URLBlocklist"] = blocked.collect();
        if !rules.exceptions.is_empty() {
            policy["URLAllowlist"] = first(rules.exceptions, open_room).collect();
        }
    }
    policy
}

/// A list of patterns in Firefox's `WebsiteFilter`, each of them once.
struct Patterns {
    list: Vec<Value>,
    seen: HashSet<String>,
}

impl Patterns {
    /// The list `name` as it was before DeepWork.
    fn of(original: &Value, name: &str) -> Self {
        let list = original.pointer(&format!("/policies/WebsiteFilter/{name}"));
        let list = list.and_then(Value::as_array).cloned().unwrap_or_default();
        let seen = list.iter().filter_map(Value::as_str).map(str::to_owned);
        let seen = seen.collect();
        Self { list, seen }
    }

    fn add(&mut self, pattern: impl Into<String>) {
        let pattern = pattern.into();
        if self.seen.insert(pattern.clone()) {
            self.list.push(pattern.into());
        }
    }
}

/// Firefox's `policies.json` with our settings merged into `current`, the file
/// as it is now, and how many of the open websites had to stay blocked (see
/// [`add_firefox_exceptions`]).
///
/// Only `DNSOverHTTPS` and `WebsiteFilter` are ours, built on what `original`
/// (the file before DeepWork touched it) had there. Without rules they are
/// `original`'s again: encrypted DNS is only turned off while websites are
/// blocked. Everything else stays as it is in `current`, so policies that
/// change during a block are kept.
///
/// `by_extension`: DeepWork's Firefox extension is connected and shows block
/// pages itself, so the URL filter stays `original`'s.
pub fn firefox_policy(
    current: &Value,
    original: &Value,
    rules: Rules,
    by_extension: bool,
) -> (Value, usize) {
    let mut doh = original.pointer("/policies/DNSOverHTTPS").cloned();
    let mut filter = original.pointer("/policies/WebsiteFilter").cloned();
    let mut suppressed = 0;
    if !rules.is_empty() {
        doh = Some(json!({"Enabled": false, "Locked": true}));
    }
    if !rules.is_empty() && !by_extension {
        let mut block = Patterns::of(original, "Block");
        let mut exceptions = Patterns::of(original, "Exceptions");
        if rules.allowed.is_some() {
            block.add(FIREFOX_ALL_SITES);
        }
        for pattern in first(rules.blocked, FIREFOX_MAX_ENTRIES).flat_map(firefox_patterns) {
            block.add(pattern);
        }
        suppressed = add_firefox_exceptions(&mut exceptions, rules);
        if rules.allowed.is_some() {
            for host in LOCAL_HOSTS.into_iter().chain(["*.localhost"]) {
                exceptions.add(format!("*://{host}/*"));
            }
        }
        let ours = filter.get_or_insert_default();
        if !ours.is_object() {
            *ours = json!({});
        }
        ours["Block"] = block.list.into();
        if rules.allowed.is_some() || !rules.exceptions.is_empty() {
            ours["Exceptions"] = exceptions.list.into();
        }
    }
    let mut root = current.as_object().cloned().unwrap_or_default();
    let policies = root.get("policies").and_then(Value::as_object);
    let mut policies = policies.cloned().unwrap_or_default();
    for (name, value) in [("DNSOverHTTPS", doh), ("WebsiteFilter", filter)] {
        match value {
            Some(value) => policies.insert(name.into(), value),
            None => policies.remove(name),
        };
    }
    root.insert("policies".into(), policies.into());
    (root.into(), suppressed)
}

/// Add what stays open to Firefox's `Exceptions`. Returns for how many
/// websites that isn't possible, at least for their subdomains.
///
/// Firefox looks at the exceptions first, however specific the blocked
/// pattern is. So one that would open something blocked is left out: the
/// pattern for the subdomains if only a subdomain is affected, else both.
/// Allowed websites that are blocked themselves are just left out.
fn add_firefox_exceptions(exceptions: &mut Patterns, rules: Rules) -> usize {
    // Blocked rules by their host, and by each of the domains above it.
    let mut on_host: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut below: HashMap<&str, Vec<&str>> = HashMap::new();
    let open = rules.allowed.unwrap_or(rules.exceptions);
    for rule in rules.blocked.iter().filter(|_| !open.is_empty()) {
        let mut hosts = host_and_parents(website_rule_host(rule));
        on_host
            .entry(hosts.next().unwrap_or_default())
            .or_default()
            .push(rule);
        for parent in hosts {
            below.entry(parent).or_default().push(rule);
        }
    }
    let mut suppressed = 0;
    for rule in first(open, FIREFOX_MAX_ENTRIES) {
        let host = website_rule_host(rule);
        let hit = |hits: fn(&str, &str) -> bool| {
            let mut blocked = host_and_parents(host)
                .filter_map(|h| on_host.get(h))
                .flatten();
            blocked.any(|blocked| hits(rule, blocked))
        };
        if rules.allowed.is_some() && hit(website_rule_covered_by) {
            continue;
        }
        if hit(website_rule_has_narrower_conflict) {
            suppressed += 1;
            continue;
        }
        let [on_host, subdomains] = firefox_patterns(rule);
        exceptions.add(on_host);
        let mut blocked = below.get(host).into_iter().flatten();
        if blocked.any(|blocked| website_rule_overlaps(rule, blocked)) {
            suppressed += 1;
        } else {
            exceptions.add(subdomains);
        }
    }
    suppressed
}

/// `host` and the domains above it.
fn host_and_parents(host: &str) -> impl Iterator<Item = &str> {
    successors(Some(host), |host| Some(host.split_once('.')?.1))
}

fn is_untrusted_symlink(path: &Path) -> bool {
    path.is_symlink() && !path.parent().is_some_and(crate::admin_only)
}

/// Processes by id and start time.
type ProcIds = HashSet<(u32, u64)>;

#[derive(Default)]
struct FirefoxState {
    /// The rules last written, whether the extension did the blocking, and
    /// the file and the backup as they were then.
    written: Option<(u64, bool, FileStamp, FileStamp)>,
    exceptions_suppressed: usize,
    restart_required: bool,
    /// The Firefox processes that ran when `policies.json` was last changed.
    /// `None` where processes can't be listed (macOS): a restart is then
    /// required until the block is over.
    stale: Option<ProcIds>,
    /// While the file has a URL filter: the running Firefoxes that started
    /// before it got there, so they don't use it. `None` when not known.
    without_filter: Option<ProcIds>,
    /// The running Firefoxes that read a filter which is gone from the file.
    /// They use it until they are restarted.
    old_filter: ProcIds,
}

fn is_firefox_name(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.trim().to_ascii_lowercase();
    let name = name.strip_suffix(" (deleted)").unwrap_or(&name);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    let name = name.strip_suffix("-bin").unwrap_or(name);
    let editions = ["", "-esr", "-beta", "-nightly", "-developer-edition"];
    name.strip_prefix("firefox")
        .is_some_and(|edition| editions.contains(&edition))
}

fn is_firefox_app_id(id: &str) -> bool {
    let ids = "org.mozilla.firefox org.mozilla.firefox.esr firefox firefox-esr \
               firefox_firefox snap.firefox.firefox";
    ids.split(' ')
        .any(|known| known.eq_ignore_ascii_case(id.trim()))
}

/// Whether `p` belongs to a user Firefox process (standard, ESR, Beta/Nightly,
/// Flatpak, Snap, or Windows) without matching unrelated helper tools.
pub(crate) fn is_firefox_process(p: &Proc) -> bool {
    let names = [&*p.exe, &*p.argv0, &*p.comm];
    !p.privileged
        && (names.into_iter().any(is_firefox_name)
            || p.app_id.as_deref().is_some_and(is_firefox_app_id))
}

fn running_firefox(processes: &dyn ProcessTable) -> Vec<Proc> {
    let mut procs = processes.list();
    procs.retain(is_firefox_process);
    procs
}

fn proc_ids<'a>(procs: impl IntoIterator<Item = &'a Proc>) -> ProcIds {
    let procs = procs.into_iter();
    procs.map(|p| (p.pid, p.start_time)).collect()
}

/// The ids of the running Firefoxes, without their helper processes.
fn main_proc_ids(procs: &[Proc]) -> ProcIds {
    let pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
    proc_ids(procs.iter().filter(|p| !pids.contains(&p.ppid)))
}

impl FirefoxState {
    /// Every Firefox that needed a restart may have ended.
    fn look_for_restart(&mut self, processes: Option<&dyn ProcessTable>) {
        if let (Some(stale), Some(table)) = (self.stale.as_mut(), processes) {
            let running = proc_ids(&table.list());
            stale.retain(|id| running.contains(id));
            self.require_restart(None);
        }
    }

    /// Set whether a restart is required, by the processes in `stale`.
    fn require_restart(&mut self, stale: Option<ProcIds>) {
        if stale.is_some() {
            self.stale = stale;
        }
        self.stale.take_if(|stale| stale.is_empty());
        self.restart_required = self.stale.is_some();
    }

    /// The file gets a URL filter now.
    fn filter_added(&mut self, running: &[Proc]) {
        let running = main_proc_ids(running);
        self.old_filter.retain(|id| running.contains(id));
        self.without_filter = Some(running.difference(&self.old_filter).copied().collect());
    }

    /// The file has no URL filter (any more).
    fn filter_removed(&mut self, running: &[Proc]) {
        let mut running = main_proc_ids(running);
        match self.without_filter.take() {
            Some(without) => running.retain(|id| !without.contains(id)),
            None => running.retain(|id| self.old_filter.contains(id)),
        }
        self.old_filter = running;
    }
}

/// Writes policy files, under `root` in the sandbox.
pub struct Policies {
    pub layout: Layout,
    pub root: PathBuf,
    pub state_dir: PathBuf,
    /// Sandbox: files go under `root` and every browser counts as installed.
    pub sandbox: bool,
    firefox: Mutex<FirefoxState>,
    status: Mutex<BrowserPolicyStatus>,
}

impl Policies {
    pub fn new(layout: Layout, root: PathBuf, state_dir: PathBuf, sandbox: bool) -> Self {
        Self {
            layout,
            root,
            state_dir,
            sandbox,
            firefox: Mutex::default(),
            status: Mutex::default(),
        }
    }

    fn path(&self, abs: &str) -> PathBuf {
        if !self.sandbox {
            return PathBuf::from(abs);
        }
        // "/etc/x" and "C:\\Program Files\\x" both end up below root.
        let rel = abs.split_once(":\\").map_or(abs, |(_, rest)| rest);
        self.root.join(rel.trim_start_matches(['/', '\\']))
    }

    fn installed(&self, markers: &[&str]) -> bool {
        self.sandbox || markers.iter().any(|m| Path::new(m).exists())
    }

    /// Whether to look again whether Firefox was restarted, after a block.
    pub fn waits_for_firefox(&self) -> bool {
        self.status.lock().held().firefox_restart_to_unblock
    }

    /// How the last [`apply`](Self::apply) went.
    pub fn status(&self) -> BrowserPolicyStatus {
        self.status.lock().held().clone()
    }

    /// Bring the policies of all browsers in line with `rules`. Empty ones
    /// take our policies out. With `by_extension`, Firefox gets no URL filter
    /// (see [`firefox_policy`]). `processes`, where they can be listed, tell
    /// whether a Firefox that started before a change is still running.
    pub fn apply(
        &self,
        rules: Rules,
        by_extension: bool,
        processes: Option<&dyn ProcessTable>,
    ) -> io::Result<()> {
        let mut status = BrowserPolicyStatus::default();
        let mut errors = Vec::new();
        self.sync_chromium(rules, &mut status, &mut errors);
        if let Some(store) = &self.layout.chromium_store {
            let names = store.browser_names();
            let result = store.apply(rules);
            for name in names {
                status.browsers.push(entry(&name, rules, &result));
            }
            errors.extend(result.err().map(|e| format!("chromium policy store: {e}")));
        }
        let chromium = status.browsers.len();
        self.sync_firefox(rules, by_extension, processes, &mut status, &mut errors);
        if !rules.is_empty() {
            let open = rules.allowed.unwrap_or(rules.exceptions);
            let left_out = |(blocked, allowed)| {
                let over = |list: &[String], room| list.len().saturating_sub(room);
                (over(rules.blocked, blocked), over(open, allowed))
            };
            if chromium > 0 {
                (
                    status.chromium_blocked_truncated,
                    status.chromium_allowed_truncated,
                ) = left_out(chromium_room(rules));
            }
            if status.browsers.len() > chromium {
                (
                    status.firefox_blocked_truncated,
                    status.firefox_allowed_truncated,
                ) = left_out((FIREFOX_MAX_ENTRIES, FIREFOX_MAX_ENTRIES));
            }
        }
        status.error = (!errors.is_empty()).then(|| errors.join("; "));
        let error = status.error.clone();
        *self.status.lock().held() = status;
        error.map_or(Ok(()), |e| Err(io::Error::other(e)))
    }

    /// The JSON files of the Chromium-based browsers.
    fn sync_chromium(
        &self,
        rules: Rules,
        status: &mut BrowserPolicyStatus,
        errors: &mut Vec<String>,
    ) {
        let policy = (!rules.is_empty()).then(|| format!("{:#}", chromium_policy(rules)));
        for flavor in self.layout.chromium {
            let dir = self.path(flavor.dir);
            let file = dir.join(POLICY_FILE);
            let installed = self.installed(flavor.markers) || dir.exists();
            let result = match &policy {
                None if !file.exists() => Ok(()),
                None => fs::remove_file(&file),
                Some(_) if !installed => continue,
                Some(policy) => {
                    let policy = policy.as_bytes();
                    if !is_untrusted_symlink(&file) && fs::read(&file).is_ok_and(|p| p == policy) {
                        Ok(())
                    } else {
                        fs::create_dir_all(&dir)
                            .and_then(|()| crate::write_atomic(&file, policy, 0o644))
                    }
                }
            };
            if installed || result.is_err() {
                status.browsers.push(entry(flavor.name, rules, &result));
            }
            errors.extend(result.err().map(|e| format!("{}: {e}", file.display())));
        }
    }

    fn sync_firefox(
        &self,
        rules: Rules,
        by_extension: bool,
        processes: Option<&dyn ProcessTable>,
        status: &mut BrowserPolicyStatus,
        errors: &mut Vec<String>,
    ) {
        let Some((policy, markers)) = self.layout.firefox else {
            return;
        };
        let file = self.path(policy);
        let dir = file.parent().unwrap_or(Path::new("/"));
        let installed = self.installed(markers) || file.exists();
        // Firefox can be installed where users may write (e.g. an app bundle
        // a user copied). The service doesn't write there: a link could send
        // the file anywhere.
        let skip = !self.sandbox && !crate::admin_only(dir);
        let firefox = &mut *self.firefox.lock().held();
        let result = if rules.is_empty() {
            self.restore_firefox(firefox, &file, processes)
                .map(|old_block| {
                    status.firefox_restart_to_unblock = old_block;
                })
        } else if !installed {
            return;
        } else if skip {
            eprintln!(
                "deepwork: not writing Firefox's policies: {} can be changed by \
                 non-administrators",
                dir.display()
            );
            firefox.restart_required = false;
            firefox.stale = None;
            Ok(())
        } else {
            self.write_firefox(firefox, &file, rules, by_extension, processes)
                .map(|()| {
                    // A connected extension blocks new websites right away.
                    status.firefox_restart_required = firefox.restart_required && !by_extension;
                    status.firefox_exceptions_suppressed = firefox.exceptions_suppressed;
                })
        };
        if !installed && result.is_ok() {
            return;
        }
        status.firefox_skipped_non_admin = skip;
        let mut browser = entry("Firefox", rules, &result);
        if result.is_ok() && skip {
            browser.state = SkippedNonAdmin;
        } else if status.firefox_restart_required {
            browser.state = RestartRequired;
        }
        status.browsers.push(browser);
        errors.extend(result.err().map(|e| format!("firefox: {e}")));
    }

    fn firefox_backup(&self) -> PathBuf {
        self.state_dir.join("firefox-policies.orig.json")
    }

    fn write_firefox(
        &self,
        firefox: &mut FirefoxState,
        file: &Path,
        rules: Rules,
        by_extension: bool,
        processes: Option<&dyn ProcessTable>,
    ) -> io::Result<()> {
        let backup = self.firefox_backup();
        let now = || {
            let files = (file_stamp(file)?, file_stamp(&backup)?);
            Some((rules.fingerprint(), by_extension, files.0, files.1))
        };
        if firefox.written.is_some() && firefox.written == now() && !is_untrusted_symlink(file) {
            firefox.look_for_restart(processes);
            return Ok(());
        }

        let current = read_policies(file)?;
        let first = !backup.exists();
        if first {
            // Remember what was there before (or that nothing was).
            let before = current.as_ref().map_or("null", |(text, _)| text);
            crate::write_atomic(&backup, before.as_bytes(), 0o600)?;
        }
        let original = serde_json::from_str(&fs::read_to_string(&backup)?).unwrap_or_default();
        let current = current.map(|(_, value)| value).unwrap_or_default();
        let (policy, suppressed) = firefox_policy(&current, &original, rules, by_extension);
        if policy == current {
            firefox.look_for_restart(processes);
        } else {
            fs::create_dir_all(file.parent().unwrap_or(Path::new("/")))?;
            crate::write_atomic(file, format!("{policy:#}").as_bytes(), 0o644)?;
            if let Some(running) = processes.map(running_firefox) {
                if by_extension {
                    firefox.filter_removed(&running);
                } else if first || firefox.written.as_ref().is_some_and(|written| written.1) {
                    firefox.filter_added(&running);
                }
                firefox.require_restart(Some(proc_ids(&running)));
            } else {
                firefox.restart_required = true;
            }
        }
        firefox.exceptions_suppressed = suppressed;
        firefox.written = now();
        Ok(())
    }

    /// Take our settings out of Firefox's `policies.json` again, so nothing
    /// of ours (such as encrypted DNS being off) stays while no websites are
    /// blocked. What others changed in the meantime stays. Returns whether a
    /// running Firefox still has a block that is over.
    fn restore_firefox(
        &self,
        firefox: &mut FirefoxState,
        file: &Path,
        processes: Option<&dyn ProcessTable>,
    ) -> io::Result<bool> {
        *firefox = FirefoxState {
            without_filter: firefox.without_filter.take(),
            old_filter: std::mem::take(&mut firefox.old_filter),
            ..Default::default()
        };
        let running = || processes.map(running_firefox).unwrap_or_default();
        let backup = self.firefox_backup();
        let Ok(text) = fs::read_to_string(&backup) else {
            if !firefox.old_filter.is_empty() {
                firefox.filter_removed(&running());
            }
            return Ok(!firefox.old_filter.is_empty());
        };
        let original: Value = serde_json::from_str(&text).unwrap_or_default();
        let current = match read_policies(file) {
            // Someone is editing it: try again next time.
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                eprintln!("deepwork: {e}");
                return Ok(false);
            }
            other => other?,
        };
        if let Some((_, current)) = current {
            let (restored, _) = firefox_policy(&current, &original, Rules::default(), false);
            if restored == original {
                // Exactly as before, formatting included.
                crate::write_atomic(file, text.as_bytes(), 0o644)?;
            } else if original.is_null() && restored == json!({"policies": {}}) {
                fs::remove_file(file)?;
            } else if restored != current {
                crate::write_atomic(file, format!("{restored:#}").as_bytes(), 0o644)?;
            }
        }
        fs::remove_file(backup)?;
        firefox.filter_removed(&running());
        Ok(!firefox.old_filter.is_empty())
    }
}

fn entry(name: &str, rules: Rules, result: &io::Result<()>) -> BrowserEntry {
    let state: BrowserEnforcementState = match result {
        Err(_) => Error,
        Ok(()) if rules.is_empty() => Idle,
        Ok(()) => Enforcing,
    };
    let name = name.to_string();
    BrowserEntry { name, state }
}

/// Firefox's `policies.json` as text and value, `None` if there is none. A
/// file that isn't valid JSON is an error: it's left alone rather than
/// replaced.
fn read_policies(file: &Path) -> io::Result<Option<(String, Value)>> {
    let text = match crate::read_managed(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        text => text?,
    };
    match serde_json::from_str(&text) {
        Ok(value) => Ok(Some((text, value))),
        Err(e) => {
            let e = format!(
                "{} isn't valid JSON ({e}); leaving it alone",
                file.display()
            );
            Err(io::Error::new(io::ErrorKind::InvalidData, e))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;

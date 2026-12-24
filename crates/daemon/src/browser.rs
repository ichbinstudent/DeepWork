//! Browser enterprise policies.
//!
//! Chromium-based browsers re-read their policies while running, so a URL
//! blocklist takes effect immediately, covers all subdomains and shows a
//! proper "blocked" page. Policies also turn off DNS-over-HTTPS so browsers
//! can't route around the hosts file. Firefox reads its policies at start-up.
//!
//! The policy contents are the same everywhere; the platform supplies the
//! file locations as a [`Layout`].

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

use deepwork_core::model::{
    website_rule_covered_by, website_rule_has_narrower_conflict, website_rule_overlaps,
    website_rule_parts,
};
use deepwork_core::protocol::{BrowserEnforcementState, BrowserEntry, BrowserPolicyStatus};
use serde_json::{Map, Value, json};

use crate::platform::ProcessTable;
use crate::procs::Proc;

pub const POLICY_FILE: &str = "deepwork.json";

/// A Chromium-based browser that reads JSON policy files from a directory.
pub struct ChromiumFlavor {
    /// Human-readable browser name (e.g. "Chrome", "Brave").
    pub name: &'static str,
    pub dir: &'static str,
    /// Files whose presence means the browser is installed.
    pub markers: &'static [&'static str],
}

/// Per-browser-family policy options used to coordinate with the companion
/// browser extension.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PolicyOptions {
    /// Keep DNS-over-HTTPS disabled in Firefox `policies.json`, but omit
    /// `WebsiteFilter` so the connected companion extension can intercept
    /// navigations and render in-tab block pages or redirects.
    pub defer_firefox_url_filter: bool,
}

/// Chromium policies kept somewhere other than JSON files (the Windows
/// registry), with the same contents as [`chromium_policy`].
pub trait PolicyStore: Send {
    /// Enforce website policies (`domains` blocked, optional `allowed` for
    /// allowlist mode, and block-mode `exceptions` for URL path exceptions).
    /// Empty `domains` and `allowed == None` restores what was there before.
    fn apply(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
    ) -> std::io::Result<()>;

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

    /// Whether this platform configures Firefox `policies.json`.
    pub fn has_firefox(&self) -> bool {
        self.firefox.is_some()
    }
}

/// Chromium reads at most this many entries of `URLBlocklist`.
pub const CHROMIUM_MAX_ENTRIES: usize = 1000;

/// Maximum number of domains written to Firefox's `WebsiteFilter.Block`
/// (each domain adds two wildcard rules). Matches [`CHROMIUM_MAX_ENTRIES`];
/// the hosts file still covers the rest.
pub const FIREFOX_MAX_ENTRIES: usize = CHROMIUM_MAX_ENTRIES;

/// All websites, for a block that allows only some. Unlike `*`, this leaves
/// local files and the browser's own tools alone.
pub const CHROMIUM_ALL_SITES: [&str; 2] = ["http://*", "https://*"];
const FIREFOX_ALL_SITES: &str = "*://*/*";

/// This computer. Blocks that allow only some websites don't cover it: it is
/// no website, and people can't add it to the ones that are allowed.
pub const LOCAL_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

/// How many `domains`, and `allowed` ones, fit into Chromium's lists next to
/// [`CHROMIUM_ALL_SITES`] and [`LOCAL_HOSTS`].
pub const CHROMIUM_ALLOW_MODE_CAPS: (usize, usize) = (
    CHROMIUM_MAX_ENTRIES - CHROMIUM_ALL_SITES.len(),
    CHROMIUM_MAX_ENTRIES - LOCAL_HOSTS.len(),
);

/// Translate a normalized website rule into Firefox `WebsiteFilter` match
/// patterns `(apex_pattern, subdomain_pattern)`.
///
/// - Bare domain `example.com` -> `("*://example.com/*", "*://*.example.com/*")`.
/// - Path/wildcard `youtube.com/shorts` -> `("*://youtube.com/shorts*", "*://*.youtube.com/shorts*")`.
/// - Wildcard ending in `*` (`reddit.com/r/*`) avoids a redundant double `**`.
pub fn firefox_patterns(rule: &str) -> (String, String) {
    match website_rule_parts(rule) {
        (host, None) => (format!("*://{host}/*"), format!("*://*.{host}/*")),
        (host, Some(path)) => {
            if path.ends_with('*') {
                (format!("*://{host}{path}"), format!("*://*.{host}{path}"))
            } else {
                (format!("*://{host}{path}*"), format!("*://*.{host}{path}*"))
            }
        }
    }
}

/// The policy for `domains` (most important first), optional `allowed` rules
/// when website allowlist mode is active, and block-mode URL path `exceptions`.
/// Chromium ignores entries beyond [`CHROMIUM_MAX_ENTRIES`], so rules added
/// later can't push out those that were locked already.
pub fn chromium_policy(
    domains: &[String],
    allowed: Option<&[String]>,
    exceptions: &[String],
) -> Value {
    match allowed {
        None => {
            let first: BTreeSet<&String> = domains.iter().take(CHROMIUM_MAX_ENTRIES).collect();
            if exceptions.is_empty() {
                json!({
                    "DnsOverHttpsMode": "off",
                    "BuiltInDnsClientEnabled": false,
                    "URLBlocklist": first,
                })
            } else {
                let allowlist: BTreeSet<&String> =
                    exceptions.iter().take(CHROMIUM_MAX_ENTRIES).collect();
                json!({
                    "DnsOverHttpsMode": "off",
                    "BuiltInDnsClientEnabled": false,
                    "URLBlocklist": first,
                    "URLAllowlist": allowlist,
                })
            }
        }
        Some(allowed_domains) => {
            let (domain_cap, allowed_cap) = CHROMIUM_ALLOW_MODE_CAPS;
            let first: BTreeSet<&String> = domains.iter().take(domain_cap).collect();
            let blocklist: Vec<&str> = CHROMIUM_ALL_SITES
                .into_iter()
                .chain(first.into_iter().map(String::as_str))
                .collect();
            let first: BTreeSet<&String> = allowed_domains.iter().take(allowed_cap).collect();
            let allowlist: Vec<&str> = first
                .into_iter()
                .map(String::as_str)
                .chain(LOCAL_HOSTS)
                .collect();
            json!({
                "DnsOverHttpsMode": "off",
                "BuiltInDnsClientEnabled": false,
                "URLBlocklist": blocklist,
                "URLAllowlist": allowlist,
            })
        }
    }
}

struct FirefoxPolicyOutput {
    value: Value,
    exceptions_suppressed: usize,
}

/// Firefox's `policies.json` value with our settings merged into `current`,
/// the file as it is now. Only `DNSOverHTTPS` and `WebsiteFilter` are ours,
/// built on what `original` (the file before DeepWork touched it) had there.
/// Without domains (and without allowlist mode) they are `original`'s again:
/// encrypted DNS is only turned off while websites are blocked. Everything
/// else stays as it is in `current`, so policies that change during a block
/// are kept.
pub fn firefox_policy(
    current: &Value,
    original: &Value,
    domains: &[String],
    allowed: Option<&[String]>,
    exceptions: &[String],
) -> Value {
    build_firefox_policy(current, original, domains, allowed, exceptions, false).value
}

/// Like [`firefox_policy`], but when `defer_url_filter` is true (because the
/// companion Firefox extension is actively connected), keeps `DNSOverHTTPS`
/// disabled while restoring `WebsiteFilter` to its original state so the
/// extension can render in-tab block pages or redirects.
#[cfg_attr(not(test), allow(dead_code))]
pub fn firefox_policy_with_options(
    current: &Value,
    original: &Value,
    domains: &[String],
    allowed: Option<&[String]>,
    exceptions: &[String],
    defer_url_filter: bool,
) -> Value {
    build_firefox_policy(
        current,
        original,
        domains,
        allowed,
        exceptions,
        defer_url_filter,
    )
    .value
}

fn build_firefox_policy(
    current: &Value,
    original: &Value,
    domains: &[String],
    allowed: Option<&[String]>,
    exceptions: &[String],
    defer_url_filter: bool,
) -> FirefoxPolicyOutput {
    let mut root = current.as_object().cloned().unwrap_or_default();
    let mut policies = root
        .get("policies")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    let mut exceptions_suppressed = 0usize;
    if domains.is_empty() && allowed.is_none() {
        for name in ["DNSOverHTTPS", "WebsiteFilter"] {
            match original.pointer(&format!("/policies/{name}")) {
                Some(v) => policies.insert(name.into(), v.clone()),
                None => policies.remove(name),
            };
        }
    } else if defer_url_filter {
        policies.insert(
            "DNSOverHTTPS".into(),
            json!({ "Enabled": false, "Locked": true }),
        );
        match original.pointer("/policies/WebsiteFilter") {
            Some(v) => policies.insert("WebsiteFilter".into(), v.clone()),
            None => policies.remove("WebsiteFilter"),
        };
    } else {
        policies.insert(
            "DNSOverHTTPS".into(),
            json!({ "Enabled": false, "Locked": true }),
        );
        let mut filter = original
            .pointer("/policies/WebsiteFilter")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut block: Vec<Value> = original
            .pointer("/policies/WebsiteFilter/Block")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        match allowed {
            None => {
                for d in domains
                    .iter()
                    .take(FIREFOX_MAX_ENTRIES)
                    .collect::<BTreeSet<_>>()
                {
                    let (apex, sub) = firefox_patterns(d);
                    block.push(json!(apex));
                    block.push(json!(sub));
                }
                if !exceptions.is_empty() {
                    let (ex_list, suppressed) =
                        build_firefox_exceptions(original, exceptions, domains, false);
                    exceptions_suppressed = suppressed;
                    filter.insert("Exceptions".into(), Value::Array(ex_list));
                }
            }
            Some(allowed_domains) => {
                let mut seen_block = seeded_string_set(&block);
                push_unique_string(&mut block, &mut seen_block, FIREFOX_ALL_SITES.to_string());
                for d in domains
                    .iter()
                    .take(FIREFOX_MAX_ENTRIES)
                    .collect::<BTreeSet<_>>()
                {
                    let (apex, sub) = firefox_patterns(d);
                    push_unique_string(&mut block, &mut seen_block, apex);
                    push_unique_string(&mut block, &mut seen_block, sub);
                }
                let (mut ex_list, suppressed) =
                    build_firefox_exceptions(original, allowed_domains, domains, true);
                ex_list.extend(LOCAL_HOSTS.map(|h| json!(format!("*://{h}/*"))));
                ex_list.push(json!("*://*.localhost/*"));
                exceptions_suppressed = suppressed;
                filter.insert("Exceptions".into(), Value::Array(ex_list));
            }
        }
        filter.insert("Block".into(), Value::Array(block));
        policies.insert("WebsiteFilter".into(), Value::Object(filter));
    }
    root.insert("policies".into(), Value::Object(policies));
    FirefoxPolicyOutput {
        value: Value::Object(root),
        exceptions_suppressed,
    }
}

/// Build Firefox's `WebsiteFilter.Exceptions` array from `original`'s existing
/// entries plus conflict-filtered `candidates`, returning the list and the
/// count of exceptions suppressed due to apex or subdomain conflicts.
///
/// Firefox evaluates `Exceptions` before `Block` without host- or
/// path-specificity precedence: when `skip_denied` is true (allowlist mode),
/// any candidate covered by `denied` is skipped without counting as a conflict
/// suppression; any candidate conflicting with a narrower denied path on the
/// same (or parent) host is omitted; and any candidate whose strict subdomain
/// has a conflicting denied rule omits its wildcard subdomain pattern.
fn build_firefox_exceptions(
    original: &Value,
    candidates: &[String],
    denied: &[String],
    skip_denied: bool,
) -> (Vec<Value>, usize) {
    let mut ex_list: Vec<Value> = original
        .pointer("/policies/WebsiteFilter/Exceptions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if candidates.is_empty() {
        return (ex_list, 0);
    }
    let mut seen = seeded_string_set(&ex_list);
    let denied_index = DeniedRuleIndex::new(denied);
    let mut suppressed = 0usize;
    for candidate in candidates
        .iter()
        .take(FIREFOX_MAX_ENTRIES)
        .collect::<BTreeSet<_>>()
    {
        if skip_denied && denied_index.is_denied_by_any(candidate) {
            continue;
        }
        if denied_index.has_apex_path_conflict(candidate) {
            suppressed += 1;
            continue;
        }
        let (apex, sub) = firefox_patterns(candidate);
        push_unique_string(&mut ex_list, &mut seen, apex);
        if denied_index.has_subdomain_conflict(candidate) {
            suppressed += 1;
        } else {
            push_unique_string(&mut ex_list, &mut seen, sub);
        }
    }
    (ex_list, suppressed)
}

fn seeded_string_set(values: &[Value]) -> HashSet<String> {
    values
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn push_unique_string(list: &mut Vec<Value>, seen: &mut HashSet<String>, value: String) {
    if !seen.contains(&value) {
        seen.insert(value.clone());
        list.push(Value::String(value));
    }
}

#[derive(Default)]
struct DeniedHostRules<'a> {
    has_bare: bool,
    path_rules: Vec<&'a str>,
}

/// Pre-indexed view of denied website rules for O(L) host/ancestor conflict
/// lookups during Firefox policy generation.
struct DeniedRuleIndex<'a> {
    /// Denied rules keyed by their exact normalized host.
    by_host: HashMap<&'a str, DeniedHostRules<'a>>,
    /// Denied rules on strict subdomains of each ancestor host.
    by_subdomain_ancestor: HashMap<&'a str, DeniedHostRules<'a>>,
}

impl<'a> DeniedRuleIndex<'a> {
    fn new(denied: &'a [String]) -> Self {
        let mut by_host: HashMap<&'a str, DeniedHostRules<'a>> =
            HashMap::with_capacity(denied.len());
        let mut by_subdomain_ancestor: HashMap<&'a str, DeniedHostRules<'a>> = HashMap::new();
        for rule in denied {
            let rule = rule.as_str();
            let (host, path) = website_rule_parts(rule);
            let entry = by_host.entry(host).or_default();
            if path.is_none() {
                entry.has_bare = true;
            } else {
                entry.path_rules.push(rule);
            }

            let mut rest = host;
            while let Some(dot) = rest.find('.') {
                rest = &rest[dot + 1..];
                let sub_entry = by_subdomain_ancestor.entry(rest).or_default();
                if path.is_none() {
                    sub_entry.has_bare = true;
                    sub_entry.path_rules.clear();
                } else if !sub_entry.has_bare {
                    sub_entry.path_rules.push(rule);
                }
            }
        }
        Self {
            by_host,
            by_subdomain_ancestor,
        }
    }

    /// Whether `rule` is covered by any denied rule in the index.
    fn is_denied_by_any(&self, rule: &str) -> bool {
        let (host, path) = website_rule_parts(rule);
        let mut ancestor = host;
        loop {
            if let Some(entry) = self.by_host.get(ancestor)
                && (entry.has_bare
                    || (path.is_some()
                        && entry
                            .path_rules
                            .iter()
                            .any(|blocked| website_rule_covered_by(rule, blocked))))
            {
                return true;
            }
            match ancestor.find('.') {
                Some(dot) => ancestor = &ancestor[dot + 1..],
                None => return false,
            }
        }
    }

    /// Whether any denied rule on `rule`'s host (or a parent host covering it) has
    /// a narrower, equal, or cross-overlapping path that `rule`'s apex pattern
    /// would bypass in Firefox `WebsiteFilter.Exceptions`.
    fn has_apex_path_conflict(&self, rule: &str) -> bool {
        let (host, path) = website_rule_parts(rule);
        let mut ancestor = host;
        loop {
            if let Some(entry) = self.by_host.get(ancestor)
                && !entry.path_rules.is_empty()
                && (path.is_none()
                    || entry
                        .path_rules
                        .iter()
                        .any(|blocked| website_rule_has_narrower_conflict(rule, blocked)))
            {
                return true;
            }
            match ancestor.find('.') {
                Some(dot) => ancestor = &ancestor[dot + 1..],
                None => return false,
            }
        }
    }

    /// Whether any denied rule on a strict subdomain of `rule`'s host overlaps
    /// `rule`'s wildcard subdomain pattern `*://*.<host><path>*`.
    fn has_subdomain_conflict(&self, rule: &str) -> bool {
        let (host, path) = website_rule_parts(rule);
        let Some(entry) = self.by_subdomain_ancestor.get(host) else {
            return false;
        };
        if entry.has_bare {
            return true;
        }
        if path.is_none() {
            return !entry.path_rules.is_empty();
        }
        entry
            .path_rules
            .iter()
            .any(|blocked| website_rule_overlaps(rule, blocked))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    ino: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    Some(FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
        #[cfg(unix)]
        ino,
    })
}

fn is_untrusted_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
        && !path.parent().is_some_and(crate::admin_only)
}

struct ChromiumCache {
    top_domains: Vec<String>,
    top_allowed: Option<Vec<String>>,
    top_exceptions: Vec<String>,
    serialized: Vec<u8>,
    flavor_stamps: HashMap<PathBuf, FileStamp>,
}

struct CachedBackup {
    stamp: FileStamp,
    text: String,
    value: Value,
}

#[derive(Default)]
struct FirefoxCache {
    backup: Option<CachedBackup>,
    last_domains: Option<Vec<String>>,
    last_allowed: Option<Option<Vec<String>>>,
    last_exceptions: Option<Vec<String>>,
    last_defer_url_filter: Option<bool>,
    last_policy_path: Option<PathBuf>,
    last_policy_stamp: Option<FileStamp>,
    restart_required: bool,
    /// `(pid, start_time)` pairs of Firefox processes running when
    /// `policies.json` was last updated. `None` when process tracking is
    /// unavailable (e.g. macOS), preserving `restart_required` until idle.
    stale_firefox_procs: Option<HashSet<(u32, u64)>>,
    /// While the file has a URL filter: the running Firefoxes that started
    /// before it got there, so they don't use it. `None` when not known.
    without_filter: Option<HashSet<(u32, u64)>>,
    /// The running Firefoxes that read a filter which is gone from the file.
    /// They use it until they are restarted.
    old_filter: HashSet<(u32, u64)>,
    exceptions_suppressed: usize,
}

fn proc_basename(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

fn is_firefox_binary_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let without_deleted = lower.strip_suffix(" (deleted)").unwrap_or(&lower);
    let stem = without_deleted
        .strip_suffix(".exe")
        .unwrap_or(without_deleted);
    matches!(
        stem,
        "firefox"
            | "firefox-bin"
            | "firefox-esr"
            | "firefox-esr-bin"
            | "firefox-beta"
            | "firefox-beta-bin"
            | "firefox-nightly"
            | "firefox-nightly-bin"
            | "firefox-developer-edition"
            | "firefox-developer-edition-bin"
    )
}

fn is_firefox_app_id(app_id: &str) -> bool {
    matches!(
        app_id.trim().to_ascii_lowercase().as_str(),
        "org.mozilla.firefox"
            | "org.mozilla.firefox.esr"
            | "firefox"
            | "firefox-esr"
            | "firefox_firefox"
            | "snap.firefox.firefox"
    )
}

/// Whether `p` belongs to a user Firefox process (standard, ESR, Beta/Nightly,
/// Flatpak, Snap, or Windows) without matching unrelated helper tools.
pub(crate) fn is_firefox_process(p: &Proc) -> bool {
    if p.privileged {
        return false;
    }
    is_firefox_binary_name(proc_basename(&p.exe))
        || is_firefox_binary_name(proc_basename(&p.argv0))
        || is_firefox_binary_name(&p.comm)
        || p.app_id.as_deref().is_some_and(is_firefox_app_id)
}

fn running_firefox_procs(processes: &dyn ProcessTable) -> Vec<Proc> {
    let mut procs = processes.list();
    procs.retain(is_firefox_process);
    procs
}

fn proc_ids(procs: &[Proc]) -> HashSet<(u32, u64)> {
    procs.iter().map(|p| (p.pid, p.start_time)).collect()
}

/// The ids of the running Firefoxes, without their helper processes.
fn main_proc_ids(procs: &[Proc]) -> HashSet<(u32, u64)> {
    let pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
    procs
        .iter()
        .filter(|p| !pids.contains(&p.ppid))
        .map(|p| (p.pid, p.start_time))
        .collect()
}

fn refresh_firefox_restart_required(ff: &mut FirefoxCache, processes: Option<&dyn ProcessTable>) {
    if !ff.restart_required {
        return;
    }
    let (Some(stale), Some(table)) = (ff.stale_firefox_procs.as_mut(), processes) else {
        return;
    };
    let live: HashSet<(u32, u64)> = table
        .list()
        .into_iter()
        .map(|p| (p.pid, p.start_time))
        .collect();
    stale.retain(|id| live.contains(id));
    if stale.is_empty() {
        ff.restart_required = false;
        ff.stale_firefox_procs = None;
    }
}

impl FirefoxCache {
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

    fn load_backup(
        &mut self,
        backup: &Path,
        refresh_cache: bool,
    ) -> std::io::Result<(String, Value)> {
        if let Some(b) = self.backup.as_ref()
            && file_stamp(backup).as_ref() == Some(&b.stamp)
        {
            return Ok((b.text.clone(), b.value.clone()));
        }
        let text = match fs::read_to_string(backup) {
            Ok(text) => text,
            Err(e) => {
                self.backup = None;
                return Err(e);
            }
        };
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if refresh_cache {
            self.backup = file_stamp(backup).map(|stamp| CachedBackup {
                stamp,
                text: text.clone(),
                value: value.clone(),
            });
        }
        Ok((text, value))
    }
}

#[derive(Default)]
struct PolicyCache {
    chromium: Option<ChromiumCache>,
    firefox: FirefoxCache,
    status: BrowserPolicyStatus,
}

#[derive(Debug, PartialEq, Eq)]
struct PolicySlices<'a> {
    domains: &'a [String],
    allowed: Option<&'a [String]>,
    exceptions: &'a [String],
    blocked_truncated: usize,
    allowed_truncated: usize,
}

impl<'a> PolicySlices<'a> {
    fn for_chromium(
        domains: &'a [String],
        allowed: Option<&'a [String]>,
        exceptions: &'a [String],
    ) -> Self {
        Self::capped(
            domains,
            allowed,
            exceptions,
            CHROMIUM_MAX_ENTRIES,
            CHROMIUM_ALLOW_MODE_CAPS,
            false,
        )
    }

    fn for_firefox(
        domains: &'a [String],
        allowed: Option<&'a [String]>,
        exceptions: &'a [String],
    ) -> Self {
        Self::capped(
            domains,
            allowed,
            exceptions,
            FIREFOX_MAX_ENTRIES,
            (FIREFOX_MAX_ENTRIES, FIREFOX_MAX_ENTRIES),
            true,
        )
    }

    fn capped(
        domains: &'a [String],
        allowed: Option<&'a [String]>,
        exceptions: &'a [String],
        max_entries: usize,
        (allow_mode_domains, allow_mode_allowed): (usize, usize),
        keep_all_domains_in_allowlist: bool,
    ) -> Self {
        if domains.is_empty() && allowed.is_none() {
            return Self {
                domains: &[],
                allowed: None,
                exceptions: &[],
                blocked_truncated: 0,
                allowed_truncated: 0,
            };
        }
        let domain_cap = if allowed.is_some() {
            allow_mode_domains
        } else {
            max_entries
        };
        let top_domains = if keep_all_domains_in_allowlist && allowed.is_some() {
            domains
        } else {
            &domains[..domains.len().min(domain_cap)]
        };
        let top_allowed = allowed.map(|a| &a[..a.len().min(allow_mode_allowed)]);
        let top_exceptions = if allowed.is_some() {
            &[]
        } else {
            &exceptions[..exceptions.len().min(max_entries)]
        };
        let blocked_truncated = domains.len().saturating_sub(domain_cap);
        let allowed_truncated = match allowed {
            Some(a) => a.len().saturating_sub(allow_mode_allowed),
            None => exceptions.len().saturating_sub(max_entries),
        };
        Self {
            domains: top_domains,
            allowed: top_allowed,
            exceptions: top_exceptions,
            blocked_truncated,
            allowed_truncated,
        }
    }
}

#[derive(Default)]
struct BackendOutcome {
    browsers: Vec<BrowserEntry>,
    errors: Vec<String>,
    detected: bool,
    firefox_skipped_non_admin: bool,
    firefox_restart_required: bool,
    firefox_restart_to_unblock: bool,
    firefox_exceptions_suppressed: usize,
}

fn build_status(
    chromium_files: BackendOutcome,
    chromium_store: BackendOutcome,
    firefox: BackendOutcome,
    chromium_slices: &PolicySlices<'_>,
    firefox_slices: &PolicySlices<'_>,
) -> BrowserPolicyStatus {
    let chromium_detected = chromium_files.detected || chromium_store.detected;
    let firefox_detected = firefox.detected;

    let mut browsers = Vec::with_capacity(
        chromium_files.browsers.len() + chromium_store.browsers.len() + firefox.browsers.len(),
    );
    browsers.extend(chromium_files.browsers);
    browsers.extend(chromium_store.browsers);
    browsers.extend(firefox.browsers);

    let mut errors = Vec::with_capacity(
        chromium_files.errors.len() + chromium_store.errors.len() + firefox.errors.len(),
    );
    errors.extend(chromium_files.errors);
    errors.extend(chromium_store.errors);
    errors.extend(firefox.errors);

    let error = (!errors.is_empty()).then(|| errors.join("; "));
    BrowserPolicyStatus {
        browsers,
        firefox_skipped_non_admin: firefox.firefox_skipped_non_admin,
        firefox_restart_required: firefox.firefox_restart_required,
        firefox_restart_to_unblock: firefox.firefox_restart_to_unblock,
        chromium_blocked_truncated: if chromium_detected {
            chromium_slices.blocked_truncated
        } else {
            0
        },
        chromium_allowed_truncated: if chromium_detected {
            chromium_slices.allowed_truncated
        } else {
            0
        },
        firefox_blocked_truncated: if firefox_detected {
            firefox_slices.blocked_truncated
        } else {
            0
        },
        firefox_allowed_truncated: if firefox_detected {
            firefox_slices.allowed_truncated
        } else {
            0
        },
        firefox_exceptions_suppressed: if firefox_detected {
            firefox.firefox_exceptions_suppressed
        } else {
            0
        },
        error,
    }
}

/// Writes policy files, under `root` in the sandbox.
pub struct Policies {
    pub layout: Layout,
    pub root: PathBuf,
    pub state_dir: PathBuf,
    /// Sandbox: files go under `root` and every browser counts as installed.
    pub sandbox: bool,
    cache: Mutex<PolicyCache>,
}

impl Policies {
    pub fn new(layout: Layout, root: PathBuf, state_dir: PathBuf, sandbox: bool) -> Self {
        Self {
            layout,
            root,
            state_dir,
            sandbox,
            cache: Mutex::new(PolicyCache::default()),
        }
    }

    fn path(&self, abs: &str) -> PathBuf {
        if !self.sandbox {
            return PathBuf::from(abs);
        }
        // "/etc/x" and "C:\\Program Files\\x" both end up below root.
        let rel = abs
            .split_once(":\\")
            .map_or(abs, |(_, rest)| rest)
            .trim_start_matches(['/', '\\']);
        self.root.join(rel)
    }

    fn installed(&self, markers: &[&str]) -> bool {
        self.sandbox || markers.iter().any(|m| Path::new(m).exists())
    }

    fn lock_cache(&self) -> MutexGuard<'_, PolicyCache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether to look again whether Firefox was restarted, after a block.
    pub fn waits_for_firefox(&self) -> bool {
        self.lock_cache().status.firefox_restart_to_unblock
    }

    /// Latest browser policy status captured during the most recent `apply` cycle.
    pub fn status(&self) -> BrowserPolicyStatus {
        self.lock_cache().status.clone()
    }

    /// Apply website policies (`domains` blocked, optional `allowed` for
    /// allowlist mode, and block-mode URL path `exceptions`). Empty `domains`
    /// and `None` `allowed` takes our policies out.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn apply(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
    ) -> std::io::Result<()> {
        self.apply_with_options(domains, allowed, exceptions, PolicyOptions::default())
    }

    /// Like [`Self::apply`], coordinating URL filter deferral with the
    /// companion browser extension via `options`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn apply_with_options(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
        options: PolicyOptions,
    ) -> std::io::Result<()> {
        self.apply_with_options_and_processes(domains, allowed, exceptions, options, None)
    }

    /// Like [`Self::apply_with_options`], inspecting `processes` (when
    /// available on this platform) to track pre-existing Firefox processes
    /// across policy updates and clear `firefox_restart_required` once they
    /// exit.
    pub fn apply_with_options_and_processes(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
        options: PolicyOptions,
        processes: Option<&dyn ProcessTable>,
    ) -> std::io::Result<()> {
        let inactive = domains.is_empty() && allowed.is_none();
        let chromium_slices = PolicySlices::for_chromium(domains, allowed, exceptions);
        let firefox_slices = PolicySlices::for_firefox(domains, allowed, exceptions);

        let chromium_files =
            self.reconcile_chromium_files(inactive, domains, allowed, exceptions, &chromium_slices);
        let chromium_store = self.reconcile_chromium_store(inactive, domains, allowed, exceptions);
        let firefox = self.reconcile_firefox(
            inactive,
            domains,
            allowed,
            exceptions,
            &firefox_slices,
            options.defer_firefox_url_filter,
            processes,
        );
        let status = build_status(
            chromium_files,
            chromium_store,
            firefox,
            &chromium_slices,
            &firefox_slices,
        );

        let error = status.error.clone();
        self.lock_cache().status = status;

        match error {
            None => Ok(()),
            Some(msg) => Err(std::io::Error::other(msg)),
        }
    }

    fn reconcile_chromium_files(
        &self,
        inactive: bool,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
        slices: &PolicySlices<'_>,
    ) -> BackendOutcome {
        let mut outcome = BackendOutcome::default();
        if inactive {
            for flavor in self.layout.chromium {
                let dir = self.path(flavor.dir);
                let file = dir.join(POLICY_FILE);
                let detected = self.installed(flavor.markers) || dir.exists();
                let mut failed = false;
                if file.exists()
                    && let Err(e) = fs::remove_file(&file)
                {
                    outcome.errors.push(format!("{}: {e}", file.display()));
                    failed = true;
                }
                if detected || failed {
                    outcome.detected = true;
                    outcome.browsers.push(BrowserEntry {
                        name: flavor.name.to_string(),
                        state: if failed {
                            BrowserEnforcementState::Error
                        } else {
                            BrowserEnforcementState::Idle
                        },
                    });
                }
            }
            self.lock_cache().chromium = None;
        } else if !self.layout.chromium.is_empty() {
            self.apply_chromium(domains, allowed, exceptions, slices, &mut outcome);
        }
        outcome
    }

    fn reconcile_chromium_store(
        &self,
        inactive: bool,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
    ) -> BackendOutcome {
        let mut outcome = BackendOutcome::default();
        let Some(store) = &self.layout.chromium_store else {
            return outcome;
        };
        let names = store.browser_names();
        outcome.detected = !names.is_empty();
        let store_err = store.apply(domains, allowed, exceptions).err();
        if let Some(e) = &store_err {
            outcome.errors.push(format!("chromium policy store: {e}"));
        }
        for name in names {
            let state = if store_err.is_some() {
                BrowserEnforcementState::Error
            } else if inactive {
                BrowserEnforcementState::Idle
            } else {
                BrowserEnforcementState::Enforcing
            };
            outcome.browsers.push(BrowserEntry { name, state });
        }
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    fn reconcile_firefox(
        &self,
        inactive: bool,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
        slices: &PolicySlices<'_>,
        defer_url_filter: bool,
        processes: Option<&dyn ProcessTable>,
    ) -> BackendOutcome {
        let mut outcome = BackendOutcome::default();
        let Some((policy, markers)) = self.layout.firefox else {
            return outcome;
        };
        let file = self.path(policy);
        let dir = file.parent().unwrap_or(Path::new("/"));
        let detected = self.installed(markers) || file.exists();
        if inactive {
            let restore_res = self.restore_firefox(policy, processes);
            if let Ok(restart_to_unblock) = restore_res {
                outcome.firefox_restart_to_unblock = restart_to_unblock;
            }
            if let Err(e) = &restore_res {
                outcome.errors.push(format!("firefox: {e}"));
            }
            if detected || restore_res.is_err() {
                outcome.detected = true;
                let non_admin = !self.sandbox && !crate::admin_only(dir);
                if non_admin {
                    outcome.firefox_skipped_non_admin = true;
                }
                let state = if restore_res.is_err() {
                    BrowserEnforcementState::Error
                } else if non_admin {
                    BrowserEnforcementState::SkippedNonAdmin
                } else {
                    BrowserEnforcementState::Idle
                };
                outcome.browsers.push(BrowserEntry {
                    name: "Firefox".to_string(),
                    state,
                });
            }
            return outcome;
        }
        if !detected {
            return outcome;
        }

        outcome.detected = true;
        // Firefox can be installed where users may write (e.g. an app bundle
        // a user copied). The service doesn't write there: a link could send
        // the file anywhere.
        if !self.sandbox && !crate::admin_only(dir) {
            eprintln!(
                "deepwork: not writing Firefox's policies: {} can be changed by \
                 non-administrators",
                dir.display()
            );
            outcome.firefox_skipped_non_admin = true;
            {
                let mut guard = self.lock_cache();
                guard.firefox.restart_required = false;
                guard.firefox.stale_firefox_procs = None;
                guard.firefox.exceptions_suppressed = 0;
            }
            outcome.browsers.push(BrowserEntry {
                name: "Firefox".to_string(),
                state: BrowserEnforcementState::SkippedNonAdmin,
            });
            return outcome;
        }

        match self.apply_firefox(
            policy,
            domains,
            allowed,
            exceptions,
            slices,
            defer_url_filter,
            processes,
        ) {
            Ok((restart_required, exceptions_suppressed)) => {
                // A connected extension blocks new websites right away.
                let restart_required = restart_required && !defer_url_filter;
                outcome.firefox_restart_required = restart_required;
                outcome.firefox_exceptions_suppressed = exceptions_suppressed;
                let state = if restart_required {
                    BrowserEnforcementState::RestartRequired
                } else {
                    BrowserEnforcementState::Enforcing
                };
                outcome.browsers.push(BrowserEntry {
                    name: "Firefox".to_string(),
                    state,
                });
            }
            Err(e) => {
                outcome.errors.push(format!("firefox: {e}"));
                outcome.browsers.push(BrowserEntry {
                    name: "Firefox".to_string(),
                    state: BrowserEnforcementState::Error,
                });
            }
        }
        outcome
    }

    fn apply_chromium(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
        slices: &PolicySlices<'_>,
        outcome: &mut BackendOutcome,
    ) {
        let mut guard = self.lock_cache();
        let Some(cache) = self.ensure_chromium_cache(
            &mut guard.chromium,
            domains,
            allowed,
            exceptions,
            slices,
            outcome,
        ) else {
            return;
        };

        for flavor in self.layout.chromium {
            self.sync_chromium_flavor(flavor, cache, outcome);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_chromium_cache<'a>(
        &self,
        slot: &'a mut Option<ChromiumCache>,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
        slices: &PolicySlices<'_>,
        outcome: &mut BackendOutcome,
    ) -> Option<&'a mut ChromiumCache> {
        let same_top = slot.as_ref().is_some_and(|c| {
            c.top_domains.as_slice() == slices.domains
                && c.top_allowed.as_deref() == slices.allowed
                && c.top_exceptions.as_slice() == slices.exceptions
        });

        if !same_top {
            let serialized = match serde_json::to_string_pretty(&chromium_policy(
                domains, allowed, exceptions,
            )) {
                Ok(s) => s.into_bytes(),
                Err(e) => {
                    outcome
                        .errors
                        .push(format!("chromium policy serialize: {e}"));
                    for flavor in self.layout.chromium {
                        let dir = self.path(flavor.dir);
                        if self.installed(flavor.markers) || dir.exists() {
                            outcome.detected = true;
                            outcome.browsers.push(BrowserEntry {
                                name: flavor.name.to_string(),
                                state: BrowserEnforcementState::Error,
                            });
                        }
                    }
                    return None;
                }
            };
            *slot = Some(ChromiumCache {
                top_domains: slices.domains.to_vec(),
                top_allowed: slices.allowed.map(<[String]>::to_vec),
                top_exceptions: slices.exceptions.to_vec(),
                serialized,
                flavor_stamps: HashMap::new(),
            });
        }

        slot.as_mut()
    }

    fn sync_chromium_flavor(
        &self,
        flavor: &ChromiumFlavor,
        cache: &mut ChromiumCache,
        outcome: &mut BackendOutcome,
    ) {
        let dir = self.path(flavor.dir);
        let file = dir.join(POLICY_FILE);
        if !self.installed(flavor.markers) && !dir.exists() {
            return;
        }
        outcome.detected = true;
        if !is_untrusted_symlink(&file) {
            if let Some(cached) = cache.flavor_stamps.get(&file)
                && file_stamp(&file).as_ref() == Some(cached)
            {
                outcome.browsers.push(BrowserEntry {
                    name: flavor.name.to_string(),
                    state: BrowserEnforcementState::Enforcing,
                });
                return;
            }
            if fs::read(&file).ok().as_deref() == Some(cache.serialized.as_slice()) {
                if let Some(stamp) = file_stamp(&file) {
                    cache.flavor_stamps.insert(file, stamp);
                }
                outcome.browsers.push(BrowserEntry {
                    name: flavor.name.to_string(),
                    state: BrowserEnforcementState::Enforcing,
                });
                return;
            }
        }
        let write_res = fs::create_dir_all(&dir)
            .and_then(|()| crate::write_atomic(&file, &cache.serialized, 0o644));
        match write_res {
            Ok(()) => {
                if let Some(stamp) = file_stamp(&file) {
                    cache.flavor_stamps.insert(file, stamp);
                } else {
                    cache.flavor_stamps.remove(&file);
                }
                outcome.browsers.push(BrowserEntry {
                    name: flavor.name.to_string(),
                    state: BrowserEnforcementState::Enforcing,
                });
            }
            Err(e) => {
                cache.flavor_stamps.remove(&file);
                outcome.errors.push(format!("{}: {e}", file.display()));
                outcome.browsers.push(BrowserEntry {
                    name: flavor.name.to_string(),
                    state: BrowserEnforcementState::Error,
                });
            }
        }
    }

    fn firefox_backup(&self) -> PathBuf {
        self.state_dir.join("firefox-policies.orig.json")
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_firefox(
        &self,
        policy: &str,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
        slices: &PolicySlices<'_>,
        defer_url_filter: bool,
        processes: Option<&dyn ProcessTable>,
    ) -> std::io::Result<(bool, usize)> {
        let file = self.path(policy);
        let dir = file.parent().unwrap_or(Path::new("/"));
        let backup = self.firefox_backup();
        let mut guard = self.lock_cache();
        let ff = &mut guard.firefox;

        if ff.last_domains.as_deref() == Some(slices.domains)
            && ff.last_allowed.as_ref().map(|o| o.as_deref()) == Some(slices.allowed)
            && ff.last_exceptions.as_deref() == Some(slices.exceptions)
            && ff.last_defer_url_filter == Some(defer_url_filter)
            && ff.last_policy_path.as_deref() == Some(file.as_path())
            && !is_untrusted_symlink(&file)
            && let Some(policy_stamp) = file_stamp(&file)
            && ff.last_policy_stamp.as_ref() == Some(&policy_stamp)
            && let Some(cached_backup) = ff.backup.as_ref()
            && file_stamp(&backup).as_ref() == Some(&cached_backup.stamp)
        {
            refresh_firefox_restart_required(ff, processes);
            return Ok((ff.restart_required, ff.exceptions_suppressed));
        }

        let current = read_policies(&file)?;
        let first = !backup.exists();
        if first {
            // Remember what was there before (or that nothing was).
            let (orig_text, orig_val) = match &current {
                Some((text, val)) => (text.clone(), val.clone()),
                None => ("null".into(), Value::Null),
            };
            crate::write_atomic(&backup, orig_text.as_bytes(), 0o600)?;
            ff.backup = file_stamp(&backup).map(|stamp| CachedBackup {
                stamp,
                text: orig_text,
                value: orig_val,
            });
        }
        let (_, original) = ff.load_backup(&backup, true)?;
        let current = current.map_or(Value::Null, |(_, v)| v);
        let out = build_firefox_policy(
            &current,
            &original,
            domains,
            allowed,
            exceptions,
            defer_url_filter,
        );
        if out.value != current {
            fs::create_dir_all(dir)?;
            crate::write_atomic(
                &file,
                serde_json::to_string_pretty(&out.value)?.as_bytes(),
                0o644,
            )?;
            match processes.map(running_firefox_procs) {
                Some(running) => {
                    if defer_url_filter {
                        ff.filter_removed(&running);
                    } else if first || ff.last_defer_url_filter == Some(true) {
                        ff.filter_added(&running);
                    }
                    if running.is_empty() {
                        ff.restart_required = false;
                        ff.stale_firefox_procs = None;
                    } else {
                        ff.restart_required = true;
                        ff.stale_firefox_procs = Some(proc_ids(&running));
                    }
                }
                None => {
                    ff.restart_required = true;
                    ff.stale_firefox_procs = None;
                }
            }
        } else {
            refresh_firefox_restart_required(ff, processes);
        }
        ff.exceptions_suppressed = out.exceptions_suppressed;
        ff.last_domains = Some(slices.domains.to_vec());
        ff.last_allowed = Some(slices.allowed.map(<[String]>::to_vec));
        ff.last_exceptions = Some(slices.exceptions.to_vec());
        ff.last_defer_url_filter = Some(defer_url_filter);
        ff.last_policy_path = Some(file.clone());
        ff.last_policy_stamp = file_stamp(&file);
        Ok((ff.restart_required, ff.exceptions_suppressed))
    }

    /// Take our settings out of Firefox's `policies.json` again, so nothing
    /// of ours (such as encrypted DNS being off) stays while no websites are
    /// blocked. What others changed in the meantime stays. Returns whether a
    /// running Firefox still has a block that is over.
    fn restore_firefox(
        &self,
        policy: &str,
        processes: Option<&dyn ProcessTable>,
    ) -> std::io::Result<bool> {
        let backup = self.firefox_backup();
        let mut guard = self.lock_cache();
        let ff = &mut guard.firefox;
        ff.last_domains = None;
        ff.last_allowed = None;
        ff.last_exceptions = None;
        ff.last_defer_url_filter = None;
        ff.last_policy_path = None;
        ff.last_policy_stamp = None;
        ff.restart_required = false;
        ff.stale_firefox_procs = None;
        ff.exceptions_suppressed = 0;

        let Ok((orig, original)) = ff.load_backup(&backup, false) else {
            if !ff.old_filter.is_empty() {
                ff.filter_removed(&processes.map(running_firefox_procs).unwrap_or_default());
            }
            return Ok(!ff.old_filter.is_empty());
        };
        let file = self.path(policy);
        let current = match read_policies(&file) {
            // Someone is editing it: try again next time.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                eprintln!("deepwork: {e}");
                return Ok(false);
            }
            other => other?,
        };
        if let Some((_, current)) = current {
            let restored = firefox_policy(&current, &original, &[], None, &[]);
            if restored == original {
                // Exactly as before, formatting included.
                crate::write_atomic(&file, orig.as_bytes(), 0o644)?;
            } else if original.is_null() && restored == json!({ "policies": {} }) {
                fs::remove_file(&file)?;
            } else if restored != current {
                crate::write_atomic(
                    &file,
                    serde_json::to_string_pretty(&restored)?.as_bytes(),
                    0o644,
                )?;
            }
        }
        fs::remove_file(backup)?;
        ff.backup = None;
        ff.filter_removed(&processes.map(running_firefox_procs).unwrap_or_default());
        Ok(!ff.old_filter.is_empty())
    }

    /// Undo everything (used on uninstall).
    pub fn cleanup(&self) -> std::io::Result<()> {
        for flavor in self.layout.chromium {
            let _ = fs::remove_file(self.path(flavor.dir).join(POLICY_FILE));
        }
        {
            let mut guard = self.lock_cache();
            guard.chromium = None;
            guard.firefox.restart_required = false;
            guard.firefox.stale_firefox_procs = None;
            guard.firefox.exceptions_suppressed = 0;
            guard.status = BrowserPolicyStatus::default();
        }
        if let Some(store) = &self.layout.chromium_store {
            store.apply(&[], None, &[])?;
        }
        if let Some((policy, _)) = self.layout.firefox {
            self.restore_firefox(policy, None)?;
        }
        Ok(())
    }
}

/// Firefox's `policies.json` as text and value, `None` if there is none. A
/// file that isn't valid JSON is an error: it's left alone rather than
/// replaced.
fn read_policies(file: &Path) -> std::io::Result<Option<(String, Value)>> {
    let text = match crate::read_managed(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match serde_json::from_str(&text) {
        Ok(v) => Ok(Some((text, v))),
        Err(e) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "{} isn't valid JSON ({e}); leaving it alone",
                file.display()
            ),
        )),
    }
}

#[cfg(test)]
mod tests;

//! Browser enterprise policies.
//!
//! Chromium-based browsers re-read their policies while running, so a URL
//! blocklist takes effect immediately, covers all subdomains and shows a
//! proper "blocked" page. Policies also turn off DNS-over-HTTPS so browsers
//! can't route around the hosts file. Firefox reads its policies at start-up.
//!
//! The policy contents are the same everywhere; the platform supplies the
//! file locations as a [`Layout`].

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use deepwork_core::model::{
    domain_matches, website_rule_covered_by, website_rule_host, website_rule_parts,
};
use deepwork_core::protocol::{BrowserEnforcementState, BrowserEntry, BrowserPolicyStatus};
use serde_json::{Map, Value, json};

pub const POLICY_FILE: &str = "deepwork.json";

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
    /// Enforce website policies (`domains` blocked, optional `allowed` for
    /// allowlist mode, and block-mode `exceptions` for URL path exceptions).
    /// Empty `domains` and `allowed == None` restores what was there before.
    fn apply(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
    ) -> std::io::Result<()>;

    /// Human-readable names of browsers managed by this policy store.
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
            let mut blocklist: Vec<String> =
                Vec::with_capacity(1 + domains.len().min(CHROMIUM_MAX_ENTRIES.saturating_sub(1)));
            blocklist.push("*".to_string());
            let extra: BTreeSet<&String> = domains
                .iter()
                .take(CHROMIUM_MAX_ENTRIES.saturating_sub(1))
                .collect();
            blocklist.extend(extra.into_iter().cloned());
            let allowlist: BTreeSet<&String> =
                allowed_domains.iter().take(CHROMIUM_MAX_ENTRIES).collect();
            json!({
                "DnsOverHttpsMode": "off",
                "BuiltInDnsClientEnabled": false,
                "URLBlocklist": blocklist,
                "URLAllowlist": allowlist,
            })
        }
    }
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
    let mut root = current.as_object().cloned().unwrap_or_default();
    let mut policies = root
        .get("policies")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    if domains.is_empty() && allowed.is_none() {
        for name in ["DNSOverHTTPS", "WebsiteFilter"] {
            match original.pointer(&format!("/policies/{name}")) {
                Some(v) => policies.insert(name.into(), v.clone()),
                None => policies.remove(name),
            };
        }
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
                    let mut ex_list: Vec<Value> = original
                        .pointer("/policies/WebsiteFilter/Exceptions")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for ex in exceptions
                        .iter()
                        .take(FIREFOX_MAX_ENTRIES)
                        .collect::<BTreeSet<_>>()
                    {
                        let (apex, sub) = firefox_patterns(ex);
                        let apex_val = json!(apex);
                        if !ex_list.contains(&apex_val) {
                            ex_list.push(apex_val);
                        }
                        let sub_val = json!(sub);
                        if !ex_list.contains(&sub_val) {
                            ex_list.push(sub_val);
                        }
                    }
                    filter.insert("Exceptions".into(), Value::Array(ex_list));
                }
            }
            Some(allowed_domains) => {
                let all_urls = json!("<all_urls>");
                if !block.contains(&all_urls) {
                    block.push(all_urls);
                }
                for d in domains
                    .iter()
                    .take(FIREFOX_MAX_ENTRIES)
                    .collect::<BTreeSet<_>>()
                {
                    let (apex, sub) = firefox_patterns(d);
                    let apex = json!(apex);
                    if !block.contains(&apex) {
                        block.push(apex);
                    }
                    let sub = json!(sub);
                    if !block.contains(&sub) {
                        block.push(sub);
                    }
                }
                let mut ex_list: Vec<Value> = original
                    .pointer("/policies/WebsiteFilter/Exceptions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for d in allowed_domains
                    .iter()
                    .take(FIREFOX_MAX_ENTRIES)
                    .collect::<BTreeSet<_>>()
                {
                    // Firefox evaluates Exceptions before Block without
                    // host-specificity precedence: skip any allowed rule
                    // that is itself denied (or under a denied parent), and
                    // omit the wildcard subdomain exception when any subdomain
                    // of `d` is denied so denied subdomains stay blocked.
                    if is_denied_by_any(d, domains) {
                        continue;
                    }
                    let (apex, sub) = firefox_patterns(d);
                    ex_list.push(json!(apex));
                    if !has_denied_subdomain(d, domains) {
                        ex_list.push(json!(sub));
                    }
                }
                filter.insert("Exceptions".into(), Value::Array(ex_list));
            }
        }
        filter.insert("Block".into(), Value::Array(block));
        policies.insert("WebsiteFilter".into(), Value::Object(filter));
    }
    root.insert("policies".into(), Value::Object(policies));
    Value::Object(root)
}

/// Whether `rule` is covered by any denied rule in `denied`.
fn is_denied_by_any(rule: &str, denied: &[String]) -> bool {
    denied
        .iter()
        .any(|blocked| website_rule_covered_by(rule, blocked))
}

/// Whether any strict subdomain of `rule`'s host is present in `denied`.
fn has_denied_subdomain(rule: &str, denied: &[String]) -> bool {
    let host = website_rule_host(rule);
    denied.iter().any(|blocked| {
        let b_host = website_rule_host(blocked);
        b_host != host && domain_matches(b_host, host)
    })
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
    last_policy_path: Option<PathBuf>,
    last_policy_stamp: Option<FileStamp>,
    restart_required: bool,
}

#[derive(Default)]
struct PolicyCache {
    chromium: Option<ChromiumCache>,
    firefox: FirefoxCache,
    status: BrowserPolicyStatus,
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

    /// Latest browser policy status captured during the most recent `apply` cycle.
    pub fn status(&self) -> BrowserPolicyStatus {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .clone()
    }

    /// Apply website policies (`domains` blocked, optional `allowed` for
    /// allowlist mode, and block-mode URL path `exceptions`). Empty `domains`
    /// and `None` `allowed` takes our policies out.
    pub fn apply(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
    ) -> std::io::Result<()> {
        let inactive = domains.is_empty() && allowed.is_none();
        let mut errors = Vec::new();
        let mut browsers = Vec::new();
        let mut chromium_detected = false;
        let mut firefox_detected = false;
        let mut firefox_skipped_non_admin = false;
        let mut firefox_restart_required = false;

        if inactive {
            for flavor in self.layout.chromium {
                let dir = self.path(flavor.dir);
                let file = dir.join(POLICY_FILE);
                let detected = self.installed(flavor.markers) || dir.exists();
                let mut failed = false;
                if file.exists()
                    && let Err(e) = fs::remove_file(&file)
                {
                    errors.push(format!("{}: {e}", file.display()));
                    failed = true;
                }
                if detected || failed {
                    chromium_detected = true;
                    browsers.push(BrowserEntry {
                        name: flavor.name.to_string(),
                        state: if failed {
                            BrowserEnforcementState::Error
                        } else {
                            BrowserEnforcementState::Idle
                        },
                    });
                }
            }
            self.cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .chromium = None;
        } else if !self.layout.chromium.is_empty() {
            self.apply_chromium(
                domains,
                allowed,
                exceptions,
                &mut browsers,
                &mut chromium_detected,
                &mut errors,
            );
        }

        if let Some(store) = &self.layout.chromium_store {
            chromium_detected = true;
            let names = store.browser_names();
            let store_err = store.apply(domains, allowed, exceptions).err();
            if let Some(e) = &store_err {
                errors.push(format!("chromium policy store: {e}"));
            }
            for name in names {
                let state = if store_err.is_some() {
                    BrowserEnforcementState::Error
                } else if inactive {
                    BrowserEnforcementState::Idle
                } else {
                    BrowserEnforcementState::Enforcing
                };
                browsers.push(BrowserEntry { name, state });
            }
        }

        if let Some((policy, markers)) = self.layout.firefox {
            let file = self.path(policy);
            let dir = file.parent().unwrap_or(Path::new("/"));
            let detected = self.installed(markers) || file.exists();
            if inactive {
                let restore_res = self.restore_firefox(policy);
                if let Err(e) = &restore_res {
                    errors.push(format!("firefox: {e}"));
                }
                if detected || restore_res.is_err() {
                    firefox_detected = true;
                    let non_admin = !self.sandbox && !crate::admin_only(dir);
                    if non_admin {
                        firefox_skipped_non_admin = true;
                    }
                    let state = if restore_res.is_err() {
                        BrowserEnforcementState::Error
                    } else if non_admin {
                        BrowserEnforcementState::SkippedNonAdmin
                    } else {
                        BrowserEnforcementState::Idle
                    };
                    browsers.push(BrowserEntry {
                        name: "Firefox".to_string(),
                        state,
                    });
                }
            } else if detected {
                firefox_detected = true;
                // Firefox can be installed where users may write (e.g. an app bundle
                // a user copied). The service doesn't write there: a link could send
                // the file anywhere.
                if !self.sandbox && !crate::admin_only(dir) {
                    eprintln!(
                        "deepwork: not writing Firefox's policies: {} can be changed by \
                         non-administrators",
                        dir.display()
                    );
                    firefox_skipped_non_admin = true;
                    self.cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .firefox
                        .restart_required = false;
                    browsers.push(BrowserEntry {
                        name: "Firefox".to_string(),
                        state: BrowserEnforcementState::SkippedNonAdmin,
                    });
                } else {
                    match self.apply_firefox(policy, domains, allowed, exceptions) {
                        Ok(restart_required) => {
                            firefox_restart_required = restart_required;
                            let state = if restart_required {
                                BrowserEnforcementState::RestartRequired
                            } else {
                                BrowserEnforcementState::Enforcing
                            };
                            browsers.push(BrowserEntry {
                                name: "Firefox".to_string(),
                                state,
                            });
                        }
                        Err(e) => {
                            errors.push(format!("firefox: {e}"));
                            browsers.push(BrowserEntry {
                                name: "Firefox".to_string(),
                                state: BrowserEnforcementState::Error,
                            });
                        }
                    }
                }
            }
        }

        let (
            chromium_blocked_truncated,
            chromium_allowed_truncated,
            firefox_blocked_truncated,
            firefox_allowed_truncated,
        ) = if inactive {
            (0, 0, 0, 0)
        } else {
            let chromium_block_cap = if allowed.is_some() {
                CHROMIUM_MAX_ENTRIES.saturating_sub(1)
            } else {
                CHROMIUM_MAX_ENTRIES
            };
            let cb = if chromium_detected {
                domains.len().saturating_sub(chromium_block_cap)
            } else {
                0
            };
            let ca = if chromium_detected {
                match allowed {
                    Some(a) => a.len().saturating_sub(CHROMIUM_MAX_ENTRIES),
                    None => exceptions.len().saturating_sub(CHROMIUM_MAX_ENTRIES),
                }
            } else {
                0
            };
            let fb = if firefox_detected {
                domains.len().saturating_sub(FIREFOX_MAX_ENTRIES)
            } else {
                0
            };
            let fa = if firefox_detected {
                match allowed {
                    Some(a) => a.len().saturating_sub(FIREFOX_MAX_ENTRIES),
                    None => exceptions.len().saturating_sub(FIREFOX_MAX_ENTRIES),
                }
            } else {
                0
            };
            (cb, ca, fb, fa)
        };

        let error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        let status = BrowserPolicyStatus {
            browsers,
            firefox_skipped_non_admin,
            firefox_restart_required,
            chromium_blocked_truncated,
            chromium_allowed_truncated,
            firefox_blocked_truncated,
            firefox_allowed_truncated,
            error: error.clone(),
        };
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).status = status;

        match error {
            None => Ok(()),
            Some(msg) => Err(std::io::Error::other(msg)),
        }
    }

    fn apply_chromium(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
        browsers: &mut Vec<BrowserEntry>,
        chromium_detected: &mut bool,
        errors: &mut Vec<String>,
    ) {
        let domain_cap = if allowed.is_some() {
            CHROMIUM_MAX_ENTRIES.saturating_sub(1)
        } else {
            CHROMIUM_MAX_ENTRIES
        };
        let top = &domains[..domains.len().min(domain_cap)];
        let top_allowed = allowed.map(|a| &a[..a.len().min(CHROMIUM_MAX_ENTRIES)]);
        let top_exceptions = if allowed.is_some() {
            &[]
        } else {
            &exceptions[..exceptions.len().min(CHROMIUM_MAX_ENTRIES)]
        };
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let same_top = guard.chromium.as_ref().is_some_and(|c| {
            c.top_domains.as_slice() == top
                && c.top_allowed.as_deref() == top_allowed
                && c.top_exceptions.as_slice() == top_exceptions
        });

        if !same_top {
            let serialized = match serde_json::to_string_pretty(&chromium_policy(
                domains, allowed, exceptions,
            )) {
                Ok(s) => s.into_bytes(),
                Err(e) => {
                    errors.push(format!("chromium policy serialize: {e}"));
                    for flavor in self.layout.chromium {
                        let dir = self.path(flavor.dir);
                        if self.installed(flavor.markers) || dir.exists() {
                            *chromium_detected = true;
                            browsers.push(BrowserEntry {
                                name: flavor.name.to_string(),
                                state: BrowserEnforcementState::Error,
                            });
                        }
                    }
                    return;
                }
            };
            guard.chromium = Some(ChromiumCache {
                top_domains: top.to_vec(),
                top_allowed: top_allowed.map(<[String]>::to_vec),
                top_exceptions: top_exceptions.to_vec(),
                serialized,
                flavor_stamps: HashMap::new(),
            });
        }

        let cache = guard.chromium.as_mut().unwrap();
        for flavor in self.layout.chromium {
            let dir = self.path(flavor.dir);
            let file = dir.join(POLICY_FILE);
            if !self.installed(flavor.markers) && !dir.exists() {
                continue;
            }
            *chromium_detected = true;
            if !is_untrusted_symlink(&file) {
                if let Some(cached) = cache.flavor_stamps.get(&file)
                    && file_stamp(&file).as_ref() == Some(cached)
                {
                    browsers.push(BrowserEntry {
                        name: flavor.name.to_string(),
                        state: BrowserEnforcementState::Enforcing,
                    });
                    continue;
                }
                if fs::read(&file).ok().as_deref() == Some(cache.serialized.as_slice()) {
                    if let Some(stamp) = file_stamp(&file) {
                        cache.flavor_stamps.insert(file, stamp);
                    }
                    browsers.push(BrowserEntry {
                        name: flavor.name.to_string(),
                        state: BrowserEnforcementState::Enforcing,
                    });
                    continue;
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
                    browsers.push(BrowserEntry {
                        name: flavor.name.to_string(),
                        state: BrowserEnforcementState::Enforcing,
                    });
                }
                Err(e) => {
                    cache.flavor_stamps.remove(&file);
                    errors.push(format!("{}: {e}", file.display()));
                    browsers.push(BrowserEntry {
                        name: flavor.name.to_string(),
                        state: BrowserEnforcementState::Error,
                    });
                }
            }
        }
    }

    fn firefox_backup(&self) -> PathBuf {
        self.state_dir.join("firefox-policies.orig.json")
    }

    fn apply_firefox(
        &self,
        policy: &str,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
    ) -> std::io::Result<bool> {
        let file = self.path(policy);
        let dir = file.parent().unwrap_or(Path::new("/"));
        let backup = self.firefox_backup();
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let ff = &mut guard.firefox;

        let top = if allowed.is_some() {
            domains
        } else {
            &domains[..domains.len().min(FIREFOX_MAX_ENTRIES)]
        };
        let top_allowed = allowed.map(|a| &a[..a.len().min(FIREFOX_MAX_ENTRIES)]);
        let top_exceptions = if allowed.is_some() {
            &[]
        } else {
            &exceptions[..exceptions.len().min(FIREFOX_MAX_ENTRIES)]
        };
        if ff.last_domains.as_deref() == Some(top)
            && ff.last_allowed.as_ref().map(|o| o.as_deref()) == Some(top_allowed)
            && ff.last_exceptions.as_deref() == Some(top_exceptions)
            && ff.last_policy_path.as_deref() == Some(file.as_path())
            && !is_untrusted_symlink(&file)
            && let Some(policy_stamp) = file_stamp(&file)
            && ff.last_policy_stamp.as_ref() == Some(&policy_stamp)
            && let Some(cached_backup) = ff.backup.as_ref()
            && file_stamp(&backup).as_ref() == Some(&cached_backup.stamp)
        {
            return Ok(ff.restart_required);
        }

        let current = read_policies(&file)?;
        if !backup.exists() {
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
        let original = match ff.backup.as_ref() {
            Some(b) if file_stamp(&backup).as_ref() == Some(&b.stamp) => b.value.clone(),
            _ => {
                let text = fs::read_to_string(&backup)?;
                let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                ff.backup = file_stamp(&backup).map(|stamp| CachedBackup {
                    stamp,
                    text,
                    value: value.clone(),
                });
                value
            }
        };
        let current = current.map_or(Value::Null, |(_, v)| v);
        let new = firefox_policy(&current, &original, domains, allowed, exceptions);
        if new != current {
            fs::create_dir_all(dir)?;
            crate::write_atomic(&file, serde_json::to_string_pretty(&new)?.as_bytes(), 0o644)?;
            ff.restart_required = true;
        }
        ff.last_domains = Some(top.to_vec());
        ff.last_allowed = Some(top_allowed.map(<[String]>::to_vec));
        ff.last_exceptions = Some(top_exceptions.to_vec());
        ff.last_policy_path = Some(file.clone());
        ff.last_policy_stamp = file_stamp(&file);
        Ok(ff.restart_required)
    }

    /// Take our settings out of Firefox's `policies.json` again, so nothing
    /// of ours (such as encrypted DNS being off) stays while no websites are
    /// blocked. What others changed in the meantime stays.
    fn restore_firefox(&self, policy: &str) -> std::io::Result<()> {
        let backup = self.firefox_backup();
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let ff = &mut guard.firefox;
        ff.last_domains = None;
        ff.last_allowed = None;
        ff.last_exceptions = None;
        ff.last_policy_path = None;
        ff.last_policy_stamp = None;
        ff.restart_required = false;

        let (orig, original) = match ff.backup.as_ref() {
            Some(b) if file_stamp(&backup).as_ref() == Some(&b.stamp) => {
                (b.text.clone(), b.value.clone())
            }
            _ => {
                let Ok(orig) = fs::read_to_string(&backup) else {
                    ff.backup = None;
                    return Ok(());
                };
                let original: Value = serde_json::from_str(&orig).unwrap_or(Value::Null);
                (orig, original)
            }
        };
        let file = self.path(policy);
        let current = match read_policies(&file) {
            // Someone is editing it: try again next time.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                eprintln!("deepwork: {e}");
                return Ok(());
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
        Ok(())
    }

    /// Undo everything (used on uninstall).
    pub fn cleanup(&self) -> std::io::Result<()> {
        for flavor in self.layout.chromium {
            let _ = fs::remove_file(self.path(flavor.dir).join(POLICY_FILE));
        }
        {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            guard.chromium = None;
            guard.firefox.restart_required = false;
            guard.status = BrowserPolicyStatus::default();
        }
        if let Some(store) = &self.layout.chromium_store {
            store.apply(&[], None, &[])?;
        }
        if let Some((policy, _)) = self.layout.firefox {
            self.restore_firefox(policy)?;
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

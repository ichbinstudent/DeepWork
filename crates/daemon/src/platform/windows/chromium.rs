//! Chromium policies in the Windows registry. Chrome, Edge, Brave and
//! Chromium read them from `HKLM\SOFTWARE\Policies\<vendor>` and re-read
//! them when Windows announces that group policy changed (otherwise only every
//! 15 minutes), so every change is announced. The URL blocklist is
//! enforced inside the browser, so proxy and VPN extensions can't get around
//! it.
//!
//! Whatever was there before is saved on first use and restored when no
//! websites are blocked any more; existing blocklist entries are kept, and
//! keys DeepWork created are only removed when nothing else was put in them.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::c_void;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, FILETIME, NTSTATUS};
use windows_sys::Win32::System::GroupPolicy::{RP_FORCE, RefreshPolicyEx};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteTreeW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::core::{GUID, s, w};

use super::win32::{RegKey, wide};
use crate::browser::{
    CHROMIUM_ALLOW_MODE_CAPS, CHROMIUM_MAX_ENTRIES, PolicyStore, chromium_policy,
};

/// Minimum time after a write or stamp refresh before trusting a matching
/// `KeyStamp`, so sub-millisecond edits cannot share a coarse Windows
/// `FILETIME` tick and bypass tamper detection.
const STAMP_SETTLE_WINDOW: Duration = Duration::from_millis(50);

/// A Chromium-based browser that reads policies from the registry.
pub struct Browser {
    pub name: &'static str,
    /// Its policy key, which all its release channels share.
    pub key: &'static str,
    /// Its programs, one per release channel, below `Program Files` or, when
    /// a person installed it just for themselves, their `AppData\Local`.
    pub programs: &'static [&'static str],
}

pub const BROWSERS: &[Browser] = &[
    Browser {
        name: "Chrome",
        key: r"SOFTWARE\Policies\Google\Chrome",
        programs: &[
            r"Google\Chrome\Application\chrome.exe",
            r"Google\Chrome Beta\Application\chrome.exe",
            r"Google\Chrome Dev\Application\chrome.exe",
            r"Google\Chrome SxS\Application\chrome.exe",
        ],
    },
    Browser {
        name: "Edge",
        key: r"SOFTWARE\Policies\Microsoft\Edge",
        programs: &[
            r"Microsoft\Edge\Application\msedge.exe",
            r"Microsoft\Edge Beta\Application\msedge.exe",
            r"Microsoft\Edge Dev\Application\msedge.exe",
            r"Microsoft\Edge SxS\Application\msedge.exe",
        ],
    },
    Browser {
        name: "Brave",
        key: r"SOFTWARE\Policies\BraveSoftware\Brave",
        programs: &[
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
            r"BraveSoftware\Brave-Browser-Beta\Application\brave.exe",
            r"BraveSoftware\Brave-Browser-Nightly\Application\brave.exe",
        ],
    },
    Browser {
        name: "Chromium",
        key: r"SOFTWARE\Policies\Chromium",
        programs: &[r"Chromium\Application\chrome.exe"],
    },
];

/// The folders programs are installed in, for everyone and per person.
fn program_folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    let people = std::env::var_os("PUBLIC")
        .and_then(|public| PathBuf::from(public).parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(r"C:\Users"));
    if let Ok(entries) = fs::read_dir(people) {
        folders.extend(entries.flatten().map(|e| e.path().join(r"AppData\Local")));
    }
    folders
}

/// Names of the browsers of `keys` with a program in one of `folders`.
fn installed_browsers(keys: &[String], folders: &[PathBuf]) -> Vec<String> {
    BROWSERS
        .iter()
        .filter(|b| keys.iter().any(|k| k == b.key))
        .filter(|b| {
            folders
                .iter()
                .any(|f| b.programs.iter().any(|p| f.join(p).is_file()))
        })
        .map(|b| b.name.to_string())
        .collect()
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))] // `User` is for tests
pub enum Hive {
    Machine,
    User,
}

impl Hive {
    fn hkey(self) -> HKEY {
        match self {
            Hive::Machine => HKEY_LOCAL_MACHINE,
            Hive::User => HKEY_CURRENT_USER,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WrittenValue {
    Sz(String),
    Dword(u32),
    List(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedInputs {
    domains: Vec<String>,
    allowed: Option<Vec<String>>,
    exceptions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeyStamp {
    last_write_time: u64,
    subkeys: u32,
    values: u32,
    max_value_len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BrowserKeyStamps {
    key: KeyStamp,
    /// Active list subkeys (`URLBlocklist`, `URLAllowlist`) → their `KeyStamp`.
    list_subkeys: BTreeMap<String, KeyStamp>,
    /// When these stamps were captured after a write or verification.
    settled_at: Instant,
}

#[derive(Debug, Default)]
struct RegistryCache {
    backup: Option<Backup>,
    /// Capped inputs that produced `desired`.
    inputs: Option<CachedInputs>,
    /// Key path → policy name → computed desired value for `inputs`.
    desired: BTreeMap<String, BTreeMap<String, WrittenValue>>,
    /// Key path → policy name → last value written by DeepWork.
    written: BTreeMap<String, BTreeMap<String, WrittenValue>>,
    /// Key path → cached registry key stamps for the fast path.
    stamps: BTreeMap<String, BrowserKeyStamps>,
}

#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct WriteStats {
    policy_rebuilds: usize,
    merge_calls: usize,
    read_list_calls: usize,
    query_info_calls: usize,
    query_value_calls: usize,
}

#[cfg(test)]
thread_local! {
    static WRITE_STATS: std::cell::Cell<WriteStats> = const {
        std::cell::Cell::new(WriteStats {
            policy_rebuilds: 0,
            merge_calls: 0,
            read_list_calls: 0,
            query_info_calls: 0,
            query_value_calls: 0,
        })
    };
}

#[cfg(test)]
fn reset_write_stats() {
    WRITE_STATS.with(|s| s.set(WriteStats::default()));
}

#[cfg(test)]
fn take_write_stats() -> WriteStats {
    WRITE_STATS.with(|s| s.replace(WriteStats::default()))
}

#[cfg(test)]
fn bump_stat(f: impl FnOnce(&mut WriteStats)) {
    WRITE_STATS.with(|s| {
        let mut v = s.get();
        f(&mut v);
        s.set(v);
    });
}

pub struct RegistryPolicies {
    pub hive: Hive,
    pub keys: Vec<String>,
    /// Where the values from before DeepWork are kept.
    pub backup: PathBuf,
    cache: Mutex<RegistryCache>,
}

/// A registry value as it was before DeepWork changed it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Saved {
    Missing,
    Sz(String),
    Dword(u32),
    List(Vec<String>),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Backup {
    /// Keys that didn't exist before, parents first.
    created: Vec<String>,
    /// Key path → policy name → old value.
    values: BTreeMap<String, BTreeMap<String, Saved>>,
}

impl PolicyStore for RegistryPolicies {
    fn apply(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
    ) -> io::Result<()> {
        let changed = self.write(domains, allowed, exceptions)?;
        if changed && matches!(self.hive, Hive::Machine) {
            announce_policy_change();
        }
        Ok(())
    }

    /// The policies are written for all of them, so that one that is installed
    /// during a block is covered too. Only those that are there are listed.
    fn browser_names(&self) -> Vec<String> {
        installed_browsers(&self.keys, &program_folders())
    }
}

/// Tell running browsers to re-read their policies now. A policy refresh
/// alone doesn't: Windows only announces one that applied something, and
/// these entries are in no group policy it knows. Runs in the background: a
/// refresh can take a moment.
fn announce_policy_change() {
    std::thread::spawn(|| {
        if !publish_policy_change() {
            // SAFETY: no pointers involved.
            unsafe { RefreshPolicyEx(1, RP_FORCE) };
        }
    });
}

/// `WNF_GPOL_SYSTEM_CHANGES`: the notification behind `RegisterGPNotification`
/// for the computer's policies.
const POLICY_CHANGED: u64 = 0x0D89_1E2A_A3BC_0875;

/// Announce changed policies the way the Group Policy service does. There is
/// no documented call for that. The notification's data stays as it is.
/// Returns whether it worked.
fn publish_policy_change() -> bool {
    type Query = unsafe extern "system" fn(
        name: *const u64,
        type_id: *const GUID,
        scope: *const c_void,
        change_stamp: *mut u32,
        data: *mut c_void,
        len: *mut u32,
    ) -> NTSTATUS;
    type Update = unsafe extern "system" fn(
        name: *const u64,
        data: *const c_void,
        len: u32,
        type_id: *const GUID,
        scope: *const c_void,
        matching_change_stamp: u32,
        check_stamp: u32,
    ) -> NTSTATUS;
    // SAFETY: nul-terminated names of functions with the signatures above;
    // ntdll is always loaded.
    let (query, update) = unsafe {
        let ntdll = GetModuleHandleW(w!("ntdll.dll"));
        let Some(query) = GetProcAddress(ntdll, s!("NtQueryWnfStateData")) else {
            return false;
        };
        let Some(update) = GetProcAddress(ntdll, s!("NtUpdateWnfStateData")) else {
            return false;
        };
        (
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(query),
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Update>(update),
        )
    };
    // The most a notification can hold.
    let mut data = [0u8; 4096];
    let mut len = data.len() as u32;
    let mut stamp = 0;
    // SAFETY: valid name and out pointers, and a buffer of `len` bytes.
    let read = unsafe {
        query(
            &POLICY_CHANGED,
            null(),
            null(),
            &mut stamp,
            data.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if read < 0 || len as usize > data.len() {
        len = 0;
    }
    // SAFETY: a valid name and `len` readable bytes.
    let status = unsafe {
        update(
            &POLICY_CHANGED,
            data.as_ptr().cast(),
            len,
            null(),
            null(),
            0,
            0,
        )
    };
    status >= 0
}

/// Combine existing blocklist entries with newly blocked domains in O(M) time,
/// preserving existing entries and insertion order up to `max_entries`.
fn merge_blocklist<'a>(
    existing: &'a [String],
    additions: impl IntoIterator<Item = &'a str>,
    max_entries: usize,
) -> Vec<String> {
    let mut list: Vec<&'a str> = Vec::with_capacity(existing.len().min(max_entries));
    let mut seen: HashSet<&'a str> = HashSet::with_capacity(existing.len().min(max_entries));
    for s in existing {
        if list.len() >= max_entries {
            break;
        }
        seen.insert(s.as_str());
        list.push(s.as_str());
    }
    for s in additions {
        if list.len() >= max_entries {
            break;
        }
        if seen.insert(s) {
            list.push(s);
        }
    }
    list.into_iter().map(str::to_string).collect()
}

fn capped_inputs<'a>(
    domains: &'a [String],
    allowed: Option<&'a [String]>,
    exceptions: &'a [String],
) -> (&'a [String], Option<&'a [String]>, &'a [String]) {
    let (allow_mode_domains, allowed_cap) = CHROMIUM_ALLOW_MODE_CAPS;
    let domain_cap = if allowed.is_some() {
        allow_mode_domains
    } else {
        CHROMIUM_MAX_ENTRIES
    };
    let top_domains = &domains[..domains.len().min(domain_cap)];
    let top_allowed = allowed.map(|a| &a[..a.len().min(allowed_cap)]);
    let top_exceptions = if allowed.is_some() {
        &[]
    } else {
        &exceptions[..exceptions.len().min(CHROMIUM_MAX_ENTRIES)]
    };
    (top_domains, top_allowed, top_exceptions)
}

fn active_list_subkeys<'a>(
    desired: &'a BTreeMap<String, WrittenValue>,
    backup_values: Option<&'a BTreeMap<String, Saved>>,
) -> BTreeSet<&'a str> {
    let mut names = BTreeSet::new();
    for (name, val) in desired {
        if matches!(val, WrittenValue::List(_)) {
            names.insert(name.as_str());
        }
    }
    if let Some(saved_map) = backup_values {
        for (name, saved) in saved_map {
            if !desired.contains_key(name) && matches!(saved, Saved::List(_)) {
                names.insert(name.as_str());
            }
        }
    }
    names
}

fn capture_stamps(
    key: &Key,
    desired: &BTreeMap<String, WrittenValue>,
    backup_values: Option<&BTreeMap<String, Saved>>,
) -> Option<(KeyStamp, BTreeMap<String, KeyStamp>)> {
    let key_stamp = key.stamp()?;
    let mut list_subkeys = BTreeMap::new();
    for name in active_list_subkeys(desired, backup_values) {
        let sub = Key::open(key.handle(), name, false)?;
        list_subkeys.insert(name.to_string(), sub.stamp()?);
    }
    Some((key_stamp, list_subkeys))
}

fn refresh_stamps(
    key: &Key,
    path: &str,
    desired: &BTreeMap<String, WrittenValue>,
    backup_values: Option<&BTreeMap<String, Saved>>,
    stamps: &mut BTreeMap<String, BrowserKeyStamps>,
    key_changed: bool,
) {
    let Some((key_stamp, list_subkeys)) = capture_stamps(key, desired, backup_values) else {
        stamps.remove(path);
        return;
    };
    let settled_at = if !key_changed
        && let Some(prev) = stamps.get(path)
        && prev.key == key_stamp
        && prev.list_subkeys == list_subkeys
    {
        prev.settled_at
    } else {
        Instant::now()
    };
    stamps.insert(
        path.to_string(),
        BrowserKeyStamps {
            key: key_stamp,
            list_subkeys,
            settled_at,
        },
    );
}

/// Convert the JSON Chromium policy object into typed registry targets for one
/// browser key, merging list policies with any pre-DeepWork saved entries.
fn desired_values_for_path(
    policy: &serde_json::Map<String, Value>,
    backup_values: Option<&BTreeMap<String, Saved>>,
) -> BTreeMap<String, WrittenValue> {
    let mut desired = BTreeMap::new();
    for (name, value) in policy {
        let target = match value {
            Value::String(s) => WrittenValue::Sz(s.clone()),
            Value::Bool(b) => WrittenValue::Dword(u32::from(*b)),
            Value::Array(items) => {
                let existing = match backup_values.and_then(|m| m.get(name)) {
                    Some(Saved::List(l)) => l.as_slice(),
                    _ => &[],
                };
                #[cfg(test)]
                bump_stat(|s| s.merge_calls += 1);
                let list = merge_blocklist(
                    existing,
                    items.iter().filter_map(Value::as_str),
                    CHROMIUM_MAX_ENTRIES,
                );
                WrittenValue::List(list)
            }
            _ => continue,
        };
        desired.insert(name.clone(), target);
    }
    desired
}

/// Policy names previously written by DeepWork or tracked in the backup that
/// are absent from the new desired policy set and must be restored.
fn removed_policy_names(
    prev: &BTreeMap<String, WrittenValue>,
    backup_values: Option<&BTreeMap<String, Saved>>,
    desired: &BTreeMap<String, WrittenValue>,
) -> BTreeSet<String> {
    let mut removed: BTreeSet<String> = prev
        .keys()
        .filter(|name| !desired.contains_key(*name))
        .cloned()
        .collect();
    if let Some(saved_map) = backup_values {
        for name in saved_map.keys() {
            if !desired.contains_key(name) {
                removed.insert(name.clone());
            }
        }
    }
    removed
}

impl RegistryPolicies {
    pub fn new(hive: Hive, keys: Vec<String>, backup: PathBuf) -> Self {
        Self {
            hive,
            keys,
            backup,
            cache: Mutex::new(RegistryCache::default()),
        }
    }

    fn stamps_match(&self, path: &str, cached: &BrowserKeyStamps) -> bool {
        let Some(key) = Key::open(self.hive.hkey(), path, false) else {
            return false;
        };
        if key.stamp() != Some(cached.key) {
            return false;
        }
        for (sub_name, expected) in &cached.list_subkeys {
            let Some(sub) = Key::open(key.handle(), sub_name, false) else {
                return false;
            };
            if sub.stamp() != Some(*expected) {
                return false;
            }
        }
        true
    }

    fn write(
        &self,
        domains: &[String],
        allowed: Option<&[String]>,
        exceptions: &[String],
    ) -> io::Result<bool> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let cache = &mut *guard;
        if domains.is_empty() && allowed.is_none() {
            return self.restore_locked(cache);
        }
        let (top_domains, top_allowed, top_exceptions) =
            capped_inputs(domains, allowed, exceptions);
        let same_inputs = cache.backup.is_some()
            && cache.inputs.as_ref().is_some_and(|c| {
                c.domains.as_slice() == top_domains
                    && c.allowed.as_deref() == top_allowed
                    && c.exceptions.as_slice() == top_exceptions
            });

        if !same_inputs {
            #[cfg(test)]
            bump_stat(|s| s.policy_rebuilds += 1);
            let policy = chromium_policy(top_domains, top_allowed, top_exceptions);
            let Some(policy) = policy.as_object() else {
                return Ok(false);
            };
            self.ensure_backup_locked(&mut cache.backup, policy)?;
            cache.desired.clear();
            cache.stamps.clear();
            for path in &self.keys {
                let backup_values = cache.backup.as_ref().and_then(|b| b.values.get(path));
                cache
                    .desired
                    .insert(path.clone(), desired_values_for_path(policy, backup_values));
            }
            cache.inputs = Some(CachedInputs {
                domains: top_domains.to_vec(),
                allowed: top_allowed.map(<[String]>::to_vec),
                exceptions: top_exceptions.to_vec(),
            });
        }

        let mut any_changed = false;
        for path in &self.keys {
            let Some(desired) = cache.desired.get(path) else {
                continue;
            };
            let backup_values = cache.backup.as_ref().and_then(|b| b.values.get(path));
            if same_inputs
                && cache.written.get(path) == Some(desired)
                && let Some(cached_stamps) = cache.stamps.get(path)
                && cached_stamps.settled_at.elapsed() >= STAMP_SETTLE_WINDOW
                && self.stamps_match(path, cached_stamps)
            {
                continue;
            }
            if let Some(key) =
                self.open_key_if_in_sync(path, desired, cache.written.get(path), backup_values)
            {
                refresh_stamps(&key, path, desired, backup_values, &mut cache.stamps, false);
                continue;
            }
            cache.stamps.remove(path);
            let prev = cache.written.entry(path.clone()).or_default();
            let (key, key_changed) = self.sync_browser_key(path, desired, prev, backup_values)?;
            if key_changed {
                any_changed = true;
            }
            refresh_stamps(
                &key,
                path,
                desired,
                backup_values,
                &mut cache.stamps,
                key_changed,
            );
        }
        Ok(any_changed)
    }

    fn ensure_backup_locked(
        &self,
        backup: &mut Option<Backup>,
        policy: &serde_json::Map<String, Value>,
    ) -> io::Result<()> {
        if backup.is_some() {
            return Ok(());
        }
        let b = match self.read_backup() {
            Some(b) => b,
            None => {
                let b = self.snapshot(policy);
                crate::write_atomic(&self.backup, &serde_json::to_vec_pretty(&b)?, 0o600)?;
                b
            }
        };
        *backup = Some(b);
        Ok(())
    }

    fn open_key_if_in_sync(
        &self,
        path: &str,
        desired: &BTreeMap<String, WrittenValue>,
        cached: Option<&BTreeMap<String, WrittenValue>>,
        backup_values: Option<&BTreeMap<String, Saved>>,
    ) -> Option<Key> {
        if cached != Some(desired) {
            return None;
        }
        let key = Key::open(self.hive.hkey(), path, false)?;
        let matches = desired
            .iter()
            .all(|(name, target)| key.matches_written(name, target))
            && backup_values.is_none_or(|saved_map| {
                saved_map
                    .iter()
                    .filter(|(name, _)| !desired.contains_key(*name))
                    .all(|(name, saved)| key.matches_saved(name, saved))
            });
        matches.then_some(key)
    }

    fn sync_browser_key(
        &self,
        path: &str,
        desired: &BTreeMap<String, WrittenValue>,
        prev: &mut BTreeMap<String, WrittenValue>,
        backup_values: Option<&BTreeMap<String, Saved>>,
    ) -> io::Result<(Key, bool)> {
        let key = Key::create(self.hive.hkey(), path)?;
        let mut changed = false;
        for name in removed_policy_names(prev, backup_values, desired) {
            let old = backup_values
                .and_then(|m| m.get(&name))
                .unwrap_or(&Saved::Missing);
            if !key.matches_saved(&name, old) {
                key.restore_saved(&name, old)?;
                changed = true;
            }
            prev.remove(&name);
        }
        for (name, target) in desired {
            if !key.matches_written(name, target) {
                key.write_value(name, target)?;
                changed = true;
            }
            prev.insert(name.clone(), target.clone());
        }
        Ok((key, changed))
    }

    fn read_backup(&self) -> Option<Backup> {
        serde_json::from_str(&fs::read_to_string(&self.backup).ok()?).ok()
    }

    /// Record the current values of everything [`apply`](PolicyStore::apply)
    /// is about to change.
    fn snapshot(&self, policy: &serde_json::Map<String, Value>) -> Backup {
        let mut b = Backup::default();
        for path in &self.keys {
            let parts: Vec<&str> = path.split('\\').collect();
            for n in 1..=parts.len() {
                let p = parts[..n].join("\\");
                if Key::open(self.hive.hkey(), &p, false).is_none() && !b.created.contains(&p) {
                    b.created.push(p);
                }
            }
            let key = Key::open(self.hive.hkey(), path, false);
            let mut saved: BTreeMap<String, Saved> = policy
                .iter()
                .map(|(name, value)| {
                    let old = match (&key, value) {
                        (None, _) => None,
                        (Some(k), Value::Array(_)) => k.read_list(name).map(Saved::List),
                        (Some(k), _) => k.get(name),
                    };
                    (name.clone(), old.unwrap_or(Saved::Missing))
                })
                .collect();
            saved.entry("URLAllowlist".to_string()).or_insert_with(|| {
                key.as_ref()
                    .and_then(|k| k.read_list("URLAllowlist"))
                    .map(Saved::List)
                    .unwrap_or(Saved::Missing)
            });
            b.values.insert(path.clone(), saved);
        }
        b
    }

    /// Put back what was there before DeepWork.
    fn restore_locked(&self, cache: &mut RegistryCache) -> io::Result<bool> {
        cache.inputs = None;
        cache.desired.clear();
        cache.stamps.clear();
        let backup = match cache.backup.as_ref() {
            Some(b) => b,
            None => match self.read_backup() {
                Some(b) => cache.backup.insert(b),
                None => {
                    cache.written.clear();
                    return Ok(false);
                }
            },
        };
        for (path, saved) in &backup.values {
            let Some(key) = Key::open(self.hive.hkey(), path, true) else {
                continue;
            };
            for (name, old) in saved {
                key.restore_saved(name, old)?;
            }
        }
        // Children first. A key that something else (an administrator, other
        // software) has put values or keys into since stays, with them.
        for p in backup.created.iter().rev() {
            let empty = Key::open(self.hive.hkey(), p, false).is_some_and(|k| k.is_empty());
            if empty {
                // SAFETY: valid NUL-terminated path.
                unsafe { RegDeleteKeyExW(self.hive.hkey(), wide(p).as_ptr(), KEY_WOW64_64KEY, 0) };
            }
        }
        match fs::remove_file(&self.backup) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        cache.backup = None;
        cache.written.clear();
        Ok(true)
    }
}

pub(super) fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// An open registry key, closed on drop via [`RegKey`].
pub(super) struct Key(RegKey);

impl Key {
    pub(super) fn handle(&self) -> HKEY {
        self.0.0
    }

    pub(super) fn open(parent: HKEY, path: &str, write: bool) -> Option<Key> {
        let sam = KEY_READ | KEY_WOW64_64KEY | if write { KEY_WRITE } else { 0 };
        let mut h: HKEY = null_mut();
        // SAFETY: valid path and out pointer.
        let code = unsafe { RegOpenKeyExW(parent, wide(path).as_ptr(), 0, sam, &mut h) };
        (code == ERROR_SUCCESS).then_some(Key(RegKey(h)))
    }

    pub(super) fn create(parent: HKEY, path: &str) -> io::Result<Key> {
        let mut h: HKEY = null_mut();
        // SAFETY: valid path and out pointer.
        check(unsafe {
            RegCreateKeyExW(
                parent,
                wide(path).as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE | KEY_WOW64_64KEY,
                null(),
                &mut h,
                null_mut(),
            )
        })?;
        Ok(Key(RegKey(h)))
    }

    /// Metadata stamp for fast-path change detection via `RegQueryInfoKeyW`.
    fn stamp(&self) -> Option<KeyStamp> {
        #[cfg(test)]
        bump_stat(|s| s.query_info_calls += 1);
        let (mut subkeys, mut values, mut max_value_len) = (0u32, 0u32, 0u32);
        let mut last_write = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        // SAFETY: valid key and out pointers; everything else is optional.
        let code = unsafe {
            RegQueryInfoKeyW(
                self.handle(),
                null_mut(),
                null_mut(),
                null(),
                &mut subkeys,
                null_mut(),
                null_mut(),
                &mut values,
                null_mut(),
                &mut max_value_len,
                null_mut(),
                &mut last_write,
            )
        };
        (code == ERROR_SUCCESS).then_some(KeyStamp {
            last_write_time: (u64::from(last_write.dwHighDateTime) << 32)
                | u64::from(last_write.dwLowDateTime),
            subkeys,
            values,
            max_value_len,
        })
    }

    /// Whether the key has no values and no subkeys.
    fn is_empty(&self) -> bool {
        let (mut subkeys, mut values) = (0u32, 0u32);
        // SAFETY: valid key and out pointers; everything else is optional.
        let code = unsafe {
            RegQueryInfoKeyW(
                self.handle(),
                null_mut(),
                null_mut(),
                null(),
                &mut subkeys,
                null_mut(),
                null_mut(),
                &mut values,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        code == ERROR_SUCCESS && subkeys == 0 && values == 0
    }

    /// A string or DWORD value.
    fn get(&self, name: &str) -> Option<Saved> {
        let name = wide(name);
        let (mut ty, mut len) = (0u32, 0u32);
        #[cfg(test)]
        bump_stat(|s| s.query_value_calls += 1);
        // SAFETY: size query with valid out pointers.
        let code = unsafe {
            RegQueryValueExW(
                self.handle(),
                name.as_ptr(),
                null(),
                &mut ty,
                null_mut(),
                &mut len,
            )
        };
        if code != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        #[cfg(test)]
        bump_stat(|s| s.query_value_calls += 1);
        // SAFETY: `buf` holds `len` bytes.
        let code = unsafe {
            RegQueryValueExW(
                self.handle(),
                name.as_ptr(),
                null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if code != ERROR_SUCCESS {
            return None;
        }
        buf.truncate(len as usize);
        match ty {
            REG_SZ => {
                let units: Vec<u16> = buf
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c))
                    .collect();
                let s = String::from_utf16_lossy(&units);
                Some(Saved::Sz(s.trim_end_matches('\0').to_string()))
            }
            REG_DWORD if buf.len() == 4 => Some(Saved::Dword(u32::from_le_bytes([
                buf[0], buf[1], buf[2], buf[3],
            ]))),
            _ => None,
        }
    }

    pub(super) fn set_sz(&self, name: &str, value: &str) -> io::Result<()> {
        let data = wide(value);
        // SAFETY: `data` is a NUL-terminated UTF-16 string of the given size.
        check(unsafe {
            RegSetValueExW(
                self.handle(),
                wide(name).as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            )
        })
    }

    pub(super) fn set_dword(&self, name: &str, value: u32) -> io::Result<()> {
        // SAFETY: four bytes of data.
        check(unsafe {
            RegSetValueExW(
                self.handle(),
                wide(name).as_ptr(),
                0,
                REG_DWORD,
                &value as *const u32 as *const u8,
                4,
            )
        })
    }

    fn delete_value(&self, name: &str) {
        // SAFETY: valid name; a missing value is fine.
        unsafe { RegDeleteValueW(self.handle(), wide(name).as_ptr()) };
    }

    pub(super) fn delete_tree(&self, name: &str) {
        // SAFETY: valid name; a missing subkey is fine.
        unsafe { RegDeleteTreeW(self.handle(), wide(name).as_ptr()) };
    }

    /// Chromium list policies are subkeys with values named 1, 2, 3…
    fn read_list(&self, name: &str) -> Option<Vec<String>> {
        #[cfg(test)]
        bump_stat(|s| s.read_list_calls += 1);
        let sub = Key::open(self.handle(), name, false)?;
        let mut out = vec![];
        for i in 1.. {
            match sub.get(&i.to_string()) {
                Some(Saved::Sz(s)) => out.push(s),
                _ => break,
            }
        }
        Some(out)
    }

    fn matches_written(&self, name: &str, target: &WrittenValue) -> bool {
        match target {
            WrittenValue::Sz(s) => matches!(self.get(name), Some(Saved::Sz(ref cur)) if cur == s),
            WrittenValue::Dword(d) => {
                matches!(self.get(name), Some(Saved::Dword(cur)) if cur == *d)
            }
            WrittenValue::List(l) => self.read_list(name).as_deref() == Some(l.as_slice()),
        }
    }

    fn matches_saved(&self, name: &str, saved: &Saved) -> bool {
        match saved {
            Saved::Missing => {
                self.get(name).is_none() && Key::open(self.handle(), name, false).is_none()
            }
            Saved::Sz(s) => matches!(self.get(name), Some(Saved::Sz(ref cur)) if cur == s),
            Saved::Dword(d) => {
                matches!(self.get(name), Some(Saved::Dword(cur)) if cur == *d)
            }
            Saved::List(l) => self.read_list(name).as_deref() == Some(l.as_slice()),
        }
    }

    fn restore_saved(&self, name: &str, saved: &Saved) -> io::Result<()> {
        match saved {
            Saved::Missing => {
                self.delete_value(name);
                self.delete_tree(name);
                Ok(())
            }
            Saved::Sz(v) => self.set_sz(name, v),
            Saved::Dword(v) => self.set_dword(name, *v),
            Saved::List(l) => self.write_list(name, l),
        }
    }

    fn write_value(&self, name: &str, target: &WrittenValue) -> io::Result<()> {
        match target {
            WrittenValue::Sz(s) => self.set_sz(name, s),
            WrittenValue::Dword(d) => self.set_dword(name, *d),
            WrittenValue::List(l) => self.write_list(name, l),
        }
    }

    fn write_list(&self, name: &str, items: &[String]) -> io::Result<()> {
        self.delete_tree(name);
        let sub = Key::create(self.handle(), name)?;
        for (i, s) in items.iter().enumerate() {
            sub.set_sz(&(i + 1).to_string(), s)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

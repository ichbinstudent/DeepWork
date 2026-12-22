//! Chromium policies in the Windows registry. Chrome, Edge, Brave and
//! Chromium read them from `HKLM\SOFTWARE\Policies\<vendor>` and re-read
//! them when Windows announces a policy refresh (otherwise only every 15
//! minutes), so every change is followed by one. The URL blocklist is
//! enforced inside the browser, so proxy and VPN extensions can't get around
//! it.
//!
//! Whatever was there before is saved on first use and restored when no
//! websites are blocked any more; existing blocklist entries are kept, and
//! keys DeepWork created are only removed when nothing else was put in them.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::GroupPolicy::{RP_FORCE, RefreshPolicyEx};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteTreeW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};

use crate::browser::{PolicyStore, chromium_policy};

/// Policy keys of the Chromium-based browsers that support policies.
pub const BROWSER_KEYS: &[&str] = &[
    r"SOFTWARE\Policies\Google\Chrome",
    r"SOFTWARE\Policies\Microsoft\Edge",
    r"SOFTWARE\Policies\BraveSoftware\Brave",
    r"SOFTWARE\Policies\Chromium",
];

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

#[derive(Debug, Default)]
struct RegistryCache {
    backup: Option<Backup>,
    /// Key path → policy name → last value written by DeepWork.
    written: BTreeMap<String, BTreeMap<String, WrittenValue>>,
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

    fn browser_names(&self) -> Vec<String> {
        self.keys
            .iter()
            .map(|k| {
                let lower = k.to_ascii_lowercase();
                if lower.contains("chrome") {
                    "Chrome".to_string()
                } else if lower.contains("edge") {
                    "Edge".to_string()
                } else if lower.contains("brave") {
                    "Brave".to_string()
                } else if lower.contains("chromium") {
                    "Chromium".to_string()
                } else {
                    k.rsplit('\\').next().unwrap_or(k).to_string()
                }
            })
            .collect()
    }
}

/// Tell running browsers to re-read their policies now. Runs in the
/// background: a policy refresh can take a moment.
fn announce_policy_change() {
    std::thread::spawn(|| {
        // SAFETY: no pointers involved.
        unsafe { RefreshPolicyEx(1, RP_FORCE) };
    });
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
                let list = merge_blocklist(
                    existing,
                    items.iter().filter_map(Value::as_str),
                    crate::browser::CHROMIUM_MAX_ENTRIES,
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
        let policy = chromium_policy(domains, allowed, exceptions);
        let Some(policy) = policy.as_object() else {
            return Ok(false);
        };
        self.ensure_backup_locked(&mut cache.backup, policy)?;

        let mut any_changed = false;
        for path in &self.keys {
            let backup_values = cache.backup.as_ref().and_then(|b| b.values.get(path));
            let desired = desired_values_for_path(policy, backup_values);
            if self.is_key_in_sync(path, &desired, cache.written.get(path), backup_values) {
                continue;
            }
            let prev = cache.written.entry(path.clone()).or_default();
            if self.sync_browser_key(path, desired, prev, backup_values)? {
                any_changed = true;
            }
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

    fn is_key_in_sync(
        &self,
        path: &str,
        desired: &BTreeMap<String, WrittenValue>,
        cached: Option<&BTreeMap<String, WrittenValue>>,
        backup_values: Option<&BTreeMap<String, Saved>>,
    ) -> bool {
        if cached != Some(desired) {
            return false;
        }
        Key::open(self.hive.hkey(), path, false).is_some_and(|key| {
            desired
                .iter()
                .all(|(name, target)| key.matches_written(name, target))
                && backup_values.is_none_or(|saved_map| {
                    saved_map
                        .iter()
                        .filter(|(name, _)| !desired.contains_key(*name))
                        .all(|(name, saved)| key.matches_saved(name, saved))
                })
        })
    }

    fn sync_browser_key(
        &self,
        path: &str,
        desired: BTreeMap<String, WrittenValue>,
        prev: &mut BTreeMap<String, WrittenValue>,
        backup_values: Option<&BTreeMap<String, Saved>>,
    ) -> io::Result<bool> {
        let key = Key::create(self.hive.hkey(), path)?;
        let mut changed = false;
        for name in removed_policy_names(prev, backup_values, &desired) {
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
            if !key.matches_written(&name, &target) {
                key.write_value(&name, &target)?;
                changed = true;
            }
            prev.insert(name, target);
        }
        Ok(changed)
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

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// An open registry key, closed on drop.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(parent: HKEY, path: &str, write: bool) -> Option<Key> {
        let sam = KEY_READ | KEY_WOW64_64KEY | if write { KEY_WRITE } else { 0 };
        let mut h: HKEY = null_mut();
        // SAFETY: valid path and out pointer.
        let code = unsafe { RegOpenKeyExW(parent, wide(path).as_ptr(), 0, sam, &mut h) };
        (code == ERROR_SUCCESS).then_some(Key(h))
    }

    fn create(parent: HKEY, path: &str) -> io::Result<Key> {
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
        Ok(Key(h))
    }

    /// Whether the key has no values and no subkeys.
    fn is_empty(&self) -> bool {
        let (mut subkeys, mut values) = (0u32, 0u32);
        // SAFETY: valid key and out pointers; everything else is optional.
        let code = unsafe {
            RegQueryInfoKeyW(
                self.0,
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
        // SAFETY: size query with valid out pointers.
        let code = unsafe {
            RegQueryValueExW(self.0, name.as_ptr(), null(), &mut ty, null_mut(), &mut len)
        };
        if code != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        // SAFETY: `buf` holds `len` bytes.
        let code = unsafe {
            RegQueryValueExW(
                self.0,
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

    fn set_sz(&self, name: &str, value: &str) -> io::Result<()> {
        let data = wide(value);
        // SAFETY: `data` is a NUL-terminated UTF-16 string of the given size.
        check(unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            )
        })
    }

    fn set_dword(&self, name: &str, value: u32) -> io::Result<()> {
        // SAFETY: four bytes of data.
        check(unsafe {
            RegSetValueExW(
                self.0,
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
        unsafe { RegDeleteValueW(self.0, wide(name).as_ptr()) };
    }

    fn delete_tree(&self, name: &str) {
        // SAFETY: valid name; a missing subkey is fine.
        unsafe { RegDeleteTreeW(self.0, wide(name).as_ptr()) };
    }

    /// Chromium list policies are subkeys with values named 1, 2, 3…
    fn read_list(&self, name: &str) -> Option<Vec<String>> {
        let sub = Key::open(self.0, name, false)?;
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
            Saved::Missing => self.get(name).is_none() && Key::open(self.0, name, false).is_none(),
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
        let sub = Key::create(self.0, name)?;
        for (i, s) in items.iter().enumerate() {
            sub.set_sz(&(i + 1).to_string(), s)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

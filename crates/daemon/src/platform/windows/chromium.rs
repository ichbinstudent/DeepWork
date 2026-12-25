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

use std::collections::{BTreeMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, io};

use deepwork_core::Held;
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
use crate::browser::{CHROMIUM_MAX_ENTRIES, PolicyStore, Rules, chromium_policy};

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

/// A policy in the registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Saved {
    Missing,
    Sz(String),
    Dword(u32),
    List(Vec<String>),
}

/// Policy name → value.
type Values = BTreeMap<String, Saved>;

/// The policies we write. The last two are lists, which are subkeys.
const NAMES: [&str; 4] = [
    "DnsOverHttpsMode",
    "BuiltInDnsClientEnabled",
    "URLBlocklist",
    "URLAllowlist",
];

/// The browsers' policies as they were before DeepWork.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Backup {
    /// Keys that didn't exist before, parents first.
    created: Vec<String>,
    /// Key path → policies.
    values: BTreeMap<String, Values>,
}

/// Changes when somebody writes to a key: when that was, and how many subkeys
/// and values it has.
type KeyStamp = Option<(Duration, u32, u32)>;

#[derive(Default)]
struct Cache {
    backup: Option<Backup>,
    /// What the policies are made from, and how they should be.
    wanted: Option<(u64, BTreeMap<String, Values>)>,
    /// Key path → stamps of the key and its lists when all was in order.
    in_order: BTreeMap<String, [KeyStamp; 3]>,
}

pub struct RegistryPolicies {
    pub hive: Hive,
    pub keys: Vec<String>,
    /// Where the values from before DeepWork are kept.
    pub backup: PathBuf,
    cache: Mutex<Cache>,
}

impl PolicyStore for RegistryPolicies {
    fn apply(&self, rules: Rules) -> io::Result<()> {
        if self.write(rules)? && matches!(self.hive, Hive::Machine) {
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

/// A browser's policies: `policy`, the lists after the entries that `before`,
/// the browser's policies without DeepWork, had already. What `policy` leaves
/// out is as before.
fn wanted(policy: &Value, before: Option<&Values>) -> Values {
    let values = NAMES.map(|name| {
        let before = before.and_then(|before| before.get(name));
        let value = match &policy[name] {
            Value::String(s) => Saved::Sz(s.clone()),
            Value::Bool(b) => Saved::Dword((*b).into()),
            Value::Array(sites) => {
                let mut list = match before {
                    Some(Saved::List(list)) => list.clone(),
                    _ => Vec::new(),
                };
                let known: HashSet<String> = list.iter().cloned().collect();
                let sites = sites.iter().filter_map(Value::as_str);
                list.extend(
                    sites
                        .filter(|site| !known.contains(*site))
                        .map(str::to_string),
                );
                list.truncate(CHROMIUM_MAX_ENTRIES);
                Saved::List(list)
            }
            _ => before.cloned().unwrap_or(Saved::Missing),
        };
        (name.to_string(), value)
    });
    values.into()
}

impl RegistryPolicies {
    pub fn new(hive: Hive, keys: Vec<String>, backup: PathBuf) -> Self {
        Self {
            hive,
            keys,
            backup,
            cache: Mutex::default(),
        }
    }

    fn open(&self, path: &str, write: bool) -> Option<Key> {
        Key::open(self.hive.hkey(), path, write)
    }

    /// Returns whether something had to be changed.
    fn write(&self, rules: Rules) -> io::Result<bool> {
        let mut guard = self.cache.lock().held();
        let cache = &mut *guard;
        if cache.backup.is_none() {
            let backup = fs::read_to_string(&self.backup).ok();
            cache.backup = backup.and_then(|text| serde_json::from_str(&text).ok());
        }
        if rules.is_empty() {
            let backup = std::mem::take(cache).backup;
            return backup.map_or(Ok(false), |backup| self.restore(&backup).map(|()| true));
        }
        let backup = match &mut cache.backup {
            Some(backup) => backup,
            none => {
                let backup = self.snapshot();
                crate::write_atomic(&self.backup, &serde_json::to_vec_pretty(&backup)?, 0o600)?;
                none.insert(backup)
            }
        };
        let fingerprint = rules.fingerprint();
        let (_, wanted) = match &mut cache.wanted {
            Some(wanted) if wanted.0 == fingerprint => wanted,
            old => {
                cache.in_order.clear();
                let policy = chromium_policy(rules);
                let values = |path: &String| wanted(&policy, backup.values.get(path));
                let all = self.keys.iter().map(|path| (path.clone(), values(path)));
                old.insert((fingerprint, all.collect()))
            }
        };

        let mut changed = false;
        for (path, wanted) in wanted {
            // Reading long lists takes a while, so that's only done after
            // somebody wrote to the key.
            let stamps = self.stamps(path);
            if cache.in_order.get(path) == Some(&stamps) {
                continue;
            }
            cache.in_order.remove(path);
            let wrong = |key: &Key| {
                let mut values = wanted.iter();
                values.any(|(name, value)| !key.holds(name, value))
            };
            if self.open(path, false).is_none_or(|key| wrong(&key)) {
                let key = Key::create(self.hive.hkey(), path)?;
                for (name, value) in wanted {
                    if !key.holds(name, value) {
                        key.set(name, value)?;
                    }
                }
                changed = true;
            } else if settled(&stamps) {
                cache.in_order.insert(path.clone(), stamps);
            }
        }
        Ok(changed)
    }

    fn stamps(&self, path: &str) -> [KeyStamp; 3] {
        let lists = [
            path.to_string(),
            format!(r"{path}\{}", NAMES[2]),
            format!(r"{path}\{}", NAMES[3]),
        ];
        lists.map(|path| self.open(&path, false)?.stamp())
    }

    /// The current values of everything [`write`](Self::write) changes.
    fn snapshot(&self) -> Backup {
        let mut backup = Backup::default();
        for path in &self.keys {
            let ends = path.match_indices('\\').map(|(i, _)| i).chain([path.len()]);
            for key in ends.map(|end| path[..end].to_string()) {
                if self.open(&key, false).is_none() && !backup.created.contains(&key) {
                    backup.created.push(key);
                }
            }
            let key = self.open(path, false);
            let values = NAMES.map(|name| {
                let value = key.as_ref().and_then(|key| match name.starts_with("URL") {
                    true => key.read_list(name).map(Saved::List),
                    false => key.get(name),
                });
                (name.to_string(), value.unwrap_or(Saved::Missing))
            });
            backup.values.insert(path.clone(), values.into());
        }
        backup
    }

    /// Put back what was there before DeepWork.
    fn restore(&self, backup: &Backup) -> io::Result<()> {
        for (path, saved) in &backup.values {
            if let Some(key) = self.open(path, true) {
                for (name, old) in saved {
                    key.set(name, old)?;
                }
            }
        }
        // Children first. A key that something else (an administrator, other
        // software) has put values or keys into since stays, with them.
        for path in backup.created.iter().rev() {
            let stamp = self.open(path, false).and_then(|key| key.stamp());
            if let Some((_, 0, 0)) = stamp {
                // SAFETY: valid NUL-terminated path.
                unsafe {
                    RegDeleteKeyExW(self.hive.hkey(), wide(path).as_ptr(), KEY_WOW64_64KEY, 0)
                };
            }
        }
        match fs::remove_file(&self.backup) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Whether the last change was long enough ago for the next one to get
/// another time stamp.
fn settled(stamps: &[KeyStamp]) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let last = stamps.iter().flatten().map(|stamp| stamp.0).max();
    last.is_some_and(|last| now > last + Duration::from_millis(50))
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

    fn stamp(&self) -> KeyStamp {
        let (mut subkeys, mut values) = (0u32, 0u32);
        let mut time = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let none = null_mut();
        // SAFETY: valid key and out pointers; everything else is optional.
        let code = unsafe {
            RegQueryInfoKeyW(
                self.handle(),
                null_mut(),
                none,
                null(),
                &mut subkeys,
                none,
                none,
                &mut values,
                none,
                none,
                none,
                &mut time,
            )
        };
        // In steps of 100 ns, from 1601.
        let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        let time = Duration::from_nanos(ticks.saturating_sub(116_444_736_000_000_000) * 100);
        (code == ERROR_SUCCESS).then_some((time, subkeys, values))
    }

    /// A string or DWORD value.
    fn get(&self, name: &str) -> Option<Saved> {
        let name = wide(name);
        let (mut ty, mut len) = (0u32, 0u32);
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
        let list = Key::open(self.handle(), name, false)?;
        let values = (1..).map_while(|i: u32| match list.get(&i.to_string()) {
            Some(Saved::Sz(value)) => Some(value),
            _ => None,
        });
        Some(values.collect())
    }

    /// Whether the policy `name` is `value`.
    fn holds(&self, name: &str, value: &Saved) -> bool {
        match value {
            Saved::Missing => {
                self.get(name).is_none() && Key::open(self.handle(), name, false).is_none()
            }
            Saved::List(list) => self.read_list(name).as_ref() == Some(list),
            _ => self.get(name).as_ref() == Some(value),
        }
    }

    fn set(&self, name: &str, value: &Saved) -> io::Result<()> {
        match value {
            Saved::Missing => {
                self.delete_value(name);
                self.delete_tree(name);
            }
            Saved::Sz(value) => self.set_sz(name, value)?,
            Saved::Dword(value) => self.set_dword(name, *value)?,
            Saved::List(list) => {
                self.delete_tree(name);
                let key = Key::create(self.handle(), name)?;
                for (i, value) in list.iter().enumerate() {
                    key.set_sz(&(i + 1).to_string(), value)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

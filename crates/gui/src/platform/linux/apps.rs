//! Linux: desktop ids plus the real ELF binary, running apps from `/proc`
//! and their systemd scopes.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use adw::prelude::*;
use deepwork_core::model::{is_protected_process, verify_linux_allow_path};
use deepwork_core::procinfo::app_id_from_cgroup;
use gtk::gio;

use crate::apps::AppEntry;
use crate::platform::gio_apps::{self, CachedApp};

#[cfg(test)]
mod tests;

/// How long cached installed-app entries stay fresh before a background
/// refresh is triggered on the next read.
const CACHE_TTL: Duration = Duration::from_secs(30);

pub type InstalledSnapshot = Vec<CachedApp>;
pub type RunningSnapshot = Vec<RunningProcess>;

/// A `Send`-safe running process record collected from `/proc`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningProcess {
    pub app_id: String,
    pub comm: String,
    pub allow_path: Option<String>,
}

struct AppCache {
    entries: Option<Vec<CachedApp>>,
    updated_at: Option<Instant>,
    refreshing: bool,
}

impl AppCache {
    const fn new() -> Self {
        Self {
            entries: None,
            updated_at: None,
            refreshing: false,
        }
    }

    fn is_cached(&self) -> bool {
        self.entries.is_some()
    }

    fn is_fresh(&self, now: Instant, ttl: Duration) -> bool {
        self.entries.is_some()
            && self
                .updated_at
                .is_some_and(|t| now.saturating_duration_since(t) < ttl)
    }

    fn get_cached(&self, now: Instant, ttl: Duration) -> Option<(Vec<CachedApp>, bool)> {
        let entries = self.entries.as_ref()?;
        let stale = !self.is_fresh(now, ttl);
        Some((entries.clone(), stale))
    }

    fn store(&mut self, entries: Vec<CachedApp>, now: Instant) {
        self.entries = Some(entries);
        self.updated_at = Some(now);
        self.refreshing = false;
    }

    /// Begin a background refresh if one is not already running and the cache
    /// is empty or stale. Returns `true` if the caller should spawn the worker.
    fn begin_refresh(&mut self, now: Instant, ttl: Duration) -> bool {
        if self.refreshing || self.is_fresh(now, ttl) {
            return false;
        }
        self.refreshing = true;
        true
    }
}

static APPS: OnceLock<Mutex<AppCache>> = OnceLock::new();

fn cache() -> &'static Mutex<AppCache> {
    APPS.get_or_init(|| Mutex::new(AppCache::new()))
}

fn scan_installed_uncached() -> Vec<CachedApp> {
    gio_apps::installed_raw(rules_for)
}

/// Start reading the installed apps on a background thread.
pub fn preload() {
    let should_spawn = {
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.begin_refresh(Instant::now(), CACHE_TTL)
    };
    if !should_spawn {
        return;
    }
    std::thread::spawn(|| {
        let apps = scan_installed_uncached();
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.store(apps, Instant::now());
    });
}

/// Whether the installed-apps cache has been populated at least once.
pub fn is_cached() -> bool {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_cached()
}

/// Return cached installed apps (triggering a background refresh if stale),
/// or scan once and populate the cache if it is still empty.
pub fn scan_installed() -> InstalledSnapshot {
    let now = Instant::now();
    let cached = {
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.get_cached(now, CACHE_TTL)
    };
    if let Some((entries, stale)) = cached {
        if stale {
            preload();
        }
        return entries;
    }
    let entries = scan_installed_uncached();
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.store(entries.clone(), Instant::now());
    entries
}

pub fn resolve_installed(scanned: InstalledSnapshot) -> Vec<AppEntry> {
    scanned.iter().map(CachedApp::to_entry).collect()
}

fn is_elf(path: &Path) -> bool {
    let mut buf = [0u8; 4];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok()
        && buf == *b"\x7fELF"
}

fn which(cmd: &Path) -> Option<PathBuf> {
    if cmd.is_absolute() {
        return cmd.exists().then(|| cmd.to_path_buf());
    }
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|d| Path::new(d).join(cmd))
        .find(|p| p.exists())
}

pub fn installed() -> Vec<AppEntry> {
    resolve_installed(scan_installed())
}

fn rules_for(info: &gio::AppInfo) -> (Vec<String>, Option<String>) {
    let mut rules = vec![];
    let mut allow_path = None;
    if let Some(id) = info.id() {
        rules.push(id.trim_end_matches(".desktop").to_string());
    }
    // Also match the real binary so the app is caught when started from a terminal.
    let Some(exe) = info.executable() else {
        return (rules, allow_path);
    };
    let base = exe
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if !base.is_empty()
        && !matches!(base.as_str(), "flatpak" | "env" | "sh" | "bash" | "snap")
        && let Some(real) = which(&exe).and_then(|p| fs::canonicalize(p).ok())
        && is_elf(&real)
    {
        let name = real.file_name().unwrap().to_string_lossy().to_string();
        if !is_protected_process(&name) && !rules.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
            rules.push(name);
        }
        if let Some(path_str) = real.to_str()
            && verify_linux_allow_path(path_str).is_ok()
        {
            allow_path = Some(path_str.to_string());
        }
    }
    (rules, allow_path)
}

/// Scan `/proc` for graphical apps the current user is running right now.
/// Safe to run on a worker thread (no GTK/GIO calls).
pub fn scan_running() -> RunningSnapshot {
    let me = unsafe { libc_getuid() };
    let mut seen = BTreeMap::new();
    let Ok(dir) = fs::read_dir("/proc") else {
        return vec![];
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let base = format!("/proc/{pid}");
        if fs::metadata(&base).map(|m| m.uid()).ok() != Some(me) {
            continue;
        }
        let Ok(cgroup) = fs::read_to_string(format!("{base}/cgroup")) else {
            continue;
        };
        let Some(app_id) = app_id_from_cgroup(&cgroup) else {
            continue;
        };
        let comm = fs::read_to_string(format!("{base}/comm"))
            .unwrap_or_default()
            .trim()
            .to_string();
        if comm.is_empty()
            || is_protected_process(&comm)
            || app_id.starts_with("io.github.ichbinstudent")
        {
            continue;
        }
        let allow_path = fs::read_link(format!("{base}/exe"))
            .ok()
            .and_then(|p| p.to_str().map(str::to_string))
            .filter(|p| verify_linux_allow_path(p).is_ok());
        seen.entry(app_id.clone())
            .and_modify(|p: &mut RunningProcess| {
                if p.allow_path.is_none() {
                    p.allow_path = allow_path.clone();
                }
            })
            .or_insert_with(|| RunningProcess {
                app_id,
                comm,
                allow_path,
            });
    }
    seen.into_values().collect()
}

/// Match scanned running processes against `installed` on the GTK main thread.
pub fn resolve_running(scanned: RunningSnapshot, installed: &[AppEntry]) -> Vec<AppEntry> {
    let mut v: Vec<AppEntry> = scanned
        .into_iter()
        .map(|proc| {
            let known = installed
                .iter()
                .find(|a| a.rules[0].eq_ignore_ascii_case(&proc.app_id));
            match known {
                Some(a) => {
                    let mut entry = a.clone();
                    if entry.allow_path.is_none() {
                        entry.allow_path = proc.allow_path;
                    }
                    entry
                }
                None => AppEntry {
                    name: proc.comm.clone(),
                    icon: None,
                    rules: vec![proc.comm.clone()],
                    allow_path: proc.allow_path,
                    detail: format!("process “{}”", proc.comm),
                },
            }
        })
        .collect();
    v.sort_by_key(|a| a.name.to_lowercase());
    v.dedup_by(|a, b| {
        if a.rules == b.rules {
            if b.allow_path.is_none() {
                b.allow_path = a.allow_path.take();
            }
            true
        } else {
            false
        }
    });
    v
}

/// Graphical apps the current user is running right now.
pub fn running(installed: &[AppEntry]) -> Vec<AppEntry> {
    resolve_running(scan_running(), installed)
}

unsafe extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}

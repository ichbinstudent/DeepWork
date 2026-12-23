//! Linux: desktop ids plus the real ELF binary, running apps from `/proc`
//! and their systemd scopes.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use adw::prelude::*;
use deepwork_core::model::{
    FLATPAK_PREFIX, SNAP_PREFIX, is_protected_process, is_valid_flatpak_app_id, parse_snap_app_id,
    verify_linux_allow_path, verify_linux_allow_rule,
};
use deepwork_core::procinfo::{app_id_from_cgroup, app_unit_from_cgroup};
use gtk::{gio, glib};

use crate::apps::{AppEntry, LazyIcon};
#[cfg(test)]
use crate::platform::app_cache::AppCache as GenericAppCache;
use crate::platform::app_cache::SyncedAppCache;
use crate::platform::gio_apps::{self, CachedApp};

#[cfg(test)]
mod tests;

pub type InstalledSnapshot = Vec<CachedApp>;
pub type RunningSnapshot = Vec<RunningProcess>;

/// A `Send`-safe running process record collected from `/proc`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningProcess {
    pub app_id: String,
    pub comm: String,
    pub allow_path: Option<String>,
}

#[cfg(test)]
type AppCache = GenericAppCache<CachedApp>;

static APPS: LazyLock<SyncedAppCache<CachedApp>> = LazyLock::new(SyncedAppCache::new);

fn scan_installed_uncached() -> Vec<CachedApp> {
    gio_apps::installed_raw(rules_for)
}

/// Start reading the installed apps on a background thread.
pub fn preload() {
    APPS.preload(scan_installed_uncached);
}

/// Whether the installed-apps cache has been populated at least once.
pub fn is_cached() -> bool {
    APPS.is_cached()
}

/// Return cached installed apps without blocking if already populated
/// (triggering a guarded background refresh if stale), or `None` when cold.
pub fn cached_installed() -> Option<InstalledSnapshot> {
    APPS.cached_installed(preload)
}

/// Return cached installed apps (triggering a background refresh if stale),
/// or scan once and populate the cache if it is still empty.
pub fn scan_installed() -> InstalledSnapshot {
    APPS.scan_installed(scan_installed_uncached, preload)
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

fn sandbox_allow_rule_from_cgroup(cgroup: &str) -> Option<String> {
    let unit = app_unit_from_cgroup(cgroup)?;
    let app_id = app_id_from_cgroup(cgroup)?;
    if unit.starts_with("app-flatpak-") && is_valid_flatpak_app_id(&app_id) {
        Some(format!("{FLATPAK_PREFIX}{app_id}"))
    } else if unit.starts_with("snap.")
        && unit.ends_with(".scope")
        && parse_snap_app_id(&app_id).is_some()
    {
        Some(format!("{SNAP_PREFIX}{app_id}"))
    } else {
        None
    }
}

fn is_env_executable(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "env")
}

fn is_env_assignment(arg: &str) -> bool {
    let Some((key, _)) = arg.split_once('=') else {
        return false;
    };
    !key.is_empty() && !key.contains('/')
}

/// Unwrap an `Exec=env ...` command line to the target executable path by
/// skipping `env` options and `KEY=VALUE` assignments.
fn unwrap_env_command(commandline: &str) -> Option<PathBuf> {
    let args: Vec<String> = match glib::shell_parse_argv(commandline) {
        Ok(parsed) => parsed
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect(),
        Err(_) => commandline.split_whitespace().map(str::to_string).collect(),
    };
    let first = args.first()?;
    if !is_env_executable(Path::new(first)) {
        return None;
    }

    let mut i = 1;
    let mut parsing_flags = true;
    while i < args.len() {
        let arg = &args[i];
        if parsing_flags {
            if arg == "--" {
                parsing_flags = false;
                i += 1;
                continue;
            }
            if arg == "-" {
                i += 1;
                continue;
            }
            if matches!(
                arg.as_str(),
                "--unset" | "--chdir" | "--argv0" | "--split-string"
            ) {
                i += 2;
                continue;
            }
            if arg.starts_with("--") {
                i += 1;
                continue;
            }
            if let Some(short) = arg.strip_prefix('-')
                && !short.is_empty()
            {
                let mut takes_next = false;
                let mut chars = short.chars();
                while let Some(ch) = chars.next() {
                    if matches!(ch, 'u' | 'C' | 'a' | 'P' | 'S') {
                        takes_next = chars.as_str().is_empty();
                        break;
                    }
                }
                i += if takes_next { 2 } else { 1 };
                continue;
            }
        }
        if is_env_assignment(arg) {
            i += 1;
            continue;
        }
        let candidate = Path::new(arg);
        if is_env_executable(candidate) {
            parsing_flags = true;
            i += 1;
            continue;
        }
        return Some(candidate.to_path_buf());
    }
    None
}

fn verified_snap_rule_with(
    desktop_id: Option<&str>,
    verify_rule: impl Fn(&str) -> bool,
) -> Option<String> {
    let id = desktop_id?;
    parse_snap_app_id(id)?;
    let rule = format!("{SNAP_PREFIX}{id}");
    verify_rule(&rule).then_some(rule)
}

fn rules_for_command_with(
    desktop_id: Option<&str>,
    exe: &Path,
    commandline: Option<&str>,
    verify_rule: impl Fn(&str) -> bool,
    verify_path: impl Fn(&str) -> bool,
) -> (Vec<String>, Option<String>) {
    let mut rules = vec![];
    let mut allow_path = None;
    if let Some(id) = desktop_id {
        rules.push(id.to_string());
    }
    // Also match the real binary so the app is caught when started from a terminal.
    let mut exe = exe.to_path_buf();
    let mut base = exe
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if base == "env" {
        let Some(unwrapped) = commandline.and_then(unwrap_env_command) else {
            return (rules, allow_path);
        };
        exe = unwrapped;
        base = exe
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
    }
    if base == "flatpak" {
        if let Some(id) = desktop_id
            && is_valid_flatpak_app_id(id)
        {
            let rule = format!("{FLATPAK_PREFIX}{id}");
            if verify_rule(&rule) {
                allow_path = Some(rule);
            }
        }
        return (rules, allow_path);
    }
    if base == "snap" || exe.starts_with("/snap/bin") {
        allow_path = verified_snap_rule_with(desktop_id, &verify_rule);
        return (rules, allow_path);
    }
    if !base.is_empty()
        && !matches!(base.as_str(), "sh" | "bash")
        && let Some(real) = which(&exe).and_then(|p| fs::canonicalize(p).ok())
        && is_elf(&real)
    {
        let name = real.file_name().unwrap().to_string_lossy().to_string();
        if name == "snap" {
            allow_path = verified_snap_rule_with(desktop_id, &verify_rule);
            return (rules, allow_path);
        }
        if !is_protected_process(&name) && !rules.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
            rules.push(name);
        }
        if let Some(path_str) = real.to_str()
            && verify_path(path_str)
        {
            allow_path = Some(path_str.to_string());
        }
    }
    (rules, allow_path)
}

fn rules_for(info: &gio::AppInfo) -> (Vec<String>, Option<String>) {
    let desktop_id = info
        .id()
        .map(|id| id.trim_end_matches(".desktop").to_string());
    let Some(exe) = info.executable() else {
        let mut rules = vec![];
        if let Some(id) = desktop_id {
            rules.push(id);
        }
        return (rules, None);
    };
    let commandline = info
        .commandline()
        .map(|cmd| cmd.to_string_lossy().into_owned());
    rules_for_command_with(
        desktop_id.as_deref(),
        &exe,
        commandline.as_deref(),
        |rule| verify_linux_allow_rule(rule).is_ok(),
        |path| verify_linux_allow_path(path).is_ok(),
    )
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
        let allow_path = if let Some(rule) = sandbox_allow_rule_from_cgroup(&cgroup) {
            verify_linux_allow_rule(&rule).is_ok().then_some(rule)
        } else {
            fs::read_link(format!("{base}/exe"))
                .ok()
                .and_then(|p| p.to_str().map(str::to_string))
                .filter(|p| verify_linux_allow_path(p).is_ok())
        };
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
                    icon: LazyIcon::none(),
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

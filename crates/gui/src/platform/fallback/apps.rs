//! App discovery without OS-specific knowledge.

use adw::prelude::*;
use gtk::gio;

use crate::apps::AppEntry;
use crate::platform::gio_apps::{self, CachedApp};

pub type InstalledSnapshot = Vec<CachedApp>;
pub type RunningSnapshot = ();

pub fn preload() {}

pub fn is_cached() -> bool {
    true
}

pub fn cached_installed() -> Option<InstalledSnapshot> {
    None
}

pub fn scan_installed() -> InstalledSnapshot {
    gio_apps::installed_raw(rules_for)
}

pub fn resolve_installed(scanned: InstalledSnapshot) -> Vec<AppEntry> {
    scanned.iter().map(CachedApp::to_entry).collect()
}

/// The app id plus the executable's name (without `.exe`).
pub fn installed() -> Vec<AppEntry> {
    resolve_installed(scan_installed())
}

fn rules_for(info: &gio::AppInfo) -> (Vec<String>, Option<String>) {
    let mut rules = vec![];
    if let Some(id) = info.id() {
        rules.push(id.trim_end_matches(".desktop").to_string());
    }
    if let Some(name) = info
        .executable()
        .and_then(|e| e.file_stem().map(|n| n.to_string_lossy().to_string()))
        .filter(|n| !n.is_empty() && !rules.iter().any(|r| r.eq_ignore_ascii_case(n)))
    {
        rules.push(name);
    }
    (rules, None)
}

pub fn scan_running() -> RunningSnapshot {}

pub fn resolve_running(_scanned: RunningSnapshot, _installed: &[AppEntry]) -> Vec<AppEntry> {
    vec![]
}

pub fn running(_installed: &[AppEntry]) -> Vec<AppEntry> {
    vec![]
}

//! Windows: the Start menu's apps (programs and Store apps), and those with
//! an open window.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use deepwork_core::procinfo::start_menu_rules;

use super::start_apps::{self, ICON, StartApp};
use crate::apps::{AppEntry, LazyIcon};
use crate::platform::app_cache::SyncedAppCache;

#[cfg(test)]
mod tests;

pub type InstalledSnapshot = Vec<StartApp>;
pub type RunningSnapshot = Vec<start_apps::OpenApp>;

static APPS: OnceLock<SyncedAppCache<StartApp>> = OnceLock::new();

fn cache() -> &'static SyncedAppCache<StartApp> {
    APPS.get_or_init(SyncedAppCache::new)
}

/// Start reading the installed apps on a background thread if no scan is running
/// and the cache is empty or stale.
pub fn preload() {
    cache().preload(start_apps::installed);
}

/// Whether the installed-apps cache has been populated at least once.
pub fn is_cached() -> bool {
    cache().is_cached()
}

/// Return cached installed apps without blocking if already populated
/// (triggering a guarded background refresh if stale), or `None` when cold.
pub fn cached_installed() -> Option<InstalledSnapshot> {
    cache().cached_installed(preload)
}

/// Return cached installed apps (triggering a background refresh if stale),
/// or scan once and populate the cache if it is still empty.
pub fn scan_installed() -> InstalledSnapshot {
    cache().scan_installed(start_apps::installed, preload)
}

pub fn resolve_installed(scanned: InstalledSnapshot) -> Vec<AppEntry> {
    let mut by_rule = BTreeMap::new();
    for app in scanned {
        by_rule
            .entry(app.rules[0].to_lowercase())
            .or_insert_with(|| AppEntry {
                name: app.name,
                icon: app
                    .icon
                    .map(|pixels| LazyIcon::from_bgra(ICON as i32, ICON as i32, pixels))
                    .unwrap_or_else(LazyIcon::none),
                detail: app.rules.join(", "),
                rules: app.rules,
                allow_path: None,
            });
    }
    by_rule.into_values().collect()
}

pub fn installed() -> Vec<AppEntry> {
    resolve_installed(scan_installed())
}

/// Scan programs with an open window off the UI thread.
pub fn scan_running() -> RunningSnapshot {
    start_apps::open()
}

/// Resolve scanned open windows against `installed` on the GTK main thread.
pub fn resolve_running(scanned: RunningSnapshot, installed: &[AppEntry]) -> Vec<AppEntry> {
    let mut apps = BTreeMap::new();
    for open in scanned {
        let store = open.package.is_some();
        let rules = match open.package {
            Some(family) => vec![family],
            None => match start_menu_rules(&open.exe, "", "") {
                Some(rules) => rules,
                None => continue,
            },
        };
        let known = installed
            .iter()
            .find(|a| a.rules.iter().any(|r| r.eq_ignore_ascii_case(&rules[0])));
        // Store apps that aren't in the Start menu are parts of Windows.
        if known.is_none() && store {
            continue;
        }
        let entry = known.cloned().unwrap_or_else(|| AppEntry {
            name: rules[0]
                .rsplit('\\')
                .next()
                .unwrap_or(&rules[0])
                .to_string(),
            icon: LazyIcon::none(),
            detail: format!("process “{}”", rules[0]),
            rules,
            allow_path: None,
        });
        apps.insert(entry.rules[0].to_lowercase(), entry);
    }
    let mut v: Vec<AppEntry> = apps.into_values().collect();
    v.sort_by_key(|a| a.name.to_lowercase());
    v
}

/// Programs with an open window.
pub fn running(installed: &[AppEntry]) -> Vec<AppEntry> {
    resolve_running(scan_running(), installed)
}

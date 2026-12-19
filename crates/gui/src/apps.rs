//! Discovering installed and running applications. How an app maps to
//! block rules and which apps are running is up to the platform.

use gtk::gio;

use crate::platform;

#[cfg(test)]
mod tests;

pub type InstalledSnapshot = platform::apps::InstalledSnapshot;
pub type RunningSnapshot = platform::apps::RunningSnapshot;

#[derive(Clone)]
pub struct AppEntry {
    pub name: String,
    pub icon: Option<gio::Icon>,
    /// Rules to add to a block for this app.
    pub rules: Vec<String>,
    /// Canonical root-owned executable path for Linux allow-only mode, if available.
    pub allow_path: Option<String>,
    pub detail: String,
}

/// Whether the platform's installed-apps cache is already populated.
pub fn is_installed_cached() -> bool {
    platform::apps::is_cached()
}

/// Scan installed applications off the UI thread.
pub fn scan_installed() -> InstalledSnapshot {
    platform::apps::scan_installed()
}

/// Turn a background installed-apps scan into sorted `AppEntry` items on the UI thread.
pub fn resolve_installed(scanned: InstalledSnapshot) -> Vec<AppEntry> {
    let mut v = platform::apps::resolve_installed(scanned);
    v.sort_by_key(|a| a.name.to_lowercase());
    v
}

/// The installed applications, by name.
pub fn installed() -> Vec<AppEntry> {
    let mut v = platform::apps::installed();
    v.sort_by_key(|a| a.name.to_lowercase());
    v
}

/// Scan running graphical apps off the UI thread.
pub fn scan_running() -> RunningSnapshot {
    platform::apps::scan_running()
}

/// Turn a background running-apps scan into `AppEntry` items on the UI thread.
pub fn resolve_running(scanned: RunningSnapshot, installed: &[AppEntry]) -> Vec<AppEntry> {
    platform::apps::resolve_running(scanned, installed)
}

/// Graphical apps the current user is running right now.
pub fn running(installed: &[AppEntry]) -> Vec<AppEntry> {
    platform::apps::running(installed)
}

/// Friendly name and icon for a rule stored in a block.
pub fn describe_rule(rule: &str, installed: &[AppEntry]) -> (String, Option<gio::Icon>) {
    if let Some(needle) = rule.strip_prefix(deepwork_core::model::CMD_PREFIX) {
        return (format!("Command line contains “{needle}”"), None);
    }
    installed
        .iter()
        .find(|a| {
            a.rules.iter().any(|r| r.eq_ignore_ascii_case(rule))
                || a.allow_path.as_deref() == Some(rule)
        })
        .map(|a| (a.name.clone(), a.icon.clone()))
        .unwrap_or_else(|| (rule.to_string(), None))
}

/// Friendly name for a built-in filter list app rule, preferring any matching
/// installed app's display name and falling back to the list's human-readable
/// label.
pub fn describe_list_app(app: &deepwork_core::lists::AppRule, installed: &[AppEntry]) -> String {
    if let Some(entry) = installed
        .iter()
        .find(|a| a.rules.iter().any(|r| r.eq_ignore_ascii_case(app.rule)))
    {
        return entry.name.clone();
    }
    if let Some(label) = app.label {
        return label.to_string();
    }
    describe_rule(app.rule, installed).0
}

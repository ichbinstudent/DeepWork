//! Discovering installed and running applications. How an app maps to
//! block rules and which apps are running is up to the platform.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;

#[cfg(any(windows, test))]
use adw::prelude::Cast;
use gtk::gio;
#[cfg(any(windows, test))]
use gtk::{gdk, glib};

use crate::platform;

#[cfg(test)]
mod tests;

pub type InstalledSnapshot = platform::apps::InstalledSnapshot;
pub type RunningSnapshot = platform::apps::RunningSnapshot;

enum IconSource {
    None,
    #[cfg(test)]
    Ready(gio::Icon),
    #[cfg(not(windows))]
    GioString(String),
    #[cfg(any(windows, test))]
    Bgra {
        width: i32,
        height: i32,
        pixels: Vec<u8>,
    },
}

struct LazyIconInner {
    source: IconSource,
    resolved: OnceCell<Option<gio::Icon>>,
}

/// Defers `gio::Icon` and `gdk::MemoryTexture` construction until an icon is
/// actually requested for rendering on the GTK main thread.
#[derive(Clone)]
pub struct LazyIcon(Rc<LazyIconInner>);

impl LazyIcon {
    pub fn none() -> Self {
        Self(Rc::new(LazyIconInner {
            source: IconSource::None,
            resolved: OnceCell::new(),
        }))
    }

    #[cfg(test)]
    pub(crate) fn from_gio_icon(icon: Option<gio::Icon>) -> Self {
        let source = match icon {
            Some(icon) => IconSource::Ready(icon),
            None => IconSource::None,
        };
        Self(Rc::new(LazyIconInner {
            source,
            resolved: OnceCell::new(),
        }))
    }

    #[cfg(not(windows))]
    pub fn from_gio_string(spec: String) -> Self {
        Self(Rc::new(LazyIconInner {
            source: IconSource::GioString(spec),
            resolved: OnceCell::new(),
        }))
    }

    #[cfg(any(windows, test))]
    pub fn from_bgra(width: i32, height: i32, pixels: Vec<u8>) -> Self {
        Self(Rc::new(LazyIconInner {
            source: IconSource::Bgra {
                width,
                height,
                pixels,
            },
            resolved: OnceCell::new(),
        }))
    }

    /// Resolve and cache the `gio::Icon` on demand (GTK main thread only).
    pub fn get(&self) -> Option<gio::Icon> {
        self.0
            .resolved
            .get_or_init(|| match &self.0.source {
                IconSource::None => None,
                #[cfg(test)]
                IconSource::Ready(icon) => Some(icon.clone()),
                #[cfg(not(windows))]
                IconSource::GioString(spec) => gio::Icon::for_string(spec).ok(),
                #[cfg(any(windows, test))]
                IconSource::Bgra {
                    width,
                    height,
                    pixels,
                } => Some(
                    gdk::MemoryTexture::new(
                        *width,
                        *height,
                        gdk::MemoryFormat::B8g8r8a8Premultiplied,
                        &glib::Bytes::from(pixels.as_slice()),
                        (*width as usize) * 4,
                    )
                    .upcast(),
                ),
            })
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn is_resolved(&self) -> bool {
        self.0.resolved.get().is_some()
    }
}

#[derive(Clone)]
pub struct AppEntry {
    pub name: String,
    pub icon: LazyIcon,
    /// Rules to add to a block for this app.
    pub rules: Vec<String>,
    /// Canonical root-owned executable path or verified sandbox ID
    /// (`flatpak:...`, `snap:...`) for Linux allow-only mode, if available.
    pub allow_path: Option<String>,
    pub detail: String,
}

impl AppEntry {
    /// Return the resolved `gio::Icon`, constructing it lazily on first request.
    pub fn icon(&self) -> Option<gio::Icon> {
        self.icon.get()
    }
}

/// Whether the platform's installed-apps cache is already populated.
pub fn is_installed_cached() -> bool {
    platform::apps::is_cached()
}

/// Return cached installed applications without blocking if already populated,
/// triggering a guarded background refresh if the cache is stale.
pub fn cached_installed() -> Option<InstalledSnapshot> {
    platform::apps::cached_installed()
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

/// Precomputed lookup index over an `installed` slice so repeated
/// `describe_rule` queries run in O(1) time while preserving the exact
/// first-match precedence of [`describe_rule`].
#[derive(Default)]
pub struct AppRuleIndex {
    /// ASCII-lowercased rule -> lowest index in `installed` whose `rules` contains it.
    by_rule_lower: HashMap<String, usize>,
    /// Exact `allow_path` -> lowest index in `installed` whose `allow_path` matches.
    by_allow_path: HashMap<String, usize>,
}

impl AppRuleIndex {
    pub fn build(installed: &[AppEntry]) -> Self {
        let mut by_rule_lower = HashMap::with_capacity(installed.len());
        let mut by_allow_path = HashMap::new();
        for (idx, entry) in installed.iter().enumerate() {
            for rule in &entry.rules {
                by_rule_lower
                    .entry(rule.to_ascii_lowercase())
                    .or_insert(idx);
            }
            if let Some(path) = &entry.allow_path {
                by_allow_path.entry(path.clone()).or_insert(idx);
            }
        }
        Self {
            by_rule_lower,
            by_allow_path,
        }
    }

    /// Friendly name and icon for a rule stored in a block, using this index.
    pub fn describe_rule(&self, rule: &str, installed: &[AppEntry]) -> (String, Option<gio::Icon>) {
        if let Some(needle) = rule.strip_prefix(deepwork_core::model::CMD_PREFIX) {
            return (format!("Command line contains “{needle}”"), None);
        }
        let mut best = self.by_rule_lower.get(&rule.to_ascii_lowercase()).copied();
        if let Some(idx) = self.by_allow_path.get(rule).copied() {
            best = Some(best.map_or(idx, |cur| cur.min(idx)));
        }
        if let Some(id) = rule
            .strip_prefix(deepwork_core::model::FLATPAK_PREFIX)
            .or_else(|| rule.strip_prefix(deepwork_core::model::SNAP_PREFIX))
            && let Some(idx) = self.by_rule_lower.get(&id.to_ascii_lowercase()).copied()
        {
            best = Some(best.map_or(idx, |cur| cur.min(idx)));
        }
        best.and_then(|idx| installed.get(idx))
            .map(|a| (a.name.clone(), a.icon()))
            .unwrap_or_else(|| (rule.to_string(), None))
    }
}

/// Friendly name and icon for a rule stored in a block.
pub fn describe_rule(rule: &str, installed: &[AppEntry]) -> (String, Option<gio::Icon>) {
    if let Some(needle) = rule.strip_prefix(deepwork_core::model::CMD_PREFIX) {
        return (format!("Command line contains “{needle}”"), None);
    }
    let bare_sandbox_id = rule
        .strip_prefix(deepwork_core::model::FLATPAK_PREFIX)
        .or_else(|| rule.strip_prefix(deepwork_core::model::SNAP_PREFIX));
    installed
        .iter()
        .find(|a| {
            a.rules.iter().any(|r| r.eq_ignore_ascii_case(rule))
                || a.allow_path.as_deref() == Some(rule)
                || bare_sandbox_id
                    .is_some_and(|id| a.rules.iter().any(|r| r.eq_ignore_ascii_case(id)))
        })
        .map(|a| (a.name.clone(), a.icon()))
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

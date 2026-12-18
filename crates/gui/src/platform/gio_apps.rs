//! Installed apps as GIO knows them (desktop files, app bundles).

use std::collections::BTreeMap;

use adw::prelude::*;
use gtk::gio;

use crate::apps::AppEntry;

/// A `Send`-safe installed app record that can be cached across threads
/// and turned into an [`AppEntry`] (with a [`gio::Icon`]) on the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedApp {
    pub name: String,
    pub icon: Option<String>,
    pub rules: Vec<String>,
    pub detail: String,
}

impl CachedApp {
    pub fn to_entry(&self) -> AppEntry {
        AppEntry {
            name: self.name.clone(),
            icon: self
                .icon
                .as_deref()
                .and_then(|s| gio::Icon::for_string(s).ok()),
            rules: self.rules.clone(),
            detail: self.detail.clone(),
        }
    }
}

/// The installed apps as `Send`-safe records, with the block rules `rules_for`
/// gives each one.
pub fn installed_raw(rules_for: impl Fn(&gio::AppInfo) -> Vec<String>) -> Vec<CachedApp> {
    let mut by_id = BTreeMap::new();
    for info in gio::AppInfo::all() {
        if !info.should_show() {
            continue;
        }
        let rules = rules_for(&info);
        if rules.is_empty()
            || rules
                .iter()
                .any(|r| r.starts_with("io.github.ichbinstudent"))
        {
            continue;
        }
        let name = info.display_name().to_string();
        let icon = info
            .icon()
            .and_then(|i| gio::prelude::IconExt::to_string(&i))
            .map(|s| s.to_string());
        by_id.entry(rules[0].clone()).or_insert(CachedApp {
            detail: rules.join(", "),
            name,
            icon,
            rules,
        });
    }
    by_id.into_values().collect()
}

/// The installed apps, with the block rules `rules_for` gives each one.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn installed(rules_for: impl Fn(&gio::AppInfo) -> Vec<String>) -> Vec<AppEntry> {
    installed_raw(rules_for)
        .iter()
        .map(CachedApp::to_entry)
        .collect()
}

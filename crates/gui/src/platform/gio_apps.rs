//! Installed apps as GIO knows them (desktop files, app bundles).

use std::collections::BTreeMap;

use adw::prelude::*;
use gtk::gio;

use crate::apps::{AppEntry, LazyIcon};

/// A `Send`-safe installed app record that can be cached across threads
/// and turned into an [`AppEntry`] (with a lazily constructed [`gio::Icon`]) on
/// the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedApp {
    pub name: String,
    pub icon: Option<String>,
    pub rules: Vec<String>,
    pub allow_path: Option<String>,
    pub detail: String,
}

impl CachedApp {
    pub fn to_entry(&self) -> AppEntry {
        AppEntry {
            name: self.name.clone(),
            icon: self
                .icon
                .clone()
                .map(LazyIcon::from_gio_string)
                .unwrap_or_else(LazyIcon::none),
            rules: self.rules.clone(),
            allow_path: self.allow_path.clone(),
            detail: self.detail.clone(),
        }
    }
}

/// The installed apps as `Send`-safe records, with the block rules and optional
/// allow-only path `rules_for` gives each one.
pub fn installed_raw(
    rules_for: impl Fn(&gio::AppInfo) -> (Vec<String>, Option<String>),
) -> Vec<CachedApp> {
    let mut by_id = BTreeMap::new();
    for info in gio::AppInfo::all() {
        if !info.should_show() {
            continue;
        }
        let (rules, allow_path) = rules_for(&info);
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
            allow_path,
        });
    }
    by_id.into_values().collect()
}

/// The installed apps, with the block rules and optional allow-only path
/// `rules_for` gives each one.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn installed(
    rules_for: impl Fn(&gio::AppInfo) -> (Vec<String>, Option<String>),
) -> Vec<AppEntry> {
    installed_raw(rules_for)
        .iter()
        .map(CachedApp::to_entry)
        .collect()
}

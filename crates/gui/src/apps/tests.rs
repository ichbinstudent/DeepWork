use super::*;
#[cfg(target_os = "linux")]
use crate::platform::gio_apps::CachedApp;

fn sample(name: &str, rule: &str) -> AppEntry {
    sample_with_allow(name, rule, None)
}

fn sample_with_allow(name: &str, rule: &str, allow_path: Option<&str>) -> AppEntry {
    AppEntry {
        name: name.to_string(),
        icon: LazyIcon::from_gio_icon(gio::Icon::for_string("application-x-executable").ok()),
        rules: vec![rule.to_string()],
        allow_path: allow_path.map(str::to_string),
        detail: rule.to_string(),
    }
}

#[test]
fn resolve_installed_sorts_case_insensitively_and_defers_icons() {
    #[cfg(target_os = "linux")]
    {
        let snapshot = vec![
            CachedApp {
                name: "zed".into(),
                icon: None,
                rules: vec!["dev.zed.Zed".into()],
                allow_path: None,
                detail: "dev.zed.Zed".into(),
            },
            CachedApp {
                name: "Alacritty".into(),
                icon: Some("utilities-terminal".into()),
                rules: vec!["Alacritty".into()],
                allow_path: Some("/usr/bin/alacritty".into()),
                detail: "Alacritty".into(),
            },
            CachedApp {
                name: "firefox".into(),
                icon: None,
                rules: vec!["firefox".into()],
                allow_path: Some("/usr/lib/firefox/firefox".into()),
                detail: "firefox".into(),
            },
        ];
        let entries = resolve_installed(snapshot);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Alacritty", "firefox", "zed"]);
        // Icons are not constructed eagerly during resolve_installed().
        assert!(!entries[0].icon.is_resolved());
        assert!(entries[0].icon().is_some());
        assert!(entries[0].icon.is_resolved());
        assert_eq!(entries[0].allow_path.as_deref(), Some("/usr/bin/alacritty"));
        assert_eq!(entries[2].allow_path, None);
    }
}

#[test]
fn lazy_bgra_icon_defers_memory_texture_until_requested() {
    let icon = LazyIcon::from_bgra(2, 2, vec![0u8; 2 * 2 * 4]);
    let cloned = icon.clone();

    assert!(!icon.is_resolved());
    assert!(!cloned.is_resolved());

    let resolved = icon.get();
    assert!(resolved.is_some());
    assert!(icon.is_resolved());
    // Clones share the cached OnceCell result without rebuilding.
    assert!(cloned.is_resolved());
    assert!(cloned.get().is_some());
}

#[test]
fn running_accepts_installed_slice_without_panicking() {
    let installed = vec![sample("Custom App", "com.example.custom")];
    let _ = running(&installed);
}

#[test]
fn describe_rule_matches_installed_case_insensitively() {
    let installed = vec![sample("Firefox", "org.mozilla.firefox")];
    let (name, icon) = describe_rule("ORG.MOZILLA.FIREFOX", &installed);
    assert_eq!(name, "Firefox");
    assert!(icon.is_some());
}

#[test]
fn describe_rule_matches_allow_path_when_set() {
    let installed = vec![
        sample_with_allow(
            "Firefox",
            "org.mozilla.firefox",
            Some("/usr/lib/firefox/firefox"),
        ),
        sample_with_allow("Flatpak App", "com.example.flatpak", None),
    ];

    let (name, icon) = describe_rule("/usr/lib/firefox/firefox", &installed);
    assert_eq!(name, "Firefox");
    assert!(icon.is_some());

    // Unmatched canonical path falls back to the raw rule without an icon.
    let (fallback_name, fallback_icon) = describe_rule("/usr/bin/other", &installed);
    assert_eq!(fallback_name, "/usr/bin/other");
    assert!(fallback_icon.is_none());
}

#[test]
fn describe_rule_matches_flatpak_and_snap_allow_rules() {
    let installed = vec![
        sample_with_allow(
            "Firefox",
            "org.mozilla.firefox",
            Some("flatpak:org.mozilla.firefox"),
        ),
        sample_with_allow("Obsidian", "obsidian_obsidian", None),
    ];

    let (fp_name, fp_icon) = describe_rule("flatpak:org.mozilla.firefox", &installed);
    assert_eq!(fp_name, "Firefox");
    assert!(fp_icon.is_some());

    // Matches bare desktop ID in rules even when allow_path is not set.
    let (snap_name, snap_icon) = describe_rule("snap:obsidian_obsidian", &installed);
    assert_eq!(snap_name, "Obsidian");
    assert!(snap_icon.is_some());

    // Unmatched sandbox rule falls back to the raw rule without an icon.
    let (unknown_name, unknown_icon) = describe_rule("flatpak:org.example.Unknown", &installed);
    assert_eq!(unknown_name, "flatpak:org.example.Unknown");
    assert!(unknown_icon.is_none());
}

#[test]
fn app_rule_index_matches_describe_rule_for_all_rule_forms_and_precedence() {
    let installed = vec![
        sample_with_allow(
            "Firefox ESR",
            "org.mozilla.firefox",
            Some("/usr/lib/firefox/firefox"),
        ),
        sample_with_allow(
            "Firefox Flatpak",
            "firefox-flatpak",
            Some("flatpak:org.mozilla.firefox"),
        ),
        sample_with_allow("Obsidian Snap", "obsidian_obsidian", None),
        sample_with_allow("Duplicate Obsidian", "obsidian_obsidian", None),
        sample_with_allow("Allow First", "other-bin", Some("/usr/bin/shared-name")),
        sample_with_allow("Rule Second", "/usr/bin/shared-name", None),
    ];
    let index = AppRuleIndex::build(&installed);

    let cases = [
        "org.mozilla.firefox",
        "ORG.MOZILLA.FIREFOX",
        "/usr/lib/firefox/firefox",
        "/USR/LIB/FIREFOX/FIREFOX",
        "flatpak:org.mozilla.firefox",
        "flatpak:ORG.MOZILLA.FIREFOX",
        "snap:obsidian_obsidian",
        "snap:OBSIDIAN_OBSIDIAN",
        "cmd:my-script --flag",
        "/usr/bin/shared-name",
        "flatpak:org.example.Unknown",
        "unknown-app",
    ];

    for rule in cases {
        let (expected_name, expected_icon) = describe_rule(rule, &installed);
        let (actual_name, actual_icon) = index.describe_rule(rule, &installed);
        assert_eq!(
            actual_name, expected_name,
            "name mismatch for rule {rule:?}"
        );
        assert_eq!(
            actual_icon.is_some(),
            expected_icon.is_some(),
            "icon presence mismatch for rule {rule:?}"
        );
    }

    // Precedence checks: entry 0 matches `flatpak:org.mozilla.firefox` via bare rule before
    // entry 1 matches via `allow_path`, and entry 4 matches `/usr/bin/shared-name` via
    // `allow_path` before entry 5 matches via `rules`.
    assert_eq!(
        index
            .describe_rule("flatpak:org.mozilla.firefox", &installed)
            .0,
        "Firefox ESR"
    );
    assert_eq!(
        index.describe_rule("/usr/bin/shared-name", &installed).0,
        "Allow First"
    );
    assert_eq!(
        index.describe_rule("cmd:foo", &installed).0,
        "Command line contains “foo”"
    );
}

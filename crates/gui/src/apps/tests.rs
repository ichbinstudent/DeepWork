use super::*;
#[cfg(target_os = "linux")]
use crate::platform::gio_apps::CachedApp;
use deepwork_core::testing::rows;

fn sample(name: &str, rule: &str, allow_path: Option<&str>) -> AppEntry {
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
    let installed = vec![sample("Custom App", "com.example.custom", None)];
    let _ = running(&installed);
}

#[test]
fn describes_rules_with_the_first_app_that_has_them() {
    let installed = [
        (
            "Firefox ESR",
            "org.mozilla.firefox",
            Some("/usr/lib/firefox/firefox"),
        ),
        (
            "Firefox Flatpak",
            "firefox-flatpak",
            Some("flatpak:org.mozilla.firefox"),
        ),
        ("Obsidian Snap", "obsidian_obsidian", None),
        ("Other Obsidian", "obsidian_obsidian", None),
        ("Allowed First", "other-bin", Some("/usr/bin/shared-name")),
        ("Rule Second", "/usr/bin/shared-name", None),
        (
            "GIMP",
            "org.gimp.GIMP",
            Some("flatpak:org.gimp.GIMP//stable"),
        ),
    ]
    .map(|(name, rule, path)| sample(name, rule, path));
    for [rule, name] in rows(
        "org.mozilla.firefox           | Firefox ESR
        ORG.MOZILLA.FIREFOX            | Firefox ESR
        /usr/lib/firefox/firefox       | Firefox ESR
        /USR/LIB/FIREFOX/FIREFOX       |
        # An app whose own rule has the ID counts too.
        flatpak:org.mozilla.firefox    | Firefox ESR
        flatpak:ORG.MOZILLA.FIREFOX    | Firefox ESR
        flatpak:org.gimp.GIMP//stable  | GIMP
        snap:obsidian_obsidian         | Obsidian Snap
        snap:OBSIDIAN_OBSIDIAN         | Obsidian Snap
        /usr/bin/shared-name           | Allowed First
        flatpak:org.example.Unknown    |
        unknown-app                    |",
    ) {
        let (shown, icon) = describe_rule(rule, &installed);
        assert_eq!(shown, if name.is_empty() { rule } else { name });
        assert_eq!(icon.is_some(), !name.is_empty(), "{rule}");
    }
    let (name, icon) = describe_rule("cmd:my-script --flag", &installed);
    assert_eq!(name, "Command line contains “my-script --flag”");
    assert!(icon.is_none());
}

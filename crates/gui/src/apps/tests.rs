use super::*;

fn sample(name: &str, rule: &str) -> AppEntry {
    AppEntry {
        name: name.to_string(),
        icon: gio::Icon::for_string("application-x-executable").ok(),
        rules: vec![rule.to_string()],
        detail: rule.to_string(),
    }
}

#[test]
fn resolve_installed_sorts_case_insensitively() {
    #[cfg(target_os = "linux")]
    {
        use crate::platform::gio_apps::CachedApp;
        let snapshot = vec![
            CachedApp {
                name: "zed".into(),
                icon: None,
                rules: vec!["dev.zed.Zed".into()],
                detail: "dev.zed.Zed".into(),
            },
            CachedApp {
                name: "Alacritty".into(),
                icon: Some("utilities-terminal".into()),
                rules: vec!["Alacritty".into()],
                detail: "Alacritty".into(),
            },
            CachedApp {
                name: "firefox".into(),
                icon: None,
                rules: vec!["firefox".into()],
                detail: "firefox".into(),
            },
        ];
        let entries = resolve_installed(snapshot);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Alacritty", "firefox", "zed"]);
        assert!(entries[0].icon.is_some());
    }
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

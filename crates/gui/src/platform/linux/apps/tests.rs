use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::*;

fn cached(name: &str, rule: &str) -> CachedApp {
    CachedApp {
        name: name.to_string(),
        icon: Some("application-x-executable".to_string()),
        rules: vec![rule.to_string()],
        allow_path: None,
        detail: rule.to_string(),
    }
}

fn entry(name: &str, rules: &[&str], allow_path: Option<&str>) -> AppEntry {
    AppEntry {
        name: name.to_string(),
        icon: LazyIcon::from_gio_string("application-x-executable".to_string()),
        rules: rules.iter().map(|r| r.to_string()).collect(),
        allow_path: allow_path.map(str::to_string),
        detail: rules.join(", "),
    }
}

#[test]
fn cache_skips_duplicate_scans_within_ttl() {
    fn read_or_scan(
        cache: &mut AppCache,
        now: Instant,
        ttl: Duration,
        scans: &AtomicUsize,
    ) -> (Vec<CachedApp>, bool) {
        if let Some(hit) = cache.get_cached(now, ttl) {
            return hit;
        }
        scans.fetch_add(1, Ordering::SeqCst);
        let apps = vec![cached("Firefox", "org.mozilla.firefox")];
        cache.store(apps.clone(), now);
        (apps, false)
    }

    let mut cache = AppCache::new();
    let ttl = Duration::from_secs(30);
    let t0 = Instant::now();
    let scans = AtomicUsize::new(0);

    assert!(!cache.is_cached());
    let (first, stale1) = read_or_scan(&mut cache, t0, ttl, &scans);
    assert!(!stale1);
    assert_eq!(first.len(), 1);
    assert_eq!(scans.load(Ordering::SeqCst), 1);
    assert!(cache.is_cached());

    // Subsequent read within TTL hits the cache with zero extra scans.
    let (second, stale2) = read_or_scan(&mut cache, t0 + Duration::from_secs(10), ttl, &scans);
    assert!(!stale2);
    assert_eq!(second, first);
    assert_eq!(scans.load(Ordering::SeqCst), 1);
    assert!(!cache.begin_refresh(t0 + Duration::from_secs(10), ttl));

    // After TTL expires, cached data is still returned immediately and marked stale.
    let (third, stale3) = read_or_scan(&mut cache, t0 + Duration::from_secs(31), ttl, &scans);
    assert!(stale3);
    assert_eq!(third, first);
    assert_eq!(scans.load(Ordering::SeqCst), 1);

    // Only one background refresh can start at a time.
    assert!(cache.begin_refresh(t0 + Duration::from_secs(31), ttl));
    assert!(!cache.begin_refresh(t0 + Duration::from_secs(31), ttl));

    // Storing refreshed data resets the refreshing flag and updates freshness.
    cache.store(
        vec![
            cached("Firefox", "org.mozilla.firefox"),
            cached("Zed", "dev.zed.Zed"),
        ],
        t0 + Duration::from_secs(32),
    );
    let (fourth, stale4) = read_or_scan(&mut cache, t0 + Duration::from_secs(40), ttl, &scans);
    assert!(!stale4);
    assert_eq!(fourth.len(), 2);
}

#[test]
fn resolve_running_reuses_passed_installed_slice_and_sorts_and_dedups() {
    let installed = vec![
        entry(
            "Firefox",
            &["org.mozilla.firefox", "firefox"],
            Some("/usr/lib/firefox/firefox"),
        ),
        entry("Discord", &["com.discordapp.Discord", "Discord"], None),
    ];

    let scanned = vec![
        RunningProcess {
            app_id: "ORG.MOZILLA.FIREFOX".into(),
            comm: "firefox-bin".into(),
            allow_path: Some("/usr/lib/firefox/firefox-bin".into()),
        },
        RunningProcess {
            app_id: "com.discordapp.Discord".into(),
            comm: "Discord".into(),
            allow_path: None,
        },
        // Two different unknown app_ids resolving to the same comm should dedup by rules.
        RunningProcess {
            app_id: "app-unknown-1".into(),
            comm: "alacritty".into(),
            allow_path: None,
        },
        RunningProcess {
            app_id: "app-unknown-2".into(),
            comm: "alacritty".into(),
            allow_path: Some("/usr/bin/alacritty".into()),
        },
    ];

    let resolved = resolve_running(scanned, &installed);
    let names: Vec<&str> = resolved.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["alacritty", "Discord", "Firefox"]);

    // Unknown process fallback formatting and allow_path preservation across dedup.
    assert_eq!(resolved[0].rules, vec!["alacritty"]);
    assert_eq!(resolved[0].detail, "process “alacritty”");
    assert!(resolved[0].icon().is_none());
    assert_eq!(
        resolved[0].allow_path.as_deref(),
        Some("/usr/bin/alacritty")
    );

    // Known entries reuse the exact rules, detail, and icon from the passed installed slice.
    assert_eq!(resolved[1].rules, vec!["com.discordapp.Discord", "Discord"]);
    assert!(resolved[1].icon().is_some());
    assert_eq!(resolved[1].allow_path, None);
    assert_eq!(resolved[2].rules, vec!["org.mozilla.firefox", "firefox"]);
    assert!(resolved[2].icon().is_some());
    assert_eq!(
        resolved[2].allow_path.as_deref(),
        Some("/usr/lib/firefox/firefox")
    );
}

#[test]
fn resolve_running_populates_allow_path_from_proc_when_installed_has_none() {
    // Wrapper-script desktop entry has allow_path: None when scanned statically,
    // but the running process provides a verified /proc/<pid>/exe path.
    let installed = vec![entry("Firefox", &["org.mozilla.firefox"], None)];
    let scanned = vec![
        RunningProcess {
            app_id: "org.mozilla.firefox".into(),
            comm: "firefox".into(),
            allow_path: Some("/usr/lib/firefox/firefox".into()),
        },
        RunningProcess {
            app_id: "unknown-user-app".into(),
            comm: "my-tool".into(),
            allow_path: None,
        },
    ];

    let resolved = resolve_running(scanned, &installed);
    let names: Vec<&str> = resolved.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["Firefox", "my-tool"]);

    assert_eq!(
        resolved[0].allow_path.as_deref(),
        Some("/usr/lib/firefox/firefox")
    );
    assert_eq!(resolved[1].allow_path, None);
}

#[test]
fn sandbox_allow_rule_from_cgroup_extracts_flatpak_and_snap_rules() {
    let fp = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.mozilla.firefox-1234.scope";
    assert_eq!(
        sandbox_allow_rule_from_cgroup(fp).as_deref(),
        Some("flatpak:org.mozilla.firefox")
    );

    let snap = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/snap.obsidian.obsidian-1f2e.scope";
    assert_eq!(
        sandbox_allow_rule_from_cgroup(snap).as_deref(),
        Some("snap:obsidian_obsidian")
    );

    let gnome =
        "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-firefox-5678.scope";
    assert_eq!(sandbox_allow_rule_from_cgroup(gnome), None);
}

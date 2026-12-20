use super::*;

/// Local timestamp for a given date and time.
fn ts(y: i32, m: u32, d: u32, h: u32, min: u32) -> f64 {
    jiff::civil::date(y as i16, m as i8, d as i8)
        .at(h as i8, min as i8, 0, 0)
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .unwrap()
        .timestamp()
        .as_second() as f64
}

// 2026-11-16 is a Monday.
const MON: u32 = 16;

fn block(cfg: BlockConfig) -> Block {
    Block::new(validate_config(cfg).unwrap())
}

/// Whatever is accepted as a website or app can't break out of the
/// hosts file, a policy file or the registry.
#[test]
fn accepted_rules_are_safe() {
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let pieces = [
        "a",
        "Z",
        "0",
        "-",
        ".",
        "*.",
        "www.",
        "https://",
        "/",
        "?",
        "#",
        "@",
        ":",
        " ",
        "\n",
        "\r",
        "\t",
        "\0",
        "\"",
        "'",
        "\\",
        "<",
        "&",
        "%",
        "ü",
        "é",
        "例",
        "😀",
        "com",
        "x--",
        "localhost",
        "127.0.0.1",
        "::1",
    ];
    for _ in 0..20_000 {
        let n = next() % 12;
        let raw: String = (0..n)
            .map(|_| pieces[(next() % pieces.len() as u64) as usize])
            .collect();
        if let Ok(d) = normalize_domain(&raw) {
            assert!(
                d.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-'),
                "{raw:?} -> {d:?}"
            );
        }
        if let Ok(a) = normalize_app(&raw) {
            assert!(!a.contains('\n') && !a.contains('\0'), "{raw:?} -> {a:?}");
        }
    }
}

#[test]
fn domains_are_normalized() {
    assert_eq!(
        normalize_domain("https://www.Reddit.com/r/rust?x=1").unwrap(),
        "reddit.com"
    );
    assert_eq!(normalize_domain("*.youtube.com").unwrap(), "youtube.com");
    assert_eq!(
        normalize_domain("news.ycombinator.com:443").unwrap(),
        "news.ycombinator.com"
    );
    assert_eq!(normalize_domain("www.co").unwrap(), "www.co");
    assert_eq!(
        normalize_domain("  HTTPS://user:pass@WWW.Sub.Example.COM:8443/a?b=1#c  ").unwrap(),
        "sub.example.com"
    );
    assert_eq!(
        normalize_domain("..*.*.WWW.Example.ORG..").unwrap(),
        "example.org"
    );
    assert!(normalize_domain("localhost").is_err());
    assert!(normalize_domain("bad_domain.com").is_err());
    assert!(normalize_domain("1.2.3.4").is_err());
    assert!(normalize_domain("example.123").is_err());
    assert!(normalize_domain("-leading.example.com").is_err());
    assert!(normalize_domain("trailing-.example.com").is_err());
    assert!(normalize_domain("empty..label.com").is_err());
    assert!(normalize_domain("").is_err());
    assert!(normalize_domain(&format!("{}.com", "a".repeat(64))).is_err());
}

#[test]
fn cmd_rules() {
    assert_eq!(
        normalize_app(" cmd: net.minecraft ").unwrap(),
        "cmd:net.minecraft"
    );
    assert!(normalize_app("cmd:java").is_err());
    assert_eq!(
        normalize_app("cmd:/opt/game/run.sh").unwrap(),
        "cmd:/opt/game/run.sh"
    );
}

#[test]
fn protected_apps_are_rejected() {
    assert!(normalize_app("deepwork").is_err());
    if cfg!(windows) {
        assert!(normalize_app("Explorer.exe").is_err());
        assert!(normalize_app(r"C:\Windows\System32\cmd.exe").is_err());
    } else {
        assert!(normalize_app("bash").is_err());
    }
    if cfg!(target_os = "linux") {
        assert!(normalize_app("/usr/bin/gnome-shell").is_err());
    }
    assert_eq!(normalize_app("C:/Games/x.exe").unwrap(), r"C:\Games\x.exe");
    assert!(normalize_app("dir/thing").is_err());
    assert_eq!(normalize_app(" Discord ").unwrap(), "Discord");
}

#[test]
fn schedule_is_merged() {
    assert_eq!(
        normalize_schedule(&[[60, 120], [0, 60], [100, 200], [300, 300]]),
        vec![[0, 200]]
    );
    assert_eq!(
        normalize_schedule(&[[10_000, 99_999]]),
        vec![[10_000, WEEK_MINUTES]]
    );
}

#[test]
fn schedule_window_simple() {
    // Monday 09:00-17:00
    let sched = [[9 * 60, 17 * 60]];
    let now = ts(2026, 11, MON, 10, 0);
    let (s, e) = schedule_window(&sched, now).unwrap();
    assert_eq!(s, ts(2026, 11, MON, 9, 0));
    assert_eq!(e, ts(2026, 11, MON, 17, 0));
    assert!(schedule_window(&sched, ts(2026, 11, MON, 17, 0)).is_none());
    assert!(schedule_window(&sched, ts(2026, 11, MON + 1, 10, 0)).is_none());
}

#[test]
fn schedule_window_wraps_week() {
    // Sunday 22:00 → Monday 02:00
    let sched = [[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]];
    let now = ts(2026, 11, MON, 1, 0);
    let (s, e) = schedule_window(&sched, now).unwrap();
    assert_eq!(s, ts(2026, 11, MON - 1, 22, 0));
    assert_eq!(e, ts(2026, 11, MON, 2, 0));
}

#[test]
fn full_week_schedule_has_finite_end() {
    let now = ts(2026, 11, MON, 1, 0);
    let (_, e) = schedule_window(&[[0, WEEK_MINUTES]], now).unwrap();
    assert!(e.is_finite() && e > now);
}

#[test]
fn manual_session_and_locks() {
    let mut b = block(BlockConfig {
        lock: LockKind::Random,
        ..Default::default()
    });
    let now = 1_000_000.0;
    assert!(!b.locked(now, "boot"));
    b.rt.session_start = now;
    b.rt.session_until = now + 3600.0;
    assert!(b.enforcing(now) && b.session_locked(now, "boot") && b.settings_locked(now, "boot"));
    // Unlocking the session does not unlock settings.
    b.rt.session_unlocked_until = now + 300.0;
    assert!(!b.session_locked(now, "boot"));
    assert!(b.settings_locked(now, "boot"));
    assert!(b.locked(now, "boot"));
    // Unlocking settings does not unlock an expired session lock.
    b.rt.settings_unlocked_until = now + 900.0;
    assert!(!b.settings_locked(now, "boot"));
    assert!(!b.locked(now, "boot"));
    assert!(b.session_locked(now + 400.0, "boot"));
    assert!(!b.settings_locked(now + 400.0, "boot"));
    assert!(!b.locked(now + 4000.0, "boot"));
    assert!(!b.enforcing(now + 4000.0));
}

#[test]
fn restart_lock_releases_after_reboot() {
    let mut b = block(BlockConfig {
        lock: LockKind::Restart,
        ..Default::default()
    });
    b.rt.session_until = 2000.0;
    b.rt.lock_boot_id = "boot-a".into();
    assert!(b.locked(1000.0, "boot-a"));
    assert!(!b.locked(1000.0, "boot-b"));
}

#[test]
fn protection_locks_outside_window() {
    let mut b = block(BlockConfig {
        protect_until: 5000.0,
        lock: LockKind::Random,
        ..Default::default()
    });
    assert!(!b.session_locked(1000.0, "x"));
    assert!(b.settings_locked(1000.0, "x"));
    assert!(b.locked(1000.0, "x"));
    assert!(!b.locked(6000.0, "x"));
    // A session unlock does not lift settings protection.
    b.rt.session_unlocked_until = 2000.0;
    assert!(b.settings_locked(1500.0, "x"));
    // A settings unlock lifts the protection for a while.
    b.rt.settings_unlocked_until = 2000.0;
    assert!(!b.settings_locked(1500.0, "x"));
    assert!(!b.locked(1500.0, "x"));
    assert!(b.settings_locked(2500.0, "x"));
    assert!(b.locked(2500.0, "x"));
}

#[test]
fn legacy_runtime_with_unlocked_until_deserializes_cleanly() {
    let json = r#"{
        "session_start": 100.0,
        "session_until": 500.0,
        "unlocked_until": 9999.0
    }"#;
    let rt: BlockRuntime = serde_json::from_str(json).unwrap();
    assert_eq!(rt.session_start, 100.0);
    assert_eq!(rt.session_until, 500.0);
    assert_eq!(rt.session_unlocked_until, 0.0);
    assert_eq!(rt.settings_unlocked_until, 0.0);
}

#[test]
fn protocol_unlock_requests_default_scope_to_session() {
    use crate::protocol::Request;

    let req: Request = serde_json::from_str(r#"{"cmd":"unlock_challenge","id":"b1"}"#).unwrap();
    match req {
        Request::UnlockChallenge { id, scope } => {
            assert_eq!(id, "b1");
            assert_eq!(scope, UnlockScope::Session);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    let req: Request =
        serde_json::from_str(r#"{"cmd":"unlock","id":"b1","response":"abc"}"#).unwrap();
    match req {
        Request::Unlock {
            id,
            response,
            scope,
        } => {
            assert_eq!(id, "b1");
            assert_eq!(response, "abc");
            assert_eq!(scope, UnlockScope::Session);
        }
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
fn restart_lock_lifts_protection_after_reboot() {
    let mut b = block(BlockConfig {
        protect_until: 5000.0,
        lock: LockKind::Restart,
        ..Default::default()
    });
    b.rt.protect_boot_id = "boot-a".into();
    assert!(b.locked(1000.0, "boot-a"));
    assert!(!b.protection_active(1000.0, "boot-b"));
    assert!(!b.locked(1000.0, "boot-b"));
}

#[test]
fn skip_suppresses_schedule() {
    let mut b = block(BlockConfig {
        schedule: vec![[0, WEEK_MINUTES]],
        schedule_enabled: true,
        ..Default::default()
    });
    let now = ts(2026, 11, MON, 12, 0);
    assert!(b.enforcing(now));
    b.rt.skip_until = now + 60.0;
    assert!(!b.enforcing(now));
    assert!(b.enforcing(now + 61.0));
}

#[test]
fn pomodoro_cycles() {
    let mut b = block(BlockConfig {
        break_every: 25,
        break_length: 5,
        ..Default::default()
    });
    b.rt.session_start = 0.0 + 1.0;
    b.rt.session_until = 1.0 + 7200.0;
    assert_eq!(b.pomodoro(1.0 + 60.0), Some((false, 24.0 * 60.0)));
    assert!(b.on_break(1.0 + 26.0 * 60.0));
    assert!(!b.enforcing(1.0 + 26.0 * 60.0));
    assert!(b.enforcing(1.0 + 31.0 * 60.0));
}

#[test]
fn allowance_accounting() {
    let mut b = block(BlockConfig {
        allowance_minutes: 10,
        ..Default::default()
    });
    let now = ts(2026, 11, MON, 12, 0);
    assert_eq!(b.allowance_left(now), 600.0);
    b.rt.allowance_used.insert(today_key(now), 540.0);
    assert_eq!(b.allowance_left(now), 60.0);
    assert_eq!(b.allowance_left(now + DAY), 600.0);
}

#[test]
fn today_key_in_uses_given_zone() {
    // 1970-01-01T11:00:00Z spans three calendar dates across UTC-12, UTC, UTC+14.
    let ts = 11.0 * 3600.0;
    assert_eq!(today_key_in(ts, &fixed_zone(-12 * 3600)), "1969-12-31");
    assert_eq!(today_key_in(ts, &fixed_zone(0)), "1970-01-01");
    assert_eq!(today_key_in(ts, &fixed_zone(14 * 3600)), "1970-01-02");
}

#[test]
fn weakening_detection() {
    let old = validate_config(BlockConfig {
        websites: vec!["a.com".into(), "b.com".into()],
        apps: vec!["Discord".into()],
        schedule: vec![[0, 600]],
        schedule_enabled: true,
        lock: LockKind::Random,
        random_length: 40,
        allowance_minutes: 5,
        ..Default::default()
    })
    .unwrap();
    // Strengthening is fine.
    let mut stronger = old.clone();
    stronger.websites.push("c.com".into());
    stronger.apps = vec!["discord".into(), "steam".into()];
    stronger.schedule = vec![[0, 900]];
    stronger.random_length = 60;
    stronger.allowance_minutes = 2;
    stronger.name = "renamed".into();
    assert!(weakening_reasons(&old, &validate_config(stronger).unwrap(), false).is_empty());

    let mut w = old.clone();
    w.websites.pop();
    assert_eq!(weakening_reasons(&old, &w, false), vec!["remove websites"]);
    let mut w = old.clone();
    w.schedule = vec![[60, 600]];
    assert_eq!(
        weakening_reasons(&old, &w, false),
        vec!["shrink the schedule"]
    );
    let mut w = old.clone();
    w.schedule_enabled = false;
    assert_eq!(
        weakening_reasons(&old, &w, false),
        vec!["turn off the schedule"]
    );
    let mut w = old.clone();
    w.lock = LockKind::None;
    assert_eq!(
        weakening_reasons(&old, &w, false),
        vec!["change the lock type"]
    );
    let mut w = old.clone();
    w.allowance_minutes = 30;
    w.break_every = 25;
    w.break_length = 5;
    assert_eq!(
        weakening_reasons(&old, &w, false),
        vec!["increase the allowance", "add or lengthen breaks"]
    );
}

#[test]
fn filter_lists() {
    let base = validate_config(BlockConfig {
        websites: vec!["reddit.com".into(), "example.org".into()],
        lists: vec!["social".into()],
        ..Default::default()
    })
    .unwrap();
    assert!(base.effective_websites().contains("instagram.com"));
    assert!(base.effective_websites().contains("example.org"));
    assert!(!base.blocks_nothing());
    assert!(
        validate_config(BlockConfig {
            lists: vec!["nope".into()],
            ..Default::default()
        })
        .is_err()
    );
    // reddit.com is still covered by the social list, so dropping it is fine
    let mut w = base.clone();
    w.websites = vec!["example.org".into()];
    assert!(weakening_reasons(&base, &w, false).is_empty());
    // dropping the list is not
    let mut w = base.clone();
    w.lists.clear();
    assert_eq!(
        weakening_reasons(&base, &w, false),
        vec!["remove websites", "remove applications"]
    );
    // adding one is
    let mut w = base.clone();
    w.lists.push("games".into());
    assert!(weakening_reasons(&base, &w, false).is_empty());
    assert!(w.effective_apps().iter().any(|a| a == "steam"));
}

#[test]
fn passwords_roundtrip() {
    // Generated, so no password is written into the code.
    let password = random_text(12);
    let other = password[1..].to_string();
    let h = hash_password(&password);
    let h2 = hash_password(&password);
    assert_ne!(h, h2);
    assert!(verify_password(&password, &h));
    assert!(verify_password(&password, &h2));
    assert!(!verify_password(&other, &h));
    assert!(!verify_password(&password, "garbage"));
}

#[test]
fn schedules_in_other_time_zones() {
    let sched = vec![[9 * 60, 17 * 60]]; // Monday 9:00 to 17:00
    let now = ts(2026, 11, MON, 10, 0);
    let here = system_zone();
    assert_eq!(
        schedule_window_in(&sched, now, &here),
        schedule_window(&sched, now)
    );
    // Eight hours further east it's 18:00 there: the window is over.
    let east = fixed_zone(utc_offset(&here, now) + 8 * 3600);
    assert!(zones_differ(&here, &east, now));
    assert!(!zones_differ(&here, &here.clone(), now));
    assert!(schedule_window_in(&sched, now, &east).is_none());
    assert_eq!(minute_of_week_in(now, &east), 18.0 * 60.0);
}

#[test]
fn random_text_uses_alphabet() {
    assert_eq!(random_text(0), "");
    let t = random_text(50);
    assert_eq!(t.len(), 50);
    assert!(t.bytes().all(|c| RANDOM_ALPHABET.contains(&c)));
}

/// Once pinned, a thread keeps to one zone, whatever the system's is.
#[test]
fn a_pinned_zone_is_used_for_schedules() {
    let now = 1_750_000_000.0;
    let other = fixed_zone(utc_offset(&system_zone(), now) + 8 * 3600);
    let m = minute_of_week_in(now, &other) as u32;
    let there = Block::new(BlockConfig {
        schedule: vec![[m.saturating_sub(30), m + 30]],
        schedule_enabled: true,
        ..Default::default()
    });
    std::thread::spawn(move || {
        assert!(!there.in_window(now));
        pin_zone(other);
        assert!(there.in_window(now));
        assert_eq!(minute_of_week(now) as u32, m);
    })
    .join()
    .unwrap();
}

#[test]
fn allow_only_apps() {
    const ALLOWED_1: &str = if cfg!(target_os = "linux") {
        "/usr/bin/project-meta"
    } else {
        "project-meta"
    };
    const ALLOWED_2: &str = if cfg!(target_os = "linux") {
        "/usr/bin/bash"
    } else {
        "bash"
    };
    const ALLOWED_3: &str = if cfg!(target_os = "linux") {
        "/usr/bin/firefox"
    } else {
        "firefox"
    };
    let old = validate_config(BlockConfig {
        apps: vec![ALLOWED_1.into(), ALLOWED_2.into()],
        app_mode: AppMode::Allow,
        lists: vec!["games".into()],
        lock: LockKind::Random,
        ..Default::default()
    })
    .unwrap();
    // System processes may be allowed (they are never closed anyway).
    assert_eq!(old.allowed_apps().unwrap().len(), 2);
    // The block's own apps are the allowed ones; the lists' stay blocked.
    let blocked = old.effective_apps();
    assert!(!blocked.iter().any(|a| a == ALLOWED_1));
    assert!(blocked.iter().any(|a| a == "steam"));
    assert!(
        !BlockConfig {
            app_mode: AppMode::Allow,
            ..Default::default()
        }
        .blocks_nothing()
    );

    // Allowing fewer apps is stricter, allowing more is not.
    let mut fewer = old.clone();
    fewer.apps.pop();
    assert!(weakening_reasons(&old, &fewer, false).is_empty());
    let mut more = old.clone();
    more.apps.push(ALLOWED_3.into());
    assert_eq!(
        weakening_reasons(&old, &more, false),
        vec!["allow more applications"]
    );
    let mut block = old.clone();
    block.app_mode = AppMode::Block;
    assert!(
        weakening_reasons(&old, &block, false)
            .contains(&"switch between blocking and allowing applications")
    );
}

#[test]
fn canonical_linux_path_check() {
    assert!(is_canonical_linux_path("/usr/bin/firefox"));
    assert!(is_canonical_linux_path("/opt/app/.hidden"));
    for bad in [
        "",
        "/",
        "firefox",
        "cmd:firefox",
        "./firefox",
        "usr/bin/firefox",
        "/usr/bin/",
        "/usr//bin/firefox",
        "/usr/./bin/firefox",
        "/usr/bin/.",
        "/usr/bin/../bin/firefox",
        r"C:\Program Files\App\app.exe",
        "/usr/bin/a\nb",
        "/usr/bin/a\0b",
    ] {
        assert!(!is_canonical_linux_path(bad), "should reject {bad:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_allow_only_rules_require_canonical_root_owned_paths() {
    // Syntax validation in normalize_app_rule rejects bare names, cmd:, and non-canonical paths.
    for bad in [
        "firefox",
        "com.mozilla.firefox",
        "cmd:firefox-browser",
        "./firefox",
        "/usr/bin/../bin/firefox",
        "/usr/bin/",
    ] {
        assert!(
            normalize_app_rule(bad, AppMode::Allow).is_err(),
            "AppMode::Allow should reject {bad:?}"
        );
    }
    assert_eq!(
        normalize_app_rule("/usr/bin/firefox", AppMode::Allow).unwrap(),
        "/usr/bin/firefox"
    );
    // Block-list rules keep broad matching (bare names and cmd:).
    assert_eq!(
        normalize_app_rule("firefox", AppMode::Block).unwrap(),
        "firefox"
    );
    assert_eq!(
        normalize_app_rule("cmd:net.minecraft.client.main.Main", AppMode::Block).unwrap(),
        "cmd:net.minecraft.client.main.Main"
    );

    // On-disk verification accepts a real canonical root-owned executable.
    let root_bin = std::fs::canonicalize("/bin/sh").unwrap();
    let root_bin_str = root_bin.to_str().unwrap();
    assert!(verify_linux_allow_path(root_bin_str).is_ok());

    // Rejects untrimmed paths as non-canonical syntax.
    let untrimmed = format!("  {root_bin_str}  ");
    let err = verify_linux_allow_path(&untrimmed).unwrap_err();
    assert!(
        err.0
            .contains("must be canonical absolute executable paths"),
        "unexpected error: {}",
        err.0
    );

    // Rejects nonexistent paths with expected message and path interpolation.
    let missing = "/usr/bin/deepwork-definitely-missing-bin";
    let err = verify_linux_allow_path(missing).unwrap_err();
    assert!(
        err.0.contains(&format!("“{missing}”"))
            && err.0.contains("does not exist or cannot be resolved"),
        "unexpected error: {}",
        err.0
    );

    // Rejects directories with expected message and path interpolation.
    let err = verify_linux_allow_path("/usr/bin").unwrap_err();
    assert!(
        err.0.contains("“/usr/bin”") && err.0.contains("is not a regular executable file"),
        "unexpected error: {}",
        err.0
    );

    // Rejects symlinks to root-owned binaries (not canonical).
    let dir = std::env::temp_dir().join(format!("deepwork-allow-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let canonical_dir = std::fs::canonicalize(&dir).unwrap();
    let link = canonical_dir.join("sh-link");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&root_bin, &link).unwrap();
    let err = verify_linux_allow_path(link.to_str().unwrap()).unwrap_err();
    assert!(
        err.0.contains("not a canonical path"),
        "unexpected error: {}",
        err.0
    );

    // Rejects symlinks to directories as non-canonical before checking file type.
    let dir_link = canonical_dir.join("usr-bin-link");
    let _ = std::fs::remove_file(&dir_link);
    std::os::unix::fs::symlink("/usr/bin", &dir_link).unwrap();
    let err = verify_linux_allow_path(dir_link.to_str().unwrap()).unwrap_err();
    assert!(
        err.0.contains("not a canonical path"),
        "expected non-canonical error before file-type check, got: {}",
        err.0
    );

    // Rejects non-root-owned user files (when test runs unprivileged),
    // and rejects symlinks to non-root files as non-canonical before checking ownership.
    let user_file = canonical_dir.join("fake-firefox");
    std::fs::write(&user_file, b"#!/bin/sh\n").unwrap();
    let user_canonical = std::fs::canonicalize(&user_file).unwrap();
    let user_link = canonical_dir.join("fake-firefox-link");
    let _ = std::fs::remove_file(&user_link);
    std::os::unix::fs::symlink(&user_canonical, &user_link).unwrap();
    let err = verify_linux_allow_path(user_link.to_str().unwrap()).unwrap_err();
    assert!(
        err.0.contains("not a canonical path"),
        "expected non-canonical error before ownership check, got: {}",
        err.0
    );

    let meta = std::fs::metadata(&user_canonical).unwrap();
    use std::os::unix::fs::MetadataExt;
    if meta.uid() != 0 {
        let err = verify_linux_allow_path(user_canonical.to_str().unwrap()).unwrap_err();
        assert!(
            err.0.contains("not owned by root"),
            "unexpected error: {}",
            err.0
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn resolve_linux_allow_path_resolves_symlinks_and_validates() {
    use std::os::unix::fs::MetadataExt;

    // Canonical root-owned file resolves to itself (including with surrounding whitespace).
    let root_bin = std::fs::canonicalize("/bin/sh").unwrap();
    let root_bin_str = root_bin.to_str().unwrap();
    assert_eq!(
        resolve_linux_allow_path(root_bin_str).unwrap(),
        root_bin_str
    );
    assert_eq!(
        resolve_linux_allow_path(&format!("  {root_bin_str}\t\n")).unwrap(),
        root_bin_str
    );

    // Symlink to a root-owned file resolves to the canonical target (including when trimmed).
    let dir = std::env::temp_dir().join(format!("deepwork-resolve-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let link = dir.join("sh-link");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&root_bin, &link).unwrap();
    let link_str = link.to_str().unwrap();
    assert_eq!(resolve_linux_allow_path(link_str).unwrap(), root_bin_str);
    assert_eq!(
        resolve_linux_allow_path(&format!("  {link_str}  ")).unwrap(),
        root_bin_str
    );

    // Rejects missing paths (with trimmed path interpolation), relative names, and directories.
    let missing = "/usr/bin/deepwork-definitely-missing-bin";
    let err = resolve_linux_allow_path(missing).unwrap_err();
    assert!(
        err.0.contains(&format!("“{missing}”"))
            && err.0.contains("does not exist or cannot be resolved"),
        "unexpected error: {}",
        err.0
    );
    let err = resolve_linux_allow_path(&format!("  {missing}  ")).unwrap_err();
    assert!(
        err.0.contains(&format!("“{missing}”"))
            && err.0.contains("does not exist or cannot be resolved"),
        "expected trimmed path in error, got: {}",
        err.0
    );
    assert!(resolve_linux_allow_path("firefox").is_err());
    assert!(resolve_linux_allow_path("./sh").is_err());
    let err = resolve_linux_allow_path("/usr/bin").unwrap_err();
    assert!(
        err.0.contains("“/usr/bin”") && err.0.contains("is not a regular executable file"),
        "unexpected error: {}",
        err.0
    );
    let err = resolve_linux_allow_path("  /usr/bin  ").unwrap_err();
    assert!(
        err.0.contains("“/usr/bin”") && err.0.contains("is not a regular executable file"),
        "expected trimmed path in directory error, got: {}",
        err.0
    );

    // Rejects symlinks whose resolved target is not a canonical UTF-8 path (e.g. contains `\n`)
    // before inspecting metadata or ownership.
    let newline_target = dir.join("bad\nname");
    let _ = std::fs::create_dir_all(&newline_target);
    let newline_link = dir.join("newline-link");
    let _ = std::fs::remove_file(&newline_link);
    std::os::unix::fs::symlink(&newline_target, &newline_link).unwrap();
    let newline_link_str = newline_link.to_str().unwrap();
    let err = resolve_linux_allow_path(&format!("  {newline_link_str}  ")).unwrap_err();
    assert!(
        err.0.contains(&format!("“{newline_link_str}”"))
            && err
                .0
                .contains("does not resolve to a valid UTF-8 canonical path"),
        "expected UTF-8/canonical target error before metadata check, got: {}",
        err.0
    );

    // Rejects non-root files and symlinks to non-root files (when test runs unprivileged).
    let user_file = dir.join("user-bin");
    std::fs::write(&user_file, b"#!/bin/sh\n").unwrap();
    let user_canonical = std::fs::canonicalize(&user_file).unwrap();
    if std::fs::metadata(&user_canonical).unwrap().uid() != 0 {
        let err = resolve_linux_allow_path(user_canonical.to_str().unwrap()).unwrap_err();
        assert!(
            err.0.contains("not owned by root"),
            "unexpected error: {}",
            err.0
        );
        let user_link = dir.join("user-link");
        let _ = std::fs::remove_file(&user_link);
        std::os::unix::fs::symlink(&user_canonical, &user_link).unwrap();
        let user_link_str = user_link.to_str().unwrap();
        let err = resolve_linux_allow_path(&format!("  {user_link_str}  ")).unwrap_err();
        assert!(
            err.0.contains(&format!("“{user_link_str}”")) && err.0.contains("not owned by root"),
            "unexpected error: {}",
            err.0
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn random_length_floor_enforced_and_legacy_deserializes() {
    // New/updated configs below 24 characters are clamped up to MIN_RANDOM_LENGTH (24).
    for short in [0, 1, 8, 10, 23] {
        let cfg = validate_config(BlockConfig {
            random_length: short,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            cfg.random_length, MIN_RANDOM_LENGTH,
            "random_length {short} should clamp to {MIN_RANDOM_LENGTH}"
        );
    }

    // Valid values in 24..=500 are preserved; values > 500 clamp to 500.
    assert_eq!(
        validate_config(BlockConfig {
            random_length: 24,
            ..Default::default()
        })
        .unwrap()
        .random_length,
        24
    );
    assert_eq!(
        validate_config(BlockConfig {
            random_length: 64,
            ..Default::default()
        })
        .unwrap()
        .random_length,
        64
    );
    assert_eq!(
        validate_config(BlockConfig {
            random_length: 999,
            ..Default::default()
        })
        .unwrap()
        .random_length,
        MAX_RANDOM_LENGTH
    );

    // Legacy persisted BlockConfig JSON with random_length < 24 still deserializes cleanly.
    let legacy_json = r#"{"name":"Legacy","lock":"random","random_length":8}"#;
    let legacy: BlockConfig = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(legacy.random_length, 8);
    assert_eq!(legacy.lock, LockKind::Random);
}

#[test]
fn cooldown_config_validation_weakening_and_serde_defaults() {
    let now = 1_700_000_000.0;
    // Serde backward compatibility: old JSON without cooldown_minutes or runtime fields loads cleanly.
    let old_cfg: BlockConfig = serde_json::from_str(r#"{"name":"Focus","lock":"strict"}"#).unwrap();
    assert_eq!(old_cfg.cooldown_minutes, DEFAULT_COOLDOWN_MINUTES);
    let old_rt: BlockRuntime = serde_json::from_str(r#"{"session_until":100.0}"#).unwrap();
    assert_eq!(old_rt.cooldown_unlock_at, 0.0);
    assert_eq!(old_rt.undo_grace_until, 0.0);

    // Clamping cooldown_minutes to 5..=120.
    let low = validate_config_at(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 1,
            ..Default::default()
        },
        now,
    )
    .unwrap();
    assert_eq!(low.cooldown_minutes, MIN_COOLDOWN_MINUTES);
    let high = validate_config_at(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 500,
            ..Default::default()
        },
        now,
    )
    .unwrap();
    assert_eq!(high.cooldown_minutes, MAX_COOLDOWN_MINUTES);

    // Shortening cooldown delay counts as weakening; lengthening does not.
    let mut longer = low.clone();
    longer.cooldown_minutes = 30;
    assert!(weakening_reasons(&low, &longer, false).is_empty());
    assert_eq!(
        weakening_reasons(&longer, &low, false),
        vec!["shorten the cooldown delay"]
    );
    assert!(!LockKind::Cooldown.is_strict());
}

#[test]
fn protect_until_capped_at_90_days() {
    let now = 1_700_000_000.0;
    let ok = validate_config_at(
        BlockConfig {
            lock: LockKind::Strict,
            protect_until: now + MAX_PROTECT_SECONDS,
            ..Default::default()
        },
        now,
    );
    assert!(ok.is_ok());

    let too_far = validate_config_at(
        BlockConfig {
            lock: LockKind::Strict,
            protect_until: now + MAX_PROTECT_SECONDS + 1.0,
            ..Default::default()
        },
        now,
    );
    assert!(too_far.is_err());
    assert!(
        too_far.unwrap_err().0.contains("90 days"),
        "error should mention 90 days"
    );
}

#[test]
fn block_config_defaults_to_random_lock_and_preserves_persisted_none() {
    assert_eq!(BlockConfig::default().lock, LockKind::Random);

    let explicit_none: BlockConfig =
        serde_json::from_str(r#"{"name":"Unlocked","lock":"none"}"#).unwrap();
    assert_eq!(explicit_none.lock, LockKind::None);

    let legacy_omitted: BlockConfig = serde_json::from_str(r#"{"name":"Legacy"}"#).unwrap();
    assert_eq!(legacy_omitted.lock, LockKind::None);
    assert_eq!(legacy_omitted.website_mode, WebsiteMode::Block);
    assert!(legacy_omitted.website_exceptions.is_empty());
}

#[test]
fn website_allowlist_and_exceptions_behavior() {
    // Allowlist mode with empty domain list still blocks (does not count as empty).
    let empty_allow = BlockConfig {
        website_mode: WebsiteMode::Allow,
        websites: vec![],
        ..Default::default()
    };
    assert!(!empty_allow.blocks_nothing());
    assert!(empty_allow.effective_websites().is_empty());
    assert_eq!(empty_allow.allowed_websites(), Some(&[][..]));

    // Allowlist mode keeps included filter list websites in effective_websites (denied).
    let allow_with_list = BlockConfig {
        website_mode: WebsiteMode::Allow,
        websites: vec!["docs.rs".into(), "rust-lang.org".into()],
        lists: vec!["social".into()],
        ..Default::default()
    };
    let eff = allow_with_list.effective_websites();
    assert!(!eff.contains("docs.rs"));
    assert!(eff.contains("instagram.com"));

    // Block mode subtracts website_exceptions (including subdomains) from filter lists.
    let social_with_exception = BlockConfig {
        website_mode: WebsiteMode::Block,
        lists: vec!["social".into()],
        website_exceptions: vec!["instagram.com".into()],
        ..Default::default()
    };
    let eff = social_with_exception.effective_websites();
    assert!(!eff.contains("instagram.com"));
    assert!(eff.contains("facebook.com"));

    // Hardcore blocks never allow website_exceptions to exclude HARDCORE_LIST domains.
    let vpn_domain = crate::lists::get(HARDCORE_LIST).unwrap().websites[0];
    let hardcore = BlockConfig {
        lock: LockKind::Hardcore,
        website_mode: WebsiteMode::Block,
        lists: vec!["social".into()],
        website_exceptions: vec![vpn_domain.into(), "instagram.com".into()],
        ..Default::default()
    };
    let eff = hardcore.effective_websites();
    assert!(
        eff.contains(vpn_domain),
        "hardcore VPN domain must remain blocked"
    );
    assert!(
        !eff.contains("instagram.com"),
        "non-hardcore exception still applies"
    );
}

#[test]
fn website_exceptions_validation_and_weakening_reasons() {
    // validate_config normalizes and deduplicates website_exceptions.
    let cfg = validate_config(BlockConfig {
        website_exceptions: vec![
            " https://WWW.LinkedIn.com/feed ".into(),
            "linkedin.com".into(),
            "   ".into(),
        ],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(cfg.website_exceptions, vec!["linkedin.com"]);

    // Rejects invalid domain in website_exceptions.
    assert!(
        validate_config(BlockConfig {
            website_exceptions: vec!["not a domain".into()],
            ..Default::default()
        })
        .is_err()
    );

    // Rejects exceeding MAX_WEBSITES in website_exceptions.
    let too_many: Vec<String> = (0..=MAX_WEBSITES)
        .map(|i| format!("s{i}.example"))
        .collect();
    assert!(
        validate_config(BlockConfig {
            website_exceptions: too_many,
            ..Default::default()
        })
        .is_err()
    );

    // Weakening rules: mode switch, adding allowed websites, and adding exceptions are refused.
    let block_cfg = BlockConfig {
        website_mode: WebsiteMode::Block,
        websites: vec!["reddit.com".into()],
        lists: vec!["social".into()],
        website_exceptions: vec!["linkedin.com".into()],
        ..Default::default()
    };
    let mut switched = block_cfg.clone();
    switched.website_mode = WebsiteMode::Allow;
    assert!(
        weakening_reasons(&block_cfg, &switched, false)
            .contains(&"switch between blocking and allowing websites")
    );

    let mut added_exception = block_cfg.clone();
    added_exception
        .website_exceptions
        .push("youtube.com".into());
    assert!(
        weakening_reasons(&block_cfg, &added_exception, false).contains(&"add website exceptions")
    );

    // Removing an exception makes the block stricter and is allowed.
    let mut removed_exception = block_cfg.clone();
    removed_exception.website_exceptions.clear();
    assert!(weakening_reasons(&block_cfg, &removed_exception, false).is_empty());

    // In Allow mode: adding an allowed domain is refused; removing one is allowed.
    let allow_cfg = BlockConfig {
        website_mode: WebsiteMode::Allow,
        websites: vec!["docs.rs".into(), "rust-lang.org".into()],
        ..Default::default()
    };
    let mut added_allow = allow_cfg.clone();
    added_allow.websites.push("example.org".into());
    assert!(weakening_reasons(&allow_cfg, &added_allow, false).contains(&"allow more websites"));

    let mut removed_allow = allow_cfg.clone();
    removed_allow.websites.retain(|w| w != "rust-lang.org");
    assert!(weakening_reasons(&allow_cfg, &removed_allow, false).is_empty());
}

fn ts_in(y: i32, m: u32, d: u32, h: u32, min: u32, zone: &TimeZone) -> f64 {
    jiff::civil::date(y as i16, m as i8, d as i8)
        .at(h as i8, min as i8, 0, 0)
        .to_zoned_datetime(zone.clone())
        .unwrap()
        .timestamp()
        .as_second() as f64
}

#[test]
fn next_schedule_start_normal_intervals() {
    let utc = TimeZone::UTC;
    // Monday 09:00-17:00, Tuesday 10:00-12:00
    let sched = [[9 * 60, 17 * 60], [1440 + 10 * 60, 1440 + 12 * 60]];

    // Before Monday's window
    let now = ts_in(2026, 11, MON, 8, 55, &utc);
    let next = next_schedule_start_in(&sched, now, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON, 9, 0, &utc)).abs() < 1e-6);

    // Exactly at Monday 09:00 -> next start is Tuesday 10:00 (strictly after now)
    let at_start = ts_in(2026, 11, MON, 9, 0, &utc);
    let next = next_schedule_start_in(&sched, at_start, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON + 1, 10, 0, &utc)).abs() < 1e-6);

    // Inside Monday's window -> next start is Tuesday 10:00
    let inside = ts_in(2026, 11, MON, 12, 0, &utc);
    let next = next_schedule_start_in(&sched, inside, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON + 1, 10, 0, &utc)).abs() < 1e-6);

    // Empty and full-week schedules have no upcoming start
    assert!(next_schedule_start_in(&[], now, &utc).is_none());
    assert!(next_schedule_start_in(&[[0, WEEK_MINUTES]], now, &utc).is_none());
}

#[test]
fn next_schedule_start_sunday_to_monday_wraparound() {
    let utc = TimeZone::UTC;

    // Schedule starting at Monday 00:00: on Sunday 23:55, next start is 5 minutes away.
    let mon_midnight = [[0, 120]];
    let sun_2355 = ts_in(2026, 11, MON - 1, 23, 55, &utc);
    let next = next_schedule_start_in(&mon_midnight, sun_2355, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON, 0, 0, &utc)).abs() < 1e-6);

    // Merged wraparound window: Sunday 22:00 -> Monday 02:00.
    // On Sunday 21:55, next start is Sunday 22:00.
    let wrapped = [[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]];
    let sun_2155 = ts_in(2026, 11, MON - 1, 21, 55, &utc);
    let next = next_schedule_start_in(&wrapped, sun_2155, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON - 1, 22, 0, &utc)).abs() < 1e-6);

    // On Sunday 23:55 (already inside the merged window), Monday 00:00 is NOT a new start;
    // the next start is next Sunday 22:00.
    let next = next_schedule_start_in(&wrapped, sun_2355, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON + 6, 22, 0, &utc)).abs() < 1e-6);
}

#[test]
fn next_sched_start_respects_skip_until_and_enabled() {
    let utc = TimeZone::UTC;
    let mut b = block(BlockConfig {
        schedule: vec![[9 * 60, 10 * 60], [11 * 60, 12 * 60]],
        schedule_enabled: false,
        ..Default::default()
    });
    let mon_0855 = ts_in(2026, 11, MON, 8, 55, &utc);
    assert!(b.next_sched_start_in(mon_0855, &utc).is_none());

    std::sync::Arc::make_mut(&mut b.config).schedule_enabled = true;
    let mon_0900 = ts_in(2026, 11, MON, 9, 0, &utc);
    let mon_1000 = ts_in(2026, 11, MON, 10, 0, &utc);
    let mon_1100 = ts_in(2026, 11, MON, 11, 0, &utc);

    assert!((b.next_sched_start_in(mon_0855, &utc).unwrap() - mon_0900).abs() < 1e-6);

    // skip_until ending exactly at 09:00 does NOT cover 09:00.
    b.rt.skip_until = mon_0900;
    assert!((b.next_sched_start_in(mon_0855, &utc).unwrap() - mon_0900).abs() < 1e-6);

    // skip_until covering 09:00 (e.g. until 10:00) skips to 11:00.
    b.rt.skip_until = mon_1000;
    assert!((b.next_sched_start_in(mon_0855, &utc).unwrap() - mon_1100).abs() < 1e-6);

    // skip_until ending exactly at 11:00 still returns 11:00.
    b.rt.skip_until = mon_1100;
    assert!((b.next_sched_start_in(mon_0855, &utc).unwrap() - mon_1100).abs() < 1e-6);
}

#[test]
fn next_schedule_start_respects_timezone_boundaries() {
    let utc = TimeZone::UTC;
    let plus2 = fixed_zone(2 * 3600);
    // Monday 09:00-10:00 in local time.
    let sched = [[9 * 60, 10 * 60]];
    // Instant is Monday 06:55 UTC = Monday 08:55 UTC+2.
    let now = ts_in(2026, 11, MON, 6, 55, &utc);

    let next_utc = next_schedule_start_in(&sched, now, &utc).unwrap();
    let next_plus2 = next_schedule_start_in(&sched, now, &plus2).unwrap();

    // In UTC, 09:00 is 2h05m away; in UTC+2, 09:00 is 5m away.
    assert!(((next_utc - now) - (2.0 * 3600.0 + 300.0)).abs() < 1e-6);
    assert!(((next_plus2 - now) - 300.0).abs() < 1e-6);
}

#[test]
fn warning_minutes_validation_parsing_and_serde() {
    assert_eq!(Settings::default().warning_minutes, vec![5, 1]);

    // Backward compatibility: older JSON without warning_minutes uses default [5, 1].
    let legacy: Settings =
        serde_json::from_str(r#"{"block_doh":false,"https_filter":true}"#).unwrap();
    assert!(!legacy.block_doh);
    assert!(legacy.https_filter);
    assert_eq!(legacy.warning_minutes, vec![5, 1]);

    // Explicit empty array disables warnings.
    let disabled: Settings =
        serde_json::from_str(r#"{"block_doh":true,"https_filter":false,"warning_minutes":[]}"#)
            .unwrap();
    assert!(disabled.warning_minutes.is_empty());

    // Normalization: deduplicated and sorted descending.
    assert_eq!(
        validate_warning_minutes(&[1, 5, 5, 10]).unwrap(),
        vec![10, 5, 1]
    );
    assert_eq!(validate_warning_minutes(&[]).unwrap(), Vec::<u32>::new());
    assert_eq!(
        parse_warning_minutes(" 1 , 15, 5, 5 ").unwrap(),
        vec![15, 5, 1]
    );
    assert_eq!(parse_warning_minutes("   ").unwrap(), Vec::<u32>::new());
    assert_eq!(format_warning_minutes(&[15, 5, 1]), "15, 5, 1");
    assert_eq!(format_warning_minutes(&[]), "");

    // Invalid inputs rejected.
    assert!(validate_warning_minutes(&[0]).is_err());
    assert!(validate_warning_minutes(&[61]).is_err());
    assert!(validate_warning_minutes(&[1, 2, 3, 4, 5, 6]).is_err());
    assert!(parse_warning_minutes("abc").is_err());
    assert!(parse_warning_minutes("-5").is_err());
    assert!(parse_warning_minutes("5,,1").is_err());
    assert!(parse_warning_minutes("5,").is_err());
    assert!(parse_warning_minutes("0, 5").is_err());
    assert!(parse_warning_minutes("65").is_err());
    assert!(parse_warning_minutes("1, 2, 3, 4, 5, 6").is_err());

    // Changing warning_minutes is never considered weakening.
    let old = Settings::default();
    let new = Settings {
        warning_minutes: vec![],
        ..old.clone()
    };
    assert!(settings_weakening(&old, &new).is_empty());
}

#[test]
fn compiled_schedule_matches_uncompiled_across_edge_cases() {
    let utc = TimeZone::UTC;
    let schedules: &[Vec<[u32; 2]>] = &[
        vec![],
        vec![[9 * 60, 17 * 60]],
        // Multi-range with touching ranges that merge.
        vec![
            [9 * 60, 10 * 60],
            [10 * 60, 12 * 60],
            [14 * 60, 16 * 60],
            [2 * 1440 + 8 * 60, 2 * 1440 + 9 * 60],
        ],
        // Sunday 22:00 -> Monday 02:00 wrap.
        vec![[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]],
        // Full-week rolling horizon.
        vec![[0, WEEK_MINUTES]],
    ];

    let sample_times = [
        ts_in(2026, 11, MON - 1, 21, 59, &utc),
        ts_in(2026, 11, MON - 1, 22, 0, &utc),
        ts_in(2026, 11, MON - 1, 23, 59, &utc),
        ts_in(2026, 11, MON, 0, 0, &utc),
        ts_in(2026, 11, MON, 1, 0, &utc),
        ts_in(2026, 11, MON, 2, 0, &utc),
        ts_in(2026, 11, MON, 8, 59, &utc),
        ts_in(2026, 11, MON, 9, 0, &utc),
        ts_in(2026, 11, MON, 10, 0, &utc),
        ts_in(2026, 11, MON, 12, 0, &utc),
        ts_in(2026, 11, MON, 14, 0, &utc),
        ts_in(2026, 11, MON, 16, 0, &utc),
        ts_in(2026, 11, MON, 17, 0, &utc),
        ts_in(2026, 11, MON + 2, 8, 30, &utc),
    ];

    for sched in schedules {
        let before_compile = schedule_compile_count();
        let compiled = CompiledSchedule::new(sched);
        assert_eq!(schedule_compile_count(), before_compile + 1);
        assert_eq!(compiled.is_empty(), sched.is_empty());

        for &t in &sample_times {
            let mow = minute_of_week_in(t, &utc);

            // Queries on CompiledSchedule must never trigger recompilation.
            let c0 = schedule_compile_count();
            let got_w_mow = compiled.window_at_mow(t, mow);
            let got_w_in = compiled.window_in(t, &utc);
            let got_next_excl = compiled.next_start_at_mow(t, mow, false);
            let got_next_incl = compiled.next_start_at_mow(t, mow, true);
            let got_next_excl_in = compiled.next_start_from_in(t, false, &utc);
            let got_next_incl_in = compiled.next_start_from_in(t, true, &utc);
            assert_eq!(schedule_compile_count(), c0);

            assert_eq!(got_w_mow, got_w_in);
            assert_eq!(got_w_mow, schedule_window_in(sched, t, &utc));
            assert_eq!(got_next_excl, got_next_excl_in);
            assert_eq!(got_next_incl, got_next_incl_in);
            assert_eq!(
                got_next_excl,
                next_schedule_start_from(sched, t, false, &utc)
            );
            assert_eq!(
                got_next_incl,
                next_schedule_start_from(sched, t, true, &utc)
            );
        }
    }
}

#[test]
fn compiled_schedule_handles_skip_until_and_dst_transitions() {
    let utc = TimeZone::UTC;
    let mut b = block(BlockConfig {
        schedule: vec![[9 * 60, 10 * 60], [11 * 60, 12 * 60]],
        schedule_enabled: true,
        ..Default::default()
    });
    let compiled = CompiledSchedule::new(&b.config.schedule);
    let mon_0855 = ts_in(2026, 11, MON, 8, 55, &utc);
    let mon_0900 = ts_in(2026, 11, MON, 9, 0, &utc);
    let mon_1000 = ts_in(2026, 11, MON, 10, 0, &utc);
    let mon_1100 = ts_in(2026, 11, MON, 11, 0, &utc);
    let mow_0855 = minute_of_week_in(mon_0855, &utc);

    for skip in [0.0, mon_0855, mon_0900, mon_1000, mon_1100] {
        b.rt.skip_until = skip;
        let expected = b.next_sched_start_in(mon_0855, &utc);
        let c0 = schedule_compile_count();
        assert_eq!(
            b.next_sched_start_at(mon_0855, &compiled, mow_0855, &utc),
            expected
        );
        assert_eq!(
            b.next_sched_start_compiled_in(mon_0855, &compiled, &utc),
            expected
        );
        assert_eq!(schedule_compile_count(), c0);
    }

    // DST spring-forward (2026-03-08) and fall-back (2026-11-01) in America/New_York.
    let ny = TimeZone::get("America/New_York").unwrap();
    // Sunday 01:00-04:00 local time.
    let dst_sched = [[6 * 1440 + 60, 6 * 1440 + 4 * 60]];
    let compiled_dst = CompiledSchedule::new(&dst_sched);
    let spring_base = jiff::civil::date(2026, 3, 8)
        .at(0, 30, 0, 0)
        .to_zoned_datetime(ny.clone())
        .unwrap()
        .timestamp()
        .as_second() as f64;
    let fall_base = jiff::civil::date(2026, 11, 1)
        .at(0, 30, 0, 0)
        .to_zoned_datetime(ny.clone())
        .unwrap()
        .timestamp()
        .as_second() as f64;

    for base in [spring_base, fall_base] {
        for half_hour in 0..=8 {
            let t = base + half_hour as f64 * 1800.0;
            let mow = minute_of_week_in(t, &ny);
            assert_eq!(
                compiled_dst.window_at_mow(t, mow),
                schedule_window_in(&dst_sched, t, &ny)
            );
            assert_eq!(
                compiled_dst.next_start_at_mow(t, mow, false),
                next_schedule_start_in(&dst_sched, t, &ny)
            );
        }
    }
}

#[test]
fn domain_matches_set_matches_domain_matches_semantics_exactly() {
    let domains = [
        "",
        ".",
        "..",
        "com",
        "example.com",
        "sub.example.com",
        "a.b.c.example.com",
        "notexample.com",
        "sub.notexample.com",
        "Example.COM",
        "Sub.Example.COM",
        "sub.Example.com",
        ".example.com",
        "..example.com",
        "example.com.",
        "sub.example.com.",
        ".example.com.",
        "a..b.com",
    ];
    let rule_sets: &[&[&str]] = &[
        &[],
        &[""],
        &["."],
        &["com"],
        &["example.com"],
        &["sub.example.com"],
        &["Example.COM"],
        &[".example.com"],
        &["example.com."],
        &["notexample.com"],
        &["example.com", "other.org", "a.b.c.example.com"],
        &["", "example.com", "Example.COM"],
    ];

    for &rules in rule_sets {
        let hash_set: HashSet<&str> = rules.iter().copied().collect();
        let btree_set: BTreeSet<String> = rules.iter().map(|s| (*s).to_string()).collect();

        for &domain in &domains {
            let expected = rules.iter().any(|rule| domain_matches(domain, rule));
            assert_eq!(
                domain_matches_set(domain, &hash_set),
                expected,
                "HashSet<&str> mismatch for domain={domain:?}, rules={rules:?}"
            );
            assert_eq!(
                domain_matches_set(domain, &btree_set),
                expected,
                "BTreeSet<String> mismatch for domain={domain:?}, rules={rules:?}"
            );
        }
    }

    // Spot-check key boundary cases directly.
    let rules: HashSet<&str> = ["example.com"].into_iter().collect();
    assert!(domain_matches_set("example.com", &rules));
    assert!(domain_matches_set("a.b.example.com", &rules));
    assert!(!domain_matches_set("notexample.com", &rules));
    assert!(!domain_matches_set("Example.com", &rules));
    assert!(domain_matches_set(".example.com", &rules));
    assert!(!domain_matches_set("example.com.", &rules));
    assert!(!domain_matches_set("", &rules));
}

#[test]
fn effective_websites_handles_subdomain_exceptions_and_hardcore_lists() {
    let vpn_domain = crate::lists::get(HARDCORE_LIST).unwrap().websites[0];
    let cfg = BlockConfig {
        lock: LockKind::Hardcore,
        website_mode: WebsiteMode::Block,
        websites: vec![
            "example.com".into(),
            "sub.example.com".into(),
            "deep.sub.example.com".into(),
            "notexample.com".into(),
            format!("sub.{vpn_domain}"),
        ],
        lists: vec!["social".into()],
        website_exceptions: vec!["example.com".into(), vpn_domain.into()],
        ..Default::default()
    };

    let eff = cfg.effective_websites();
    assert!(!eff.contains("example.com"));
    assert!(!eff.contains("sub.example.com"));
    assert!(!eff.contains("deep.sub.example.com"));
    assert!(eff.contains("notexample.com"));
    assert!(eff.contains(vpn_domain));
    assert!(!eff.contains(&format!("sub.{vpn_domain}")));
    assert!(eff.contains("facebook.com"));
}

#[test]
fn upgrading_from_no_lock_is_not_weakening() {
    let old = validate_config(BlockConfig {
        websites: vec!["example.com".into()],
        lock: LockKind::None,
        random_length: 40,
        cooldown_minutes: 30,
        ..Default::default()
    })
    .unwrap();

    for lock in [
        LockKind::Random,
        LockKind::Password,
        LockKind::Cooldown,
        LockKind::Restart,
        LockKind::Strict,
        LockKind::Hardcore,
    ] {
        let mut upgraded = old.clone();
        upgraded.lock = lock;
        if lock == LockKind::Random {
            upgraded.random_length = 12;
        }
        if lock == LockKind::Cooldown {
            upgraded.cooldown_minutes = MIN_COOLDOWN_MINUTES;
        }
        let upgraded = validate_config(upgraded).unwrap();
        assert!(
            weakening_reasons(&old, &upgraded, lock == LockKind::Password).is_empty(),
            "upgrading from None to {lock:?} should not be weakening"
        );
    }

    // Upgrading the lock while also removing a website is still weakening.
    let mut mixed = old.clone();
    mixed.lock = LockKind::Hardcore;
    mixed.websites.clear();
    assert_eq!(
        weakening_reasons(&old, &mixed, false),
        vec!["remove websites"]
    );
}

#[test]
fn blocks_nothing_matches_effective_sets_across_modes_exceptions_and_hardcore() {
    let assert_matches_reference = |label: &str, cfg: &BlockConfig| {
        let expected = cfg.effective_websites().is_empty()
            && cfg.allowed_websites().is_none()
            && cfg.effective_apps().is_empty()
            && cfg.allowed_apps().is_none();
        assert_eq!(cfg.blocks_nothing(), expected, "mismatch for case: {label}");
    };

    // Empty default block blocks nothing.
    let empty = BlockConfig::default();
    assert!(empty.blocks_nothing());
    assert_matches_reference("empty default", &empty);

    // Empty allowlists still block everything not listed.
    let empty_web_allow = BlockConfig {
        website_mode: WebsiteMode::Allow,
        ..Default::default()
    };
    assert!(!empty_web_allow.blocks_nothing());
    assert_matches_reference("empty website allowlist", &empty_web_allow);

    let empty_app_allow = BlockConfig {
        app_mode: AppMode::Allow,
        ..Default::default()
    };
    assert!(!empty_app_allow.blocks_nothing());
    assert_matches_reference("empty app allowlist", &empty_app_allow);

    let empty_both_allow = BlockConfig {
        website_mode: WebsiteMode::Allow,
        app_mode: AppMode::Allow,
        ..Default::default()
    };
    assert!(!empty_both_allow.blocks_nothing());
    assert_matches_reference("empty website and app allowlist", &empty_both_allow);

    // Websites all covered by website_exceptions (exact and subdomain) -> blocks nothing.
    let all_excepted = BlockConfig {
        websites: vec![
            "example.com".into(),
            "sub.example.com".into(),
            "news.org".into(),
        ],
        website_exceptions: vec!["example.com".into(), "news.org".into()],
        ..Default::default()
    };
    assert!(all_excepted.blocks_nothing());
    assert_matches_reference("all websites excepted", &all_excepted);

    // Hardcore lock ignores website_exceptions for HARDCORE_LIST, so it still blocks.
    let all_excepted_hardcore = BlockConfig {
        lock: LockKind::Hardcore,
        ..all_excepted.clone()
    };
    assert!(!all_excepted_hardcore.blocks_nothing());
    assert_matches_reference(
        "all websites excepted with hardcore",
        &all_excepted_hardcore,
    );

    // Partially excepted websites still block.
    let partially_excepted = BlockConfig {
        websites: vec!["example.com".into(), "other.com".into()],
        website_exceptions: vec!["example.com".into()],
        ..Default::default()
    };
    assert!(!partially_excepted.blocks_nothing());
    assert_matches_reference("partially excepted websites", &partially_excepted);

    // All websites excepted but an app is configured -> still blocks.
    let excepted_with_app = BlockConfig {
        apps: vec!["steam".into()],
        ..all_excepted.clone()
    };
    assert!(!excepted_with_app.blocks_nothing());
    assert_matches_reference("excepted websites with app", &excepted_with_app);

    // Unknown filter list id -> blocks nothing.
    let unknown_list = BlockConfig {
        lists: vec!["nonexistent-list-id".into()],
        ..Default::default()
    };
    assert!(unknown_list.blocks_nothing());
    assert_matches_reference("unknown filter list", &unknown_list);

    // Every built-in filter list with all of its websites excepted (normal & hardcore).
    for list in crate::lists::LISTS {
        let exceptions: Vec<String> = list.websites.iter().map(|s| (*s).to_string()).collect();
        let cfg = BlockConfig {
            lists: vec![list.id.into()],
            website_exceptions: exceptions.clone(),
            ..Default::default()
        };
        assert_matches_reference(&format!("list {} excepted normal", list.id), &cfg);
        assert_eq!(cfg.blocks_nothing(), list.apps.is_empty());

        let hardcore_cfg = BlockConfig {
            lock: LockKind::Hardcore,
            ..cfg
        };
        assert_matches_reference(
            &format!("list {} excepted hardcore", list.id),
            &hardcore_cfg,
        );
        assert!(!hardcore_cfg.blocks_nothing());
    }
}

use std::collections::{BTreeSet, HashSet};

use super::super::*;
use super::{
    normalize_app, normalize_domain, validate_config, validate_config_at, weakening_reasons,
};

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
        .blocks_nothing_with(&[])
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
fn resolve_linux_allow_rule_resolves_symlinks_and_validates() {
    use std::os::unix::fs::MetadataExt;

    // Canonical root-owned file resolves to itself (including with surrounding whitespace).
    let root_bin = std::fs::canonicalize("/bin/sh").unwrap();
    let root_bin_str = root_bin.to_str().unwrap();
    assert_eq!(
        resolve_linux_allow_rule(root_bin_str).unwrap(),
        root_bin_str
    );
    assert_eq!(
        resolve_linux_allow_rule(&format!("  {root_bin_str}\t\n")).unwrap(),
        root_bin_str
    );

    // Symlink to a root-owned file resolves to the canonical target (including when trimmed).
    let dir = std::env::temp_dir().join(format!("deepwork-resolve-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let link = dir.join("sh-link");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&root_bin, &link).unwrap();
    let link_str = link.to_str().unwrap();
    assert_eq!(resolve_linux_allow_rule(link_str).unwrap(), root_bin_str);
    assert_eq!(
        resolve_linux_allow_rule(&format!("  {link_str}  ")).unwrap(),
        root_bin_str
    );

    // Rejects missing paths (with trimmed path interpolation), relative names, and directories.
    let missing = "/usr/bin/deepwork-definitely-missing-bin";
    let err = resolve_linux_allow_rule(missing).unwrap_err();
    assert!(
        err.0.contains(&format!("“{missing}”"))
            && err.0.contains("does not exist or cannot be resolved"),
        "unexpected error: {}",
        err.0
    );
    let err = resolve_linux_allow_rule(&format!("  {missing}  ")).unwrap_err();
    assert!(
        err.0.contains(&format!("“{missing}”"))
            && err.0.contains("does not exist or cannot be resolved"),
        "expected trimmed path in error, got: {}",
        err.0
    );
    assert!(resolve_linux_allow_rule("firefox").is_err());
    assert!(resolve_linux_allow_rule("./sh").is_err());
    let err = resolve_linux_allow_rule("/usr/bin").unwrap_err();
    assert!(
        err.0.contains("“/usr/bin”") && err.0.contains("is not a regular executable file"),
        "unexpected error: {}",
        err.0
    );
    let err = resolve_linux_allow_rule("  /usr/bin  ").unwrap_err();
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
    let err = resolve_linux_allow_rule(&format!("  {newline_link_str}  ")).unwrap_err();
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
        let err = resolve_linux_allow_rule(user_canonical.to_str().unwrap()).unwrap_err();
        assert!(
            err.0.contains("not owned by root"),
            "unexpected error: {}",
            err.0
        );
        let user_link = dir.join("user-link");
        let _ = std::fs::remove_file(&user_link);
        std::os::unix::fs::symlink(&user_canonical, &user_link).unwrap();
        let user_link_str = user_link.to_str().unwrap();
        let err = resolve_linux_allow_rule(&format!("  {user_link_str}  ")).unwrap_err();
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
fn website_exceptions_validation_and_weakening_reasons() {
    // validate_config normalizes and deduplicates website_exceptions, preserving paths.
    let cfg = validate_config(BlockConfig {
        website_exceptions: vec![
            " https://WWW.LinkedIn.com/feed ".into(),
            "linkedin.com/feed/".into(),
            "linkedin.com".into(),
            "   ".into(),
        ],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        cfg.website_exceptions,
        vec!["linkedin.com/feed", "linkedin.com"]
    );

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
fn website_rule_normalization_preserves_paths_and_wildcards_and_rejects_unsupported_syntax() {
    assert_eq!(
        normalize_website_rule("https://www.youtube.com/shorts").unwrap(),
        "youtube.com/shorts"
    );
    assert_eq!(
        normalize_website_rule("https://WWW.YouTube.COM/Shorts/").unwrap(),
        "youtube.com/Shorts"
    );
    assert_eq!(
        normalize_website_rule("youtube.com/@mitocw").unwrap(),
        "youtube.com/@mitocw"
    );
    assert_eq!(
        normalize_website_rule("reddit.com/r/*/top").unwrap(),
        "reddit.com/r/*/top"
    );
    assert_eq!(
        normalize_website_rule("*.reddit.com/r/**/top/").unwrap(),
        "reddit.com/r/*/top"
    );
    assert_eq!(
        normalize_website_rule("https://youtube.com/watch?v=dQw4w9WgXcQ").unwrap(),
        "youtube.com/watch?v=dQw4w9WgXcQ"
    );
    assert_eq!(
        normalize_website_rule("https://www.youtube.com/").unwrap(),
        "youtube.com"
    );
    assert_eq!(
        normalize_website_rule("youtube.com/*").unwrap(),
        "youtube.com"
    );
    assert_eq!(normalize_website_rule("reddit.com").unwrap(), "reddit.com");

    // Unsupported wildcard syntax in host or path must fail with actionable errors.
    for bad in [
        "example.*",
        "sub.*.example.com",
        "ex*mple.com",
        "*.com",
        "*",
        "reddit.com/r/[a-z]",
        "reddit.com/r/{all,popular}",
        "reddit.com/r/all\\top",
        "youtube.com/shorts#section",
        "ftp://example.com/files",
    ] {
        assert!(
            normalize_website_rule(bad).is_err(),
            "expected {bad:?} to be rejected"
        );
    }
}

#[test]
fn website_rule_coverage_and_weakening_for_paths_and_exceptions() {
    assert!(website_rule_covered_by("youtube.com/shorts", "youtube.com"));
    assert!(website_rule_covered_by(
        "m.youtube.com/shorts",
        "youtube.com"
    ));
    assert!(!website_rule_covered_by(
        "youtube.com",
        "youtube.com/shorts"
    ));
    assert!(website_rule_covered_by(
        "reddit.com/r/all/top",
        "reddit.com/r/*/top"
    ));
    assert!(website_rule_covered_by(
        "reddit.com/r/all/top/week",
        "reddit.com/r/*/top"
    ));
    assert!(!website_rule_covered_by(
        "reddit.com/r/all/new",
        "reddit.com/r/*/top"
    ));

    // Narrowing a locked bare domain to a path rule must be refused.
    let bare = BlockConfig {
        websites: vec!["youtube.com".into()],
        ..Default::default()
    };
    let narrowed = BlockConfig {
        websites: vec!["youtube.com/shorts".into()],
        ..Default::default()
    };
    assert!(weakening_reasons(&bare, &narrowed, false).contains(&"remove websites"));

    // Removing a locked path rule must be refused.
    let with_path = BlockConfig {
        websites: vec!["youtube.com/shorts".into()],
        ..Default::default()
    };
    let empty = BlockConfig::default();
    assert!(weakening_reasons(&with_path, &empty, false).contains(&"remove websites"));

    // Adding a path exception while locked must be refused.
    let mut with_path_ex = bare.clone();
    with_path_ex
        .website_exceptions
        .push("youtube.com/@mitocw".into());
    assert!(weakening_reasons(&bare, &with_path_ex, false).contains(&"add website exceptions"));

    // Adding a new path rule while locked is allowed.
    let mut added_path = with_path.clone();
    added_path.websites.push("reddit.com/r/all".into());
    assert!(weakening_reasons(&with_path, &added_path, false).is_empty());

    // Widening a path rule to the whole bare domain is stricter and allowed.
    assert!(weakening_reasons(&with_path, &bare, false).is_empty());
}

#[test]
fn usage_limit_validation_and_anti_weakening() {
    let clamped = validate_config(BlockConfig {
        usage_limit_enabled: true,
        usage_limit_minutes: 5_000,
        ..Default::default()
    })
    .unwrap();
    assert!(clamped.usage_limit_enabled);
    assert_eq!(clamped.usage_limit_minutes, 24 * 60);

    let zero_disables = validate_config(BlockConfig {
        usage_limit_enabled: true,
        usage_limit_minutes: 0,
        ..Default::default()
    })
    .unwrap();
    assert!(!zero_disables.usage_limit_enabled);
    assert_eq!(zero_disables.usage_limit_minutes, 0);

    let old = validate_config(BlockConfig {
        websites: vec!["reddit.com".into()],
        usage_limit_enabled: true,
        usage_limit_minutes: 30,
        lock: LockKind::Random,
        ..Default::default()
    })
    .unwrap();

    // Lowering the daily minute cap is strengthening and allowed.
    let mut stricter = old.clone();
    stricter.usage_limit_minutes = 15;
    assert!(weakening_reasons(&old, &stricter, false).is_empty());

    // Raising the daily minute cap is weakening.
    let mut higher = old.clone();
    higher.usage_limit_minutes = 45;
    assert_eq!(
        weakening_reasons(&old, &higher, false),
        vec!["increase the daily usage limit"]
    );

    // Disabling an active daily usage limit is weakening.
    let mut disabled = old.clone();
    disabled.usage_limit_enabled = false;
    assert_eq!(
        weakening_reasons(&old, &disabled, false),
        vec!["turn off the daily usage limit"]
    );

    // Enabling a daily usage limit when none was configured is strengthening.
    let mut no_limit = old.clone();
    no_limit.usage_limit_enabled = false;
    no_limit.usage_limit_minutes = 0;
    assert!(weakening_reasons(&no_limit, &old, false).is_empty());
}

#[test]
fn window_title_normalization_and_validation() {
    assert_eq!(normalize_window_title("  *sports*  ").unwrap(), "*sports*");
    assert_eq!(normalize_window_title("**News**").unwrap(), "*News*");
    assert_eq!(normalize_window_title("abc").unwrap(), "abc");
    assert_eq!(normalize_window_title("*a b c*").unwrap(), "*a b c*");

    for bad in [
        "",
        "   ",
        "*",
        "***",
        "*a*",
        "*ab*",
        "ab",
        "*   *",
        "*a b*",
        "*foo\nbar*",
        "*foo\rbar*",
        "*foo\0bar*",
    ] {
        assert!(
            normalize_window_title(bad).is_err(),
            "should reject {bad:?}"
        );
    }

    let too_long = "a".repeat(MAX_WINDOW_TITLE_CHARS + 1);
    assert!(normalize_window_title(&too_long).is_err());

    let cfg = validate_config(BlockConfig {
        window_titles: vec![
            "  *Sports*  ".into(),
            "*sports*".into(),
            "   ".into(),
            "**Reddit**".into(),
        ],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(cfg.window_titles, vec!["*Sports*", "*Reddit*"]);

    let too_many = BlockConfig {
        window_titles: (0..=MAX_WINDOW_TITLES)
            .map(|i| format!("*rule-{i}*"))
            .collect(),
        ..Default::default()
    };
    assert!(validate_config(too_many).is_err());
}

#[test]
fn window_title_wildcard_matching_is_case_insensitive() {
    assert!(window_title_matches(
        "ESPN Sports News - Firefox",
        "*sports*"
    ));
    assert!(window_title_matches("SPORTS", "*sports*"));
    assert!(window_title_matches("My Sports Tab", "*sports*"));
    assert!(!window_title_matches("GitHub - DeepWork", "*sports*"));

    assert!(window_title_matches("Sports Illustrated", "sports*"));
    assert!(!window_title_matches("My Sports", "sports*"));

    assert!(window_title_matches("My Sports", "*sports"));
    assert!(!window_title_matches("Sports Illustrated", "*sports"));

    assert!(window_title_matches("Sports", "sports"));
    assert!(window_title_matches("My Sports", "sports"));
    assert!(window_title_matches(
        "Lofi Hip Hop - YouTube - Mozilla Firefox",
        "YouTube"
    ));
    assert!(window_title_matches(
        "Lofi Hip Hop - YouTube — Mozilla Firefox",
        "youtube"
    ));
    assert!(!window_title_matches("GitHub - DeepWork", "YouTube"));

    assert!(window_title_matches(
        "Play Steam - Counter-Strike",
        "*steam*strike*"
    ));
    assert!(!window_title_matches(
        "Play Steam - Chess",
        "*steam*strike*"
    ));

    assert!(!window_title_matches("", "*sports*"));
    assert!(!window_title_matches("", "YouTube"));
    assert!(!window_title_matches("Sports", ""));
}

#[test]
fn weakening_reasons_detects_removed_window_titles() {
    let old = validate_config(BlockConfig {
        window_titles: vec!["*Sports*".into(), "*Games*".into()],
        lock: LockKind::Strict,
        ..Default::default()
    })
    .unwrap();

    // Adding a rule or changing case only is not weakening.
    let mut stricter = old.clone();
    stricter.window_titles = vec!["*sports*".into(), "*games*".into(), "*chats*".into()];
    assert!(weakening_reasons(&old, &stricter, false).is_empty());

    // Removing an existing window title rule is weakening.
    let mut weaker = old.clone();
    weaker.window_titles.pop();
    assert_eq!(
        weakening_reasons(&old, &weaker, false),
        vec!["remove window titles"]
    );
}

#[test]
fn linux_sandbox_allow_rule_syntax() {
    assert_eq!(
        parse_linux_allow_rule("/usr/bin/firefox"),
        Some(LinuxAllowRule::Path("/usr/bin/firefox"))
    );
    assert_eq!(
        parse_linux_allow_rule("flatpak:org.mozilla.firefox"),
        Some(LinuxAllowRule::Flatpak("org.mozilla.firefox"))
    );
    assert_eq!(
        parse_linux_allow_rule("flatpak:com.1password.1Password"),
        Some(LinuxAllowRule::Flatpak("com.1password.1Password"))
    );
    assert_eq!(
        parse_linux_allow_rule("snap:obsidian_obsidian"),
        Some(LinuxAllowRule::Snap {
            pkg: "obsidian",
            app: "obsidian",
        })
    );
    assert_eq!(
        parse_linux_allow_rule("snap:libre-office_writer"),
        Some(LinuxAllowRule::Snap {
            pkg: "libre-office",
            app: "writer",
        })
    );

    for bad in [
        "flatpak:",
        "flatpak:firefox",
        "flatpak:org.mozilla",
        "flatpak:1org.mozilla.firefox",
        "flatpak:org..firefox",
        "flatpak:org.mozilla.firefox/extra",
        "flatpak:../etc/passwd",
        "flatpak:org.mozilla.firefox\n",
        "snap:",
        "snap:obsidian",
        "snap:_obsidian",
        "snap:obsidian_",
        "snap:Obsidian_obsidian",
        "snap:-obsidian_obsidian",
        "snap:obsidian-_obsidian",
        "snap:obs--idian_obsidian",
        "snap:123_app",
        "snap:obsidian_../evil",
        "snap:obsidian_app/bin",
        "firefox",
        "cmd:flatpak:org.mozilla.firefox",
    ] {
        assert_eq!(parse_linux_allow_rule(bad), None, "should reject {bad:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_allow_only_accepts_typed_flatpak_and_snap_rules() {
    assert_eq!(
        normalize_app_rule("  flatpak:org.mozilla.firefox  ", AppMode::Allow).unwrap(),
        "flatpak:org.mozilla.firefox"
    );
    assert_eq!(
        normalize_app_rule("snap:obsidian_obsidian", AppMode::Allow).unwrap(),
        "snap:obsidian_obsidian"
    );
    for bad in [
        "flatpak:firefox",
        "flatpak:../etc/passwd",
        "snap:obsidian",
        "snap:UPPER_app",
        "org.mozilla.firefox",
    ] {
        assert!(
            normalize_app_rule(bad, AppMode::Allow).is_err(),
            "AppMode::Allow should reject {bad:?}"
        );
    }

    // On-disk verification for canonical root-owned path still works via verify/resolve_linux_allow_rule.
    let root_bin = std::fs::canonicalize("/bin/sh").unwrap();
    let root_bin_str = root_bin.to_str().unwrap();
    assert!(verify_linux_allow_rule(root_bin_str).is_ok());
    assert_eq!(resolve_linux_allow_rule("/bin/sh").unwrap(), root_bin_str);
    assert!(verify_linux_allow_rule("flatpak:bad").is_err());
    assert!(resolve_linux_allow_rule("snap:bad").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn verify_flatpak_and_snap_trees_on_disk() {
    use super::super::validation::{verify_flatpak_app_under, verify_snap_app_under};
    use std::os::unix::fs::MetadataExt;

    let base = std::env::temp_dir().join(format!(
        "deepwork-sandbox-verify-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let uid = std::fs::metadata(&base).unwrap().uid();
    let wrong_uid = uid.wrapping_add(1);

    // 1. Valid system Flatpak layout under flatpak_root.
    let fp_root = base.join("flatpak");
    let commit = fp_root.join("app/org.mozilla.firefox/x86_64/stable/abcdef123456");
    std::fs::create_dir_all(commit.join("files")).unwrap();
    std::os::unix::fs::symlink(
        "abcdef123456",
        fp_root.join("app/org.mozilla.firefox/x86_64/stable/active"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        "x86_64/stable",
        fp_root.join("app/org.mozilla.firefox/current"),
    )
    .unwrap();

    assert!(verify_flatpak_app_under(&fp_root, "org.mozilla.firefox", uid).is_ok());
    // Wrong owner UID fails.
    assert!(verify_flatpak_app_under(&fp_root, "org.mozilla.firefox", wrong_uid).is_err());
    // Missing app fails.
    assert!(verify_flatpak_app_under(&fp_root, "org.example.Missing", uid).is_err());
    // Symlink escaping outside flatpak_root fails.
    let outside = base.join("outside-app");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(fp_root.join("app/org.evil.Escape/current")).unwrap();
    std::os::unix::fs::symlink(&outside, fp_root.join("app/org.evil.Escape/current/active"))
        .unwrap();
    assert!(verify_flatpak_app_under(&fp_root, "org.evil.Escape", uid).is_err());

    // 2. Valid Snap layout under snap_root.
    let snap_root = base.join("snap");
    let rev = snap_root.join("obsidian/42");
    std::fs::create_dir_all(rev.join("meta")).unwrap();
    std::fs::write(
        rev.join("meta/snap.yaml"),
        "name: obsidian\nversion: 1.0\napps:\n  obsidian:\n    command: bin/obsidian\n  helper:\n    command: bin/helper\n",
    )
    .unwrap();
    std::os::unix::fs::symlink("42", snap_root.join("obsidian/current")).unwrap();

    assert!(verify_snap_app_under(&snap_root, "obsidian", "obsidian", uid).is_ok());
    assert!(verify_snap_app_under(&snap_root, "obsidian", "helper", uid).is_ok());
    // Undefined app in snap.yaml fails.
    assert!(verify_snap_app_under(&snap_root, "obsidian", "nonexistent", uid).is_err());
    // Wrong owner UID fails.
    assert!(verify_snap_app_under(&snap_root, "obsidian", "obsidian", wrong_uid).is_err());
    // Missing package fails.
    assert!(verify_snap_app_under(&snap_root, "missing", "missing", uid).is_err());
    // Symlink escaping outside snap package directory fails.
    std::fs::create_dir_all(snap_root.join("evil")).unwrap();
    std::os::unix::fs::symlink(&outside, snap_root.join("evil/current")).unwrap();
    assert!(verify_snap_app_under(&snap_root, "evil", "evil", uid).is_err());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn pomodoro_long_break_validation_and_anti_weakening() {
    // Clamping upper bounds.
    let clamped = validate_config(BlockConfig {
        break_every: 5_000,
        break_length: 5_000,
        long_break_length: 5_000,
        long_break_every: 5_000,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(clamped.break_every, MAX_POMODORO_MINUTES);
    assert_eq!(clamped.break_length, MAX_POMODORO_MINUTES);
    assert_eq!(clamped.long_break_length, MAX_POMODORO_MINUTES);
    assert_eq!(clamped.long_break_every, MAX_LONG_BREAK_EVERY);

    // Locked block with short breaks only: enabling long breaks is weakening.
    let short_only = BlockConfig {
        websites: vec!["reddit.com".into()],
        break_every: 25,
        break_length: 5,
        ..Default::default()
    };
    let with_long = BlockConfig {
        long_break_length: 15,
        long_break_every: 4,
        ..short_only.clone()
    };
    assert!(weakening_reasons(&short_only, &with_long, false).contains(&"add or lengthen breaks"));

    // Increasing long_break_length is weakening.
    let longer = BlockConfig {
        long_break_length: 20,
        ..with_long.clone()
    };
    assert!(weakening_reasons(&with_long, &longer, false).contains(&"add or lengthen breaks"));

    // Decreasing long_break_every (more frequent long breaks) is weakening.
    let more_often = BlockConfig {
        long_break_every: 3,
        ..with_long.clone()
    };
    assert!(weakening_reasons(&with_long, &more_often, false).contains(&"add or lengthen breaks"));

    // Stricter changes are allowed: shorter long break, rarer long break, or turning long breaks off.
    let shorter_long = BlockConfig {
        long_break_length: 10,
        ..with_long.clone()
    };
    assert!(weakening_reasons(&with_long, &shorter_long, false).is_empty());

    let rarer_long = BlockConfig {
        long_break_every: 6,
        ..with_long.clone()
    };
    assert!(weakening_reasons(&with_long, &rarer_long, false).is_empty());

    assert!(weakening_reasons(&with_long, &short_only, false).is_empty());
}

#[test]
fn website_rule_narrower_conflict_and_overlap_detection() {
    // Narrower path on same host conflicts with bare domain or broader path.
    assert!(website_rule_has_narrower_conflict(
        "youtube.com",
        "youtube.com/shorts"
    ));
    assert!(website_rule_has_narrower_conflict(
        "youtube.com/watch",
        "youtube.com/watch/bad"
    ));
    assert!(website_rule_has_narrower_conflict(
        "youtube.com/watch",
        "youtube.com/watch"
    ));

    // Narrower path on subdomain or parent host conflicts.
    assert!(website_rule_has_narrower_conflict(
        "youtube.com",
        "m.youtube.com/shorts"
    ));
    assert!(website_rule_has_narrower_conflict(
        "m.youtube.com",
        "youtube.com/shorts"
    ));
    assert!(website_rule_has_narrower_conflict(
        "m.youtube.com/watch",
        "youtube.com/watch/bad"
    ));

    // Wildcard narrower or cross-overlapping paths conflict.
    assert!(website_rule_has_narrower_conflict(
        "reddit.com/r/*",
        "reddit.com/r/all/top"
    ));
    assert!(website_rule_has_narrower_conflict(
        "reddit.com/r/all",
        "reddit.com/r/*/top"
    ));

    // Bare-domain or strictly broader path deny is NOT a narrower conflict
    // (intentional parent block for block-mode path exceptions).
    assert!(!website_rule_has_narrower_conflict(
        "youtube.com/@mitocw",
        "youtube.com"
    ));
    assert!(!website_rule_has_narrower_conflict(
        "youtube.com/watch/good",
        "youtube.com/watch"
    ));
    assert!(!website_rule_has_narrower_conflict(
        "youtube.com",
        "youtube.com"
    ));

    // Disjoint paths or unrelated hosts do not conflict.
    assert!(!website_rule_has_narrower_conflict(
        "youtube.com/@mitocw",
        "youtube.com/shorts"
    ));
    assert!(!website_rule_has_narrower_conflict(
        "notyoutube.com",
        "youtube.com/shorts"
    ));
    assert!(!website_rule_has_narrower_conflict(
        "reddit.com/r/*/top",
        "reddit.com/u/*/top"
    ));

    // General overlap covers both directions (bare vs path, subdomain vs parent, wildcards).
    assert!(website_rule_overlaps("youtube.com", "m.youtube.com/shorts"));
    assert!(website_rule_overlaps("youtube.com/watch", "m.youtube.com"));
    assert!(website_rule_overlaps(
        "youtube.com/watch",
        "m.youtube.com/watch/bad"
    ));
    assert!(website_rule_overlaps(
        "reddit.com/r/all",
        "reddit.com/r/*/top"
    ));
    assert!(!website_rule_overlaps(
        "youtube.com/@mitocw",
        "m.youtube.com/shorts"
    ));
    assert!(!website_rule_overlaps("example.com", "notexample.com"));
}

#[test]
fn legacy_block_config_and_settings_json_deserialize_without_block_page_fields() {
    let legacy_block = r#"{"name":"Focus","color":"blue","websites":["reddit.com"]}"#;
    let cfg: BlockConfig = serde_json::from_str(legacy_block).unwrap();
    assert_eq!(cfg.name, "Focus");
    assert!(cfg.block_message.is_empty());
    assert!(cfg.redirect_url.is_empty());

    let legacy_settings = r#"{"block_doh":true,"https_filter":false,"warning_minutes":[5,1]}"#;
    let settings: Settings = serde_json::from_str(legacy_settings).unwrap();
    assert!(settings.block_doh);
    assert!(settings.block_message.is_empty());
    assert!(settings.block_quotes.is_empty());
    assert!(settings.redirect_url.is_empty());
}

#[test]
fn validates_custom_block_messages_quotes_and_redirect_urls() {
    // Valid block config fields normalize cleanly.
    let cfg = validate_config_at(
        BlockConfig {
            block_message: "  Finish the report first!  ".into(),
            redirect_url: "  HTTPS://tasks.example.com/today?view=focus#top  ".into(),
            ..BlockConfig::default()
        },
        1_700_000_000.0,
    )
    .unwrap();
    assert_eq!(cfg.block_message, "Finish the report first!");
    assert_eq!(
        cfg.redirect_url,
        "https://tasks.example.com/today?view=focus#top"
    );

    // Valid global settings normalize, trim, drop blanks, and deduplicate quotes.
    let settings = validate_settings(Settings {
        block_message: "  Stay on track  ".into(),
        block_quotes: vec![
            "  Deep work compounds. ".into(),
            "   ".into(),
            "Deep work compounds.".into(),
            "Protect your attention.".into(),
        ],
        redirect_url: "http://localhost:8080/tasks".into(),
        ..Settings::default()
    })
    .unwrap();
    assert_eq!(settings.block_message, "Stay on track");
    assert_eq!(
        settings.block_quotes,
        vec![
            "Deep work compounds.".to_string(),
            "Protect your attention.".to_string()
        ]
    );
    assert_eq!(settings.redirect_url, "http://localhost:8080/tasks");

    // Host extraction normalizes case, ports, trailing dots, and IPv6.
    assert_eq!(
        redirect_url_host("HTTPS://Tasks.Example.COM.:8443/today").as_deref(),
        Some("tasks.example.com")
    );
    assert_eq!(
        redirect_url_host("http://[::1]:8080/board").as_deref(),
        Some("::1")
    );

    // Invalid redirect URLs fail in both validate_config_at and validate_settings.
    for bad in [
        "javascript:alert(1)",
        "data:text/html,<h1>hi</h1>",
        "ftp://example.com/file",
        "example.com/tasks",
        "https://",
        "https://user:pass@example.com/tasks",
        "https://example.com/has space",
        "https://example.com/\r\nX-Injected: 1",
        "https://example.com:0/tasks",
        "https://example.com:99999/tasks",
        "https://-bad.example.com",
        &format!("https://example.com/{}", "a".repeat(MAX_REDIRECT_URL_CHARS)),
    ] {
        assert!(
            validate_config_at(
                BlockConfig {
                    redirect_url: bad.into(),
                    ..BlockConfig::default()
                },
                1_700_000_000.0,
            )
            .is_err(),
            "validate_config_at should reject {bad:?}"
        );
        assert!(
            validate_settings(Settings {
                redirect_url: bad.into(),
                ..Settings::default()
            })
            .is_err(),
            "validate_settings should reject {bad:?}"
        );
    }

    // Control characters and overly long messages/quotes fail validation.
    assert!(validate_block_message("line1\nline2").is_err());
    assert!(validate_block_message("line1\rline2").is_err());
    assert!(validate_block_message(&"x".repeat(MAX_BLOCK_MESSAGE_CHARS + 1)).is_err());
    assert!(validate_block_quotes(&["bad\tquote".into()]).is_err());
    let too_many_quotes: Vec<String> = (0..=MAX_BLOCK_QUOTES)
        .map(|i| format!("Quote {i}"))
        .collect();
    assert!(validate_block_quotes(&too_many_quotes).is_err());

    // Global block-page edits are treated as weakening so locked/active blocks
    // cannot have their inherited block page or redirect changed.
    let old = Settings::default();
    let new = Settings {
        block_message: "New message".into(),
        block_quotes: vec!["Quote 1".into()],
        redirect_url: "https://tasks.example.com".into(),
        ..Settings::default()
    };
    assert_eq!(
        settings_weakening(&old, &new),
        vec![
            "change the block message",
            "change the block quotes",
            "change the redirect URL",
        ]
    );
    assert_eq!(
        settings_weakening(&new, &old),
        vec![
            "change the block message",
            "change the block quotes",
            "change the redirect URL",
        ]
    );
}

#[test]
fn classify_usage_limit_meterability_covers_rules_and_platforms() {
    use crate::protocol::Capabilities;

    let linux = Capabilities::all("Linux");
    let mut windows = Capabilities::all("Windows");
    windows.https_filter = false;
    windows.usage_limit_websites = false;
    let mut macos = Capabilities::all("macOS");
    macos.apps = false;
    macos.https_filter = false;
    macos.usage_limit_apps = false;
    macos.usage_limit_websites = false;

    // Empty block: zero meterable rules on every platform.
    let empty = BlockConfig::default();
    let m_empty = classify_usage_limit_meterability(&empty, &[], &linux);
    assert!(!m_empty.has_meterable_rules());
    assert!(!m_empty.has_any_rules());
    assert!(m_empty.unsupported_reason("Linux").is_some());
    assert!(m_empty.mixed_notice("Linux").is_none());

    // URL path-only and wildcard-only rules: never meterable.
    let path_only = BlockConfig {
        websites: vec!["youtube.com/shorts".into(), "reddit.com/r/*/top".into()],
        ..Default::default()
    };
    let m_path = classify_usage_limit_meterability(&path_only, &[], &linux);
    assert!(!m_path.has_meterable_rules());
    assert!(m_path.has_path_or_wildcard_rules);
    assert!(!m_path.has_bare_domain_rules);
    let reason = m_path.unsupported_reason("Linux").unwrap();
    assert!(reason.contains("URL path and wildcard"), "{reason}");

    // Window-title-only block: never meterable.
    let title_only = BlockConfig {
        window_titles: vec!["*sports*".into()],
        ..Default::default()
    };
    let m_title = classify_usage_limit_meterability(&title_only, &[], &linux);
    assert!(!m_title.has_meterable_rules());
    assert!(m_title.has_window_title_rules);
    let reason = m_title.unsupported_reason("Linux").unwrap();
    assert!(reason.contains("Window title"), "{reason}");

    // Bare domain + URL path on Linux: meterable & mixed.
    let mixed_web = BlockConfig {
        websites: vec!["reddit.com".into(), "youtube.com/shorts".into()],
        ..Default::default()
    };
    let m_mixed_linux = classify_usage_limit_meterability(&mixed_web, &[], &linux);
    assert!(m_mixed_linux.has_meterable_rules());
    assert!(m_mixed_linux.meters_websites());
    assert!(!m_mixed_linux.meters_apps());
    assert!(m_mixed_linux.is_mixed());
    let notice = m_mixed_linux.mixed_notice("Linux").unwrap();
    assert!(notice.contains("Whole websites count"), "{notice}");
    assert!(notice.contains("URL path and wildcard"), "{notice}");

    // Same mixed web block on Windows: zero meterable rules.
    let m_mixed_win = classify_usage_limit_meterability(&mixed_web, &[], &windows);
    assert!(!m_mixed_win.has_meterable_rules());
    assert!(m_mixed_win.unsupported_reason("Windows").is_some());

    // Mixed app + bare domain on Windows: app is metered, website is unmetered.
    let mixed_app_web = BlockConfig {
        apps: vec!["discord".into()],
        websites: vec!["reddit.com".into()],
        ..Default::default()
    };
    let m_win = classify_usage_limit_meterability(&mixed_app_web, &[], &windows);
    assert!(m_win.has_meterable_rules());
    assert!(m_win.meters_apps());
    assert!(!m_win.meters_websites());
    assert!(m_win.is_mixed());
    let notice = m_win.mixed_notice("Windows").unwrap();
    assert!(notice.contains("Apps count"), "{notice}");
    assert!(
        notice.contains("Websites (not metered on Windows)"),
        "{notice}"
    );

    // Same mixed app + bare domain on Linux: both metered, not mixed.
    let m_linux = classify_usage_limit_meterability(&mixed_app_web, &[], &linux);
    assert!(m_linux.has_meterable_rules());
    assert!(m_linux.meters_apps());
    assert!(m_linux.meters_websites());
    assert!(!m_linux.is_mixed());
    assert!(m_linux.mixed_notice("Linux").is_none());

    // macOS: neither apps nor websites are meterable.
    let m_mac = classify_usage_limit_meterability(&mixed_app_web, &[], &macos);
    assert!(!m_mac.has_meterable_rules());
    assert!(
        m_mac
            .unsupported_reason("macOS")
            .unwrap()
            .contains("aren't available on macOS yet")
    );

    // Website exception removing the only bare domain leaves only path rule -> unmeterable.
    let excepted = BlockConfig {
        websites: vec!["reddit.com".into(), "youtube.com/shorts".into()],
        website_exceptions: vec!["reddit.com".into()],
        ..Default::default()
    };
    let m_exc = classify_usage_limit_meterability(&excepted, &[], &linux);
    assert!(!m_exc.has_bare_domain_rules);
    assert!(m_exc.has_path_or_wildcard_rules);
    assert!(!m_exc.has_meterable_rules());

    // Custom list containing only path rules vs bare domains.
    let custom_path = CustomList {
        id: "custom-paths".into(),
        name: "Paths".into(),
        websites: vec!["youtube.com/shorts".into()],
        source_url: None,
        last_refreshed: None,
    };
    let custom_bare = CustomList {
        id: "custom-bare".into(),
        name: "Bare".into(),
        websites: vec!["example.com".into()],
        source_url: None,
        last_refreshed: None,
    };
    let path_list_cfg = BlockConfig {
        lists: vec!["custom-paths".into()],
        ..Default::default()
    };
    assert!(
        !classify_usage_limit_meterability(&path_list_cfg, &[custom_path], &linux)
            .has_meterable_rules()
    );
    let bare_list_cfg = BlockConfig {
        lists: vec!["custom-bare".into()],
        ..Default::default()
    };
    assert!(
        classify_usage_limit_meterability(&bare_list_cfg, &[custom_bare], &linux)
            .has_meterable_rules()
    );
}

#[test]
fn unsupported_reason_covers_all_flag_combinations() {
    // Meterable rules return None regardless of unmetered rules.
    let meterable = UsageLimitMeterability {
        platform_supports_apps: true,
        platform_supports_websites: true,
        has_app_rules: true,
        has_bare_domain_rules: false,
        has_path_or_wildcard_rules: true,
        has_url_pattern_rules: false,
        has_window_title_rules: true,
    };
    assert_eq!(meterable.unsupported_reason("Linux"), None);

    // Unsupported platform (neither apps nor websites supported).
    let no_platform = UsageLimitMeterability {
        platform_supports_apps: false,
        platform_supports_websites: false,
        has_app_rules: true,
        has_bare_domain_rules: true,
        has_path_or_wildcard_rules: false,
        has_url_pattern_rules: false,
        has_window_title_rules: false,
    };
    assert_eq!(
        no_platform.unsupported_reason("macOS").as_deref(),
        Some("Automatic daily usage limits aren't available on macOS yet.")
    );

    // Empty block across all supported platform shapes.
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: true,
            ..Default::default()
        }
        .unsupported_reason("Linux")
        .as_deref(),
        Some(
            "Add at least an app or a whole website (like reddit.com) before turning on a daily usage limit."
        )
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: false,
            ..Default::default()
        }
        .unsupported_reason("Windows")
        .as_deref(),
        Some("Add at least an app before turning on a daily usage limit.")
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: false,
            platform_supports_websites: true,
            ..Default::default()
        }
        .unsupported_reason("BSD")
        .as_deref(),
        Some(
            "Add at least a whole website (like reddit.com) before turning on a daily usage limit."
        )
    );

    // Single-cause platform gaps.
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: false,
            has_bare_domain_rules: true,
            ..Default::default()
        }
        .unsupported_reason("Windows")
        .as_deref(),
        Some(
            "Automatic website usage limits aren't available on Windows yet. Add an app to turn on a daily usage limit."
        )
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: false,
            platform_supports_websites: true,
            has_app_rules: true,
            ..Default::default()
        }
        .unsupported_reason("BSD")
        .as_deref(),
        Some(
            "Automatic app usage limits aren't available on BSD yet. Add a whole website (like reddit.com) to turn on a daily usage limit."
        )
    );

    // Path/wildcard and window-title combinations on full-support platform.
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: true,
            has_path_or_wildcard_rules: true,
            ..Default::default()
        }
        .unsupported_reason("Linux")
        .as_deref(),
        Some(
            "URL path and wildcard rules don't support usage metering. Add an app or a whole website (like reddit.com) to turn on a daily usage limit."
        )
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: true,
            has_window_title_rules: true,
            ..Default::default()
        }
        .unsupported_reason("Linux")
        .as_deref(),
        Some(
            "Window title rules don't support usage metering. Add an app or a whole website (like reddit.com) to turn on a daily usage limit."
        )
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: true,
            has_path_or_wildcard_rules: true,
            has_window_title_rules: true,
            ..Default::default()
        }
        .unsupported_reason("Linux")
        .as_deref(),
        Some(
            "URL path, wildcard, and window title rules don't support usage metering. Add an app or a whole website (like reddit.com) to turn on a daily usage limit."
        )
    );

    // Unmetered websites combined with path/wildcard and/or window title rules.
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: false,
            has_bare_domain_rules: true,
            has_path_or_wildcard_rules: true,
            ..Default::default()
        }
        .unsupported_reason("Windows")
        .as_deref(),
        Some(
            "URL path and wildcard rules don't support usage metering. Website usage metering isn't available on Windows yet. Add an app to turn on a daily usage limit."
        )
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: false,
            has_bare_domain_rules: true,
            has_window_title_rules: true,
            ..Default::default()
        }
        .unsupported_reason("Windows")
        .as_deref(),
        Some(
            "Window title rules don't support usage metering. Website usage metering isn't available on Windows yet. Add an app to turn on a daily usage limit."
        )
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: true,
            platform_supports_websites: false,
            has_bare_domain_rules: true,
            has_path_or_wildcard_rules: true,
            has_window_title_rules: true,
            ..Default::default()
        }
        .unsupported_reason("Windows")
        .as_deref(),
        Some(
            "URL path, wildcard, and window title rules don't support usage metering. Website usage metering isn't available on Windows yet. Add an app to turn on a daily usage limit."
        )
    );

    // Unmetered apps combined with path/wildcard and/or window title rules.
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: false,
            platform_supports_websites: true,
            has_app_rules: true,
            has_path_or_wildcard_rules: true,
            ..Default::default()
        }
        .unsupported_reason("BSD")
        .as_deref(),
        Some(
            "URL path and wildcard rules don't support usage metering. App usage metering isn't available on BSD yet. Add a whole website (like reddit.com) to turn on a daily usage limit."
        )
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: false,
            platform_supports_websites: true,
            has_app_rules: true,
            has_window_title_rules: true,
            ..Default::default()
        }
        .unsupported_reason("BSD")
        .as_deref(),
        Some(
            "Window title rules don't support usage metering. App usage metering isn't available on BSD yet. Add a whole website (like reddit.com) to turn on a daily usage limit."
        )
    );
    assert_eq!(
        UsageLimitMeterability {
            platform_supports_apps: false,
            platform_supports_websites: true,
            has_app_rules: true,
            has_path_or_wildcard_rules: true,
            has_window_title_rules: true,
            ..Default::default()
        }
        .unsupported_reason("BSD")
        .as_deref(),
        Some(
            "URL path, wildcard, and window title rules don't support usage metering. App usage metering isn't available on BSD yet. Add a whole website (like reddit.com) to turn on a daily usage limit."
        )
    );
}

#[test]
fn usage_limit_hardcore_list_is_immune_to_website_exceptions() {
    use crate::protocol::Capabilities;

    let mut web_only = Capabilities::all("Linux");
    web_only.apps = false;
    web_only.usage_limit_apps = false;

    let hardcore_list = crate::lists::get(HARDCORE_LIST).expect("HARDCORE_LIST exists");
    let all_hardcore_exceptions: Vec<String> = hardcore_list
        .websites
        .iter()
        .map(|w| (*w).to_string())
        .collect();
    assert!(!all_hardcore_exceptions.is_empty());

    // Hardcore block: HARDCORE_LIST entries ignore website_exceptions.
    let hardcore_cfg = BlockConfig {
        lock: LockKind::Hardcore,
        website_exceptions: all_hardcore_exceptions.clone(),
        ..Default::default()
    };
    let m_hardcore = classify_usage_limit_meterability(&hardcore_cfg, &[], &web_only);
    assert!(m_hardcore.has_bare_domain_rules);
    assert!(m_hardcore.has_meterable_rules());

    let effective_hardcore = hardcore_cfg.effective_websites_with(&[]);
    for &site in hardcore_list.websites {
        assert!(
            effective_hardcore.contains(site),
            "hardcore block must keep {site} despite website_exceptions"
        );
    }

    // Non-hardcore block explicitly including HARDCORE_LIST: website_exceptions DO apply.
    let non_hardcore_cfg = BlockConfig {
        lock: LockKind::Random,
        lists: vec![HARDCORE_LIST.into()],
        website_exceptions: all_hardcore_exceptions,
        ..Default::default()
    };
    let m_non_hardcore = classify_usage_limit_meterability(&non_hardcore_cfg, &[], &web_only);
    assert!(!m_non_hardcore.has_bare_domain_rules);
    assert!(!m_non_hardcore.has_meterable_rules());
    assert!(non_hardcore_cfg.effective_websites_with(&[]).is_empty());
}

#[test]
fn try_visit_effective_websites_tagged_short_circuits_and_tags_sources() {
    use std::ops::ControlFlow;

    use crate::protocol::Capabilities;

    let custom = CustomList {
        id: "custom-mixed".into(),
        name: "Mixed".into(),
        websites: vec!["example.org".into(), "example.org/feed".into()],
        source_url: None,
        last_refreshed: None,
    };
    let cfg = BlockConfig {
        websites: vec![
            "reddit.com".into(),
            "youtube.com/shorts".into(),
            "excluded.com".into(),
            "news.ycombinator.com".into(),
        ],
        website_exceptions: vec!["excluded.com".into()],
        lists: vec!["custom-mixed".into()],
        ..Default::default()
    };

    // Short-circuit after seeing one bare domain and one path rule.
    let mut visited = 0usize;
    let mut saw_bare = false;
    let mut saw_path = false;
    let flow = cfg.try_visit_effective_websites_tagged(std::slice::from_ref(&custom), |site, _| {
        visited += 1;
        if is_bare_domain_rule(site) {
            saw_bare = true;
        } else {
            saw_path = true;
        }
        if saw_bare && saw_path {
            ControlFlow::Break(visited)
        } else {
            ControlFlow::Continue(())
        }
    });
    assert_eq!(flow, ControlFlow::Break(2));

    // Full visit tags own websites as `true` and custom list websites as `false`,
    // while omitting excluded entries.
    let mut tagged = Vec::new();
    cfg.visit_effective_websites_tagged(std::slice::from_ref(&custom), |site, is_user| {
        tagged.push((site.to_string(), is_user));
    });
    assert_eq!(
        tagged,
        vec![
            ("reddit.com".to_string(), true),
            ("youtube.com/shorts".to_string(), true),
            ("news.ycombinator.com".to_string(), true),
            ("example.org".to_string(), false),
            ("example.org/feed".to_string(), false),
        ]
    );

    // Classification picks up both flags via short-circuiting visitor.
    let linux = Capabilities::all("Linux");
    let m = classify_usage_limit_meterability(&cfg, &[custom], &linux);
    assert!(m.has_bare_domain_rules);
    assert!(m.has_path_or_wildcard_rules);
    assert!(m.is_mixed());
}

#[test]
fn url_pattern_validation_accepts_safe_patterns_and_rejects_redos() {
    assert_eq!(
        normalize_url_pattern_rule("  /reddit\\.com\\/r\\/news/  ").unwrap(),
        r"/reddit\.com\/r\/news/"
    );
    assert_eq!(
        normalize_url_pattern_rule("  *Gambling*  ").unwrap(),
        "*gambling*"
    );
    assert_eq!(
        normalize_url_pattern_rule("news*.com").unwrap(),
        "news*.com"
    );
    assert_eq!(
        normalize_regex_pattern("youtube\\.com/watch\\?v=abc").unwrap(),
        "/youtube\\.com/watch\\?v=abc/"
    );

    // ReDoS, unsupported RE2 constructs, and malformed patterns must be rejected.
    for bad in [
        "",
        "   ",
        "//",
        "*",
        "***",
        "example.com",     // bare domain belongs in websites, not url_patterns
        "/(a+)+/",         // nested quantifier
        "/(a*)*/",         // nested quantifier
        "/(a|aa)+/",       // overlapping alternation inside repeat
        "/(a?)+/",         // nullable quantified atom
        "/(?=foo)bar/",    // lookahead
        "/(?<!foo)bar/",   // lookbehind
        "/(foo)\\1/",      // backreference
        "/[unterminated/", // unclosed char class
        "/(unterminated/", // unclosed group
        "/a{100}/",        // excessive repetition bound
        "/foo\nbar/",      // control char
    ] {
        assert!(
            normalize_url_pattern_rule(bad).is_err(),
            "expected url_pattern rejection for {bad:?}"
        );
    }

    let too_long = format!("/{}/", "a".repeat(MAX_URL_PATTERN_LEN));
    assert!(normalize_url_pattern_rule(&too_long).is_err());

    let too_many = BlockConfig {
        url_patterns: (0..=MAX_URL_PATTERNS)
            .map(|i| format!("*keyword{i}*"))
            .collect(),
        ..Default::default()
    };
    assert!(validate_config(too_many).is_err());
}

#[test]
fn periodic_usage_limit_validation_weakening_and_legacy_deserialization() {
    // Legacy JSON without usage_limit_period_minutes / url_patterns deserializes cleanly.
    let legacy_json = r#"{"name":"Legacy","websites":["reddit.com"],"usage_limit_enabled":true,"usage_limit_minutes":30}"#;
    let legacy: BlockConfig = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(
        legacy.usage_limit_period_minutes,
        DEFAULT_USAGE_LIMIT_PERIOD_MINUTES
    );
    assert!(legacy.url_patterns.is_empty());
    assert!(legacy.url_pattern_exceptions.is_empty());

    // Zero period defaults to 1440; minutes are clamped to period.
    let validated = validate_config(BlockConfig {
        name: "Hourly".into(),
        websites: vec!["reddit.com".into()],
        usage_limit_enabled: true,
        usage_limit_minutes: 90,
        usage_limit_period_minutes: 60,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(validated.usage_limit_period_minutes, 60);
    assert_eq!(validated.usage_limit_minutes, 60);

    // Weakening checks: shortening period, removing url_patterns, or adding url_pattern_exceptions.
    let old = validate_config(BlockConfig {
        name: "Strict".into(),
        websites: vec!["reddit.com".into()],
        url_patterns: vec!["*gambling*".into(), "/news\\.example\\.com/".into()],
        url_pattern_exceptions: vec!["*allowed*".into()],
        usage_limit_enabled: true,
        usage_limit_minutes: 10,
        usage_limit_period_minutes: 120,
        lock: LockKind::Strict,
        ..Default::default()
    })
    .unwrap();

    // Shortening period from 120m to 60m resets quota faster -> weakening.
    let mut shorter_period = old.clone();
    shorter_period.usage_limit_period_minutes = 60;
    assert_eq!(
        weakening_reasons(&old, &shorter_period, false),
        vec!["shorten the usage limit reset period"]
    );

    // Lengthening period from 120m to 240m -> stricter (allowed).
    let mut longer_period = old.clone();
    longer_period.usage_limit_period_minutes = 240;
    assert!(weakening_reasons(&old, &longer_period, false).is_empty());

    // Removing a url_pattern -> weakening.
    let mut removed_pat = old.clone();
    removed_pat.url_patterns.pop();
    assert_eq!(
        weakening_reasons(&old, &removed_pat, false),
        vec!["remove URL patterns"]
    );

    // Adding a url_pattern_exception -> weakening.
    let mut added_exc = old.clone();
    added_exc
        .url_pattern_exceptions
        .push("*another-allow*".into());
    assert_eq!(
        weakening_reasons(&old, &added_exc, false),
        vec!["add URL pattern exceptions"]
    );

    // Adding a url_pattern and removing a url_pattern_exception -> stricter.
    let mut stricter = old.clone();
    stricter.url_patterns.push("*betting*".into());
    stricter.url_pattern_exceptions.clear();
    assert!(weakening_reasons(&old, &stricter, false).is_empty());

    // Meterability classifies url_patterns as non-meterable extension rules.
    let linux = crate::protocol::Capabilities::all("Linux");
    let pattern_only = BlockConfig {
        url_patterns: vec!["*gambling*".into()],
        ..Default::default()
    };
    let m = classify_usage_limit_meterability(&pattern_only, &[], &linux);
    assert!(m.has_url_pattern_rules);
    assert!(!m.has_meterable_rules());
    assert!(
        m.unsupported_reason(&linux.os)
            .unwrap()
            .contains("browser extension")
    );
}

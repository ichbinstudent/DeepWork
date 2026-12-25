use super::*;

#[test]
fn firefox_merge_preserves_existing() {
    let orig = json!({"policies": {"DisableTelemetry": true, "WebsiteFilter": {"Block": ["*://bad.example/*"]}}});
    let d = ["reddit.com".to_string()];
    let merged = firefox_policy(&orig, &orig, &d, None, &[]);
    assert_eq!(
        merged.pointer("/policies/DisableTelemetry"),
        Some(&json!(true))
    );
    let block = merged
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(block.len(), 3);
    assert_eq!(
        merged.pointer("/policies/DNSOverHTTPS/Enabled"),
        Some(&json!(false))
    );
    // Nothing blocked: the original, encrypted DNS included.
    assert_eq!(firefox_policy(&merged, &orig, &[], None, &[]), orig);
    let own_doh = json!({"policies": {"DNSOverHTTPS": {"Enabled": true}}});
    assert_eq!(firefox_policy(&own_doh, &own_doh, &[], None, &[]), own_doh);
}

/// Firefox's file is the user's again as soon as nothing is blocked.
#[test]
fn firefox_policies_are_restored_when_idle() {
    let root = std::env::temp_dir().join(format!("dw-firefox-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let p = Policies::new(
        Layout {
            chromium: &[],
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        root.join("state"),
        true,
    );
    fs::create_dir_all(&p.state_dir).unwrap();
    let file = root.join("etc/firefox/policies/policies.json");
    p.apply(&[], None, &[]).unwrap();
    assert!(!file.exists(), "nothing written while idle");
    p.apply(&["reddit.com".to_string()], None, &[]).unwrap();
    assert!(fs::read_to_string(&file).unwrap().contains("DNSOverHTTPS"));
    p.apply(&[], None, &[]).unwrap();
    assert!(!file.exists(), "no file before, none after");

    let mine = r#"{"policies": {"DisableTelemetry": true}}"#;
    fs::write(&file, mine).unwrap();
    p.apply(&["reddit.com".to_string()], None, &[]).unwrap();
    p.apply(&[], None, &[]).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), mine);

    // Policies that someone changes during a block are kept: while it runs
    // (here when its websites change) and when it ends.
    let read = || serde_json::from_str::<Value>(&fs::read_to_string(&file).unwrap()).unwrap();
    p.apply(&["reddit.com".to_string()], None, &[]).unwrap();
    let mut changed = read();
    changed["policies"]["DisableTelemetry"] = json!(false);
    changed["policies"]["BlockAboutConfig"] = json!(true);
    fs::write(&file, changed.to_string()).unwrap();
    p.apply(
        &["reddit.com".to_string(), "youtube.com".to_string()],
        None,
        &[],
    )
    .unwrap();
    let during = read();
    assert_eq!(during["policies"]["BlockAboutConfig"], json!(true));
    assert_eq!(during["policies"]["DisableTelemetry"], json!(false));
    assert_eq!(
        during["policies"]["WebsiteFilter"]["Block"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    p.apply(&[], None, &[]).unwrap();
    assert_eq!(
        read(),
        json!({"policies": {"DisableTelemetry": false, "BlockAboutConfig": true}})
    );

    // A file that isn't JSON (someone is editing it) is left alone.
    p.apply(&["reddit.com".to_string()], None, &[]).unwrap();
    fs::write(&file, "{ not json").unwrap();
    assert!(p.apply(&["youtube.com".to_string()], None, &[]).is_err());
    p.apply(&[], None, &[]).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");
    // Once it's valid again, our settings come out.
    fs::write(&file, mine).unwrap();
    p.apply(&[], None, &[]).unwrap();
    assert_eq!(read(), json!({"policies": {"DisableTelemetry": true}}));
    let _ = fs::remove_dir_all(&root);
}

/// Without a file before, the file of policies added during a block stays.
#[test]
fn firefox_keeps_a_file_others_filled() {
    let current = json!({"policies": {
        "DNSOverHTTPS": {"Enabled": false, "Locked": true},
        "WebsiteFilter": {"Block": ["*://reddit.com/*"]},
        "DisableTelemetry": true,
    }});
    assert_eq!(
        firefox_policy(&current, &Value::Null, &[], None, &[]),
        json!({"policies": {"DisableTelemetry": true}})
    );
}

#[test]
fn chromium_keeps_the_first_domains() {
    let mut d = vec!["reddit.com".to_string()];
    d.extend((0..CHROMIUM_MAX_ENTRIES).map(|i| format!("a{i:04}.example")));
    let list = chromium_policy(&d, None, &[])["URLBlocklist"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(list.len(), CHROMIUM_MAX_ENTRIES);
    assert!(list.contains(&json!("reddit.com")));
    assert!(!list.contains(&json!("a0999.example")));
}

#[test]
fn sandbox_paths_stay_inside() {
    let p = Policies::new(
        Layout {
            chromium: &[],
            chromium_store: None,
            firefox: None,
        },
        "/sb".into(),
        "/sb/state".into(),
        true,
    );
    assert_eq!(
        p.path("/etc/firefox/p.json"),
        PathBuf::from("/sb/etc/firefox/p.json")
    );
    assert_eq!(
        p.path(r"C:\Program Files\Mozilla Firefox\distribution\policies.json"),
        PathBuf::from(r"/sb/Program Files\Mozilla Firefox\distribution\policies.json")
    );
}

#[test]
fn firefox_from_nothing() {
    let merged = firefox_policy(&Value::Null, &Value::Null, &[], None, &[]);
    assert!(merged.pointer("/policies/WebsiteFilter").is_none());
    assert!(merged.pointer("/policies/DNSOverHTTPS").is_none());
}

const TEST_CHROMIUM: &[ChromiumFlavor] = &[
    ChromiumFlavor {
        name: "Chrome",
        dir: "/etc/opt/chrome/policies/managed",
        markers: &[],
    },
    ChromiumFlavor {
        name: "Chromium",
        dir: "/etc/chromium/policies/managed",
        markers: &[],
    },
];

fn stamp(path: &Path) -> FileStamp {
    file_stamp(path).expect("file should exist")
}

#[test]
fn noop_apply_skips_rewrites_and_detects_firefox_external_edits() {
    let root = std::env::temp_dir().join(format!("dw-browser-cache-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir).unwrap();

    let p = Policies::new(
        Layout {
            chromium: TEST_CHROMIUM,
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        state_dir.clone(),
        true,
    );

    let chrome_file = root
        .join("etc/opt/chrome/policies/managed")
        .join(POLICY_FILE);
    let chromium_file = root.join("etc/chromium/policies/managed").join(POLICY_FILE);
    let firefox_file = root.join("etc/firefox/policies/policies.json");

    let mut domains: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 5)
        .map(|i| format!("site{i:04}.example"))
        .collect();
    p.apply(&domains, None, &[]).unwrap();

    let chrome_stamp = stamp(&chrome_file);
    let chromium_stamp = stamp(&chromium_file);
    let firefox_stamp = stamp(&firefox_file);

    // No-op apply must not rewrite any Chromium or Firefox file.
    std::thread::sleep(std::time::Duration::from_millis(20));
    p.apply(&domains, None, &[]).unwrap();
    assert_eq!(stamp(&chrome_file), chrome_stamp);
    assert_eq!(stamp(&chromium_file), chromium_stamp);
    assert_eq!(stamp(&firefox_file), firefox_stamp);

    // Changing only domains beyond CHROMIUM_MAX_ENTRIES / FIREFOX_MAX_ENTRIES
    // skips both Chromium and Firefox rewrites.
    domains[CHROMIUM_MAX_ENTRIES + 4] = "extra-new.example".into();
    p.apply(&domains, None, &[]).unwrap();
    assert_eq!(stamp(&chrome_file), chrome_stamp);
    assert_eq!(stamp(&chromium_file), chromium_stamp);
    assert_eq!(stamp(&firefox_file), firefox_stamp);

    // Cold cache with identical Chromium bytes still skips write_atomic.
    let p_cold = Policies::new(
        Layout {
            chromium: TEST_CHROMIUM,
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        state_dir.clone(),
        true,
    );
    std::thread::sleep(std::time::Duration::from_millis(20));
    p_cold.apply(&domains, None, &[]).unwrap();
    assert_eq!(stamp(&chrome_file), chrome_stamp);
    assert_eq!(stamp(&chromium_file), chromium_stamp);

    // External administrator edit to Firefox policies.json is detected even when
    // domains do not change, preserving third-party keys and re-enforcing ours.
    let mut external: Value =
        serde_json::from_str(&fs::read_to_string(&firefox_file).unwrap()).unwrap();
    external["policies"]["BlockAboutConfig"] = json!(true);
    external["policies"]
        .as_object_mut()
        .unwrap()
        .remove("DNSOverHTTPS");
    fs::write(&firefox_file, external.to_string()).unwrap();

    p.apply(&domains, None, &[]).unwrap();
    let merged: Value = serde_json::from_str(&fs::read_to_string(&firefox_file).unwrap()).unwrap();
    assert_eq!(merged["policies"]["BlockAboutConfig"], json!(true));
    assert_eq!(merged["policies"]["DNSOverHTTPS"]["Enabled"], json!(false));

    // Restore preserves the third-party setting and removes ours.
    p.apply(&[], None, &[]).unwrap();
    let restored: Value =
        serde_json::from_str(&fs::read_to_string(&firefox_file).unwrap()).unwrap();
    assert_eq!(restored, json!({"policies": {"BlockAboutConfig": true}}));
    assert!(!chrome_file.exists());
    assert!(!chromium_file.exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn firefox_keeps_the_first_domains() {
    let orig = json!({"policies": {"WebsiteFilter": {"Block": ["*://existing.example/*"]}}});
    let mut d = vec!["reddit.com".to_string()];
    d.extend((0..FIREFOX_MAX_ENTRIES).map(|i| format!("a{i:04}.example")));
    let merged = firefox_policy(&orig, &orig, &d, None, &[]);
    let block = merged
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(block.len(), 1 + 2 * FIREFOX_MAX_ENTRIES);
    assert!(block.contains(&json!("*://existing.example/*")));
    assert!(block.contains(&json!("*://reddit.com/*")));
    assert!(block.contains(&json!("*://*.reddit.com/*")));
    assert!(!block.contains(&json!("*://a0999.example/*")));
    assert!(!block.contains(&json!("*://*.a0999.example/*")));
}

struct RecordingStore {
    calls: std::sync::Arc<std::sync::Mutex<Vec<Vec<String>>>>,
    fail: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl PolicyStore for RecordingStore {
    fn apply(
        &self,
        domains: &[String],
        _allowed: Option<&[String]>,
        _exceptions: &[String],
    ) -> std::io::Result<()> {
        self.calls.lock().unwrap().push(domains.to_vec());
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(std::io::Error::other("injected store error"));
        }
        Ok(())
    }
}

#[test]
fn apply_isolates_errors_across_targets_and_retries_only_failed_target() {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    let root = std::env::temp_dir().join(format!("dw-browser-isolate-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir).unwrap();

    // Block Chromium flavor 0 by placing a regular file where its directory goes.
    let chrome_dir = root.join("etc/opt/chrome/policies/managed");
    fs::create_dir_all(chrome_dir.parent().unwrap()).unwrap();
    fs::write(&chrome_dir, "not a directory").unwrap();

    let store_calls = Arc::new(Mutex::new(Vec::new()));
    let store_fail = Arc::new(AtomicBool::new(false));
    let p = Policies::new(
        Layout {
            chromium: TEST_CHROMIUM,
            chromium_store: Some(Box::new(RecordingStore {
                calls: Arc::clone(&store_calls),
                fail: Arc::clone(&store_fail),
            })),
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        state_dir.clone(),
        true,
    );

    let chrome_file = chrome_dir.join(POLICY_FILE);
    let chromium_file = root.join("etc/chromium/policies/managed").join(POLICY_FILE);
    let firefox_file = root.join("etc/firefox/policies/policies.json");

    let domains = vec!["reddit.com".to_string()];
    let err = p.apply(&domains, None, &[]).unwrap_err();
    assert!(
        err.to_string().contains("chrome"),
        "expected chrome failure in error: {err}"
    );
    // Remaining targets must still have been updated.
    assert!(
        chromium_file.exists(),
        "chromium flavor 1 should be written"
    );
    assert!(firefox_file.exists(), "firefox policy should be written");
    assert_eq!(
        store_calls.lock().unwrap().as_slice(),
        std::slice::from_ref(&domains)
    );

    let chromium_stamp = stamp(&chromium_file);
    let firefox_stamp = stamp(&firefox_file);

    // Fix flavor 0 and retry: flavor 0 succeeds, already-synced targets are untouched.
    fs::remove_file(&chrome_dir).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    p.apply(&domains, None, &[]).unwrap();
    assert!(
        chrome_file.exists(),
        "chrome flavor 0 should recover on retry"
    );
    assert_eq!(stamp(&chromium_file), chromium_stamp);
    assert_eq!(stamp(&firefox_file), firefox_stamp);

    // A Firefox error does not prevent Chromium or chromium_store from updating.
    fs::write(&firefox_file, "{ invalid json").unwrap();
    let updated = vec!["youtube.com".to_string()];
    let err = p.apply(&updated, None, &[]).unwrap_err();
    assert!(err.to_string().contains("firefox"));
    assert!(
        fs::read_to_string(&chrome_file)
            .unwrap()
            .contains("youtube.com")
    );
    assert!(
        fs::read_to_string(&chromium_file)
            .unwrap()
            .contains("youtube.com")
    );
    assert_eq!(store_calls.lock().unwrap().last(), Some(&updated));

    // Restore valid Firefox JSON, then verify empty-domain cleanup also isolates errors.
    fs::write(&firefox_file, r#"{"policies": {}}"#).unwrap();
    p.apply(&updated, None, &[]).unwrap();
    // Replace flavor 0 policy file with a non-empty directory so remove_file fails.
    fs::remove_file(&chrome_file).unwrap();
    fs::create_dir_all(&chrome_file).unwrap();
    fs::write(chrome_file.join("keep"), "x").unwrap();

    let err = p.apply(&[], None, &[]).unwrap_err();
    assert!(err.to_string().contains("chrome"));
    assert!(
        !chromium_file.exists(),
        "chromium flavor 1 should be removed"
    );
    assert!(
        !firefox_file.exists(),
        "firefox policy should be restored/removed"
    );
    assert_eq!(store_calls.lock().unwrap().last(), Some(&Vec::new()));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn chromium_and_firefox_allowlist_policy_output() {
    let allowed = vec!["docs.rs".to_string(), "rust-lang.org".to_string()];

    // Chromium allowlist mode blocks all websites and allows listed domains (and subdomains via Chromium's URLAllowlist semantics).
    let chrome = chromium_policy(&[], Some(&allowed), &[]);
    assert_eq!(chrome["URLBlocklist"], json!(["http://*", "https://*"]));
    assert_eq!(
        chrome["URLAllowlist"],
        json!([
            "docs.rs",
            "rust-lang.org",
            "localhost",
            "127.0.0.1",
            "[::1]"
        ])
    );
    assert_eq!(chrome["DnsOverHttpsMode"], json!("off"));

    // An empty allowlist blocks all websites, but not this computer.
    let chrome_empty = chromium_policy(&[], Some(&[]), &[]);
    assert_eq!(
        chrome_empty["URLBlocklist"],
        json!(["http://*", "https://*"])
    );
    assert_eq!(chrome_empty["URLAllowlist"], json!(LOCAL_HOSTS));

    // Firefox allowlist mode blocks all websites and places patterns in Exceptions.
    let orig = json!({"policies": {"WebsiteFilter": {"Block": ["*://admin.example/*"], "Exceptions": ["*://corp.example/*"]}}});
    let ff = firefox_policy(&orig, &orig, &[], Some(&allowed), &[]);
    let block = ff
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    let exceptions = ff
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(block.contains(&json!("*://admin.example/*")));
    assert!(block.contains(&json!("*://*/*")));
    assert!(exceptions.contains(&json!("*://corp.example/*")));
    assert!(exceptions.contains(&json!("*://docs.rs/*")));
    assert!(exceptions.contains(&json!("*://*.docs.rs/*")));
    assert!(exceptions.contains(&json!("*://rust-lang.org/*")));
    assert!(exceptions.contains(&json!("*://*.rust-lang.org/*")));
    for local in ["localhost", "*.localhost", "127.0.0.1", "[::1]"] {
        assert!(exceptions.contains(&json!(format!("*://{local}/*"))));
    }
}

#[test]
fn firefox_allowlist_writes_denied_domains_and_omits_conflicting_wildcards() {
    let orig = json!({"policies": {}});
    let denied = vec![
        "bad.example.com".to_string(),
        "blocked.org".to_string(),
        "deep.sub.work.org".to_string(),
    ];
    let allowed = vec![
        "example.com".to_string(),
        "docs.rs".to_string(),
        "blocked.org".to_string(),
        "child.blocked.org".to_string(),
        "work.org".to_string(),
        "notexample.com".to_string(),
    ];

    let ff = firefox_policy(&orig, &orig, &denied, Some(&allowed), &[]);
    let block = ff
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    let exceptions = ff
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();

    // Block contains all websites plus every denied domain (apex and subdomain wildcard).
    assert!(block.contains(&json!("*://*/*")));
    for d in &denied {
        assert!(block.contains(&json!(format!("*://{d}/*"))));
        assert!(block.contains(&json!(format!("*://*.{d}/*"))));
    }

    // example.com has denied subdomain bad.example.com: keep apex, omit wildcard.
    assert!(exceptions.contains(&json!("*://example.com/*")));
    assert!(!exceptions.contains(&json!("*://*.example.com/*")));

    // work.org has denied nested subdomain deep.sub.work.org: keep apex, omit wildcard.
    assert!(exceptions.contains(&json!("*://work.org/*")));
    assert!(!exceptions.contains(&json!("*://*.work.org/*")));

    // blocked.org and child.blocked.org are denied directly / via parent: omitted completely.
    assert!(!exceptions.contains(&json!("*://blocked.org/*")));
    assert!(!exceptions.contains(&json!("*://*.blocked.org/*")));
    assert!(!exceptions.contains(&json!("*://child.blocked.org/*")));
    assert!(!exceptions.contains(&json!("*://*.child.blocked.org/*")));

    // Unaffected allowed domains (and suffix-only lookalike notexample.com) keep both rules.
    assert!(exceptions.contains(&json!("*://docs.rs/*")));
    assert!(exceptions.contains(&json!("*://*.docs.rs/*")));
    assert!(exceptions.contains(&json!("*://notexample.com/*")));
    assert!(exceptions.contains(&json!("*://*.notexample.com/*")));
}

#[test]
fn cold_cache_chromium_replaces_external_edit_and_untrusted_symlink() {
    let root = std::env::temp_dir().join(format!("dw-browser-cold-replace-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir).unwrap();

    let chrome_dir = root.join("etc/opt/chrome/policies/managed");
    let chromium_dir = root.join("etc/chromium/policies/managed");
    fs::create_dir_all(&chrome_dir).unwrap();
    fs::create_dir_all(&chromium_dir).unwrap();

    let chrome_file = chrome_dir.join(POLICY_FILE);
    let chromium_file = chromium_dir.join(POLICY_FILE);

    let domains = vec!["reddit.com".to_string()];
    let expected = serde_json::to_string_pretty(&chromium_policy(&domains, None, &[])).unwrap();

    // Flavor 1 has an externally edited policy file.
    fs::write(&chromium_file, r#"{"URLBlocklist": []}"#).unwrap();

    // On Unix, flavor 0 is an untrusted symlink (in a non-admin temp directory)
    // pointing to a decoy file that already contains the exact expected bytes.
    #[cfg(unix)]
    let decoy = {
        let decoy = root.join("decoy.json");
        fs::write(&decoy, &expected).unwrap();
        std::os::unix::fs::symlink(&decoy, &chrome_file).unwrap();
        assert!(is_untrusted_symlink(&chrome_file));
        decoy
    };

    let p = Policies::new(
        Layout {
            chromium: TEST_CHROMIUM,
            chromium_store: None,
            firefox: None,
        },
        root.clone(),
        state_dir,
        true,
    );
    p.apply(&domains, None, &[]).unwrap();

    // External edit must be replaced with the expected policy JSON.
    assert_eq!(fs::read_to_string(&chromium_file).unwrap(), expected);
    assert_eq!(fs::read_to_string(&chrome_file).unwrap(), expected);

    // Untrusted symlink must be replaced with a regular file containing the
    // expected policy JSON, leaving the decoy target intact.
    #[cfg(unix)]
    {
        let meta = fs::symlink_metadata(&chrome_file).unwrap();
        assert!(
            !meta.file_type().is_symlink(),
            "untrusted symlink should be replaced with a regular file"
        );
        assert!(meta.file_type().is_file());
        assert_eq!(fs::read_to_string(&decoy).unwrap(), expected);
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn url_path_wildcard_and_path_exception_policies_for_chromium_and_firefox() {
    let blocked = vec![
        "youtube.com/shorts".to_string(),
        "reddit.com/r/*/top".to_string(),
        "youtube.com".to_string(),
    ];
    let exceptions = vec!["youtube.com/@mitocw".to_string()];

    // Chromium writes path/wildcard rules to URLBlocklist and path exceptions to URLAllowlist.
    let chrome = chromium_policy(&blocked, None, &exceptions);
    assert_eq!(
        chrome["URLBlocklist"],
        json!(["reddit.com/r/*/top", "youtube.com", "youtube.com/shorts"])
    );
    assert_eq!(chrome["URLAllowlist"], json!(["youtube.com/@mitocw"]));

    // Firefox translates normalized rules into *://host/path* and *://*.host/path*.
    let orig = json!({"policies": {}});
    let ff = firefox_policy(&orig, &orig, &blocked, None, &exceptions);
    let block = ff
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    let ff_ex = ff
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(block.contains(&json!("*://youtube.com/shorts*")));
    assert!(block.contains(&json!("*://*.youtube.com/shorts*")));
    assert!(block.contains(&json!("*://reddit.com/r/*/top*")));
    assert!(block.contains(&json!("*://*.reddit.com/r/*/top*")));
    assert!(block.contains(&json!("*://youtube.com/*")));
    assert!(block.contains(&json!("*://*.youtube.com/*")));
    assert!(ff_ex.contains(&json!("*://youtube.com/@mitocw*")));
    assert!(ff_ex.contains(&json!("*://*.youtube.com/@mitocw*")));
}

#[test]
fn status_reports_truncation_counts_and_firefox_restart_lifecycle() {
    let root = std::env::temp_dir().join(format!("dw-browser-status-trunc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir).unwrap();

    let p = Policies::new(
        Layout {
            chromium: TEST_CHROMIUM,
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        state_dir,
        true,
    );

    // Idle state: detected browsers are idle, no restart required, no truncations.
    p.apply(&[], None, &[]).unwrap();
    let idle = p.status();
    assert_eq!(idle.browsers.len(), 3);
    assert!(
        idle.browsers
            .iter()
            .all(|b| b.state == BrowserEnforcementState::Idle)
    );
    assert!(!idle.firefox_restart_required);
    assert!(!idle.firefox_skipped_non_admin);
    assert_eq!(idle.chromium_blocked_truncated, 0);
    assert_eq!(idle.chromium_allowed_truncated, 0);
    assert_eq!(idle.firefox_blocked_truncated, 0);
    assert_eq!(idle.firefox_allowed_truncated, 0);
    assert!(idle.error.is_none());

    // Normal blocklist mode exceeding 1,000 domains.
    let blocked: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 12)
        .map(|i| format!("b{i:04}.example"))
        .collect();
    p.apply(&blocked, None, &[]).unwrap();
    let active = p.status();
    assert!(active.firefox_restart_required);
    assert_eq!(active.chromium_blocked_truncated, 12);
    assert_eq!(active.chromium_allowed_truncated, 0);
    assert_eq!(active.firefox_blocked_truncated, 12);
    assert_eq!(active.firefox_allowed_truncated, 0);
    assert_eq!(
        active
            .browsers
            .iter()
            .find(|b| b.name == "Chrome")
            .map(|b| b.state),
        Some(BrowserEnforcementState::Enforcing)
    );
    assert_eq!(
        active
            .browsers
            .iter()
            .find(|b| b.name == "Firefox")
            .map(|b| b.state),
        Some(BrowserEnforcementState::RestartRequired)
    );

    // Subsequent no-op apply while still active preserves firefox_restart_required.
    p.apply(&blocked, None, &[]).unwrap();
    let still_active = p.status();
    assert!(still_active.firefox_restart_required);
    assert_eq!(
        still_active
            .browsers
            .iter()
            .find(|b| b.name == "Firefox")
            .map(|b| b.state),
        Some(BrowserEnforcementState::RestartRequired)
    );

    // Allowlist mode reserves 2 slots of Chromium's URLBlocklist, and 3 of its
    // URLAllowlist.
    let allowed: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 5)
        .map(|i| format!("a{i:04}.example"))
        .collect();
    p.apply(&blocked, Some(&allowed), &[]).unwrap();
    let allow_status = p.status();
    assert_eq!(allow_status.chromium_blocked_truncated, 14);
    assert_eq!(allow_status.chromium_allowed_truncated, 8);
    assert_eq!(allow_status.firefox_blocked_truncated, 12);
    assert_eq!(allow_status.firefox_allowed_truncated, 5);

    // Returning to idle clears firefox_restart_required and truncation counts.
    p.apply(&[], None, &[]).unwrap();
    let restored = p.status();
    assert!(!restored.firefox_restart_required);
    assert_eq!(restored.chromium_blocked_truncated, 0);
    assert_eq!(restored.chromium_allowed_truncated, 0);
    assert_eq!(restored.firefox_blocked_truncated, 0);
    assert_eq!(restored.firefox_allowed_truncated, 0);
    assert!(
        restored
            .browsers
            .iter()
            .all(|b| b.state == BrowserEnforcementState::Idle)
    );

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn status_reports_skipped_non_admin_firefox_directory() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("dw-browser-nonadmin-ff-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let ff_dir = root.join("firefox-dist");
    let state_dir = root.join("state");
    fs::create_dir_all(&ff_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    // Make the directory world-writable so admin_only returns false even when
    // unit tests execute as root (e.g. inside CI containers).
    fs::set_permissions(&ff_dir, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(!crate::admin_only(&ff_dir));

    let policy_path: &'static str = Box::leak(
        ff_dir
            .join("policies.json")
            .to_string_lossy()
            .into_owned()
            .into_boxed_str(),
    );
    let marker_path: &'static str =
        Box::leak(ff_dir.to_string_lossy().into_owned().into_boxed_str());
    let markers: &'static [&'static str] = Box::leak(vec![marker_path].into_boxed_slice());

    let p = Policies::new(
        Layout {
            chromium: &[],
            chromium_store: None,
            firefox: Some((policy_path, markers)),
        },
        PathBuf::from("/"),
        state_dir,
        false,
    );

    // Applying succeeds (skip is non-fatal) and reports firefox_skipped_non_admin.
    p.apply(&["reddit.com".to_string()], None, &[]).unwrap();
    let status = p.status();
    assert!(status.firefox_skipped_non_admin);
    assert!(!status.firefox_restart_required);
    assert!(status.error.is_none());
    assert_eq!(
        status.browsers,
        vec![BrowserEntry {
            name: "Firefox".into(),
            state: BrowserEnforcementState::SkippedNonAdmin,
        }]
    );
    assert!(!Path::new(policy_path).exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn policy_slices_inactive_mode_returns_empty_and_zero_truncations() {
    let exceptions: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 10)
        .map(|i| format!("ex{i:04}.example"))
        .collect();

    let chrome = PolicySlices::for_chromium(&[], None, &exceptions);
    assert_eq!(
        chrome,
        PolicySlices {
            domains: &[],
            allowed: None,
            exceptions: &[],
            blocked_truncated: 0,
            allowed_truncated: 0,
        }
    );

    let firefox = PolicySlices::for_firefox(&[], None, &exceptions);
    assert_eq!(
        firefox,
        PolicySlices {
            domains: &[],
            allowed: None,
            exceptions: &[],
            blocked_truncated: 0,
            allowed_truncated: 0,
        }
    );
}

#[test]
fn policy_slices_at_cap_and_over_cap_in_blocklist_mode() {
    let at_cap_domains: Vec<String> = (0..CHROMIUM_MAX_ENTRIES)
        .map(|i| format!("d{i:04}.example"))
        .collect();
    let at_cap_exceptions: Vec<String> = (0..CHROMIUM_MAX_ENTRIES)
        .map(|i| format!("e{i:04}.example"))
        .collect();

    let chrome_at = PolicySlices::for_chromium(&at_cap_domains, None, &at_cap_exceptions);
    assert_eq!(chrome_at.domains.len(), CHROMIUM_MAX_ENTRIES);
    assert_eq!(chrome_at.allowed, None);
    assert_eq!(chrome_at.exceptions.len(), CHROMIUM_MAX_ENTRIES);
    assert_eq!(chrome_at.blocked_truncated, 0);
    assert_eq!(chrome_at.allowed_truncated, 0);

    let ff_at = PolicySlices::for_firefox(&at_cap_domains, None, &at_cap_exceptions);
    assert_eq!(ff_at.domains.len(), FIREFOX_MAX_ENTRIES);
    assert_eq!(ff_at.allowed, None);
    assert_eq!(ff_at.exceptions.len(), FIREFOX_MAX_ENTRIES);
    assert_eq!(ff_at.blocked_truncated, 0);
    assert_eq!(ff_at.allowed_truncated, 0);

    let over_domains: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 7)
        .map(|i| format!("d{i:04}.example"))
        .collect();
    let over_exceptions: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 3)
        .map(|i| format!("e{i:04}.example"))
        .collect();

    let chrome_over = PolicySlices::for_chromium(&over_domains, None, &over_exceptions);
    assert_eq!(chrome_over.domains, &over_domains[..CHROMIUM_MAX_ENTRIES]);
    assert_eq!(chrome_over.allowed, None);
    assert_eq!(
        chrome_over.exceptions,
        &over_exceptions[..CHROMIUM_MAX_ENTRIES]
    );
    assert_eq!(chrome_over.blocked_truncated, 7);
    assert_eq!(chrome_over.allowed_truncated, 3);

    let ff_over = PolicySlices::for_firefox(&over_domains, None, &over_exceptions);
    assert_eq!(ff_over.domains, &over_domains[..FIREFOX_MAX_ENTRIES]);
    assert_eq!(ff_over.allowed, None);
    assert_eq!(ff_over.exceptions, &over_exceptions[..FIREFOX_MAX_ENTRIES]);
    assert_eq!(ff_over.blocked_truncated, 7);
    assert_eq!(ff_over.allowed_truncated, 3);
}

#[test]
fn policy_slices_allowlist_mode_caps_and_wildcard_reservation() {
    let at_chromium_allow_cap: Vec<String> = (0..CHROMIUM_ALLOW_MODE_CAPS.0)
        .map(|i| format!("d{i:04}.example"))
        .collect();
    let allowed_at_cap: Vec<String> = (0..CHROMIUM_ALLOW_MODE_CAPS.1)
        .map(|i| format!("a{i:04}.example"))
        .collect();
    let ignored_exceptions = vec!["ignored.example".to_string()];

    // At cap in allowlist mode.
    let chrome_at = PolicySlices::for_chromium(
        &at_chromium_allow_cap,
        Some(&allowed_at_cap),
        &ignored_exceptions,
    );
    assert_eq!(chrome_at.domains, at_chromium_allow_cap.as_slice());
    assert_eq!(chrome_at.allowed, Some(allowed_at_cap.as_slice()));
    assert!(chrome_at.exceptions.is_empty());
    assert_eq!(chrome_at.blocked_truncated, 0);
    assert_eq!(chrome_at.allowed_truncated, 0);

    // Over cap in allowlist mode.
    let over_domains: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 4)
        .map(|i| format!("d{i:04}.example"))
        .collect();
    let over_allowed: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 6)
        .map(|i| format!("a{i:04}.example"))
        .collect();

    let chrome_over =
        PolicySlices::for_chromium(&over_domains, Some(&over_allowed), &ignored_exceptions);
    assert_eq!(
        chrome_over.domains,
        &over_domains[..CHROMIUM_ALLOW_MODE_CAPS.0]
    );
    assert_eq!(
        chrome_over.allowed,
        Some(&over_allowed[..CHROMIUM_ALLOW_MODE_CAPS.1])
    );
    assert!(chrome_over.exceptions.is_empty());
    assert_eq!(chrome_over.blocked_truncated, 6);
    assert_eq!(chrome_over.allowed_truncated, 9);

    // Firefox keeps all denied domains in its allowlist cache slice (for conflict
    // filtering) while still reporting WebsiteFilter.Block truncation against FIREFOX_MAX_ENTRIES.
    let ff_over =
        PolicySlices::for_firefox(&over_domains, Some(&over_allowed), &ignored_exceptions);
    assert_eq!(ff_over.domains, over_domains.as_slice());
    assert_eq!(ff_over.allowed, Some(&over_allowed[..FIREFOX_MAX_ENTRIES]));
    assert!(ff_over.exceptions.is_empty());
    assert_eq!(ff_over.blocked_truncated, 4);
    assert_eq!(ff_over.allowed_truncated, 6);

    // Empty allowlist is still active mode (not inactive).
    let chrome_empty_allow = PolicySlices::for_chromium(&[], Some(&[]), &ignored_exceptions);
    assert!(chrome_empty_allow.domains.is_empty());
    assert_eq!(chrome_empty_allow.allowed, Some(&[][..]));
    assert!(chrome_empty_allow.exceptions.is_empty());
    assert_eq!(chrome_empty_allow.blocked_truncated, 0);
    assert_eq!(chrome_empty_allow.allowed_truncated, 0);
}

#[test]
fn firefox_omits_broader_allow_and_exception_when_narrower_path_block_active() {
    let orig = json!({"policies": {}});

    // 1. Allow mode: allowed bare domain `youtube.com` is omitted when `youtube.com/shorts` is denied.
    let denied_allow = vec!["youtube.com/shorts".to_string()];
    let allowed = vec!["youtube.com".to_string(), "docs.rs".to_string()];
    let ff_allow = firefox_policy(&orig, &orig, &denied_allow, Some(&allowed), &[]);
    let allow_ex = ff_allow
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(!allow_ex.contains(&json!("*://youtube.com/*")));
    assert!(!allow_ex.contains(&json!("*://*.youtube.com/*")));
    assert!(allow_ex.contains(&json!("*://docs.rs/*")));
    assert!(allow_ex.contains(&json!("*://*.docs.rs/*")));

    // 2. Block mode: broader path exception `youtube.com/watch` is omitted when
    //    `youtube.com/watch/bad` is denied, while disjoint `youtube.com/@mitocw` stays.
    let denied_block = vec![
        "youtube.com".to_string(),
        "youtube.com/watch/bad".to_string(),
    ];
    let exceptions = vec![
        "youtube.com/watch".to_string(),
        "youtube.com/@mitocw".to_string(),
    ];
    let ff_block = firefox_policy(&orig, &orig, &denied_block, None, &exceptions);
    let block_ex = ff_block
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(!block_ex.contains(&json!("*://youtube.com/watch*")));
    assert!(!block_ex.contains(&json!("*://*.youtube.com/watch*")));
    assert!(block_ex.contains(&json!("*://youtube.com/@mitocw*")));
    assert!(block_ex.contains(&json!("*://*.youtube.com/@mitocw*")));

    // 3. Cross-overlapping wildcard path block `reddit.com/r/*/top` suppresses `reddit.com/r/all`.
    let denied_wc = vec!["reddit.com".to_string(), "reddit.com/r/*/top".to_string()];
    let ex_wc = vec!["reddit.com/r/all".to_string()];
    let ff_wc = firefox_policy(&orig, &orig, &denied_wc, None, &ex_wc);
    let wc_ex = ff_wc
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(!wc_ex.contains(&json!("*://reddit.com/r/all*")));
    assert!(!wc_ex.contains(&json!("*://*.reddit.com/r/all*")));
}

#[test]
fn firefox_subdomain_narrower_path_block_suppresses_only_wildcard_exception() {
    let orig = json!({"policies": {}});

    // Allow mode: `m.youtube.com/shorts` suppresses `*://*.youtube.com/*` but keeps `*://youtube.com/*`.
    let denied = vec!["m.youtube.com/shorts".to_string()];
    let allowed = vec!["youtube.com".to_string()];
    let ff_allow = firefox_policy(&orig, &orig, &denied, Some(&allowed), &[]);
    let allow_ex = ff_allow
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(allow_ex.contains(&json!("*://youtube.com/*")));
    assert!(!allow_ex.contains(&json!("*://*.youtube.com/*")));

    // Block mode: `m.youtube.com/watch/bad` suppresses `*://*.youtube.com/watch*`
    // while keeping `*://youtube.com/watch*`, and leaves disjoint `youtube.com/@mitocw` intact.
    let denied_block = vec![
        "youtube.com".to_string(),
        "m.youtube.com/watch/bad".to_string(),
    ];
    let exceptions = vec![
        "youtube.com/watch".to_string(),
        "youtube.com/@mitocw".to_string(),
    ];
    let ff_block = firefox_policy(&orig, &orig, &denied_block, None, &exceptions);
    let block_ex = ff_block
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(block_ex.contains(&json!("*://youtube.com/watch*")));
    assert!(!block_ex.contains(&json!("*://*.youtube.com/watch*")));
    assert!(block_ex.contains(&json!("*://youtube.com/@mitocw*")));
    assert!(block_ex.contains(&json!("*://*.youtube.com/@mitocw*")));
}

#[test]
fn chromium_retains_broader_exceptions_alongside_narrower_path_blocks() {
    // Allow mode: Chromium emits both the narrower denied path and the broader allowed domain.
    let chrome_allow = chromium_policy(
        &["youtube.com/shorts".to_string()],
        Some(&["youtube.com".to_string()]),
        &[],
    );
    assert_eq!(
        chrome_allow["URLBlocklist"],
        json!(["http://*", "https://*", "youtube.com/shorts"])
    );
    assert_eq!(chrome_allow["URLAllowlist"][0], json!("youtube.com"));

    // Block mode: Chromium emits the broader path exception alongside the narrower path block.
    let chrome_block = chromium_policy(
        &[
            "youtube.com".to_string(),
            "youtube.com/watch/bad".to_string(),
        ],
        None,
        &["youtube.com/watch".to_string()],
    );
    assert_eq!(
        chrome_block["URLBlocklist"],
        json!(["youtube.com", "youtube.com/watch/bad"])
    );
    assert_eq!(chrome_block["URLAllowlist"], json!(["youtube.com/watch"]));
}

#[test]
fn status_reports_firefox_exceptions_suppressed_lifecycle() {
    let root = std::env::temp_dir().join(format!("dw-browser-ff-sup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir).unwrap();

    let p = Policies::new(
        Layout {
            chromium: &[],
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        state_dir,
        true,
    );

    let denied = vec![
        "youtube.com/shorts".to_string(),
        "m.example.com/feed".to_string(),
    ];
    let allowed = vec![
        "youtube.com".to_string(),
        "example.com".to_string(),
        "docs.rs".to_string(),
    ];

    p.apply(&denied, Some(&allowed), &[]).unwrap();
    let active = p.status();
    assert_eq!(active.firefox_exceptions_suppressed, 2);

    // Cached no-op apply preserves the suppressed count.
    p.apply(&denied, Some(&allowed), &[]).unwrap();
    let cached = p.status();
    assert_eq!(cached.firefox_exceptions_suppressed, 2);

    // Returning to idle clears the suppressed count.
    p.apply(&[], None, &[]).unwrap();
    let idle = p.status();
    assert_eq!(idle.firefox_exceptions_suppressed, 0);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn firefox_cache_reloads_backup_when_backup_stamp_changes_on_disk() {
    let root = std::env::temp_dir().join(format!("dw-browser-ff-backup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir).unwrap();

    let p = Policies::new(
        Layout {
            chromium: &[],
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        state_dir.clone(),
        true,
    );

    let ff_file = root.join("etc/firefox/policies/policies.json");
    let backup_file = state_dir.join("firefox-policies.orig.json");

    // First apply creates the backup ("null") and caches its stamp.
    p.apply(&["blocked.example".to_string()], None, &[])
        .unwrap();
    assert!(backup_file.exists());

    // Rewrite the backup file on disk with a pre-existing WebsiteFilter.Block entry
    // so its FileStamp (size / mtime / inode) changes under the cache.
    let updated_backup = r#"{"policies":{"WebsiteFilter":{"Block":["*://corp.example/*"]}}}"#;
    crate::write_atomic(&backup_file, updated_backup.as_bytes(), 0o600).unwrap();

    // Next apply with the same domains must detect the changed backup stamp,
    // reload the backup from disk, and merge its original Block entry.
    p.apply(&["blocked.example".to_string()], None, &[])
        .unwrap();
    let active: Value = serde_json::from_str(&fs::read_to_string(&ff_file).unwrap()).unwrap();
    let block = active
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(block.contains(&json!("*://corp.example/*")));
    assert!(block.contains(&json!("*://blocked.example/*")));

    // Mutate the backup again before restoring to idle; restore_firefox must
    // reload the updated backup text from disk rather than using stale cache.
    let restored_backup = r#"{"policies":{"WebsiteFilter":{"Block":["*://restored.example/*"]}}}"#;
    crate::write_atomic(&backup_file, restored_backup.as_bytes(), 0o600).unwrap();

    p.apply(&[], None, &[]).unwrap();
    assert_eq!(fs::read_to_string(&ff_file).unwrap(), restored_backup);
    assert!(!backup_file.exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn firefox_defers_url_filter_while_keeping_doh_off() {
    let domains = vec!["reddit.com".to_string(), "youtube.com/shorts".to_string()];
    let exceptions = vec!["reddit.com/r/rust".to_string()];

    let orig_ff = json!({
        "policies": {
            "DisableTelemetry": true,
            "WebsiteFilter": {"Block": ["*://corp.example/*"]}
        }
    });
    let active_ff = firefox_policy(&orig_ff, &orig_ff, &domains, None, &exceptions);
    assert!(
        active_ff
            .pointer("/policies/WebsiteFilter/Block")
            .unwrap()
            .as_array()
            .unwrap()
            .contains(&json!("*://reddit.com/*"))
    );

    let deferred_ff =
        firefox_policy_with_options(&active_ff, &orig_ff, &domains, None, &exceptions, true);
    assert_eq!(
        deferred_ff.pointer("/policies/DNSOverHTTPS/Enabled"),
        Some(&json!(false))
    );
    assert_eq!(
        deferred_ff.pointer("/policies/WebsiteFilter"),
        orig_ff.pointer("/policies/WebsiteFilter")
    );
    assert_eq!(
        deferred_ff.pointer("/policies/DisableTelemetry"),
        Some(&json!(true))
    );
}

#[test]
fn policies_apply_with_options_toggles_deferral_and_restores_fallback() {
    let root = std::env::temp_dir().join(format!("dw-defer-toggle-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    static FLAVORS: &[ChromiumFlavor] = &[ChromiumFlavor {
        name: "Chrome",
        dir: "/etc/opt/chrome/policies/managed",
        markers: &[],
    }];
    let p = Policies::new(
        Layout {
            chromium: FLAVORS,
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        root.join("state"),
        true,
    );
    fs::create_dir_all(&p.state_dir).unwrap();
    let chrome_file = root
        .join("etc/opt/chrome/policies/managed")
        .join(POLICY_FILE);
    let ff_file = root.join("etc/firefox/policies/policies.json");
    let domains = vec!["reddit.com".to_string()];

    // Firefox's extension is connected: only Firefox's filter is deferred.
    p.apply_with_options(
        &domains,
        None,
        &[],
        PolicyOptions {
            defer_firefox_url_filter: true,
        },
    )
    .unwrap();
    let chrome_val: Value =
        serde_json::from_str(&fs::read_to_string(&chrome_file).unwrap()).unwrap();
    assert_eq!(chrome_val["DnsOverHttpsMode"], json!("off"));
    assert_eq!(chrome_val["URLBlocklist"], json!(["reddit.com"]));
    let ff_val: Value = serde_json::from_str(&fs::read_to_string(&ff_file).unwrap()).unwrap();
    assert!(ff_val.pointer("/policies/WebsiteFilter/Block").is_none());
    // The extension blocks new sites without a restart.
    assert!(!p.status().firefox_restart_required);

    // The extension disconnects: Firefox's filter is restored.
    p.apply_with_options(&domains, None, &[], PolicyOptions::default())
        .unwrap();
    let ff_val2: Value = serde_json::from_str(&fs::read_to_string(&ff_file).unwrap()).unwrap();
    assert!(ff_val2.pointer("/policies/WebsiteFilter/Block").is_some());
    assert!(p.status().firefox_restart_required);

    let _ = fs::remove_dir_all(&root);
}

fn linear_build_firefox_policy(
    current: &Value,
    original: &Value,
    domains: &[String],
    allowed: Option<&[String]>,
    exceptions: &[String],
) -> (Value, usize) {
    use deepwork_core::model::{
        domain_matches, website_rule_covered_by, website_rule_has_narrower_conflict,
        website_rule_host, website_rule_overlaps,
    };

    let linear_exceptions =
        |candidates: &[String], denied: &[String], skip_denied: bool| -> (Vec<Value>, usize) {
            let mut ex_list: Vec<Value> = original
                .pointer("/policies/WebsiteFilter/Exceptions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut suppressed = 0usize;
            for candidate in candidates
                .iter()
                .take(FIREFOX_MAX_ENTRIES)
                .collect::<BTreeSet<_>>()
            {
                if skip_denied
                    && denied
                        .iter()
                        .any(|blocked| website_rule_covered_by(candidate, blocked))
                {
                    continue;
                }
                let host = website_rule_host(candidate);
                if denied.iter().any(|blocked| {
                    let b_host = website_rule_host(blocked);
                    domain_matches(host, b_host)
                        && website_rule_has_narrower_conflict(candidate, blocked)
                }) {
                    suppressed += 1;
                    continue;
                }
                let (apex, sub) = firefox_patterns(candidate);
                let apex_val = json!(apex);
                if !ex_list.contains(&apex_val) {
                    ex_list.push(apex_val);
                }
                if denied.iter().any(|blocked| {
                    let b_host = website_rule_host(blocked);
                    b_host != host
                        && domain_matches(b_host, host)
                        && website_rule_overlaps(candidate, blocked)
                }) {
                    suppressed += 1;
                } else {
                    let sub_val = json!(sub);
                    if !ex_list.contains(&sub_val) {
                        ex_list.push(sub_val);
                    }
                }
            }
            (ex_list, suppressed)
        };

    let mut root = current.as_object().cloned().unwrap_or_default();
    let mut policies = root
        .get("policies")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    let mut exceptions_suppressed = 0usize;
    if domains.is_empty() && allowed.is_none() {
        for name in ["DNSOverHTTPS", "WebsiteFilter"] {
            match original.pointer(&format!("/policies/{name}")) {
                Some(v) => policies.insert(name.into(), v.clone()),
                None => policies.remove(name),
            };
        }
    } else {
        policies.insert(
            "DNSOverHTTPS".into(),
            json!({ "Enabled": false, "Locked": true }),
        );
        let mut filter = original
            .pointer("/policies/WebsiteFilter")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut block: Vec<Value> = original
            .pointer("/policies/WebsiteFilter/Block")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        match allowed {
            None => {
                for d in domains
                    .iter()
                    .take(FIREFOX_MAX_ENTRIES)
                    .collect::<BTreeSet<_>>()
                {
                    let (apex, sub) = firefox_patterns(d);
                    block.push(json!(apex));
                    block.push(json!(sub));
                }
                if !exceptions.is_empty() {
                    let (ex_list, suppressed) = linear_exceptions(exceptions, domains, false);
                    exceptions_suppressed = suppressed;
                    filter.insert("Exceptions".into(), Value::Array(ex_list));
                }
            }
            Some(allowed_domains) => {
                let all_urls = json!("*://*/*");
                if !block.contains(&all_urls) {
                    block.push(all_urls);
                }
                for d in domains
                    .iter()
                    .take(FIREFOX_MAX_ENTRIES)
                    .collect::<BTreeSet<_>>()
                {
                    let (apex, sub) = firefox_patterns(d);
                    let apex = json!(apex);
                    if !block.contains(&apex) {
                        block.push(apex);
                    }
                    let sub = json!(sub);
                    if !block.contains(&sub) {
                        block.push(sub);
                    }
                }
                let (mut ex_list, suppressed) = linear_exceptions(allowed_domains, domains, true);
                for local in ["localhost", "127.0.0.1", "[::1]", "*.localhost"] {
                    ex_list.push(json!(format!("*://{local}/*")));
                }
                exceptions_suppressed = suppressed;
                filter.insert("Exceptions".into(), Value::Array(ex_list));
            }
        }
        filter.insert("Block".into(), Value::Array(block));
        policies.insert("WebsiteFilter".into(), Value::Object(filter));
    }
    root.insert("policies".into(), Value::Object(policies));
    (Value::Object(root), exceptions_suppressed)
}

#[test]
fn firefox_indexed_policy_matches_linear_reference() {
    let hosts = [
        "alpha.example",
        "m.alpha.example",
        "api.alpha.example",
        "v2.api.alpha.example",
        "beta.org",
        "sub.beta.org",
        "deep.sub.beta.org",
        "gamma.net",
    ];
    let paths = [
        "",
        "/watch",
        "/watch/bad",
        "/shorts",
        "/r/*",
        "/r/*/top",
        "/r/all",
        "/r/all/top",
        "/a*b",
        "/a/x/b",
        "/docs",
        "/docs/guide",
    ];
    let mut pool = Vec::with_capacity(hosts.len() * paths.len());
    for host in hosts {
        for path in paths {
            pool.push(format!("{host}{path}"));
        }
    }

    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let originals = [
        json!({"policies": {}}),
        json!({
            "policies": {
                "WebsiteFilter": {
                    "Block": [42, "*://alpha.example/*", "*://*/*", null],
                    "Exceptions": [true, "*://beta.org/*", "*://*.alpha.example/watch*", {"custom": 1}]
                }
            }
        }),
    ];

    for trial in 0..80 {
        let denied_len = (next_u64() % 28) as usize;
        let mut denied = Vec::with_capacity(denied_len);
        for _ in 0..denied_len {
            let idx = (next_u64() as usize) % pool.len();
            denied.push(pool[idx].clone());
        }

        let cand_len = (next_u64() % 24) as usize;
        let mut candidates = Vec::with_capacity(cand_len);
        for _ in 0..cand_len {
            let idx = (next_u64() as usize) % pool.len();
            candidates.push(pool[idx].clone());
        }

        let orig = &originals[trial % originals.len()];

        // Allowlist mode
        let actual_allow = build_firefox_policy(orig, orig, &denied, Some(&candidates), &[], false);
        let (expected_allow_val, expected_allow_sup) =
            linear_build_firefox_policy(orig, orig, &denied, Some(&candidates), &[]);
        assert_eq!(
            actual_allow.value, expected_allow_val,
            "allowlist JSON mismatch on trial {trial}"
        );
        assert_eq!(
            actual_allow.exceptions_suppressed, expected_allow_sup,
            "allowlist suppressed count mismatch on trial {trial}"
        );

        // Block mode with exceptions
        let actual_block = build_firefox_policy(orig, orig, &denied, None, &candidates, false);
        let (expected_block_val, expected_block_sup) =
            linear_build_firefox_policy(orig, orig, &denied, None, &candidates);
        assert_eq!(
            actual_block.value, expected_block_val,
            "block-mode JSON mismatch on trial {trial}"
        );
        assert_eq!(
            actual_block.exceptions_suppressed, expected_block_sup,
            "block-mode suppressed count mismatch on trial {trial}"
        );
    }

    // Empty allowlist and block-only edge cases
    let orig = &originals[1];
    let denied = vec![
        "alpha.example".to_string(),
        "m.alpha.example/shorts".to_string(),
    ];
    let actual_empty_allow = build_firefox_policy(orig, orig, &denied, Some(&[]), &[], false);
    let (exp_empty_val, exp_empty_sup) =
        linear_build_firefox_policy(orig, orig, &denied, Some(&[]), &[]);
    assert_eq!(actual_empty_allow.value, exp_empty_val);
    assert_eq!(actual_empty_allow.exceptions_suppressed, exp_empty_sup);

    let actual_block_only = build_firefox_policy(orig, orig, &denied, None, &[], false);
    let (exp_block_only_val, exp_block_only_sup) =
        linear_build_firefox_policy(orig, orig, &denied, None, &[]);
    assert_eq!(actual_block_only.value, exp_block_only_val);
    assert_eq!(actual_block_only.exceptions_suppressed, exp_block_only_sup);
}

#[test]
fn firefox_policy_large_scale_allowlist_and_block_exceptions() {
    let orig = json!({
        "policies": {
            "WebsiteFilter": {
                "Block": [99, "*://d00000.denied.example/*"],
                "Exceptions": [false, "*://allow0010.example/*"]
            }
        }
    });

    let mut denied: Vec<String> = (0..49_995)
        .map(|i| format!("d{i:05}.denied.example"))
        .collect();
    // Add targeted rules covering bare cover, apex path conflict, wildcard overlap,
    // and subdomain path conflicts (50,000 total denied rules).
    denied.push("allow0000.example".to_string());
    denied.push("allow0001.example/shorts".to_string());
    denied.push("m.allow0002.example/feed".to_string());
    denied.push("allow0003.example/r/*/top".to_string());
    denied.push("m.allow0004.example/watch/bad".to_string());
    assert_eq!(denied.len(), 50_000);

    let mut allowed: Vec<String> = (0..1_000)
        .map(|i| match i {
            3 => "allow0003.example/r/all".to_string(),
            4 => "allow0004.example/watch".to_string(),
            _ => format!("allow{i:04}.example"),
        })
        .collect();
    assert_eq!(allowed.len(), 1_000);

    let t_allow = std::time::Instant::now();
    let allow_out = build_firefox_policy(&orig, &orig, &denied, Some(&allowed), &[], false);
    let allow_ms = t_allow.elapsed().as_secs_f64() * 1000.0;

    // allow0000.example is covered by bare deny (skipped, not counted as suppressed).
    // allow0001.example (apex path conflict), allow0002.example (subdomain path conflict),
    // allow0003.example/r/all (wildcard apex conflict), allow0004.example/watch (subdomain path conflict)
    // => 4 suppressed exceptions.
    assert_eq!(allow_out.exceptions_suppressed, 4);

    let allow_block = allow_out
        .value
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    // Preserves non-string entry at index 0 and avoids duplicating pre-existing string.
    assert_eq!(allow_block[0], json!(99));
    assert_eq!(
        allow_block
            .iter()
            .filter(|v| *v == &json!("*://d00000.denied.example/*"))
            .count(),
        1
    );
    assert!(allow_block.contains(&json!("*://*/*")));

    let allow_ex = allow_out
        .value
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(allow_ex[0], json!(false));
    assert!(!allow_ex.contains(&json!("*://allow0000.example/*")));
    assert!(!allow_ex.contains(&json!("*://allow0001.example/*")));
    assert!(allow_ex.contains(&json!("*://allow0002.example/*")));
    assert!(!allow_ex.contains(&json!("*://*.allow0002.example/*")));
    assert!(!allow_ex.contains(&json!("*://allow0003.example/r/all*")));
    assert!(allow_ex.contains(&json!("*://allow0004.example/watch*")));
    assert!(!allow_ex.contains(&json!("*://*.allow0004.example/watch*")));
    assert_eq!(
        allow_ex
            .iter()
            .filter(|v| *v == &json!("*://allow0010.example/*"))
            .count(),
        1
    );

    // Block mode with 1,000 exceptions against the same 50,000 denied rules.
    allowed[0] = "allow0000.example/docs".to_string();
    let t_block = std::time::Instant::now();
    let block_out = build_firefox_policy(&orig, &orig, &denied, None, &allowed, false);
    let block_ms = t_block.elapsed().as_secs_f64() * 1000.0;

    // allow0000.example/docs has no narrower conflict (bare parent deny is allowed in block mode).
    // allow0001, allow0002, allow0003, allow0004 still produce 4 suppressions.
    assert_eq!(block_out.exceptions_suppressed, 4);
    let block_ex = block_out
        .value
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(block_ex.contains(&json!("*://allow0000.example/docs*")));
    assert!(!block_ex.contains(&json!("*://allow0001.example/*")));
    assert!(block_ex.contains(&json!("*://allow0002.example/*")));
    assert!(!block_ex.contains(&json!("*://*.allow0002.example/*")));
    assert!(!block_ex.contains(&json!("*://allow0003.example/r/all*")));
    assert!(block_ex.contains(&json!("*://allow0004.example/watch*")));
    assert!(!block_ex.contains(&json!("*://*.allow0004.example/watch*")));

    eprintln!(
        "firefox_policy_large_scale (1000x50000): allowlist={allow_ms:.2}ms, block_exceptions={block_ms:.2}ms"
    );
}

struct MockProcessTable {
    procs: Mutex<Vec<Proc>>,
    list_calls: std::sync::atomic::AtomicUsize,
}

impl MockProcessTable {
    fn new(procs: Vec<Proc>) -> Self {
        Self {
            procs: Mutex::new(procs),
            list_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn set(&self, procs: Vec<Proc>) {
        *self.procs.lock().unwrap() = procs;
    }

    fn list_calls(&self) -> usize {
        self.list_calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl ProcessTable for MockProcessTable {
    fn list(&self) -> Vec<Proc> {
        self.list_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.procs.lock().unwrap().clone()
    }

    fn terminate(&self, _processes: &[Proc], _force: bool) {}
}

fn proc_entry(pid: u32, start_time: u64, comm: &str, exe: &str) -> Proc {
    Proc {
        pid,
        start_time,
        comm: comm.into(),
        exe: exe.into(),
        ..Default::default()
    }
}

#[test]
fn is_firefox_process_matches_all_distributions_and_rejects_unrelated() {
    // Standard Linux
    assert!(is_firefox_process(&proc_entry(
        10,
        100,
        "firefox",
        "/usr/lib/firefox/firefox"
    )));
    assert!(is_firefox_process(&proc_entry(
        11,
        100,
        "GeckoMain",
        "/usr/lib/firefox/firefox-bin"
    )));
    // Upgraded binary while running on Linux
    assert!(is_firefox_process(&proc_entry(
        12,
        100,
        "MainThread",
        "/usr/lib/firefox/firefox (deleted)"
    )));
    // Firefox ESR
    assert!(is_firefox_process(&proc_entry(
        13,
        100,
        "firefox-esr",
        "/usr/lib/firefox-esr/firefox-esr"
    )));
    // Flatpak Firefox (via exe and via app_id)
    assert!(is_firefox_process(&proc_entry(
        14,
        100,
        "Web Content",
        "/app/lib/firefox/firefox-bin"
    )));
    assert!(is_firefox_process(&Proc {
        pid: 15,
        start_time: 100,
        app_id: Some("org.mozilla.firefox".into()),
        ..Default::default()
    }));
    // Snap Firefox
    assert!(is_firefox_process(&proc_entry(
        16,
        100,
        "firefox",
        "/snap/firefox/4848/usr/lib/firefox/firefox"
    )));
    assert!(is_firefox_process(&Proc {
        pid: 17,
        start_time: 100,
        app_id: Some("firefox_firefox".into()),
        ..Default::default()
    }));
    // Windows Firefox
    assert!(is_firefox_process(&proc_entry(
        18,
        100,
        "firefox.exe",
        r"C:\Program Files\Mozilla Firefox\firefox.exe"
    )));

    // Unrelated processes must not match
    assert!(!is_firefox_process(&proc_entry(
        20,
        100,
        "chrome",
        "/opt/google/chrome/chrome"
    )));
    assert!(!is_firefox_process(&proc_entry(
        21,
        100,
        "firefox-sync",
        "/usr/bin/firefox-sync-server"
    )));
    assert!(!is_firefox_process(&proc_entry(
        22,
        100,
        "my-firefox-tool",
        "/usr/local/bin/my-firefox-tool"
    )));
    // Privileged processes must not match
    assert!(!is_firefox_process(&Proc {
        pid: 23,
        start_time: 100,
        privileged: true,
        comm: "firefox".into(),
        exe: "/usr/lib/firefox/firefox".into(),
        ..Default::default()
    }));
}

#[test]
fn firefox_restart_required_tracks_process_lifetime_and_clears_on_restart() {
    let root = std::env::temp_dir().join(format!(
        "dw-browser-ff-procs-{}-{}",
        std::process::id(),
        std::time::Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&root);
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir).unwrap();

    let p = Policies::new(
        Layout {
            chromium: &[],
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        state_dir,
        true,
    );

    let blocked = vec!["example.com".to_string()];

    // 1. No Firefox running at policy write time -> firefox_restart_required stays false.
    let procs = MockProcessTable::new(vec![proc_entry(
        10,
        100,
        "chrome",
        "/opt/google/chrome/chrome",
    )]);
    p.apply_with_options_and_processes(&blocked, None, &[], PolicyOptions::default(), Some(&procs))
        .unwrap();
    let st = p.status();
    assert!(!st.firefox_restart_required);
    assert_eq!(
        st.browsers
            .iter()
            .find(|b| b.name == "Firefox")
            .map(|b| b.state),
        Some(BrowserEnforcementState::Enforcing)
    );
    let calls_after_initial = procs.list_calls();
    assert_eq!(calls_after_initial, 1);

    // Steady-state re-apply when restart_required is already false does not re-scan processes.
    p.apply_with_options_and_processes(&blocked, None, &[], PolicyOptions::default(), Some(&procs))
        .unwrap();
    assert_eq!(procs.list_calls(), calls_after_initial);

    // 2. Policy changes while two Firefox processes are running -> firefox_restart_required = true.
    let blocked2 = vec!["example.com".to_string(), "news.example".to_string()];
    let ff1 = proc_entry(101, 500, "firefox", "/usr/lib/firefox/firefox");
    let ff2 = proc_entry(102, 505, "Web Content", "/usr/lib/firefox/firefox-bin");
    procs.set(vec![ff1.clone(), ff2.clone()]);
    p.apply_with_options_and_processes(
        &blocked2,
        None,
        &[],
        PolicyOptions::default(),
        Some(&procs),
    )
    .unwrap();
    let st = p.status();
    assert!(st.firefox_restart_required);
    assert_eq!(
        st.browsers
            .iter()
            .find(|b| b.name == "Firefox")
            .map(|b| b.state),
        Some(BrowserEnforcementState::RestartRequired)
    );

    // 3. One pre-existing Firefox exits, one remains -> still RestartRequired.
    procs.set(vec![ff2.clone()]);
    p.apply_with_options_and_processes(
        &blocked2,
        None,
        &[],
        PolicyOptions::default(),
        Some(&procs),
    )
    .unwrap();
    assert!(p.status().firefox_restart_required);

    // 4. Remaining pre-existing Firefox exits and a NEW Firefox starts with a different PID
    //    -> clears firefox_restart_required automatically.
    let ff_new_pid = proc_entry(202, 900, "firefox", "/usr/lib/firefox/firefox");
    procs.set(vec![ff_new_pid]);
    p.apply_with_options_and_processes(
        &blocked2,
        None,
        &[],
        PolicyOptions::default(),
        Some(&procs),
    )
    .unwrap();
    let st = p.status();
    assert!(!st.firefox_restart_required);
    assert_eq!(
        st.browsers
            .iter()
            .find(|b| b.name == "Firefox")
            .map(|b| b.state),
        Some(BrowserEnforcementState::Enforcing)
    );

    // 5. Policy changes again while Firefox (pid=202, start_time=900) is running, then PID 202
    //    is reused by a restarted Firefox with a DIFFERENT start_time (1200) -> clears automatically.
    let blocked3 = vec![
        "example.com".to_string(),
        "news.example".to_string(),
        "video.example".to_string(),
    ];
    p.apply_with_options_and_processes(
        &blocked3,
        None,
        &[],
        PolicyOptions::default(),
        Some(&procs),
    )
    .unwrap();
    assert!(p.status().firefox_restart_required);

    let ff_reused_pid = proc_entry(202, 1200, "firefox", "/usr/lib/firefox/firefox");
    procs.set(vec![ff_reused_pid]);
    p.apply_with_options_and_processes(
        &blocked3,
        None,
        &[],
        PolicyOptions::default(),
        Some(&procs),
    )
    .unwrap();
    let st = p.status();
    assert!(!st.firefox_restart_required);
    assert_eq!(
        st.browsers
            .iter()
            .find(|b| b.name == "Firefox")
            .map(|b| b.state),
        Some(BrowserEnforcementState::Enforcing)
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn firefox_started_during_a_block_keeps_it_until_restarted() {
    let root = std::env::temp_dir().join(format!("dw-browser-ff-unblock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir).unwrap();
    let p = Policies::new(
        Layout {
            chromium: &[],
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        },
        root.clone(),
        state_dir,
        true,
    );
    let child = |parent: u32, mut p: Proc| {
        p.ppid = parent;
        p
    };
    let ff = |pid, start| proc_entry(pid, start, "firefox", "/usr/lib/firefox/firefox");
    let tab = |parent, pid, start| {
        let exe = "/usr/lib/firefox/firefox-bin";
        child(parent, proc_entry(pid, start, "Web Content", exe))
    };
    let apply_with = |blocked: bool, extension: bool, procs: &MockProcessTable| {
        let domains = vec!["example.com".to_string(); usize::from(blocked)];
        let options = PolicyOptions {
            defer_firefox_url_filter: extension,
        };
        p.apply_with_options_and_processes(&domains, None, &[], options, Some(procs))
            .unwrap();
        p.waits_for_firefox()
    };
    let apply = |blocked, procs: &MockProcessTable| apply_with(blocked, false, procs);

    // Running before the block: it never read the policy, even if it opened
    // tabs since.
    let procs = MockProcessTable::new(vec![ff(10, 100)]);
    assert!(!apply(true, &procs));
    procs.set(vec![ff(10, 100), tab(10, 11, 200)]);
    assert!(!apply(false, &procs));

    // Started during the block: told to restart until it did, also when there
    // was another block in between.
    procs.set(vec![]);
    assert!(!apply(true, &procs));
    procs.set(vec![ff(20, 300), tab(20, 21, 301)]);
    assert!(!apply(true, &procs));
    assert!(apply(false, &procs));
    assert!(apply(false, &procs));
    assert!(!apply(true, &procs));
    assert!(apply(false, &procs));
    procs.set(vec![ff(30, 400)]);
    assert!(!apply(false, &procs));

    // Nothing to look for any more, so no more looking.
    let calls = procs.list_calls();
    assert!(!apply(false, &procs));
    assert_eq!(procs.list_calls(), calls);

    // Started while the extension did the blocking: there was no filter to
    // read. The one from before the extension connected still has it.
    procs.set(vec![]);
    assert!(!apply(true, &procs));
    procs.set(vec![ff(40, 500)]);
    assert!(!apply_with(true, true, &procs));
    procs.set(vec![ff(40, 500), ff(41, 600)]);
    assert!(!apply_with(true, true, &procs));
    assert!(apply(false, &procs));
    procs.set(vec![ff(41, 600)]);
    assert!(!apply(false, &procs));
    let _ = fs::remove_dir_all(&root);
}

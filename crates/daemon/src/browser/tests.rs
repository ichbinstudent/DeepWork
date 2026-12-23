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

    // Chromium allowlist mode blocks "*" and allows listed domains (and subdomains via Chromium's URLAllowlist semantics).
    let chrome = chromium_policy(&[], Some(&allowed), &[]);
    assert_eq!(chrome["URLBlocklist"], json!(["*"]));
    assert_eq!(chrome["URLAllowlist"], json!(["docs.rs", "rust-lang.org"]));
    assert_eq!(chrome["DnsOverHttpsMode"], json!("off"));

    // Chromium empty allowlist blocks everything with an empty URLAllowlist.
    let chrome_empty = chromium_policy(&[], Some(&[]), &[]);
    assert_eq!(chrome_empty["URLBlocklist"], json!(["*"]));
    assert_eq!(chrome_empty["URLAllowlist"], json!([]));

    // Firefox allowlist mode blocks "<all_urls>" and places patterns in Exceptions.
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
    assert!(block.contains(&json!("<all_urls>")));
    assert!(exceptions.contains(&json!("*://corp.example/*")));
    assert!(exceptions.contains(&json!("*://docs.rs/*")));
    assert!(exceptions.contains(&json!("*://*.docs.rs/*")));
    assert!(exceptions.contains(&json!("*://rust-lang.org/*")));
    assert!(exceptions.contains(&json!("*://*.rust-lang.org/*")));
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

    // Block contains <all_urls> plus every denied domain (apex and subdomain wildcard).
    assert!(block.contains(&json!("<all_urls>")));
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

    // Allowlist mode reserves 1 slot for "*" in Chromium URLBlocklist (max 999 blocked).
    let allowed: Vec<String> = (0..CHROMIUM_MAX_ENTRIES + 5)
        .map(|i| format!("a{i:04}.example"))
        .collect();
    p.apply(&blocked, Some(&allowed), &[]).unwrap();
    let allow_status = p.status();
    assert_eq!(allow_status.chromium_blocked_truncated, 13);
    assert_eq!(allow_status.chromium_allowed_truncated, 5);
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
    let at_chromium_allow_cap: Vec<String> = (0..CHROMIUM_MAX_ENTRIES - 1)
        .map(|i| format!("d{i:04}.example"))
        .collect();
    let allowed_at_cap: Vec<String> = (0..CHROMIUM_MAX_ENTRIES)
        .map(|i| format!("a{i:04}.example"))
        .collect();
    let ignored_exceptions = vec!["ignored.example".to_string()];

    // At cap in allowlist mode (999 blocked for Chromium due to "*" wildcard, 1000 allowed).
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
        &over_domains[..CHROMIUM_MAX_ENTRIES - 1]
    );
    assert_eq!(
        chrome_over.allowed,
        Some(&over_allowed[..CHROMIUM_MAX_ENTRIES])
    );
    assert!(chrome_over.exceptions.is_empty());
    assert_eq!(chrome_over.blocked_truncated, 5);
    assert_eq!(chrome_over.allowed_truncated, 6);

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
        json!(["*", "youtube.com/shorts"])
    );
    assert_eq!(chrome_allow["URLAllowlist"], json!(["youtube.com"]));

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
fn chromium_and_firefox_defer_url_filter_while_keeping_doh_off() {
    let domains = vec!["reddit.com".to_string(), "youtube.com/shorts".to_string()];
    let exceptions = vec!["reddit.com/r/rust".to_string()];

    let deferred_chromium = chromium_policy_with_options(&domains, None, &exceptions, true);
    assert_eq!(deferred_chromium["DnsOverHttpsMode"], json!("off"));
    assert_eq!(deferred_chromium["BuiltInDnsClientEnabled"], json!(false));
    assert!(deferred_chromium.get("URLBlocklist").is_none());
    assert!(deferred_chromium.get("URLAllowlist").is_none());

    let enforced_chromium = chromium_policy_with_options(&domains, None, &exceptions, false);
    assert!(enforced_chromium.get("URLBlocklist").is_some());
    assert!(enforced_chromium.get("URLAllowlist").is_some());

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

    // Start with Chromium deferred (extension connected) and Firefox enforcing (extension absent).
    p.apply_with_options(
        &domains,
        None,
        &[],
        PolicyOptions {
            defer_chromium_url_filter: true,
            defer_firefox_url_filter: false,
        },
    )
    .unwrap();
    let chrome_val: Value =
        serde_json::from_str(&fs::read_to_string(&chrome_file).unwrap()).unwrap();
    assert_eq!(chrome_val["DnsOverHttpsMode"], json!("off"));
    assert!(chrome_val.get("URLBlocklist").is_none());
    let ff_val: Value = serde_json::from_str(&fs::read_to_string(&ff_file).unwrap()).unwrap();
    assert!(ff_val.pointer("/policies/WebsiteFilter/Block").is_some());

    // Extension disconnects: fallback URLBlocklist is immediately restored.
    p.apply_with_options(&domains, None, &[], PolicyOptions::default())
        .unwrap();
    let chrome_val2: Value =
        serde_json::from_str(&fs::read_to_string(&chrome_file).unwrap()).unwrap();
    assert_eq!(chrome_val2["URLBlocklist"], json!(["reddit.com"]));

    let _ = fs::remove_dir_all(&root);
}

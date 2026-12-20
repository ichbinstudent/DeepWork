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
        dir: "/etc/opt/chrome/policies/managed",
        markers: &[],
    },
    ChromiumFlavor {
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

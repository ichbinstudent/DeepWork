use super::*;

#[test]
fn firefox_merge_preserves_existing() {
    let orig = json!({"policies": {"DisableTelemetry": true, "WebsiteFilter": {"Block": ["*://bad.example/*"]}}});
    let d = ["reddit.com".to_string()];
    let merged = firefox_policy(&orig, &orig, &d);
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
    assert_eq!(firefox_policy(&merged, &orig, &[]), orig);
    let own_doh = json!({"policies": {"DNSOverHTTPS": {"Enabled": true}}});
    assert_eq!(firefox_policy(&own_doh, &own_doh, &[]), own_doh);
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
    p.apply(&[]).unwrap();
    assert!(!file.exists(), "nothing written while idle");
    p.apply(&["reddit.com".to_string()]).unwrap();
    assert!(fs::read_to_string(&file).unwrap().contains("DNSOverHTTPS"));
    p.apply(&[]).unwrap();
    assert!(!file.exists(), "no file before, none after");

    let mine = r#"{"policies": {"DisableTelemetry": true}}"#;
    fs::write(&file, mine).unwrap();
    p.apply(&["reddit.com".to_string()]).unwrap();
    p.apply(&[]).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), mine);

    // Policies that someone changes during a block are kept: while it runs
    // (here when its websites change) and when it ends.
    let read = || serde_json::from_str::<Value>(&fs::read_to_string(&file).unwrap()).unwrap();
    p.apply(&["reddit.com".to_string()]).unwrap();
    let mut changed = read();
    changed["policies"]["DisableTelemetry"] = json!(false);
    changed["policies"]["BlockAboutConfig"] = json!(true);
    fs::write(&file, changed.to_string()).unwrap();
    p.apply(&["reddit.com".to_string(), "youtube.com".to_string()])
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
    p.apply(&[]).unwrap();
    assert_eq!(
        read(),
        json!({"policies": {"DisableTelemetry": false, "BlockAboutConfig": true}})
    );

    // A file that isn't JSON (someone is editing it) is left alone.
    p.apply(&["reddit.com".to_string()]).unwrap();
    fs::write(&file, "{ not json").unwrap();
    assert!(p.apply(&["youtube.com".to_string()]).is_err());
    p.apply(&[]).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");
    // Once it's valid again, our settings come out.
    fs::write(&file, mine).unwrap();
    p.apply(&[]).unwrap();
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
        firefox_policy(&current, &Value::Null, &[]),
        json!({"policies": {"DisableTelemetry": true}})
    );
}

#[test]
fn chromium_keeps_the_first_domains() {
    let mut d = vec!["reddit.com".to_string()];
    d.extend((0..CHROMIUM_MAX_ENTRIES).map(|i| format!("a{i:04}.example")));
    let list = chromium_policy(&d)["URLBlocklist"]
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
    let merged = firefox_policy(&Value::Null, &Value::Null, &[]);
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
    p.apply(&domains).unwrap();

    let chrome_stamp = stamp(&chrome_file);
    let chromium_stamp = stamp(&chromium_file);
    let firefox_stamp = stamp(&firefox_file);

    // No-op apply must not rewrite any Chromium or Firefox file.
    std::thread::sleep(std::time::Duration::from_millis(20));
    p.apply(&domains).unwrap();
    assert_eq!(stamp(&chrome_file), chrome_stamp);
    assert_eq!(stamp(&chromium_file), chromium_stamp);
    assert_eq!(stamp(&firefox_file), firefox_stamp);

    // Changing only domains beyond CHROMIUM_MAX_ENTRIES / FIREFOX_MAX_ENTRIES
    // skips both Chromium and Firefox rewrites.
    domains[CHROMIUM_MAX_ENTRIES + 4] = "extra-new.example".into();
    p.apply(&domains).unwrap();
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
    p_cold.apply(&domains).unwrap();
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

    p.apply(&domains).unwrap();
    let merged: Value = serde_json::from_str(&fs::read_to_string(&firefox_file).unwrap()).unwrap();
    assert_eq!(merged["policies"]["BlockAboutConfig"], json!(true));
    assert_eq!(merged["policies"]["DNSOverHTTPS"]["Enabled"], json!(false));

    // Restore preserves the third-party setting and removes ours.
    p.apply(&[]).unwrap();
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
    let merged = firefox_policy(&orig, &orig, &d);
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

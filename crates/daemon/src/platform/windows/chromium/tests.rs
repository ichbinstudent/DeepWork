use super::*;

fn store(root: &str, dir: &std::path::Path) -> RegistryPolicies {
    RegistryPolicies::new(
        Hive::User,
        vec![format!(r"{root}\Google\Chrome")],
        dir.join("chromium-registry.orig.json"),
    )
}

fn domains(d: &[&str]) -> Vec<String> {
    d.iter().map(|s| s.to_string()).collect()
}

#[test]
fn registry_policies_round_trip() {
    let root = format!(r"Software\DeepWorkTest{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("deepwork-reg-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let hkcu = Hive::User.hkey();
    let chrome = format!(r"{root}\Google\Chrome");

    // A browser that already has policies of its own.
    let key = Key::create(hkcu, &chrome).unwrap();
    key.set_sz("DnsOverHttpsMode", "automatic").unwrap();
    key.write_list("URLBlocklist", &["example.net".into()])
        .unwrap();
    let s = store(&root, &dir);
    s.apply(&domains(&["reddit.com"]), None, &[]).unwrap();
    assert_eq!(key.get("DnsOverHttpsMode"), Some(Saved::Sz("off".into())));
    assert_eq!(key.get("BuiltInDnsClientEnabled"), Some(Saved::Dword(0)));
    assert_eq!(
        key.read_list("URLBlocklist").unwrap(),
        ["example.net", "reddit.com"]
    );
    // A second block keeps the original entries, not the first block's.
    s.apply(&domains(&["youtube.com"]), None, &[]).unwrap();
    assert_eq!(
        key.read_list("URLBlocklist").unwrap(),
        ["example.net", "youtube.com"]
    );
    s.apply(&[], None, &[]).unwrap();
    assert_eq!(
        key.get("DnsOverHttpsMode"),
        Some(Saved::Sz("automatic".into()))
    );
    assert_eq!(key.get("BuiltInDnsClientEnabled"), None);
    assert_eq!(key.read_list("URLBlocklist").unwrap(), ["example.net"]);
    assert!(!s.backup.exists());
    drop(key);

    // A browser without policies: everything we created goes away.
    let root2 = format!("{root}-new");
    let s = store(&root2, &dir);
    s.apply(&domains(&["reddit.com"]), None, &[]).unwrap();
    assert!(Key::open(hkcu, &format!(r"{root2}\Google\Chrome"), false).is_some());
    s.apply(&[], None, &[]).unwrap();
    assert!(Key::open(hkcu, &root2, false).is_none());

    // Policies somebody else set meanwhile stay where they are.
    s.apply(&domains(&["reddit.com"]), None, &[]).unwrap();
    let chrome2 = format!(r"{root2}\Google\Chrome");
    Key::open(hkcu, &chrome2, true)
        .unwrap()
        .set_sz("HomepageLocation", "https://example.org")
        .unwrap();
    s.apply(&[], None, &[]).unwrap();
    let kept = Key::open(hkcu, &chrome2, false).expect("key with foreign values kept");
    assert_eq!(
        kept.get("HomepageLocation"),
        Some(Saved::Sz("https://example.org".into()))
    );
    assert_eq!(kept.get("DnsOverHttpsMode"), None);
    assert!(kept.read_list("URLBlocklist").is_none());
    drop(kept);
    // SAFETY: valid path.
    unsafe { RegDeleteTreeW(hkcu, wide(&root2).as_ptr()) };
    unsafe { RegDeleteKeyExW(hkcu, wide(&root2).as_ptr(), KEY_WOW64_64KEY, 0) };

    // SAFETY: valid path.
    unsafe { RegDeleteTreeW(hkcu, wide(&root).as_ptr()) };
    unsafe { RegDeleteKeyExW(hkcu, wide(&root).as_ptr(), KEY_WOW64_64KEY, 0) };
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn merge_blocklist_preserves_order_dedups_and_caps() {
    let existing = domains(&["first.example", "second.example"]);
    let merged = merge_blocklist(
        &existing,
        [
            "second.example",
            "third.example",
            "first.example",
            "fourth.example",
            "third.example",
        ],
        4,
    );
    assert_eq!(
        merged,
        domains(&[
            "first.example",
            "second.example",
            "third.example",
            "fourth.example"
        ])
    );

    // Large input exercises linear deduplication and enforces the cap.
    let many: Vec<String> = (0..5_000).map(|i| format!("d{i:04}.example")).collect();
    let capped = merge_blocklist(
        &existing,
        many.iter().map(String::as_str),
        crate::browser::CHROMIUM_MAX_ENTRIES,
    );
    assert_eq!(capped.len(), crate::browser::CHROMIUM_MAX_ENTRIES);
    assert_eq!(capped[0], "first.example");
    assert_eq!(capped[1], "second.example");
    assert_eq!(capped[2], "d0000.example");
}

#[test]
fn registry_policies_skip_unchanged_writes_and_restore_cleanly() {
    let root = format!(r"Software\DeepWorkCacheTest{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("deepwork-reg-cache-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hkcu = Hive::User.hkey();
    let chrome = format!(r"{root}\Google\Chrome");

    let s = store(&root, &dir);

    // Restoring when nothing was written is a no-op.
    assert!(!s.write(&[], None, &[]).unwrap());

    // First write populates registry and returns true.
    assert!(s.write(&domains(&["reddit.com"]), None, &[]).unwrap());
    // Repeated write with identical domains and unmodified live registry is skipped and returns false.
    assert!(!s.write(&domains(&["reddit.com"]), None, &[]).unwrap());

    // External modification of URLBlocklist is detected and healed on the next write.
    let key = Key::open(hkcu, &chrome, true).unwrap();
    key.write_list("URLBlocklist", &["sentinel.example".into()])
        .unwrap();
    assert!(s.write(&domains(&["reddit.com"]), None, &[]).unwrap());
    assert_eq!(key.read_list("URLBlocklist").unwrap(), ["reddit.com"]);
    assert!(!s.write(&domains(&["reddit.com"]), None, &[]).unwrap());

    // Changing domains writes the updated list and returns true.
    assert!(s.write(&domains(&["youtube.com"]), None, &[]).unwrap());
    assert_eq!(key.read_list("URLBlocklist").unwrap(), ["youtube.com"]);
    drop(key);

    // Restore returns true, cleans up keys and backup, and resets cache.
    assert!(s.write(&[], None, &[]).unwrap());
    assert!(!s.backup.exists());
    assert!(Key::open(hkcu, &root, false).is_none());
    assert!(!s.write(&[], None, &[]).unwrap());

    // Re-applying after restore writes again cleanly.
    assert!(s.write(&domains(&["reddit.com"]), None, &[]).unwrap());
    assert!(s.write(&[], None, &[]).unwrap());

    // SAFETY: valid path.
    unsafe { RegDeleteTreeW(hkcu, wide(&root).as_ptr()) };
    unsafe { RegDeleteKeyExW(hkcu, wide(&root).as_ptr(), KEY_WOW64_64KEY, 0) };
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn registry_policies_detect_and_heal_live_tampering() {
    let root = format!(r"Software\DeepWorkHealTest{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("deepwork-reg-heal-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hkcu = Hive::User.hkey();
    let chrome = format!(r"{root}\Google\Chrome");

    let s = store(&root, &dir);
    let denied = domains(&["bad.example.com"]);
    let allowed = domains(&["example.com"]);

    // Initial allowlist apply writes all four policy values.
    assert!(s.write(&denied, Some(&allowed), &[]).unwrap());
    // Idle tick with matching live registry does nothing (no RefreshPolicyEx).
    assert!(!s.write(&denied, Some(&allowed), &[]).unwrap());

    // 1. Tamper with DnsOverHttpsMode -> healed.
    {
        let key = Key::open(hkcu, &chrome, true).unwrap();
        key.set_sz("DnsOverHttpsMode", "automatic").unwrap();
    }
    assert!(s.write(&denied, Some(&allowed), &[]).unwrap());
    {
        let key = Key::open(hkcu, &chrome, false).unwrap();
        assert_eq!(key.get("DnsOverHttpsMode"), Some(Saved::Sz("off".into())));
    }
    assert!(!s.write(&denied, Some(&allowed), &[]).unwrap());

    // 2. Delete BuiltInDnsClientEnabled -> healed.
    {
        let key = Key::open(hkcu, &chrome, true).unwrap();
        key.delete_value("BuiltInDnsClientEnabled");
    }
    assert!(s.write(&denied, Some(&allowed), &[]).unwrap());
    {
        let key = Key::open(hkcu, &chrome, false).unwrap();
        assert_eq!(key.get("BuiltInDnsClientEnabled"), Some(Saved::Dword(0)));
    }
    assert!(!s.write(&denied, Some(&allowed), &[]).unwrap());

    // 3. Delete URLBlocklist subkey -> healed via PolicyStore::apply.
    {
        let key = Key::open(hkcu, &chrome, true).unwrap();
        key.delete_tree("URLBlocklist");
    }
    s.apply(&denied, Some(&allowed), &[]).unwrap();
    {
        let key = Key::open(hkcu, &chrome, false).unwrap();
        assert_eq!(
            key.read_list("URLBlocklist").unwrap(),
            ["*", "bad.example.com"]
        );
    }
    assert!(!s.write(&denied, Some(&allowed), &[]).unwrap());

    // 4. Alter URLAllowlist -> healed.
    {
        let key = Key::open(hkcu, &chrome, true).unwrap();
        key.write_list("URLAllowlist", &["*".into()]).unwrap();
    }
    assert!(s.write(&denied, Some(&allowed), &[]).unwrap());
    {
        let key = Key::open(hkcu, &chrome, false).unwrap();
        assert_eq!(key.read_list("URLAllowlist").unwrap(), ["example.com"]);
    }
    assert!(!s.write(&denied, Some(&allowed), &[]).unwrap());

    // 5. Delete the entire browser policy key -> recreated and healed.
    // SAFETY: valid path under HKCU test root.
    unsafe { RegDeleteTreeW(hkcu, wide(&chrome).as_ptr()) };
    unsafe { RegDeleteKeyExW(hkcu, wide(&chrome).as_ptr(), KEY_WOW64_64KEY, 0) };
    assert!(s.write(&denied, Some(&allowed), &[]).unwrap());
    {
        let key = Key::open(hkcu, &chrome, false).unwrap();
        assert_eq!(key.get("DnsOverHttpsMode"), Some(Saved::Sz("off".into())));
        assert_eq!(key.get("BuiltInDnsClientEnabled"), Some(Saved::Dword(0)));
        assert_eq!(
            key.read_list("URLBlocklist").unwrap(),
            ["*", "bad.example.com"]
        );
        assert_eq!(key.read_list("URLAllowlist").unwrap(), ["example.com"]);
    }

    // Restore cleans up everything.
    assert!(s.write(&[], None, &[]).unwrap());
    assert!(!s.backup.exists());
    // SAFETY: valid path.
    unsafe { RegDeleteTreeW(hkcu, wide(&root).as_ptr()) };
    unsafe { RegDeleteKeyExW(hkcu, wide(&root).as_ptr(), KEY_WOW64_64KEY, 0) };
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn registry_policies_reconcile_stale_allowlist_after_daemon_restart() {
    let root = format!(r"Software\DeepWorkRestartTest{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("deepwork-reg-restart-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hkcu = Hive::User.hkey();
    let chrome = format!(r"{root}\Google\Chrome");

    // Case 1: No pre-DeepWork URLAllowlist.
    // Daemon instance 1 applies allowlist mode, writing URLAllowlist.
    {
        let s1 = store(&root, &dir);
        assert!(
            s1.write(&domains(&["reddit.com"]), Some(&domains(&["docs.rs"])), &[])
                .unwrap()
        );
        let key = Key::open(hkcu, &chrome, false).unwrap();
        assert_eq!(key.read_list("URLAllowlist").unwrap(), ["docs.rs"]);
    }

    // Daemon restarts (fresh RegistryPolicies with empty in-memory cache) and
    // transitions to block-only mode while another block stays active.
    {
        let s2 = store(&root, &dir);
        assert!(s2.write(&domains(&["reddit.com"]), None, &[]).unwrap());
        let key = Key::open(hkcu, &chrome, false).unwrap();
        assert_eq!(key.read_list("URLBlocklist").unwrap(), ["reddit.com"]);
        assert!(
            key.read_list("URLAllowlist").is_none(),
            "stale URLAllowlist must be removed after daemon restart"
        );
        // Subsequent identical write hits the fast path.
        assert!(!s2.write(&domains(&["reddit.com"]), None, &[]).unwrap());
        assert!(s2.write(&[], None, &[]).unwrap());
    }

    // Case 2: Pre-DeepWork administrator URLAllowlist exists.
    // It must be restored to its saved baseline after restart when transitioning
    // from block-mode exceptions to block-only mode.
    let root2 = format!("{root}-admin");
    let dir2 = dir.join("admin");
    fs::create_dir_all(&dir2).unwrap();
    let chrome2 = format!(r"{root2}\Google\Chrome");
    {
        let key = Key::create(hkcu, &chrome2).unwrap();
        key.write_list("URLAllowlist", &["corp.internal".into()])
            .unwrap();
    }
    {
        let s1 = store(&root2, &dir2);
        assert!(
            s1.write(
                &domains(&["youtube.com"]),
                None,
                &domains(&["youtube.com/@mitocw"])
            )
            .unwrap()
        );
        let key = Key::open(hkcu, &chrome2, false).unwrap();
        assert_eq!(
            key.read_list("URLAllowlist").unwrap(),
            ["corp.internal", "youtube.com/@mitocw"]
        );
    }
    {
        let s2 = store(&root2, &dir2);
        assert!(s2.write(&domains(&["youtube.com"]), None, &[]).unwrap());
        let key = Key::open(hkcu, &chrome2, false).unwrap();
        assert_eq!(
            key.read_list("URLAllowlist").unwrap(),
            ["corp.internal"],
            "pre-DeepWork URLAllowlist baseline must be restored after daemon restart"
        );
        assert!(!s2.write(&domains(&["youtube.com"]), None, &[]).unwrap());
        assert!(s2.write(&[], None, &[]).unwrap());
    }

    // SAFETY: valid paths under HKCU test root.
    unsafe { RegDeleteTreeW(hkcu, wide(&root2).as_ptr()) };
    unsafe { RegDeleteKeyExW(hkcu, wide(&root2).as_ptr(), KEY_WOW64_64KEY, 0) };
    unsafe { RegDeleteTreeW(hkcu, wide(&root).as_ptr()) };
    unsafe { RegDeleteKeyExW(hkcu, wide(&root).as_ptr(), KEY_WOW64_64KEY, 0) };
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn registry_policies_fast_path_reconciles_stale_allowlist_in_block_only_mode() {
    let root = format!(r"Software\DeepWorkFastPathTest{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("deepwork-reg-fastpath-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hkcu = Hive::User.hkey();
    let chrome = format!(r"{root}\Google\Chrome");

    let s = store(&root, &dir);
    let blocked = domains(&["reddit.com"]);

    // Enter block-only mode and warm the in-memory cache.
    assert!(s.write(&blocked, None, &[]).unwrap());
    assert!(!s.write(&blocked, None, &[]).unwrap());

    // Inject a stale URLAllowlist into the live registry while cache.written
    // still matches `desired` for block-only mode.
    {
        let key = Key::open(hkcu, &chrome, true).unwrap();
        key.write_list("URLAllowlist", &["reddit.com".into()])
            .unwrap();
    }

    // Fast path must detect the stale absent backup-tracked key and remove it.
    assert!(s.write(&blocked, None, &[]).unwrap());
    {
        let key = Key::open(hkcu, &chrome, false).unwrap();
        assert!(
            key.read_list("URLAllowlist").is_none(),
            "fast path must reconcile stale URLAllowlist"
        );
    }
    // Next tick is clean and hits the fast path again.
    assert!(!s.write(&blocked, None, &[]).unwrap());

    assert!(s.write(&[], None, &[]).unwrap());
    // SAFETY: valid path under HKCU test root.
    unsafe { RegDeleteTreeW(hkcu, wide(&root).as_ptr()) };
    unsafe { RegDeleteKeyExW(hkcu, wide(&root).as_ptr(), KEY_WOW64_64KEY, 0) };
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn desired_values_for_path_translates_supported_types_and_merges_lists() {
    let policy = serde_json::json!({
        "DnsOverHttpsMode": "off",
        "BuiltInDnsClientEnabled": false,
        "StrictFlag": true,
        "URLBlocklist": ["reddit.com", "example.net", 123, "youtube.com"],
        "URLAllowlist": ["docs.rs"],
        "UnsupportedNumber": 42,
        "UnsupportedObject": { "nested": true },
        "UnsupportedNull": null
    });
    let policy = policy.as_object().unwrap();

    let backup = BTreeMap::from([
        (
            "URLBlocklist".to_string(),
            Saved::List(domains(&["example.net", "corp.internal"])),
        ),
        (
            "URLAllowlist".to_string(),
            Saved::Sz("ignored-non-list".to_string()),
        ),
    ]);

    let desired = desired_values_for_path(policy, Some(&backup));
    assert_eq!(
        desired,
        BTreeMap::from([
            (
                "DnsOverHttpsMode".to_string(),
                WrittenValue::Sz("off".to_string()),
            ),
            (
                "BuiltInDnsClientEnabled".to_string(),
                WrittenValue::Dword(0)
            ),
            ("StrictFlag".to_string(), WrittenValue::Dword(1)),
            (
                "URLBlocklist".to_string(),
                WrittenValue::List(domains(&[
                    "example.net",
                    "corp.internal",
                    "reddit.com",
                    "youtube.com",
                ])),
            ),
            (
                "URLAllowlist".to_string(),
                WrittenValue::List(domains(&["docs.rs"])),
            ),
        ])
    );

    // Without a backup map, list policies use only the policy entries.
    let without_backup = desired_values_for_path(policy, None);
    assert_eq!(
        without_backup.get("URLBlocklist"),
        Some(&WrittenValue::List(domains(&[
            "reddit.com",
            "example.net",
            "youtube.com",
        ])))
    );
    assert!(!without_backup.contains_key("UnsupportedNumber"));
    assert!(!without_backup.contains_key("UnsupportedObject"));
    assert!(!without_backup.contains_key("UnsupportedNull"));
}

#[test]
fn removed_policy_names_collects_stale_cached_and_backup_keys() {
    let prev = BTreeMap::from([
        (
            "DnsOverHttpsMode".to_string(),
            WrittenValue::Sz("off".to_string()),
        ),
        (
            "URLBlocklist".to_string(),
            WrittenValue::List(domains(&["reddit.com"])),
        ),
        ("StaleCachedOnly".to_string(), WrittenValue::Dword(1)),
    ]);
    let backup = BTreeMap::from([
        (
            "URLBlocklist".to_string(),
            Saved::List(domains(&["corp.internal"])),
        ),
        ("URLAllowlist".to_string(), Saved::Missing),
        (
            "StaleBackupOnly".to_string(),
            Saved::Sz("previous".to_string()),
        ),
    ]);
    let desired = BTreeMap::from([
        (
            "DnsOverHttpsMode".to_string(),
            WrittenValue::Sz("off".to_string()),
        ),
        (
            "URLBlocklist".to_string(),
            WrittenValue::List(domains(&["corp.internal", "reddit.com"])),
        ),
    ]);

    assert_eq!(
        removed_policy_names(&prev, Some(&backup), &desired),
        BTreeSet::from([
            "StaleBackupOnly".to_string(),
            "StaleCachedOnly".to_string(),
            "URLAllowlist".to_string(),
        ])
    );

    // After a daemon restart (`prev` is empty), backup-tracked keys absent
    // from `desired` are still scheduled for restoration.
    assert_eq!(
        removed_policy_names(&BTreeMap::new(), Some(&backup), &desired),
        BTreeSet::from(["StaleBackupOnly".to_string(), "URLAllowlist".to_string(),])
    );

    // Without backup values, only stale keys from `prev` are returned.
    assert_eq!(
        removed_policy_names(&prev, None, &desired),
        BTreeSet::from(["StaleCachedOnly".to_string()])
    );
}

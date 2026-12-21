use super::*;

#[test]
fn export_redacts_password_hash_and_runtime_and_serves_under_read_lock() {
    let (password, _) = test_password();
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Secret".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Password,
            ..Default::default()
        },
        Some(&password),
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
            },
            T,
        )
        .ok
    );
    d.p.stats.insert(
        "2026-01-01".into(),
        DayStats {
            focus_seconds: 1200.0,
            blocked_apps: 3,
            apps: BTreeMap::from([("steam".into(), 3)]),
            ..Default::default()
        },
    );

    // Export without stats via handle_read_to_wire (shared read-lock path).
    let wire = d
        .handle_read_to_wire(
            &Request::ExportConfig {
                include_stats: false,
            },
            T + 5.0,
        )
        .expect("ExportConfig must be handled under read lock");
    let raw = std::str::from_utf8(&wire).unwrap();
    assert!(!raw.contains("password_hash"));
    assert!(!raw.contains("session_until"));
    assert!(!raw.contains("lock_boot_id"));
    assert!(!raw.contains(&d.p.blocks[0].password_hash));

    let resp: Response<ExportBundle> = serde_json::from_slice(&wire).unwrap();
    assert!(resp.ok);
    let bundle = resp.data;
    assert_eq!(bundle.format_version, EXPORT_FORMAT_VERSION);
    assert_eq!(bundle.blocks.len(), 1);
    assert!(bundle.blocks[0].had_password);
    assert_eq!(bundle.blocks[0].config.name, "Secret");
    assert_eq!(bundle.blocks[0].config.lock, LockKind::Password);
    assert!(bundle.stats.is_none());

    // Export with stats includes full stats history.
    let wire_stats = d
        .handle_read_to_wire(
            &Request::ExportConfig {
                include_stats: true,
            },
            T + 5.0,
        )
        .unwrap();
    let resp_stats: Response<ExportBundle> = serde_json::from_slice(&wire_stats).unwrap();
    assert!(resp_stats.ok);
    let stats = resp_stats.data.stats.expect("stats included");
    assert_eq!(stats.get("2026-01-01").unwrap().focus_seconds, 1200.0);
}

#[test]
fn import_into_empty_daemon_restores_blocks_settings_and_stats() {
    let mut src = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let r = src.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Work".into(),
                websites: vec!["youtube.com".into()],
                lists: vec!["social".into()],
                schedule: vec![[540, 1020]],
                schedule_enabled: true,
                lock: LockKind::Random,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok);
    assert!(
        src.handle(
            Request::SetSettings {
                settings: Settings {
                    block_doh: true,
                    https_filter: true,
                    ..Default::default()
                },
            },
            T,
        )
        .ok
    );
    src.p.stats.insert(
        "2026-02-10".into(),
        DayStats {
            focus_seconds: 3600.0,
            blocked_apps: 2,
            apps: BTreeMap::from([("discord".into(), 2)]),
            ..Default::default()
        },
    );

    let wire = src
        .handle_read_to_wire(
            &Request::ExportConfig {
                include_stats: true,
            },
            T + 1.0,
        )
        .unwrap();
    let bundle: ExportBundle = serde_json::from_slice::<Response<ExportBundle>>(&wire)
        .unwrap()
        .data;

    let mut dst = Daemon::new(
        Persisted::default(),
        "boot-2".into(),
        Capabilities::all("test"),
    );
    let v_before = dst.config_version;
    let resp = dst.handle(
        Request::ImportConfig {
            bundle,
            mode: ImportMode::Replace,
            import_stats: true,
        },
        T + 2.0,
    );
    assert!(resp.ok, "{:?}", resp.error);
    let report: ImportReport = serde_json::from_value(resp.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.blocks_updated, 0);
    assert_eq!(report.blocks_skipped, 0);
    assert!(report.settings_applied);
    assert_eq!(report.stats_days_merged, 1);
    assert!(report.warnings.is_empty());

    assert!(dst.config_version > v_before);
    assert!(dst.config_dirty);
    assert!(dst.runtime_dirty);
    assert_eq!(dst.p.blocks.len(), 1);
    assert_eq!(dst.p.blocks[0].config.name, "Work");
    assert_eq!(dst.p.blocks[0].config.websites, vec!["youtube.com"]);
    assert_eq!(dst.p.blocks[0].config.lists, vec!["social"]);
    assert_eq!(dst.p.blocks[0].config.schedule, vec![[540, 1020]]);
    assert!(dst.p.settings.https_filter);
    assert_eq!(dst.p.stats.get("2026-02-10").unwrap().focus_seconds, 3600.0);
}

#[test]
fn import_merge_and_stats_keep_higher_daily_totals() {
    let (mut d, existing_id) = daemon_with(
        BlockConfig {
            name: "Social".into(),
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Untouched".into(),
                websites: vec!["news.ycombinator.com".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r2.ok);
    d.p.stats.insert(
        "2026-03-01".into(),
        DayStats {
            focus_seconds: 1800.0,
            blocked_apps: 5,
            apps: BTreeMap::from([("steam".into(), 5)]),
            blocked_websites: 4,
            websites: BTreeMap::from([("reddit.com".into(), 4)]),
        },
    );

    let bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: Some(T),
        deepwork_version: Some(deepwork_core::VERSION.into()),
        blocks: vec![
            ExportBlock {
                id: Some(existing_id.clone()),
                config: BlockConfig {
                    name: "Social".into(),
                    websites: vec!["reddit.com".into(), "x.com".into()],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "Untouched".into(),
                    websites: vec!["news.ycombinator.com".into()],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "Games".into(),
                    lists: vec!["games".into()],
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        custom_lists: vec![],
        settings: Settings::default(),
        stats: Some(BTreeMap::from([
            (
                "2026-03-01".into(),
                DayStats {
                    focus_seconds: 2400.0,
                    blocked_apps: 2,
                    apps: BTreeMap::from([("steam".into(), 2), ("discord".into(), 1)]),
                    blocked_websites: 7,
                    websites: BTreeMap::from([("reddit.com".into(), 2), ("x.com".into(), 5)]),
                },
            ),
            (
                "2026-03-02".into(),
                DayStats {
                    focus_seconds: 600.0,
                    blocked_apps: 1,
                    apps: BTreeMap::from([("discord".into(), 1)]),
                    ..Default::default()
                },
            ),
        ])),
    };

    let resp = d.handle(
        Request::ImportConfig {
            bundle,
            mode: ImportMode::Merge,
            import_stats: true,
        },
        T + 1.0,
    );
    assert!(resp.ok, "{:?}", resp.error);
    let report: ImportReport = serde_json::from_value(resp.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.blocks_updated, 1);
    assert_eq!(report.blocks_skipped, 1);
    assert_eq!(report.stats_days_merged, 2);

    assert_eq!(d.p.blocks.len(), 3);
    let social = d.p.blocks.iter().find(|b| b.id == existing_id).unwrap();
    assert_eq!(social.config.websites, vec!["reddit.com", "x.com"]);
    let day1 = d.p.stats.get("2026-03-01").unwrap();
    assert_eq!(day1.focus_seconds, 2400.0);
    assert_eq!(day1.blocked_apps, 5);
    assert_eq!(day1.apps.get("steam"), Some(&5));
    assert_eq!(day1.apps.get("discord"), Some(&1));
    assert_eq!(day1.blocked_websites, 7);
    assert_eq!(day1.websites.get("reddit.com"), Some(&4));
    assert_eq!(day1.websites.get("x.com"), Some(&5));
    assert_eq!(d.p.stats.get("2026-03-02").unwrap().focus_seconds, 600.0);
}

#[test]
fn import_refuses_replace_and_weakening_while_locked_or_frozen() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Locked".into(),
            websites: vec!["reddit.com".into(), "x.com".into()],
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::SetSettings {
                settings: Settings {
                    block_doh: true,
                    https_filter: true,
                    ..Default::default()
                },
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
            },
            T,
        )
        .ok
    );

    let snapshot_blocks = d.p.blocks.clone();
    let snapshot_settings = d.p.settings.clone();
    let ver_before = d.config_version;
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;

    // 1. Replace mode while a block is locked -> ErrorCode::Locked, zero state changes.
    let replace_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: replace_bundle.clone(),
            mode: ImportMode::Replace,
            import_stats: false,
        },
        after_grace,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks, snapshot_blocks);
    assert_eq!(d.config_version, ver_before);

    // 2. Weakening global Settings while locked -> ErrorCode::Locked, zero state changes.
    let weak_settings_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![],
        custom_lists: vec![],
        settings: Settings {
            block_doh: false,
            https_filter: false,
            ..Default::default()
        },
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: weak_settings_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        after_grace,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.settings, snapshot_settings);
    assert_eq!(d.config_version, ver_before);

    // 3. Weakening a locked block in Merge mode -> ErrorCode::Locked, zero state changes.
    let weak_block_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Locked".into(),
                websites: vec!["reddit.com".into()], // removed x.com!
                lock: LockKind::Strict,
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: weak_block_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        after_grace,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks, snapshot_blocks);

    // 4. Non-weakening Merge update to locked block (adding a site) succeeds.
    let stronger_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Locked".into(),
                websites: vec!["reddit.com".into(), "x.com".into(), "tiktok.com".into()],
                lock: LockKind::Strict,
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: stronger_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        after_grace,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].config.websites.len(), 3);

    // 5. Replace mode during an active freeze -> ErrorCode::Locked.
    let mut frozen_d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert!(frozen_d.handle(Request::Freeze { minutes: 10 }, T).ok);
    let r = frozen_d.handle(
        Request::ImportConfig {
            bundle: replace_bundle,
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T + 1.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
}

#[test]
fn import_downgrades_password_lock_and_warns() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: Some(T),
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: None,
            config: BlockConfig {
                name: "Guarded".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Password,
                protect_until: T + 3600.0,
                ..Default::default()
            },
            had_password: true,
        }],
        custom_lists: vec![],
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let report: ImportReport = serde_json::from_value(r.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.warnings.len(), 1);
    assert!(report.warnings[0].contains("password"));
    assert_eq!(d.p.blocks[0].config.lock, LockKind::None);
    assert_eq!(d.p.blocks[0].config.protect_until, 0.0);
    assert!(d.p.blocks[0].password_hash.is_empty());
}

#[test]
fn import_rejects_future_format_limits_capabilities_hardcore_atomically() {
    let (mut d, _id) = daemon_with(sites(), None);
    let orig_blocks = d.p.blocks.clone();
    let orig_settings = d.p.settings.clone();
    let orig_ver = d.config_version;

    // Future format_version
    let future = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION + 1,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![],
        custom_lists: vec![],
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: future,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));
    assert_eq!(d.p.blocks, orig_blocks);
    assert_eq!(d.config_version, orig_ver);

    // Atomic rollback: block 1 valid, block 2 invalid (bad website) -> neither applied.
    let partial = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "GoodBlock".into(),
                    websites: vec!["example.com".into()],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "BadBlock".into(),
                    websites: vec!["not a valid domain!!!".into()],
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        custom_lists: vec![],
        settings: Settings {
            block_doh: false,
            https_filter: true,
            ..Default::default()
        },
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: partial,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(d.p.blocks, orig_blocks);
    assert_eq!(d.p.settings, orig_settings);
    assert_eq!(d.config_version, orig_ver);

    // Exceeding MAX_BLOCKS
    let too_many = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: (0..MAX_BLOCKS)
            .map(|i| ExportBlock {
                id: None,
                config: BlockConfig {
                    name: format!("B{i}"),
                    ..Default::default()
                },
                had_password: false,
            })
            .collect(),
        custom_lists: vec![],
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: too_many,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(d.p.blocks, orig_blocks);

    // Exceeding MAX_TOTAL_WEBSITES across 3 blocks of 20_000 sites each (60_000 > 50_000)
    let big_sites: Vec<String> = (0..20_000)
        .map(|i| format!("site{i}.example.com"))
        .collect();
    let too_many_sites = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: (0..3)
            .map(|i| ExportBlock {
                id: None,
                config: BlockConfig {
                    name: format!("Big{i}"),
                    websites: big_sites.clone(),
                    ..Default::default()
                },
                had_password: false,
            })
            .collect(),
        custom_lists: vec![],
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: too_many_sites,
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(d.p.blocks, orig_blocks);

    // Full-week hardcore schedule rejected atomically
    let full_week_hardcore = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "HC1".into(),
                    websites: vec!["reddit.com".into()],
                    lock: LockKind::Hardcore,
                    schedule_enabled: true,
                    schedule: vec![[0, 5000]],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "HC2".into(),
                    websites: vec!["x.com".into()],
                    lock: LockKind::Hardcore,
                    schedule_enabled: true,
                    schedule: vec![[5000, WEEK_MINUTES]],
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        custom_lists: vec![],
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: full_week_hardcore,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(d.p.blocks, orig_blocks);

    // Unsupported OS capability rejected atomically
    let mut limited_caps = Capabilities::all("Windows");
    limited_caps.hardcore = false;
    let mut limited = Daemon::new(Persisted::default(), "boot-1".into(), limited_caps);
    let unsupported = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: None,
            config: BlockConfig {
                name: "HC".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Hardcore,
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: Settings::default(),
        stats: None,
    };
    let r = limited.handle(
        Request::ImportConfig {
            bundle: unsupported,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Unsupported));
    assert!(limited.p.blocks.is_empty());
}

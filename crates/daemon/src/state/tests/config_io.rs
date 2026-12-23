use super::*;
use deepwork_core::model::ExitCooldown;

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
                pomodoro: None,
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
            blocks: BTreeMap::new(),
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
                    blocks: BTreeMap::new(),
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
        sessions: None,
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
                pomodoro: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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
        sessions: None,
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

#[test]
fn import_merge_refuses_block_edits_during_manual_freeze_but_allows_add_skip_and_tighter_settings()
{
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Social".into(),
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    assert!(d.handle(Request::Freeze { minutes: 10 }, T).ok);
    let frozen_now = T + 1.0;
    let snapshot_blocks = d.p.blocks.clone();
    let ver_before = d.config_version;

    // Editing an existing block via Merge during a manual freeze is refused (even if strengthening).
    let edit_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Social".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
        sessions: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: edit_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        frozen_now,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks, snapshot_blocks);
    assert_eq!(d.config_version, ver_before);

    // Skipping unchanged blocks, adding new blocks, and tightening settings still succeed.
    let add_skip_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![
            ExportBlock {
                id: Some(id),
                config: BlockConfig {
                    name: "Social".into(),
                    websites: vec!["reddit.com".into()],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "News".into(),
                    websites: vec!["news.ycombinator.com".into()],
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        custom_lists: vec![],
        settings: Settings {
            https_filter: true,
            ..d.p.settings.clone()
        },
        stats: None,
        sessions: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: add_skip_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        frozen_now,
    );
    assert!(r.ok, "{:?}", r.error);
    let report: ImportReport = serde_json::from_value(r.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.blocks_skipped, 1);
    assert_eq!(report.blocks_updated, 0);
    assert!(d.p.settings.https_filter);
    assert_eq!(d.p.blocks.len(), 2);
}

#[test]
fn import_replace_refuses_active_unlocked_block() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "UnlockedActive".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let snapshot_blocks = d.p.blocks.clone();
    let ver_before = d.config_version;

    let replace_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
        sessions: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: replace_bundle,
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T + 1.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks, snapshot_blocks);
    assert_eq!(d.config_version, ver_before);
}

#[test]
fn import_merge_enforces_exit_cooldown_for_active_unlocked_blocks() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Social".into(),
            websites: vec!["reddit.com".into(), "x.com".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // Non-weakening merge update (adding a site) succeeds immediately without cooldown.
    let strengthen_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Social".into(),
                websites: vec!["reddit.com".into(), "x.com".into(), "tiktok.com".into()],
                lock: LockKind::None,
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
        sessions: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: strengthen_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 1.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].config.websites.len(), 3);

    // Invalid bundle (bad stats) that also weakens the active unlocked block must not start cooldown.
    d.runtime_dirty = false;
    let invalid_weak_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Social".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::None,
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: Some(BTreeMap::from([(
            "2026-03-01".into(),
            DayStats {
                focus_seconds: -5.0,
                ..Default::default()
            },
        )])),
        sessions: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: invalid_weak_bundle,
            mode: ImportMode::Merge,
            import_stats: true,
        },
        T + 2.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());
    assert!(!d.runtime_dirty);

    // Valid weakening merge starts the 30-second exit cooldown.
    let weak_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Social".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                lock: LockKind::None,
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
        sessions: None,
    };
    let t_arm = T + 5.0;
    let r = d.handle(
        Request::ImportConfig {
            bundle: weak_bundle.clone(),
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t_arm,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(
        d.p.blocks[0]
            .rt
            .exit_cooldowns
            .get(&ExitCooldownAction::Update)
            .copied(),
        Some(ExitCooldown::new(t_arm + EXIT_COOLDOWN_SECONDS))
    );
    assert_eq!(d.p.blocks[0].config.websites.len(), 3);

    // Retrying before 30 seconds stays refused with Cooldown.
    let r = d.handle(
        Request::ImportConfig {
            bundle: weak_bundle.clone(),
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t_arm + 10.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.p.blocks[0].config.websites.len(), 3);

    // Retrying at 30 seconds succeeds and consumes the cooldown window.
    let t_ready = t_arm + EXIT_COOLDOWN_SECONDS;
    let r = d.handle(
        Request::ImportConfig {
            bundle: weak_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t_ready,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].config.websites, vec!["reddit.com", "x.com"]);
    assert!(
        !d.p.blocks[0]
            .rt
            .exit_cooldowns
            .contains_key(&ExitCooldownAction::Update)
    );

    // A subsequent weakening immediately afterward must start a new cooldown.
    let weaker_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id),
            config: BlockConfig {
                name: "Social".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::None,
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
        sessions: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: weaker_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t_ready + 1.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.p.blocks[0].config.websites, vec!["reddit.com", "x.com"]);
}

#[test]
fn import_merge_multi_block_exit_cooldown_preserves_ready_window() {
    let (mut d, id1) = daemon_with(
        BlockConfig {
            name: "First".into(),
            websites: vec!["a.com".into(), "b.com".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Second".into(),
                websites: vec!["c.com".into(), "d.com".into()],
                lock: LockKind::None,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r2.ok);
    let id2 = r2.data.as_str().unwrap().to_string();

    assert!(
        d.handle(
            Request::StartBlock {
                id: id1.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // Arm only First's Update cooldown at t1.
    let t1 = T + 5.0;
    let r = d.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                exported_at: None,
                deepwork_version: None,
                blocks: vec![ExportBlock {
                    id: Some(id1.clone()),
                    config: BlockConfig {
                        name: "First".into(),
                        websites: vec!["a.com".into()],
                        lock: LockKind::None,
                        ..Default::default()
                    },
                    had_password: false,
                }],
                custom_lists: vec![],
                settings: d.p.settings.clone(),
                stats: None,
                sessions: None,
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t1,
    );
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));

    // At t2 = t1 + 30s, First is ready while Second has no cooldown yet.
    // A combined weakening merge must fail for Second WITHOUT consuming First's ready window.
    let t2 = t1 + EXIT_COOLDOWN_SECONDS;
    let combined_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![
            ExportBlock {
                id: Some(id1.clone()),
                config: BlockConfig {
                    name: "First".into(),
                    websites: vec!["a.com".into()],
                    lock: LockKind::None,
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: Some(id2.clone()),
                config: BlockConfig {
                    name: "Second".into(),
                    websites: vec!["c.com".into()],
                    lock: LockKind::None,
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
        sessions: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: combined_bundle.clone(),
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t2,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    let b1 = d.p.blocks.iter().find(|b| b.id == id1).unwrap();
    let b2 = d.p.blocks.iter().find(|b| b.id == id2).unwrap();
    assert_eq!(
        b1.rt
            .exit_cooldowns
            .get(&ExitCooldownAction::Update)
            .copied(),
        Some(ExitCooldown::new(t2)),
        "First's ready window must not be burned when Second is unready"
    );
    assert_eq!(
        b2.rt
            .exit_cooldowns
            .get(&ExitCooldownAction::Update)
            .copied(),
        Some(ExitCooldown::new(t2 + EXIT_COOLDOWN_SECONDS))
    );

    // At t3 = t2 + 30s (still inside First's 60s grace window, and Second is now ready),
    // retrying the combined merge succeeds and consumes both windows.
    let t3 = t2 + EXIT_COOLDOWN_SECONDS;
    let r = d.handle(
        Request::ImportConfig {
            bundle: combined_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t3,
    );
    assert!(r.ok, "{:?}", r.error);
    let b1 = d.p.blocks.iter().find(|b| b.id == id1).unwrap();
    let b2 = d.p.blocks.iter().find(|b| b.id == id2).unwrap();
    assert_eq!(b1.config.websites, vec!["a.com"]);
    assert_eq!(b2.config.websites, vec!["c.com"]);
    assert!(b1.rt.exit_cooldowns.is_empty());
    assert!(b2.rt.exit_cooldowns.is_empty());
}

#[test]
fn import_clears_stale_lock_and_challenge_runtime_state() {
    // 1. Merge increasing random_length invalidates stale challenge while preserving backoff.
    let (mut d, rand_id) = daemon_with(
        BlockConfig {
            name: "RandomBlock".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Random,
            random_length: 20,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: rand_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    let ch = d.handle(
        Request::UnlockChallenge {
            id: rand_id.clone(),
            scope: UnlockScope::Session,
        },
        after_grace,
    );
    assert!(ch.ok, "{:?}", ch.error);
    d.random_backoff
        .insert(rand_id.clone(), (2, after_grace + 10.0));
    assert!(d.challenges.contains_key(&rand_id));
    assert!(d.challenge_requests.contains_key(&rand_id));

    let longer_random_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(rand_id.clone()),
            config: BlockConfig {
                name: "RandomBlock".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Random,
                random_length: 40,
                ..Default::default()
            },
            had_password: false,
        }],
        custom_lists: vec![],
        settings: d.p.settings.clone(),
        stats: None,
        sessions: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: longer_random_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        after_grace + 1.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert!(
        !d.challenges.contains_key(&rand_id),
        "stale shorter challenge must be removed when random_length changes"
    );
    assert!(d.random_backoff.contains_key(&rand_id));
    assert!(d.challenge_requests.contains_key(&rand_id));

    // 2. Merge changing lock away from Random, Cooldown, and None clears all stale lock state.
    let (mut d2, rand_id2) = daemon_with(
        BlockConfig {
            name: "Rand".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Random,
            random_length: 20,
            ..Default::default()
        },
        None,
    );
    let cool_id = d2
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Cool".into(),
                    websites: vec!["x.com".into()],
                    lock: LockKind::Cooldown,
                    cooldown_minutes: 5,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    let none_id = d2
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "NoneBlock".into(),
                    websites: vec!["youtube.com".into()],
                    lock: LockKind::None,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();

    // Start Rand briefly to issue a real RandomChallenge, then let the session end.
    assert!(
        d2.handle(
            Request::StartBlock {
                id: rand_id2.clone(),
                minutes: 10,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let ch2 = d2.handle(
        Request::UnlockChallenge {
            id: rand_id2.clone(),
            scope: UnlockScope::Session,
        },
        after_grace,
    );
    assert!(ch2.ok, "{:?}", ch2.error);
    d2.random_backoff
        .insert(rand_id2.clone(), (1, after_grace + 30.0));
    d2.p.blocks
        .iter_mut()
        .find(|b| b.id == cool_id)
        .unwrap()
        .rt
        .cooldown_unlock_at = T + 300.0;
    d2.announced_cooldowns
        .insert(cool_id.clone(), (T + 300.0) as i64);
    d2.p.blocks
        .iter_mut()
        .find(|b| b.id == none_id)
        .unwrap()
        .rt
        .exit_cooldowns
        .insert(
            ExitCooldownAction::Stop,
            ExitCooldown::new(T + EXIT_COOLDOWN_SECONDS),
        );

    let after_session = T + 700.0;
    let switch_locks_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![
            ExportBlock {
                id: Some(rand_id2.clone()),
                config: BlockConfig {
                    name: "Rand".into(),
                    websites: vec!["reddit.com".into()],
                    lock: LockKind::Strict,
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: Some(cool_id.clone()),
                config: BlockConfig {
                    name: "Cool".into(),
                    websites: vec!["x.com".into()],
                    lock: LockKind::Strict,
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: Some(none_id.clone()),
                config: BlockConfig {
                    name: "NoneBlock".into(),
                    websites: vec!["youtube.com".into()],
                    lock: LockKind::Strict,
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        custom_lists: vec![],
        settings: d2.p.settings.clone(),
        stats: None,
        sessions: None,
    };
    let r = d2.handle(
        Request::ImportConfig {
            bundle: switch_locks_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        after_session,
    );
    assert!(r.ok, "{:?}", r.error);
    assert!(!d2.challenges.contains_key(&rand_id2));
    assert!(!d2.random_backoff.contains_key(&rand_id2));
    assert!(!d2.challenge_requests.contains_key(&rand_id2));
    assert!(!d2.announced_cooldowns.contains_key(&cool_id));
    assert_eq!(
        d2.p.blocks
            .iter()
            .find(|b| b.id == cool_id)
            .unwrap()
            .rt
            .cooldown_unlock_at,
        0.0
    );
    assert!(
        d2.p.blocks
            .iter()
            .find(|b| b.id == none_id)
            .unwrap()
            .rt
            .exit_cooldowns
            .is_empty()
    );

    // 3. ImportMode::Replace clears all four runtime maps.
    let (mut d3, replace_rand_id) = daemon_with(
        BlockConfig {
            name: "ReplaceRand".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Random,
            random_length: 20,
            ..Default::default()
        },
        None,
    );
    assert!(
        d3.handle(
            Request::StartBlock {
                id: replace_rand_id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let ch3 = d3.handle(
        Request::UnlockChallenge {
            id: replace_rand_id.clone(),
            scope: UnlockScope::Session,
        },
        after_grace,
    );
    assert!(ch3.ok, "{:?}", ch3.error);
    d3.random_backoff
        .insert(replace_rand_id.clone(), (1, after_grace + 30.0));
    d3.announced_cooldowns.insert("stale".into(), T as i64);
    assert!(!d3.challenges.is_empty());
    assert!(!d3.random_backoff.is_empty());
    assert!(!d3.challenge_requests.is_empty());
    assert!(!d3.announced_cooldowns.is_empty());

    let r = d3.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                ..Default::default()
            },
            mode: ImportMode::Replace,
            import_stats: false,
        },
        after_session,
    );
    assert!(r.ok, "{:?}", r.error);
    assert!(d3.challenges.is_empty());
    assert!(d3.random_backoff.is_empty());
    assert!(d3.challenge_requests.is_empty());
    assert!(d3.announced_cooldowns.is_empty());
}

#[test]
fn import_password_preserve_on_merge_and_downgrade_on_replace_and_expired_protect_until() {
    let (password, _) = test_password();
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Vault".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Password,
            ..Default::default()
        },
        Some(&password),
    );
    let original_hash = d.p.blocks[0].password_hash.clone();
    assert!(!original_hash.is_empty());

    // 1. Merge matching by case-insensitive name keeps existing password hash without warning.
    let merge_keep_pw = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: None,
            config: BlockConfig {
                name: "vault".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                lock: LockKind::Password,
                ..Default::default()
            },
            had_password: true,
        }],
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: merge_keep_pw,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 1.0,
    );
    assert!(r.ok, "{:?}", r.error);
    let report: ImportReport = serde_json::from_value(r.data).unwrap();
    assert_eq!(report.blocks_updated, 1);
    assert!(report.warnings.is_empty());
    assert_eq!(d.p.blocks[0].id, id);
    assert_eq!(d.p.blocks[0].config.lock, LockKind::Password);
    assert_eq!(d.p.blocks[0].password_hash, original_hash);
    assert_eq!(d.p.blocks[0].config.websites, vec!["reddit.com", "x.com"]);

    // 2. Merge changing lock away from Password clears password_hash and stale guesses,
    // and expired protect_until is normalized to 0.0.
    d.p.guesses.insert(id.clone(), (3, T + 60.0));
    let merge_leave_pw = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Vault".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                lock: LockKind::Strict,
                protect_until: T - 10.0,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: merge_leave_pw,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 2.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].config.lock, LockKind::Strict);
    assert_eq!(d.p.blocks[0].config.protect_until, 0.0);
    assert!(d.p.blocks[0].password_hash.is_empty());
    assert!(!d.p.guesses.contains_key(&id));

    // 3. Replace with a Password block downgrades to None, clears protect_until, and warns.
    let replace_pw = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(id),
            config: BlockConfig {
                name: "Vault".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Password,
                protect_until: T + DAY,
                ..Default::default()
            },
            had_password: true,
        }],
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: replace_pw,
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T + 3.0,
    );
    assert!(r.ok, "{:?}", r.error);
    let report: ImportReport = serde_json::from_value(r.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.warnings.len(), 1);
    assert!(report.warnings[0].contains("Vault"));
    assert_eq!(d.p.blocks[0].config.lock, LockKind::None);
    assert_eq!(d.p.blocks[0].config.protect_until, 0.0);
    assert!(d.p.blocks[0].password_hash.is_empty());
}

#[test]
fn import_updates_protect_boot_id_and_pomodoro_cycle_start_parity() {
    // 1. Merge: protect_boot_id refreshes only when protect_until changes to a future timestamp.
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-new".into(),
        Capabilities::all("test"),
    );
    let prot_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Protected".into(),
                    websites: vec!["reddit.com".into()],
                    lock: LockKind::Restart,
                    protect_until: T + DAY,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    d.p.blocks[0].rt.protect_boot_id = "boot-old".into();

    let same_protect = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(prot_id.clone()),
            config: BlockConfig {
                name: "Protected".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                lock: LockKind::Restart,
                protect_until: T + DAY,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: same_protect,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 5.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].rt.protect_boot_id, "boot-old");

    let extended_protect = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(prot_id),
            config: BlockConfig {
                name: "Protected".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                lock: LockKind::Restart,
                protect_until: T + 2.0 * DAY,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: extended_protect,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 10.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].rt.protect_boot_id, "boot-new");

    // 2. Merge: Pomodoro cycle_start is preserved when config is unchanged and reset when changed.
    let (mut dp, pomo_id) = daemon_with(
        BlockConfig {
            name: "Focus".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::None,
            break_every: 25,
            break_length: 5,
            ..Default::default()
        },
        None,
    );
    assert!(
        dp.handle(
            Request::StartBlock {
                id: pomo_id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let initial_cycle_start = dp.p.blocks[0].rt.cycle_start;
    assert_eq!(initial_cycle_start, T);

    let same_pomo = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(pomo_id.clone()),
            config: BlockConfig {
                name: "Focus".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                lock: LockKind::None,
                break_every: 25,
                break_length: 5,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: dp.p.settings.clone(),
        ..Default::default()
    };
    let r = dp.handle(
        Request::ImportConfig {
            bundle: same_pomo,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 120.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(dp.p.blocks[0].rt.cycle_start, initial_cycle_start);

    let changed_pomo = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(pomo_id),
            config: BlockConfig {
                name: "Focus".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                lock: LockKind::None,
                break_every: 30,
                break_length: 5,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: dp.p.settings.clone(),
        ..Default::default()
    };
    let r = dp.handle(
        Request::ImportConfig {
            bundle: changed_pomo,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 180.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(dp.p.blocks[0].rt.cycle_start, T + 180.0);

    // 3. Replace sets protect_boot_id for newly added protected blocks.
    let mut dr = Daemon::new(
        Persisted::default(),
        "boot-replace".into(),
        Capabilities::all("test"),
    );
    let r = dr.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                blocks: vec![ExportBlock {
                    id: None,
                    config: BlockConfig {
                        name: "Replaced".into(),
                        websites: vec!["reddit.com".into()],
                        lock: LockKind::Restart,
                        protect_until: T + DAY,
                        ..Default::default()
                    },
                    had_password: false,
                }],
                ..Default::default()
            },
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(dr.p.blocks[0].rt.protect_boot_id, "boot-replace");
}

#[test]
fn import_merge_skips_unlocked_weakening_for_same_bundle_duplicates_and_refuses_commitment_weakening()
 {
    // 1. Newly staged active unlocked block updated again in the same Merge bundle skips cooldown.
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let dup_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "Fresh".into(),
                    websites: vec!["a.com".into(), "b.com".into()],
                    lock: LockKind::None,
                    schedule_enabled: true,
                    schedule: vec![[0, WEEK_MINUTES]],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "fresh".into(),
                    websites: vec!["a.com".into()],
                    lock: LockKind::None,
                    schedule_enabled: true,
                    schedule: vec![[0, WEEK_MINUTES]],
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        ..Default::default()
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: dup_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let report: ImportReport = serde_json::from_value(r.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.blocks_updated, 1);
    assert_eq!(d.p.blocks.len(), 1);
    assert_eq!(d.p.blocks[0].config.websites, vec!["a.com"]);

    // 2. Commitment-locked block refuses weakening during Merge import.
    let now_mow = deepwork_core::model::minute_of_week(T) as u32;
    let start_mow = (now_mow + 5) % WEEK_MINUTES;
    let end_mow = (start_mow + 60) % WEEK_MINUTES;
    let committed_schedule = if start_mow < end_mow {
        vec![[start_mow, end_mow]]
    } else {
        vec![[start_mow, WEEK_MINUTES], [0, end_mow]]
    };
    let (mut dc, cid) = daemon_with(
        BlockConfig {
            name: "Committed".into(),
            websites: vec!["reddit.com".into(), "x.com".into()],
            lock: LockKind::Strict,
            schedule_enabled: true,
            schedule: committed_schedule.clone(),
            ..Default::default()
        },
        None,
    );
    let weak_committed = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(cid),
            config: BlockConfig {
                name: "Committed".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Strict,
                schedule_enabled: true,
                schedule: committed_schedule,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: dc.p.settings.clone(),
        ..Default::default()
    };
    let r = dc.handle(
        Request::ImportConfig {
            bundle: weak_committed,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert!(
        r.error.as_deref().unwrap_or("").contains("committed"),
        "{:?}",
        r.error
    );
}

#[test]
fn import_replace_and_merge_protect_usage_metering_unlocked_blocks() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let list_r = d.handle(
        Request::CreateCustomList {
            list: CustomList {
                id: String::new(),
                name: "Distractions".into(),
                websites: vec!["reddit.com".into(), "x.com".into()],
                source_url: None,
                last_refreshed: None,
            },
        },
        T,
    );
    assert!(list_r.ok, "{:?}", list_r.error);
    let list_id = list_r.data.as_str().unwrap().to_string();

    let b_r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Metered".into(),
                websites: vec!["youtube.com".into()],
                lists: vec![list_id.clone()],
                lock: LockKind::None,
                usage_limit_enabled: true,
                usage_limit_minutes: 30,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(b_r.ok, "{:?}", b_r.error);
    let b_id = b_r.data.as_str().unwrap().to_string();

    let zone = d.effective_zone();
    d.p.blocks[0]
        .rt
        .usage_used
        .insert(deepwork_core::model::today_key_in(T, &zone), 120.0);
    assert!(!d.p.blocks[0].in_window(T));
    assert!(d.p.blocks[0].usage_metering_protected_in(T, &zone));

    // 1. Replace mode must refuse while the unlocked block is actively metering usage.
    let replace_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let r_replace = d.handle(
        Request::ImportConfig {
            bundle: replace_bundle,
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T + 5.0,
    );
    assert!(!r_replace.ok);
    assert_eq!(r_replace.error_code, Some(ErrorCode::Locked));

    // 2. Merge mode weakening the custom list must require an exit cooldown.
    let weak_list_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        custom_lists: vec![CustomList {
            id: list_id.clone(),
            name: "Distractions".into(),
            websites: vec!["reddit.com".into()],
            source_url: None,
            last_refreshed: None,
        }],
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let r_list_arm = d.handle(
        Request::ImportConfig {
            bundle: weak_list_bundle.clone(),
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 10.0,
    );
    assert!(!r_list_arm.ok);
    assert_eq!(r_list_arm.error_code, Some(ErrorCode::Cooldown));

    let r_list_ok = d.handle(
        Request::ImportConfig {
            bundle: weak_list_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 10.0 + EXIT_COOLDOWN_SECONDS,
    );
    assert!(r_list_ok.ok, "{:?}", r_list_ok.error);

    // 3. Merge mode weakening the block's own websites must also require an exit cooldown.
    let weak_block_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(b_id),
            config: BlockConfig {
                name: "Metered".into(),
                websites: vec![],
                lists: vec![list_id],
                lock: LockKind::None,
                usage_limit_enabled: true,
                usage_limit_minutes: 30,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let t_blk = T + 100.0;
    let r_blk_arm = d.handle(
        Request::ImportConfig {
            bundle: weak_block_bundle.clone(),
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t_blk,
    );
    assert!(!r_blk_arm.ok);
    assert_eq!(r_blk_arm.error_code, Some(ErrorCode::Cooldown));

    let r_blk_ok = d.handle(
        Request::ImportConfig {
            bundle: weak_block_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        t_blk + EXIT_COOLDOWN_SECONDS,
    );
    assert!(r_blk_ok.ok, "{:?}", r_blk_ok.error);
}

#[test]
fn import_replace_and_merge_honor_pinned_timezone() {
    let east = fixed_zone(utc_offset(&system_zone(), T) + 5 * 3600);
    let m = deepwork_core::model::minute_of_week_in(T, &east) as u32;
    assert!(m >= 60 && m + 60 <= WEEK_MINUTES);

    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "PinnedSched".into(),
            websites: vec!["reddit.com".into(), "x.com".into()],
            schedule: vec![[m - 60, m + 60]],
            schedule_enabled: true,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(d.p.blocks[0].sched_window_in(T, &east).is_some());
    assert!(d.p.blocks[0].sched_window(T).is_none());
    d.zone = Some(east);

    // Replace mode must refuse while active in the pinned zone.
    let r_replace = d.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                settings: d.p.settings.clone(),
                ..Default::default()
            },
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T + 1.0,
    );
    assert!(!r_replace.ok);
    assert_eq!(r_replace.error_code, Some(ErrorCode::Locked));

    // Merge mode weakening the block must require an exit cooldown in the pinned zone.
    let weak_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        blocks: vec![ExportBlock {
            id: Some(id),
            config: BlockConfig {
                name: "PinnedSched".into(),
                websites: vec!["reddit.com".into()],
                schedule: vec![[m - 60, m + 60]],
                schedule_enabled: true,
                lock: LockKind::None,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: d.p.settings.clone(),
        ..Default::default()
    };
    let r_merge_arm = d.handle(
        Request::ImportConfig {
            bundle: weak_bundle.clone(),
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 2.0,
    );
    assert!(!r_merge_arm.ok);
    assert_eq!(r_merge_arm.error_code, Some(ErrorCode::Cooldown));

    let r_merge_ok = d.handle(
        Request::ImportConfig {
            bundle: weak_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 2.0 + EXIT_COOLDOWN_SECONDS,
    );
    assert!(r_merge_ok.ok, "{:?}", r_merge_ok.error);
}

#[test]
fn import_rejects_invalid_stats_date_keys_and_block_ids() {
    use deepwork_core::protocol::BlockDayStats;

    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    d.p.stats.insert(
        "2026-01-10".into(),
        DayStats {
            focus_seconds: 120.0,
            ..Default::default()
        },
    );
    let orig_stats = d.p.stats.clone();

    for bad_date in [
        "=1+1",
        "+2026-01-01",
        "-0001-01-01",
        "2026-02-30",
        "2026-1-1",
        " 2026-01-01",
    ] {
        let bundle = ExportBundle {
            format_version: EXPORT_FORMAT_VERSION,
            stats: Some(BTreeMap::from([(
                bad_date.into(),
                DayStats {
                    focus_seconds: 60.0,
                    ..Default::default()
                },
            )])),
            ..Default::default()
        };
        let r = d.handle(
            Request::ImportConfig {
                bundle,
                mode: ImportMode::Replace,
                import_stats: true,
            },
            T,
        );
        assert!(!r.ok, "expected rejection for stats date key {bad_date:?}");
        assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));
        assert_eq!(d.p.stats, orig_stats);
    }

    // Invalid per-block stats key (formula-prefixed) is also rejected atomically.
    let bad_block_stats = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        stats: Some(BTreeMap::from([(
            "2026-01-11".into(),
            DayStats {
                focus_seconds: 60.0,
                blocks: BTreeMap::from([(
                    "=1+1".into(),
                    BlockDayStats {
                        focus_seconds: 60.0,
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        )])),
        ..Default::default()
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: bad_block_stats,
            mode: ImportMode::Replace,
            import_stats: true,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));
    assert_eq!(d.p.stats, orig_stats);
}

#[test]
fn import_rejects_invalid_session_ids_and_allows_safe_ids() {
    use deepwork_core::protocol::{FREEZE_SESSION_BLOCK_ID, SessionRecord, SessionTrigger};

    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );

    let make_rec = |id: &str, block_id: &str| SessionRecord {
        id: id.into(),
        block_id: block_id.into(),
        block_name: "Work".into(),
        trigger: SessionTrigger::Manual,
        start_ts: T - 600.0,
        end_ts: Some(T - 60.0),
        focus_seconds: 540.0,
        blocked_count: 1,
        note: String::new(),
    };

    let long_id = "a".repeat(129);
    for (bad_id, bad_block_id) in [
        ("=1+1", "b1"),
        ("+1+1", "b1"),
        ("-1+1", "b1"),
        ("@cmd", "b1"),
        ("bad id", "b1"),
        ("", "b1"),
        (long_id.as_str(), "b1"),
        ("000019c5a1b20-000001", "=1+1"),
        ("000019c5a1b20-000001", "+1+1"),
        ("000019c5a1b20-000001", "-1+1"),
        ("000019c5a1b20-000001", ""),
        ("000019c5a1b20-000001", "bad/block"),
    ] {
        let bundle = ExportBundle {
            format_version: EXPORT_FORMAT_VERSION,
            sessions: Some(vec![make_rec(bad_id, bad_block_id)]),
            ..Default::default()
        };
        let r = d.handle(
            Request::ImportConfig {
                bundle,
                mode: ImportMode::Replace,
                import_stats: true,
            },
            T,
        );
        assert!(
            !r.ok,
            "expected rejection for session id={bad_id:?}, block_id={bad_block_id:?}"
        );
        assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));
        assert!(d.sessions.is_empty());
    }

    // Valid daemon-generated session IDs, UUID/slug block IDs, and FREEZE_SESSION_BLOCK_ID succeed.
    let valid_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        stats: Some(BTreeMap::from([(
            "2026-01-12".into(),
            DayStats {
                focus_seconds: 540.0,
                ..Default::default()
            },
        )])),
        sessions: Some(vec![
            make_rec("000019c5a1b20-000001", "ab12cd34ef56"),
            make_rec("000019c5a1b20-000002", FREEZE_SESSION_BLOCK_ID),
            make_rec("sess_3", "__freeze__"),
        ]),
        ..Default::default()
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: valid_bundle,
            mode: ImportMode::Replace,
            import_stats: true,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.sessions.len(), 3);
    assert!(d.p.stats.contains_key("2026-01-12"));
}

#[test]
fn import_merge_guards_metering_and_block_page_settings_and_locked_block_pages() {
    let base_settings = Settings {
        idle_timeout_minutes: 5,
        foreground_app_metering: false,
        block_message: "Keep going".into(),
        block_quotes: vec!["Focus".into()],
        redirect_url: "https://tasks.example.com".into(),
        ..Settings::default()
    };

    // 1. Usage-metering-protected unlocked block rejects weakening global
    // settings via ImportConfig, while allowing stricter metering settings.
    let (mut dm, _) = daemon_with(
        BlockConfig {
            name: "Metered".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::None,
            usage_limit_enabled: true,
            usage_limit_minutes: 30,
            ..Default::default()
        },
        None,
    );
    dm.p.settings = base_settings.clone();
    let today = deepwork_core::model::today_key_in(T, &dm.effective_zone());
    dm.p.blocks[0].rt.usage_used.insert(today, 30.0);

    for (label, weak_settings) in [
        (
            "shorter idle timeout",
            Settings {
                idle_timeout_minutes: 2,
                ..base_settings.clone()
            },
        ),
        (
            "enable foreground app metering",
            Settings {
                foreground_app_metering: true,
                ..base_settings.clone()
            },
        ),
        (
            "global block message",
            Settings {
                block_message: "Changed".into(),
                ..base_settings.clone()
            },
        ),
        (
            "global block quotes",
            Settings {
                block_quotes: vec!["Changed".into()],
                ..base_settings.clone()
            },
        ),
        (
            "global redirect URL",
            Settings {
                redirect_url: "https://other.example.com".into(),
                ..base_settings.clone()
            },
        ),
    ] {
        let r = dm.handle(
            Request::ImportConfig {
                bundle: ExportBundle {
                    format_version: EXPORT_FORMAT_VERSION,
                    settings: weak_settings,
                    ..Default::default()
                },
                mode: ImportMode::Merge,
                import_stats: false,
            },
            T,
        );
        assert!(
            !r.ok && r.error_code == Some(ErrorCode::Locked),
            "expected {label} import to be rejected as Locked, got {r:?}"
        );
    }

    // Strengthening idle_timeout_minutes to 0 during merge succeeds.
    let r_strict = dm.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                settings: Settings {
                    idle_timeout_minutes: 0,
                    ..base_settings.clone()
                },
                ..Default::default()
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(r_strict.ok, "{:?}", r_strict.error);
    assert_eq!(dm.p.settings.idle_timeout_minutes, 0);

    // 2. Frozen daemon rejects weakening metering/block-page settings via import.
    let mut df = Daemon::new(
        Persisted {
            settings: base_settings.clone(),
            ..Persisted::default()
        },
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert!(df.handle(Request::Freeze { minutes: 10 }, T).ok);
    let r_frozen = df.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                settings: Settings {
                    block_message: "Bypassed".into(),
                    ..base_settings.clone()
                },
                ..Default::default()
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 1.0,
    );
    assert!(!r_frozen.ok && r_frozen.error_code == Some(ErrorCode::Locked));

    // 3. Locked block rejects per-block block_message and redirect_url edits
    // during ImportMode::Merge.
    let locked_cfg = BlockConfig {
        name: "Locked".into(),
        websites: vec!["reddit.com".into()],
        lock: LockKind::Strict,
        protect_until: T + DAY,
        block_message: "Original".into(),
        redirect_url: "https://original.example.com".into(),
        ..Default::default()
    };
    let (mut dl, lid) = daemon_with(locked_cfg.clone(), None);
    let r_msg = dl.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                blocks: vec![ExportBlock {
                    id: Some(lid.clone()),
                    config: BlockConfig {
                        block_message: "Tampered".into(),
                        ..locked_cfg.clone()
                    },
                    had_password: false,
                }],
                settings: dl.p.settings.clone(),
                ..Default::default()
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r_msg.ok && r_msg.error_code == Some(ErrorCode::Locked));
    assert!(
        r_msg
            .error
            .as_deref()
            .unwrap_or("")
            .contains("change the block message"),
        "{:?}",
        r_msg.error
    );

    let r_redir = dl.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                blocks: vec![ExportBlock {
                    id: Some(lid),
                    config: BlockConfig {
                        redirect_url: "https://tampered.example.com".into(),
                        ..locked_cfg
                    },
                    had_password: false,
                }],
                settings: dl.p.settings.clone(),
                ..Default::default()
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r_redir.ok && r_redir.error_code == Some(ErrorCode::Locked));
    assert!(
        r_redir
            .error
            .as_deref()
            .unwrap_or("")
            .contains("change the redirect URL"),
        "{:?}",
        r_redir.error
    );

    // 4. Commitment-locked block also rejects per-block block_message and
    // redirect_url edits during ImportMode::Merge.
    let now_mow = deepwork_core::model::minute_of_week(T) as u32;
    let start_mow = (now_mow + 5) % WEEK_MINUTES;
    let end_mow = (start_mow + 60) % WEEK_MINUTES;
    let committed_schedule = if start_mow < end_mow {
        vec![[start_mow, end_mow]]
    } else {
        vec![[start_mow, WEEK_MINUTES], [0, end_mow]]
    };
    let committed_cfg = BlockConfig {
        name: "CommittedPage".into(),
        websites: vec!["reddit.com".into()],
        lock: LockKind::Strict,
        schedule_enabled: true,
        schedule: committed_schedule,
        block_message: "Committed".into(),
        redirect_url: "https://committed.example.com".into(),
        ..Default::default()
    };
    let (mut dc, cid) = daemon_with(committed_cfg.clone(), None);
    let r_comm = dc.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                blocks: vec![ExportBlock {
                    id: Some(cid),
                    config: BlockConfig {
                        block_message: "Changed".into(),
                        redirect_url: "https://changed.example.com".into(),
                        ..committed_cfg
                    },
                    had_password: false,
                }],
                settings: dc.p.settings.clone(),
                ..Default::default()
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r_comm.ok && r_comm.error_code == Some(ErrorCode::Locked));
    assert!(
        r_comm
            .error
            .as_deref()
            .unwrap_or("")
            .contains("change the block message"),
        "{:?}",
        r_comm.error
    );

    // 5. Unlocked active block allows per-block block_message and redirect_url
    // edits during ImportMode::Merge (matching Daemon::update).
    let unlocked_cfg = BlockConfig {
        name: "UnlockedActive".into(),
        websites: vec!["reddit.com".into()],
        lock: LockKind::None,
        block_message: "Before".into(),
        redirect_url: "https://before.example.com".into(),
        ..Default::default()
    };
    let (mut du, uid) = daemon_with(unlocked_cfg.clone(), None);
    assert!(
        du.handle(
            Request::StartBlock {
                id: uid.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let r_unlocked = du.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                blocks: vec![ExportBlock {
                    id: Some(uid),
                    config: BlockConfig {
                        block_message: "After".into(),
                        redirect_url: "https://after.example.com".into(),
                        ..unlocked_cfg
                    },
                    had_password: false,
                }],
                settings: du.p.settings.clone(),
                ..Default::default()
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T + 1.0,
    );
    assert!(r_unlocked.ok, "{:?}", r_unlocked.error);
    assert_eq!(du.p.blocks[0].config.block_message, "After");
    assert_eq!(
        du.p.blocks[0].config.redirect_url,
        "https://after.example.com"
    );
}

use super::*;

fn daemon_with_caps(caps: Capabilities) -> Daemon {
    Daemon::new(Persisted::default(), "boot-1".into(), caps)
}

#[test]
fn scheduled_freeze_activates_plan_status_and_lock_guards() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let m = minute_of_week_in(T, &system_zone()).floor() as u32;
    assert!(m >= 120 && m + 120 <= WEEK_MINUTES);
    let win_start = m + 10;
    let win_end = m + 70; // 60-minute window starting 10 min after T

    let settings = Settings {
        freeze_schedule: vec![[win_start, win_end]],
        freeze_schedule_enabled: true,
        ..Settings::default()
    };
    let r = d.handle(Request::SetSettings { settings }, T);
    assert!(r.ok, "{:?}", r.error);

    // Before the window starts: not frozen.
    let plan_before = d.tick(T, 1.0, 1.0);
    assert!(!plan_before.frozen);
    assert_eq!(d.status(T).frozen_until, 0.0);

    // Inside the window: Plan.frozen is true and Status.frozen_until reports window end.
    let inside = T + 15.0 * 60.0;
    let plan_inside = d.tick(inside, 1.0, 1.0);
    assert!(plan_inside.frozen);
    let st = d.status(inside);
    assert!(st.frozen_until > inside);
    assert!((st.frozen_until - (T + 70.0 * 60.0)).abs() < 60.0);

    // Disabling or shrinking the freeze schedule while frozen is refused with Locked.
    let disable_res = d.handle(
        Request::SetSettings {
            settings: Settings {
                freeze_schedule: vec![[win_start, win_end]],
                freeze_schedule_enabled: false,
                ..Settings::default()
            },
        },
        inside,
    );
    assert!(!disable_res.ok);
    assert_eq!(disable_res.error_code, Some(ErrorCode::Locked));

    let shrink_res = d.handle(
        Request::SetSettings {
            settings: Settings {
                freeze_schedule: vec![[win_start, win_end - 30]],
                freeze_schedule_enabled: true,
                ..Settings::default()
            },
        },
        inside,
    );
    assert!(!shrink_res.ok);
    assert_eq!(shrink_res.error_code, Some(ErrorCode::Locked));

    // ImportMode::Replace is refused during an active scheduled freeze.
    let replace_res = d.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                ..Default::default()
            },
            mode: ImportMode::Replace,
            import_stats: false,
        },
        inside,
    );
    assert!(!replace_res.ok);
    assert_eq!(replace_res.error_code, Some(ErrorCode::Locked));

    // Manual freeze extending past the scheduled window wins in effective frozen_until.
    assert!(d.handle(Request::Freeze { minutes: 120 }, inside).ok);
    let st_ext = d.status(inside);
    assert!(st_ext.frozen_until >= inside + 120.0 * 60.0 - 1.0);

    // After both expire, freeze ends and thawed event is emitted.
    let after = inside + 130.0 * 60.0;
    let plan_after = d.tick(after, 1.0, 1.0);
    assert!(!plan_after.frozen);
    assert!(d.events.iter().any(|e| e.kind == "thawed"));
}

#[test]
fn scheduled_freeze_emits_advance_warnings_and_suppresses_duplicates_on_clock_jump() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    // Pick a base time aligned to an exact minute boundary.
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 90 <= WEEK_MINUTES);
    let start_min = m + 10;
    let end_min = m + 70;

    let r = d.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![5, 1],
                freeze_schedule: vec![[start_min, end_min]],
                freeze_schedule_enabled: true,
                ..Settings::default()
            },
        },
        base,
    );
    assert!(r.ok, "{:?}", r.error);

    // 7 minutes before start: no warning yet.
    d.tick(base + 3.0 * 60.0, 1.0, 1.0);
    assert!(warning_events(&d).is_empty());

    // 5 minutes before start: emits one 5-minute warning.
    d.tick(base + 5.0 * 60.0, 1.0, 1.0);
    let evs = warning_events(&d);
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].title, "Freeze starts soon");
    assert!(evs[0].body.contains("5 minutes"), "body: {}", evs[0].body);

    // Another tick 10s later: deduplicated, still 1 warning.
    d.tick(base + 5.0 * 60.0 + 10.0, 10.0, 10.0);
    assert_eq!(warning_events(&d).len(), 1);

    // Clock jump straight into the 1-minute warning window suppresses the alert.
    d.tick(base + 9.0 * 60.0, 230.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);

    // Subsequent normal tick inside the same 1-minute window stays deduplicated.
    d.tick(base + 9.0 * 60.0 + 5.0, 5.0, 5.0);
    assert_eq!(warning_events(&d).len(), 1);
}

#[test]
fn skip_next_freeze_suppresses_only_upcoming_window_and_refuses_while_frozen() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 240 <= WEEK_MINUTES);

    // Two windows: [m+10, m+70] and [m+130, m+190].
    let r = d.handle(
        Request::SetSettings {
            settings: Settings {
                freeze_schedule: vec![[m + 10, m + 70], [m + 130, m + 190]],
                freeze_schedule_enabled: true,
                ..Settings::default()
            },
        },
        base,
    );
    assert!(r.ok, "{:?}", r.error);

    // Skip 5 minutes before the first window starts.
    let before = base + 5.0 * 60.0;
    let skip_res = d.handle(Request::SkipNextFreeze, before);
    assert!(skip_res.ok, "{:?}", skip_res.error);
    let skip_until = skip_res.data.as_f64().unwrap();
    assert!((skip_until - (base + 70.0 * 60.0)).abs() < 60.0);
    assert_eq!(d.status(before).freeze_skip_until, skip_until);

    // Calling skip again while already skipped is refused.
    let double_skip = d.handle(Request::SkipNextFreeze, before + 10.0);
    assert!(!double_skip.ok);

    // During the first window: skipped, so NOT frozen.
    let during_first = base + 30.0 * 60.0;
    let plan1 = d.tick(during_first, 1.0, 1.0);
    assert!(!plan1.frozen);
    assert_eq!(d.status(during_first).frozen_until, 0.0);

    // After the first window ends, skip expires; during the second window, freeze runs!
    let during_second = base + 140.0 * 60.0;
    let plan2 = d.tick(during_second, 1.0, 1.0);
    assert!(plan2.frozen);
    assert!(d.status(during_second).frozen_until > during_second);

    // Calling skip during an active freeze is refused with Locked.
    let skip_active = d.handle(Request::SkipNextFreeze, during_second);
    assert!(!skip_active.ok);
    assert_eq!(skip_active.error_code, Some(ErrorCode::Locked));
}

#[test]
fn unsupported_platform_rejects_freeze_schedule_and_skip() {
    let mut caps = Capabilities::all("Windows");
    caps.freeze = false;
    let mut d = daemon_with_caps(caps);

    let enable_res = d.handle(
        Request::SetSettings {
            settings: Settings {
                freeze_schedule: vec![[60, 120]],
                freeze_schedule_enabled: true,
                ..Settings::default()
            },
        },
        T,
    );
    assert!(!enable_res.ok);
    assert_eq!(enable_res.error_code, Some(ErrorCode::Unsupported));

    let skip_res = d.handle(Request::SkipNextFreeze, T);
    assert!(!skip_res.ok);
    assert_eq!(skip_res.error_code, Some(ErrorCode::Unsupported));

    // Unrelated settings updates (e.g. warning_minutes) still succeed on Windows.
    let ok_res = d.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![10, 2],
                ..Settings::default()
            },
        },
        T,
    );
    assert!(ok_res.ok, "{:?}", ok_res.error);
}

#[test]
fn export_and_import_preserve_freeze_schedule_and_respect_freeze_lock() {
    let mut src = daemon_with_caps(Capabilities::all("Linux"));
    let settings = Settings {
        freeze_schedule: vec![[60, 180], [1500, 1620]],
        freeze_schedule_enabled: true,
        ..Settings::default()
    };
    assert!(
        src.handle(
            Request::SetSettings {
                settings: settings.clone()
            },
            T
        )
        .ok
    );

    let export_res = src.handle(
        Request::ExportConfig {
            include_stats: false,
        },
        T,
    );
    assert!(export_res.ok);
    let bundle: ExportBundle = serde_json::from_value(export_res.data).unwrap();
    assert_eq!(bundle.settings.freeze_schedule, settings.freeze_schedule);
    assert!(bundle.settings.freeze_schedule_enabled);

    let mut dst = daemon_with_caps(Capabilities::all("Linux"));
    let import_res = dst.handle(
        Request::ImportConfig {
            bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(import_res.ok, "{:?}", import_res.error);
    assert_eq!(dst.p.settings.freeze_schedule, settings.freeze_schedule);
    assert!(dst.p.settings.freeze_schedule_enabled);
}

#[test]
fn clock_jump_shifts_freeze_skip_until_and_preserves_active_scheduled_freeze() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 180 <= WEEK_MINUTES);

    assert!(
        d.handle(
            Request::SetSettings {
                settings: Settings {
                    freeze_schedule: vec![[m + 10, m + 70]],
                    freeze_schedule_enabled: true,
                    ..Settings::default()
                },
            },
            base,
        )
        .ok
    );

    // Enter scheduled freeze at base + 20 min (50 min remaining).
    let active_t = base + 20.0 * 60.0;
    assert!(d.tick(active_t, 1.0, 1.0).frozen);

    // Jump wall clock forward by 2 hours while only 1 second of monotonic time passed.
    let jumped_t = active_t + 7200.0;
    let plan = d.tick(jumped_t, 7200.0, 1.0);
    assert!(
        plan.frozen,
        "forward clock jump must not escape an active scheduled freeze"
    );
    assert!(d.p.frozen_until >= jumped_t + 49.0 * 60.0);
}

#[test]
fn backward_clock_jump_preserves_active_scheduled_freeze_and_respects_skip() {
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 180 <= WEEK_MINUTES);

    // 1. Active scheduled freeze stays frozen for its remaining duration after a backward jump.
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    assert!(
        d.handle(
            Request::SetSettings {
                settings: Settings {
                    freeze_schedule: vec![[m + 10, m + 70]],
                    freeze_schedule_enabled: true,
                    ..Settings::default()
                },
            },
            base,
        )
        .ok
    );

    // Enter scheduled freeze at base + 20 min (50 min remaining).
    let active_t = base + 20.0 * 60.0;
    assert!(d.tick(active_t, 1.0, 1.0).frozen);

    // Jump wall clock backward by 2 hours while only 1 second of monotonic time passed.
    let jumped_t = active_t - 7200.0 + 1.0;
    let plan = d.tick(jumped_t, -7200.0 + 1.0, 1.0);
    assert!(
        plan.frozen,
        "backward clock jump must not escape an active scheduled freeze"
    );
    assert!(
        d.p.frozen_until >= jumped_t + 49.0 * 60.0,
        "frozen_until should preserve remaining duration, got {}",
        d.p.frozen_until - jumped_t
    );
    assert!(d.status(jumped_t).frozen_until >= jumped_t + 49.0 * 60.0);

    // Thaws after the remaining 50 minutes elapse.
    let after_t = jumped_t + 51.0 * 60.0;
    assert!(!d.tick(after_t, 51.0 * 60.0, 51.0 * 60.0).frozen);
    assert_eq!(d.status(after_t).frozen_until, 0.0);

    // 2. Skipped scheduled freeze stays unfrozen on a backward jump.
    let mut d_skip = daemon_with_caps(Capabilities::all("Linux"));
    assert!(
        d_skip
            .handle(
                Request::SetSettings {
                    settings: Settings {
                        freeze_schedule: vec![[m + 10, m + 70]],
                        freeze_schedule_enabled: true,
                        ..Settings::default()
                    },
                },
                base,
            )
            .ok
    );
    assert!(d_skip.handle(Request::SkipNextFreeze, base + 5.0 * 60.0).ok);
    assert!(!d_skip.tick(active_t, 1.0, 1.0).frozen);

    let plan_skip = d_skip.tick(jumped_t, -7200.0 + 1.0, 1.0);
    assert!(
        !plan_skip.frozen,
        "skipped scheduled freeze must stay unfrozen on backward jump"
    );
    assert_eq!(d_skip.p.frozen_until, 0.0);
}

#[test]
fn scheduled_freeze_blocks_merge_edits_but_allows_add_and_skip() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let block_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Existing".into(),
                    websites: vec!["reddit.com".into()],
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

    let m = minute_of_week_in(T, &system_zone()).floor() as u32;
    assert!(m >= 120 && m + 120 <= WEEK_MINUTES);
    let win_start = m + 10;
    let win_end = m + 70;
    let settings = Settings {
        freeze_schedule: vec![[win_start, win_end]],
        freeze_schedule_enabled: true,
        ..Settings::default()
    };
    assert!(
        d.handle(
            Request::SetSettings {
                settings: settings.clone()
            },
            T
        )
        .ok
    );

    let inside = T + 15.0 * 60.0;
    assert!(d.tick(inside, 1.0, 1.0).frozen);
    let snapshot_blocks = d.p.blocks.clone();

    // Editing an existing block via ImportMode::Merge during a scheduled freeze is refused.
    let edit_res = d.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                exported_at: None,
                deepwork_version: None,
                blocks: vec![ExportBlock {
                    id: Some(block_id.clone()),
                    config: BlockConfig {
                        name: "Existing".into(),
                        websites: vec!["reddit.com".into(), "x.com".into()],
                        ..Default::default()
                    },
                    had_password: false,
                }],
                custom_lists: vec![],
                settings: settings.clone(),
                stats: None,
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        inside,
    );
    assert!(!edit_res.ok);
    assert_eq!(edit_res.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks, snapshot_blocks);

    // Skipping the unchanged block and adding a new block via Merge still succeeds.
    let add_skip_res = d.handle(
        Request::ImportConfig {
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                exported_at: None,
                deepwork_version: None,
                blocks: vec![
                    ExportBlock {
                        id: Some(block_id),
                        config: BlockConfig {
                            name: "Existing".into(),
                            websites: vec!["reddit.com".into()],
                            ..Default::default()
                        },
                        had_password: false,
                    },
                    ExportBlock {
                        id: None,
                        config: BlockConfig {
                            name: "Added".into(),
                            websites: vec!["youtube.com".into()],
                            ..Default::default()
                        },
                        had_password: false,
                    },
                ],
                custom_lists: vec![],
                settings,
                stats: None,
            },
            mode: ImportMode::Merge,
            import_stats: false,
        },
        inside,
    );
    assert!(add_skip_res.ok, "{:?}", add_skip_res.error);
    let report: ImportReport = serde_json::from_value(add_skip_res.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.blocks_skipped, 1);
    assert_eq!(report.blocks_updated, 0);
    assert_eq!(d.p.blocks.len(), 2);
}

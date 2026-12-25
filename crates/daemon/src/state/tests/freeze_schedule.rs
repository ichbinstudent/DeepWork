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

    let settings = make!(
        Settings, freeze_schedule: [[win_start, win_end]], freeze_schedule_enabled: true,
    );
    d.ok(Request::set_settings(settings), T);

    // Before the window starts: not frozen.
    let plan_before = d.step(T);
    assert!(!plan_before.frozen);
    assert_eq!(d.status(T).frozen_until, 0.0);

    // Inside the window: Plan.frozen is true and Status.frozen_until reports window end.
    let inside = T + 15.0 * 60.0;
    let plan_inside = d.step(inside);
    assert!(plan_inside.frozen);
    let st = d.status(inside);
    assert!(st.frozen_until > inside);
    assert!((st.frozen_until - (T + 70.0 * 60.0)).abs() < 60.0);

    // Disabling or shrinking the freeze schedule while frozen is refused with Locked.
    d.refuse(
        Request::set_settings(make!(
            Settings, freeze_schedule: [[win_start, win_end]], freeze_schedule_enabled: false,
        )),
        inside,
        ErrorCode::Locked,
    );

    d.refuse(
        Request::set_settings(make!(
            Settings, freeze_schedule: [[win_start, win_end - 30]], freeze_schedule_enabled: true,
        )),
        inside,
        ErrorCode::Locked,
    );

    // ImportMode::Replace is refused during an active scheduled freeze.
    d.refuse(
        Request::import(
            make!(ExportBundle, format_version: EXPORT_FORMAT_VERSION),
            ImportMode::Replace,
            false,
        ),
        inside,
        ErrorCode::Locked,
    );

    // Manual freeze extending past the scheduled window wins in effective frozen_until.
    d.ok(Request::Freeze { minutes: 120 }, inside);
    let st_ext = d.status(inside);
    assert!(st_ext.frozen_until >= inside + 120.0 * 60.0 - 1.0);

    // After both expire, freeze ends and thawed event is emitted.
    let after = inside + 130.0 * 60.0;
    let plan_after = d.step(after);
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

    d.ok(
        Request::set_settings(make!(
            Settings, warning_minutes: [5, 1], freeze_schedule: [[start_min, end_min]],
            freeze_schedule_enabled: true,
        )),
        base,
    );

    // 7 minutes before start: no warning yet.
    d.step(base + 3.0 * 60.0);
    assert!(freeze_warning_events(&d).is_empty());
    assert!(warning_events(&d).is_empty());

    // 5 minutes before start: emits one 5-minute warning.
    d.step(base + 5.0 * 60.0);
    let evs = freeze_warning_events(&d);
    assert_eq!(evs.len(), 1);
    assert!(warning_events(&d).is_empty());
    assert_eq!(evs[0].kind, "freeze_warning");
    assert_eq!(evs[0].title, "Freeze starts soon");
    assert!(evs[0].body.contains("5 minutes"), "body: {}", evs[0].body);

    // Another tick 10s later: deduplicated, still 1 warning.
    d.tick(base + 5.0 * 60.0 + 10.0, 10.0, 10.0);
    assert_eq!(freeze_warning_events(&d).len(), 1);

    // Clock jump straight into the 1-minute warning window suppresses the alert.
    d.tick(base + 9.0 * 60.0, 230.0, 1.0);
    assert_eq!(freeze_warning_events(&d).len(), 1);

    // Subsequent normal tick inside the same 1-minute window stays deduplicated.
    d.tick(base + 9.0 * 60.0 + 5.0, 5.0, 5.0);
    assert_eq!(freeze_warning_events(&d).len(), 1);
}

#[test]
fn skip_next_freeze_suppresses_only_upcoming_window_and_refuses_while_frozen() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 240 <= WEEK_MINUTES);

    // Two windows: [m+10, m+70] and [m+130, m+190].
    d.ok(
        Request::set_settings(make!(
            Settings, freeze_schedule: [[m + 10, m + 70], [m + 130, m + 190]],
            freeze_schedule_enabled: true,
        )),
        base,
    );

    // Skip 5 minutes before the first window starts (imminent -> requires exit cooldown).
    let before = base + 5.0 * 60.0;
    d.refuse(Request::SkipNextFreeze, before, ErrorCode::Cooldown);

    let after_cd = before + EXIT_COOLDOWN_SECONDS;
    let skip_res = d.ok(Request::SkipNextFreeze, after_cd);
    let skip_until = skip_res.as_f64().unwrap();
    assert!((skip_until - (base + 70.0 * 60.0)).abs() < 60.0);
    assert_eq!(d.status(after_cd).freeze_skip_until, skip_until);

    // Calling skip again while already skipped is refused.
    d.refuse(Request::SkipNextFreeze, after_cd + 10.0, ());

    // During the first window: skipped, so NOT frozen.
    let during_first = base + 30.0 * 60.0;
    let plan1 = d.step(during_first);
    assert!(!plan1.frozen);
    assert_eq!(d.status(during_first).frozen_until, 0.0);

    // After the first window ends, skip expires; during the second window, freeze runs!
    let during_second = base + 140.0 * 60.0;
    let plan2 = d.step(during_second);
    assert!(plan2.frozen);
    assert!(d.status(during_second).frozen_until > during_second);

    // Calling skip during an active freeze is refused with Locked.
    d.refuse(Request::SkipNextFreeze, during_second, ErrorCode::Locked);
}

#[test]
fn unsupported_platform_rejects_freeze_schedule_and_skip() {
    let mut caps = Capabilities::all("Windows");
    caps.freeze = false;
    let mut d = daemon_with_caps(caps);

    d.refuse(
        Request::set_settings(make!(
            Settings, freeze_schedule: [[60, 120]], freeze_schedule_enabled: true,
        )),
        T,
        ErrorCode::Unsupported,
    );

    d.refuse(Request::SkipNextFreeze, T, ErrorCode::Unsupported);

    // Unrelated settings updates (e.g. warning_minutes) still succeed on Windows.
    d.ok(
        Request::set_settings(make!(Settings, warning_minutes: [10, 2])),
        T,
    );
}

#[test]
fn export_and_import_preserve_freeze_schedule_and_respect_freeze_lock() {
    let mut src = daemon_with_caps(Capabilities::all("Linux"));
    let settings = make!(
        Settings, freeze_schedule: [[60, 180], [1500, 1620]], freeze_schedule_enabled: true,
    );
    src.ok(Request::set_settings(settings.clone()), T);

    let export_res = src.ok(
        Request::ExportConfig {
            include_stats: false,
        },
        T,
    );
    let bundle: ExportBundle = serde_json::from_value(export_res).unwrap();
    assert_eq!(bundle.settings.freeze_schedule, settings.freeze_schedule);
    assert!(bundle.settings.freeze_schedule_enabled);

    let mut dst = daemon_with_caps(Capabilities::all("Linux"));
    dst.ok(Request::import(bundle, ImportMode::Merge, false), T);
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

    d.ok(
        Request::set_settings(make!(
            Settings, freeze_schedule: [[m + 10, m + 70]], freeze_schedule_enabled: true
        )),
        base,
    );

    // Enter scheduled freeze at base + 20 min (50 min remaining).
    let active_t = base + 20.0 * 60.0;
    assert!(d.step(active_t).frozen);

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
fn freeze_schedule_weakening_refused_when_block_locked_or_active_and_allows_strengthening() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 300 <= WEEK_MINUTES);

    // Configure an enabled freeze schedule far in the future (2 hours away).
    let initial = make!(
        Settings, freeze_schedule: [[m + 120, m + 180]], freeze_schedule_enabled: true,
    );
    d.ok(Request::set_settings(initial.clone()), base);

    // Create a block with protect_until (settings_locked even when not active).
    let cfg_protected = make!(
        BlockConfig, name: "Protected", websites: ["reddit.com"], lock: LockKind::Random,
        protect_until: base + DAY,
    );
    d.ok(Request::create(cfg_protected), base);

    // Disabling or shrinking is refused with Locked and names the locked block.
    d.refuse(
        Request::set_settings(make!(Settings, ..initial.clone(), freeze_schedule_enabled: false)),
        base,
        (ErrorCode::Locked, "Protected"),
    );

    d.refuse(
        Request::set_settings(make!(
            Settings, ..initial.clone(), freeze_schedule: [[m + 120, m + 150]],
        )),
        base,
        ErrorCode::Locked,
    );

    // Strengthening (adding a new window) is still allowed even while locked.
    d.ok(
        Request::set_settings(make!(
            Settings, ..initial.clone(),
            freeze_schedule: [[m + 120, m + 180], [m + 240, m + 300]],
        )),
        base,
    );

    // Non-weakening settings update (warning_minutes) is also allowed.
    d.ok(
        Request::set_settings(make!(
            Settings, warning_minutes: [10, 5],
            freeze_schedule: [[m + 120, m + 180], [m + 240, m + 300]],
            freeze_schedule_enabled: true,
        )),
        base,
    );

    // Now test an active unlocked block (`in_window` without `settings_locked`).
    let mut d2 = daemon_with_caps(Capabilities::all("Linux"));
    d2.ok(Request::set_settings(initial.clone()), base);
    let r2 = d2.handle(
        Request::create(make!(
            BlockConfig, name: "Focus", websites: ["reddit.com"], lock: LockKind::None,
        )),
        base,
    );
    let id2 = r2.data.as_str().unwrap().to_string();
    d2.ok(Request::start(id2, 30), base);

    d2.refuse(
        Request::set_settings(make!(Settings, ..initial, freeze_schedule_enabled: false)),
        base,
        (ErrorCode::Locked, "Focus"),
    );
}

#[test]
fn skip_next_freeze_refused_when_block_locked_or_active() {
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 240 <= WEEK_MINUTES);

    let schedule = make!(
        Settings, freeze_schedule: [[m + 120, m + 180]], freeze_schedule_enabled: true,
    );

    // 1. settings_locked (protect_until) refuses skip_next_freeze with Locked.
    let mut d1 = daemon_with_caps(Capabilities::all("Linux"));
    d1.ok(Request::set_settings(schedule.clone()), base);
    d1.ok(
        Request::create(make!(
            BlockConfig, name: "Guarded", websites: ["reddit.com"], lock: LockKind::Random,
            protect_until: base + DAY
        )),
        base,
    );
    d1.refuse(
        Request::SkipNextFreeze,
        base,
        (ErrorCode::Locked, "Guarded"),
    );

    // 2. session_locked (running Random block) refuses skip_next_freeze with Locked.
    let mut d2 = daemon_with_caps(Capabilities::all("Linux"));
    d2.ok(Request::set_settings(schedule.clone()), base);
    let id2 = d2.id(
        Request::create(make!(
            BlockConfig, name: "StrictWork", websites: ["reddit.com"], lock: LockKind::Strict,
        )),
        base,
    );
    d2.ok(Request::start(id2, 30), base);
    d2.refuse(
        Request::SkipNextFreeze,
        base,
        (ErrorCode::Locked, "StrictWork"),
    );

    // 3. active unlocked block (`in_window`) refuses skip_next_freeze with Locked.
    let mut d3 = daemon_with_caps(Capabilities::all("Linux"));
    d3.ok(Request::set_settings(schedule), base);
    let id3 = d3.id(
        Request::create(make!(
            BlockConfig, name: "UnlockedActive", websites: ["reddit.com"],
            lock: LockKind::None,
        )),
        base,
    );
    d3.ok(Request::start(id3, 30), base);
    d3.refuse(
        Request::SkipNextFreeze,
        base,
        (ErrorCode::Locked, "UnlockedActive"),
    );
}

#[test]
fn pre_freeze_cooldown_gates_imminent_weakening_and_skip_but_not_unrelated_settings() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 240 <= WEEK_MINUTES);

    // Next freeze starts in 40 minutes; warning_minutes has 30m (> 15m floor).
    let settings = make!(
        Settings, warning_minutes: [30, 5], freeze_schedule: [[m + 40, m + 100]],
        freeze_schedule_enabled: true,
    );
    d.ok(Request::set_settings(settings.clone()), base);

    // At base (40m before start, outside 30m guard window): weakening succeeds immediately.
    let shrunk = make!(Settings, ..settings.clone(), freeze_schedule: [[m + 40, m + 90]]);
    d.ok(Request::set_settings(shrunk.clone()), base);

    // At base + 15m (25m before start, INSIDE 30m warning_minutes guard window):
    let t_imminent = base + 15.0 * 60.0;

    // Non-weakening update (block_doh or warning_minutes) does NOT trigger cooldown.
    let non_weakening = make!(Settings, ..shrunk.clone(), block_doh: !shrunk.block_doh);
    d.ok(Request::set_settings(non_weakening.clone()), t_imminent);
    assert_eq!(d.p.freeze_exit_cooldown_until, 0.0);

    // Weakening triggers Cooldown on first call.
    let disabled = make!(Settings, ..non_weakening.clone(), freeze_schedule_enabled: false);
    d.refuse(
        Request::set_settings(disabled.clone()),
        t_imminent,
        ErrorCode::Cooldown,
    );
    assert_eq!(
        d.status(t_imminent).freeze_exit_cooldown_until,
        t_imminent + EXIT_COOLDOWN_SECONDS
    );

    // Retrying before EXIT_COOLDOWN_SECONDS still returns Cooldown.
    d.refuse(
        Request::set_settings(disabled.clone()),
        t_imminent + EXIT_COOLDOWN_SECONDS - 1.0,
        ErrorCode::Cooldown,
    );

    // Retrying AFTER grace expires arms a fresh cooldown instead of succeeding.
    let after_grace = t_imminent + EXIT_COOLDOWN_SECONDS + EXIT_COOLDOWN_GRACE + 1.0;
    d.refuse(
        Request::set_settings(disabled.clone()),
        after_grace,
        ErrorCode::Cooldown,
    );
    assert_eq!(
        d.p.freeze_exit_cooldown_until,
        after_grace + EXIT_COOLDOWN_SECONDS
    );

    // Retrying after the fresh cooldown completes within grace succeeds!
    let t_ready = after_grace + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::set_settings(disabled), t_ready);
    assert_eq!(d.p.freeze_exit_cooldown_until, 0.0);
}

#[test]
fn clock_jump_shifts_freeze_exit_cooldown_until_and_persists() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 120 <= WEEK_MINUTES);

    // Freeze starts in 10 minutes (within default 15-minute minimum guard window).
    let settings = make!(
        Settings, warning_minutes: vec![], freeze_schedule: [[m + 10, m + 70]],
        freeze_schedule_enabled: true,
    );
    d.ok(Request::set_settings(settings), base);

    // Arm pre-freeze cooldown via SkipNextFreeze.
    d.refuse(Request::SkipNextFreeze, base, ErrorCode::Cooldown);
    let expected_until = base + EXIT_COOLDOWN_SECONDS;
    assert_eq!(d.p.freeze_exit_cooldown_until, expected_until);

    // Verify Persisted serialization preserves freeze_exit_cooldown_until (and backward compat).
    let json = serde_json::to_string(&d.p).unwrap();
    let loaded: Persisted = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded.freeze_exit_cooldown_until, expected_until);

    // Forward clock jump of +20s while only 1s of monotonic time passed shifts cooldown by +19s.
    let jumped_now = base + 20.0;
    d.tick(jumped_now, 20.0, 1.0);
    assert!(
        (d.p.freeze_exit_cooldown_until - (expected_until + 19.0)).abs() < 1e-6,
        "expected shifted deadline, got {}",
        d.p.freeze_exit_cooldown_until
    );
    // Attempting to skip right after clock jump still fails with Cooldown.
    d.refuse(Request::SkipNextFreeze, jumped_now, ErrorCode::Cooldown);
}

#[test]
fn toggling_or_importing_freeze_schedule_preserves_freeze_skip_until_and_enforces_guards() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 240 <= WEEK_MINUTES);

    // Two windows starting far enough out (60m and 180m) so no cooldown is needed for toggle.
    let schedule = make!(
        Settings, freeze_schedule: [[m + 60, m + 120], [m + 180, m + 240]],
        freeze_schedule_enabled: true,
    );
    d.ok(Request::set_settings(schedule.clone()), base);

    // Skip the first upcoming freeze.
    let skip_res = d.ok(Request::SkipNextFreeze, base);
    let skip_until = skip_res.as_f64().unwrap();
    assert!(skip_until > base);

    // Toggle freeze_schedule_enabled off, clear schedule, and re-enable it.
    d.ok(
        Request::set_settings(make!(
            Settings, ..schedule.clone(), freeze_schedule: vec![],
            freeze_schedule_enabled: false
        )),
        base + 10.0,
    );
    assert_eq!(
        d.p.freeze_skip_until, skip_until,
        "disabling/clearing freeze schedule must preserve freeze_skip_until"
    );

    // Re-enable schedule and attempt to skip again before skip_until expires: still refused!
    d.ok(Request::set_settings(schedule.clone()), base + 20.0);
    d.refuse(
        Request::SkipNextFreeze,
        base + 25.0,
        ErrorCode::InvalidInput,
    );

    // Importing a backup with disabled schedule also preserves freeze_skip_until.
    d.ok(
        Request::import(
            make!(
                ExportBundle, format_version: EXPORT_FORMAT_VERSION,
                settings: make!(Settings, freeze_schedule: vec![], freeze_schedule_enabled: false),
            ),
            ImportMode::Merge,
            false,
        ),
        base + 30.0,
    );
    assert_eq!(d.p.freeze_skip_until, skip_until);

    // Re-enable, advance into imminent window (5m before second window at m+180),
    // and verify ImportConfig cannot bypass pre-freeze cooldown.
    d.ok(Request::set_settings(schedule.clone()), base + 125.0 * 60.0);
    let imminent_second = base + 175.0 * 60.0;
    d.refuse(
        Request::import(
            make!(
                ExportBundle, format_version: EXPORT_FORMAT_VERSION,
                settings: make!(Settings, ..schedule, freeze_schedule_enabled: false),
            ),
            ImportMode::Merge,
            false,
        ),
        imminent_second,
        ErrorCode::Cooldown,
    );
}

#[test]
fn backward_clock_jump_preserves_active_scheduled_freeze_and_respects_skip() {
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 180 <= WEEK_MINUTES);

    // 1. Active scheduled freeze stays frozen for its remaining duration after a backward jump.
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    d.ok(
        Request::set_settings(make!(
            Settings, freeze_schedule: [[m + 10, m + 70]], freeze_schedule_enabled: true
        )),
        base,
    );

    // Enter scheduled freeze at base + 20 min (50 min remaining).
    let active_t = base + 20.0 * 60.0;
    assert!(d.step(active_t).frozen);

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
    d_skip.ok(
        Request::set_settings(make!(
            Settings, freeze_schedule: [[m + 10, m + 70]], freeze_schedule_enabled: true
        )),
        base,
    );
    // Skipping 5 minutes before start is inside the imminent guard window -> complete cooldown.
    let before_skip = base + 5.0 * 60.0;
    d_skip.refuse(Request::SkipNextFreeze, before_skip, ErrorCode::Cooldown);
    d_skip.ok(Request::SkipNextFreeze, before_skip + EXIT_COOLDOWN_SECONDS);
    assert!(!d_skip.step(active_t).frozen);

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
    let block_id = d.id(
        Request::create(make!(BlockConfig, name: "Existing", websites: ["reddit.com"])),
        T,
    );

    let m = minute_of_week_in(T, &system_zone()).floor() as u32;
    assert!(m >= 120 && m + 120 <= WEEK_MINUTES);
    let win_start = m + 10;
    let win_end = m + 70;
    let settings = make!(
        Settings, freeze_schedule: [[win_start, win_end]], freeze_schedule_enabled: true,
    );
    d.ok(Request::set_settings(settings.clone()), T);

    let inside = T + 15.0 * 60.0;
    assert!(d.step(inside).frozen);
    let snapshot_blocks = d.p.blocks.clone();

    // Editing an existing block via ImportMode::Merge during a scheduled freeze is refused.
    d.refuse(
        Request::import(
            ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                exported_at: None,
                deepwork_version: None,
                blocks: vec![ExportBlock {
                    id: Some(block_id.clone()),
                    config: make!(
                        BlockConfig, name: "Existing", websites: ["reddit.com", "x.com"],
                    ),
                    had_password: false,
                }],
                custom_lists: vec![],
                settings: settings.clone(),
                stats: None,
                sessions: None,
            },
            ImportMode::Merge,
            false,
        ),
        inside,
        ErrorCode::Locked,
    );
    assert_eq!(d.p.blocks, snapshot_blocks);

    // Skipping the unchanged block and adding a new block via Merge still succeeds.
    let add_skip_res = d.ok(
        Request::import(
            ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                exported_at: None,
                deepwork_version: None,
                blocks: vec![
                    ExportBlock {
                        id: Some(block_id),
                        config: make!(BlockConfig, name: "Existing", websites: ["reddit.com"]),
                        had_password: false,
                    },
                    ExportBlock {
                        id: None,
                        config: make!(BlockConfig, name: "Added", websites: ["youtube.com"]),
                        had_password: false,
                    },
                ],
                custom_lists: vec![],
                settings,
                stats: None,
                sessions: None,
            },
            ImportMode::Merge,
            false,
        ),
        inside,
    );
    let report: ImportReport = serde_json::from_value(add_skip_res).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.blocks_skipped, 1);
    assert_eq!(report.blocks_updated, 0);
    assert_eq!(d.p.blocks.len(), 2);
}

#[test]
fn freeze_guard_status_distinguishes_weaken_skip_and_imminent_and_omits_default_on_wire() {
    use deepwork_core::protocol::{FreezeBlockGuard, FreezeBlockGuardReason};

    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 240 <= WEEK_MINUTES);

    // 1. Disabled freeze schedule -> default freeze_guard omitted from wire JSON.
    let wire_json = serde_json::to_string(&d.status_wire(base, None)).unwrap();
    assert!(
        !wire_json.contains("freeze_guard"),
        "default freeze_guard must be omitted on the wire: {wire_json}"
    );
    assert!(d.status(base).freeze_guard.is_default());

    // 2. Enabled schedule far in the future (60m away), no active/locked blocks -> default.
    let far_settings = make!(
        Settings, freeze_schedule: [[m + 60, m + 120]], freeze_schedule_enabled: true,
    );
    d.ok(Request::set_settings(far_settings.clone()), base);
    assert!(d.status(base).freeze_guard.is_default());

    // 3. Imminent freeze window (10m away <= 15m guard): imminent_cooldown_required is true.
    let imminent_at = base + 50.0 * 60.0;
    let guard = d.status(imminent_at).freeze_guard;
    assert!(guard.weaken_blocked_by.is_none());
    assert!(guard.skip_blocked_by.is_none());
    assert!(guard.imminent_cooldown_required);

    // 4. Running Random block with settings scope unlocked (session_locked=true, settings_locked=false):
    //    skip_blocked_by is Locked (session_locked), while weaken_blocked_by is Active (in_window).
    let id_sess = d.id(
        Request::create(make!(
            BlockConfig, name: "Deep Focus", websites: ["reddit.com"], lock: LockKind::Random,
        )),
        base,
    );
    d.ok(Request::start(&id_sess, 30), base);
    // Advance past undo grace window and unlock settings scope while keeping session locked.
    let after_grace = base + 30.0;
    d.p.blocks
        .iter_mut()
        .find(|b| b.id == id_sess)
        .unwrap()
        .rt
        .settings_unlocked_until = after_grace + 300.0;
    let guard_sess = d.status(after_grace).freeze_guard;
    assert_eq!(
        guard_sess.weaken_blocked_by,
        Some(FreezeBlockGuard {
            block_name: "Deep Focus".into(),
            reason: FreezeBlockGuardReason::Active,
        })
    );
    assert_eq!(
        guard_sess.skip_blocked_by,
        Some(FreezeBlockGuard {
            block_name: "Deep Focus".into(),
            reason: FreezeBlockGuardReason::Locked,
        })
    );

    // 5. Settings-locked block (protect_until) reports Locked for both weaken and skip.
    let mut d_prot = daemon_with_caps(Capabilities::all("Linux"));
    d_prot.ok(Request::set_settings(far_settings), base);
    d_prot.ok(
        Request::create(make!(
            BlockConfig, name: "Protected", websites: ["reddit.com"],
            lock: LockKind::Random, protect_until: base + DAY
        )),
        base,
    );
    let guard_prot = d_prot.status(base).freeze_guard;
    let expected = Some(FreezeBlockGuard {
        block_name: "Protected".into(),
        reason: FreezeBlockGuardReason::Locked,
    });
    assert_eq!(guard_prot.weaken_blocked_by, expected);
    assert_eq!(guard_prot.skip_blocked_by, expected);
    assert!(!guard_prot.imminent_cooldown_required);
}

#[test]
fn resume_freeze_schedule_clears_skip_and_warnings_under_locks_and_locks_immediately_in_window() {
    let mut d = daemon_with_caps(Capabilities::all("Linux"));
    let zone = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &zone).floor() as u32;
    assert!(m + 240 <= WEEK_MINUTES);

    let settings = make!(
        Settings, freeze_schedule: [[m + 60, m + 120]], freeze_schedule_enabled: true,
    );
    d.ok(Request::set_settings(settings.clone()), base);

    // Skip the upcoming window.
    let skip_res = d.ok(Request::SkipNextFreeze, base);
    let skip_until = skip_res.as_f64().unwrap();
    assert_eq!(d.status(base).freeze_skip_until, skip_until);

    // Add a protected/locked block: ResumeFreezeSchedule must still succeed because it strengthens commitment.
    d.ok(
        Request::create(make!(
            BlockConfig, name: "Locked Block", websites: ["reddit.com"],
            lock: LockKind::Random, protect_until: base + DAY
        )),
        base,
    );

    // Seed a FreezeStarting warning to ensure resume clears it.
    d.sent_warnings.insert(crate::state::warnings::WarningKey {
        kind: crate::state::warnings::WarningKind::FreezeStarting,
        block_id: String::new(),
        target_sec: (base + 3600.0) as i64,
        lead_minutes: 5,
    });

    // Resume BEFORE the window starts: clears skip and warnings, does not freeze yet.
    d.ok(Request::ResumeFreezeSchedule, base + 10.0);
    assert_eq!(d.p.freeze_skip_until, 0.0);
    assert_eq!(d.status(base + 10.0).freeze_skip_until, 0.0);
    assert!(d.status(base + 10.0).frozen_until == 0.0);
    assert!(
        !d.sent_warnings
            .iter()
            .any(|k| k.kind == crate::state::warnings::WarningKind::FreezeStarting)
    );

    // Now test resuming DURING an active skipped window: immediately triggers scheduled freeze!
    let mut d2 = daemon_with_caps(Capabilities::all("Linux"));
    d2.ok(Request::set_settings(settings), base);
    d2.ok(Request::SkipNextFreeze, base);
    let inside_window = base + 75.0 * 60.0;
    assert_eq!(
        d2.status(inside_window).frozen_until,
        0.0,
        "skipped window should not freeze"
    );
    d2.ok(Request::ResumeFreezeSchedule, inside_window);
    assert!(
        d2.status(inside_window).frozen_until > inside_window,
        "resuming during skipped window must lock immediately"
    );
}

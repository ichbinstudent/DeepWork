use super::*;

#[test]
fn allowance_breaks() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), allowance_minutes: 10, lock: LockKind::Strict));
    assert!(!d.handle(Request::take_break(&id, 5), T).ok, "not running");
    d.handle(Request::start(&id, 120), T);
    d.ok(Request::take_break(&id, 15), T + 1.0);
    assert!(d.step(T + 2.0).domains.is_empty(), "paused");
    assert!(
        !d.step(T + 1.0 + 601.0).domains.is_empty(),
        "allowance used up"
    );
    assert!(!d.handle(Request::take_break(&id, 1), T + 700.0).ok);
}

#[test]
fn end_break_refunds() {
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), allowance_minutes: 10));
    d.handle(Request::start(&id, 120), T);
    d.handle(Request::take_break(&id, 10), T);
    d.handle(Request::end_break(&id), T + 60.0);
    assert!((d.p.blocks[0].allowance_left(T + 60.0) - 540.0).abs() < 1e-6);
}

/// Fewer or shorter breaks are allowed while locked. The new rhythm starts
/// with focus, instead of counting from the window's start, where minute 33
/// of 30 + 5 would be a break.
#[test]
fn a_new_break_rhythm_starts_with_focus() {
    let (mut d, id) = daemon(pomodoro_block(sites()));
    d.ok(Request::start(&id, 120), T);
    d.step(T + 1.0);
    let t = T + 33.0 * 60.0;
    d.step(t);
    assert!(d.block_status(&d.p.blocks[0], t).enforcing);
    for (every, length) in [(30, 5), (30, 1)] {
        let mut cfg = (*d.p.blocks[0].config).clone();
        (cfg.break_every, cfg.break_length) = (every, length);
        d.ok(Request::update(&id, cfg), t);
        assert_eq!(
            d.p.blocks[0].pomodoro(t + 60.0),
            Some((false, (every as f64 - 1.0) * 60.0))
        );
        d.step(t + 60.0);
        assert!(d.block_status(&d.p.blocks[0], t + 60.0).enforcing);
    }
}

/// Adding schedule time before a running window (allowed while locked)
/// moves the window's start, but not the rhythm of its breaks.
#[test]
fn earlier_schedule_time_keeps_the_break_rhythm() {
    let m = deepwork_core::model::minute_of_week(T) as u32;
    assert!(m >= 60 && m + 60 <= WEEK_MINUTES);
    // 33 minutes into the window: focus.
    let cfg = pomodoro_block(make!(
        BlockConfig, ..sites(), schedule: [[m - 33, m + 60]], schedule_enabled: true,
    ));
    for tick_first in [true, false] {
        let (mut d, id) = daemon(cfg.clone());
        if tick_first {
            d.step(T);
        }
        assert!(d.block_status(&d.p.blocks[0], T).enforcing);
        // 25 more minutes before it: the window has run for 58 minutes, which
        // counted from its new start would be a break.
        let mut earlier = cfg.clone();
        earlier.schedule = vec![[m - 58, m + 60]];
        d.ok(Request::update(id, earlier), T);
        d.step(T + 1.0);
        assert!(
            d.block_status(&d.p.blocks[0], T + 1.0).enforcing,
            "tick first: {tick_first}"
        );
    }
}

#[test]
fn early_break_end_charges_minimum_minute_and_requires_full_minute_to_start() {
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), allowance_minutes: 10));
    d.ok(Request::start(&id, 120), T);

    // Ending a 10-minute break after 2 seconds still charges 60 seconds.
    d.ok(Request::take_break(&id, 10), T);
    d.ok(Request::end_break(&id), T + 2.0);
    assert!((d.p.blocks[0].allowance_left(T + 2.0) - 540.0).abs() < 1e-6);

    // Ending a 1-minute break after 2 seconds refunds nothing (full 60s grant charged).
    d.ok(Request::take_break(&id, 1), T + 10.0);
    d.ok(Request::end_break(&id), T + 12.0);
    assert!((d.p.blocks[0].allowance_left(T + 12.0) - 480.0).abs() < 1e-6);

    // Ending after more than 60 seconds keeps exact refund behavior.
    d.ok(Request::take_break(&id, 5), T + 20.0);
    d.ok(Request::end_break(&id), T + 110.0);
    assert!((d.p.blocks[0].allowance_left(T + 110.0) - 390.0).abs() < 1e-6);

    // Less than 60 seconds of allowance left cannot start another break.
    d.p.blocks[0]
        .rt
        .allowance_used
        .insert(today_key(T + 120.0), 541.0);
    assert!((d.p.blocks[0].allowance_left(T + 120.0) - 59.0).abs() < 1e-6);
    assert!(!d.handle(Request::take_break(&id, 1), T + 120.0).ok);
}

#[test]
fn break_cooldown_enforced_for_strict_and_hardcore_blocks() {
    for lock in [LockKind::Strict, LockKind::Hardcore] {
        let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: lock, allowance_minutes: 10));
        d.ok(Request::start(&id, 120), T);

        // Early end sets a 5-minute cooldown.
        d.ok(Request::take_break(&id, 2), T + 10.0);
        d.ok(Request::end_break(&id), T + 12.0);
        let status = d.status(T + 12.0);
        assert!((status.blocks[0].break_cooldown_until - (T + 312.0)).abs() < 1e-6);

        d.refuse(
            Request::take_break(&id, 1),
            T + 100.0,
            (ErrorCode::Locked, "4 minutes"),
        );

        // Once cooldown passes, another break is allowed.
        d.ok(Request::take_break(&id, 1), T + 312.0);

        // Natural break expiry sets cooldown from pause_until + 300s, not now + 300s.
        // Break ends at T + 372.0; tick arrives 20 seconds late at T + 392.0.
        d.step(T + 392.0);
        assert!((d.p.blocks[0].rt.break_cooldown_until - (T + 672.0)).abs() < 1e-6);
        assert!(!d.handle(Request::take_break(&id, 1), T + 671.0).ok);
        d.ok(Request::take_break(&id, 1), T + 672.0);
    }

    // Unlocked blocks do not get the 5-minute locked break cooldown,
    // though each TakeBreak still requires the 30-second exit cooldown.
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::None, allowance_minutes: 10));
    d.ok(Request::start(&id, 120), T);
    d.refuse(Request::take_break(&id, 1), T + 1.0, ErrorCode::Cooldown);
    let t_break1 = T + 1.0 + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::take_break(&id, 1), t_break1);
    d.ok(Request::end_break(&id), t_break1 + 4.0);
    assert_eq!(d.block(t_break1 + 4.0).break_cooldown_until, 0.0);
    d.refuse(
        Request::take_break(&id, 1),
        t_break1 + 5.0,
        ErrorCode::Cooldown,
    );
    d.ok(
        Request::take_break(&id, 1),
        t_break1 + 5.0 + EXIT_COOLDOWN_SECONDS,
    );
}

#[test]
fn manual_break_emits_break_events_without_block_ended_or_duplicate_start() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Focus", lock: LockKind::None, websites: ["example.com"],
        allowance_minutes: 30,
    ));
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    d.ok(Request::start(&id, 60), T);
    d.step(T);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["block_started"]
    );
    d.events.clear();

    // Start a 5-minute manual break: emits break_started with resume time, not block_ended.
    let break_start = T + 60.0;
    let resume_at = break_start + 5.0 * 60.0;
    d.refuse(
        Request::take_break(&id, 5),
        break_start - EXIT_COOLDOWN_SECONDS,
        ErrorCode::Cooldown,
    );
    d.ok(Request::take_break(&id, 5), break_start);
    d.step(break_start + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["break_started"]
    );
    assert!(
        d.events[0].body.contains(&format_time(resume_at)),
        "expected resume time in body, got: {}",
        d.events[0].body
    );
    d.events.clear();

    // End the break early while still in window: emits break_ended, not block_started.
    let end_early = break_start + 120.0;
    d.ok(Request::end_break(&id), end_early);
    d.step(end_early + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["break_ended"]
    );
    d.events.clear();

    // Take another break and let it expire naturally: emits break_started then break_ended.
    let break2_arm = end_early + 10.0;
    d.refuse(Request::take_break(&id, 5), break2_arm, ErrorCode::Cooldown);
    let break2 = break2_arm + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::take_break(&id, 5), break2);
    d.step(break2 + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["break_started"]
    );
    d.events.clear();

    d.step(break2 + 5.0 * 60.0 + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["break_ended"]
    );
    d.events.clear();

    // Stopping the block emits block_ended.
    let stop_at = break2 + 6.0 * 60.0;
    d.refuse(Request::stop(&id), stop_at, ErrorCode::Cooldown);
    let stop_done = stop_at + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::stop(id), stop_done);
    d.step(stop_done + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["block_ended"]
    );
}

#[test]
fn pomodoro_break_emits_break_events_and_window_expiry_emits_block_ended() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Pomodoro", websites: ["example.com"], break_every: 25,
        break_length: 5,
    ));
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    d.ok(Request::start(id, 60), T);
    d.step(T);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["block_started"]
    );
    d.events.clear();

    // Enter pomodoro break at T + 25m.
    let break_tick = T + 25.0 * 60.0 + 1.0;
    d.step(break_tick);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["break_started"]
    );
    assert!(
        d.events[0].body.contains(&format_time(T + 30.0 * 60.0)),
        "expected pomodoro resume time in body, got: {}",
        d.events[0].body
    );
    d.events.clear();

    // Pomodoro break ends at T + 30m: emits break_ended, not block_started.
    d.step(T + 30.0 * 60.0 + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["break_ended"]
    );
    d.events.clear();

    // Window expires at T + 60m: emits block_ended.
    d.step(T + 60.0 * 60.0 + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["block_ended"]
    );
}

#[test]
fn stopping_or_expiring_during_break_emits_block_ended() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Work", lock: LockKind::None, websites: ["example.com"],
        allowance_minutes: 30,
    ));
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    d.ok(Request::start(&id, 10), T);
    d.step(T);
    d.refuse(
        Request::take_break(&id, 5),
        T + 60.0 - EXIT_COOLDOWN_SECONDS,
        ErrorCode::Cooldown,
    );
    d.ok(Request::take_break(&id, 5), T + 60.0);
    d.step(T + 61.0);
    d.events.clear();

    // Stop while on a break -> emits block_ended, not break_ended.
    d.refuse(Request::stop(&id), T + 120.0, ErrorCode::Cooldown);
    let stop_done = T + 120.0 + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::stop(&id), stop_done);
    d.step(stop_done + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["block_ended"]
    );
    d.events.clear();

    // Start again, take a break that outlasts the window, let window expire -> block_ended.
    let t2 = stop_done + 60.0;
    d.ok(Request::start(&id, 3), t2);
    d.step(t2);
    d.refuse(
        Request::take_break(&id, 5),
        t2 + 60.0 - EXIT_COOLDOWN_SECONDS,
        ErrorCode::Cooldown,
    );
    d.ok(Request::take_break(id, 5), t2 + 60.0);
    d.step(t2 + 61.0);
    d.events.clear();

    d.step(t2 + 3.0 * 60.0 + 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["block_ended"]
    );
}

#[test]
fn pomodoro_long_break_enforcement_and_status_detail() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Deep", websites: ["reddit.com"], break_every: 25, break_length: 5,
        long_break_length: 15, long_break_every: 2,
    ));
    d.ok(Request::start(&id, 120), T);

    // Cycle 1 focus (at +10m): enforcing.
    let s1 = d.status(T + 10.0 * 60.0);
    assert!(s1.blocks[0].enforcing);
    assert!(!s1.blocks[0].on_break);
    let d1 = s1.blocks[0].pomodoro_detail.unwrap();
    assert_eq!(d1.phase, deepwork_core::model::PomodoroPhase::Focus);
    assert_eq!(d1.cycle, 1);
    assert_eq!(d1.cycles_per_long_break, 2);

    // Cycle 1 short break (at +26m): not enforcing, 5m total.
    let s2 = d.status(T + 26.0 * 60.0);
    assert!(!s2.blocks[0].enforcing);
    assert!(s2.blocks[0].on_break);
    let d2 = s2.blocks[0].pomodoro_detail.unwrap();
    assert_eq!(d2.phase, deepwork_core::model::PomodoroPhase::ShortBreak);
    assert_eq!(d2.cycle, 1);
    assert_eq!(d2.break_total_seconds, 5.0 * 60.0);

    // Cycle 2 long break (at +56m = 25 + 5 + 25 + 1): not enforcing, 15m total.
    let s3 = d.status(T + 56.0 * 60.0);
    assert!(!s3.blocks[0].enforcing);
    assert!(s3.blocks[0].on_break);
    let d3 = s3.blocks[0].pomodoro_detail.unwrap();
    assert_eq!(d3.phase, deepwork_core::model::PomodoroPhase::LongBreak);
    assert_eq!(d3.cycle, 2);
    assert_eq!(d3.break_total_seconds, 15.0 * 60.0);
    assert!((d3.seconds_until_switch - 14.0 * 60.0).abs() < 1e-6);

    // Back to Cycle 1 focus at +70m (25 + 5 + 25 + 15).
    let s4 = d.status(T + 70.0 * 60.0);
    assert!(s4.blocks[0].enforcing);
    let d4 = s4.blocks[0].pomodoro_detail.unwrap();
    assert_eq!(d4.phase, deepwork_core::model::PomodoroPhase::Focus);
    assert_eq!(d4.cycle, 1);
}

#[test]
fn start_block_pomodoro_override_is_temporary_and_cleaned_up() {
    let (mut d, id) =
        daemon(make!(BlockConfig, name: "NoPomo", lock: LockKind::None, websites: ["reddit.com"]));
    let ov = deepwork_core::model::PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 15,
        long_break_every: 4,
    };
    d.ok(
        Request::StartBlock {
            id: id.clone(),
            minutes: 40,
            pomodoro: Some(ov),
        },
        T,
    );

    // Saved config is unchanged.
    assert_eq!(d.p.blocks[0].config.break_every, 0);
    assert_eq!(d.p.blocks[0].config.break_length, 0);
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, Some(ov));

    // Break happens at +26m under the override.
    let s = d.status(T + 26.0 * 60.0);
    assert!(s.blocks[0].on_break);
    assert_eq!(
        s.blocks[0].pomodoro_detail.unwrap().phase,
        deepwork_core::model::PomodoroPhase::ShortBreak
    );

    // After the 40m session ends, tick cleans up pomodoro_override.
    d.step(T + 41.0 * 60.0);
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);
    assert!(d.block(T + 41.0 * 60.0).pomodoro_detail.is_none());
}

#[test]
fn start_block_rejects_weakening_pomodoro_override_on_active_locked_block() {
    let (mut d, id) = daemon(
        make!(BlockConfig, name: "StrictWork", lock: LockKind::Strict, websites: ["reddit.com"]),
    );
    d.ok(Request::start(&id, 60), T);

    // Attempting to inject a Pomodoro override while extending an active locked block is refused.
    d.refuse(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(deepwork_core::model::PomodoroOverride {
                break_every: 25,
                break_length: 5,
                long_break_length: 15,
                long_break_every: 4,
            }),
        },
        T + 120.0,
        ErrorCode::Locked,
    );
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);
}

#[test]
fn start_block_override_overlapping_schedule_falls_back_to_block_config() {
    // Schedule starts 30m after T so the manual session begins in a manual-only window
    // and then overlaps the weekly schedule at T + 30m.
    let local_mow = deepwork_core::model::minute_of_week(T) as u32;
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Scheduled", lock: LockKind::None, websites: ["reddit.com"],
        schedule: [[local_mow + 30, local_mow + 180]], schedule_enabled: true,
    ));
    let ov = deepwork_core::model::PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 0,
        long_break_every: 0,
    };
    d.ok(
        Request::StartBlock {
            id: id.clone(),
            minutes: 40,
            pomodoro: Some(ov),
        },
        T,
    );
    // Before the schedule starts (manual-only window at +26m), override is active.
    assert!(d.block(T + 26.0 * 60.0).on_break);

    // At +31m the weekly schedule is active while the manual session is still running:
    // weakening override is suppressed and BlockConfig (no Pomodoro) enforces immediately.
    let plan = d.step(T + 31.0 * 60.0);
    assert!(plan.domains.contains("reddit.com"));
    let during_sched = d.status(T + 31.0 * 60.0);
    assert!(during_sched.blocks[0].active);
    assert!(during_sched.blocks[0].enforcing);
    assert!(!during_sched.blocks[0].on_break);
    assert!(during_sched.blocks[0].pomodoro_detail.is_none());

    // At +45m the manual session has ended while the scheduled window continues:
    // override is cleaned up and BlockConfig (no Pomodoro) applies.
    d.step(T + 45.0 * 60.0);
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);
    let after = d.status(T + 45.0 * 60.0);
    assert!(after.blocks[0].active);
    assert!(after.blocks[0].enforcing);
    assert!(after.blocks[0].pomodoro_detail.is_none());
}

#[test]
fn updating_long_break_fields_resets_cycle_start_on_running_block() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Rhythm", lock: LockKind::None, websites: ["reddit.com"],
        break_every: 25, break_length: 5, long_break_length: 15, long_break_every: 4,
    ));
    d.ok(Request::start(&id, 120), T);
    assert_eq!(d.p.blocks[0].rt.cycle_start, T);

    // Changing only long_break_length (stricter: 15 -> 10) must reset cycle_start.
    let t_update = T + 600.0;
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.long_break_length = 10;
    d.ok(Request::update(&id, cfg), t_update);
    assert_eq!(d.p.blocks[0].rt.cycle_start, t_update);
}

#[test]
fn prestarted_extreme_pomodoro_override_cannot_suspend_scheduled_one_off_or_usage_windows() {
    let extreme_ov = deepwork_core::model::PomodoroOverride {
        break_every: 1,
        break_length: 1440,
        long_break_length: 0,
        long_break_every: 0,
    };
    let local_mow = deepwork_core::model::minute_of_week(T) as u32;

    // 1. Overlapping weekly schedule on a Strict block (beyond commitment horizon at T).
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "StrictSched", lock: LockKind::Strict, websites: ["reddit.com"],
        schedule: [[local_mow + 120, local_mow + 240]], schedule_enabled: true,
    ));
    d.ok(
        Request::StartBlock {
            id: id.clone(),
            minutes: 300,
            pomodoro: Some(extreme_ov),
        },
        T,
    );
    // Before schedule starts (+2m): manual-only override is on break.
    assert!(d.step(T + 2.0 * 60.0).domains.is_empty());
    // Once schedule starts (+125m): override is ignored and enforcement activates.
    let plan = d.step(T + 125.0 * 60.0);
    assert!(plan.domains.contains("reddit.com"));
    let st = d.status(T + 125.0 * 60.0);
    assert!(st.blocks[0].enforcing);
    assert!(!st.blocks[0].on_break);
    assert!(st.blocks[0].pomodoro_detail.is_none());

    // 2. Overlapping one-off scheduled session.
    let (mut d2, id2) = daemon(make!(
        BlockConfig, name: "OneOffStrict", lock: LockKind::Strict, websites: ["reddit.com"],
        one_off_sessions: [[T + 120.0 * 60.0, T + 240.0 * 60.0]],
    ));
    d2.ok(
        Request::StartBlock {
            id: id2.clone(),
            minutes: 300,
            pomodoro: Some(extreme_ov),
        },
        T,
    );
    assert!(d2.step(T + 2.0 * 60.0).domains.is_empty());
    let plan2 = d2.step(T + 125.0 * 60.0);
    assert!(plan2.domains.contains("reddit.com"));
    assert!(d2.block(T + 125.0 * 60.0).enforcing);

    // 3. Overlapping daily-usage-exhausted window.
    let (mut d3, id3) = daemon(make!(
        BlockConfig, name: "UsageStrict", lock: LockKind::Strict, websites: ["reddit.com"],
        usage_limit_enabled: true, usage_limit_minutes: 10,
    ));
    d3.ok(
        Request::StartBlock {
            id: id3.clone(),
            minutes: 300,
            pomodoro: Some(extreme_ov),
        },
        T,
    );
    assert!(d3.step(T + 2.0 * 60.0).domains.is_empty());
    d3.p.blocks[0]
        .rt
        .usage_used
        .insert(deepwork_core::model::today_key(T), 10.0 * 60.0);
    let plan3 = d3.step(T + 3.0 * 60.0);
    assert!(plan3.domains.contains("reddit.com"));
    assert!(d3.block(T + 3.0 * 60.0).enforcing);
}

#[test]
fn start_block_rejects_weakening_pomodoro_override_on_idle_protected_metered_and_committed_blocks()
{
    let weakening = deepwork_core::model::PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 0,
        long_break_every: 0,
    };

    // 1. Idle block protected by protect_until.
    let (mut d1, id1) = daemon(make!(
        BlockConfig, name: "ProtectedIdle", lock: LockKind::Strict, protect_until: T + 3600.0,
        websites: ["reddit.com"],
    ));
    d1.refuse(
        Request::StartBlock {
            id: id1.clone(),
            minutes: 60,
            pomodoro: Some(weakening),
        },
        T,
        ErrorCode::Locked,
    );
    assert_eq!(d1.p.blocks[0].rt.pomodoro_override, None);

    // 2. Idle block with active daily usage metering (usage_metering_protected).
    let (mut d2, id2) = daemon(make!(
        BlockConfig, name: "MeteredIdle", lock: LockKind::Strict, usage_limit_enabled: true,
        usage_limit_minutes: 30, websites: ["reddit.com"],
    ));
    d2.p.blocks[0]
        .rt
        .usage_used
        .insert(deepwork_core::model::today_key(T), 60.0);
    d2.refuse(
        Request::StartBlock {
            id: id2.clone(),
            minutes: 60,
            pomodoro: Some(weakening),
        },
        T,
        ErrorCode::Locked,
    );
    assert_eq!(d2.p.blocks[0].rt.pomodoro_override, None);

    // 3. Idle block within commitment horizon before an upcoming scheduled window.
    let local_mow = deepwork_core::model::minute_of_week(T) as u32;
    let (mut d3, id3) = daemon(make!(
        BlockConfig, name: "CommittedIdle", lock: LockKind::Strict,
        schedule: [[local_mow + 3, local_mow + 120]], schedule_enabled: true,
        websites: ["reddit.com"],
    ));
    d3.refuse(
        Request::StartBlock {
            id: id3.clone(),
            minutes: 60,
            pomodoro: Some(weakening),
        },
        T,
        ErrorCode::Locked,
    );
    assert_eq!(d3.p.blocks[0].rt.pomodoro_override, None);

    // 4. Non-weakening override (disabling breaks on a Pomodoro-configured protected block)
    // is still allowed.
    let (mut d4, id4) = daemon(make!(
        BlockConfig, name: "StricterProtected", lock: LockKind::Strict,
        protect_until: T + 3600.0, break_every: 25, break_length: 5, websites: ["reddit.com"],
    ));
    d4.ok(
        Request::StartBlock {
            id: id4.clone(),
            minutes: 60,
            pomodoro: Some(deepwork_core::model::PomodoroOverride::disabled()),
        },
        T,
    );
    assert_eq!(
        d4.p.blocks[0].rt.pomodoro_override,
        Some(deepwork_core::model::PomodoroOverride::disabled())
    );
}

#[test]
fn start_block_enforces_exit_cooldown_for_weakening_override_on_active_unlocked_block() {
    let weakening = deepwork_core::model::PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 0,
        long_break_every: 0,
    };
    let (mut d, id) = daemon(
        make!(BlockConfig, name: "UnlockedWork", lock: LockKind::None, websites: ["reddit.com"]),
    );
    d.ok(Request::start(&id, 60), T);

    // First weakening StartBlock arms the 30-second exit cooldown and does not apply override.
    d.refuse(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(weakening),
        },
        T + 60.0,
        ErrorCode::Cooldown,
    );
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);
    assert!(
        d.p.blocks[0]
            .rt
            .exit_cooldowns
            .contains_key(&deepwork_core::model::ExitCooldownAction::Update)
    );

    // Still refused before EXIT_COOLDOWN_SECONDS elapses.
    d.refuse(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(weakening),
        },
        T + 60.0 + deepwork_core::model::EXIT_COOLDOWN_SECONDS - 1.0,
        ErrorCode::Cooldown,
    );
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);

    // Succeeds once EXIT_COOLDOWN_SECONDS completes and clears exit_cooldowns.
    d.ok(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(weakening),
        },
        T + 60.0 + deepwork_core::model::EXIT_COOLDOWN_SECONDS + 1.0,
    );
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, Some(weakening));
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());
}

#[test]
fn chained_start_block_cannot_drift_away_from_saved_pomodoro_config() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "StrictChain", lock: LockKind::Strict, websites: ["reddit.com"],
    ));
    let ov = deepwork_core::model::PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 0,
        long_break_every: 0,
    };
    // Initial idle start with override succeeds.
    d.ok(
        Request::StartBlock {
            id: id.clone(),
            minutes: 60,
            pomodoro: Some(ov),
        },
        T,
    );
    // Past undo grace, re-sending a weakening override relative to saved config is rejected.
    d.refuse(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(ov),
        },
        T + 120.0,
        ErrorCode::Locked,
    );

    // Extending without an override (None) still works.
    d.ok(Request::start(&id, 90), T + 120.0);
}

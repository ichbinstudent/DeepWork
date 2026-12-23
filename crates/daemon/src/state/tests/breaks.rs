use super::*;

#[test]
fn allowance_breaks() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    assert!(
        !d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5
            },
            T
        )
        .ok,
        "not running"
    );
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 120,
            pomodoro: None,
        },
        T,
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 15
            },
            T + 1.0
        )
        .ok
    );
    assert!(d.tick(T + 2.0, 1.0, 1.0).domains.is_empty(), "paused");
    assert!(
        !d.tick(T + 1.0 + 601.0, 1.0, 1.0).domains.is_empty(),
        "allowance used up"
    );
    assert!(
        !d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1
            },
            T + 700.0
        )
        .ok
    );
}

#[test]
fn end_break_refunds() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            ..sites()
        },
        None,
    );
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 120,
            pomodoro: None,
        },
        T,
    );
    d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 10,
        },
        T,
    );
    d.handle(Request::EndBreak { id: id.clone() }, T + 60.0);
    assert!((d.p.blocks[0].allowance_left(T + 60.0) - 540.0).abs() < 1e-6);
}

/// Fewer or shorter breaks are allowed while locked. The new rhythm starts
/// with focus, instead of counting from the window's start, where minute 33
/// of 30 + 5 would be a break.
#[test]
fn a_new_break_rhythm_starts_with_focus() {
    let (mut d, id) = daemon_with(pomodoro_block(sites()), None);
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
                pomodoro: None,
            },
            T
        )
        .ok
    );
    d.tick(T + 1.0, 1.0, 1.0);
    let t = T + 33.0 * 60.0;
    d.tick(t, 1.0, 1.0);
    assert!(d.block_status(&d.p.blocks[0], t).enforcing);
    for (every, length) in [(30, 5), (30, 1)] {
        let mut cfg = (*d.p.blocks[0].config).clone();
        (cfg.break_every, cfg.break_length) = (every, length);
        let r = d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: cfg,
                password: None,
            },
            t,
        );
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(
            d.p.blocks[0].pomodoro(t + 60.0),
            Some((false, (every as f64 - 1.0) * 60.0))
        );
        d.tick(t + 60.0, 1.0, 1.0);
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
    let cfg = pomodoro_block(BlockConfig {
        schedule: vec![[m - 33, m + 60]],
        schedule_enabled: true,
        ..sites()
    });
    for tick_first in [true, false] {
        let (mut d, id) = daemon_with(cfg.clone(), None);
        if tick_first {
            d.tick(T, 1.0, 1.0);
        }
        assert!(d.block_status(&d.p.blocks[0], T).enforcing);
        // 25 more minutes before it: the window has run for 58 minutes, which
        // counted from its new start would be a break.
        let mut earlier = cfg.clone();
        earlier.schedule = vec![[m - 58, m + 60]];
        let r = d.handle(
            Request::UpdateBlock {
                id,
                config: earlier,
                password: None,
            },
            T,
        );
        assert!(r.ok, "{:?}", r.error);
        d.tick(T + 1.0, 1.0, 1.0);
        assert!(
            d.block_status(&d.p.blocks[0], T + 1.0).enforcing,
            "tick first: {tick_first}"
        );
    }
}

#[test]
fn early_break_end_charges_minimum_minute_and_requires_full_minute_to_start() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // Ending a 10-minute break after 2 seconds still charges 60 seconds.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 10,
            },
            T,
        )
        .ok
    );
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 2.0).ok);
    assert!((d.p.blocks[0].allowance_left(T + 2.0) - 540.0).abs() < 1e-6);

    // Ending a 1-minute break after 2 seconds refunds nothing (full 60s grant charged).
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 10.0,
        )
        .ok
    );
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 12.0).ok);
    assert!((d.p.blocks[0].allowance_left(T + 12.0) - 480.0).abs() < 1e-6);

    // Ending after more than 60 seconds keeps exact refund behavior.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 20.0,
        )
        .ok
    );
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 110.0).ok);
    assert!((d.p.blocks[0].allowance_left(T + 110.0) - 390.0).abs() < 1e-6);

    // Less than 60 seconds of allowance left cannot start another break.
    d.p.blocks[0]
        .rt
        .allowance_used
        .insert(today_key(T + 120.0), 541.0);
    assert!((d.p.blocks[0].allowance_left(T + 120.0) - 59.0).abs() < 1e-6);
    assert!(
        !d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 120.0,
        )
        .ok
    );
}

#[test]
fn break_cooldown_enforced_for_strict_and_hardcore_blocks() {
    for lock in [LockKind::Strict, LockKind::Hardcore] {
        let (mut d, id) = daemon_with(
            BlockConfig {
                lock,
                allowance_minutes: 10,
                ..sites()
            },
            None,
        );
        assert!(
            d.handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 120,
                    pomodoro: None,
                },
                T,
            )
            .ok
        );

        // Early end sets a 5-minute cooldown.
        assert!(
            d.handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 2,
                },
                T + 10.0,
            )
            .ok
        );
        assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 12.0).ok);
        let status = d.status(T + 12.0);
        assert!((status.blocks[0].break_cooldown_until - (T + 312.0)).abs() < 1e-6);

        let rejected = d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 100.0,
        );
        assert!(!rejected.ok);
        assert_eq!(rejected.error_code, Some(ErrorCode::Locked));
        assert!(
            rejected
                .error
                .as_deref()
                .is_some_and(|m| m.contains("4 minutes")),
            "expected remaining wait in error: {:?}",
            rejected.error
        );

        // Once cooldown passes, another break is allowed.
        assert!(
            d.handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 1,
                },
                T + 312.0,
            )
            .ok
        );

        // Natural break expiry sets cooldown from pause_until + 300s, not now + 300s.
        // Break ends at T + 372.0; tick arrives 20 seconds late at T + 392.0.
        d.tick(T + 392.0, 1.0, 1.0);
        assert!((d.p.blocks[0].rt.break_cooldown_until - (T + 672.0)).abs() < 1e-6);
        assert!(
            !d.handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 1,
                },
                T + 671.0,
            )
            .ok
        );
        assert!(
            d.handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 1,
                },
                T + 672.0,
            )
            .ok
        );
    }

    // Unlocked blocks do not get the 5-minute locked break cooldown,
    // though each TakeBreak still requires the 30-second exit cooldown.
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            allowance_minutes: 10,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 1.0,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    let t_break1 = T + 1.0 + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            t_break1,
        )
        .ok
    );
    assert!(
        d.handle(Request::EndBreak { id: id.clone() }, t_break1 + 4.0)
            .ok
    );
    assert_eq!(d.status(t_break1 + 4.0).blocks[0].break_cooldown_until, 0.0);
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            t_break1 + 5.0,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            t_break1 + 5.0 + EXIT_COOLDOWN_SECONDS,
        )
        .ok
    );
}

#[test]
fn manual_break_emits_break_events_without_block_ended_or_duplicate_start() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Focus".into(),
            lock: LockKind::None,
            websites: vec!["example.com".into()],
            allowance_minutes: 30,
            ..Default::default()
        },
        None,
    );
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_started"]
    );
    d.events.clear();

    // Start a 5-minute manual break: emits break_started with resume time, not block_ended.
    let break_start = T + 60.0;
    let resume_at = break_start + 5.0 * 60.0;
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break_start - EXIT_COOLDOWN_SECONDS,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break_start,
        )
        .ok
    );
    d.tick(break_start + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_started"]
    );
    assert!(
        d.events[0].body.contains(&format_time(resume_at)),
        "expected resume time in body, got: {}",
        d.events[0].body
    );
    d.events.clear();

    // End the break early while still in window: emits break_ended, not block_started.
    let end_early = break_start + 120.0;
    assert!(d.handle(Request::EndBreak { id: id.clone() }, end_early).ok);
    d.tick(end_early + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_ended"]
    );
    d.events.clear();

    // Take another break and let it expire naturally: emits break_started then break_ended.
    let break2_arm = end_early + 10.0;
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break2_arm,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    let break2 = break2_arm + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break2,
        )
        .ok
    );
    d.tick(break2 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_started"]
    );
    d.events.clear();

    d.tick(break2 + 5.0 * 60.0 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_ended"]
    );
    d.events.clear();

    // Stopping the block emits block_ended.
    let stop_at = break2 + 6.0 * 60.0;
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, stop_at)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    let stop_done = stop_at + EXIT_COOLDOWN_SECONDS;
    assert!(d.handle(Request::StopBlock { id }, stop_done).ok);
    d.tick(stop_done + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_ended"]
    );
}

#[test]
fn pomodoro_break_emits_break_events_and_window_expiry_emits_block_ended() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Pomodoro".into(),
            websites: vec!["example.com".into()],
            break_every: 25,
            break_length: 5,
            ..Default::default()
        },
        None,
    );
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 60,
                pomodoro: None
            },
            T
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_started"]
    );
    d.events.clear();

    // Enter pomodoro break at T + 25m.
    let break_tick = T + 25.0 * 60.0 + 1.0;
    d.tick(break_tick, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_started"]
    );
    assert!(
        d.events[0].body.contains(&format_time(T + 30.0 * 60.0)),
        "expected pomodoro resume time in body, got: {}",
        d.events[0].body
    );
    d.events.clear();

    // Pomodoro break ends at T + 30m: emits break_ended, not block_started.
    d.tick(T + 30.0 * 60.0 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_ended"]
    );
    d.events.clear();

    // Window expires at T + 60m: emits block_ended.
    d.tick(T + 60.0 * 60.0 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_ended"]
    );
}

#[test]
fn stopping_or_expiring_during_break_emits_block_ended() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Work".into(),
            lock: LockKind::None,
            websites: vec!["example.com".into()],
            allowance_minutes: 30,
            ..Default::default()
        },
        None,
    );
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 60.0 - EXIT_COOLDOWN_SECONDS,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 60.0,
        )
        .ok
    );
    d.tick(T + 61.0, 1.0, 1.0);
    d.events.clear();

    // Stop while on a break -> emits block_ended, not break_ended.
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, T + 120.0)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    let stop_done = T + 120.0 + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(Request::StopBlock { id: id.clone() }, stop_done)
            .ok
    );
    d.tick(stop_done + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_ended"]
    );
    d.events.clear();

    // Start again, take a break that outlasts the window, let window expire -> block_ended.
    let t2 = stop_done + 60.0;
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 3,
                pomodoro: None,
            },
            t2,
        )
        .ok
    );
    d.tick(t2, 1.0, 1.0);
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            t2 + 60.0 - EXIT_COOLDOWN_SECONDS,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(Request::TakeBreak { id, minutes: 5 }, t2 + 60.0,)
            .ok
    );
    d.tick(t2 + 61.0, 1.0, 1.0);
    d.events.clear();

    d.tick(t2 + 3.0 * 60.0 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_ended"]
    );
}

#[test]
fn pomodoro_long_break_enforcement_and_status_detail() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Deep".into(),
            websites: vec!["reddit.com".into()],
            break_every: 25,
            break_length: 5,
            long_break_length: 15,
            long_break_every: 2,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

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
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "NoPomo".into(),
            lock: LockKind::None,
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    let ov = deepwork_core::model::PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 15,
        long_break_every: 4,
    };
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 40,
                pomodoro: Some(ov),
            },
            T,
        )
        .ok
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
    d.tick(T + 41.0 * 60.0, 1.0, 1.0);
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);
    assert!(
        d.status(T + 41.0 * 60.0).blocks[0]
            .pomodoro_detail
            .is_none()
    );
}

#[test]
fn start_block_rejects_weakening_pomodoro_override_on_active_locked_block() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "StrictWork".into(),
            lock: LockKind::Strict,
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // Attempting to inject a Pomodoro override while extending an active locked block is refused.
    let resp = d.handle(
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
    );
    assert!(!resp.ok);
    assert_eq!(resp.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);
}

#[test]
fn start_block_override_overlapping_schedule_falls_back_to_block_config() {
    // Schedule starts 30m after T so the manual session begins in a manual-only window
    // and then overlaps the weekly schedule at T + 30m.
    let local_mow = deepwork_core::model::minute_of_week(T) as u32;
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Scheduled".into(),
            lock: LockKind::None,
            websites: vec!["reddit.com".into()],
            schedule: vec![[local_mow + 30, local_mow + 180]],
            schedule_enabled: true,
            ..Default::default()
        },
        None,
    );
    let ov = deepwork_core::model::PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 0,
        long_break_every: 0,
    };
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 40,
                pomodoro: Some(ov),
            },
            T,
        )
        .ok
    );
    // Before the schedule starts (manual-only window at +26m), override is active.
    assert!(d.status(T + 26.0 * 60.0).blocks[0].on_break);

    // At +31m the weekly schedule is active while the manual session is still running:
    // weakening override is suppressed and BlockConfig (no Pomodoro) enforces immediately.
    let plan = d.tick(T + 31.0 * 60.0, 1.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    let during_sched = d.status(T + 31.0 * 60.0);
    assert!(during_sched.blocks[0].active);
    assert!(during_sched.blocks[0].enforcing);
    assert!(!during_sched.blocks[0].on_break);
    assert!(during_sched.blocks[0].pomodoro_detail.is_none());

    // At +45m the manual session has ended while the scheduled window continues:
    // override is cleaned up and BlockConfig (no Pomodoro) applies.
    d.tick(T + 45.0 * 60.0, 1.0, 1.0);
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);
    let after = d.status(T + 45.0 * 60.0);
    assert!(after.blocks[0].active);
    assert!(after.blocks[0].enforcing);
    assert!(after.blocks[0].pomodoro_detail.is_none());
}

#[test]
fn updating_long_break_fields_resets_cycle_start_on_running_block() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Rhythm".into(),
            lock: LockKind::None,
            websites: vec!["reddit.com".into()],
            break_every: 25,
            break_length: 5,
            long_break_length: 15,
            long_break_every: 4,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert_eq!(d.p.blocks[0].rt.cycle_start, T);

    // Changing only long_break_length (stricter: 15 -> 10) must reset cycle_start.
    let t_update = T + 600.0;
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.long_break_length = 10;
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: cfg,
                password: None,
            },
            t_update,
        )
        .ok
    );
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
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "StrictSched".into(),
            lock: LockKind::Strict,
            websites: vec!["reddit.com".into()],
            schedule: vec![[local_mow + 120, local_mow + 240]],
            schedule_enabled: true,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 300,
                pomodoro: Some(extreme_ov),
            },
            T,
        )
        .ok
    );
    // Before schedule starts (+2m): manual-only override is on break.
    assert!(d.tick(T + 2.0 * 60.0, 1.0, 1.0).domains.is_empty());
    // Once schedule starts (+125m): override is ignored and enforcement activates.
    let plan = d.tick(T + 125.0 * 60.0, 1.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    let st = d.status(T + 125.0 * 60.0);
    assert!(st.blocks[0].enforcing);
    assert!(!st.blocks[0].on_break);
    assert!(st.blocks[0].pomodoro_detail.is_none());

    // 2. Overlapping one-off scheduled session.
    let (mut d2, id2) = daemon_with(
        BlockConfig {
            name: "OneOffStrict".into(),
            lock: LockKind::Strict,
            websites: vec!["reddit.com".into()],
            one_off_sessions: vec![[T + 120.0 * 60.0, T + 240.0 * 60.0]],
            ..Default::default()
        },
        None,
    );
    assert!(
        d2.handle(
            Request::StartBlock {
                id: id2.clone(),
                minutes: 300,
                pomodoro: Some(extreme_ov),
            },
            T,
        )
        .ok
    );
    assert!(d2.tick(T + 2.0 * 60.0, 1.0, 1.0).domains.is_empty());
    let plan2 = d2.tick(T + 125.0 * 60.0, 1.0, 1.0);
    assert!(plan2.domains.contains("reddit.com"));
    assert!(d2.status(T + 125.0 * 60.0).blocks[0].enforcing);

    // 3. Overlapping daily-usage-exhausted window.
    let (mut d3, id3) = daemon_with(
        BlockConfig {
            name: "UsageStrict".into(),
            lock: LockKind::Strict,
            websites: vec!["reddit.com".into()],
            usage_limit_enabled: true,
            usage_limit_minutes: 10,
            ..Default::default()
        },
        None,
    );
    assert!(
        d3.handle(
            Request::StartBlock {
                id: id3.clone(),
                minutes: 300,
                pomodoro: Some(extreme_ov),
            },
            T,
        )
        .ok
    );
    assert!(d3.tick(T + 2.0 * 60.0, 1.0, 1.0).domains.is_empty());
    d3.p.blocks[0]
        .rt
        .usage_used
        .insert(deepwork_core::model::today_key(T), 10.0 * 60.0);
    let plan3 = d3.tick(T + 3.0 * 60.0, 1.0, 1.0);
    assert!(plan3.domains.contains("reddit.com"));
    assert!(d3.status(T + 3.0 * 60.0).blocks[0].enforcing);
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
    let (mut d1, id1) = daemon_with(
        BlockConfig {
            name: "ProtectedIdle".into(),
            lock: LockKind::Strict,
            protect_until: T + 3600.0,
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    let r1 = d1.handle(
        Request::StartBlock {
            id: id1.clone(),
            minutes: 60,
            pomodoro: Some(weakening),
        },
        T,
    );
    assert!(!r1.ok);
    assert_eq!(r1.error_code, Some(ErrorCode::Locked));
    assert_eq!(d1.p.blocks[0].rt.pomodoro_override, None);

    // 2. Idle block with active daily usage metering (usage_metering_protected).
    let (mut d2, id2) = daemon_with(
        BlockConfig {
            name: "MeteredIdle".into(),
            lock: LockKind::Strict,
            usage_limit_enabled: true,
            usage_limit_minutes: 30,
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    d2.p.blocks[0]
        .rt
        .usage_used
        .insert(deepwork_core::model::today_key(T), 60.0);
    let r2 = d2.handle(
        Request::StartBlock {
            id: id2.clone(),
            minutes: 60,
            pomodoro: Some(weakening),
        },
        T,
    );
    assert!(!r2.ok);
    assert_eq!(r2.error_code, Some(ErrorCode::Locked));
    assert_eq!(d2.p.blocks[0].rt.pomodoro_override, None);

    // 3. Idle block within commitment horizon before an upcoming scheduled window.
    let local_mow = deepwork_core::model::minute_of_week(T) as u32;
    let (mut d3, id3) = daemon_with(
        BlockConfig {
            name: "CommittedIdle".into(),
            lock: LockKind::Strict,
            schedule: vec![[local_mow + 3, local_mow + 120]],
            schedule_enabled: true,
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    let r3 = d3.handle(
        Request::StartBlock {
            id: id3.clone(),
            minutes: 60,
            pomodoro: Some(weakening),
        },
        T,
    );
    assert!(!r3.ok);
    assert_eq!(r3.error_code, Some(ErrorCode::Locked));
    assert_eq!(d3.p.blocks[0].rt.pomodoro_override, None);

    // 4. Non-weakening override (disabling breaks on a Pomodoro-configured protected block)
    // is still allowed.
    let (mut d4, id4) = daemon_with(
        BlockConfig {
            name: "StricterProtected".into(),
            lock: LockKind::Strict,
            protect_until: T + 3600.0,
            break_every: 25,
            break_length: 5,
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    let r4 = d4.handle(
        Request::StartBlock {
            id: id4.clone(),
            minutes: 60,
            pomodoro: Some(deepwork_core::model::PomodoroOverride::disabled()),
        },
        T,
    );
    assert!(r4.ok);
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
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "UnlockedWork".into(),
            lock: LockKind::None,
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // First weakening StartBlock arms the 30-second exit cooldown and does not apply override.
    let r1 = d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(weakening),
        },
        T + 60.0,
    );
    assert!(!r1.ok);
    assert_eq!(r1.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);
    assert!(
        d.p.blocks[0]
            .rt
            .exit_cooldowns
            .contains_key(&deepwork_core::model::ExitCooldownAction::Update)
    );

    // Still refused before EXIT_COOLDOWN_SECONDS elapses.
    let r2 = d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(weakening),
        },
        T + 60.0 + deepwork_core::model::EXIT_COOLDOWN_SECONDS - 1.0,
    );
    assert!(!r2.ok);
    assert_eq!(r2.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, None);

    // Succeeds once EXIT_COOLDOWN_SECONDS completes and clears exit_cooldowns.
    let r3 = d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(weakening),
        },
        T + 60.0 + deepwork_core::model::EXIT_COOLDOWN_SECONDS + 1.0,
    );
    assert!(r3.ok);
    assert_eq!(d.p.blocks[0].rt.pomodoro_override, Some(weakening));
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());
}

#[test]
fn chained_start_block_cannot_drift_away_from_saved_pomodoro_config() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "StrictChain".into(),
            lock: LockKind::Strict,
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    let ov = deepwork_core::model::PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 0,
        long_break_every: 0,
    };
    // Initial idle start with override succeeds.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: Some(ov),
            },
            T,
        )
        .ok
    );
    // Past undo grace, re-sending a weakening override relative to saved config is rejected.
    let r = d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 90,
            pomodoro: Some(ov),
        },
        T + 120.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));

    // Extending without an override (None) still works.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 90,
                pomodoro: None,
            },
            T + 120.0,
        )
        .ok
    );
}

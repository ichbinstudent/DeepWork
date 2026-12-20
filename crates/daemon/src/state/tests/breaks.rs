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
                minutes: 120
            },
            T
        )
        .ok
    );
    d.tick(T + 1.0, 1.0, 1.0);
    let t = T + 33.0 * 60.0;
    d.tick(t, 1.0, 1.0);
    assert!(d.p.blocks[0].enforcing(t));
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
        assert!(d.p.blocks[0].enforcing(t + 60.0));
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
        assert!(d.p.blocks[0].enforcing(T));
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
        assert!(d.p.blocks[0].enforcing(T + 1.0), "tick first: {tick_first}");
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
    assert!(d.handle(Request::StartBlock { id, minutes: 60 }, T).ok);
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

use super::*;

#[test]
fn clock_jump_does_not_end_a_scheduled_window() {
    let cfg = BlockConfig {
        schedule: window_around_t(),
        schedule_enabled: true,
        lock: LockKind::Strict,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, None);
    assert!(!d.tick(T, 1.0, 1.0).domains.is_empty());
    // wall clock jumps 3 hours ahead (past the window's end) in one tick
    let jumped = T + 1.0 + 3.0 * 3600.0;
    let plan = d.tick(jumped, 3.0 * 3600.0 + 1.0, 1.0);
    assert!(
        plan.domains.contains("reddit.com"),
        "still blocking after the jump"
    );
    assert!(
        !d.handle(Request::StopBlock { id: id.clone() }, jumped).ok,
        "still locked"
    );
    // it ends after the hour that was left
    assert!(!d.tick(jumped + 3500.0, 1.0, 1.0).domains.is_empty());
    assert!(d.tick(jumped + 3700.0, 1.0, 1.0).domains.is_empty());
}

/// Sleeping through the end of a scheduled window ends it: the steady clock
/// counts the sleep too, so this isn't a clock change.
#[test]
fn sleeping_past_a_scheduled_window_ends_it() {
    let cfg = BlockConfig {
        schedule: window_around_t(),
        schedule_enabled: true,
        lock: LockKind::Strict,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, None);
    assert!(!d.tick(T, 1.0, 1.0).domains.is_empty());
    let woke = T + 1.0 + 10.0 * 3600.0;
    let slept = 10.0 * 3600.0 + 1.0;
    assert!(d.tick(woke, slept, slept).domains.is_empty());
    assert!(d.handle(Request::StopBlock { id }, woke).ok);
    assert!(!d.events.iter().any(|e| e.kind == "clock"));
}

/// Moving the system to another time zone (any Windows user may) doesn't
/// end a running scheduled block early.
#[test]
fn time_zone_change_does_not_end_a_scheduled_window() {
    // A schedule that runs around T in a zone 5 hours east of the
    // system's, so it isn't running in the system's own zone.
    use deepwork_core::model::{fixed_zone, utc_offset};
    let east = fixed_zone(utc_offset(&system_zone(), T) + 5 * 3600);
    let m = deepwork_core::model::minute_of_week_in(T, &east) as u32;
    assert!(m >= 60 && m + 60 <= WEEK_MINUTES);
    let cfg = BlockConfig {
        schedule: vec![[m - 60, m + 60]],
        schedule_enabled: true,
        lock: LockKind::Strict,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, None);
    assert!(d.p.blocks[0].sched_window_in(T, &east).is_some());
    assert!(d.p.blocks[0].sched_window(T).is_none());

    // The service last saw the eastern zone; now the system's is back.
    d.zone = Some(east);
    let plan = d.tick(T, 1.0, 1.0);
    assert!(plan.domains.contains("reddit.com"), "still blocking");
    assert!(
        !d.handle(Request::StopBlock { id }, T + 1.0).ok,
        "still locked"
    );
    assert!(d.events.iter().any(|e| e.title.contains("Time zone")));
    // It ends when the window would have ended.
    assert!(!d.tick(T + 3500.0, 1.0, 1.0).domains.is_empty());
    assert!(d.tick(T + 3700.0, 1.0, 1.0).domains.is_empty());
    // No change, nothing happens.
    let events = d.events.len();
    d.tick(T + 3701.0, 1.0, 1.0);
    assert_eq!(d.events.len(), events);
}

#[test]
fn clock_jump_preserves_remaining_time() {
    let (mut d, id) = daemon_with(sites(), None);
    d.handle(Request::StartBlock { id, minutes: 60 }, T);
    d.tick(T + 1.0, 1.0, 1.0);
    // wall clock jumps two hours ahead within one tick
    let jumped = T + 2.0 + 7200.0;
    let plan = d.tick(jumped, 7201.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!((d.p.blocks[0].rt.session_until - (T + 3600.0 + 7200.0)).abs() < 1.0);
}

/// A request right after a time zone change, before the next tick, sees
/// the window that was running too: it can't delete or turn off the block.
#[test]
fn time_zone_change_is_noticed_by_requests() {
    use deepwork_core::model::{fixed_zone, utc_offset};
    let east = fixed_zone(utc_offset(&system_zone(), T) + 5 * 3600);
    let m = deepwork_core::model::minute_of_week_in(T, &east) as u32;
    assert!(m >= 60 && m + 60 <= WEEK_MINUTES);
    let cfg = BlockConfig {
        schedule: vec![[m - 60, m + 60]],
        schedule_enabled: true,
        lock: LockKind::Strict,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, None);
    d.zone = Some(east);
    let mut off = (*d.p.blocks[0].config).clone();
    off.schedule_enabled = false;
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: off,
            password: None,
        },
        T,
    );
    assert!(!r.ok, "the schedule can't be turned off");
    assert!(!d.handle(Request::DeleteBlock { id }, T).ok, "nor deleted");
    assert!(d.tick(T + 1.0, 1.0, 1.0).domains.contains("reddit.com"));
}

/// Shifting the system time zone across midnight (forward, backward, or
/// repeatedly back and forth) carries over today's break allowance usage so it
/// can't reset early, while a normal local-midnight rollover still resets it.
#[test]
fn time_zone_change_carries_over_break_allowance() {
    use deepwork_core::model::{fixed_zone, pin_zone, today_key_in};

    // 11:00 UTC spans three calendar dates across UTC-12, UTC, and UTC+14.
    let t = T - (T % DAY) + 11.0 * 3600.0;
    let west = fixed_zone(-12 * 3600);
    let utc = fixed_zone(0);
    let east = fixed_zone(14 * 3600);
    assert_ne!(today_key_in(t, &west), today_key_in(t, &utc));
    assert_ne!(today_key_in(t, &utc), today_key_in(t, &east));
    assert_ne!(today_key_in(t, &west), today_key_in(t, &east));

    let (mut d, id) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );

    pin_zone(utc.clone());
    d.zone = Some(utc.clone());
    d.p.blocks[0].rt.session_start = t;
    d.p.blocks[0].rt.session_until = t + 2.0 * DAY;
    assert!(d.take_break(&id, 10, t).is_ok());
    assert_eq!(d.p.blocks[0].allowance_left(t), 0.0);

    // Jump forward across midnight into tomorrow (UTC -> UTC+14).
    d.config_dirty = false;
    d.runtime_dirty = false;
    pin_zone(east.clone());
    d.zone_changed(&utc, t + 601.0);
    assert!(
        d.runtime_dirty,
        "carrying over allowance marks runtime state dirty"
    );
    assert!(!d.config_dirty);
    assert_eq!(d.p.blocks[0].allowance_left(t + 601.0), 0.0);
    assert!(d.take_break(&id, 1, t + 601.0).is_err());

    // Jump backward across two dates (UTC+14 -> UTC-12).
    d.runtime_dirty = false;
    pin_zone(west.clone());
    d.zone_changed(&east, t + 602.0);
    assert!(d.runtime_dirty);
    assert!(!d.config_dirty);
    assert_eq!(d.p.blocks[0].allowance_left(t + 602.0), 0.0);
    assert!(d.take_break(&id, 1, t + 602.0).is_err());

    // Jump back to UTC (UTC-12 -> UTC): still exhausted.
    pin_zone(utc.clone());
    d.zone_changed(&west, t + 603.0);
    assert_eq!(d.p.blocks[0].allowance_left(t + 603.0), 0.0);

    // Without a zone change, crossing local midnight resets the allowance.
    let (mut d2, id2) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    let late = T - (T % DAY) + 23.0 * 3600.0 + 55.0 * 60.0;
    d2.zone = Some(utc);
    d2.p.blocks[0].rt.session_start = late;
    d2.p.blocks[0].rt.session_until = late + 3600.0;
    assert!(d2.take_break(&id2, 10, late).is_ok());
    assert_eq!(d2.p.blocks[0].allowance_left(late), 0.0);
    let after_midnight = late + 15.0 * 60.0;
    assert_eq!(d2.p.blocks[0].allowance_left(after_midnight), 600.0);
    assert!(d2.take_break(&id2, 5, after_midnight).is_ok());

    pin_zone(system_zone());
}

/// Ending a break after a time zone shift refunds against the date key where
/// the break was debited (capped to the grant) and cannot inflate the new
/// day's allowance.
#[test]
fn end_break_after_time_zone_change_does_not_inflate_allowance() {
    use deepwork_core::model::{fixed_zone, pin_zone, today_key_in, utc_offset};

    let sys = system_zone();
    // Pick a timestamp at local noon in the system zone so shifting by ±14h
    // lands on a different calendar date regardless of the host time zone.
    let sys_off = utc_offset(&sys, T);
    let t = T - ((T + sys_off as f64).rem_euclid(DAY)) + 12.0 * 3600.0;
    let prev = fixed_zone(if sys_off >= 0 {
        sys_off - 14 * 3600
    } else {
        sys_off + 14 * 3600
    });
    let prev_key = today_key_in(t, &prev);
    let sys_key = today_key_in(t, &sys);
    assert_ne!(prev_key, sys_key);

    let (mut d, id) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );

    // Take a 10-minute break while in `prev`.
    pin_zone(prev.clone());
    d.zone = Some(prev);
    d.p.blocks[0].rt.session_start = t;
    d.p.blocks[0].rt.session_until = t + 3600.0;
    assert!(d.take_break(&id, 10, t).is_ok());
    assert_eq!(d.p.blocks[0].rt.allowance_used[&prev_key], 600.0);

    // System zone is now `sys`: `handle(EndBreak)` notices the zone shift,
    // carries over the 600s usage to `sys_key`, and refunds `prev_key` only.
    assert!(d.handle(Request::EndBreak { id: id.clone() }, t + 60.0).ok);
    assert!((d.p.blocks[0].rt.allowance_used[&prev_key] - 60.0).abs() < 1e-6);
    assert_eq!(d.p.blocks[0].rt.allowance_used[&sys_key], 600.0);
    assert_eq!(d.p.blocks[0].allowance_left(t + 60.0), 0.0);
    assert!(
        !d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            t + 61.0,
        )
        .ok,
        "cannot take another break after mid-break zone shift"
    );

    // Normal midnight rollover in `sys` still restores the full allowance.
    assert_eq!(d.p.blocks[0].allowance_left(t + DAY), 600.0);
}

#[test]
fn repeated_small_clock_steps_preserve_session_freeze_and_hardcore() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let session_id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    lock: LockKind::Strict,
                    ..sites()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();
    let hardcore_id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Hardcore".into(),
                    websites: vec!["x.com".into()],
                    lock: LockKind::Hardcore,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();

    assert!(
        d.handle(
            Request::StartBlock {
                id: session_id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: hardcore_id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );
    // Advance past the 60s Strict/Hardcore undo grace window so Hardcore is armed.
    let t_armed = T + 65.0;
    assert!(d.handle(Request::Freeze { minutes: 10 }, t_armed).ok);
    let initial = d.tick(t_armed, 65.0, 65.0);
    assert!(initial.frozen);
    assert!(initial.hardcore_until > t_armed);

    // Twenty consecutive +25-second wall-clock steps at 1-second monotonic intervals
    // (total +500s wall skew, +20s real monotonic time).
    let mut wall = t_armed;
    let mut last_plan = initial;
    for _ in 0..20 {
        wall += 26.0;
        last_plan = d.tick(wall, 26.0, 1.0);
    }

    let expected_session_rem = 3600.0 - 65.0 - 20.0;
    let expected_freeze_rem = 600.0 - 20.0;

    let session_block = d.p.blocks.iter().find(|b| b.id == session_id).unwrap();
    let hardcore_block = d.p.blocks.iter().find(|b| b.id == hardcore_id).unwrap();

    assert!(
        ((session_block.rt.session_until - wall) - expected_session_rem).abs() < 1e-6,
        "session remaining should be preserved: got {}",
        session_block.rt.session_until - wall
    );
    assert!(
        ((hardcore_block.rt.session_until - wall) - expected_session_rem).abs() < 1e-6,
        "hardcore session remaining should be preserved: got {}",
        hardcore_block.rt.session_until - wall
    );
    assert!(
        ((last_plan.hardcore_until - wall) - expected_session_rem).abs() < 1e-6,
        "hardcore plan deadline should be preserved: got {}",
        last_plan.hardcore_until - wall
    );
    assert!(last_plan.frozen);
    assert!(
        ((d.p.frozen_until - wall) - expected_freeze_rem).abs() < 1e-6,
        "freeze remaining should be preserved: got {}",
        d.p.frozen_until - wall
    );
}

#[test]
fn cumulative_sub_threshold_skew_compensates_and_ntp_slew_is_ignored() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    assert!(d.handle(Request::StartBlock { id, minutes: 60 }, T).ok);
    d.tick(T, 1.0, 1.0);

    // 100 ticks of normal 400 ppm NTP slew should never emit a clock event.
    let mut wall = T;
    for _ in 0..100 {
        wall += 1.0004;
        d.tick(wall, 1.0004, 1.0);
    }
    assert!(
        !d.events.iter().any(|e| e.kind == "clock"),
        "normal NTP slew must not trigger clock-change events"
    );

    // Ten consecutive +2s skew steps (each below the 3s threshold) accumulate and compensate.
    let rem_before = d.p.blocks[0].rt.session_until - wall;
    for _ in 0..10 {
        wall += 3.0;
        d.tick(wall, 3.0, 1.0);
    }
    let rem_after = d.p.blocks[0].rt.session_until - wall;
    assert!(
        d.events.iter().any(|e| e.kind == "clock"),
        "cumulative +2s steps should trigger compensation"
    );
    // 10s monotonic elapsed, at most <3s uncompensated residual skew.
    assert!(
        (rem_before - rem_after - 10.0).abs() < CLOCK_SKEW_THRESHOLD,
        "remaining duration should only drop by ~10s monotonic time: before={rem_before}, after={rem_after}"
    );
}

#[test]
fn clock_jump_shifts_password_backoff_and_carries_over_allowance_across_midnight() {
    use deepwork_core::model::{fixed_zone, pin_zone};

    let utc = fixed_zone(0);
    pin_zone(utc.clone());
    // 23:50 UTC so a +20 minute clock jump crosses midnight into the next day.
    let late = T - (T % DAY) + 23.0 * 3600.0 + 50.0 * 60.0;

    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Password,
            allowance_minutes: 10,
            ..sites()
        },
        Some("secret"),
    );
    d.zone = Some(utc.clone());
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
            },
            late
        )
        .ok
    );

    // Exhaust today's break allowance.
    assert!(d.take_break(&id, 10, late).is_ok());
    assert_eq!(d.p.blocks[0].allowance_left(late), 0.0);

    // Trigger password backoff (FREE_GUESSES wrong passwords => 5s wait).
    for _ in 0..FREE_GUESSES {
        let r = d.handle(
            Request::Unlock {
                id: id.clone(),
                response: "wrong".into(),
                scope: UnlockScope::Session,
            },
            late,
        );
        assert!(!r.ok);
    }
    let (_, next_before) = d.p.guesses[&id];
    assert!((next_before - (late + FIRST_GUESS_WAIT)).abs() < 1e-6);

    // Jump wall clock forward by +20 minutes (crossing midnight) while only 1s monotonic passes.
    let jumped = late + 1201.0;
    d.adjust_for_clock_jump(jumped, 1201.0, 1.0);

    // Password backoff deadline shifted so remaining wait is still ~4s.
    let (_, next_after) = d.p.guesses[&id];
    assert!(
        ((next_after - jumped) - (FIRST_GUESS_WAIT - 1.0)).abs() < 1e-6,
        "backoff remaining should be ~4s, got {}",
        next_after - jumped
    );
    let locked_out = d.begin_unlock(&id, "secret", UnlockScope::Session, jumped);
    match locked_out {
        UnlockStep::Done(resp) => {
            assert!(!resp.ok);
            assert!(
                resp.error
                    .as_deref()
                    .unwrap_or_default()
                    .contains("Too many wrong passwords"),
                "unexpected error: {:?}",
                resp.error
            );
        }
        UnlockStep::VerifyPassword { .. } => panic!("backoff should still block verification"),
    }

    // Daily break allowance carried over to the new calendar day.
    assert_eq!(d.p.blocks[0].allowance_left(jumped), 0.0);
    assert!(d.take_break(&id, 1, jumped).is_err());

    // Jumping backward across midnight also carries over allowance_used.
    let back = jumped - 2.0 * DAY;
    d.adjust_for_clock_jump(back, -2.0 * DAY + 1.0, 1.0);
    assert_eq!(d.p.blocks[0].allowance_left(back), 0.0);

    pin_zone(system_zone());
}

#[test]
fn clock_jump_preserves_break_cooldown() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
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
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 1.0,
        )
        .ok
    );
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 10.0).ok);
    // Cooldown ends at T + 310.0.
    d.tick(T + 11.0, 1.0, 1.0);

    // Wall clock jumps 10 minutes ahead in 1 monotonic second.
    let jumped = T + 12.0 + 600.0;
    d.tick(jumped, 601.0, 1.0);
    assert!((d.p.blocks[0].rt.break_cooldown_until - (T + 310.0 + 600.0)).abs() < 1.0);
    assert!(
        !d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            jumped + 1.0,
        )
        .ok
    );
}

#[test]
fn clock_jump_shifts_pending_exit_cooldown() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30
            },
            T
        )
        .ok
    );
    let r = d.handle(Request::StopBlock { id: id.clone() }, T + 1.0);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    let initial_until = T + 1.0 + EXIT_COOLDOWN_SECONDS;
    assert_eq!(
        d.status(T + 1.0).blocks[0].exit_cooldown_until,
        initial_until
    );

    // Wall clock jumps forward by 120 seconds while only 1 monotonic second passes.
    let jumped = T + 122.0;
    d.tick(jumped, 121.0, 1.0);
    let shifted_until = d.status(jumped).blocks[0].exit_cooldown_until;
    assert!(
        shifted_until > jumped + 25.0,
        "cooldown should still have ~29s left after forward clock jump, got {}",
        shifted_until - jumped
    );
    let refused = d.handle(Request::StopBlock { id: id.clone() }, jumped);
    assert!(!refused.ok);
    assert_eq!(refused.error_code, Some(ErrorCode::Cooldown));

    // After the shifted cooldown actually elapses, StopBlock succeeds.
    assert!(d.handle(Request::StopBlock { id }, shifted_until).ok);
}

#[test]
fn clock_jump_shifts_all_per_action_exit_cooldowns() {
    let base = BlockConfig {
        lock: LockKind::None,
        websites: vec!["reddit.com".into(), "youtube.com".into()],
        ..sites()
    };
    let (mut d, id) = daemon_with(base.clone(), None);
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

    // Arm both Stop and Update cooldowns.
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, T + 1.0)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    let mut weaker = base.clone();
    weaker.websites.retain(|w| w != "reddit.com");
    assert_eq!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: weaker.clone(),
                password: None,
            },
            T + 2.0,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );

    // Wall clock jumps forward by 120 seconds while only 1 monotonic second passes.
    let jumped = T + 123.0;
    d.tick(jumped, 121.0, 1.0);

    // Both Stop and Update must remain refused at the jumped timestamp.
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, jumped)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert_eq!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: weaker.clone(),
                password: None,
            },
            jumped,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );

    // After the shifted cooldowns elapse, Update succeeds and Stop also succeeds.
    let shifted_update_until = d.status(jumped).blocks[0].exit_cooldown_until;
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: weaker,
                password: None,
            },
            shifted_update_until,
        )
        .ok
    );
    assert!(d.handle(Request::StopBlock { id }, shifted_update_until).ok);
}

#[test]
fn clock_jump_shifts_exit_cooldown_first_ready_at_alongside_until() {
    use deepwork_core::model::{EXIT_COOLDOWN_MAX_EXTENSIONS, EXIT_COOLDOWN_MAX_LIFETIME};

    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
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

    // Arm Stop cooldown, wait until ready, and perform 1 extension.
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, T + 1.0)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    let first_ready = T + 1.0 + EXIT_COOLDOWN_SECONDS;
    let first_ext = first_ready + 20.0;
    assert!(
        d.handle(Request::ExtendExit { id: id.clone() }, first_ext)
            .ok
    );

    // Forward wall-clock jump of +2 hours while 1 monotonic second passes.
    let fwd_skew = 7200.0;
    let after_fwd = first_ext + 1.0 + fwd_skew;
    d.tick(after_fwd, fwd_skew + 1.0, 1.0);
    let cd = d.p.blocks[0].rt.exit_cooldowns[&ExitCooldownAction::Stop];
    assert!((cd.until - (first_ext + fwd_skew)).abs() < 1e-6);
    assert!((cd.first_ready_at - (first_ready + fwd_skew)).abs() < 1e-6);
    assert_eq!(cd.extensions, 1);

    // Backward wall-clock jump of -1 hour while 1 monotonic second passes.
    let bwd_skew = -3600.0;
    let after_bwd = after_fwd + 1.0 + bwd_skew;
    d.tick(after_bwd, bwd_skew + 1.0, 1.0);
    let cd = d.p.blocks[0].rt.exit_cooldowns[&ExitCooldownAction::Stop];
    let expected_first_ready = first_ready + fwd_skew + bwd_skew;
    assert!((cd.until - (first_ext + fwd_skew + bwd_skew)).abs() < 1e-6);
    assert!((cd.first_ready_at - expected_first_ready).abs() < 1e-6);
    assert_eq!(cd.extensions, 1);

    // Remaining 9 extensions succeed, and the 11th is refused.
    let mut now = after_bwd;
    for i in 1..EXIT_COOLDOWN_MAX_EXTENSIONS {
        now += 30.0;
        let ext = d.handle(Request::ExtendExit { id: id.clone() }, now);
        assert!(
            ext.ok,
            "extension {i} after clock jumps should succeed: {:?}",
            ext.error
        );
    }
    let eleventh = d.handle(Request::ExtendExit { id: id.clone() }, now + 10.0);
    assert!(!eleventh.ok);
    assert_eq!(eleventh.error_code, Some(ErrorCode::Cooldown));
    assert!(now + 10.0 < expected_first_ready + EXIT_COOLDOWN_MAX_LIFETIME);
}

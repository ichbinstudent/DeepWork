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
    d.handle(
        Request::StartBlock {
            id,
            minutes: 60,
            pomodoro: None,
        },
        T,
    );
    d.tick(T + 1.0, 1.0, 1.0);
    // wall clock jumps two hours ahead within one tick
    let jumped = T + 2.0 + 7200.0;
    let plan = d.tick(jumped, 7201.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!((d.p.blocks[0].rt.session_until - (T + 3600.0 + 7200.0)).abs() < 1.0);
}

/// After the clock went back, the end of a freeze or of a block's protection
/// lies in the future again. Both are over all the same, also when the
/// clock is put right later.
#[test]
fn what_has_ended_stays_ended_when_the_clock_goes_back() {
    let cfg = BlockConfig {
        lock: LockKind::Strict,
        protect_until: T + 60.0,
        ..sites()
    };
    let (mut d, _) = daemon_with(cfg, None);
    d.p.frozen_until = T + 60.0;
    d.p.guesses.insert("x".into(), (3, T + 60.0));
    let protected = |d: &Daemon, now: f64| d.p.blocks[0].config.protect_until > now;
    assert!(d.tick(T, 1.0, 1.0).frozen);
    assert!(protected(&d, T));

    let over = T + 100.0;
    assert!(!d.tick(over, 100.0, 100.0).frozen);
    let back = over + 1.0 - 2.0 * 3600.0;
    assert!(!d.tick(back, back - over, 1.0).frozen, "still over");
    assert!(!protected(&d, back), "the block can still be changed");
    assert!(d.p.guesses["x"].1 <= back, "no new wait for the password");

    let right = back + 1.0 + 2.0 * 3600.0;
    assert!(!d.tick(right, right - back, 1.0).frozen);
    assert!(!protected(&d, right));

    // One that's running keeps the time it has left.
    d.p.frozen_until = right + 600.0;
    let back = right + 1.0 - DAY;
    assert!(d.tick(back, back - right, 1.0).frozen);
    assert!((d.p.frozen_until - back - 599.0).abs() < 1e-3);
}

/// The clock can't bring a break closer or put it off.
#[test]
fn clock_jump_keeps_the_rhythm_of_focus_and_breaks() {
    for skew in [17.0 * 60.0, -17.0 * 60.0, -DAY, 3.0 * 3600.0] {
        let cfg = BlockConfig {
            break_every: 25,
            break_length: 5,
            ..sites()
        };
        let (mut d, id) = daemon_with(cfg, None);
        d.handle(
            Request::StartBlock {
                id,
                minutes: 120,
                pomodoro: None,
            },
            T,
        );
        d.tick(T + 1.0, 1.0, 1.0);
        d.tick(T + 600.0, 599.0, 599.0);
        let now = T + 601.0 + skew;
        assert!(!d.tick(now, skew + 1.0, 1.0).domains.is_empty());
        let left = d.p.blocks[0].pomodoro_detail(now).unwrap();
        assert_eq!(left.cycle, 1);
        assert!(
            (left.seconds_until_switch - (25.0 * 60.0 - 601.0)).abs() < 2.0,
            "after {skew} s: {left:?}"
        );

        // The history shows how long it has really been on.
        let length = now - d.sessions.last().unwrap().start_ts;
        assert!((length - 601.0).abs() < 2.0, "after {skew} s: {length} s");
    }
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
    // Creating it went by the system's zone.
    pin_zone(utc.clone());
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

    // Days that weren't today in either zone still have the full allowance.
    // (Tomorrow is short of the minute used if it was already on in `prev`.)
    assert_eq!(d.p.blocks[0].allowance_left(t + 2.0 * DAY), 600.0);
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                minutes: 30,
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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

#[test]
fn clock_jump_shifts_cooldown_unlock_first_ready_at_alongside_unlock_at() {
    use deepwork_core::model::{COOLDOWN_CLAIM_MAX_EXTENSIONS, COOLDOWN_CLAIM_MAX_LIFETIME};

    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 5,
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

    // Arm cooldown unlock, wait until ready, and perform 1 extension.
    let first_ready = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 1.0)
        .data
        .as_f64()
        .unwrap();
    let first_ext = first_ready + 20.0;
    assert!(
        d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, first_ext)
            .ok
    );

    // Forward wall-clock jump of +2 hours while 1 monotonic second passes.
    let fwd_skew = 7200.0;
    let after_fwd = first_ext + 1.0 + fwd_skew;
    d.tick(after_fwd, fwd_skew + 1.0, 1.0);
    let rt = &d.p.blocks[0].rt;
    assert!((rt.cooldown_unlock_at - (first_ext + fwd_skew)).abs() < 1e-6);
    assert!((rt.cooldown_unlock_first_ready_at - (first_ready + fwd_skew)).abs() < 1e-6);
    assert_eq!(rt.cooldown_unlock_extensions, 1);

    // Backward wall-clock jump of -1 hour while 1 monotonic second passes.
    let bwd_skew = -3600.0;
    let after_bwd = after_fwd + 1.0 + bwd_skew;
    d.tick(after_bwd, bwd_skew + 1.0, 1.0);
    let rt = &d.p.blocks[0].rt;
    let expected_first_ready = first_ready + fwd_skew + bwd_skew;
    assert!((rt.cooldown_unlock_at - (first_ext + fwd_skew + bwd_skew)).abs() < 1e-6);
    assert!((rt.cooldown_unlock_first_ready_at - expected_first_ready).abs() < 1e-6);
    assert_eq!(rt.cooldown_unlock_extensions, 1);

    // Remaining 9 extensions succeed, and the 11th is refused.
    let mut now = after_bwd;
    for i in 1..COOLDOWN_CLAIM_MAX_EXTENSIONS {
        now += 60.0;
        let ext = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, now);
        assert!(
            ext.ok,
            "extension {i} after clock jumps should succeed: {:?}",
            ext.error
        );
    }
    let eleventh = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, now + 10.0);
    assert!(!eleventh.ok);
    assert_eq!(eleventh.error_code, Some(ErrorCode::Locked));
    assert!(now + 10.0 < expected_first_ready + COOLDOWN_CLAIM_MAX_LIFETIME);
}

#[test]
fn backward_clock_jump_preserves_scheduled_strict_and_hardcore_blocks() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let strict_cfg = BlockConfig {
        name: "Strict Scheduled".into(),
        websites: vec!["reddit.com".into()],
        schedule: window_around_t(),
        schedule_enabled: true,
        lock: LockKind::Strict,
        ..Default::default()
    };
    let strict_id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: strict_cfg.clone(),
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();
    let hardcore_cfg = BlockConfig {
        name: "Hardcore Scheduled".into(),
        websites: vec!["x.com".into()],
        schedule: window_around_t(),
        schedule_enabled: true,
        lock: LockKind::Hardcore,
        ..Default::default()
    };
    let hardcore_id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: hardcore_cfg.clone(),
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();

    // Advance past any undo grace window so both blocks are actively enforced and armed.
    let active_t = T + STRICT_UNDO_GRACE + 5.0;
    let initial = d.tick(active_t, STRICT_UNDO_GRACE + 5.0, STRICT_UNDO_GRACE + 5.0);
    assert!(initial.domains.contains("reddit.com"));
    assert!(initial.domains.contains("x.com"));
    assert!(initial.hardcore_until > active_t);
    let expected_remaining = d.p.blocks[0].sched_window(active_t).unwrap().1 - active_t;
    assert!(expected_remaining > 3000.0);

    // Wall clock jumps 3 hours backward (before the scheduled window start) in 1 monotonic second.
    let jumped = active_t - 3.0 * 3600.0 + 1.0;
    let plan = d.tick(jumped, -3.0 * 3600.0 + 1.0, 1.0);
    assert!(
        plan.domains.contains("reddit.com"),
        "strict scheduled block must keep enforcing after backward clock jump"
    );
    assert!(
        plan.domains.contains("x.com"),
        "hardcore scheduled block must keep enforcing after backward clock jump"
    );
    assert!(
        plan.hardcore_until > jumped,
        "hardcore mode must remain active after backward clock jump"
    );
    assert!(
        ((plan.hardcore_until - jumped) - (expected_remaining - 1.0)).abs() < 2.0,
        "hardcore deadline should preserve remaining time, got {}",
        plan.hardcore_until - jumped
    );

    // Both blocks remain locked against stopping, weakening settings, and deletion.
    assert!(
        !d.handle(
            Request::StopBlock {
                id: strict_id.clone()
            },
            jumped
        )
        .ok,
        "strict block must stay locked after backward jump"
    );
    assert!(
        !d.handle(
            Request::StopBlock {
                id: hardcore_id.clone(),
            },
            jumped,
        )
        .ok,
        "hardcore block must stay locked after backward jump"
    );
    let mut disabled = strict_cfg;
    disabled.schedule_enabled = false;
    assert!(
        !d.handle(
            Request::UpdateBlock {
                id: strict_id.clone(),
                config: disabled,
                password: None,
            },
            jumped,
        )
        .ok,
        "strict settings must remain protected after backward jump"
    );
    assert!(
        !d.handle(
            Request::DeleteBlock {
                id: strict_id.clone()
            },
            jumped
        )
        .ok,
        "strict block must not be deletable after backward jump"
    );
    assert!(
        !d.handle(
            Request::DeleteBlock {
                id: hardcore_id.clone(),
            },
            jumped,
        )
        .ok,
        "hardcore block must not be deletable after backward jump"
    );

    // Still active just before remaining time elapses, then expires after.
    let before_end = jumped + expected_remaining - 60.0;
    let plan_before_end = d.tick(
        before_end,
        expected_remaining - 60.0,
        expected_remaining - 60.0,
    );
    assert!(plan_before_end.domains.contains("reddit.com"));
    assert!(plan_before_end.domains.contains("x.com"));
    assert!(plan_before_end.hardcore_until > before_end);

    let after_end = jumped + expected_remaining + 60.0;
    let plan_after_end = d.tick(after_end, 120.0, 120.0);
    assert!(plan_after_end.domains.is_empty());
    assert_eq!(plan_after_end.hardcore_until, 0.0);
    assert!(d.handle(Request::StopBlock { id: strict_id }, after_end).ok);
    assert!(
        d.handle(Request::StopBlock { id: hardcore_id }, after_end)
            .ok
    );
}

#[test]
fn backward_clock_jump_keeps_suppressed_schedule_inactive_and_small_jump_keeps_window_end() {
    // 1. Skipped scheduled block stays inactive on a backward jump.
    let base = (T / 60.0).floor() * 60.0;
    let m = minute_of_week_in(base, &system_zone()).floor() as u32;
    assert!(m >= 60 && m + 120 <= WEEK_MINUTES);
    let cfg = BlockConfig {
        schedule: vec![[m + 10, m + 70]],
        schedule_enabled: true,
        lock: LockKind::Strict,
        ..sites()
    };
    let (mut d_skip, id_skip) = daemon_with(cfg, None);
    assert!(
        d_skip
            .handle(Request::SkipNextSchedule { id: id_skip }, base)
            .ok
    );
    let during_skipped = base + 20.0 * 60.0;
    assert!(d_skip.tick(during_skipped, 1.0, 1.0).domains.is_empty());
    let jumped_back = during_skipped - 3600.0 + 1.0;
    let plan_skipped = d_skip.tick(jumped_back, -3600.0 + 1.0, 1.0);
    assert!(
        plan_skipped.domains.is_empty(),
        "skipped scheduled block must stay inactive on backward jump"
    );
    assert_eq!(d_skip.p.blocks[0].rt.session_until, 0.0);

    // 2. Small backward jump landing inside the same scheduled window keeps the original end.
    let (mut d_small, _) = daemon_with(
        BlockConfig {
            schedule: window_around_t(),
            schedule_enabled: true,
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    let orig_end = d_small.p.blocks[0].sched_window(T).unwrap().1;
    assert!(!d_small.tick(T, 1.0, 1.0).domains.is_empty());
    // Jump backward by 10 minutes (still inside [T-60m, T+60m]).
    let small_back = T - 600.0 + 1.0;
    let plan_small = d_small.tick(small_back, -600.0 + 1.0, 1.0);
    assert!(plan_small.domains.contains("reddit.com"));
    let (_, active_end) = d_small.p.blocks[0].window(small_back).unwrap();
    assert!(
        (active_end - orig_end).abs() < 1.0,
        "small backward jump inside window should keep original schedule end: got {active_end}, expected {orig_end}"
    );
}

#[test]
fn sync_clock_and_zone_and_follow_zone_mark_runtime_dirty() {
    use deepwork_core::model::{fixed_zone, pin_zone};

    let utc = fixed_zone(0);
    let east = fixed_zone(5 * 3600);
    let mono0 = 1_000.0;

    // 1. Baseline initialization marks runtime_dirty.
    let mut d = Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
        T,
    );
    assert!(!d.runtime_dirty);
    d.sync_clock_and_zone(T, mono0, utc.clone());
    assert!(
        d.runtime_dirty,
        "baseline initialization must mark runtime_dirty"
    );
    assert_eq!(d.p.last_wall, Some(T));
    assert_eq!(d.p.last_boot_id.as_deref(), Some("boot-1"));
    assert!(d.p.last_zone.is_some());

    // 2. Routine ticks within STATS_SAVE_INTERVAL do not mark runtime_dirty or stats_dirty.
    d.runtime_dirty = false;
    d.stats_dirty = false;
    d.sync_clock_and_zone(T + 1.0, mono0 + 1.0, utc.clone());
    assert!(!d.runtime_dirty);
    assert!(!d.stats_dirty);
    d.sync_clock_and_zone(T + 29.0, mono0 + 29.0, utc.clone());
    assert!(!d.runtime_dirty);
    assert!(!d.stats_dirty);

    // 3. Periodic baseline drift (>= 30s monotonic advance) marks runtime_dirty.
    d.sync_clock_and_zone(T + 30.0, mono0 + 30.0, utc.clone());
    assert!(
        d.runtime_dirty,
        "30s baseline drift must mark runtime_dirty"
    );
    d.runtime_dirty = false;
    d.sync_clock_and_zone(T + 31.0, mono0 + 31.0, utc.clone());
    assert!(
        !d.runtime_dirty,
        "subsequent tick right after periodic mark must stay clean"
    );

    // 4. follow_zone_with marks runtime_dirty on zone initialization and zone change only.
    let mut d_zone = Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
        T,
    );
    assert!(!d_zone.runtime_dirty);
    d_zone.follow_zone_with(utc.clone(), T);
    assert!(
        d_zone.runtime_dirty,
        "initial zone persistence must mark runtime_dirty"
    );
    d_zone.runtime_dirty = false;
    d_zone.follow_zone_with(utc.clone(), T + 1.0);
    assert!(
        !d_zone.runtime_dirty,
        "unchanged zone must not mark runtime_dirty"
    );
    d_zone.follow_zone_with(east.clone(), T + 2.0);
    assert!(
        d_zone.runtime_dirty,
        "changing zone must mark runtime_dirty even without active blocks"
    );

    // 5. Boot ID change marks runtime_dirty immediately even with <30s monotonic delta.
    let persisted = d.p.clone();
    let mut restarted_same_boot = Daemon::new_at(
        persisted.clone(),
        "boot-1".into(),
        Capabilities::all("test"),
        T + 35.0,
    );
    restarted_same_boot.sync_clock_and_zone(T + 35.0, mono0 + 35.0, utc.clone());
    if crate::STEADY_IS_BOOT_TIME {
        assert!(
            !restarted_same_boot.runtime_dirty,
            "same-boot restart within 30s with unchanged zone stays clean"
        );
    }

    let mut restarted_new_boot = Daemon::new_at(
        persisted,
        "boot-2".into(),
        Capabilities::all("test"),
        T + 35.0,
    );
    restarted_new_boot.sync_clock_and_zone(T + 35.0, 10.0, utc);
    assert!(
        restarted_new_boot.runtime_dirty,
        "boot ID change must mark runtime_dirty"
    );
    assert_eq!(restarted_new_boot.p.last_boot_id.as_deref(), Some("boot-2"));

    pin_zone(system_zone());
}

#[test]
fn carry_over_daily_counter_preserves_higher_usage_and_skips_noops() {
    use std::collections::BTreeMap;

    use super::super::clock::carry_over_daily_counter;

    let mut map = BTreeMap::new();
    map.insert("2026-01-01".to_string(), 300.0);

    // Same key is a no-op.
    assert!(!carry_over_daily_counter(
        &mut map,
        "2026-01-01",
        "2026-01-01"
    ));
    assert_eq!(map.len(), 1);

    // Missing old key or non-positive usage is a no-op and does not insert new_key.
    assert!(!carry_over_daily_counter(
        &mut map,
        "2026-01-02",
        "2026-01-03"
    ));
    assert!(!map.contains_key("2026-01-03"));
    map.insert("2026-01-02".to_string(), 0.0);
    assert!(!carry_over_daily_counter(
        &mut map,
        "2026-01-02",
        "2026-01-03"
    ));
    assert!(!map.contains_key("2026-01-03"));

    // Positive usage copies into an absent target key.
    assert!(carry_over_daily_counter(
        &mut map,
        "2026-01-01",
        "2026-01-03"
    ));
    assert_eq!(map["2026-01-03"], 300.0);

    // Lower usage does not overwrite a higher existing target key.
    map.insert("2026-01-04".to_string(), 500.0);
    assert!(!carry_over_daily_counter(
        &mut map,
        "2026-01-01",
        "2026-01-04"
    ));
    assert_eq!(map["2026-01-04"], 500.0);

    // Higher usage overwrites a lower existing target key.
    assert!(carry_over_daily_counter(
        &mut map,
        "2026-01-04",
        "2026-01-03"
    ));
    assert_eq!(map["2026-01-03"], 500.0);
}

#[test]
fn shift_block_config_timers_is_lazy_and_shifts_only_pending_entries() {
    use super::super::clock::shift_block_config_timers;

    // 1. Neither protect_until nor one_off_sessions after real_now: Arc is not cloned.
    let original = Arc::new(BlockConfig {
        protect_until: T - 10.0,
        one_off_sessions: vec![[T - 600.0, T - 60.0]],
        ..sites()
    });
    let mut cfg = Arc::clone(&original);
    assert!(!shift_block_config_timers(&mut cfg, T, 3600.0));
    assert!(
        Arc::ptr_eq(&cfg, &original),
        "unchanged config must not trigger Arc::make_mut"
    );

    // 2. Pending protect_until and mixed past/future one_off_sessions: only future entries shift.
    let original_mixed = Arc::new(BlockConfig {
        protect_until: T + 1200.0,
        one_off_sessions: vec![
            [T - 600.0, T - 60.0],
            [T - 30.0, T + 300.0],
            [T + 600.0, T + 1800.0],
        ],
        ..sites()
    });
    let mut cfg_mixed = Arc::clone(&original_mixed);
    assert!(shift_block_config_timers(&mut cfg_mixed, T, 7200.0));
    assert!(!Arc::ptr_eq(&cfg_mixed, &original_mixed));
    assert_eq!(cfg_mixed.protect_until, T + 1200.0 + 7200.0);
    assert_eq!(
        cfg_mixed.one_off_sessions,
        vec![
            [T - 600.0, T - 60.0],
            [T - 30.0 + 7200.0, T + 300.0 + 7200.0],
            [T + 600.0 + 7200.0, T + 1800.0 + 7200.0],
        ]
    );

    // 3. Through adjust_for_clock_jump, config_dirty / config_version only bump when config shifts.
    let (mut d_clean, _) = daemon_with(sites(), None);
    d_clean.config_dirty = false;
    let ver_before = d_clean.config_version;
    assert!(d_clean.adjust_for_clock_jump(T + 3601.0, 3601.0, 1.0));
    assert!(!d_clean.config_dirty);
    assert_eq!(d_clean.config_version, ver_before);

    let (mut d_dirty, _) = daemon_with(
        BlockConfig {
            protect_until: T + 1800.0,
            ..sites()
        },
        None,
    );
    d_dirty.config_dirty = false;
    let ver_before_dirty = d_dirty.config_version;
    assert!(d_dirty.adjust_for_clock_jump(T + 3601.0, 3601.0, 1.0));
    assert!(d_dirty.config_dirty);
    assert!(d_dirty.config_version > ver_before_dirty);
    assert!((d_dirty.p.blocks[0].config.protect_until - (T + 1800.0 + 3600.0)).abs() < 1e-6);
}

#[test]
fn preserve_scheduled_window_respects_session_start_rules_across_zone_and_clock_jump() {
    use deepwork_core::model::{fixed_zone, pin_zone, utc_offset};

    use super::super::clock::preserve_scheduled_window;

    // 1. Direct helper checks for pull_start_earlier = true vs false.
    let (mut d, _) = daemon_with(sites(), None);
    let b = &mut d.p.blocks[0];
    b.rt.session_start = T - 100.0;
    b.rt.session_until = T + 600.0;

    // Ended or absent window is a no-op.
    assert!(!preserve_scheduled_window(b, None, T, true));
    assert!(!preserve_scheduled_window(b, Some((T - 500.0, T)), T, true));
    assert_eq!(b.rt.session_start, T - 100.0);
    assert_eq!(b.rt.session_until, T + 600.0);

    // pull_start_earlier = false keeps active session_start while extending session_until.
    assert!(preserve_scheduled_window(
        b,
        Some((T - 1200.0, T + 1800.0)),
        T,
        false
    ));
    assert_eq!(b.rt.session_start, T - 100.0);
    assert_eq!(b.rt.session_until, T + 1800.0);

    // pull_start_earlier = true pulls session_start back to earlier window start.
    assert!(preserve_scheduled_window(
        b,
        Some((T - 1200.0, T + 2400.0)),
        T,
        true
    ));
    assert_eq!(b.rt.session_start, T - 1200.0);
    assert_eq!(b.rt.session_until, T + 2400.0);

    // 2. End-to-end difference: zone_changed pulls session_start earlier; clock jump preserves it.
    let sys = system_zone();
    let east = fixed_zone(utc_offset(&sys, T) + 5 * 3600);
    let m_east = minute_of_week_in(T, &east) as u32;
    assert!(m_east >= 60 && m_east + 60 <= WEEK_MINUTES);
    let (mut d_zone, _) = daemon_with(
        BlockConfig {
            schedule: vec![[m_east - 60, m_east + 60]],
            schedule_enabled: true,
            ..sites()
        },
        None,
    );
    let (sched_start, sched_end) = d_zone.p.blocks[0].sched_window_in(T, &east).unwrap();
    d_zone.p.blocks[0].rt.session_start = T - 120.0;
    d_zone.p.blocks[0].rt.session_until = T + 300.0;
    assert!(sched_start < d_zone.p.blocks[0].rt.session_start);
    pin_zone(sys.clone());
    d_zone.zone_changed(&east, T);
    assert!((d_zone.p.blocks[0].rt.session_start - sched_start).abs() < 1e-6);
    assert!((d_zone.p.blocks[0].rt.session_until - sched_end).abs() < 1e-6);

    let (mut d_jump, _) = daemon_with(
        BlockConfig {
            schedule: window_around_t(),
            schedule_enabled: true,
            ..sites()
        },
        None,
    );
    let (jump_sched_start, jump_sched_end) = d_jump.p.blocks[0].sched_window(T).unwrap();
    d_jump.p.blocks[0].rt.session_start = T - 120.0;
    d_jump.p.blocks[0].rt.session_until = T + 300.0;
    assert!(jump_sched_start < d_jump.p.blocks[0].rt.session_start);
    let skew = 3600.0;
    let jumped = T + skew + 1.0;
    assert!(d_jump.adjust_for_clock_jump(jumped, skew + 1.0, 1.0));
    // Active session_start is NOT replaced by the scheduled window's start (only session_until extends).
    // It moves with the clock, so the session has been on for as long as before.
    assert!((d_jump.p.blocks[0].rt.session_start - (T + skew - 120.0)).abs() < 1e-6);
    let expected_until = jumped + (jump_sched_end - (T + 1.0));
    assert!((d_jump.p.blocks[0].rt.session_until - expected_until).abs() < 1e-6);

    pin_zone(system_zone());
}

#[test]
fn scheduled_freeze_preserved_across_zone_change_and_clock_jump() {
    use deepwork_core::model::{fixed_zone, pin_zone, utc_offset};

    let sys = system_zone();
    let east = fixed_zone(utc_offset(&sys, T) + 5 * 3600);
    let m_east = minute_of_week_in(T, &east) as u32;
    assert!(m_east >= 60 && m_east + 60 <= WEEK_MINUTES);

    // 1. Time zone change preserves active scheduled freeze remaining time.
    let mut d_zone = Daemon::new(
        Persisted {
            settings: Settings {
                freeze_schedule: vec![[m_east - 60, m_east + 60]],
                freeze_schedule_enabled: true,
                ..Settings::default()
            },
            ..Persisted::default()
        },
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let (_, east_end) = d_zone
        .scheduled_freeze_window_at(T, minute_of_week_in(T, &east))
        .unwrap();
    pin_zone(sys.clone());
    d_zone.zone_changed(&east, T);
    assert!((d_zone.p.frozen_until - east_end).abs() < 1e-6);
    assert!(d_zone.runtime_dirty);
    assert!(d_zone.events.iter().any(|e| e.title.contains("Time zone")));

    // 2. Clock jump computes active scheduled freeze before shifting freeze_skip_until.
    let mut d_jump = Daemon::new(
        Persisted {
            settings: Settings {
                freeze_schedule: window_around_t(),
                freeze_schedule_enabled: true,
                ..Settings::default()
            },
            ..Persisted::default()
        },
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let (_, sched_end) = d_jump
        .scheduled_freeze_window_at(T, deepwork_core::model::minute_of_week(T))
        .unwrap();
    let skew = 3.0 * 3600.0;
    let jumped = T + skew + 1.0;
    assert!(d_jump.adjust_for_clock_jump(jumped, skew + 1.0, 1.0));
    let expected_until = jumped + (sched_end - (T + 1.0));
    assert!((d_jump.p.frozen_until - expected_until).abs() < 1e-6);

    pin_zone(system_zone());
}

#[test]
fn backward_zone_shift_pins_zone_during_imminent_commitment_lock() {
    use deepwork_core::model::{current_zone, fixed_zone, pin_zone, utc_offset, zones_differ};

    let sys = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let east = fixed_zone(utc_offset(&sys, base) + 5 * 3600);
    let m_east = minute_of_week_in(base, &east).floor() as u32;
    assert!(m_east + 70 <= WEEK_MINUTES);

    let cfg = BlockConfig {
        schedule: vec![[m_east + 3, m_east + 63]],
        schedule_enabled: true,
        lock: LockKind::Strict,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg.clone(), None);
    d.follow_zone_with(east.clone(), base);
    d.runtime_dirty = false;
    let events_before = d.events.len();

    // Backward timezone shift during imminent commitment lock keeps old zone pinned.
    d.follow_zone_with(sys.clone(), base + 1.0);
    assert!(
        d.zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &east, base + 1.0)),
        "daemon zone should remain pinned to old zone"
    );
    assert!(!zones_differ(&current_zone(), &east, base + 1.0));
    assert_eq!(
        d.p.last_zone,
        Some(PersistedZone::from_zone(&east, base + 1.0))
    );
    assert!(
        !d.runtime_dirty,
        "deferring zone change must not dirty runtime state when old zone is already persisted"
    );
    assert_eq!(d.events.len(), events_before);

    // Direct zone_changed call also defers while imminent commitment lock is active.
    pin_zone(sys.clone());
    d.zone_changed(&east, base + 2.0);
    assert!(
        d.zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &east, base + 2.0))
    );
    assert!(!zones_differ(&current_zone(), &east, base + 2.0));
    assert_eq!(
        d.p.last_zone,
        Some(PersistedZone::from_zone(&east, base + 2.0))
    );
    assert!(!d.runtime_dirty);
    assert_eq!(d.events.len(), events_before);

    // Weakening or deleting the block remains refused even though OS zone is `sys`.
    let mut disabled = cfg;
    disabled.schedule_enabled = false;
    assert!(
        !d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: disabled,
                password: None,
            },
            base + 3.0,
        )
        .ok,
        "schedule weakening must remain commitment-locked"
    );
    assert!(
        !d.handle(Request::DeleteBlock { id }, base + 4.0).ok,
        "block deletion must remain commitment-locked"
    );

    // Restarting from persisted state while OS zone differs keeps old zone pinned.
    let mut restarted = Daemon::new_at(
        d.p.clone(),
        "boot-1".into(),
        Capabilities::all("test"),
        base + 5.0,
    );
    restarted.sync_clock_and_zone(base + 5.0, 100.0, sys.clone());
    assert!(
        restarted
            .zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &east, base + 5.0))
    );
    assert!(!zones_differ(&current_zone(), &east, base + 5.0));
    assert_eq!(
        restarted.p.last_zone,
        Some(PersistedZone::from_zone(&east, base + 5.0))
    );

    // Once the scheduled window starts in `east`, it is preserved as a session and `sys` is adopted.
    let start_t = base + 3.0 * 60.0 + 1.0;
    let expected_end = base + 63.0 * 60.0;
    d.follow_zone_with(sys.clone(), start_t);
    assert!(
        d.zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &sys, start_t)),
        "new zone should be adopted once imminent window becomes active"
    );
    assert!(!zones_differ(&current_zone(), &sys, start_t));
    assert_eq!(d.p.last_zone, Some(PersistedZone::from_zone(&sys, start_t)));
    assert!(
        (d.p.blocks[0].rt.session_until - expected_end).abs() < 1e-6,
        "started scheduled window must be preserved into session_until"
    );
    assert!(d.events.iter().any(|e| e.title.contains("Time zone")));

    pin_zone(system_zone());
}

#[test]
fn backward_zone_shift_adopts_zone_after_commitment_unlock() {
    use deepwork_core::model::{current_zone, fixed_zone, pin_zone, utc_offset, zones_differ};

    let sys = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let east = fixed_zone(utc_offset(&sys, base) + 5 * 3600);
    let m_east = minute_of_week_in(base, &east).floor() as u32;
    assert!(m_east + 70 <= WEEK_MINUTES);

    let (password, _) = test_password();
    let cfg = BlockConfig {
        schedule: vec![[m_east + 3, m_east + 63]],
        schedule_enabled: true,
        lock: LockKind::Password,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, Some(&password));
    d.follow_zone_with(east.clone(), base);
    d.runtime_dirty = false;

    // Pinned while commitment-locked.
    d.follow_zone_with(sys.clone(), base + 1.0);
    assert!(
        d.zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &east, base + 1.0))
    );
    assert!(!d.runtime_dirty);

    // Unlock settings to resolve the commitment lock.
    let unlock = d.handle(
        Request::Unlock {
            id,
            response: password,
            scope: UnlockScope::Settings,
        },
        base + 2.0,
    );
    assert!(unlock.ok, "{:?}", unlock.error);

    // Next timezone sync adopts `sys`.
    d.follow_zone_with(sys.clone(), base + 3.0);
    assert!(
        d.zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &sys, base + 3.0)),
        "new zone should be adopted after commitment lock is unlocked"
    );
    assert!(!zones_differ(&current_zone(), &sys, base + 3.0));
    assert_eq!(
        d.p.last_zone,
        Some(PersistedZone::from_zone(&sys, base + 3.0))
    );

    pin_zone(system_zone());
}

#[test]
fn backward_zone_shift_pins_zone_during_imminent_scheduled_freeze() {
    use deepwork_core::model::{current_zone, fixed_zone, pin_zone, utc_offset, zones_differ};

    let sys = system_zone();
    let base = (T / 60.0).floor() * 60.0;
    let east = fixed_zone(utc_offset(&sys, base) + 5 * 3600);
    let m_east = minute_of_week_in(base, &east).floor() as u32;
    assert!(m_east + 70 <= WEEK_MINUTES);

    let make_daemon = || {
        let mut d = Daemon::new_at(
            Persisted {
                settings: Settings {
                    freeze_schedule: vec![[m_east + 10, m_east + 70]],
                    freeze_schedule_enabled: true,
                    ..Settings::default()
                },
                ..Persisted::default()
            },
            "boot-1".into(),
            Capabilities::all("test"),
            base,
        );
        d.follow_zone_with(east.clone(), base);
        d.runtime_dirty = false;
        d
    };

    // 1. Backward shift during imminent scheduled freeze keeps old zone pinned and enforces cooldown.
    let mut d_skip = make_daemon();
    let events_before = d_skip.events.len();
    d_skip.follow_zone_with(sys.clone(), base + 1.0);
    assert!(
        d_skip
            .zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &east, base + 1.0)),
        "daemon zone should remain pinned while scheduled freeze is imminent"
    );
    assert!(!zones_differ(&current_zone(), &east, base + 1.0));
    assert_eq!(
        d_skip.p.last_zone,
        Some(PersistedZone::from_zone(&east, base + 1.0))
    );
    assert!(!d_skip.runtime_dirty);
    assert_eq!(d_skip.events.len(), events_before);

    // Skipping the next freeze still requires the exit cooldown.
    let first_skip = d_skip.handle(Request::SkipNextFreeze, base + 2.0);
    assert!(!first_skip.ok);
    assert_eq!(first_skip.error_code, Some(ErrorCode::Cooldown));

    // Completing the exit cooldown skips the freeze and allows adopting `sys`.
    let after_cooldown = base + 2.0 + EXIT_COOLDOWN_SECONDS;
    let second_skip = d_skip.handle(Request::SkipNextFreeze, after_cooldown);
    assert!(second_skip.ok, "{:?}", second_skip.error);
    d_skip.follow_zone_with(sys.clone(), after_cooldown + 1.0);
    assert!(
        d_skip
            .zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &sys, after_cooldown + 1.0)),
        "new zone should be adopted after imminent freeze is skipped"
    );
    assert!(!zones_differ(&current_zone(), &sys, after_cooldown + 1.0));
    assert_eq!(
        d_skip.p.last_zone,
        Some(PersistedZone::from_zone(&sys, after_cooldown + 1.0))
    );

    // 2. When the imminent scheduled freeze starts, it is preserved into `frozen_until` and `sys` is adopted.
    let mut d_start = make_daemon();
    d_start.follow_zone_with(sys.clone(), base + 1.0);
    assert!(
        d_start
            .zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &east, base + 1.0))
    );
    let start_t = base + 10.0 * 60.0 + 1.0;
    let expected_end = base + 70.0 * 60.0;
    d_start.follow_zone_with(sys.clone(), start_t);
    assert!(
        d_start
            .zone
            .as_ref()
            .is_some_and(|z| !zones_differ(z, &sys, start_t)),
        "new zone should be adopted once scheduled freeze starts"
    );
    assert!(!zones_differ(&current_zone(), &sys, start_t));
    assert_eq!(
        d_start.p.last_zone,
        Some(PersistedZone::from_zone(&sys, start_t))
    );
    assert!(
        (d_start.p.frozen_until - expected_end).abs() < 1e-6,
        "started scheduled freeze must be preserved into frozen_until"
    );
    assert!(d_start.events.iter().any(|e| e.title.contains("Time zone")));

    pin_zone(system_zone());
}

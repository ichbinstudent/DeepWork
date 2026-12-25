use super::*;

#[test]
fn tick_emits_block_warning_once_per_lead_time_for_scheduled_start() {
    let start = T + 600.0;
    let local_mow = deepwork_core::model::minute_of_week(start) as u32;
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );

    // Create a scheduled block with websites, plus an empty scheduled block that must not warn.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Deep Focus".into(),
                websites: vec!["reddit.com".into()],
                schedule: vec![[local_mow, local_mow + 60]],
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let r_empty = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Empty Block".into(),
                schedule: vec![[local_mow, local_mow + 60]],
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r_empty.ok);

    // 10 minutes before start -> no warning.
    d.tick(start - 600.0, 1.0, 1.0);
    assert!(warning_events(&d).is_empty());

    // 5 minutes before start -> exactly one 5-minute warning for Deep Focus.
    d.tick(start - 300.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);
    assert_eq!(warning_events(&d)[0].kind, "block_warning");
    assert_eq!(
        warning_events(&d)[0].block_id,
        Some(d.p.blocks[0].id.clone())
    );
    assert!(freeze_warning_events(&d).is_empty());
    assert!(warning_events(&d)[0].title.contains("Deep Focus"));
    assert!(warning_events(&d)[0].body.contains("5 minutes"));

    // Subsequent ticks within the 5-minute window do not duplicate.
    d.tick(start - 299.0, 1.0, 1.0);
    d.tick(start - 250.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);

    // 1 minute before start -> 1-minute warning fires once.
    d.tick(start - 60.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);
    assert!(warning_events(&d)[1].body.contains("1 minute"));
    d.tick(start - 59.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);

    // At start -> enforcing begins, no extra warning.
    d.tick(start, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);
    assert!(d.block_status(&d.p.blocks[0], start).enforcing);
}

#[test]
fn tick_skips_warning_when_skip_until_covers_scheduled_start() {
    let start = T + 600.0;
    let local_mow = deepwork_core::model::minute_of_week(start) as u32;
    let (mut d, _) = daemon_with(
        BlockConfig {
            name: "Skipped".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[local_mow, local_mow + 60]],
            schedule_enabled: true,
            ..Default::default()
        },
        None,
    );
    d.p.blocks[0].rt.skip_until = start + 3600.0;

    d.tick(start - 300.0, 1.0, 1.0);
    d.tick(start - 60.0, 1.0, 1.0);
    assert!(warning_events(&d).is_empty());
}

#[test]
fn tick_emits_block_warning_for_pomodoro_break_end() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Pomodoro".into(),
            websites: vec!["reddit.com".into()],
            break_every: 25,
            break_length: 10,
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
            T
        )
        .ok
    );
    // Focus runs [T, T + 1500), break runs [T + 1500, T + 2100).
    let break_end = T + 2100.0;

    // During focus (enforcing) -> no warning.
    d.tick(T + 100.0, 1.0, 1.0);
    assert!(warning_events(&d).is_empty());

    // Enter break with 10 min left -> no warning yet.
    d.tick(T + 1500.0, 1.0, 1.0);
    assert!(warning_events(&d).is_empty());

    // 5 minutes before break ends -> one 5-minute warning.
    d.tick(break_end - 300.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);
    assert_eq!(warning_events(&d)[0].kind, "block_warning");
    assert!(freeze_warning_events(&d).is_empty());
    assert!(warning_events(&d)[0].title.contains("Pomodoro"));
    assert!(warning_events(&d)[0].body.contains("5 minutes"));
    d.tick(break_end - 299.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);

    // 1 minute before break ends -> one 1-minute warning.
    d.tick(break_end - 60.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);
    assert!(warning_events(&d)[1].body.contains("1 minute"));
    d.tick(break_end - 59.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);

    // Break ends -> enforcement resumes, no extra warning.
    d.tick(break_end, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);
    assert!(d.block_status(&d.p.blocks[0], break_end).enforcing);
}

#[test]
fn tick_emits_block_warning_for_allowance_break_end() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Allowance".into(),
            websites: vec!["reddit.com".into()],
            allowance_minutes: 30,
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
            T
        )
        .ok
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 10
            },
            T + 10.0
        )
        .ok
    );
    let pause_until = T + 610.0;

    // 5 minutes before allowance break ends -> 5-minute warning once.
    d.tick(pause_until - 300.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);
    assert!(warning_events(&d)[0].title.contains("Allowance"));
    assert!(warning_events(&d)[0].body.contains("5 minutes"));
    d.tick(pause_until - 299.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);

    // 1 minute before allowance break ends -> 1-minute warning once.
    d.tick(pause_until - 60.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);
    assert!(warning_events(&d)[1].body.contains("1 minute"));
    d.tick(pause_until - 59.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);

    // Short 2-minute break must not emit a bogus 5-minute warning.
    d.tick(pause_until, 1.0, 1.0);
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 2
            },
            pause_until + 10.0
        )
        .ok
    );
    let short_end = pause_until + 130.0;
    d.tick(short_end - 119.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);
    d.tick(short_end - 60.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 3);
    assert!(warning_events(&d)[2].body.contains("1 minute"));
}

#[test]
fn updating_warning_minutes_allowed_while_locked_and_validates_inputs() {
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
                minutes: 30,
                pomodoro: None
            },
            T
        )
        .ok
    );
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    d.tick(after_grace, 1.0, 1.0);
    assert!(d.status(after_grace).blocks[0].locked);

    // Updating warning_minutes succeeds while locked, normalizing descending & deduplicated.
    let updated = Settings {
        warning_minutes: vec![2, 10, 2],
        ..d.p.settings.clone()
    };
    assert!(
        d.handle(
            Request::SetSettings { settings: updated },
            after_grace + 1.0
        )
        .ok
    );
    assert_eq!(
        d.status(after_grace + 1.0).settings.warning_minutes,
        vec![10, 2]
    );

    // Clearing warning_minutes (disabling warnings) also succeeds while locked.
    let disabled = Settings {
        warning_minutes: vec![],
        ..d.p.settings.clone()
    };
    assert!(
        d.handle(
            Request::SetSettings { settings: disabled },
            after_grace + 2.0
        )
        .ok
    );
    assert!(
        d.status(after_grace + 2.0)
            .settings
            .warning_minutes
            .is_empty()
    );

    // Invalid inputs are rejected with InvalidInput.
    for bad in [vec![0], vec![61], vec![1, 2, 3, 4, 5, 6]] {
        let s = Settings {
            warning_minutes: bad,
            ..d.p.settings.clone()
        };
        let r = d.handle(Request::SetSettings { settings: s }, after_grace + 3.0);
        assert!(!r.ok);
        assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));
    }
}

#[test]
fn clock_jump_does_not_trigger_duplicate_or_spurious_warnings() {
    // Part 1: Allowance break warning already fired, then wall clock jumps +1 hour.
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "BreakClock".into(),
            websites: vec!["reddit.com".into()],
            allowance_minutes: 30,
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
            T
        )
        .ok
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 10
            },
            T + 10.0
        )
        .ok
    );
    let pause_until = T + 610.0;

    // 5-minute warning fires once at remaining = 300s.
    d.tick(pause_until - 300.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);

    // Wall clock jumps forward by 3600s (mono_dt = 1s). pause_until shifts by +3599s.
    let jumped_now = (pause_until - 300.0) + 3600.0;
    d.tick(jumped_now, 3600.0, 1.0);
    // No duplicate 5-minute warning on the jump tick or the next tick.
    assert_eq!(warning_events(&d).len(), 1);
    d.tick(jumped_now + 1.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);

    // 1-minute warning still fires normally when the shifted break reaches 60s left.
    let shifted_end = d.p.blocks[0].rt.pause_until;
    d.tick(shifted_end - 60.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 2);
    assert!(warning_events(&d)[1].body.contains("1 minute"));

    // Part 2: Wall clock jumps forward directly into a scheduled block's 5-minute window.
    let start = T + 1800.0;
    let local_mow = deepwork_core::model::minute_of_week(start) as u32;
    let (mut d2, _) = daemon_with(
        BlockConfig {
            name: "SchedClock".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[local_mow, local_mow + 60]],
            schedule_enabled: true,
            ..Default::default()
        },
        None,
    );
    d2.tick(start - 600.0, 1.0, 1.0);
    assert!(warning_events(&d2).is_empty());

    // Jump forward 330s into remaining = 270s (inside 5-minute window).
    d2.tick(start - 270.0, 330.0, 1.0);
    assert!(warning_events(&d2).is_empty());
    // Next normal tick must also not emit a spurious 5-minute warning.
    d2.tick(start - 269.0, 1.0, 1.0);
    assert!(warning_events(&d2).is_empty());

    // Naturally crossing the 1-minute lead time still emits the 1-minute warning.
    d2.tick(start - 60.0, 1.0, 1.0);
    assert_eq!(warning_events(&d2).len(), 1);
    assert!(warning_events(&d2)[0].body.contains("1 minute"));
}

#[test]
fn persisted_state_without_warning_minutes_loads_with_defaults() {
    let raw = r#"{"format":1,"blocks":[],"frozen_until":0.0,"stats":{},"settings":{"block_doh":true,"https_filter":false}}"#;
    let p: Persisted = serde_json::from_str(raw).unwrap();
    assert_eq!(p.format, STATE_FORMAT);
    assert_eq!(p.settings.warning_minutes, vec![5, 1]);
}

#[test]
fn pomodoro_long_break_emits_break_end_warnings_at_long_break_end() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "LongPomo".into(),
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
                id,
                minutes: 120,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // Cycle 2 long break spans [T + 55m, T + 70m].
    // At T + 58m (12m left in long break): no warning yet.
    d.tick(T + 58.0 * 60.0, 1.0, 1.0);
    assert!(warning_events(&d).is_empty());

    // At T + 65m (5m left in long break): 5-minute warning fires.
    d.tick(T + 65.0 * 60.0, 1.0, 1.0);
    let w5 = warning_events(&d);
    assert_eq!(w5.len(), 1);
    assert_eq!(w5[0].title, "LongPomo resumes soon");
    assert!(w5[0].body.contains("5 minutes"));

    // At T + 69m (1m left in long break): 1-minute warning fires.
    d.tick(T + 69.0 * 60.0, 1.0, 1.0);
    let w1 = warning_events(&d);
    assert_eq!(w1.len(), 2);
    assert!(w1[1].body.contains("1 minute"));
}

#[test]
fn tick_emits_scheduled_freeze_warning_once_per_lead_time() {
    let start = T + 600.0;
    let local_mow = deepwork_core::model::minute_of_week(start) as u32;
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let settings = Settings {
        freeze_schedule: vec![[local_mow, local_mow + 60]],
        freeze_schedule_enabled: true,
        ..d.p.settings.clone()
    };
    assert!(
        d.handle(Request::SetSettings { settings }, start - 600.0)
            .ok
    );

    // 10 minutes before freeze -> no warning.
    d.tick(start - 600.0, 1.0, 1.0);
    assert!(freeze_warning_events(&d).is_empty());
    assert!(warning_events(&d).is_empty());

    // 5 minutes before freeze -> 5-minute freeze warning fires once.
    d.tick(start - 300.0, 1.0, 1.0);
    assert_eq!(freeze_warning_events(&d).len(), 1);
    assert!(warning_events(&d).is_empty());
    assert_eq!(freeze_warning_events(&d)[0].kind, "freeze_warning");
    assert_eq!(freeze_warning_events(&d)[0].title, "Freeze starts soon");
    assert_eq!(
        freeze_warning_events(&d)[0].body,
        "Screen locks in 5 minutes. Save your work."
    );

    // Subsequent ticks within the 5-minute window do not duplicate.
    d.tick(start - 299.0, 1.0, 1.0);
    d.tick(start - 250.0, 1.0, 1.0);
    assert_eq!(freeze_warning_events(&d).len(), 1);

    // 1 minute before freeze -> 1-minute freeze warning fires once.
    d.tick(start - 60.0, 1.0, 1.0);
    assert_eq!(freeze_warning_events(&d).len(), 2);
    assert!(warning_events(&d).is_empty());
    assert_eq!(freeze_warning_events(&d)[1].kind, "freeze_warning");
    assert_eq!(freeze_warning_events(&d)[1].title, "Freeze starts soon");
    assert_eq!(
        freeze_warning_events(&d)[1].body,
        "Screen locks in 1 minute. Save your work."
    );
    d.tick(start - 59.0, 1.0, 1.0);
    assert_eq!(freeze_warning_events(&d).len(), 2);

    // At freeze start -> frozen begins, no extra warning.
    let plan = d.tick(start, 1.0, 1.0);
    assert_eq!(freeze_warning_events(&d).len(), 2);
    assert!(warning_events(&d).is_empty());
    assert!(plan.frozen);
}

#[test]
fn clock_jump_suppresses_scheduled_freeze_warning_without_re_emitting() {
    let start = T + 1800.0;
    let local_mow = deepwork_core::model::minute_of_week(start) as u32;
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let settings = Settings {
        freeze_schedule: vec![[local_mow, local_mow + 60]],
        freeze_schedule_enabled: true,
        ..d.p.settings.clone()
    };
    assert!(
        d.handle(Request::SetSettings { settings }, start - 600.0)
            .ok
    );

    d.tick(start - 600.0, 1.0, 1.0);
    assert!(freeze_warning_events(&d).is_empty());

    // Jump forward 330s into remaining = 270s (inside 5-minute freeze window).
    d.tick(start - 270.0, 330.0, 1.0);
    assert!(freeze_warning_events(&d).is_empty());
    // Next normal tick must also not emit the suppressed 5-minute freeze warning.
    d.tick(start - 269.0, 1.0, 1.0);
    assert!(freeze_warning_events(&d).is_empty());

    // Naturally crossing the 1-minute lead time still emits the 1-minute freeze warning.
    d.tick(start - 60.0, 1.0, 1.0);
    assert_eq!(freeze_warning_events(&d).len(), 1);
    assert!(warning_events(&d).is_empty());
    assert_eq!(freeze_warning_events(&d)[0].kind, "freeze_warning");
    assert_eq!(freeze_warning_events(&d)[0].title, "Freeze starts soon");
    assert!(freeze_warning_events(&d)[0].body.contains("1 minute"));
}

#[test]
fn pause_extending_past_active_window_warns_only_for_unpaused_next_schedule() {
    let start = T + 600.0;
    let local_mow = deepwork_core::model::minute_of_week(start) as u32;
    // Window 1: [start, start + 10m], Window 2: [start + 13m, start + 43m].
    let schedule = vec![
        [local_mow, local_mow + 10],
        [local_mow + 13, local_mow + 43],
    ];
    let window2_start = start + 13.0 * 60.0;

    // Case 1: Pause extends past window 1 end (start + 10m) but ends before window 2 start.
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "SplitSched".into(),
            websites: vec!["reddit.com".into()],
            schedule: schedule.clone(),
            schedule_enabled: true,
            allowance_minutes: 30,
            ..Default::default()
        },
        None,
    );
    // Enter window 1, then take a 5-minute break at start + 7m -> pause_until = start + 12m.
    d.tick(start + 7.0 * 60.0, 1.0, 1.0);
    assert!(
        d.handle(Request::TakeBreak { id, minutes: 5 }, start + 7.0 * 60.0,)
            .ok
    );
    // At start + 8m (still inside window 1, 5 minutes before window 2 start):
    // must emit a Schedule warning for window 2, not a BreakEnd warning.
    d.tick(window2_start - 300.0, 1.0, 1.0);
    let w = warning_events(&d);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].title, "SplitSched starts soon");
    assert!(w[0].body.contains("5 minutes"));

    // Case 2: Pause extends past window 2 start as well -> next schedule is covered, no warning.
    let (mut d2, id2) = daemon_with(
        BlockConfig {
            name: "CoveredSched".into(),
            websites: vec!["reddit.com".into()],
            schedule,
            schedule_enabled: true,
            allowance_minutes: 30,
            ..Default::default()
        },
        None,
    );
    // Enter window 1, then take a 10-minute break at start + 7m -> pause_until = start + 17m.
    d2.tick(start + 7.0 * 60.0, 1.0, 1.0);
    assert!(
        d2.handle(
            Request::TakeBreak {
                id: id2,
                minutes: 10,
            },
            start + 7.0 * 60.0,
        )
        .ok
    );
    d2.tick(window2_start - 300.0, 1.0, 1.0);
    assert!(warning_events(&d2).is_empty());
}

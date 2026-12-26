use super::*;
use deepwork_core::model::{PomodoroOverride, PomodoroPhase};

fn other_breaks(every: u32, length: u32, long_length: u32, long_every: u32) -> PomodoroOverride {
    PomodoroOverride {
        break_every: every,
        break_length: length,
        long_break_length: long_length,
        long_break_every: long_every,
    }
}

/// Starts the block with other breaks than its own.
fn start_with(breaks: PomodoroOverride, minutes: u32) -> Request {
    Request::StartBlock {
        id: ID.into(),
        minutes,
        pomodoro: Some(breaks),
        coach: None,
    }
}

fn with_allowance(lock: LockKind, minutes: u32) -> BlockConfig {
    make!(BlockConfig, ..sites(), lock: lock, allowance_minutes: minutes)
}

/// Takes a break from a block without a lock, which has to be asked for before.
#[track_caller]
fn wait_for_break(d: &mut Daemon, minutes: u32, now: f64) {
    d.refuse(
        Request::take_break(ID, minutes),
        now - EXIT_COOLDOWN_SECONDS,
        Cooldown,
    );
    d.ok(Request::take_break(ID, minutes), now);
}

#[test]
fn allowance_breaks() {
    let mut d = one(with_allowance(LockKind::Strict, 10));
    d.refuse(Request::take_break(ID, 5), T, ());
    d.ok(Request::start(ID, 120), T);
    // Only 10 minutes are left.
    d.ok(Request::take_break(ID, 15), T + 1.0);
    assert!(d.step(T + 2.0).domains.is_empty());
    assert!(!d.step(T + 602.0).domains.is_empty());
    d.refuse(Request::take_break(ID, 1), T + 700.0, ());

    // The rest of a break isn't lost, but each one costs at least a minute.
    let mut d = one(with_allowance(LockKind::Random, 10));
    d.ok(Request::start(ID, 120), T);
    let mut now = T;
    for (minutes, seconds, left) in [
        (10, 60.0, 540.0),
        (10, 2.0, 480.0),
        (1, 2.0, 420.0),
        (5, 90.0, 330.0),
    ] {
        d.ok(Request::take_break(ID, minutes), now);
        now += seconds;
        d.ok(Request::end_break(ID), now);
        near(d.p.blocks[0].allowance_left(now), left);
        now += 10.0;
    }
    d.rt().allowance_used.insert(today_key(now), 541.0);
    near(d.p.blocks[0].allowance_left(now), 59.0);
    d.refuse(Request::take_break(ID, 1), now, ());
}

#[test]
fn locked_blocks_have_time_between_breaks() {
    for lock in [LockKind::Strict, LockKind::Hardcore] {
        let mut d = one(with_allowance(lock, 10));
        d.ok(Request::start(ID, 120), T);
        d.ok(Request::take_break(ID, 2), T + 10.0);
        d.ok(Request::end_break(ID), T + 12.0);
        near(d.block(T + 12.0).break_cooldown_until, T + 312.0);
        d.refuse(Request::take_break(ID, 1), T + 100.0, (Locked, "4 minutes"));
        d.ok(Request::take_break(ID, 1), T + 312.0);
        // It counts from the end of the break, not from the next tick.
        d.step(T + 392.0);
        near(d.rt().break_cooldown_until, T + 672.0);
        d.refuse(Request::take_break(ID, 1), T + 671.0, ());
        d.ok(Request::take_break(ID, 1), T + 672.0);
    }
    // Others only have to wait before each one.
    let mut d = one(with_allowance(LockKind::None, 10));
    d.ok(Request::start(ID, 120), T);
    wait_for_break(&mut d, 1, T + 31.0);
    d.ok(Request::end_break(ID), T + 35.0);
    assert_eq!(d.block(T + 35.0).break_cooldown_until, 0.0);
    wait_for_break(&mut d, 1, T + 66.0);
}

/// Fewer or shorter breaks are allowed while locked. The new rhythm starts
/// with focus, instead of counting from the window's start, where minute 33
/// of 30 + 5 would be a break.
#[test]
fn a_new_break_rhythm_starts_with_focus() {
    let mut d = one(pomodoro_block(sites()));
    d.ok(Request::start(ID, 120), T);
    d.step(T + 1.0);
    let t = T + 33.0 * 60.0;
    d.step(t);
    assert!(d.block(t).enforcing);
    for (every, length) in [(30, 5), (30, 1)] {
        d.ok(
            d.edit(|c| (c.break_every, c.break_length) = (every, length)),
            t,
        );
        let left = (every as f64 - 1.0) * 60.0;
        let detail = d.p.blocks[0].pomodoro_detail(t + 60.0).unwrap();
        assert_eq!(
            (detail.phase.is_break(), detail.seconds_until_switch),
            (false, left)
        );
        d.step(t + 60.0);
        assert!(d.block(t + 60.0).enforcing);
    }
    // The same for the long ones.
    let long = pomodoro_block(sites());
    let mut d = one(make!(BlockConfig, ..long, long_break_length: 15, long_break_every: 4));
    d.ok(Request::start(ID, 120), T);
    assert_eq!(d.rt().cycle_start, T);
    d.ok(d.edit(|c| c.long_break_length = 10), T + 600.0);
    assert_eq!(d.rt().cycle_start, T + 600.0);
}

/// Adding schedule time before a running window (allowed while locked)
/// moves the window's start, but not the rhythm of its breaks.
#[test]
fn earlier_schedule_time_keeps_the_break_rhythm() {
    // 33 minutes into the window: focus.
    let now = START + 33.0 * 60.0;
    for tick_first in [true, false] {
        let mut d = one(pomodoro_block(weekly(LockKind::Strict)));
        if tick_first {
            d.step(now);
        }
        assert!(d.block(now).enforcing);
        // 25 more minutes before it: the window has run for 58 minutes, which
        // counted from its new start would be a break.
        d.ok(d.edit(|c| c.schedule[0][0] -= 25), now);
        d.step(now + 1.0);
        assert!(d.block(now + 1.0).enforcing, "{tick_first}");
    }
}

#[test]
fn breaks_are_announced_as_breaks() {
    let mut d = one(with_allowance(LockKind::None, 30));
    // The warnings before the end of a break have their own tests.
    d.p.settings.warning_minutes.clear();
    d.ok(Request::start(ID, 60), T);
    d.step(T);
    assert_eq!(d.new_events(), ["block_started"]);
    let start = T + 60.0;
    wait_for_break(&mut d, 5, start);
    d.step(start + 1.0);
    let body = &d.event("break_started").body;
    assert!(body.contains(&format_time(start + 300.0)), "{body}");
    assert_eq!(d.new_events(), ["break_started"]);
    // One ends early, the next one by itself.
    d.ok(Request::end_break(ID), start + 120.0);
    d.step(start + 121.0);
    assert_eq!(d.new_events(), ["break_ended"]);
    let start = start + 160.0;
    wait_for_break(&mut d, 5, start);
    d.step(start + 1.0);
    assert_eq!(d.new_events(), ["break_started"]);
    d.step(start + 301.0);
    assert_eq!(d.new_events(), ["break_ended"]);
    // Stopping or running out during a break ends the block.
    let start = start + 400.0;
    wait_for_break(&mut d, 5, start);
    d.step(start + 1.0);
    d.new_events();
    let stop = start + 60.0 + EXIT_COOLDOWN_SECONDS;
    d.refuse(Request::stop(ID), start + 60.0, Cooldown);
    d.ok(Request::stop(ID), stop);
    d.step(stop + 1.0);
    assert_eq!(d.new_events(), ["block_ended"]);
    let start = stop + 60.0;
    d.ok(Request::start(ID, 3), start);
    d.step(start);
    wait_for_break(&mut d, 5, start + 60.0);
    d.step(start + 61.0);
    d.new_events();
    d.step(start + 181.0);
    assert_eq!(d.new_events(), ["block_ended"]);

    // Planned breaks are announced in the same way.
    let mut d = one(pomodoro_block(sites()));
    d.p.settings.warning_minutes.clear();
    d.ok(Request::start(ID, 60), T);
    for (minute, event) in [
        (0.0, "block_started"),
        (25.0, "break_started"),
        (30.0, "break_ended"),
        (60.0, "block_ended"),
    ] {
        d.step(T + minute * 60.0 + 1.0);
        if event == "break_started" {
            let body = &d.event(event).body;
            assert!(body.contains(&format_time(T + 1800.0)), "{body}");
        }
        assert_eq!(d.new_events(), [event]);
    }
}

#[test]
fn every_few_breaks_a_long_one_comes() {
    let mut d = one(make!(
        BlockConfig, ..pomodoro_block(sites()), long_break_length: 15, long_break_every: 2,
    ));
    d.ok(Request::start(ID, 120), T);
    for (minute, phase, cycle, length) in [
        (10.0, PomodoroPhase::Focus, 1, 0.0),
        (26.0, PomodoroPhase::ShortBreak, 1, 300.0),
        (56.0, PomodoroPhase::LongBreak, 2, 900.0),
        (70.0, PomodoroPhase::Focus, 1, 0.0),
    ] {
        let status = d.block(T + minute * 60.0);
        let focus = phase == PomodoroPhase::Focus;
        assert_eq!(
            (status.enforcing, status.on_break),
            (focus, !focus),
            "{minute}"
        );
        let detail = status.pomodoro_detail.unwrap();
        assert_eq!(
            (detail.phase, detail.cycle, detail.cycles_per_long_break),
            (phase, cycle, 2)
        );
        if !focus {
            assert_eq!(detail.break_total_seconds, length);
            near(detail.seconds_until_switch, length - 60.0);
        }
    }
}

#[test]
fn other_breaks_last_only_for_the_session() {
    let breaks = other_breaks(25, 5, 15, 4);
    let mut d = one(sites());
    d.ok(start_with(breaks, 40), T);
    assert_eq!((d.cfg().break_every, d.cfg().break_length), (0, 0));
    assert_eq!(d.rt().pomodoro_override, Some(breaks));
    let status = d.block(T + 1560.0);
    assert!(status.on_break);
    assert_eq!(
        status.pomodoro_detail.unwrap().phase,
        PomodoroPhase::ShortBreak
    );
    d.step(T + 2460.0);
    assert_eq!(d.rt().pomodoro_override, None);
    assert!(d.block(T + 2460.0).pomodoro_detail.is_none());

    // The block's own ones count during its other windows.
    let mut d = one(weekly(LockKind::None));
    let start = START - 1800.0;
    d.ok(start_with(other_breaks(25, 5, 0, 0), 40), start);
    assert!(d.block(start + 1560.0).on_break);
    for now in [START + 60.0, START + 900.0] {
        assert!(d.step(now).domains.contains("reddit.com"));
        let status = d.block(now);
        assert!(status.active && status.enforcing && !status.on_break);
        assert!(status.pomodoro_detail.is_none());
    }
    assert_eq!(d.rt().pomodoro_override, None);

    let start = START - 7200.0;
    let one_off = make!(BlockConfig, ..sites(), one_off_sessions: [[START, START + 3600.0]]);
    for (config, now) in [
        (weekly(LockKind::Strict), START),
        (one_off, START),
        (limited(sites(), 10), start + 180.0),
    ] {
        let used_up = config.usage_limit_enabled;
        let mut d = one(with_lock(config, LockKind::Strict));
        d.ok(start_with(other_breaks(1, 1440, 0, 0), 300), start);
        assert!(d.step(start + 120.0).domains.is_empty());
        if used_up {
            d.rt().usage_used.insert(today_key(start), 600.0);
        }
        assert!(d.step(now + 5.0).domains.contains("reddit.com"));
        let status = d.block(now + 5.0);
        assert!(status.enforcing && !status.on_break && status.pomodoro_detail.is_none());
    }
}

#[test]
fn more_breaks_are_refused_for_locked_blocks() {
    let more = other_breaks(25, 5, 0, 0);
    let strict = |config| with_lock(config, LockKind::Strict);
    let now = START - 180.0;
    let protected = make!(BlockConfig, ..strict(sites()), protect_until: START + 3600.0);
    for (config, used, started) in [
        (protected.clone(), 0.0, false),
        (strict(limited(sites(), 30)), 60.0, false),
        // About to start.
        (weekly(LockKind::Strict), 0.0, false),
        (strict(sites()), 0.0, true),
    ] {
        let mut d = one(config);
        if used > 0.0 {
            d.rt().usage_used.insert(today_key(now), used);
        }
        if started {
            d.ok(Request::start(ID, 60), now - 120.0);
        }
        d.refuse(start_with(more, 90), now, Locked);
        assert_eq!(d.rt().pomodoro_override, None);
    }
    // Fewer are fine.
    let mut d = one(make!(BlockConfig, ..protected, break_every: 25, break_length: 5));
    d.ok(start_with(PomodoroOverride::disabled(), 60), now);
    assert_eq!(d.rt().pomodoro_override, Some(PomodoroOverride::disabled()));
    // What counts are the block's own ones, not those of the last start.
    let mut d = one(strict(sites()));
    d.ok(start_with(more, 60), T);
    d.refuse(start_with(more, 90), T + 120.0, Locked);
    d.ok(Request::start(ID, 90), T + 120.0);

    // Without a lock it takes a while.
    let mut d = one(with_lock(sites(), LockKind::None));
    d.ok(Request::start(ID, 60), T);
    for now in [T + 60.0, T + 59.0 + EXIT_COOLDOWN_SECONDS] {
        d.refuse(start_with(more, 90), now, Cooldown);
        assert_eq!(d.rt().pomodoro_override, None);
        assert!(
            d.rt()
                .exit_cooldowns
                .contains_key(&ExitCooldownAction::Update)
        );
    }
    d.ok(start_with(more, 90), T + 61.0 + EXIT_COOLDOWN_SECONDS);
    assert_eq!(d.rt().pomodoro_override, Some(more));
    assert!(d.rt().exit_cooldowns.is_empty());
}

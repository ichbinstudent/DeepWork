use super::super::clock::{
    carry_over_daily_counter, preserve_scheduled_window, shift_block_config_timers,
};
use super::*;
use deepwork_core::model::{
    EXIT_COOLDOWN_MAX_EXTENSIONS, EXIT_COOLDOWN_MAX_LIFETIME, current_zone, fixed_zone, pin_zone,
    today_key_in, utc_offset, zones_differ,
};
use std::collections::BTreeMap;

const HOUR: f64 = 3600.0;

/// A zone five hours east of the computer's.
fn east() -> TimeZone {
    fixed_zone(utc_offset(&system_zone(), T) + 5 * 3600)
}

/// A window from some minutes after `T` to others.
fn window_in(zone: &TimeZone, from: i32, to: i32) -> Vec<[u32; 2]> {
    let now = minute_of_week_in(T, zone) as i32;
    assert!(now + from >= 0 && now + to <= WEEK_MINUTES as i32);
    vec![[from, to].map(|minute| (now + minute) as u32)]
}

fn scheduled(lock: LockKind, schedule: Vec<[u32; 2]>) -> BlockConfig {
    make!(BlockConfig, ..sites(), schedule: schedule, schedule_enabled: true, lock: lock)
}

/// A block that started at `T`.
fn started(config: BlockConfig, minutes: u32) -> Daemon {
    let mut d = one(config);
    d.ok(Request::start(ID, minutes), T);
    d
}

fn blocks(plan: &Plan) -> bool {
    plan.domains.contains("reddit.com")
}

/// Checks which zone the service goes by.
#[track_caller]
fn follows(d: &Daemon, zone: &TimeZone, now: f64) {
    assert!(!zones_differ(d.zone.as_ref().unwrap(), zone, now));
    assert!(!zones_differ(&current_zone(), zone, now));
    assert_eq!(d.p.last_zone, Some(PersistedZone::from_zone(zone, now)));
}

#[test]
fn clock_changes_do_not_end_a_scheduled_window() {
    for (skew, lock) in [
        (3.0 * HOUR, LockKind::Strict),
        (-3.0 * HOUR, LockKind::Strict),
        (-3.0 * HOUR, LockKind::Hardcore),
        // Still in the same window.
        (-600.0, LockKind::Strict),
    ] {
        let mut d = one(scheduled(lock, window_around_t()));
        assert!(blocks(&d.step(T)));
        let now = d.jump(T, skew);
        let plan = d.step(now);
        assert!(blocks(&plan));
        let end = if skew.abs() > HOUR {
            now + HOUR - 1.0
        } else {
            T + HOUR
        };
        near(d.p.blocks[0].window(now).unwrap().1, end);
        near(
            plan.hardcore_until,
            if lock == LockKind::Hardcore { end } else { 0.0 },
        );
        let off = d.edit(|c| c.schedule_enabled = false);
        for change in [Request::stop(ID), Request::delete(ID), off] {
            d.refuse(change, now, Locked);
        }
        // It ends after the hour that was left.
        let plan = d.step(end - 60.0);
        assert!(blocks(&plan));
        assert_eq!(plan.hardcore_until > 0.0, lock == LockKind::Hardcore);
        if skew.abs() > HOUR {
            let plan = d.step(end + 60.0);
            assert!(plan.domains.is_empty() && plan.hardcore_until == 0.0);
            d.ok(Request::stop(ID), end + 60.0);
        }
    }

    // A window that was skipped stays skipped.
    let mut d = one(scheduled(
        LockKind::Strict,
        window_in(&system_zone(), 10, 70),
    ));
    d.ok(Request::skip_next(ID), T);
    assert!(d.step(T + 1200.0).domains.is_empty());
    let now = d.jump(T + 1200.0, -HOUR);
    assert!(d.step(now).domains.is_empty());
    assert_eq!(d.rt().session_until, 0.0);
}

/// Sleeping through the end of a scheduled window ends it: the steady clock
/// counts the sleep too, so this isn't a clock change.
#[test]
fn sleeping_past_a_scheduled_window_ends_it() {
    let mut d = one(scheduled(LockKind::Strict, window_around_t()));
    assert!(blocks(&d.step(T)));
    let slept = 10.0 * HOUR + 1.0;
    assert!(d.tick(T + slept, slept, slept).domains.is_empty());
    d.ok(Request::stop(ID), T + slept);
    assert_eq!(d.count("clock"), 0);
}

/// Moving the system to another time zone (any Windows user may) doesn't
/// end a running scheduled block early.
#[test]
fn time_zone_change_does_not_end_a_scheduled_window() {
    let start = || {
        let mut d = one(scheduled(LockKind::Strict, window_in(&east(), -60, 60)));
        assert!(d.p.blocks[0].sched_window_in(T, &east()).is_some());
        assert!(d.p.blocks[0].sched_window(T).is_none());
        // The service last saw the eastern zone; now the system's is back.
        d.zone = Some(east());
        d
    };
    let mut d = start();
    assert!(blocks(&d.step(T)));
    d.refuse(Request::stop(ID), T + 1.0, ());
    assert!(d.events.iter().any(|e| e.title.contains("Time zone")));
    // It ends when the window would have ended.
    assert!(blocks(&d.step(T + 3500.0)));
    assert!(!blocks(&d.step(T + 3700.0)));
    // No change, nothing happens.
    let events = d.events.len();
    d.step(T + 3701.0);
    assert_eq!(d.events.len(), events);

    // A request before the next tick sees the running window too.
    let mut d = start();
    d.refuse(d.edit(|c| c.schedule_enabled = false), T, ());
    d.refuse(Request::delete(ID), T, ());
    assert!(blocks(&d.step(T + 1.0)));
}

/// After the clock went back, the end of a freeze or of a block's protection
/// lies in the future again. Both are over all the same, also when the
/// clock is put right later.
#[test]
fn what_has_ended_stays_ended_when_the_clock_goes_back() {
    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + 60.0,
    ));
    d.p.frozen_until = T + 60.0;
    d.p.guesses.insert("x".into(), (3, T + 60.0));
    let state = |d: &mut Daemon, now| (d.step(now).frozen, d.cfg().protect_until > now);
    assert_eq!(state(&mut d, T), (true, true));

    let over = T + 100.0;
    assert!(!d.tick(over, 100.0, 100.0).frozen);
    let back = d.jump(over, -2.0 * HOUR);
    assert_eq!(state(&mut d, back), (false, false));
    assert!(d.p.guesses["x"].1 <= back, "no new wait for the password");
    let right = d.jump(back, 2.0 * HOUR);
    assert_eq!(state(&mut d, right), (false, false));

    // One that's running keeps the time it has left.
    d.p.frozen_until = right + 600.0;
    let back = d.jump(right, -DAY);
    assert!(state(&mut d, back).0);
    near(d.p.frozen_until, back + 599.0);
}

/// The clock can't bring a break closer or put it off.
#[test]
fn clock_jump_keeps_the_rhythm_of_focus_and_breaks() {
    for skew in [17.0 * 60.0, -17.0 * 60.0, -DAY, 3.0 * HOUR] {
        let mut d = started(
            make!(BlockConfig, ..sites(), break_every: 25, break_length: 5),
            120,
        );
        d.step(T + 1.0);
        d.tick(T + 600.0, 599.0, 599.0);
        let now = d.jump(T + 600.0, skew);
        assert!(blocks(&d.step(now)));
        near(d.rt().session_until, T + 7200.0 + skew);
        let left = d.p.blocks[0].pomodoro_detail(now).unwrap();
        assert_eq!(left.cycle, 1);
        assert!(
            (left.seconds_until_switch - 899.0).abs() < 2.0,
            "{skew} {left:?}"
        );
        // The history shows how long it has really been on.
        let length = now - d.sessions.last().unwrap().start_ts;
        assert!((length - 601.0).abs() < 2.0, "after {skew} s: {length} s");
    }

    // The wait between two breaks.
    let config = make!(BlockConfig, ..sites(), lock: LockKind::Strict, allowance_minutes: 10);
    let mut d = started(config, 120);
    d.ok(Request::take_break(ID, 1), T + 1.0);
    d.ok(Request::end_break(ID), T + 10.0);
    d.step(T + 11.0);
    let now = d.jump(T + 11.0, 600.0);
    near(d.rt().break_cooldown_until, T + 910.0);
    d.refuse(Request::take_break(ID, 1), now, ());
}

/// Neither a change of the time zone or the clock across midnight, forward,
/// backward or both, gives new breaks for the day; midnight does.
#[test]
fn breaks_of_the_day_stay_used() {
    let config = make!(BlockConfig, ..sites(), allowance_minutes: 10, lock: LockKind::Strict);
    let [west, utc, east] = [-12, 0, 14].map(|hours| fixed_zone(hours * 3600));
    let used_up = |now: f64| {
        let mut d = one(config.clone());
        pin_zone(utc.clone());
        d.zone = Some(utc.clone());
        (d.rt().session_start, d.rt().session_until) = (now, now + 2.0 * DAY);
        d.take_break(ID, 10, now).unwrap();
        assert_eq!(d.p.blocks[0].allowance_left(now), 0.0);
        d
    };

    // At 11:00 UTC, each of the zones has another date.
    let midnight = T - (T % DAY);
    let mut now = midnight + 11.0 * HOUR;
    let dates = [&west, &utc, &east].map(|zone| today_key_in(now, zone));
    assert!(dates[0] < dates[1] && dates[1] < dates[2]);
    let mut d = used_up(now);
    now += 601.0;
    for (from, to, new_day) in [
        (&utc, &east, true),
        (&east, &west, true),
        (&west, &utc, false),
    ] {
        (d.config_dirty, d.runtime_dirty) = (false, false);
        pin_zone(to.clone());
        d.zone_changed(from, now);
        assert_eq!((d.runtime_dirty, d.config_dirty), (new_day, false));
        assert_eq!(d.p.blocks[0].allowance_left(now), 0.0);
        assert!(d.take_break(ID, 1, now).is_err());
        now += 1.0;
    }

    let late = midnight + 23.0 * HOUR + 50.0 * 60.0;
    let mut d = used_up(late);
    let after = late + 1201.0;
    assert_eq!(d.p.blocks[0].allowance_left(after), 600.0);
    let mut jumped = Daemon::booted("boot-1", d.p.clone());
    d.take_break(ID, 5, after).unwrap();
    jumped.adjust_for_clock_jump(after, 1201.0, 1.0);
    assert_eq!(jumped.p.blocks[0].allowance_left(after), 0.0);
    assert!(jumped.take_break(ID, 1, after).is_err());
    let back = after - 2.0 * DAY;
    jumped.adjust_for_clock_jump(back, -2.0 * DAY + 1.0, 1.0);
    assert_eq!(jumped.p.blocks[0].allowance_left(back), 0.0);
}

/// Ending a break after a time zone shift gives the rest back to the day it was
/// taken from, not to the new one.
#[test]
fn end_break_after_time_zone_change_does_not_inflate_allowance() {
    let zone = system_zone();
    let offset = utc_offset(&zone, T);
    // Local noon, so that 14 hours in any direction lead to another date.
    let now = T - (T + offset as f64).rem_euclid(DAY) + 12.0 * HOUR;
    let before = fixed_zone(offset + if offset >= 0 { -14 * 3600 } else { 14 * 3600 });
    let [old, new] = [&before, &zone].map(|zone| today_key_in(now, zone));
    assert_ne!(old, new);

    let mut d = one(make!(BlockConfig, ..sites(), allowance_minutes: 10, lock: LockKind::Strict));
    pin_zone(before.clone());
    d.zone = Some(before);
    (d.rt().session_start, d.rt().session_until) = (now, now + HOUR);
    d.take_break(ID, 10, now).unwrap();
    assert_eq!(d.rt().allowance_used[&old], 600.0);

    // The service notices the new zone with the request.
    d.ok(Request::end_break(ID), now + 60.0);
    near(d.rt().allowance_used[&old], 60.0);
    assert_eq!(d.rt().allowance_used[&new], 600.0);
    assert_eq!(d.p.blocks[0].allowance_left(now + 60.0), 0.0);
    d.refuse(Request::take_break(ID, 1), now + 61.0, ());
    // A day that is today in neither zone. (Tomorrow may have been.)
    assert_eq!(d.p.blocks[0].allowance_left(now + 2.0 * DAY), 600.0);
}

#[test]
fn small_clock_steps_add_up() {
    let mut d = started(make!(BlockConfig, ..sites(), lock: LockKind::Hardcore), 60);
    let start = T + 65.0; // after the minute to undo it
    d.ok(Request::Freeze { minutes: 10 }, start);
    d.tick(start, 65.0, 65.0);
    let mut now = start;
    for _ in 0..20 {
        now = d.jump(now, 25.0);
    }
    let plan = d.step(now);
    assert!(plan.frozen);
    near(d.rt().session_until, now + 3515.0);
    near(plan.hardcore_until, now + 3515.0);
    near(d.p.frozen_until, now + 580.0);

    let mut d = started(make!(BlockConfig, ..sites(), lock: LockKind::Strict), 60);
    d.step(T);
    // The clock being adjusted slowly isn't a change.
    let mut now = T;
    for _ in 0..100 {
        now += 1.0004;
        d.tick(now, 1.0004, 1.0);
    }
    assert_eq!(d.count("clock"), 0);
    // Each of these is too small on its own.
    let left = d.rt().session_until - now;
    for _ in 0..10 {
        now = d.jump(now, 2.0);
    }
    assert!(d.count("clock") > 0);
    let passed = left - (d.rt().session_until - now);
    assert!((passed - 10.0).abs() < CLOCK_SKEW_THRESHOLD, "{passed}");
}

#[test]
fn clock_jump_moves_the_wait_for_a_password() {
    let (mut d, password, wrong) = one_with_password(sites());
    d.ok(Request::start(ID, 120), T);
    for _ in 0..FREE_GUESSES {
        d.refuse(Request::unlock(ID, &wrong, InSession), T, ());
    }
    near(d.p.guesses[ID].1, T + FIRST_GUESS_WAIT);
    let now = T + 1201.0;
    d.adjust_for_clock_jump(now, 1201.0, 1.0);
    near(d.p.guesses[ID].1, now + FIRST_GUESS_WAIT - 1.0);
    let UnlockStep::Done(answer) = d.begin_unlock(ID, &password, InSession, now) else {
        panic!("the wait isn't over")
    };
    assert!(!answer.ok && answer.error.unwrap().contains("Too many wrong passwords"));
}

#[test]
fn clock_jump_moves_the_waits_of_actions() {
    let mut d = started(make!(BlockConfig, ..sites(), lock: LockKind::None), 120);
    let weaker = |c: &mut BlockConfig| c.websites = vec!["example.com".into()];
    d.refuse(Request::stop(ID), T + 1.0, Cooldown);
    d.refuse(d.edit(weaker), T + 2.0, Cooldown);
    let now = d.jump(T + 2.0, 120.0);
    let until = d.block(now).exit_cooldown_until;
    assert!(until > now + 25.0);
    d.refuse(Request::stop(ID), now, Cooldown);
    d.refuse(d.edit(weaker), now, Cooldown);
    d.ok(d.edit(weaker), until);
    d.ok(Request::stop(ID), until);

    // One that was kept can't be kept more often than otherwise.
    let mut d = started(make!(BlockConfig, ..sites(), lock: LockKind::None), 300);
    d.refuse(Request::stop(ID), T + 1.0, Cooldown);
    let ready = T + 1.0 + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::extend_exit(ID), ready + 20.0);
    let mut now = ready + 20.0;
    let mut moved = 0.0;
    for skew in [7200.0, -3600.0] {
        now = d.jump(now, skew);
        moved += skew;
        let wait = d.rt().exit_cooldowns[&ExitCooldownAction::Stop];
        near(wait.until, ready + 20.0 + moved);
        near(wait.first_ready_at, ready + moved);
        assert_eq!(wait.extensions, 1);
    }
    for _ in 1..EXIT_COOLDOWN_MAX_EXTENSIONS {
        now += 30.0;
        d.ok(Request::extend_exit(ID), now);
    }
    d.refuse(Request::extend_exit(ID), now + 10.0, Cooldown);
    assert!(now + 10.0 < ready + moved + EXIT_COOLDOWN_MAX_LIFETIME);
}

#[test]
fn clock_and_zone_are_saved_when_they_change() {
    const STEADY: f64 = 1_000.0;
    let new = |saved, boot: &str, now| {
        let d = Daemon::new_at(saved, boot.into(), Capabilities::all("test"), now);
        assert!(!d.runtime_dirty);
        d
    };
    let [utc, east] = [0, 5 * 3600].map(fixed_zone);
    let mut d = new(Persisted::default(), "boot-1", T);
    // Every 30 seconds, and the first time.
    for (seconds, dirty) in [
        (0.0, true),
        (1.0, false),
        (29.0, false),
        (30.0, true),
        (31.0, false),
    ] {
        (d.runtime_dirty, d.stats_dirty) = (false, false);
        d.sync_clock_and_zone(T + seconds, STEADY + seconds, utc.clone());
        assert_eq!(
            (d.runtime_dirty, d.stats_dirty),
            (dirty, dirty && d.stats_dirty)
        );
    }
    assert_eq!(d.p.last_wall, Some(T + 31.0));
    assert_eq!(d.p.last_boot_id.as_deref(), Some("boot-1"));
    assert!(d.p.last_zone.is_some());

    let mut same = new(d.p.clone(), "boot-1", T + 35.0);
    same.sync_clock_and_zone(T + 35.0, STEADY + 35.0, utc.clone());
    assert!(!same.runtime_dirty || !crate::STEADY_IS_BOOT_TIME);
    let mut restarted = new(d.p.clone(), "boot-2", T + 35.0);
    restarted.sync_clock_and_zone(T + 35.0, 10.0, utc.clone());
    assert!(restarted.runtime_dirty);
    assert_eq!(restarted.p.last_boot_id.as_deref(), Some("boot-2"));

    let mut d = new(Persisted::default(), "boot-1", T);
    for (zone, dirty) in [(&utc, true), (&utc, false), (&east, true)] {
        d.runtime_dirty = false;
        d.follow_zone_with(zone.clone(), T + 1.0);
        assert_eq!(d.runtime_dirty, dirty);
    }
}

#[test]
fn carry_over_daily_counter_keeps_the_higher_usage() {
    let days = [("1", 300.0), ("2", 0.0), ("4", 500.0)];
    let mut used: BTreeMap<_, _> = days.map(|(day, used)| (day.to_string(), used)).into();
    let mut carry = |from, to| {
        let before = used.clone();
        let changed = carry_over_daily_counter(&mut used, from, to);
        assert_eq!(used != before, changed);
        changed.then(|| used[to])
    };
    assert_eq!(carry("1", "1"), None);
    assert_eq!(carry("missing", "3"), None);
    assert_eq!(carry("2", "3"), None);
    assert_eq!(carry("1", "3"), Some(300.0));
    assert_eq!(carry("1", "4"), None);
    assert_eq!(carry("4", "3"), Some(500.0));
}

#[test]
fn only_times_that_are_not_over_move_with_the_clock() {
    let config = |protect_until, one_off_sessions: Vec<[f64; 2]>| {
        let config = make!(BlockConfig, ..sites(), protect_until: protect_until);
        Arc::new(make!(BlockConfig, ..config, one_off_sessions: one_off_sessions))
    };
    let past = [T - 600.0, T - 60.0];
    let original = config(T - 10.0, vec![past]);
    let mut moved = Arc::clone(&original);
    assert!(!shift_block_config_timers(&mut moved, T, HOUR));
    assert!(Arc::ptr_eq(&moved, &original));

    let sessions = |skew| {
        vec![
            past,
            [T - 30.0 + skew, T + 300.0 + skew],
            [T + 600.0 + skew, T + 1800.0 + skew],
        ]
    };
    let mut moved = config(T + 1200.0, sessions(0.0));
    assert!(shift_block_config_timers(&mut moved, T, 7200.0));
    assert_eq!(moved, config(T + 8400.0, sessions(7200.0)));

    // The settings are only saved if they changed.
    for (until, changes) in [(0.0, false), (T + 1800.0, true)] {
        let mut d = one(make!(BlockConfig, ..sites(), protect_until: until));
        d.config_dirty = false;
        let version = d.config_version;
        assert!(d.adjust_for_clock_jump(T + HOUR + 1.0, HOUR + 1.0, 1.0));
        assert_eq!(
            (d.config_dirty, d.config_version > version),
            (changes, changes)
        );
        near(
            d.cfg().protect_until,
            until + if changes { HOUR } else { 0.0 },
        );
    }
}

#[test]
fn a_scheduled_window_becomes_a_session_when_the_time_changes() {
    let session = |d: &mut Daemon| (d.rt().session_start, d.rt().session_until);
    let mut d = one(sites());
    (d.rt().session_start, d.rt().session_until) = (T - 100.0, T + 600.0);
    for (window, earlier, expected) in [
        (None, true, None),
        (Some((T - 500.0, T)), true, None),
        (
            Some((T - 1200.0, T + 1800.0)),
            false,
            Some((T - 100.0, T + 1800.0)),
        ),
        (
            Some((T - 1200.0, T + 2400.0)),
            true,
            Some((T - 1200.0, T + 2400.0)),
        ),
    ] {
        let before = session(&mut d);
        let changed = preserve_scheduled_window(&mut d.p.blocks[0], window, T, earlier);
        assert_eq!(changed, expected.is_some());
        assert_eq!(session(&mut d), expected.unwrap_or(before));
    }

    // Another zone brings the start of the window, another time doesn't: the
    // session has been on for as long as before.
    let mut d = one(scheduled(LockKind::Random, window_in(&east(), -60, 60)));
    let window = d.p.blocks[0].sched_window_in(T, &east()).unwrap();
    (d.rt().session_start, d.rt().session_until) = (T - 120.0, T + 300.0);
    pin_zone(system_zone());
    d.zone_changed(&east(), T);
    assert_eq!(session(&mut d), window);

    let mut d = one(scheduled(LockKind::Random, window_around_t()));
    let end = d.p.blocks[0].sched_window(T).unwrap().1;
    (d.rt().session_start, d.rt().session_until) = (T - 120.0, T + 300.0);
    assert!(d.adjust_for_clock_jump(T + HOUR + 1.0, HOUR + 1.0, 1.0));
    near(d.rt().session_start, T + HOUR - 120.0);
    near(d.rt().session_until, end + HOUR);
}

/// A service with a planned freeze.
fn freezing(schedule: Vec<[u32; 2]>) -> Daemon {
    let settings = make!(Settings, freeze_schedule: schedule, freeze_schedule_enabled: true);
    Daemon::new_at(
        make!(Persisted, settings: settings),
        "boot-1".into(),
        Capabilities::all("test"),
        T,
    )
}

#[test]
fn a_planned_freeze_goes_on_when_the_time_changes() {
    let mut d = freezing(window_in(&east(), -60, 60));
    let (_, end) = d
        .scheduled_freeze_window_at(T, minute_of_week_in(T, &east()))
        .unwrap();
    pin_zone(system_zone());
    d.zone_changed(&east(), T);
    near(d.p.frozen_until, end);
    assert!(d.runtime_dirty && d.events.iter().any(|e| e.title.contains("Time zone")));

    let mut d = freezing(window_around_t());
    let minute = deepwork_core::model::minute_of_week(T);
    let (_, end) = d.scheduled_freeze_window_at(T, minute).unwrap();
    let skew = 3.0 * HOUR;
    assert!(d.adjust_for_clock_jump(T + skew + 1.0, skew + 1.0, 1.0));
    near(d.p.frozen_until, end + skew);
}

/// When something is about to start, a new zone has to wait: it would put the
/// start off.
#[test]
fn a_zone_further_west_waits_for_what_is_about_to_start() {
    let zone = system_zone();
    let saw_east = |mut d: Daemon| {
        d.follow_zone_with(east(), T);
        d.runtime_dirty = false;
        let events = d.events.len();
        d.follow_zone_with(zone.clone(), T + 1.0);
        follows(&d, &east(), T + 1.0);
        assert!(!d.runtime_dirty && d.events.len() == events);
        d
    };
    let in_minutes = |minutes| T.div_euclid(60.0) * 60.0 + minutes * 60.0;

    let soon = scheduled(LockKind::Strict, window_in(&east(), 3, 63));
    let mut d = saw_east(one(soon.clone()));
    // Also when it's told directly.
    let events = d.events.len();
    pin_zone(zone.clone());
    d.zone_changed(&east(), T + 2.0);
    follows(&d, &east(), T + 2.0);
    assert!(!d.runtime_dirty && d.events.len() == events);
    d.refuse(d.edit(|c| c.schedule_enabled = false), T + 3.0, ());
    d.refuse(Request::delete(ID), T + 4.0, ());
    // And after a restart of the service.
    let mut restarted = Daemon::new_at(
        d.p.clone(),
        "boot-1".into(),
        Capabilities::all("test"),
        T + 5.0,
    );
    restarted.sync_clock_and_zone(T + 5.0, 100.0, zone.clone());
    follows(&restarted, &east(), T + 5.0);
    // Once it has started, it goes on as a session in the new zone.
    let start = in_minutes(3.0) + 1.0;
    d.follow_zone_with(zone.clone(), start);
    follows(&d, &zone, start);
    near(d.rt().session_until, in_minutes(63.0));
    assert!(d.events.iter().any(|e| e.title.contains("Time zone")));

    // Not once it's unlocked.
    let (d, password, _) = one_with_password(soon);
    let mut d = saw_east(d);
    d.ok(Request::unlock(ID, password, InSettings), T + 2.0);
    d.follow_zone_with(zone.clone(), T + 3.0);
    follows(&d, &zone, T + 3.0);

    // The same for a planned freeze, which can still be skipped.
    let soon = window_in(&east(), 10, 70);
    let mut d = saw_east(freezing(soon.clone()));
    d.refuse(Request::SkipNextFreeze, T + 2.0, Cooldown);
    let ready = T + 2.0 + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::SkipNextFreeze, ready);
    d.follow_zone_with(zone.clone(), ready + 1.0);
    follows(&d, &zone, ready + 1.0);

    let mut d = saw_east(freezing(soon));
    let start = in_minutes(10.0) + 1.0;
    d.follow_zone_with(zone.clone(), start);
    follows(&d, &zone, start);
    near(d.p.frozen_until, in_minutes(70.0));
    assert!(d.events.iter().any(|e| e.title.contains("Time zone")));
}

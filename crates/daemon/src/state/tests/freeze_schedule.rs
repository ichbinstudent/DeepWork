use super::*;
use crate::state::warnings::FREEZE_WARNING_ID;
use crate::state::warnings::{WarningKey, WarningKind};
use FreezeBlockGuardReason::{Active as IsActive, Locked as IsLocked};
use deepwork_core::is_default;
use deepwork_core::protocol::{FreezeBlockGuard, FreezeBlockGuardReason};

/// The time some minutes after `START`.
fn min(minutes: f64) -> f64 {
    START + minutes * 60.0
}

/// Settings with freezes from and to minutes after `START`.
fn planned(freezes: &[[u32; 2]]) -> Settings {
    let start = deepwork_core::model::minute_of_week(START) as u32;
    let freezes = freezes
        .iter()
        .map(|&freeze| freeze.map(|minute| start + minute));
    let freezes: Vec<_> = freezes.collect();
    make!(Settings, freeze_schedule: freezes, freeze_schedule_enabled: true)
}

fn planning(freezes: &[[u32; 2]]) -> Daemon {
    let mut d = Daemon::fresh();
    d.ok(Request::set_settings(planned(freezes)), START);
    d
}

fn turn_off(d: &Daemon) -> Request {
    d.set(|s| s.freeze_schedule_enabled = false)
}

fn protected() -> BlockConfig {
    make!(BlockConfig, ..sites(), lock: LockKind::Random, protect_until: START + DAY)
}

#[test]
fn a_planned_freeze_runs_and_cannot_be_weakened() {
    let mut d = planning(&[[10, 70]]);
    let id = d.id(Request::create(sites()), START);
    assert!(!d.step(START).frozen);
    assert_eq!(d.status(START).frozen_until, 0.0);
    let now = min(15.0);
    assert!(d.step(now).frozen);
    near(d.status(now).frozen_until, min(70.0));

    d.refuse(turn_off(&d), now, Locked);
    d.refuse(Request::set_settings(planned(&[[10, 40]])), now, Locked);
    d.refuse(replace(d.backup_of([])), now, Locked);
    let before = d.p.blocks.clone();
    d.refuse(
        merge(d.backup(|c| c.websites.push("x.com".into()))),
        now,
        Locked,
    );
    assert_eq!((&*d.p.blocks[0].id, &d.p.blocks), (&*id, &before));
    let mut more = d.backup(|_| {});
    more.blocks
        .push(unknown(make!(BlockConfig, ..sites(), name: "Added")));
    d.ok(merge(more), now);
    assert_eq!(d.p.blocks.len(), 2);

    // One that was started by hand and lasts longer wins.
    d.ok(Request::Freeze { minutes: 120 }, now);
    near(d.status(now).frozen_until, now + 7200.0);
    assert!(!d.step(now + 7800.0).frozen);
    assert_eq!(d.count("thawed"), 1);
}

#[test]
fn a_planned_freeze_is_announced_once() {
    let mut d = planning(&[[10, 70]]);
    d.ok(d.set(|s| s.warning_minutes = vec![5, 1]), START);
    // The last one is a jump of the clock right to the next warning.
    for (now, dt, mono, count) in [
        (min(3.0), 1.0, 1.0, 0),
        (min(5.0), 1.0, 1.0, 1),
        (min(5.0) + 10.0, 10.0, 10.0, 1),
        (min(9.0), 230.0, 1.0, 1),
        (min(9.0) + 5.0, 5.0, 5.0, 1),
    ] {
        d.tick(now, dt, mono);
        assert_eq!(
            (d.count("freeze_warning"), d.count("block_warning")),
            (count, 0),
            "{now}"
        );
    }
    let event = d.event("freeze_warning");
    assert_eq!(event.title, "Freeze starts soon");
    assert!(event.body.contains("5 minutes"), "{}", event.body);
}

#[test]
fn only_the_next_freeze_is_skipped() {
    let mut d = planning(&[[10, 70], [130, 190]]);
    // It's about to start, so this takes a while.
    d.refuse(Request::SkipNextFreeze, min(5.0), Cooldown);
    let now = min(5.0) + EXIT_COOLDOWN_SECONDS;
    let until = d.ok(Request::SkipNextFreeze, now).as_f64().unwrap();
    near(until, min(70.0));
    assert_eq!(d.status(now).freeze_skip_until, until);
    d.refuse(Request::SkipNextFreeze, now + 10.0, ());
    assert!(!d.step(min(30.0)).frozen);
    assert_eq!(d.status(min(30.0)).frozen_until, 0.0);
    assert!(d.step(min(140.0)).frozen);
    assert!(d.status(min(140.0)).frozen_until > min(140.0));
    d.refuse(Request::SkipNextFreeze, min(140.0), Locked);

    // Turning the plan off and on doesn't allow to skip another one.
    let mut d = planning(&[[60, 120], [180, 240]]);
    let plan = d.p.settings.clone();
    let off = make!(Settings, freeze_schedule: vec![], freeze_schedule_enabled: false);
    let until = d.ok(Request::SkipNextFreeze, START).as_f64().unwrap();
    d.ok(Request::set_settings(off.clone()), START + 10.0);
    assert_eq!(d.p.freeze_skip_until, until);
    d.ok(Request::set_settings(plan.clone()), START + 20.0);
    d.refuse(Request::SkipNextFreeze, START + 25.0, InvalidInput);
    let without_plan = make!(ExportBundle, ..d.backup_of([]), settings: off);
    d.ok(merge(without_plan.clone()), START + 30.0);
    assert_eq!(d.p.freeze_skip_until, until);
    // Shortly before the second one an import has to wait too.
    d.ok(Request::set_settings(plan), min(125.0));
    d.refuse(merge(without_plan), min(175.0), Cooldown);
}

#[test]
fn a_skipped_freeze_can_be_resumed() {
    let mut d = planning(&[[60, 120]]);
    let until = d.ok(Request::SkipNextFreeze, START).as_f64().unwrap();
    assert_eq!(d.status(START).freeze_skip_until, until);
    d.sent_warnings.insert(WarningKey {
        kind: WarningKind::FreezeStarting,
        block_id: FREEZE_WARNING_ID.into(),
        target_sec: min(60.0) as i64,
        lead_minutes: 5,
    });
    // That's stricter, so a locked block doesn't prevent it.
    d.ok(Request::create(protected()), START);
    d.ok(Request::ResumeFreezeSchedule, START + 10.0);
    let status = d.status(START + 10.0);
    assert_eq!((status.freeze_skip_until, status.frozen_until), (0.0, 0.0));
    assert!(d.sent_warnings.is_empty());

    // It starts right away if its time has come.
    let mut d = planning(&[[60, 120]]);
    d.ok(Request::SkipNextFreeze, START);
    assert_eq!(d.status(min(75.0)).frozen_until, 0.0);
    d.ok(Request::ResumeFreezeSchedule, min(75.0));
    assert!(d.status(min(75.0)).frozen_until > min(75.0));
}

#[test]
fn a_computer_without_freezes_cannot_plan_them() {
    let mut can = Capabilities::all("Windows");
    can.freeze = false;
    let mut d = Daemon::new(Persisted::default(), "boot-1".into(), can);
    d.refuse(Request::set_settings(planned(&[[60, 120]])), T, Unsupported);
    d.refuse(Request::SkipNextFreeze, T, Unsupported);
    d.ok(d.set(|s| s.warning_minutes = vec![10, 2]), T);
}

#[test]
fn clock_changes_do_not_end_a_freeze() {
    for (skew, skip) in [
        (7200.0, false),
        (-7200.0, false),
        (7200.0, true),
        (-7200.0, true),
    ] {
        let mut d = planning(&[[10, 70]]);
        if skip {
            d.refuse(Request::SkipNextFreeze, min(5.0), Cooldown);
            d.ok(Request::SkipNextFreeze, min(5.0) + EXIT_COOLDOWN_SECONDS);
        }
        assert_eq!(d.step(min(20.0)).frozen, !skip);
        let now = d.jump(min(20.0), skew);
        assert_eq!(d.step(now).frozen, !skip, "{skew}");
        let left = d.status(now).frozen_until - now;
        if skip {
            assert_eq!((d.p.frozen_until, left), (0.0, -now));
        } else {
            assert!((2940.0..3000.0).contains(&left), "{skew} {left}");
        }
        assert!(!d.tick(now + 3060.0, 3060.0, 3060.0).frozen);
        assert_eq!(d.status(now + 3060.0).frozen_until, 0.0);
    }

    // The wait before a skip moves with the clock.
    let mut d = planning(&[[10, 70]]);
    d.ok(d.set(|s| s.warning_minutes.clear()), START);
    d.refuse(Request::SkipNextFreeze, START, Cooldown);
    let until = START + EXIT_COOLDOWN_SECONDS;
    assert_eq!(d.p.freeze_exit_cooldown_until, until);
    let mut d = d.restarted("boot-1");
    assert_eq!(d.p.freeze_exit_cooldown_until, until);
    let now = d.jump(START, 19.0);
    near(d.p.freeze_exit_cooldown_until, until + 19.0);
    d.refuse(Request::SkipNextFreeze, now, Cooldown);
}

#[test]
fn locked_and_active_blocks_protect_the_plan() {
    let mut d = Daemon::fresh();
    let status = serde_json::to_string(&d.status(START)).unwrap();
    assert!(!status.contains("freeze_guard"), "{status}");
    d.ok(Request::set_settings(planned(&[[60, 120]])), START);
    assert!(is_default(&d.status(START).freeze_guard));
    let guard = d.status(min(50.0)).freeze_guard;
    assert!(guard.weaken_blocked_by.is_none() && guard.skip_blocked_by.is_none());
    assert!(guard.imminent_cooldown_required);

    let now = START + 30.0;
    let random = make!(BlockConfig, ..sites(), lock: LockKind::Random);
    let open = make!(BlockConfig, ..sites(), lock: LockKind::None);
    for (config, start, weaken, skip) in [
        (protected(), false, IsLocked, IsLocked),
        // With its settings unlocked.
        (random, true, IsActive, IsLocked),
        (open, true, IsActive, IsActive),
        // Right after the start, when that can still be undone.
        (
            make!(BlockConfig, ..sites(), lock: LockKind::Strict),
            true,
            IsActive,
            IsActive,
        ),
    ] {
        let mut d = planning(&[[120, 180]]);
        let lock = config.lock;
        let id = d.id(Request::create(config), START);
        if start {
            d.ok(Request::start(id, 30), START);
        }
        if lock == LockKind::Random && start {
            d.rt().settings_unlocked_until = now + 300.0;
        }
        let guard = d.status(now).freeze_guard;
        let by = |reason| {
            Some(FreezeBlockGuard {
                block_name: "Social".into(),
                reason,
            })
        };
        assert_eq!(
            (guard.weaken_blocked_by, guard.skip_blocked_by),
            (by(weaken), by(skip))
        );
        assert!(!guard.imminent_cooldown_required);
        d.refuse(turn_off(&d), now, (Locked, "Social"));
        d.refuse(
            Request::set_settings(planned(&[[120, 150]])),
            now,
            (Locked, "Social"),
        );
        d.refuse(Request::SkipNextFreeze, now, (Locked, "Social"));
        // More freezes and other settings are fine.
        d.ok(
            Request::set_settings(planned(&[[120, 180], [240, 300]])),
            now,
        );
        d.ok(d.set(|s| s.warning_minutes = vec![10, 5]), now);
    }
}

#[test]
fn weakening_the_plan_takes_a_while_before_a_freeze() {
    let mut d = planning(&[[40, 100]]);
    d.ok(d.set(|s| s.warning_minutes = vec![30, 5]), START);
    let shorter = planned(&[[40, 90]]).freeze_schedule;
    d.ok(d.set(|s| s.freeze_schedule = shorter), START);
    // Within the time of the first warning.
    let now = min(15.0);
    d.ok(d.set(|s| s.block_doh = !s.block_doh), now);
    assert_eq!(d.p.freeze_exit_cooldown_until, 0.0);
    let ready = now + EXIT_COOLDOWN_SECONDS;
    // After too long it starts again.
    let again = ready + EXIT_COOLDOWN_GRACE + 1.0;
    for (now, until) in [
        (now, ready),
        (ready - 1.0, ready),
        (again, again + EXIT_COOLDOWN_SECONDS),
    ] {
        d.refuse(turn_off(&d), now, Cooldown);
        assert_eq!(d.status(now).freeze_exit_cooldown_until, until);
    }
    d.ok(turn_off(&d), again + EXIT_COOLDOWN_SECONDS);
    assert_eq!(d.p.freeze_exit_cooldown_until, 0.0);
}

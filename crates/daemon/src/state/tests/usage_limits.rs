use super::*;
use crate::platform::UserActivity;
use deepwork_core::model::usage_period_bounds_in;
use std::time::Duration;

/// A block whose apps and websites may be used for some minutes a day.
fn limited(config: BlockConfig, minutes: u32) -> BlockConfig {
    make!(BlockConfig, ..config, usage_limit_enabled: true, usage_limit_minutes: minutes)
}

fn with_lock(config: BlockConfig, lock: LockKind) -> BlockConfig {
    make!(BlockConfig, ..config, lock: lock)
}

fn chat() -> BlockConfig {
    make!(BlockConfig, name: "Chat", apps: ["discord"])
}

/// Uses what the blocks limit for some seconds; returns the time then.
fn use_for(d: &mut Daemon, now: f64, seconds: f64) -> f64 {
    let ids: HashSet<_> = d.p.blocks.iter().map(|block| block.id.clone()).collect();
    let end = now + seconds;
    let mut t = now;
    while t < end {
        t += 5.0;
        d.record_metered_usage(t, 5.0, ids.clone());
    }
    end
}

/// Changes that let the user do more, and one that allows less.
const RAISE: fn(&mut BlockConfig) = |c| c.usage_limit_minutes += 30;
const LOWER: fn(&mut BlockConfig) = |c| c.usage_limit_minutes -= 10;
const DISABLE: fn(&mut BlockConfig) = |c| c.usage_limit_enabled = false;

#[test]
fn a_block_starts_when_its_time_is_used_up() {
    let both = make!(BlockConfig, ..sites(), apps: ["discord"]);
    let mut d = one(limited(both, 15));
    let plan = d.step(T);
    assert!(plan.domains.is_empty() && plan.apps.is_empty() && plan.https_filter);
    assert!(plan.meter_websites.contains_key(ID));
    assert_eq!(
        (plan.meter_apps.block.len(), &*plan.meter_apps.block[0].0),
        (1, ID)
    );

    let t = use_for(&mut d, T, 605.0);
    let status = d.block(t);
    assert!(!status.active && status.usage_metering && !status.usage_exhausted);
    near(status.usage_left, 295.0);
    assert!(d.event("usage_warning").title.contains("Social"));

    // It's kept over a restart.
    near(d.restarted("boot-1").block(t).usage_left, 295.0);

    let t = use_for(&mut d, t, 295.0);
    let plan = d.step(t + 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert_eq!(plan.apps.block[0].0, "discord");
    assert!(plan.meter_apps.is_empty() && plan.meter_websites.is_empty());
    let status = d.block(t + 1.0);
    assert!(status.active && status.enforcing && status.usage_exhausted && !status.usage_metering);
    assert_eq!(status.usage_left, 0.0);
    assert!(d.event("usage_limit_reached").title.contains("Social"));
}

#[test]
fn the_time_starts_over_each_day_or_period() {
    for period in [1440, 60] {
        // Ticks go by the system's zone, wherever this runs.
        let (_, end) = usage_period_bounds_in(T, period, &system_zone()).unwrap();
        let mut d = one(make!(
            BlockConfig, ..limited(chat(), 10), usage_limit_period_minutes: period,
        ));
        d.step(end - 900.0);
        use_for(&mut d, end - 900.0, 600.0);
        assert_eq!(d.step(end - 10.0).apps.block[0].0, "discord");
        let status = d.block(end - 10.0);
        assert!(status.usage_exhausted);
        assert_eq!(status.usage_left, 0.0);
        let plan = d.tick(end + 1.0, 11.0, 11.0);
        assert!(plan.apps.is_empty());
        assert_eq!(plan.meter_apps.block[0].0, ID);
        let status = d.block(end + 1.0);
        assert!(!status.active && !status.usage_exhausted);
        assert_eq!(status.usage_left, 600.0);
    }
}

#[test]
fn clock_changes_and_sleep_do_not_change_the_time_used() {
    let mut d = one(limited(sites(), 10));
    d.step(T);
    // As after a sleep.
    d.record_metered_usage(T + 3600.0, 3600.0, HashSet::from([ID.into()]));
    near(d.block(T).usage_left, 595.0);

    for (period, jump) in [(1440, 2.0 * DAY), (120, 6.0 * 3600.0)] {
        let zone = system_zone();
        let mut d = one(make!(
            BlockConfig, ..limited(sites(), 10), usage_limit_period_minutes: period,
        ));
        let key = d.p.blocks[0].usage_period_key_in(T, &zone);
        d.rt().usage_used.insert(key, 600.0);
        assert!(d.tick(T + jump, jump, 1.0).domains.contains("reddit.com"));
        assert!(d.p.blocks[0].usage_exhausted_in(T + jump, &zone));
    }
}

#[test]
fn a_locked_limit_can_only_get_stricter() {
    let random = |minutes| with_lock(limited(sites(), minutes), LockKind::Random);
    let mut d = one(make!(
        BlockConfig, ..random(30), protect_until: T + DAY, usage_limit_period_minutes: 120,
    ));
    for change in [DISABLE, RAISE, |c| c.usage_limit_period_minutes = 60] {
        d.refuse(d.edit(change), T, Locked);
    }
    d.ok(d.edit(LOWER), T);
    assert_eq!(d.cfg().usage_limit_minutes, 20);

    // Without a date, it's locked as soon as some time was used.
    let mut d = one(random(30));
    d.step(T);
    assert!(!d.block(T).settings_locked);
    let t = use_for(&mut d, T, 5.0);
    let status = d.block(t);
    assert!(!status.active && !status.enforcing && !status.session_locked && !status.protected);
    assert!(status.settings_locked && status.locked);
    d.refuse(d.edit(DISABLE), t, Locked);
    d.refuse(d.edit(RAISE), t, Locked);
    d.refuse(Request::delete(ID), t, Locked);
    d.refuse(merge(d.backup(RAISE)), t, Locked);
    d.ok(d.edit(LOWER), t);
    assert_eq!(d.cfg().usage_limit_minutes, 20);
    let t = d.type_text(InSettings, t);
    assert!(!d.block(t).settings_locked);
    d.ok(d.edit(DISABLE), t);
}

#[test]
fn strict_and_hardcore_limits_are_locked_until_midnight() {
    for lock in [LockKind::Strict, LockKind::Hardcore] {
        let mut d = one(with_lock(limited(sites(), 30), lock));
        let (_, midnight) = usage_period_bounds_in(T, 1440, &system_zone()).unwrap();
        d.step(midnight - 300.0);
        let t = use_for(&mut d, midnight - 300.0, 5.0);
        let status = d.block(t);
        assert!(status.settings_locked, "{lock:?}");
        assert!(
            !status.active && !status.enforcing && !status.session_locked,
            "{lock:?}"
        );
        // It doesn't take away the rights of an administrator.
        assert!(d.p.blocks[0].hardcore_until(t).is_none());
        let plan = d.step(t + 1.0);
        assert!(plan.domains.is_empty());
        assert_eq!(plan.hardcore_until, 0.0);
        d.refuse(Request::delete(ID), t + 1.0, Locked);
        let text = Request::challenge(ID, InSettings);
        let error = d.refuse(text, t + 1.0, (Locked, "usage limit starts over"));
        assert!(
            !error.contains("1970") && !error.contains("1969"),
            "{error}"
        );
        d.tick(midnight + 5.0, 305.0, 305.0);
        let status = d.block(midnight + 5.0);
        assert_eq!((status.usage_left, status.settings_locked), (1800.0, false));
        d.ok(Request::delete(ID), midnight + 5.0);
    }
}

#[test]
fn a_restart_ends_the_lock_of_a_limit() {
    let mut d = one(with_lock(limited(sites(), 30), LockKind::Restart));
    d.step(T);
    assert!(d.rt().lock_boot_id.is_empty());
    let t = use_for(&mut d, T, 5.0);
    assert!(d.runtime_dirty);
    d.step(t + 1.0);
    assert_eq!(d.rt().lock_boot_id, "boot-1");
    assert!(d.block(t + 1.0).settings_locked);
    d.refuse(Request::delete(ID), t + 1.0, Locked);
    let mut d = d.restarted("boot-2");
    d.tick(t + 10.0, 9.0, 9.0);
    assert_eq!(d.rt().lock_boot_id, "boot-1");
    assert!(!d.block(t + 10.0).settings_locked);
    d.ok(Request::delete(ID), t + 10.0);
}

#[test]
fn weakening_a_limit_without_a_lock_takes_a_while() {
    let mut d = one(with_lock(limited(sites(), 30), LockKind::None));
    d.step(T);
    let t = use_for(&mut d, T, 5.0);
    assert!(!d.block(t).settings_locked);
    d.ok(d.edit(LOWER), t);
    d.refuse(d.edit(RAISE), t, Cooldown);
    d.step(t + 1.0);
    let status = d.block(t + 1.0);
    assert!(status.exit_cooldown_until > t + 1.0);
    assert_eq!(
        status.exit_cooldown_action,
        Some(ExitCooldownAction::Update)
    );
    let ready = t + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::extend_exit(ID), ready);
    d.ok(d.edit(RAISE), ready + 1.0);

    let t = ready + 2.0;
    d.refuse(Request::delete(ID), t, Cooldown);
    d.step(t + 1.0);
    assert_eq!(
        d.block(t + 1.0).exit_cooldown_action,
        Some(ExitCooldownAction::Delete)
    );
    d.ok(Request::delete(ID), t + EXIT_COOLDOWN_SECONDS);
}

#[test]
fn time_counts_only_while_the_user_is_there() {
    let mut d = Daemon::fresh();
    let activity = |locked, idle| {
        Some(UserActivity {
            locked,
            idle_for: Some(Duration::from_secs(idle)),
        })
    };
    // Without any information the time counts, so that limits can't be avoided.
    for (minutes, user, active) in [
        (3, None, true),
        (3, activity(false, 10), true),
        (3, activity(false, 179), true),
        (3, activity(false, 180), false),
        (3, activity(true, 0), false),
        (0, activity(false, 600), true),
        (0, activity(true, 0), false),
    ] {
        d.p.settings.idle_timeout_minutes = minutes;
        assert_eq!(d.is_user_active(user), active, "{minutes} {user:?}");
    }

    let strict = with_lock(chat(), LockKind::Strict);
    d.ok(Request::create(limited(strict, 10)), T);
    d.ok(Request::create(limited(sites(), 10)), T);
    let focus = make!(BlockConfig, name: "Focus", websites: ["news.example"]);
    let focus = d.id(Request::create(focus), T);
    d.ok(Request::start(focus, 30), T);
    let limited: HashSet<_> = d.p.blocks[..2]
        .iter()
        .map(|block| block.id.clone())
        .collect();
    let mut used = 0.0;
    for (i, active) in [true, false, true].into_iter().enumerate() {
        let now = T + 5.0 * (i + 1) as f64;
        d.tick_with_activity(now, 5.0, 5.0, active);
        d.record_metered_usage_with_activity(now, 5.0, limited.clone(), active);
        used += if active { 5.0 } else { 0.0 };
        near(d.p.stats[&today_key(now)].focus_seconds, used);
        for status in &d.status(now).blocks[..2] {
            assert_eq!(status.usage_metering, active);
            near(status.usage_left, 600.0 - used);
        }
    }
}

#[test]
fn a_limit_needs_something_that_can_be_counted() {
    let service = |system, apps, websites| {
        let mut can = Capabilities::all(system);
        (can.apps, can.usage_limit_apps) = (apps, apps);
        (can.https_filter, can.usage_limit_websites) = (websites, websites);
        Daemon::new(Persisted::default(), "boot-1".into(), can)
    };
    let block = |apps: &[&str], websites: &[&str], titles: &[&str]| {
        let [apps, websites, titles] = [apps, websites, titles].map(|list| {
            list.iter()
                .map(|entry| entry.to_string())
                .collect::<Vec<_>>()
        });
        make!(BlockConfig, name: "B", apps: apps, websites: websites, window_titles: titles)
    };
    const PATH: &str = "youtube.com/shorts";
    let mut services = [
        service("Linux", true, true),
        service("Windows", true, false),
        service("macOS", false, false),
    ];
    for (config, supported) in [
        (block(&[], &[], &[]), [false, false, false]),
        (block(&[], &[PATH], &[]), [false, false, false]),
        (
            block(&[], &["reddit.com/r/*/top"], &[]),
            [false, false, false],
        ),
        (block(&[], &[], &["*sports*"]), [false, false, false]),
        (block(&[], &[PATH], &["*sports*"]), [false, false, false]),
        (block(&[], &["reddit.com"], &[]), [true, false, false]),
        (block(&[], &["reddit.com", PATH], &[]), [true, false, false]),
        (block(&["discord"], &[], &[]), [true, true, false]),
        (
            block(&["discord"], &[PATH, "reddit.com"], &["*sports*"]),
            [true, true, false],
        ),
    ] {
        for (d, supported) in services.iter_mut().zip(supported) {
            let request = Request::create(limited(config.clone(), 15));
            match supported {
                true => drop(d.ok(request, T)),
                false => drop(d.refuse(request, T, Unsupported)),
            }
        }
    }
    let mut d = one(block(&[], &[PATH], &[]));
    d.refuse(d.edit(|c| *c = limited(c.clone(), 20)), T, Unsupported);

    // A saved one from before that rule can still be edited.
    let old = Block::new(limited(block(&[], &[PATH], &[]), 30));
    let mut d = Daemon::booted("boot-1", make!(Persisted, blocks: [old]));
    d.ok(d.edit(|c| c.name = "Renamed".into()), T);
    let cfg = d.cfg();
    assert_eq!(
        (&*cfg.name, cfg.usage_limit_enabled, cfg.usage_limit_minutes),
        ("Renamed", true, 30)
    );
}

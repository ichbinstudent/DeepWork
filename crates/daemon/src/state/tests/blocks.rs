use super::*;
use crate::state::blocks::{commitment_locked_error, commitment_weakening_error};
use UnlockScope::Settings as InSettings;
use deepwork_core::model::{EXIT_COOLDOWN_GRACE as GRACE, EXIT_COOLDOWN_SECONDS as WAIT};
use deepwork_core::model::{
    EXIT_COOLDOWN_MAX_EXTENSIONS, EXIT_COOLDOWN_MAX_LIFETIME, ExitCooldown,
};

/// A block without a lock that has run since `T`.
fn running(config: BlockConfig) -> Daemon {
    let mut d = one(make!(BlockConfig, ..config, lock: LockKind::None));
    d.ok(Request::start(ID, 120), T);
    d
}

/// What the first block waits for before it can be done, and until when.
fn waiting(d: &Daemon, now: f64) -> Option<(ExitCooldownAction, f64)> {
    let block = d.block(now);
    assert_eq!(
        block.exit_cooldown_action.is_some(),
        block.exit_cooldown_until > 0.0
    );
    block
        .exit_cooldown_action
        .map(|action| (action, block.exit_cooldown_until))
}

/// Many made-up sites.
fn many(prefix: &str, n: usize) -> BlockConfig {
    let site = |i| format!("{prefix}{i}.example");
    make!(BlockConfig, name: prefix, websites: (0..n).map(site).collect::<Vec<_>>())
}

#[test]
fn protection_date_follows_the_lock_type() {
    let protect = |lock| make!(BlockConfig, ..sites(), lock: lock, protect_until: T + 7.0 * DAY);
    let lift = |c: &mut BlockConfig| c.protect_until = 0.0;

    // A date needs a lock.
    Daemon::fresh().refuse(Request::create(protect(LockKind::None)), T, ());

    // Random text: protected even while off, until the text is typed.
    let mut d = one(protect(LockKind::Random));
    assert!(d.block(T).locked && d.block(T).protected);
    d.refuse(d.edit(lift), T, ());
    d.refuse(Request::delete(ID), T, ());
    let typed = d.type_text(InSettings, T);
    d.step(typed + 1.0); // the unlock survives a tick outside any window
    assert!(!d.block(typed + 1.0).locked);
    let mut unchanged = Daemon::booted("boot-1", d.p.clone());
    d.ok(d.edit(lift), typed + 2.0);

    // Unlocking without changing anything: protection comes back.
    unchanged.step(typed + 16.0 * 60.0);
    assert!(unchanged.block(typed + 16.0 * 60.0).locked);

    let (mut d, password, wrong) = one_with_password(protect(LockKind::Password));
    d.refuse(Request::unlock(ID, wrong, InSettings), T, ());
    d.ok(Request::unlock(ID, password, InSettings), T);
    assert!(!d.block(T + 1.0).locked);

    // Strict: no way out until the date.
    let mut d = one(protect(LockKind::Strict));
    d.refuse(Request::challenge(ID, InSettings), T, "protected until");
    assert!(d.block(T + 7.0 * DAY - 1.0).locked);
    assert!(!d.block(T + 7.0 * DAY + 1.0).locked);

    // Until restart: lifts after a reboot.
    let d = one(protect(LockKind::Restart));
    assert!(d.block(T).locked);
    let saved = serde_json::to_string(&d.p).unwrap();
    let d = Daemon::booted("boot-2", serde_json::from_str(&saved).unwrap());
    assert!(!d.block(T).locked);
}

#[test]
fn a_protection_date_is_at_most_90_days_away() {
    let protect =
        |days| make!(BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + days * DAY);
    Daemon::fresh().refuse(Request::create(protect(91.0)), T, "90 days");
    let mut d = one(protect(90.0));
    d.refuse(Request::update(ID, protect(120.0)), T, "90 days");
}

#[test]
fn settings_follow_the_lock_type() {
    let start = |lock| {
        let mut d = one(make!(
            BlockConfig, ..sites(), lock: lock, random_length: 8, allowance_minutes: 15,
        ));
        d.ok(d.set(|s| (s.block_doh, s.https_filter) = (true, true)), T);
        d.ok(Request::start(ID, 30), T);
        d
    };
    let weaker: [fn(&mut Settings); 2] = [|s| s.block_doh = false, |s| s.https_filter = false];
    let refused = |d: &mut Daemon, now: f64| {
        for change in weaker {
            d.refuse(d.set(change), now, Locked);
        }
        d.ok(d.set(|_| ()), now);
    };
    let allowed = |d: &mut Daemon, now: f64| weaker.map(|change| d.ok(d.set(change), now));

    // No lock: fixed while the block is on, even in a break, until it's stopped.
    let mut d = start(LockKind::None);
    refused(&mut d, T + 1.0);
    d.refuse(Request::take_break(ID, 5), T + 2.0, Cooldown);
    assert_eq!(
        waiting(&d, T + 2.0),
        Some((ExitCooldownAction::Break, T + 2.0 + WAIT))
    );
    let paused = T + 2.0 + WAIT;
    d.ok(Request::take_break(ID, 5), paused);
    let block = d.block(paused + 1.0);
    assert!(block.on_break && !block.enforcing && block.active);
    refused(&mut d, paused + 1.0);
    d.refuse(Request::stop(ID), paused + 2.0, Cooldown);
    d.ok(Request::stop(ID), paused + 2.0 + WAIT);
    allowed(&mut d, paused + 3.0 + WAIT);

    // Random text: also after unlocking, until it's stopped.
    let mut d = start(LockKind::Random);
    refused(&mut d, T + 1.0);
    let typed = d.type_text(UnlockScope::Session, T + 2.0);
    refused(&mut d, typed + 1.0);
    d.ok(Request::stop(ID), typed + 2.0);
    allowed(&mut d, typed + 3.0);

    // Strict: until the block is over.
    let mut d = start(LockKind::Strict);
    refused(&mut d, T + 60.0);
    d.step(T + 1801.0);
    allowed(&mut d, T + 1801.0);
}

#[test]
fn locked_schedule_can_only_change_when_off() {
    let mut d = one(make!(
        BlockConfig, ..sites(), schedule: window_around_t(), schedule_enabled: true,
        lock: LockKind::Strict,
    ));
    let off = |c: &mut BlockConfig| c.schedule_enabled = false;
    d.step(T);
    d.refuse(d.edit(off), T, ());
    d.refuse(d.edit(|c| c.schedule[0][1] -= 30), T, ());
    d.refuse(Request::stop(ID), T, ());
    d.refuse(Request::delete(ID), T, ());
    // after the window: anything goes
    d.tick(T + 3601.0, 3601.0, 3601.0);
    d.ok(d.edit(off), T + 3601.0);
    assert!(!d.cfg().schedule_enabled);
}

#[test]
fn unsupported_features_are_refused() {
    let with = |caps| Daemon::new(Persisted::default(), "b".into(), caps);
    let mut d = with(make!(Capabilities, os: "Plan 9", websites: true));
    let lock = |lock| Request::create(make!(BlockConfig, ..sites(), lock: lock));
    let error = d.refuse(lock(LockKind::Hardcore), T, Unsupported);
    assert_eq!(error, "The “Hardcore” lock isn't available on Plan 9 yet");
    d.refuse(lock(LockKind::Restart), T, ());
    d.refuse(
        Request::create(make!(BlockConfig, ..sites(), apps: ["steam"])),
        T,
        (),
    );
    d.ok(lock(LockKind::Strict), T);
    d.refuse(Request::Freeze { minutes: 5 }, T, ());
    assert_eq!(d.status(T).capabilities.os, "Plan 9");

    let mut d = with(make!(Capabilities, ..Capabilities::all("test"), website_allowlist: false));
    let only = make!(BlockConfig, ..sites(), website_mode: WebsiteMode::Allow);
    d.refuse(Request::create(only), T, Unsupported);
}

#[test]
fn freeze_limits() {
    let mut d = Daemon::fresh();
    d.refuse(Request::Freeze { minutes: 0 }, T, ());
    d.refuse(Request::Freeze { minutes: 13 * 60 }, T, ());
    d.ok(Request::Freeze { minutes: 5 }, T);
    assert!(d.step(T + 1.0).frozen);
    assert!(!d.step(T + 301.0).frozen);
}

#[test]
fn stopping_scheduled_block_skips_window() {
    let mut d = one(make!(BlockConfig, ..weekly(LockKind::None), schedule: [[0, WEEK_MINUTES]]));
    assert!(!d.step(T).domains.is_empty());
    d.refuse(Request::stop(ID), T, Cooldown);
    d.ok(Request::stop(ID), T + WAIT);
    assert!(d.step(T + WAIT + 1.0).domains.is_empty());
    assert!(!d.step(T + WAIT + DAY + 1.0).domains.is_empty());
}

#[test]
fn allow_only_blocks() {
    let app = |name: &str| {
        if cfg!(target_os = "linux") {
            format!("/usr/bin/{name}")
        } else {
            name.into()
        }
    };
    let allowed = app("project-meta");
    let cfg = make!(
        BlockConfig, name: "Heptabase only", apps: [allowed.clone()], app_mode: AppMode::Allow,
        lock: LockKind::Strict,
    );
    let mut d = one(cfg.clone());
    d.ok(Request::start(ID, 10), T);
    let plan = d.step(T + 1.0);
    assert!(plan.apps.block.is_empty());
    assert_eq!(
        plan.apps.allow_only,
        [(vec![allowed], "Heptabase only".to_string())]
    );

    // While it's locked, no more apps can be allowed.
    let more = d.edit(|c| c.apps.push(app("firefox")));
    let error = d.refuse(more, T + STRICT_UNDO_GRACE + 1.0, "allow more applications");
    assert!(error.contains("remove allowed apps"), "{error}");

    // Where apps can't be told apart from the rest, it's refused.
    let caps = make!(Capabilities, ..Capabilities::all("test"), app_allowlist: false);
    let mut d = Daemon::new(Persisted::default(), "boot-1".into(), caps);
    d.refuse(Request::create(cfg), T, "isn't available");
}

#[test]
fn the_number_of_websites_in_all_blocks_is_limited() {
    let mut d = one(many("a", 20_000));
    d.ok(Request::create(many("b", 20_000)), T);
    let left = MAX_TOTAL_WEBSITES - 40_000;
    let limit = MAX_TOTAL_WEBSITES.to_string();
    d.refuse(
        Request::create(many("c", left + 1)),
        T,
        (InvalidInput, limit.as_str()),
    );
    let c = d.id(Request::create(many("c", left)), T);
    d.refuse(Request::update(&c, many("c", left + 1)), T, InvalidInput);
    d.ok(Request::update(&c, many("d", left)), T);
    d.ok(Request::update(c, many("d", left - 1)), T);

    // Too many from an older version still load; they can only become fewer.
    let blocks = ["a", "b", "c"].map(|name| Block::new(many(name, 20_000)));
    let mut d = Daemon::booted("boot-1", make!(Persisted, blocks: blocks));
    let a = d.p.blocks[0].id.clone();
    d.ok(d.edit(|c| c.name = "renamed".into()), T);
    d.ok(Request::update(&a, many("a", 19_000)), T);
    d.refuse(Request::update(a, many("a", 19_001)), T, InvalidInput);
    d.ok(
        Request::create(make!(BlockConfig, name: "Apps", apps: ["steam"])),
        T,
    );
    d.refuse(Request::create(many("extra", 1)), T, InvalidInput);
}

#[test]
fn freeze_blocks_mutations_and_allows_safe_requests() {
    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::Random, allowance_minutes: 10,
    ));
    d.ok(Request::start(ID, 60), T);
    d.ok(Request::take_break(ID, 5), T + 1.0);
    d.ok(Request::Freeze { minutes: 10 }, T + 2.0);

    let now = T + 3.0;
    for change in [
        d.edit(|c| c.websites.push("x.com".into())),
        Request::delete(ID),
        Request::stop(ID),
        Request::challenge(ID, UnlockScope::Session),
        Request::unlock(ID, "anything", UnlockScope::Session),
    ] {
        d.refuse(change, now, Locked);
    }
    d.refuse(Request::cooldown(ID), now, (Locked, "freeze"));

    // Looking and blocking more still work.
    for safe in [
        Request::Ping,
        Request::status(),
        Request::Events { since: 0 },
        Request::Stats {
            days: 7,
            start_date: None,
            end_date: None,
            block_id: None,
        },
        Request::end_break(ID),
    ] {
        d.ok(safe, now);
    }
    // The block isn't paused anymore.
    d.refuse(Request::take_break(ID, 2), now + 1.0, Locked);
    let extra = d.id(Request::create(sites()), now + 1.0);
    d.ok(Request::start(&extra, 5), now + 1.0);
    d.ok(Request::Freeze { minutes: 15 }, now + 1.0);

    let after = now + 1.0 + 16.0 * 60.0;
    d.ok(Request::stop(&extra), after);
    d.ok(Request::delete(extra), after);
}

#[test]
fn unlocked_active_blocks_stop_after_a_wait() {
    let mut d = running(sites());
    let until = T + 5.0 + WAIT;
    d.refuse(Request::stop(ID), T + 5.0, Cooldown);
    assert_eq!(
        waiting(&d, T + 5.0),
        Some((ExitCooldownAction::Stop, until))
    );
    assert!(d.block(T + 5.0).active);
    // Asking again doesn't make the wait longer.
    d.refuse(Request::stop(ID), T + 15.0, Cooldown);
    assert_eq!(
        waiting(&d, T + 15.0),
        Some((ExitCooldownAction::Stop, until))
    );
    // After canceling it starts anew.
    d.ok(Request::cancel_exit(ID), T + 20.0);
    assert_eq!(waiting(&d, T + 20.0), None);
    d.refuse(Request::stop(ID), until + 1.0, Cooldown);
    let until = until + 1.0 + WAIT;
    assert_eq!(
        waiting(&d, until - WAIT),
        Some((ExitCooldownAction::Stop, until))
    );

    // Each action has a wait of its own.
    d.refuse(Request::delete(ID), until, Cooldown);
    d.refuse(d.edit(|c| c.websites.clear()), until + 1.0, Cooldown);
    d.ok(Request::stop(ID), until + 3.0);
    assert!(!d.block(until + 3.0).active);
    assert_eq!(waiting(&d, until + 3.0), None);

    let again = until + 10.0;
    d.ok(Request::start(ID, 30), again);
    d.refuse(Request::delete(ID), again, Cooldown);
    assert_eq!(d.p.blocks.len(), 1);
    d.ok(Request::delete(ID), again + WAIT);
    assert!(d.p.blocks.is_empty());
}

#[test]
fn a_wait_that_is_over_can_be_kept_a_few_times() {
    const { assert!(EXIT_COOLDOWN_MAX_EXTENSIONS >= 10) };
    let mut d = running(sites());
    let ready = T + 5.0 + WAIT;
    // Neither before the wait nor during it, which stays the same.
    d.refuse(Request::extend_exit(ID), T + 1.0, Cooldown);
    assert_eq!(waiting(&d, T + 1.0), None);
    d.refuse(Request::stop(ID), T + 5.0, Cooldown);
    d.refuse(Request::extend_exit(ID), T + 15.0, Cooldown);
    assert_eq!(
        waiting(&d, T + 15.0),
        Some((ExitCooldownAction::Stop, ready))
    );

    let mut now = ready;
    for _ in 0..EXIT_COOLDOWN_MAX_EXTENSIONS {
        now += GRACE - 20.0;
        d.ok(Request::extend_exit(ID), now);
        assert_eq!(waiting(&d, now), Some((ExitCooldownAction::Stop, now)));
    }
    d.refuse(Request::extend_exit(ID), now + 10.0, Cooldown);
    assert_eq!(
        waiting(&d, now + 10.0),
        Some((ExitCooldownAction::Stop, now))
    );
    d.ok(Request::stop(ID), now + 15.0);
    assert!(d.rt().exit_cooldowns.is_empty());

    // The time in which it can be done ends.
    let again = now + 20.0;
    d.ok(Request::start(ID, 120), again);
    d.refuse(Request::stop(ID), again, Cooldown);
    d.ok(Request::extend_exit(ID), again + WAIT + GRACE - 10.0);
    let expired = again + WAIT + 2.0 * GRACE;
    d.refuse(Request::extend_exit(ID), expired, Cooldown);
    assert_eq!(waiting(&d, expired), None);
    d.refuse(Request::stop(ID), expired, Cooldown);
    let extended = expired + WAIT + GRACE - 10.0;
    d.ok(Request::extend_exit(ID), extended);
    d.ok(Request::stop(ID), extended + GRACE - 10.0);
    assert!(!d.block(extended + GRACE - 10.0).active);

    // It also ends after a while when it was kept less often.
    let mut d = running(sites());
    let limit = T + WAIT + EXIT_COOLDOWN_MAX_LIFETIME;
    let wait = ExitCooldown {
        until: limit - 10.0,
        first_ready_at: T + WAIT,
        extensions: 2,
    };
    d.rt().exit_cooldowns.insert(ExitCooldownAction::Stop, wait);
    d.refuse(Request::extend_exit(ID), limit, Cooldown);
}

#[test]
fn waits_of_older_versions_load() {
    let old = r#"{"format": 1, "blocks": [{
        "id": "legacy1", "config": {"name": "Legacy", "lock": "none"},
        "rt": {"exit_cooldown_until": 1800000100.0}
    }]}"#;
    let old: Persisted = serde_json::from_str(old).unwrap();
    assert!(old.blocks[0].rt.exit_cooldowns.is_empty());

    let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::None));
    let mut now = T + WAIT;
    *d.rt() = serde_json::from_value(serde_json::json!({
        "session_start": T, "session_until": T + 7200.0, "exit_cooldowns": { "stop": now },
    }))
    .unwrap();
    for _ in 0..EXIT_COOLDOWN_MAX_EXTENSIONS {
        now += 30.0;
        d.ok(Request::extend_exit(ID), now);
    }
    d.refuse(Request::extend_exit(ID), now + 10.0, Cooldown);
}

#[test]
fn a_freeze_ends_waits() {
    let mut d = running(sites());
    let other = d.id(
        Request::create(make!(BlockConfig, ..sites(), lock: LockKind::None)),
        T,
    );
    d.ok(Request::start(&other, 120), T);
    let none_wait = |d: &Daemon| d.p.blocks.iter().all(|b| b.rt.exit_cooldowns.is_empty());
    let ready = T + 1.0 + WAIT;
    d.refuse(Request::stop(ID), T + 1.0, Cooldown);
    d.refuse(Request::stop(other), T + 1.0, Cooldown);
    d.ok(Request::extend_exit(ID), ready + 5.0);

    let frozen = ready + 10.0;
    d.ok(Request::Freeze { minutes: 2 }, frozen);
    assert!(none_wait(&d));
    d.refuse(Request::extend_exit(ID), frozen + 10.0, Locked);
    let after = frozen + 121.0;
    d.refuse(Request::stop(ID), after, Cooldown);

    // The same for a planned freeze.
    let start = after + 120.0;
    let minute = deepwork_core::model::minute_of_week(start) as u32;
    let plan = |s: &mut Settings| {
        s.freeze_schedule = vec![[minute, (minute + 10) % WEEK_MINUTES]];
        s.freeze_schedule_enabled = true;
    };
    d.ok(d.set(plan), after + 1.0);
    d.ok(Request::extend_exit(ID), after + WAIT + 6.0);
    assert!(!none_wait(&d));
    d.refuse(Request::extend_exit(ID), start + 60.0, Locked);
    d.step(start + 60.0);
    assert!(none_wait(&d));
    d.refuse(Request::stop(ID), start + 11.0 * 60.0, Cooldown);
}

#[test]
fn weakening_an_unlocked_active_block_needs_a_wait() {
    let mut d = one(make!(
        BlockConfig, name: "Focus", websites: ["example.com", "news.ycombinator.com"],
        apps: ["steam", "discord"], lists: ["social"], schedule: [[0, WEEK_MINUTES]],
        lock: LockKind::None,
    ));
    // Not while it's off.
    d.ok(d.edit(|c| c.apps.truncate(1)), T);
    d.ok(Request::start(ID, 60), T);

    // Neither for more sites and apps or another name.
    let stronger = |c: &mut BlockConfig| {
        c.name = "Renamed".into();
        c.websites.push("reddit.com".into());
        c.apps.push("firefox".into());
        c.schedule_enabled = true;
    };
    d.ok(d.edit(stronger), T + 1.0);
    assert_eq!(waiting(&d, T + 1.0), None);

    let drop_site = |c: &mut BlockConfig| c.websites.retain(|w| w != "example.com");
    let has_site = |d: &Daemon| d.cfg().websites.contains(&"example.com".to_string());
    let until = T + 5.0 + WAIT;
    d.refuse(d.edit(drop_site), T + 5.0, Cooldown);
    assert!(has_site(&d));
    assert_eq!(
        waiting(&d, T + 5.0),
        Some((ExitCooldownAction::Update, until))
    );
    d.refuse(d.edit(drop_site), T + 15.0, Cooldown);
    assert_eq!(
        waiting(&d, T + 15.0),
        Some((ExitCooldownAction::Update, until))
    );
    d.ok(Request::cancel_exit(ID), T + 20.0);
    assert_eq!(waiting(&d, T + 20.0), None);

    // The change has to follow soon after the wait.
    d.refuse(d.edit(drop_site), until + 1.0, Cooldown);
    let expired = until + 2.0 + WAIT + GRACE;
    d.step(expired);
    assert_eq!(waiting(&d, expired), None);
    d.refuse(d.edit(drop_site), expired, Cooldown);
    let mut now = expired + WAIT + 10.0;
    d.ok(d.edit(drop_site), now);
    assert!(!has_site(&d));
    assert_eq!(waiting(&d, now), None);

    let weaker: [fn(&mut BlockConfig); 5] = [
        |c| c.apps.clear(),
        |c| c.lists.clear(),
        |c| c.schedule_enabled = false,
        |c| (c.break_every, c.break_length) = (25, 5),
        |c| c.allowance_minutes = 15,
    ];
    for change in weaker {
        now += 10.0;
        d.refuse(d.edit(change), now, Cooldown);
        now += WAIT;
        d.ok(d.edit(change), now);
    }
    let c = d.cfg();
    assert!(c.apps.is_empty() && c.lists.is_empty() && !c.schedule_enabled);
    assert_eq!(
        (c.break_every, c.break_length, c.allowance_minutes),
        (25, 5, 15)
    );
}

#[test]
fn an_unlocked_active_block_can_get_a_lock_at_once() {
    let mut d = running(sites());
    // Not together with a weaker block.
    let mixed = |c: &mut BlockConfig| {
        c.lock = LockKind::Hardcore;
        c.websites = vec!["example.com".into()];
    };
    d.refuse(d.edit(mixed), T + 3.0, Cooldown);
    assert_eq!(d.cfg().lock, LockKind::None);
    d.ok(d.edit(|c| c.lock = LockKind::Hardcore), T + 4.0);
    assert_eq!(d.cfg().lock, LockKind::Hardcore);
    assert_eq!(waiting(&d, T + 4.0), None);

    let mut d = running(sites());
    d.ok(
        d.edit(|c| (c.lock, c.random_length) = (LockKind::Random, 12)),
        T + 1.0,
    );
    assert_eq!(d.cfg().lock, LockKind::Random);
}

#[test]
fn strict_and_hardcore_blocks_can_be_undone_for_a_minute() {
    let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::Strict));
    // It blocks at once.
    d.ok(Request::start(ID, 30), T);
    assert!(d.step(T + 10.0).domains.contains("reddit.com"));
    assert!(!d.block(T + 10.0).locked);
    assert_eq!(d.block(T + 10.0).undo_grace_until, T + STRICT_UNDO_GRACE);
    d.ok(Request::stop(ID), T + 30.0);
    assert!(d.step(T + 31.0).domains.is_empty());

    d.ok(Request::start(ID, 30), T + 100.0);
    let after = T + 100.0 + STRICT_UNDO_GRACE + 1.0;
    let is_locked = |d: &Daemon, now| {
        let block = d.block(now);
        block.locked && block.undo_grace_until == 0.0
    };
    assert!(is_locked(&d, after));
    d.refuse(Request::stop(ID), after, Locked);
    // A longer session doesn't start another minute.
    d.ok(Request::start(ID, 60), after + 10.0);
    assert!(is_locked(&d, after + 11.0));

    // Hardcore: administrator rights are only taken away afterwards.
    let mut d = one(make!(BlockConfig, lock: LockKind::Hardcore, apps: ["steam"]));
    d.ok(Request::start(ID, 30), T);
    let plan = d.step(T + 30.0);
    assert!(plan.hardcore_until == 0.0 && !plan.block_tunnels);
    d.ok(Request::stop(ID), T + 40.0);
    d.ok(Request::start(ID, 30), T + 100.0);
    let plan = d.step(after);
    assert!(plan.hardcore_until == T + 100.0 + 1800.0 && plan.block_tunnels);
    d.refuse(Request::stop(ID), after, Locked);
}

#[test]
fn the_undo_minute_ends_when_a_window_starts() {
    let config =
        |lock| make!(BlockConfig, ..weekly(lock), apps: ["steam"], protect_until: START + 7200.0);
    let begun = START - 10.0;
    let start = |lock| {
        let mut d = one(config(lock));
        d.ok(Request::start(ID, 30), begun);
        assert!((d.block(begun + 1.0).undo_grace_until - START).abs() < 1e-6);
        d
    };

    // Undone before: only the session is over, the window still starts.
    let mut d = start(LockKind::Strict);
    let block = d.block(begun + 1.0);
    assert!(!block.session_locked && block.settings_locked && block.protected);
    d.ok(Request::stop(ID), begun + 5.0);
    assert_eq!(d.rt().skip_until, 0.0);
    let block = d.block(START);
    assert!(block.active && block.session_locked && block.settings_locked);

    let mut d = start(LockKind::Strict);
    let block = d.block(START);
    assert_eq!(block.undo_grace_until, 0.0);
    assert!(block.session_locked && block.settings_locked && block.protected);
    d.refuse(Request::stop(ID), START, Locked);
    assert_eq!(d.rt().skip_until, 0.0);
    // Even if the time were still in the future, such as after a clock change.
    d.rt().undo_grace_until = START + 30.0;
    d.runtime_dirty = false;
    d.step(START + 1.0);
    assert!(d.rt().undo_grace_until == 0.0 && d.runtime_dirty);

    let mut d = start(LockKind::Hardcore);
    let plan = d.step(begun + 5.0);
    assert!(plan.hardcore_until == 0.0 && !plan.block_tunnels);
    let plan = d.step(START);
    assert!(plan.hardcore_until > START && plan.block_tunnels);
    d.refuse(Request::stop(ID), START, Locked);

    // There is none when a window that was skipped, a used up time or a
    // planned session goes on.
    let strict = make!(BlockConfig, ..sites(), lock: LockKind::Strict);
    let used_up = make!(
        BlockConfig, ..strict.clone(), usage_limit_enabled: true, usage_limit_minutes: 30,
    );
    let planned = make!(BlockConfig, ..strict, one_off_sessions: [[T - 60.0, T + 1800.0]]);
    for config in [
        make!(BlockConfig, ..weekly(LockKind::Strict), schedule: window_around_t()),
        used_up,
        planned,
    ] {
        let mut d = one(config);
        d.rt().usage_used.insert(today_key(T), 30.0 * 60.0);
        d.rt().skip_until = T + 300.0;
        let sessions = d.cfg().one_off_sessions.clone();
        d.ok(Request::start(ID, 30), T);
        assert_eq!((d.rt().skip_until, d.rt().undo_grace_until), (0.0, 0.0));
        d.refuse(Request::stop(ID), T + 1.0, Locked);
        assert_eq!(d.cfg().one_off_sessions, sessions);
    }
}

#[test]
fn the_undo_minute_ends_when_a_planned_session_starts() {
    let start = |lock| {
        let mut d = one(make!(BlockConfig, ..sites(), apps: ["steam"], lock: lock));
        d.ok(Request::start(ID, 30), T);
        d.runtime_dirty = false;
        d
    };
    let mut d = start(LockKind::Strict);
    let minute = T + STRICT_UNDO_GRACE;
    d.ok(
        Request::schedule(ID, minute + 3600.0, minute + 5400.0),
        T + 5.0,
    );
    assert!(d.rt().undo_grace_until == minute && !d.runtime_dirty);

    let session = [T + 20.0, T + 1820.0];
    d.ok(Request::schedule(ID, session[0], session[1]), T + 10.0);
    assert!(d.rt().undo_grace_until == session[0] && d.runtime_dirty);
    let block = d.block(T + 15.0);
    assert_eq!(block.undo_grace_until, session[0]);
    assert!(!block.session_locked && block.commitment_locked && block.settings_locked);

    let block = d.block(session[0]);
    assert_eq!(block.undo_grace_until, 0.0);
    assert!(block.session_locked && block.settings_locked);
    d.refuse(Request::stop(ID), session[0], Locked);
    // Even if the time were still in the future, such as after a clock change.
    d.rt().undo_grace_until = session[0] + 30.0;
    d.refuse(Request::stop(ID), session[0] + 1.0, Locked);
    assert!(d.cfg().one_off_sessions.contains(&session));
    d.runtime_dirty = false;
    d.step(session[0] + 1.0);
    assert!(d.rt().undo_grace_until == 0.0 && d.runtime_dirty);

    let mut d = start(LockKind::Hardcore);
    let session = [T + 20.0, T + 2420.0];
    d.ok(Request::schedule(ID, session[0], session[1]), T + 5.0);
    assert_eq!(d.rt().undo_grace_until, session[0]);
    let plan = d.step(T + 10.0);
    assert!(plan.hardcore_until == 0.0 && !plan.block_tunnels);
    let plan = d.step(session[0]);
    assert!(plan.hardcore_until == session[1] && plan.block_tunnels);
    d.refuse(Request::stop(ID), session[0], Locked);
    assert_eq!(d.cfg().one_off_sessions, [session]);

    // Without a lock, stopping removes a planned session.
    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::None, one_off_sessions: [[T - 60.0, T + 1800.0]],
    ));
    d.refuse(Request::stop(ID), T, Cooldown);
    d.ok(Request::stop(ID), T + WAIT);
    assert!(d.cfg().one_off_sessions.is_empty());
}

/// A block with a window from `START` and another one two hours later; with a
/// warning five minutes before each.
fn two_windows() -> Daemon {
    let mut d = one(weekly(LockKind::None));
    let [from, to] = d.cfg().schedule[0];
    d.ok(
        d.edit(|c| c.schedule.push([from + 120, to + 120])),
        START - 7200.0,
    );
    d.p.settings.warning_minutes = vec![5];
    d
}

#[test]
fn a_schedule_can_be_paused() {
    let (before, end, second) = (START - 300.0, START + 3600.0, START + 7200.0);
    let mut d = two_windows();
    for bad in [0.0, f64::NAN, before, before - 10.0, before + 91.0 * DAY] {
        d.refuse(Request::pause(ID, bad), before, InvalidInput);
    }
    d.ok(Request::pause(ID, end), before);
    let block = d.block(before);
    assert_eq!(
        (block.schedule_paused_until, block.next_sched_start),
        (end, Some(second))
    );

    // It outlives a restart of the service.
    let saved = serde_json::from_str(&serde_json::to_string(&d.p).unwrap()).unwrap();
    let mut d = Daemon::new_at(saved, "boot-1".into(), Capabilities::all("test"), before);
    d.step(before);
    assert!(warning_events(&d).is_empty());
    assert!(d.step(START + 1800.0).domains.is_empty());
    d.step(end + 1.0);
    assert_eq!(d.rt().schedule_paused_until, 0.0);
    assert_eq!(d.block(end + 1.0).schedule_paused_until, 0.0);
    assert!(d.step(second + 60.0).domains.contains("reddit.com"));
}

#[test]
fn the_next_window_can_be_skipped() {
    let (before, end, second) = (START - 300.0, START + 3600.0, START + 7200.0);
    let mut d = two_windows();
    d.step(before);
    assert_eq!(warning_events(&d).len(), 1);
    d.ok(Request::skip_next(ID), before + 1.0);
    let block = d.block(before + 1.0);
    assert!(block.config.schedule_enabled);
    assert_eq!(
        (block.schedule_paused_until, block.next_sched_start),
        (end, Some(second))
    );

    // Resuming brings the window and its warning back.
    d.rt().skip_until = end;
    d.ok(Request::resume(ID), before + 2.0);
    assert_eq!(
        (d.rt().schedule_paused_until, d.rt().skip_until),
        (0.0, 0.0)
    );
    let block = d.block(before + 2.0);
    assert_eq!(
        (block.schedule_paused_until, block.next_sched_start),
        (0.0, Some(START))
    );
    d.step(before + 3.0);
    assert_eq!(warning_events(&d).len(), 2);

    // A planned session before the window still starts.
    let now = START - 3600.0;
    let session = now + 600.0;
    let mut d = one(make!(
        BlockConfig, ..weekly(LockKind::Random), one_off_sessions: [[session, session + 600.0]],
    ));
    d.step(now);
    let block = d.block(now);
    assert_eq!(
        (block.next_sched_start, block.next_weekly_start),
        (Some(session), Some(START))
    );
    d.ok(Request::skip_next(ID), now + 1.0);
    let block = d.block(now + 1.0);
    assert_eq!(block.schedule_paused_until, end);
    let next_week = START + 7.0 * DAY;
    assert_eq!(
        (block.next_sched_start, block.next_weekly_start),
        (Some(session), Some(next_week))
    );
}

#[test]
fn locks_and_freezes_keep_the_schedule() {
    let (before, during, end) = (START - 600.0, START + 1800.0, START + 3600.0);
    let mut d = one(make!(BlockConfig, ..weekly(LockKind::Strict), protect_until: before + DAY));
    d.refuse(Request::pause(ID, end), before, Locked);
    d.refuse(Request::skip_next(ID), before, Locked);
    d.ok(Request::resume(ID), before);

    one(weekly(LockKind::Random)).refuse(Request::skip_next(ID), during, Locked);

    let mut d = one(weekly(LockKind::None));
    d.p.frozen_until = before + 600.0;
    d.refuse(Request::skip_next(ID), before, Locked);
    d.ok(Request::resume(ID), before);

    let mut d = one(weekly(LockKind::None));
    d.refuse(Request::skip_next(ID), during, Cooldown);
    assert_eq!(
        waiting(&d, during),
        Some((ExitCooldownAction::SchedulePause, during + WAIT))
    );
    let ready = during + WAIT + 1.0;
    d.ok(Request::skip_next(ID), ready);
    assert_eq!(d.rt().schedule_paused_until, end);
    // Starting it by hand keeps the pause of the schedule.
    d.rt().skip_until = end;
    d.ok(Request::start(ID, 15), ready + 1.0);
    assert_eq!(
        (d.rt().skip_until, d.rt().schedule_paused_until),
        (0.0, end)
    );
}

#[test]
fn pauses_move_with_the_clock() {
    let now = START - 300.0;
    let mut d = one(weekly(LockKind::None));
    d.step(now);
    d.rt().schedule_paused_until = now + 7200.0;
    d.rt().skip_until = now + 3600.0;
    // The clock moves by an hour within a second.
    d.tick(now + 3601.0, 3601.0, 1.0);
    assert!((d.rt().schedule_paused_until - (now + 10_800.0)).abs() < 1.0);
    assert!((d.rt().skip_until - (now + 7200.0)).abs() < 1.0);
}

#[test]
fn window_titles() {
    let cfg = make!(
        BlockConfig, name: "No Sports Tabs", window_titles: ["*sports*"], lock: LockKind::Strict,
    );
    let mut d = one(cfg.clone());
    d.ok(Request::start(ID, 10), T);
    let rule = ("*sports*".to_string(), "No Sports Tabs".to_string());
    assert_eq!(d.step(T + 1.0).window_titles, [rule]);
    d.refuse(
        d.edit(|c| c.window_titles.clear()),
        T + 60.0,
        (Locked, "remove window titles"),
    );

    // Where titles can't be read (Wayland), old rules stay but no new ones come.
    let caps = make!(Capabilities, ..Capabilities::all("Linux"), window_titles: false);
    let old = Block::new(make!(BlockConfig, ..cfg.clone(), lock: LockKind::None));
    let mut d = Daemon::new(make!(Persisted, blocks: [old]), "boot-1".into(), caps);
    d.refuse(Request::create(cfg), T, Unsupported);
    d.ok(d.edit(|c| c.websites.push("example.com".into())), T);
    assert_eq!(d.cfg().window_titles, ["*sports*"]);
    d.refuse(
        d.edit(|c| c.window_titles.push("*news*".into())),
        T + 1.0,
        Unsupported,
    );
}

#[test]
fn start_blocks_starts_all_or_none() {
    let mut d = Daemon::fresh();
    let mut create = |config| d.id(Request::create(config), T);
    let social = create(make!(BlockConfig, ..sites(), lock: LockKind::None));
    let strict = create(make!(BlockConfig, ..sites(), lock: LockKind::Strict));
    let hardcore = create(make!(BlockConfig, ..sites(), lock: LockKind::Hardcore));
    let empty = create(make!(BlockConfig, name: "Empty", lock: LockKind::None));
    let start = |ids: &[&String], minutes| Request::StartBlocks {
        ids: ids.iter().map(|id| id.to_string()).collect(),
        minutes,
    };

    d.refuse(start(&[], 30), T, InvalidInput);
    d.refuse(start(&[&social], 0), T, ());
    d.refuse(start(&[&social], MAX_SESSION_MINUTES + 1), T, ());
    d.refuse(start(&[&social, &"missing".into()], 30), T, NotFound);
    d.refuse(start(&[&social, &empty], 30), T, "nothing to block");
    d.refuse(Request::start(&empty, 30), T, ());
    d.refuse(start(&[&social, &hardcore], 60 * 24 * 8), T, "7 days");
    assert!(d.status(T).blocks.iter().all(|block| !block.active));

    d.ok(start(&[&social, &strict, &social], 90), T);
    let blocks = d.status(T + 1.0).blocks;
    assert_eq!(
        [0, 1, 2, 3].map(|i| blocks[i].active),
        [true, true, false, false]
    );
    for block in &blocks[..2] {
        assert_eq!(
            (block.session_until, block.window_end),
            (T + 5400.0, blocks[0].window_end)
        );
    }
    assert!(blocks[1].undo_grace_until > T);
}

#[test]
fn a_locked_block_keeps_its_page_and_the_general_one() {
    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::Random, block_message: "Initial message",
        redirect_url: "https://tasks.example.com",
    ));
    d.ok(Request::start(ID, 30), T);
    d.refuse(
        d.edit(|c| c.block_message = "Changed".into()),
        T + 1.0,
        Locked,
    );
    d.refuse(
        d.edit(|c| c.redirect_url = "https://other.example.com".into()),
        T + 2.0,
        Locked,
    );
    let page = make!(
        Settings, block_message: "Global focus", block_quotes: ["One step at a time"],
        redirect_url: "https://notes.example.com",
    );
    d.refuse(Request::set_settings(page), T + 3.0, Locked);
}

#[test]
fn a_block_is_committed_minutes_before_its_window() {
    let (outside, boundary, inside) = (START - 301.0, START - 300.0, START - 60.0);
    let end = START + 3600.0;
    for lock in [LockKind::Strict, LockKind::Hardcore] {
        let mut d = one(weekly(lock));
        let block = d.block(outside);
        assert!(!block.commitment_locked && !block.settings_locked && !block.locked);
        for allowed in [Request::skip_next(ID), Request::pause(ID, end)] {
            d.ok(allowed, outside);
            d.ok(Request::resume(ID), outside);
        }

        // It can't be changed but doesn't block yet.
        let plan = d.step(boundary);
        let block = d.block(boundary);
        assert!(block.commitment_locked && block.settings_locked && block.locked);
        assert!(!block.active && !block.enforcing && !block.session_locked && !block.protected);
        assert!(plan.hardcore_until == 0.0 && !plan.block_tunnels && plan.domains.is_empty());
        assert_eq!(warning_events(&d).len(), 1);

        d.refuse(Request::pause(ID, end), boundary, Locked);
        for refused in [
            Request::skip_next(ID),
            Request::delete(ID),
            d.edit(|c| c.schedule_enabled = false),
            Request::challenge(ID, InSettings),
        ] {
            d.refuse(refused, inside, Locked);
        }
        d.ok(
            d.edit(|c| c.websites.push("news.ycombinator.com".into())),
            inside,
        );
    }

    // The time follows the longest warning but is at least five minutes.
    let mut d = one(weekly(LockKind::Strict));
    for (warnings, seconds) in [(vec![15, 5], 900.0), (vec![], 300.0), (vec![2], 300.0)] {
        d.p.settings.warning_minutes = warnings;
        assert!(!d.block(START - seconds - 1.0).commitment_locked);
        assert!(d.block(START - seconds).commitment_locked);
    }
    d.p.settings.warning_minutes = vec![15, 5];
    d.step(START - 900.0);
    assert_eq!(warning_events(&d).len(), 1);
    d.refuse(Request::skip_next(ID), START - 900.0, Locked);

    let mut d = one(weekly(LockKind::None));
    assert!(!d.block(inside).commitment_locked);
    d.ok(Request::skip_next(ID), inside);
}

#[test]
fn a_block_is_committed_in_any_time_zone() {
    // The second one starts two hours after the change to summer time.
    let mut zones = vec![(fixed_zone(5 * 3600 + 1800), START)];
    zones.extend(
        TimeZone::get("America/New_York")
            .ok()
            .map(|zone| (zone, 1_772_956_800.0)),
    );
    for (zone, start) in zones {
        let minute = minute_of_week_in(start, &zone) as u32;
        let mut d = one(make!(
            BlockConfig, ..weekly(LockKind::Strict), schedule: [[minute, minute + 60]],
        ));
        d.zone = Some(zone);
        assert!(!d.block(start - 301.0).commitment_locked);
        assert!(d.block(start - 300.0).commitment_locked);
        let answer = d.in_zone(Request::skip_next(ID), start - 300.0);
        assert_eq!(answer.error_code, Some(Locked));
    }
}

type Unlock = Box<dyn Fn(&mut Daemon, f64) -> f64>;

/// Blocks with each lock that can be opened, how to do that at a time, and
/// when it's done.
fn openable(config: &BlockConfig) -> Vec<(Daemon, Unlock)> {
    let with = |lock| one(make!(BlockConfig, ..config.clone(), lock: lock));
    let (d, password, _) = one_with_password(config.clone());
    vec![
        (
            with(LockKind::Random),
            Box::new(|d, now| d.type_text(InSettings, now)),
        ),
        (
            d,
            Box::new(move |d, now| {
                d.ok(Request::unlock(ID, &password, InSettings), now);
                now
            }),
        ),
        (
            with(LockKind::Cooldown),
            Box::new(|d, now| {
                let until = d.ok(Request::cooldown(ID), now).as_f64().unwrap();
                // The countdown goes on although the block isn't active yet.
                d.tick(now + 60.0, 60.0, 60.0);
                assert_eq!(d.rt().cooldown_unlock_at, until);
                d.ok(Request::unlock(ID, "", InSettings), until + 1.0);
                until + 1.0
            }),
        ),
    ]
}

#[test]
fn a_committed_block_can_be_unlocked() {
    let now = START - 600.0;
    for (mut d, unlock) in openable(&weekly(LockKind::None)) {
        d.p.settings.warning_minutes = vec![15, 5];
        for change in [Request::skip_next(ID), Request::pause(ID, START + 3600.0)] {
            d.refuse(change, now, Locked);
        }
        let unlocked = unlock(&mut d, now);
        assert!(unlocked < START && !d.block(unlocked).commitment_locked);
        d.ok(Request::skip_next(ID), unlocked);
    }
    let mut d = one(weekly(LockKind::Restart));
    d.refuse(Request::skip_next(ID), START - 180.0, Locked);
    d.refuse(Request::challenge(ID, InSettings), START - 180.0, Locked);
}

#[test]
fn planned_sessions() {
    let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::None));
    let longest = MAX_SESSION_MINUTES as f64 * 60.0;
    for [from, to] in [[-60.0, 3600.0], [600.0, 630.0], [600.0, 660.0 + longest]] {
        d.refuse(Request::schedule(ID, T + from, T + to), T, ());
    }
    one(BlockConfig::default()).refuse(Request::schedule(ID, T + 600.0, T + 4200.0), T, ());
    let mut hardcore = one(make!(BlockConfig, ..sites(), lock: LockKind::Hardcore));
    hardcore.refuse(
        Request::schedule(ID, T + 3600.0, T + 3600.0 + 8.0 * DAY),
        T,
        (),
    );

    // Overlapping ones become one.
    let session = [T + 600.0, T + 5400.0];
    d.ok(Request::schedule(ID, session[0], T + 3600.0), T);
    d.ok(Request::schedule(ID, T + 2400.0, session[1]), T);
    assert_eq!(d.cfg().one_off_sessions, [session]);
    assert_eq!(d.block(T).upcoming_sessions, [session]);

    assert!(d.step(session[0] - 10.0).domains.is_empty());
    assert!(
        d.tick(session[0] + 10.0, 20.0, 20.0)
            .domains
            .contains("reddit.com")
    );
    assert!(d.block(session[0] + 10.0).active);

    // It's gone afterwards, in a backup even before the next tick.
    let after = session[1] + 5.0;
    let backup = d.ok(
        Request::ExportConfig {
            include_stats: false,
        },
        after,
    );
    let backup: ExportBundle = serde_json::from_value(backup).unwrap();
    assert!(backup.blocks[0].config.one_off_sessions.is_empty());
    let passed = after - session[0] - 10.0;
    assert!(d.tick(after, passed, passed).domains.is_empty());
    assert!(d.cfg().one_off_sessions.is_empty());
}

#[test]
fn planned_sessions_move_with_the_clock() {
    let [start, end] = [T + 600.0, T + 4200.0];
    let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::None));
    d.p.settings.warning_minutes = vec![5];
    d.ok(Request::schedule(ID, start, end), T);
    d.step(start - 300.0);
    assert_eq!(warning_events(&d).len(), 1);
    // The clock moves by an hour within a second, which doesn't skip it.
    d.tick(start + 3301.0, 3601.0, 1.0);
    let moved = d.cfg().one_off_sessions[0];
    assert!((moved[0] - start - 3600.0).abs() < 1.0 && (moved[1] - end - 3600.0).abs() < 1.0);
    d.ok(Request::cancel_scheduled(ID, moved[0]), start + 3302.0);
    assert!(d.cfg().one_off_sessions.is_empty());

    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + DAY,
    ));
    d.ok(Request::schedule(ID, start, end), T);
    d.refuse(Request::cancel_scheduled(ID, start), T + 1.0, Locked);
}

#[test]
fn a_block_is_committed_minutes_before_a_planned_session() {
    let [start, end] = [T + 600.0, T + 4200.0];
    let (outside, boundary, inside, active) =
        (start - 301.0, start - 300.0, start - 60.0, start + 10.0);
    let cfg = make!(BlockConfig, ..sites(), cooldown_minutes: 5, random_length: 24);
    let blocks = [
        LockKind::Strict,
        LockKind::Hardcore,
        LockKind::Cooldown,
        LockKind::Restart,
        LockKind::Random,
    ]
    .map(|lock| one(make!(BlockConfig, ..cfg.clone(), lock: lock)));
    for mut d in blocks.into_iter().chain([one_with_password(cfg).0]) {
        let lock = d.cfg().lock;
        d.ok(Request::schedule(ID, start, end), T);
        let block = d.block(outside);
        assert!(
            !block.commitment_locked && !block.settings_locked && !block.locked,
            "{lock:?}"
        );
        d.ok(Request::cancel_scheduled(ID, start), outside);
        assert!(d.cfg().one_off_sessions.is_empty());

        d.ok(Request::schedule(ID, start, end), outside);
        let block = d.block(boundary);
        assert!(
            block.commitment_locked && block.settings_locked && block.locked,
            "{lock:?}"
        );
        assert!(!block.active && !block.enforcing, "{lock:?}");
        d.refuse(Request::cancel_scheduled(ID, start), inside, Locked);
        d.refuse(Request::delete(ID), inside, Locked);
        d.refuse(d.edit(|c| c.one_off_sessions.clear()), inside, Locked);

        let block = d.block(active);
        assert!(
            !block.commitment_locked && block.active && block.settings_locked,
            "{lock:?}"
        );
        d.refuse(Request::cancel_scheduled(ID, start), active, Locked);
    }
}

#[test]
fn a_planned_session_can_be_canceled() {
    let [start, end] = [T + 900.0, T + 4500.0];
    let now = start - 600.0;
    let config = make!(BlockConfig, ..sites(), random_length: 24, cooldown_minutes: 5);
    for (mut d, unlock) in openable(&config) {
        d.p.settings.warning_minutes = vec![15, 5];
        d.ok(Request::schedule(ID, start, end), T);
        d.refuse(Request::cancel_scheduled(ID, start), now, Locked);
        let unlocked = unlock(&mut d, now);
        assert!(!d.block(unlocked).commitment_locked);
        d.ok(Request::cancel_scheduled(ID, start), unlocked);
    }
    let mut d = one(make!(BlockConfig, ..config, lock: LockKind::None));
    d.ok(Request::schedule(ID, start, end), T);
    assert!(!d.block(start - 180.0).commitment_locked);
    d.ok(Request::cancel_scheduled(ID, start), start - 180.0);

    // While the block is on, it needs a wait, which wrong requests don't start.
    let [start, end] = [T + 7200.0, T + 10_800.0];
    let mut d = running(sites());
    d.ok(Request::schedule(ID, start, end), T);
    d.refuse(
        Request::cancel_scheduled(ID, f64::NAN),
        T + 1.0,
        InvalidInput,
    );
    d.refuse(
        Request::cancel_scheduled(ID, start + 999.0),
        T + 1.0,
        NotFound,
    );
    assert_eq!(waiting(&d, T + 1.0), None);
    d.refuse(Request::cancel_scheduled(ID, start), T + 2.0, Cooldown);
    let wait = Some((ExitCooldownAction::SchedulePause, T + 2.0 + WAIT));
    assert_eq!(waiting(&d, T + 2.0), wait);
    d.refuse(Request::cancel_scheduled(ID, start), T + 10.0, Cooldown);
    assert_eq!(d.cfg().one_off_sessions.len(), 1);
    d.ok(Request::cancel_scheduled(ID, start), T + 3.0 + WAIT);
    assert!(d.cfg().one_off_sessions.is_empty() && d.rt().exit_cooldowns.is_empty());

    // With an unlocked lock there is no wait.
    let (mut d, password, _) = one_with_password(sites());
    d.ok(Request::start(ID, 30), T);
    d.ok(Request::schedule(ID, start, end), T);
    d.refuse(Request::cancel_scheduled(ID, start), T + 1.0, Locked);
    d.ok(Request::unlock(ID, password, InSettings), T + 2.0);
    d.ok(Request::cancel_scheduled(ID, start), T + 3.0);
    assert!(d.cfg().one_off_sessions.is_empty() && d.rt().exit_cooldowns.is_empty());
}

#[test]
fn changing_a_block_resets_what_belongs_to_the_old_settings() {
    // A new password forgets wrong guesses.
    let (mut d, _, wrong) = one_with_password(sites());
    let old_hash = d.p.blocks[0].password_hash.clone();
    d.p.guesses.insert(ID.into(), (2, T + 60.0));
    d.runtime_dirty = false;
    let password = Some(format!("{wrong}-next-2026"));
    let config = d.cfg().clone();
    d.ok(
        Request::UpdateBlock {
            id: ID.into(),
            config,
            password,
        },
        T + 1.0,
    );
    let hash = &d.p.blocks[0].password_hash;
    assert!(!hash.is_empty() && *hash != old_hash);
    assert!(d.p.guesses.is_empty() && d.runtime_dirty);

    // Only a new date starts the protection until a restart anew.
    let add_site = |c: &mut BlockConfig| c.websites.push("x.com".into());
    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::Restart, protect_until: T + DAY,
    ));
    d.rt().protect_boot_id = "boot-old".into();
    d.runtime_dirty = false;
    d.ok(d.edit(add_site), T + 5.0);
    assert!(d.rt().protect_boot_id == "boot-old" && !d.runtime_dirty);
    d.ok(d.edit(|c| c.protect_until = T + 2.0 * DAY), T + 10.0);
    assert!(d.rt().protect_boot_id == "boot-1" && d.runtime_dirty);

    // Only another rhythm starts the breaks anew.
    let mut d = running(make!(BlockConfig, ..sites(), break_every: 25, break_length: 5));
    assert_eq!(d.rt().cycle_start, T);
    d.runtime_dirty = false;
    d.ok(d.edit(add_site), T + 120.0);
    assert!(d.rt().cycle_start == T && !d.runtime_dirty);
    d.ok(d.edit(|c| c.break_every = 30), T + 180.0);
    assert!(d.rt().cycle_start == T + 180.0 && d.runtime_dirty);

    // Another lock forgets texts and countdowns.
    let strict = |c: &mut BlockConfig| c.lock = LockKind::Strict;
    let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 20));
    d.ok(Request::start(ID, 10), T);
    d.ok(Request::challenge(ID, UnlockScope::Session), T + 61.0);
    d.random_backoff.insert(ID.into(), (1, T + 91.0));
    d.ok(d.edit(strict), T + 700.0);
    assert!(d.challenges.is_empty() && d.random_backoff.is_empty());
    assert!(d.challenge_requests.is_empty());

    let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.rt().cooldown_unlock_at = T + 300.0;
    d.announced_cooldowns.insert(ID.into(), (T + 300.0) as i64);
    d.runtime_dirty = false;
    d.ok(d.edit(strict), T + 700.0);
    assert!(d.announced_cooldowns.is_empty());
    assert!(d.rt().cooldown_unlock_at == 0.0 && d.runtime_dirty);
}

#[test]
fn commitment_error_messages_match_lock_kind() {
    let start = T + 120.0;
    let at = format_time(start);
    let when = if at.is_empty() {
        "in 2 minutes".into()
    } else {
        format!("at {at} (in 2 minutes)")
    };
    let committed = format!("“Focus” starts {when} and is committed");
    let ends = "Wait until the scheduled window ends.";
    let unlock = "Unlock its settings first.";
    for (lock, paused, weaker) in [
        (LockKind::Strict, ", so it can't be paused.", ends),
        (LockKind::Hardcore, ", so it can't be paused.", ends),
        (
            LockKind::Restart,
            " until you restart your computer.",
            "It unlocks after you restart your computer.",
        ),
        (LockKind::Random, ". Unlock its settings first.", unlock),
    ] {
        let cfg = make!(BlockConfig, name: "Focus", lock: lock);
        let error = commitment_locked_error(&cfg, "paused", start, T);
        assert_eq!(
            (error.code, error.message),
            (Locked, format!("{committed}{paused}"))
        );
        let error = commitment_weakening_error(&cfg, &["disable the schedule"], start, T);
        let message = format!("{committed}, so you can't disable the schedule. {weaker}");
        assert_eq!((error.code, error.message), (Locked, message));
    }
}

#[test]
fn warnings_cannot_get_shorter_while_they_commit_a_block() {
    let warn = |minutes: &[u32]| {
        let minutes = minutes.to_vec();
        move |s: &mut Settings| s.warning_minutes = minutes
    };
    let mut d = one(weekly(LockKind::Strict));
    let inside = START - 1800.0;
    d.p.settings.warning_minutes = vec![60, 15];
    assert!(d.block(inside).commitment_locked);
    d.refuse(d.set(warn(&[])), inside, Locked);
    d.refuse(d.set(warn(&[15])), inside, Locked);
    for mode in [ImportMode::Merge, ImportMode::Replace] {
        let settings = make!(Settings, ..d.p.settings.clone(), warning_minutes: vec![]);
        let format_version = EXPORT_FORMAT_VERSION;
        let backup = ExportBundle {
            format_version,
            settings,
            ..Default::default()
        };
        d.refuse(Request::import(backup, mode, false), inside, Locked);
    }
    assert_eq!(d.p.settings.warning_minutes, [60, 15]);
    // As long as the time stays the same or gets longer, it's fine: at least
    // five minutes always count.
    for (before, after, minutes_left) in [
        (vec![60, 15], vec![60], 30.0),
        (vec![15], vec![30], 10.0),
        (vec![5, 1], vec![], 2.0),
    ] {
        let now = START - minutes_left * 60.0;
        d.p.settings.warning_minutes = before;
        assert!(d.block(now).commitment_locked);
        d.ok(d.set(warn(&after)), now);
        assert_eq!(d.p.settings.warning_minutes, after);
    }
    let outside = START - 61.0 * 60.0;
    d.p.settings.warning_minutes = vec![60];
    assert!(!d.block(outside).commitment_locked);
    d.ok(d.set(warn(&[])), outside);

    // The same for planned sessions, until the block is unlocked.
    let start = |lock| {
        let mut d = one(make!(BlockConfig, ..sites(), lock: lock, random_length: 24));
        d.p.settings.warning_minutes = vec![60];
        d.ok(Request::schedule(ID, T + 1800.0, T + 5400.0), T);
        d
    };
    let mut d = start(LockKind::None);
    d.ok(d.set(warn(&[])), T);
    let mut d = start(LockKind::Random);
    assert!(d.block(T).commitment_locked);
    d.refuse(d.set(warn(&[])), T, Locked);
    let typed = d.type_text(InSettings, T);
    assert!(!d.block(typed).commitment_locked);
    d.ok(d.set(warn(&[])), typed);
    assert!(d.p.settings.warning_minutes.is_empty());
}

#[test]
fn settings_for_metering_and_the_block_page_are_guarded() {
    let base = make!(
        Settings, idle_timeout_minutes: 0, foreground_app_metering: false,
        block_message: "Stay focused", block_quotes: ["Deep work"],
        redirect_url: "https://tasks.example.com",
    );
    let changes: [fn(&mut Settings); 5] = [
        |s| s.idle_timeout_minutes = 5,
        |s| s.foreground_app_metering = true,
        |s| s.block_message = "Different message".into(),
        |s| s.block_quotes = vec!["Other quote".into()],
        |s| s.redirect_url = "https://other.example.com".into(),
    ];
    let refused = |d: &mut Daemon, now: f64| {
        d.p.settings = base.clone();
        for change in changes {
            d.refuse(d.set(change), now, Locked);
        }
    };

    let locked = make!(BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + DAY);
    refused(&mut one(locked), T);
    refused(&mut running(sites()), T + 1.0);

    // A limited time that is partly used up.
    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::None, usage_limit_enabled: true,
        usage_limit_minutes: 30,
    ));
    let zone = d.effective_zone();
    let today = deepwork_core::model::today_key_in(T, &zone);
    d.rt().usage_used.insert(today, 60.0);
    assert!(!d.p.blocks[0].in_window(T) && d.p.blocks[0].usage_metering_protected_in(T, &zone));
    refused(&mut d, T);
    // Counting more is fine.
    (
        d.p.settings.idle_timeout_minutes,
        d.p.settings.foreground_app_metering,
    ) = (10, true);
    d.refuse(d.set(|s| s.idle_timeout_minutes = 3), T, Locked);
    d.ok(d.set(|s| s.idle_timeout_minutes = 20), T);
    d.ok(
        d.set(|s| (s.idle_timeout_minutes, s.foreground_app_metering) = (0, false)),
        T,
    );

    let mut d = Daemon::fresh();
    d.ok(Request::Freeze { minutes: 10 }, T);
    refused(&mut d, T + 1.0);

    let mut d = Daemon::booted("boot-1", make!(Persisted, settings: base.clone()));
    for change in changes {
        d.ok(d.set(change), T);
        d.p.settings = base.clone();
    }
}

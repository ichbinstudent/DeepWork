use super::*;

#[test]
fn protection_date_follows_the_lock_type() {
    let protect = |lock| make!(BlockConfig, ..sites(), lock: lock, protect_until: T + 7.0 * DAY);
    let off = |d: &Daemon| {
        let mut c = (*d.p.blocks[0].config).clone();
        c.protect_until = 0.0;
        c
    };

    // A date needs a lock.
    let mut d = Daemon::fresh();
    d.refuse(Request::create(protect(LockKind::None)), T, ());

    // Random text: protected even while off, until the text is typed.
    let (mut d, id) = daemon(protect(LockKind::Random));
    assert!(d.block(T).locked && d.block(T).protected);
    let upd = |c: BlockConfig| Request::update(&id, c);
    assert!(!d.handle(upd(off(&d)), T).ok);
    assert!(!d.handle(Request::delete(&id), T).ok);
    let text = d.id(Request::challenge(&id, UnlockScope::Settings), T);
    d.ok(Request::unlock(&id, text, UnlockScope::Settings), T + 10.0);
    d.step(T + 11.0); // the unlock survives a tick outside any window
    d.ok(upd(off(&d)), T + 12.0);

    // Unlocking without changing anything: protection comes back.
    let (mut d, id) = daemon(protect(LockKind::Random));
    let text = d.id(Request::challenge(&id, UnlockScope::Settings), T);
    d.ok(Request::unlock(&id, text, UnlockScope::Settings), T + 10.0);
    assert!(!d.block(T + 60.0).locked);
    d.step(T + 16.0 * 60.0);
    assert!(d.block(T + 16.0 * 60.0).locked);

    // Password.
    let (password, wrong) = test_password();
    let (mut d, id) = daemon_with(protect(LockKind::Password), Some(&password));
    assert!(
        !d.handle(Request::unlock(&id, wrong, UnlockScope::Settings), T)
            .ok
    );
    d.ok(Request::unlock(&id, password, UnlockScope::Settings), T);
    assert!(!d.block(T + 1.0).locked);

    // Strict: no way out until the date.
    let (mut d, id) = daemon(protect(LockKind::Strict));
    let r = d.handle(Request::challenge(&id, UnlockScope::Settings), T);
    assert!(!r.ok && r.error.unwrap().contains("protected until"));
    assert!(d.block(T + 7.0 * DAY - 1.0).locked);
    assert!(!d.block(T + 7.0 * DAY + 1.0).locked);

    // Until restart: lifts after a reboot.
    let (d, _) = daemon(protect(LockKind::Restart));
    assert!(d.block(T).locked);
    let json = serde_json::to_string(&d.p).unwrap();
    let d2 = Daemon::booted("boot-2", serde_json::from_str(&json).unwrap());
    assert!(!d2.block(T).locked);
}

#[test]
fn settings_follow_the_lock_type() {
    let on = make!(Settings, block_doh: true, https_filter: true);
    let off = make!(Settings, block_doh: false, https_filter: false);
    let set =
        |d: &mut Daemon, s: &Settings, t: f64| d.handle(Request::set_settings(s.clone()), t).ok;

    // No lock: protections cannot be weakened while actively enforcing,
    // and can be changed again once the block is stopped.
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::None));
    set(&mut d, &on, T);
    d.handle(Request::start(&id, 30), T);
    d.refuse(
        Request::set_settings(off.clone()),
        T + 1.0,
        ErrorCode::Locked,
    );
    d.refuse(Request::stop(&id), T + 2.0, ErrorCode::Cooldown);
    d.ok(Request::stop(id), T + 2.0 + EXIT_COOLDOWN_SECONDS);
    assert!(set(&mut d, &off, T + 3.0 + EXIT_COOLDOWN_SECONDS));

    // Random text: locked until unlocked; still protected while enforcing, then free once stopped.
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 8));
    set(&mut d, &on, T);
    d.handle(Request::start(&id, 30), T);
    assert!(!set(&mut d, &off, T + 1.0));
    assert!(
        set(&mut d, &on, T + 1.0),
        "turning things on is always allowed"
    );
    let text = d.id(Request::challenge(&id, UnlockScope::Session), T + 2.0);
    d.ok(Request::unlock(&id, text, UnlockScope::Session), T + 10.0);
    assert!(
        !set(&mut d, &off, T + 11.0),
        "still enforcing even after unlock"
    );
    d.ok(Request::stop(id), T + 12.0);
    assert!(set(&mut d, &off, T + 13.0));

    // Strict: locked until the block is over.
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::Strict));
    set(&mut d, &on, T);
    d.handle(Request::start(id, 30), T);
    assert!(!set(&mut d, &off, T + 60.0));
    d.step(T + 1801.0);
    assert!(set(&mut d, &off, T + 1801.0));
}

#[test]
fn locked_schedule_can_only_change_when_off() {
    let cfg = make!(
        BlockConfig, ..sites(), schedule: window_around_t(), schedule_enabled: true,
        lock: LockKind::Strict,
    );
    let (mut d, id) = daemon(cfg);
    d.step(T);
    let mut off = (*d.p.blocks[0].config).clone();
    off.schedule_enabled = false;
    let upd = |off: &BlockConfig| Request::update(&id, off.clone());
    // during the window: no turning off, stopping or deleting
    assert!(!d.handle(upd(&off), T).ok);
    assert!(!d.handle(Request::stop(&id), T).ok);
    assert!(!d.handle(Request::delete(&id), T).ok);
    let mut shorter = (*d.p.blocks[0].config).clone();
    shorter.schedule[0][1] -= 30;
    assert!(!d.handle(upd(&shorter), T).ok);
    // after the window: anything goes
    let after = T + 3601.0;
    d.tick(after, 3601.0, 3601.0);
    d.ok(upd(&off), after);
    assert!(!d.p.blocks[0].config.schedule_enabled);
}

#[test]
fn empty_block_cannot_start() {
    let (mut d, id) = daemon(BlockConfig::default());
    assert!(!d.handle(Request::start(id, 30), T).ok);
}

#[test]
fn unsupported_features_are_refused() {
    let caps = make!(Capabilities, os: "Plan 9", websites: true);
    let mut d = Daemon::new(Persisted::default(), "b".into(), caps);
    let create = |d: &mut Daemon, cfg| d.handle(Request::create(cfg), T);
    let r = create(
        &mut d,
        make!(BlockConfig, ..sites(), lock: LockKind::Hardcore),
    );
    assert_eq!(
        r.error.as_deref(),
        Some("The “Hardcore” lock isn't available on Plan 9 yet")
    );
    assert!(
        !create(
            &mut d,
            make!(BlockConfig, ..sites(), lock: LockKind::Restart)
        )
        .ok
    );
    assert!(!create(&mut d, make!(BlockConfig, ..sites(), apps: ["steam"])).ok);
    assert!(
        create(
            &mut d,
            make!(BlockConfig, ..sites(), lock: LockKind::Strict)
        )
        .ok
    );
    assert!(!d.handle(Request::Freeze { minutes: 5 }, T).ok);
    assert_eq!(d.status(T).capabilities.os, "Plan 9");
}

#[test]
fn freeze_limits() {
    let mut d = Daemon::booted("b", Default::default());
    assert!(!d.handle(Request::Freeze { minutes: 0 }, T).ok);
    assert!(!d.handle(Request::Freeze { minutes: 13 * 60 }, T).ok);
    d.ok(Request::Freeze { minutes: 5 }, T);
    assert!(d.step(T + 1.0).frozen);
    assert!(!d.step(T + 301.0).frozen);
}

#[test]
fn stopping_scheduled_block_skips_window() {
    let cfg = make!(
        BlockConfig, ..sites(), schedule: [[0, deepwork_core::model::WEEK_MINUTES]],
        schedule_enabled: true, lock: LockKind::None,
    );
    let (mut d, id) = daemon(cfg);
    assert!(!d.step(T).domains.is_empty());
    d.refuse(Request::stop(&id), T, ErrorCode::Cooldown);
    d.ok(Request::stop(id), T + EXIT_COOLDOWN_SECONDS);
    assert!(d.step(T + EXIT_COOLDOWN_SECONDS + 1.0).domains.is_empty());
    assert!(
        !d.step(T + EXIT_COOLDOWN_SECONDS + DAY + 1.0)
            .domains
            .is_empty()
    );
}

#[test]
fn allow_only_blocks() {
    const ALLOWED: &str = if cfg!(target_os = "linux") {
        "/usr/bin/project-meta"
    } else {
        "project-meta"
    };
    let cfg = make!(
        BlockConfig, name: "Heptabase only", apps: vec![ALLOWED.into()], app_mode: AppMode::Allow,
    );
    let (mut d, id) = daemon(cfg.clone());
    d.ok(Request::start(id, 10), T);
    let plan = d.step(T + 1.0);
    assert!(plan.apps.block.is_empty());
    assert_eq!(
        plan.apps.allow_only,
        vec![(vec![ALLOWED.to_string()], "Heptabase only".to_string())]
    );

    // Where apps can't be told apart from the rest, it's refused.
    let mut caps = Capabilities::all("test");
    caps.app_allowlist = false;
    let mut d = Daemon::new(Persisted::default(), "boot-1".into(), caps);
    d.refuse(Request::create(cfg.clone()), T, "isn't available");

    // Locked allow-only block refuses adding apps with an accurate hint.
    let mut locked_cfg = cfg;
    locked_cfg.lock = LockKind::Strict;
    let (mut d, id) = daemon(locked_cfg.clone());
    d.ok(Request::start(&id, 10), T);
    let mut more = locked_cfg;
    more.apps.push(
        if cfg!(target_os = "linux") {
            "/usr/bin/firefox"
        } else {
            "firefox"
        }
        .into(),
    );
    let r = d.handle(Request::update(id, more), T + STRICT_UNDO_GRACE + 1.0);
    assert!(!r.ok);
    let err = r.error.unwrap();
    assert!(err.contains("allow more applications"), "{err}");
    assert!(err.contains("remove allowed apps"), "{err}");
}

#[test]
fn global_website_cap_rejects_oversized_create_and_update() {
    let make_sites = |prefix: &str, n: usize| -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i}.example")).collect()
    };
    let mut d = Daemon::fresh();

    d.ok(
        Request::create(make!(BlockConfig, name: "B1", websites: make_sites("a", 20_000))),
        T,
    );

    d.ok(
        Request::create(make!(BlockConfig, name: "B2", websites: make_sites("b", 20_000))),
        T,
    );

    let remaining = MAX_TOTAL_WEBSITES - 40_000;
    d.refuse(
        Request::create(make!(BlockConfig, name: "B3", websites: make_sites("c", remaining + 1))),
        T,
        (ErrorCode::InvalidInput, &*MAX_TOTAL_WEBSITES.to_string()),
    );

    let exact = d.ok(
        Request::create(make!(BlockConfig, name: "B3", websites: make_sites("c", remaining))),
        T,
    );
    let b3_id = exact.as_str().unwrap().to_string();

    d.refuse(
        Request::update(
            &b3_id,
            make!(BlockConfig, name: "B3", websites: make_sites("c", remaining + 1)),
        ),
        T,
        ErrorCode::InvalidInput,
    );

    d.ok(
        Request::update(
            &b3_id,
            make!(BlockConfig, name: "B3 renamed", websites: make_sites("c", remaining)),
        ),
        T,
    );

    d.ok(
        Request::update(
            b3_id,
            make!(BlockConfig, name: "B3 smaller", websites: make_sites("c", remaining - 1)),
        ),
        T,
    );
}

#[test]
fn legacy_over_cap_state_loads_and_allows_non_increasing_updates() {
    let make_sites = |prefix: &str, n: usize| -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i}.example")).collect()
    };
    let blocks: Vec<Block> = ["a", "b", "c"]
        .into_iter()
        .map(|p| Block::new(make!(BlockConfig, name: p, websites: make_sites(p, 20_000))))
        .collect();
    let b0_id = blocks[0].id.clone();
    let persisted = make!(Persisted, blocks: blocks);
    let mut d = Daemon::booted("boot-1", persisted);
    assert_eq!(d.p.blocks.len(), 3);

    // Keeping the website count unchanged is allowed even when already over cap.
    d.ok(
        Request::update(
            &b0_id,
            make!(BlockConfig, name: "a-renamed", websites: make_sites("a", 20_000)),
        ),
        T,
    );

    // Reducing websites is allowed even if the new total still exceeds the cap.
    d.ok(
        Request::update(
            &b0_id,
            make!(BlockConfig, name: "a-reduced", websites: make_sites("a", 19_000)),
        ),
        T,
    );

    // Increasing websites while over cap is rejected.
    d.refuse(
        Request::update(
            b0_id,
            make!(BlockConfig, name: "a-increased", websites: make_sites("a", 19_001)),
        ),
        T,
        ErrorCode::InvalidInput,
    );

    // App-only block with no websites still works; adding websites does not.
    d.ok(
        Request::create(make!(BlockConfig, name: "Apps", apps: ["steam"])),
        T,
    );

    d.refuse(
        Request::create(make!(BlockConfig, name: "Extra", websites: ["extra.example"])),
        T,
        ErrorCode::InvalidInput,
    );
}

#[test]
fn freeze_blocks_mutations_and_allows_safe_requests() {
    let cfg = make!(BlockConfig, ..sites(), lock: LockKind::Random, allowance_minutes: 10);
    let (mut d, id) = daemon(cfg.clone());
    d.ok(Request::start(&id, 60), T);
    // Start a break before the freeze so we can verify EndBreak is still allowed during freeze.
    d.ok(Request::take_break(&id, 5), T + 1.0);

    // Freeze for 10 minutes.
    d.ok(Request::Freeze { minutes: 10 }, T + 2.0);

    let now = T + 3.0;
    // All mutating block commands must be rejected with ErrorCode::Locked during a freeze.
    d.refuse(
        Request::update(
            &id,
            make!(BlockConfig, ..cfg.clone(), websites: ["reddit.com", "x.com"]),
        ),
        now,
        ErrorCode::Locked,
    );

    d.refuse(Request::delete(&id), now, ErrorCode::Locked);

    let stop = d.handle(Request::stop(&id), now);
    assert!(!stop.ok);
    assert_eq!(stop.error_code, Some(ErrorCode::Locked));

    d.refuse(
        Request::challenge(&id, UnlockScope::Session),
        now,
        ErrorCode::Locked,
    );

    d.refuse(
        Request::unlock(&id, "anything", UnlockScope::Session),
        now,
        ErrorCode::Locked,
    );

    d.refuse(Request::cooldown(&id), now, (ErrorCode::Locked, "freeze"));

    // Safe / read-only / tightening requests continue to work during a freeze.
    d.ok(Request::Ping, now);
    d.ok(Request::status(), now);
    d.ok(Request::Events { since: 0 }, now);
    d.ok(
        Request::Stats {
            days: 7,
            start_date: None,
            end_date: None,
            block_id: None,
        },
        now,
    );
    d.ok(Request::end_break(&id), now);

    // TakeBreak must still be rejected while frozen (now that the block is no longer paused).
    d.refuse(Request::take_break(&id, 2), now + 1.0, ErrorCode::Locked);

    // CreateBlock, StartBlock, and extending Freeze remain allowed.
    let created = d.ok(
        Request::create(make!(BlockConfig, name: "Extra", websites: ["example.com"])),
        now + 1.0,
    );
    let extra_id = created.as_str().unwrap().to_string();
    d.ok(Request::start(&extra_id, 5), now + 1.0);
    d.ok(Request::Freeze { minutes: 15 }, now + 1.0);

    // Once the freeze expires, mutations succeed again.
    let after = now + 1.0 + 16.0 * 60.0;
    d.ok(Request::stop(&extra_id), after);
    d.ok(Request::delete(extra_id), after);
}

#[test]
fn unlocked_active_stop_and_delete_require_cooldown_and_can_be_canceled() {
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::None));
    d.ok(Request::start(&id, 30), T);

    // First StopBlock starts the 30-second cooldown and refuses immediate stop.
    d.refuse(Request::stop(&id), T + 5.0, ErrorCode::Cooldown);
    let expected_until = T + 5.0 + EXIT_COOLDOWN_SECONDS;
    assert_eq!(d.block(T + 5.0).exit_cooldown_until, expected_until);
    assert!(d.block(T + 5.0).active);

    // Retrying before expiry refuses without resetting the deadline.
    d.refuse(Request::stop(&id), T + 15.0, ErrorCode::Cooldown);
    assert_eq!(d.block(T + 15.0).exit_cooldown_until, expected_until);

    // Canceling clears the pending cooldown.
    d.ok(Request::cancel_exit(&id), T + 20.0);
    assert_eq!(d.block(T + 20.0).exit_cooldown_until, 0.0);

    // After canceling, stopping at the old deadline starts a fresh cooldown.
    d.refuse(
        Request::stop(&id),
        expected_until + 1.0,
        ErrorCode::Cooldown,
    );
    let new_until = expected_until + 1.0 + EXIT_COOLDOWN_SECONDS;
    assert_eq!(d.block(expected_until + 1.0).exit_cooldown_until, new_until);

    // Once the fresh cooldown expires, StopBlock succeeds.
    d.ok(Request::stop(&id), new_until);
    assert!(!d.block(new_until).active);
    assert_eq!(d.block(new_until).exit_cooldown_until, 0.0);

    // Restart and test DeleteBlock cooldown.
    let t2 = new_until + 10.0;
    d.ok(Request::start(&id, 30), t2);
    d.refuse(Request::delete(&id), t2 + 1.0, ErrorCode::Cooldown);
    assert_eq!(d.p.blocks.len(), 1);

    d.ok(Request::delete(&id), t2 + 1.0 + EXIT_COOLDOWN_SECONDS);
    assert!(d.p.blocks.is_empty());
}

#[test]
fn extend_exit_extends_ready_window_repeatedly_and_rejects_early_or_expired() {
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::None));
    d.ok(Request::start(&id, 120), T);

    // Calling ExtendExit before any cooldown starts is refused with Cooldown.
    d.refuse(Request::extend_exit(&id), T + 1.0, ErrorCode::Cooldown);
    assert_eq!(d.block(T + 1.0).exit_cooldown_until, 0.0);

    // Start the 30-second exit cooldown.
    d.refuse(Request::stop(&id), T + 5.0, ErrorCode::Cooldown);
    let expected_until = T + 5.0 + EXIT_COOLDOWN_SECONDS;

    // Calling ExtendExit while the 30-second cooldown is still running is refused
    // and does not bypass or alter the deadline.
    d.refuse(Request::extend_exit(&id), T + 15.0, ErrorCode::Cooldown);
    assert_eq!(d.block(T + 15.0).exit_cooldown_until, expected_until);

    // Once ready, ExtendExit can extend the grace window at least 10 times without
    // restarting the 30-second cooldown.
    let mut now = expected_until;
    for _ in 0..10 {
        now += EXIT_COOLDOWN_GRACE - 30.0;
        d.ok(Request::extend_exit(&id), now);
        assert_eq!(d.block(now).exit_cooldown_until, now);
    }

    // After the grace window expires past the last extension, ExtendExit is refused.
    let expired_at = now + EXIT_COOLDOWN_GRACE + 1.0;
    d.refuse(Request::extend_exit(&id), expired_at, ErrorCode::Cooldown);
    assert_eq!(d.block(expired_at).exit_cooldown_until, 0.0);

    // Starting a new cooldown, reaching ready, extending once, and then stopping succeeds.
    d.refuse(Request::stop(&id), expired_at + 1.0, ErrorCode::Cooldown);
    let ready_at = expired_at + 1.0 + EXIT_COOLDOWN_SECONDS;
    let ext_at = ready_at + EXIT_COOLDOWN_GRACE - 10.0;
    d.ok(Request::extend_exit(&id), ext_at);
    let stop_at = ext_at + EXIT_COOLDOWN_GRACE - 10.0;
    d.ok(Request::stop(id), stop_at);
    assert!(!d.block(stop_at).active);
}

#[test]
fn set_settings_refuses_weakening_while_unlocked_block_is_active_including_on_break() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::None, allowance_minutes: 15));
    let on = make!(Settings, block_doh: true, https_filter: true);
    let off_doh = make!(Settings, block_doh: false, https_filter: true);
    let off_https = make!(Settings, block_doh: true, https_filter: false);
    d.ok(Request::set_settings(on), T);
    d.ok(Request::start(&id, 30), T);

    // Both block_doh and https_filter cannot be weakened while actively enforcing.
    d.refuse(
        Request::set_settings(off_doh.clone()),
        T + 1.0,
        ErrorCode::Locked,
    );

    d.refuse(
        Request::set_settings(off_https.clone()),
        T + 1.0,
        ErrorCode::Locked,
    );

    // Taking a break on an active unlocked block requires its own 30-second cooldown.
    d.refuse(Request::take_break(&id, 5), T + 2.0, ErrorCode::Cooldown);
    assert_eq!(
        d.block(T + 2.0).exit_cooldown_action,
        Some(ExitCooldownAction::Break)
    );
    let break_ready = T + 2.0 + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::take_break(&id, 5), break_ready);
    assert!(d.block(break_ready + 1.0).on_break);
    assert!(!d.block(break_ready + 1.0).enforcing);
    assert!(d.block(break_ready + 1.0).active);

    // Global network protections stay locked while the block is in its active window, even on break.
    d.refuse(
        Request::set_settings(off_doh),
        break_ready + 1.0,
        ErrorCode::Locked,
    );

    d.refuse(
        Request::set_settings(off_https.clone()),
        break_ready + 1.0,
        ErrorCode::Locked,
    );

    // Once the block is stopped (no longer in its active window), weakening settings succeeds.
    let stop_arm = break_ready + 2.0;
    d.refuse(Request::stop(&id), stop_arm, ErrorCode::Cooldown);
    let stop_done = stop_arm + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::stop(id), stop_done);
    d.ok(Request::set_settings(off_https), stop_done + 1.0);
}

#[test]
fn unlocked_active_weakening_update_requires_cooldown_and_respects_grace_window() {
    let base = make!(
        BlockConfig, ..sites(), lock: LockKind::None,
        websites: ["reddit.com", "news.ycombinator.com"], allowance_minutes: 0,
    );
    let (mut d, id) = daemon(base.clone());
    d.ok(Request::start(&id, 30), T);

    // Strengthening edits (adding a website) succeed immediately with no cooldown.
    let mut stronger = base.clone();
    stronger.websites.push("youtube.com".into());
    d.ok(Request::update(&id, stronger.clone()), T + 1.0);
    assert_eq!(d.block(T + 1.0).exit_cooldown_until, 0.0);
    assert_eq!(d.block(T + 1.0).exit_cooldown_action, None);

    // Weakening edits (removing a website) require a 30-second Update cooldown.
    let mut weaker = stronger.clone();
    weaker.websites.retain(|w| w != "reddit.com");
    d.refuse(
        Request::update(&id, weaker.clone()),
        T + 5.0,
        ErrorCode::Cooldown,
    );
    let expected_until = T + 5.0 + EXIT_COOLDOWN_SECONDS;
    let st = d.status(T + 5.0);
    assert_eq!(st.blocks[0].exit_cooldown_until, expected_until);
    assert_eq!(
        st.blocks[0].exit_cooldown_action,
        Some(ExitCooldownAction::Update)
    );

    // Waiting past the 60-second grace window expires the cooldown; advance_blocks clears it.
    let expired_at = expected_until + EXIT_COOLDOWN_GRACE + 1.0;
    d.step(expired_at);
    assert_eq!(d.block(expired_at).exit_cooldown_until, 0.0);
    assert_eq!(d.block(expired_at).exit_cooldown_action, None);

    // Retrying after grace expiry starts a fresh 30-second cooldown.
    d.refuse(
        Request::update(&id, weaker.clone()),
        expired_at,
        ErrorCode::Cooldown,
    );
    let new_until = expired_at + EXIT_COOLDOWN_SECONDS;

    // Confirming within the 60-second grace window succeeds and applies the weakening edit.
    d.ok(Request::update(&id, weaker.clone()), new_until + 10.0);
    assert!(
        !d.p.blocks[0]
            .config
            .websites
            .contains(&"reddit.com".to_string())
    );
    assert_eq!(d.block(new_until + 10.0).exit_cooldown_until, 0.0);
}

#[test]
fn per_action_exit_cooldowns_are_isolated() {
    let base = make!(
        BlockConfig, ..sites(), lock: LockKind::None, websites: ["reddit.com", "youtube.com"],
        allowance_minutes: 10,
    );
    let (mut d, id) = daemon(base.clone());
    d.ok(Request::start(&id, 30), T);

    // Arm StopBlock at T + 1.0; it becomes ready at T + 31.0.
    d.refuse(Request::stop(&id), T + 1.0, ErrorCode::Cooldown);
    assert_eq!(
        d.block(T + 1.0).exit_cooldown_action,
        Some(ExitCooldownAction::Stop)
    );

    let stop_ready = T + 1.0 + EXIT_COOLDOWN_SECONDS;

    // Even though Stop is ready, Delete, weakening Update, and TakeBreak must each require their own cooldown.
    d.refuse(Request::delete(&id), stop_ready, ErrorCode::Cooldown);

    let mut weaker = base.clone();
    weaker.websites.retain(|w| w != "reddit.com");
    d.refuse(
        Request::update(&id, weaker),
        stop_ready + 1.0,
        ErrorCode::Cooldown,
    );

    d.refuse(
        Request::take_break(&id, 5),
        stop_ready + 2.0,
        ErrorCode::Cooldown,
    );
    assert_eq!(
        d.block(stop_ready + 2.0).exit_cooldown_action,
        Some(ExitCooldownAction::Break)
    );

    // StopBlock itself still succeeds within its own grace window.
    d.ok(Request::stop(&id), stop_ready + 3.0);
    assert!(!d.block(stop_ready + 3.0).active);
}

#[test]
fn legacy_block_runtime_with_exit_cooldown_until_deserializes() {
    let legacy_json = r#"{
        "format": 1,
        "blocks": [{
            "id": "legacy1",
            "config": {"name": "Legacy", "lock": "none"},
            "rt": {"exit_cooldown_until": 1800000100.0}
        }]
    }"#;
    let p: Persisted = serde_json::from_str(legacy_json).expect("legacy persisted state loads");
    assert_eq!(p.blocks.len(), 1);
    assert!(p.blocks[0].rt.exit_cooldowns.is_empty());
}

#[test]
fn strict_and_hardcore_undo_grace_window() {
    let (mut d, strict_id) =
        daemon(make!(BlockConfig, ..sites(), name: "StrictFocus", lock: LockKind::Strict));
    let hc_id = d.id(
        Request::create(make!(
            BlockConfig, name: "HardcoreFocus", lock: LockKind::Hardcore, apps: ["steam"],
        )),
        T,
    );

    // Start Strict block: blocking starts immediately, undo grace lasts 60s.
    d.ok(Request::start(&strict_id, 30), T);
    assert!(d.step(T + 10.0).domains.contains("reddit.com"));
    assert!(!d.block(T + 10.0).locked);
    assert_eq!(d.block(T + 10.0).undo_grace_until, T + STRICT_UNDO_GRACE);
    // Stopping within 60 seconds succeeds.
    d.ok(Request::stop(&strict_id), T + 30.0);
    assert!(d.step(T + 31.0).domains.is_empty());

    // Start again and let 60s grace expire: stopping after grace fails with Locked.
    d.ok(Request::start(&strict_id, 30), T + 100.0);
    let after = T + 100.0 + STRICT_UNDO_GRACE + 1.0;
    assert!(d.block(after).locked);
    assert_eq!(d.block(after).undo_grace_until, 0.0);
    let stop = d.handle(Request::stop(&strict_id), after);
    assert!(!stop.ok);
    assert_eq!(stop.error_code, Some(ErrorCode::Locked));

    // Extending an already-running strict block does NOT grant a new undo grace window.
    d.ok(Request::start(&strict_id, 60), after + 10.0);
    assert!(d.block(after + 11.0).locked);
    assert_eq!(d.block(after + 11.0).undo_grace_until, 0.0);

    // Hardcore block: admin revocation is deferred during 60s grace, stop succeeds inside grace,
    // and arms after 60s.
    d.ok(Request::start(&hc_id, 30), T + 500.0);
    let plan_grace = d.step(T + 530.0);
    assert_eq!(plan_grace.hardcore_until, 0.0);
    assert!(!plan_grace.block_tunnels);
    d.ok(Request::stop(&hc_id), T + 540.0);

    d.ok(Request::start(&hc_id, 30), T + 600.0);
    let hc_after = T + 600.0 + STRICT_UNDO_GRACE + 1.0;
    let plan_armed = d.step(hc_after);
    assert_eq!(plan_armed.hardcore_until, T + 600.0 + 30.0 * 60.0);
    assert!(plan_armed.block_tunnels);
    d.refuse(Request::stop(hc_id), hc_after, ErrorCode::Locked);
}

#[test]
fn undo_grace_caps_at_schedule_start_and_ends_on_schedule_or_usage_window() {
    let m = deepwork_core::model::minute_of_week(T) as u32;
    assert!(m + 65 <= WEEK_MINUTES);
    let schedule = vec![[m + 2, m + 62]];

    // 1. Strict block with protect_until: starting 10s before schedule caps grace at
    // schedule start, allows StopBlock before schedule without setting skip_until,
    // and keeps protect_until enforced throughout.
    let (mut d, strict_id) = daemon(make!(
        BlockConfig, ..sites(), name: "ScheduledStrict", lock: LockKind::Strict,
        schedule_enabled: true, schedule: schedule.clone(), protect_until: T + 7200.0,
    ));
    let sched_start = d
        .block(T)
        .next_sched_start
        .expect("upcoming scheduled window");
    let start_at = sched_start - 10.0;

    d.ok(Request::start(&strict_id, 30), start_at);
    let during_grace = d.block(start_at + 1.0).clone();
    assert!((during_grace.undo_grace_until - sched_start).abs() < 1e-6);
    assert!(!during_grace.session_locked);
    assert!(during_grace.settings_locked);
    assert!(during_grace.protected);

    // Stopping before the schedule starts cancels only the manual session and
    // does not write skip_until.
    d.ok(Request::stop(&strict_id), start_at + 5.0);
    assert_eq!(d.p.blocks[0].rt.skip_until, 0.0);
    let at_sched_after_undo = d.block(sched_start).clone();
    assert!(at_sched_after_undo.active);
    assert!(at_sched_after_undo.session_locked);
    assert!(at_sched_after_undo.settings_locked);

    // 2. Starting 10s before schedule and letting the schedule begin:
    // StopBlock fails with Locked once the schedule starts, protect_until stays
    // enforced, and tick clears any superseded undo_grace_until timer.
    let (mut d2, strict2_id) = daemon(make!(
        BlockConfig, ..sites(), name: "ScheduledStrict2", lock: LockKind::Strict,
        schedule_enabled: true, schedule: schedule.clone(), protect_until: T + 7200.0,
    ));
    d2.ok(Request::start(&strict2_id, 30), start_at);
    let at_sched = d2.block(sched_start).clone();
    assert_eq!(at_sched.undo_grace_until, 0.0);
    assert!(at_sched.session_locked);
    assert!(at_sched.settings_locked);
    assert!(at_sched.protected);
    d2.refuse(Request::stop(&strict2_id), sched_start, ErrorCode::Locked);
    assert_eq!(d2.p.blocks[0].rt.skip_until, 0.0);

    // Even if undo_grace_until were still in the future (e.g. after a clock jump),
    // tick must clear it and mark runtime_dirty once the schedule is active.
    d2.p.blocks[0].rt.undo_grace_until = sched_start + 30.0;
    d2.runtime_dirty = false;
    d2.step(sched_start + 1.0);
    assert_eq!(d2.p.blocks[0].rt.undo_grace_until, 0.0);
    assert!(d2.runtime_dirty);

    // 3. Hardcore block started 10s before schedule: admin revocation stays
    // deferred before schedule start and arms immediately on schedule start.
    let (mut d3, hc_id) = daemon(make!(
        BlockConfig, name: "ScheduledHardcore", lock: LockKind::Hardcore,
        schedule_enabled: true, schedule: schedule, apps: ["steam"],
    ));
    d3.ok(Request::start(&hc_id, 30), start_at);
    assert!((d3.block(start_at + 1.0).undo_grace_until - sched_start).abs() < 1e-6);
    let plan_before = d3.step(start_at + 5.0);
    assert_eq!(plan_before.hardcore_until, 0.0);
    assert!(!plan_before.block_tunnels);

    let plan_at_sched = d3.step(sched_start);
    assert!(plan_at_sched.hardcore_until > sched_start);
    assert!(plan_at_sched.block_tunnels);
    d3.refuse(Request::stop(hc_id), sched_start, ErrorCode::Locked);

    // 4. Clearing skip_until in StartBlock during an overlapping schedule or
    // exhausted daily usage window must not grant undo grace.
    let (mut d4, skipped_sched_id) = daemon(make!(
        BlockConfig, ..sites(), name: "SkippedSched", lock: LockKind::Strict,
        schedule_enabled: true, schedule: window_around_t(),
    ));
    d4.p.blocks[0].rt.skip_until = T + 300.0;
    d4.ok(Request::start(&skipped_sched_id, 30), T);
    assert_eq!(d4.p.blocks[0].rt.skip_until, 0.0);
    assert_eq!(d4.p.blocks[0].rt.undo_grace_until, 0.0);
    d4.refuse(Request::stop(skipped_sched_id), T + 1.0, ErrorCode::Locked);

    let (mut d5, usage_id) = daemon(make!(
        BlockConfig, ..sites(), name: "UsageStrict", lock: LockKind::Strict,
        usage_limit_enabled: true, usage_limit_minutes: 30,
    ));
    d5.p.blocks[0]
        .rt
        .usage_used
        .insert(today_key(T), 30.0 * 60.0);
    d5.p.blocks[0].rt.skip_until = T + 300.0;
    d5.ok(Request::start(&usage_id, 30), T);
    assert_eq!(d5.p.blocks[0].rt.skip_until, 0.0);
    assert_eq!(d5.p.blocks[0].rt.undo_grace_until, 0.0);
    d5.refuse(Request::stop(usage_id), T + 1.0, ErrorCode::Locked);
}

#[test]
fn undo_grace_caps_on_schedule_session_and_ends_on_one_off_window() {
    // 1. Strict block: scheduling a later one-off session leaves undo_grace_until
    // and runtime_dirty unchanged; scheduling a near-term one-off session caps
    // undo_grace_until and marks runtime_dirty.
    let (mut d, strict_id) =
        daemon(make!(BlockConfig, ..sites(), name: "OneOffStrict", lock: LockKind::Strict));
    d.ok(Request::start(&strict_id, 30), T);
    let initial_grace = T + STRICT_UNDO_GRACE;
    assert_eq!(d.p.blocks[0].rt.undo_grace_until, initial_grace);

    // One-off session starting after undo_grace_until leaves grace and runtime_dirty untouched.
    d.runtime_dirty = false;
    let far_start = initial_grace + 3600.0;
    let far_end = far_start + 1800.0;
    d.ok(Request::schedule(&strict_id, far_start, far_end), T + 5.0);
    assert_eq!(d.p.blocks[0].rt.undo_grace_until, initial_grace);
    assert!(!d.runtime_dirty);

    // Near-term one-off session starting before undo_grace_until caps grace and marks runtime_dirty.
    let near_start = T + 20.0;
    let near_end = near_start + 1800.0;
    d.ok(
        Request::schedule(&strict_id, near_start, near_end),
        T + 10.0,
    );
    assert_eq!(d.p.blocks[0].rt.undo_grace_until, near_start);
    assert!(d.runtime_dirty);

    let before_one_off = d.block(T + 15.0).clone();
    assert_eq!(before_one_off.undo_grace_until, near_start);
    assert!(!before_one_off.session_locked);
    assert!(before_one_off.commitment_locked);
    assert!(before_one_off.settings_locked);

    // At near_start, undo grace ends immediately, StopBlock is rejected with Locked,
    // and the active one-off session is preserved.
    let at_one_off = d.block(near_start).clone();
    assert_eq!(at_one_off.undo_grace_until, 0.0);
    assert!(at_one_off.session_locked);
    assert!(at_one_off.settings_locked);
    d.refuse(Request::stop(&strict_id), near_start, ErrorCode::Locked);
    assert!(
        d.p.blocks[0]
            .config
            .one_off_sessions
            .contains(&[near_start, near_end])
    );

    // Even if undo_grace_until were left past near_start (e.g. after a clock jump),
    // StopBlock still rejects and tick clears undo_grace_until and marks runtime_dirty.
    d.p.blocks[0].rt.undo_grace_until = near_start + 30.0;
    d.refuse(
        Request::stop(&strict_id),
        near_start + 1.0,
        ErrorCode::Locked,
    );
    assert!(
        d.p.blocks[0]
            .config
            .one_off_sessions
            .contains(&[near_start, near_end])
    );
    d.runtime_dirty = false;
    d.step(near_start + 1.0);
    assert_eq!(d.p.blocks[0].rt.undo_grace_until, 0.0);
    assert!(d.runtime_dirty);

    // 2. Hardcore block: scheduling a near-term one-off session during undo grace
    // keeps admin revocation deferred before one-off start and arms it immediately
    // at one-off start while rejecting StopBlock and preserving one_off_sessions.
    let (mut d2, hc_id) = daemon(
        make!(BlockConfig, name: "OneOffHardcore", lock: LockKind::Hardcore, apps: ["steam"]),
    );
    d2.ok(Request::start(&hc_id, 30), T);
    let hc_one_off_start = T + 20.0;
    let hc_one_off_end = hc_one_off_start + 2400.0;
    d2.ok(
        Request::schedule(&hc_id, hc_one_off_start, hc_one_off_end),
        T + 5.0,
    );
    assert_eq!(d2.p.blocks[0].rt.undo_grace_until, hc_one_off_start);
    let plan_before = d2.step(T + 10.0);
    assert_eq!(plan_before.hardcore_until, 0.0);
    assert!(!plan_before.block_tunnels);

    let plan_at_one_off = d2.step(hc_one_off_start);
    assert_eq!(plan_at_one_off.hardcore_until, hc_one_off_end);
    assert!(plan_at_one_off.block_tunnels);
    d2.refuse(Request::stop(hc_id), hc_one_off_start, ErrorCode::Locked);
    assert_eq!(
        d2.p.blocks[0].config.one_off_sessions,
        vec![[hc_one_off_start, hc_one_off_end]]
    );

    // 3. Starting manually during an already-active one-off session must not grant undo grace.
    let (mut d3, active_one_off_id) = daemon(make!(
        BlockConfig, ..sites(), name: "ActiveOneOffStrict", lock: LockKind::Strict,
        one_off_sessions: [[T - 60.0, T + 1800.0]],
    ));
    d3.ok(Request::start(&active_one_off_id, 30), T);
    assert_eq!(d3.p.blocks[0].rt.undo_grace_until, 0.0);
    d3.refuse(Request::stop(active_one_off_id), T + 1.0, ErrorCode::Locked);
    assert_eq!(
        d3.p.blocks[0].config.one_off_sessions,
        vec![[T - 60.0, T + 1800.0]]
    );

    // 4. Unlocked (LockKind::None) block can still stop and remove an active one-off session.
    let (mut d4, unlocked_id) = daemon(make!(
        BlockConfig, ..sites(), name: "UnlockedOneOff", lock: LockKind::None,
        one_off_sessions: [[T - 60.0, T + 1800.0]],
    ));
    d4.refuse(Request::stop(&unlocked_id), T, ErrorCode::Cooldown);
    d4.ok(Request::stop(unlocked_id), T + EXIT_COOLDOWN_SECONDS);
    assert!(d4.p.blocks[0].config.one_off_sessions.is_empty());
}

#[test]
fn daemon_rejects_protect_until_beyond_90_days() {
    let mut d = Daemon::fresh();
    d.refuse(
        Request::create(make!(
            BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + 91.0 * DAY,
        )),
        T,
        "90 days",
    );

    let ok = d.handle(
        Request::create(make!(
            BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + 90.0 * DAY,
        )),
        T,
    );
    assert!(ok.ok);
    let id = ok.data.as_str().unwrap().to_string();

    d.refuse(
        Request::update(
            id,
            make!(
                BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + 120.0 * DAY,
            ),
        ),
        T,
        "90 days",
    );
}

#[test]
fn website_allowlist_capability_is_enforced() {
    let mut caps = Capabilities::all("TestOS");
    caps.website_allowlist = false;
    let mut d = Daemon::new(Persisted::default(), "b1".into(), caps);
    d.refuse(
        Request::create(make!(
            BlockConfig, name: "AllowOnly", website_mode: WebsiteMode::Allow,
            websites: ["docs.rs"],
        )),
        T,
        ErrorCode::Unsupported,
    );
}

#[test]
fn weakening_active_unlocked_block_requires_exit_cooldown() {
    let cfg = make!(
        BlockConfig, name: "Focus", websites: ["example.com", "news.ycombinator.com"],
        apps: ["steam"], lists: ["social"], schedule: [[0, WEEK_MINUTES]], schedule_enabled: true,
        lock: LockKind::None,
    );
    let (mut d, id) = daemon(cfg);
    d.ok(Request::start(&id, 60), T);

    // Removing websites requires exit cooldown, does not mutate config before expiry,
    // does not reset the deadline on early retry, and respects CancelExit.
    let mut now = T + 5.0;
    let mut drop_site = (*d.p.blocks[0].config).clone();
    drop_site.websites.retain(|w| w != "example.com");
    d.refuse(
        Request::update(&id, drop_site.clone()),
        now,
        ErrorCode::Cooldown,
    );
    assert!(
        d.p.blocks[0]
            .config
            .websites
            .contains(&"example.com".to_string())
    );
    let expected_until = now + EXIT_COOLDOWN_SECONDS;
    assert_eq!(d.block(now).exit_cooldown_until, expected_until);

    d.refuse(
        Request::update(&id, drop_site.clone()),
        now + 10.0,
        ErrorCode::Cooldown,
    );
    assert_eq!(d.block(now + 10.0).exit_cooldown_until, expected_until);

    d.ok(Request::cancel_exit(&id), now + 15.0);
    assert_eq!(d.block(now + 15.0).exit_cooldown_until, 0.0);

    // Fresh attempt after cancel starts a new cooldown and succeeds after EXIT_COOLDOWN_SECONDS.
    now = expected_until + 1.0;
    d.refuse(
        Request::update(&id, drop_site.clone()),
        now,
        ErrorCode::Cooldown,
    );
    now += EXIT_COOLDOWN_SECONDS;
    d.ok(Request::update(&id, drop_site), now);
    assert!(
        !d.p.blocks[0]
            .config
            .websites
            .contains(&"example.com".to_string())
    );

    // Removing apps, filter lists, schedule coverage, or adding breaks/allowance
    // each require the exit cooldown before applying.
    let mut drop_app = (*d.p.blocks[0].config).clone();
    drop_app.apps.clear();
    let mut drop_list = drop_app.clone();
    drop_list.lists.clear();
    let mut drop_sched = drop_list.clone();
    drop_sched.schedule_enabled = false;
    let mut add_breaks = drop_sched.clone();
    add_breaks.break_every = 25;
    add_breaks.break_length = 5;
    let mut add_allowance = add_breaks.clone();
    add_allowance.allowance_minutes = 15;

    for next in [drop_app, drop_list, drop_sched, add_breaks, add_allowance] {
        now += 10.0;
        d.refuse(Request::update(&id, next.clone()), now, ErrorCode::Cooldown);

        now += EXIT_COOLDOWN_SECONDS;
        d.ok(Request::update(&id, next), now);
    }

    assert!(d.p.blocks[0].config.apps.is_empty());
    assert!(d.p.blocks[0].config.lists.is_empty());
    assert!(!d.p.blocks[0].config.schedule_enabled);
    assert_eq!(d.p.blocks[0].config.break_every, 25);
    assert_eq!(d.p.blocks[0].config.break_length, 5);
    assert_eq!(d.p.blocks[0].config.allowance_minutes, 15);
}

#[test]
fn strengthening_and_lock_upgrades_on_active_unlocked_block_skip_exit_cooldown() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Unlocked", websites: ["example.com"], apps: ["steam"],
        lock: LockKind::None,
    ));

    // Inactive unlocked block can be weakened immediately without cooldown.
    let mut inactive_weak = (*d.p.blocks[0].config).clone();
    inactive_weak.apps.clear();
    d.ok(Request::update(&id, inactive_weak), T);
    assert!(d.p.blocks[0].config.apps.is_empty());

    // Start the block.
    d.ok(Request::start(&id, 60), T + 1.0);

    // Cosmetic edits and adding websites/apps succeed immediately without cooldown.
    let mut stronger = (*d.p.blocks[0].config).clone();
    stronger.name = "Renamed".into();
    stronger.websites.push("reddit.com".into());
    stronger.apps.push("discord".into());
    d.ok(Request::update(&id, stronger), T + 2.0);
    assert_eq!(d.block(T + 2.0).exit_cooldown_until, 0.0);

    // Upgrading lock while also removing a website still requires exit cooldown.
    let mut mixed = (*d.p.blocks[0].config).clone();
    mixed.lock = LockKind::Hardcore;
    mixed.websites.retain(|w| w != "example.com");
    d.refuse(Request::update(&id, mixed), T + 3.0, ErrorCode::Cooldown);
    assert_eq!(d.p.blocks[0].config.lock, LockKind::None);

    // Pure lock upgrade from LockKind::None to LockKind::Hardcore succeeds immediately
    // and clears any pending unlocked exit cooldown.
    let mut hardcore = (*d.p.blocks[0].config).clone();
    hardcore.lock = LockKind::Hardcore;
    d.ok(Request::update(&id, hardcore), T + 4.0);
    assert_eq!(d.p.blocks[0].config.lock, LockKind::Hardcore);
    assert_eq!(d.block(T + 4.0).exit_cooldown_until, 0.0);

    // Upgrading LockKind::None to LockKind::Random with a shorter random_length also succeeds immediately.
    let (mut d2, id2) = daemon(
        make!(BlockConfig, name: "ToRandom", websites: ["example.com"], lock: LockKind::None),
    );
    d2.ok(Request::start(&id2, 30), T);
    let mut to_random = (*d2.p.blocks[0].config).clone();
    to_random.lock = LockKind::Random;
    to_random.random_length = 12;
    d2.ok(Request::update(id2, to_random), T + 1.0);
    assert_eq!(d2.p.blocks[0].config.lock, LockKind::Random);
}

#[test]
fn schedule_pause_persists_suppresses_warnings_and_resumes_automatically() {
    // 2026-11-11 12:00:00 UTC (mid-week, outside DST transitions in all zones).
    let start1 = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start1) as u32;
    let before = start1 - 300.0;
    let mid1 = start1 + 1800.0;
    let end1 = start1 + 3600.0;
    let start2 = start1 + 7200.0;

    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Work", websites: ["reddit.com"],
        schedule: [[mow, mow + 60], [mow + 120, mow + 180]], schedule_enabled: true,
        lock: LockKind::None,
    ));
    d.p.settings.warning_minutes = vec![5];

    // Rejects invalid pause timestamps.
    for bad in [0.0, f64::NAN, before, before - 10.0, before + 91.0 * DAY] {
        d.refuse(Request::pause(&id, bad), before, ErrorCode::InvalidInput);
    }

    // Pause until end of first window (suppresses the first window).
    d.ok(Request::pause(&id, end1), before);
    let st = d.status(before);
    assert_eq!(st.blocks[0].schedule_paused_until, end1);
    assert_eq!(st.blocks[0].next_sched_start, Some(start2));

    // Persist and reload across a daemon restart.
    let saved = serde_json::to_string(&d.p).unwrap();
    let loaded: Persisted = serde_json::from_str(&saved).unwrap();
    let mut d = Daemon::new_at(loaded, "boot-1".into(), Capabilities::all("test"), before);

    // No warning fires 5 minutes before the suppressed first window.
    d.step(before);
    assert!(
        d.events.iter().all(|e| e.kind != "block_warning"),
        "suppressed window must not emit advance warning"
    );

    // During the first window, schedule stays suppressed.
    assert!(d.step(mid1).domains.is_empty());

    // After the pause expires, schedule_paused_until clears and second window enforces.
    d.step(end1 + 1.0);
    assert_eq!(d.p.blocks[0].rt.schedule_paused_until, 0.0);
    assert_eq!(d.block(end1 + 1.0).schedule_paused_until, 0.0);
    assert!(d.step(start2 + 60.0).domains.contains("reddit.com"));
}

#[test]
fn skip_next_schedule_suppresses_single_window_and_resume_restores_warnings() {
    let start1 = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start1) as u32;
    let before = start1 - 300.0;
    let end1 = start1 + 3600.0;
    let start2 = start1 + 7200.0;

    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Work", websites: ["reddit.com"],
        schedule: [[mow, mow + 60], [mow + 120, mow + 180]], schedule_enabled: true,
        lock: LockKind::None,
    ));
    d.p.settings.warning_minutes = vec![5];

    // Emit the 5-minute warning before skipping, then skip the first window.
    d.step(before);
    assert_eq!(
        d.events
            .iter()
            .filter(|e| e.kind == "block_warning")
            .count(),
        1
    );

    d.ok(Request::skip_next(&id), before + 1.0);
    let st = d.status(before + 1.0);
    assert!(st.blocks[0].config.schedule_enabled);
    assert_eq!(st.blocks[0].schedule_paused_until, end1);
    assert_eq!(st.blocks[0].next_sched_start, Some(start2));

    // Resume clears both schedule_paused_until and skip_until and re-enables warnings.
    d.p.blocks[0].rt.skip_until = end1;
    d.ok(Request::resume(&id), before + 2.0);
    assert_eq!(d.p.blocks[0].rt.schedule_paused_until, 0.0);
    assert_eq!(d.p.blocks[0].rt.skip_until, 0.0);
    let st = d.status(before + 2.0);
    assert_eq!(st.blocks[0].schedule_paused_until, 0.0);
    assert_eq!(st.blocks[0].next_sched_start, Some(start1));

    // Advance warning can fire again after resuming.
    d.step(before + 3.0);
    assert_eq!(
        d.events
            .iter()
            .filter(|e| e.kind == "block_warning")
            .count(),
        2
    );
}

#[test]
fn status_tells_the_next_weekly_window_from_a_one_off_session() {
    let weekly = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(weekly) as u32;
    let now = weekly - 3600.0;
    let one_off = now + 600.0;
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Work", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
        schedule_enabled: true, one_off_sessions: [[one_off, one_off + 600.0]],
    ));
    d.step(now);
    let block = &d.block(now);
    assert_eq!(block.next_sched_start, Some(one_off));
    assert_eq!(block.next_weekly_start, Some(weekly));

    // Skipping is about the weekly window; the session still starts.
    d.ok(Request::skip_next(id), now + 1.0);
    let block = &d.block(now + 1.0);
    assert_eq!(block.schedule_paused_until, weekly + 3600.0);
    assert_eq!(block.next_sched_start, Some(one_off));
    assert_eq!(block.next_weekly_start, Some(weekly + 7.0 * 86_400.0));
}

#[test]
fn schedule_pause_and_skip_enforce_locks_protection_freeze_and_exit_cooldown() {
    let start1 = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start1) as u32;
    let before = start1 - 300.0;
    let mid1 = start1 + 1800.0;
    let end1 = start1 + 3600.0;

    // 1. Protected block refuses PauseSchedule and SkipNextSchedule with Locked, but allows ResumeSchedule.
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Protected", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
        schedule_enabled: true, lock: LockKind::Strict, protect_until: before + DAY,
    ));
    d.refuse(Request::pause(&id, end1), before, ErrorCode::Locked);
    d.refuse(Request::skip_next(&id), before, ErrorCode::Locked);
    d.ok(Request::resume(&id), before);

    // 2. Active locked block refuses PauseSchedule and SkipNextSchedule with Locked.
    let (mut d_lock, id_lock) = daemon(make!(
        BlockConfig, name: "LockedActive", websites: ["reddit.com"],
        schedule: [[mow, mow + 60]], schedule_enabled: true, lock: LockKind::Random,
    ));
    d_lock.refuse(Request::skip_next(&id_lock), mid1, ErrorCode::Locked);

    // 3. Frozen daemon refuses PauseSchedule/SkipNextSchedule with Locked, but allows ResumeSchedule.
    let (mut d_frz, id_frz) = daemon(make!(
        BlockConfig, name: "Frozen", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
        schedule_enabled: true, lock: LockKind::None,
    ));
    d_frz.p.frozen_until = before + 600.0;
    d_frz.refuse(Request::skip_next(&id_frz), before, ErrorCode::Locked);
    d_frz.ok(Request::resume(&id_frz), before);

    // 4. Active unlocked (LockKind::None) block requires exit cooldown for SkipNextSchedule.
    let (mut d_open, id_open) = daemon(make!(
        BlockConfig, name: "OpenActive", websites: ["reddit.com"],
        schedule: [[mow, mow + 60]], schedule_enabled: true, lock: LockKind::None,
    ));
    d_open.refuse(Request::skip_next(&id_open), mid1, ErrorCode::Cooldown);
    assert_eq!(
        d_open.block(mid1).exit_cooldown_action,
        Some(ExitCooldownAction::SchedulePause)
    );
    let ready = mid1 + EXIT_COOLDOWN_SECONDS + 1.0;
    d_open.ok(Request::skip_next(&id_open), ready);
    assert_eq!(d_open.p.blocks[0].rt.schedule_paused_until, end1);

    // 5. Daemon::start clears skip_until without wiping future schedule_paused_until.
    d_open.p.blocks[0].rt.skip_until = end1;
    d_open.ok(Request::start(&id_open, 15), ready + 1.0);
    assert_eq!(d_open.p.blocks[0].rt.skip_until, 0.0);
    assert_eq!(d_open.p.blocks[0].rt.schedule_paused_until, end1);
}

#[test]
fn clock_jump_shifts_schedule_paused_until_and_skip_until() {
    let start1 = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start1) as u32;
    let before = start1 - 300.0;
    let pause_until = before + 7200.0;
    let skip_until = before + 3600.0;
    let (mut d, _id) = daemon(make!(
        BlockConfig, name: "Jump", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
        schedule_enabled: true, lock: LockKind::None,
    ));
    d.step(before);
    d.p.blocks[0].rt.schedule_paused_until = pause_until;
    d.p.blocks[0].rt.skip_until = skip_until;

    // Simulate a +3600s forward wall-clock jump while only 1s of monotonic time passed.
    let jumped_now = before + 3601.0;
    d.tick(jumped_now, 3601.0, 1.0);
    assert!((d.p.blocks[0].rt.schedule_paused_until - (pause_until + 3600.0)).abs() < 1.0);
    assert!((d.p.blocks[0].rt.skip_until - (skip_until + 3600.0)).abs() < 1.0);
}

#[test]
fn window_titles_plan_propagation_capability_gating_and_lock_protection() {
    let cfg = make!(
        BlockConfig, name: "No Sports Tabs", window_titles: ["*sports*"], lock: LockKind::Strict,
    );
    let (mut d, id) = daemon(cfg.clone());
    d.ok(Request::start(&id, 10), T);
    let plan = d.step(T + 1.0);
    assert_eq!(
        plan.window_titles,
        vec![("*sports*".to_string(), "No Sports Tabs".to_string())]
    );

    // Removing a window-title rule while locked (after undo grace) is rejected as weakening.
    let mut weaker = cfg.clone();
    weaker.window_titles.clear();
    d.refuse(
        Request::update(&id, weaker),
        T + 60.0,
        (ErrorCode::Locked, "remove window titles"),
    );

    // On unsupported sessions (Wayland / macOS): creating new window_titles is refused.
    let mut caps = Capabilities::all("Linux");
    caps.window_titles = false;
    let mut unsupported = Daemon::new(Persisted::default(), "boot-1".into(), caps.clone());
    unsupported.refuse(Request::create(cfg.clone()), T, ErrorCode::Unsupported);

    // Existing blocks that already contain window_titles remain editable without data loss
    // as long as no new window_titles are added.
    let persisted = make!(
        Persisted,
        blocks: [Block::new(make!( BlockConfig, name: "Migrated", window_titles: ["*sports*"], lock: LockKind::None, ))],
    );
    let mut migrated = Daemon::new(persisted, "boot-1".into(), caps);
    let migrated_id = migrated.p.blocks[0].id.clone();
    let mut edited = (*migrated.p.blocks[0].config).clone();
    edited.websites.push("example.com".into());
    migrated.ok(Request::update(&migrated_id, edited.clone()), T);
    assert_eq!(migrated.p.blocks[0].config.window_titles, ["*sports*"]);

    // Adding a brand-new window-title rule on an unsupported session is still refused.
    edited.window_titles.push("*news*".into());
    migrated.refuse(
        Request::update(migrated_id, edited),
        T + 1.0,
        ErrorCode::Unsupported,
    );
}

#[test]
fn start_blocks_starts_multiple_blocks_with_shared_end_time_and_deduplicates() {
    let mut d = Daemon::fresh();
    let create = |d: &mut Daemon, name: &str, site: &str, lock: LockKind| {
        d.id(
            Request::create(make!(
                BlockConfig, name: name, websites: vec![site.into()], lock: lock,
            )),
            T,
        )
    };
    let id1 = create(&mut d, "Social", "reddit.com", LockKind::None);
    let id2 = create(&mut d, "News", "news.ycombinator.com", LockKind::Strict);
    let id3 = create(&mut d, "Games", "steampowered.com", LockKind::None);

    d.ok(
        Request::StartBlocks {
            ids: vec![id1.clone(), id2.clone(), id1.clone()],
            minutes: 90,
        },
        T,
    );

    let st = d.status(T + 1.0);
    let b1 = st.blocks.iter().find(|b| b.id == id1).unwrap();
    let b2 = st.blocks.iter().find(|b| b.id == id2).unwrap();
    let b3 = st.blocks.iter().find(|b| b.id == id3).unwrap();
    assert!(b1.active);
    assert!(b2.active);
    assert!(!b3.active);
    assert_eq!(b1.session_until, T + 90.0 * 60.0);
    assert_eq!(b2.session_until, T + 90.0 * 60.0);
    assert_eq!(b1.window_end, b2.window_end);
    assert!(b2.undo_grace_until > T);
}

#[test]
fn start_blocks_is_atomic_on_missing_empty_invalid_or_hardcore_limit() {
    let mut d = Daemon::fresh();
    let valid_id = d.id(
        Request::create(make!(
            BlockConfig, name: "Valid", websites: ["example.com"], lock: LockKind::None,
        )),
        T,
    );
    let empty_id = d.id(
        Request::create(make!(BlockConfig, name: "Empty", lock: LockKind::None)),
        T,
    );
    let hardcore_id = d.id(
        Request::create(make!(
            BlockConfig, name: "Hardcore", websites: ["youtube.com"],
            lock: LockKind::Hardcore,
        )),
        T,
    );

    // Empty ID list is rejected.
    d.refuse(
        Request::StartBlocks {
            ids: vec![],
            minutes: 30,
        },
        T,
        ErrorCode::InvalidInput,
    );

    // Invalid duration bounds (0 and > MAX_SESSION_MINUTES) are rejected.
    for bad_mins in [0, MAX_SESSION_MINUTES + 1] {
        d.refuse(
            Request::StartBlocks {
                ids: vec![valid_id.clone()],
                minutes: bad_mins,
            },
            T,
            (),
        );
        assert!(!d.status(T).blocks.iter().any(|b| b.active));
    }

    // Missing block ID rolls back the entire batch: valid_id must remain idle.
    d.refuse(
        Request::StartBlocks {
            ids: vec![valid_id.clone(), "does-not-exist".into()],
            minutes: 30,
        },
        T,
        ErrorCode::NotFound,
    );
    assert!(!d.status(T).blocks.iter().any(|b| b.active));

    // Block with nothing to block rolls back the entire batch.
    d.refuse(
        Request::StartBlocks {
            ids: vec![valid_id.clone(), empty_id],
            minutes: 30,
        },
        T,
        "nothing to block",
    );
    assert!(!d.status(T).blocks.iter().any(|b| b.active));

    // Hardcore duration > 7 days rolls back the entire batch.
    d.refuse(
        Request::StartBlocks {
            ids: vec![valid_id.clone(), hardcore_id],
            minutes: 60 * 24 * 8,
        },
        T,
        "7 days",
    );
    assert!(!d.status(T).blocks.iter().any(|b| b.active));
}

#[test]
fn locked_block_prevents_block_page_edits_while_global_settings_remain_editable() {
    let base = make!(
        BlockConfig, ..sites(), lock: LockKind::Random, websites: ["reddit.com"],
        block_message: "Initial message", redirect_url: "https://tasks.example.com",
    );
    let (mut d, id) = daemon(base.clone());
    d.ok(Request::start(&id, 30), T);

    // Editing block_message on a locked block is refused.
    let mut msg_edit = base.clone();
    msg_edit.block_message = "Changed while locked".into();
    d.refuse(Request::update(&id, msg_edit), T + 1.0, ErrorCode::Locked);

    // Editing redirect_url on a locked block is refused.
    let mut redir_edit = base.clone();
    redir_edit.redirect_url = "https://other.example.com".into();
    d.refuse(Request::update(id, redir_edit), T + 2.0, ErrorCode::Locked);

    // Global settings block-page updates are also refused while a block is locked.
    d.refuse(
        Request::SetSettings {
            settings: make!(
                Settings, block_message: "Global focus", block_quotes: ["One step at a time"],
                redirect_url: "https://notes.example.com",
            ),
        },
        T + 3.0,
        ErrorCode::Locked,
    );
}

#[test]
fn commitment_horizon_locks_strict_and_hardcore_inside_boundary_without_early_enforcement() {
    let start = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start) as u32;
    let end = start + 3600.0;
    let outside = start - 301.0;
    let boundary = start - 300.0;
    let inside = start - 60.0;

    for lock in [LockKind::Strict, LockKind::Hardcore] {
        let (mut d, id) = daemon(make!(
            BlockConfig, name: "Deep", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
            schedule_enabled: true, lock: lock, protect_until: 0.0,
        ));

        // Just outside the 5-minute horizon: not committed, skip & pause succeed.
        let st_out = d.status(outside);
        assert!(!st_out.blocks[0].commitment_locked);
        assert!(!st_out.blocks[0].settings_locked);
        assert!(!st_out.blocks[0].locked);
        d.ok(Request::skip_next(&id), outside);
        d.ok(Request::resume(&id), outside);
        d.ok(Request::pause(&id, end), outside);
        d.ok(Request::resume(&id), outside);

        // Exactly at the 5-minute horizon boundary: committed and locked, but not active/enforcing.
        let plan = d.step(boundary);
        let st_in = d.status(boundary);
        assert!(st_in.blocks[0].commitment_locked);
        assert!(st_in.blocks[0].settings_locked);
        assert!(st_in.blocks[0].locked);
        assert!(!st_in.blocks[0].active);
        assert!(!st_in.blocks[0].enforcing);
        assert!(!st_in.blocks[0].session_locked);
        assert!(!st_in.blocks[0].protected);

        // Constraint 3: Hardcore admin revocation and blocking do not trigger before the window starts.
        assert_eq!(plan.hardcore_until, 0.0);
        assert!(!plan.block_tunnels);
        assert!(plan.domains.is_empty());

        // Advance warning at 5 minutes fires only once commitment_locked is already true.
        assert_eq!(warning_events(&d).len(), 1);

        // pause_schedule, skip_next_schedule, delete, and schedule-weakening update all return Locked.
        d.refuse(Request::pause(&id, end), boundary, ErrorCode::Locked);
        d.refuse(Request::skip_next(&id), inside, ErrorCode::Locked);
        d.refuse(Request::delete(&id), inside, ErrorCode::Locked);
        let mut weaker = (*d.p.blocks[0].config).clone();
        weaker.schedule_enabled = false;
        d.refuse(Request::update(&id, weaker), inside, ErrorCode::Locked);

        // Strengthening update (adding a website) is still permitted.
        let mut stronger = (*d.p.blocks[0].config).clone();
        stronger.websites.push("news.ycombinator.com".into());
        d.ok(Request::update(&id, stronger), inside);

        // Strict/Hardcore cannot unlock during the commitment horizon.
        d.refuse(
            Request::challenge(&id, UnlockScope::Settings),
            inside,
            ErrorCode::Locked,
        );
    }
}

#[test]
fn commitment_horizon_unlockable_locks_require_settings_unlock_flow() {
    let start = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start) as u32;
    let end = start + 3600.0;
    let inside = start - 180.0;

    // 1. Random lock: refused directly, succeeds after UnlockScope::Settings challenge.
    let (mut d_rand, id_rand) = daemon(make!(
        BlockConfig, name: "RandSched", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
        schedule_enabled: true, lock: LockKind::Random, random_length: 24,
    ));
    d_rand.refuse(Request::skip_next(&id_rand), inside, ErrorCode::Locked);
    let ch = d_rand.ok(Request::challenge(&id_rand, UnlockScope::Settings), inside);
    let text = ch.as_str().unwrap().to_string();
    let typed_at = inside + min_typing_seconds(text.chars().count()) + 1.0;
    d_rand.ok(
        Request::unlock(&id_rand, text, UnlockScope::Settings),
        typed_at,
    );
    assert!(!d_rand.block(typed_at).commitment_locked);
    d_rand.ok(Request::skip_next(&id_rand), typed_at);

    // 2. Password lock: refused directly, succeeds after UnlockScope::Settings password unlock.
    let (pw, _) = test_password();
    let (mut d_pw, id_pw) = daemon_with(
        make!(
            BlockConfig, name: "PwSched", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
            schedule_enabled: true, lock: LockKind::Password,
        ),
        Some(&pw),
    );
    d_pw.refuse(Request::pause(&id_pw, end), inside, ErrorCode::Locked);
    let step = d_pw.begin_unlock(&id_pw, &pw, UnlockScope::Settings, inside);
    let hash = match step {
        UnlockStep::VerifyPassword { hash } => hash,
        UnlockStep::Done(r) => panic!("expected VerifyPassword, got {r:?}"),
    };
    let done = d_pw.finish_password_unlock(&id_pw, &hash, true, UnlockScope::Settings, inside);
    assert!(done.ok, "{:?}", done.error);
    d_pw.ok(Request::pause(&id_pw, end), inside);

    // 3. Cooldown lock: refused directly, survives tick while counting down, succeeds after confirm.
    let (mut d_cd, id_cd) = daemon(make!(
        BlockConfig, name: "CdSched", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
        schedule_enabled: true, lock: LockKind::Cooldown, cooldown_minutes: 5,
    ));
    d_cd.p.settings.warning_minutes = vec![15, 5];
    let cd_start = start - 600.0;
    d_cd.refuse(Request::skip_next(&id_cd), cd_start, ErrorCode::Locked);
    let req = d_cd.ok(Request::cooldown(&id_cd), cd_start);
    let unlock_at = req.as_f64().unwrap();
    // Tick mid-countdown: cooldown_unlock_at must not be cleared while commitment_locked is active.
    d_cd.tick(cd_start + 60.0, 60.0, 60.0);
    assert_eq!(d_cd.p.blocks[0].rt.cooldown_unlock_at, unlock_at);
    // Confirm once countdown finishes (still inside commitment horizon, before window starts).
    let confirm_at = unlock_at + 1.0;
    d_cd.ok(
        Request::unlock(&id_cd, "", UnlockScope::Settings),
        confirm_at,
    );
    d_cd.ok(Request::skip_next(&id_cd), confirm_at);

    // 4. Restart lock: refused directly and refuses challenge.
    let (mut d_rst, id_rst) = daemon(make!(
        BlockConfig, name: "RstSched", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
        schedule_enabled: true, lock: LockKind::Restart,
    ));
    d_rst.refuse(Request::skip_next(&id_rst), inside, ErrorCode::Locked);
    d_rst.refuse(
        Request::challenge(&id_rst, UnlockScope::Settings),
        inside,
        ErrorCode::Locked,
    );
}

#[test]
fn commitment_horizon_respects_custom_warning_minutes_floor_none_lock_and_timezones() {
    let start = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start) as u32;

    // 1. Custom warning_minutes [15, 5] expands horizon to 15 minutes.
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "CustomWarn", websites: ["reddit.com"],
        schedule: [[mow, mow + 60]], schedule_enabled: true, lock: LockKind::Strict,
    ));
    d.p.settings.warning_minutes = vec![15, 5];
    assert!(!d.block(start - 901.0).commitment_locked);
    assert!(d.block(start - 900.0).commitment_locked);
    d.step(start - 900.0);
    assert_eq!(warning_events(&d).len(), 1);
    d.refuse(Request::skip_next(&id), start - 900.0, ErrorCode::Locked);

    // 2. Empty or short warning_minutes still enforces the 5-minute floor.
    for warnings in [vec![], vec![2]] {
        d.p.settings.warning_minutes = warnings;
        assert!(!d.block(start - 301.0).commitment_locked);
        assert!(d.block(start - 300.0).commitment_locked);
    }

    // 3. LockKind::None is completely unaffected by the commitment horizon.
    let (mut d_none, id_none) = daemon(make!(
        BlockConfig, name: "Unlocked", websites: ["reddit.com"], schedule: [[mow, mow + 60]],
        schedule_enabled: true, lock: LockKind::None,
    ));
    assert!(!d_none.block(start - 60.0).commitment_locked);
    d_none.ok(Request::skip_next(&id_none), start - 60.0);

    // 4. Non-UTC fixed timezone offset (+05:30) and DST-observing IANA timezone.
    let tz_plus530 = fixed_zone(5 * 3600 + 1800);
    let mow_530 = minute_of_week_in(start, &tz_plus530) as u32;
    let (mut d_tz, id_tz) = daemon(make!(
        BlockConfig, name: "TzBlock", websites: ["reddit.com"],
        schedule: [[mow_530, mow_530 + 60]], schedule_enabled: true, lock: LockKind::Strict,
    ));
    d_tz.zone = Some(tz_plus530);
    assert!(!d_tz.block(start - 301.0).commitment_locked);
    assert!(d_tz.block(start - 300.0).commitment_locked);
    let r_tz: deepwork_core::protocol::Response = serde_json::from_slice(
        &d_tz.handle_prehashed_to_wire_synced(Request::skip_next(&id_tz), None, start - 300.0),
    )
    .unwrap();
    assert_eq!(r_tz.error_code, Some(ErrorCode::Locked));

    if let Ok(ny) = TimeZone::get("America/New_York") {
        // 2026-03-08 04:00 EDT (post US spring-forward DST transition, UTC-4 instead of EST UTC-5)
        // UTC timestamp: 2026-03-08T08:00:00Z = 1_772_956_800.0
        let dst_start = 1_772_956_800.0;
        let dst_mow = minute_of_week_in(dst_start, &ny) as u32;
        let (mut d_dst, id_dst) = daemon(make!(
            BlockConfig, name: "DstBlock", websites: ["reddit.com"],
            schedule: [[dst_mow, dst_mow + 60]], schedule_enabled: true,
            lock: LockKind::Strict,
        ));
        d_dst.zone = Some(ny);
        // 03:54:59 EDT (301s before 04:00 EDT) -> outside horizon
        assert!(!d_dst.block(dst_start - 301.0).commitment_locked);
        // 03:55:00 EDT (300s before 04:00 EDT) -> inside horizon
        assert!(d_dst.block(dst_start - 300.0).commitment_locked);
        let r_dst: deepwork_core::protocol::Response =
            serde_json::from_slice(&d_dst.handle_prehashed_to_wire_synced(
                Request::skip_next(&id_dst),
                None,
                dst_start - 300.0,
            ))
            .unwrap();
        assert_eq!(r_dst.error_code, Some(ErrorCode::Locked));
    }
}

#[test]
fn extend_exit_caps_at_ten_extensions_and_enforces_lifetime_limit() {
    use deepwork_core::model::{
        EXIT_COOLDOWN_MAX_EXTENSIONS, EXIT_COOLDOWN_MAX_LIFETIME, ExitCooldown,
    };

    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::None));
    d.ok(Request::start(&id, 120), T);

    // Arm and wait until the cooldown is ready.
    d.refuse(Request::stop(&id), T + 5.0, ErrorCode::Cooldown);
    let first_ready = T + 5.0 + EXIT_COOLDOWN_SECONDS;

    // 10 extensions succeed.
    let mut now = first_ready;
    for _ in 0..EXIT_COOLDOWN_MAX_EXTENSIONS {
        now += EXIT_COOLDOWN_GRACE - 20.0;
        d.ok(Request::extend_exit(&id), now);
        assert_eq!(d.block(now).exit_cooldown_until, now);
    }

    // The 11th extension is refused with Cooldown, and does not advance or clear
    // the still-ready grace window from the 10th extension.
    let eleventh_at = now + 10.0;
    d.refuse(Request::extend_exit(&id), eleventh_at, ErrorCode::Cooldown);
    assert_eq!(d.block(eleventh_at).exit_cooldown_until, now);

    // Completing the action within the 10th extension's grace window still succeeds.
    d.ok(Request::stop(&id), eleventh_at + 5.0);
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());

    // Restart the block and verify the lifetime cap also blocks extensions even if
    // the extension count is below EXIT_COOLDOWN_MAX_EXTENSIONS.
    let t2 = eleventh_at + 10.0;
    d.ok(Request::start(&id, 120), t2);
    let ready2 = t2 + EXIT_COOLDOWN_SECONDS;
    d.p.blocks[0].rt.exit_cooldowns.insert(
        ExitCooldownAction::Stop,
        ExitCooldown {
            until: ready2 + EXIT_COOLDOWN_MAX_LIFETIME - 10.0,
            first_ready_at: ready2,
            extensions: 2,
        },
    );
    let at_lifetime_cap = ready2 + EXIT_COOLDOWN_MAX_LIFETIME;
    d.refuse(
        Request::extend_exit(&id),
        at_lifetime_cap,
        ErrorCode::Cooldown,
    );
}

#[test]
fn extend_exit_is_refused_during_freeze_and_freeze_clears_armed_cooldowns() {
    let mut d = Daemon::fresh();
    let mut cfg1 = make!(BlockConfig, ..sites(), name: "One", lock: LockKind::None);
    let mut cfg2 = make!(BlockConfig, ..sites(), name: "Two", lock: LockKind::None);
    cfg1.websites = vec!["reddit.com".into()];
    cfg2.websites = vec!["youtube.com".into()];
    d.ok(Request::create(cfg1), T);
    d.ok(Request::create(cfg2), T);
    let b1 = d.p.blocks[0].id.clone();
    let b2 = d.p.blocks[1].id.clone();
    d.ok(Request::start(&b1, 120), T);
    d.ok(Request::start(&b2, 120), T);

    // Arm ready exit cooldowns on both blocks.
    d.refuse(Request::stop(&b1), T + 1.0, ErrorCode::Cooldown);
    d.refuse(Request::stop(&b2), T + 1.0, ErrorCode::Cooldown);
    let ready = T + 1.0 + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::extend_exit(&b1), ready + 5.0);

    // Manual freeze clears armed exit cooldowns on every block immediately.
    let freeze_at = ready + 10.0;
    d.ok(Request::Freeze { minutes: 2 }, freeze_at);
    assert!(d.p.blocks.iter().all(|b| b.rt.exit_cooldowns.is_empty()));

    // ExtendExit is refused with Locked while frozen.
    d.refuse(
        Request::extend_exit(&b1),
        freeze_at + 10.0,
        ErrorCode::Locked,
    );

    // After the manual freeze ends, previously armed cooldowns are gone so StopBlock
    // requires a fresh 30-second cooldown.
    let after_manual = freeze_at + 121.0;
    d.refuse(Request::stop(&b1), after_manual, ErrorCode::Cooldown);

    // Scheduled freeze: schedule a 10-minute freeze starting 2 minutes from now.
    let sched_start = after_manual + 120.0;
    let m_start = deepwork_core::model::minute_of_week(sched_start) as u32;
    let mut settings = d.p.settings.clone();
    settings.freeze_schedule = vec![[m_start, (m_start + 10) % WEEK_MINUTES]];
    settings.freeze_schedule_enabled = true;
    d.ok(Request::set_settings(settings), after_manual + 1.0);

    // Let the freshly armed Stop cooldown on b1 become ready before the scheduled freeze.
    let ready_before_sched = after_manual + EXIT_COOLDOWN_SECONDS + 1.0;
    d.ok(Request::extend_exit(&b1), ready_before_sched + 5.0);
    assert!(!d.p.blocks[0].rt.exit_cooldowns.is_empty());

    // Enter the scheduled freeze: ExtendExit is refused with Locked and tick clears cooldowns.
    let in_sched_freeze = sched_start + 60.0;
    d.refuse(
        Request::extend_exit(&b1),
        in_sched_freeze,
        ErrorCode::Locked,
    );
    d.step(in_sched_freeze);
    assert!(d.p.blocks.iter().all(|b| b.rt.exit_cooldowns.is_empty()));

    // After the scheduled freeze ends, StopBlock again requires a fresh cooldown.
    let after_sched = sched_start + 11.0 * 60.0;
    d.refuse(Request::stop(b1), after_sched, ErrorCode::Cooldown);
}

#[test]
fn legacy_persisted_exit_cooldown_json_loads_and_respects_extension_cap() {
    use deepwork_core::model::{BlockRuntime, EXIT_COOLDOWN_MAX_EXTENSIONS};

    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::None));
    let ready_at = T + EXIT_COOLDOWN_SECONDS;
    let legacy_rt: BlockRuntime = serde_json::from_str(&format!(
        r#"{{
            "session_start": {T},
            "session_until": {},
            "exit_cooldowns": {{ "stop": {ready_at} }}
        }}"#,
        T + 7200.0
    ))
    .unwrap();
    d.p.blocks[0].rt = legacy_rt;

    let mut now = ready_at;
    for _ in 0..EXIT_COOLDOWN_MAX_EXTENSIONS {
        now += 30.0;
        d.ok(Request::extend_exit(&id), now);
    }
    d.refuse(Request::extend_exit(id), now + 10.0, ErrorCode::Cooldown);
}

#[test]
fn one_off_session_validation_merging_enforcement_and_pruning() {
    let (mut d, id) =
        daemon(make!(BlockConfig, name: "Focus", websites: ["reddit.com"], lock: LockKind::None));
    let now = 1_800_000_000.0;

    // Rejects past start, <1 minute duration, and >30 days duration.
    assert!(
        !d.handle(Request::schedule(&id, now - 60.0, now + 3600.0), now)
            .ok
    );
    assert!(
        !d.handle(Request::schedule(&id, now + 600.0, now + 630.0), now)
            .ok
    );
    assert!(
        !d.handle(
            Request::schedule(
                &id,
                now + 600.0,
                now + 600.0 + (MAX_SESSION_MINUTES as f64 + 1.0) * 60.0
            ),
            now
        )
        .ok
    );

    // Rejects empty block.
    let (mut d_empty, empty_id) = daemon(make!(BlockConfig, name: "Empty"));
    assert!(
        !d_empty
            .handle(Request::schedule(empty_id, now + 600.0, now + 4200.0), now)
            .ok
    );

    // Rejects hardcore one-off session longer than 7 days.
    let (mut d_hc, hc_id) = daemon(
        make!(BlockConfig, name: "Hardcore", websites: ["reddit.com"], lock: LockKind::Hardcore),
    );
    assert!(
        !d_hc
            .handle(
                Request::schedule(hc_id, now + 3600.0, now + 3600.0 + 8.0 * DAY),
                now
            )
            .ok
    );

    // Schedule two overlapping sessions -> merged into a single [now+600, now+5400] window.
    let s1 = now + 600.0;
    let e1 = now + 3600.0;
    let s2 = now + 2400.0;
    let e2 = now + 5400.0;
    d.ok(Request::schedule(&id, s1, e1), now);
    d.ok(Request::schedule(&id, s2, e2), now);
    assert_eq!(d.p.blocks[0].config.one_off_sessions, vec![[s1, e2]]);
    assert_eq!(d.block(now).upcoming_sessions, vec![[s1, e2]]);

    // Enforces once now enters [s1, e2).
    let plan_before = d.step(s1 - 10.0);
    assert!(plan_before.domains.is_empty());
    let plan_during = d.tick(s1 + 10.0, 20.0, 20.0);
    assert!(plan_during.domains.contains("reddit.com"));
    assert!(d.block(s1 + 10.0).active);

    // ExportConfig excludes expired one-off sessions even before the next tick.
    let export_resp = d.ok(
        Request::ExportConfig {
            include_stats: false,
        },
        e2 + 5.0,
    );
    let bundle: deepwork_core::protocol::ExportBundle =
        serde_json::from_value(export_resp).unwrap();
    assert!(bundle.blocks[0].config.one_off_sessions.is_empty());

    // Tick after e2 automatically prunes the expired one-off session.
    let plan_after = d.tick(e2 + 5.0, (e2 + 5.0) - (s1 + 10.0), (e2 + 5.0) - (s1 + 10.0));
    assert!(plan_after.domains.is_empty());
    assert!(d.p.blocks[0].config.one_off_sessions.is_empty());
}

#[test]
fn one_off_session_lock_protection_warnings_and_clock_jump() {
    let now = 1_800_000_000.0;
    let start_ts = now + 600.0; // 10 minutes from now
    let end_ts = start_ts + 3600.0;

    // 1. Protected block refuses CancelScheduledSession with Locked.
    let (mut d_prot, prot_id) = daemon(make!(
        BlockConfig, name: "Protected", websites: ["reddit.com"], lock: LockKind::Strict,
        protect_until: now + DAY,
    ));
    d_prot.ok(Request::schedule(&prot_id, start_ts, end_ts), now);
    d_prot.refuse(
        Request::cancel_scheduled(prot_id, start_ts),
        now + 1.0,
        ErrorCode::Locked,
    );

    // 2. Unlocked block receives advance warnings, shifts on clock jump, and can cancel.
    let (mut d, id) =
        daemon(make!(BlockConfig, name: "Planned", websites: ["reddit.com"], lock: LockKind::None));
    d.p.settings.warning_minutes = vec![5];
    d.ok(Request::schedule(&id, start_ts, end_ts), now);

    // At 5 minutes before start_ts, advance warning fires.
    d.step(start_ts - 300.0);
    assert_eq!(
        d.events
            .iter()
            .filter(|e| e.kind == "block_warning")
            .count(),
        1
    );

    // Forward clock jump (+3600s wall, 1s mono) shifts the pending one-off session
    // so clock tampering cannot skip it.
    let jump_base = start_ts - 300.0;
    d.tick(jump_base + 3601.0, 3601.0, 1.0);
    let shifted = d.p.blocks[0].config.one_off_sessions[0];
    assert!((shifted[0] - (start_ts + 3600.0)).abs() < 1.0);
    assert!((shifted[1] - (end_ts + 3600.0)).abs() < 1.0);

    // Cancelling the shifted upcoming session succeeds when unlocked.
    d.ok(
        Request::cancel_scheduled(&id, shifted[0]),
        jump_base + 3602.0,
    );
    assert!(d.p.blocks[0].config.one_off_sessions.is_empty());
}

#[test]
fn one_off_session_commitment_horizon_enforces_locks_without_weekly_schedule() {
    let now = 1_800_000_000.0;
    let start_ts = now + 600.0;
    let end_ts = start_ts + 3600.0;
    let outside = start_ts - 301.0;
    let boundary = start_ts - 300.0;
    let inside = start_ts - 60.0;
    let active = start_ts + 10.0;
    let (pw, _) = test_password();

    let locked_kinds = [
        LockKind::Strict,
        LockKind::Hardcore,
        LockKind::Password,
        LockKind::Cooldown,
        LockKind::Restart,
        LockKind::Random,
    ];

    for lock in locked_kinds {
        let password = (lock == LockKind::Password).then_some(pw.as_str());
        let (mut d, id) = daemon_with(
            make!(
                BlockConfig, name: format!("OneOff-{lock:?}"), websites: ["reddit.com"],
                schedule_enabled: false, lock: lock, cooldown_minutes: 5, random_length: 24,
                protect_until: 0.0,
            ),
            password,
        );
        d.ok(Request::schedule(&id, start_ts, end_ts), now);

        // Outside the 5-minute commitment horizon: not committed, cancelling succeeds.
        let st_out = d.status(outside);
        assert!(!st_out.blocks[0].commitment_locked);
        assert!(!st_out.blocks[0].settings_locked);
        assert!(!st_out.blocks[0].locked);
        d.ok(Request::cancel_scheduled(&id, start_ts), outside);
        assert!(d.p.blocks[0].config.one_off_sessions.is_empty());

        // Re-schedule and verify commitment lock inside the horizon.
        d.ok(Request::schedule(&id, start_ts, end_ts), outside);

        let st_in = d.status(boundary);
        assert!(st_in.blocks[0].commitment_locked, "{lock:?}");
        assert!(st_in.blocks[0].settings_locked, "{lock:?}");
        assert!(st_in.blocks[0].locked, "{lock:?}");
        assert!(!st_in.blocks[0].active, "{lock:?}");
        assert!(!st_in.blocks[0].enforcing, "{lock:?}");

        assert_eq!(
            d.handle(Request::cancel_scheduled(&id, start_ts), inside)
                .error_code,
            Some(ErrorCode::Locked),
            "{lock:?} must reject CancelScheduledSession inside commitment horizon"
        );
        assert_eq!(
            d.handle(Request::delete(&id), inside).error_code,
            Some(ErrorCode::Locked),
            "{lock:?} must reject DeleteBlock inside commitment horizon"
        );
        let mut weaker = (*d.p.blocks[0].config).clone();
        weaker.one_off_sessions.clear();
        assert_eq!(
            d.handle(Request::update(&id, weaker), inside).error_code,
            Some(ErrorCode::Locked),
            "{lock:?} must reject weakening UpdateBlock inside commitment horizon"
        );

        // Once the one-off session starts, commitment_locked clears while active lock takes over.
        let st_active = d.status(active);
        assert!(!st_active.blocks[0].commitment_locked, "{lock:?}");
        assert!(st_active.blocks[0].active, "{lock:?}");
        assert!(st_active.blocks[0].settings_locked, "{lock:?}");
        assert_eq!(
            d.handle(Request::cancel_scheduled(&id, start_ts), active)
                .error_code,
            Some(ErrorCode::Locked),
            "{lock:?} must reject CancelScheduledSession once active"
        );
    }
}

#[test]
fn one_off_session_cancel_succeeds_for_none_lock_and_after_settings_unlock() {
    let now = 1_800_000_000.0;
    let start_ts = now + 900.0;
    let end_ts = start_ts + 3600.0;
    let inside = start_ts - 180.0;

    // 1. LockKind::None is never commitment-locked and can cancel inside the horizon.
    let (mut d_none, id_none) = daemon(make!(
        BlockConfig, name: "NoLockOneOff", websites: ["reddit.com"], schedule_enabled: false,
        lock: LockKind::None,
    ));
    d_none.ok(Request::schedule(&id_none, start_ts, end_ts), now);
    assert!(!d_none.block(inside).commitment_locked);
    d_none.ok(Request::cancel_scheduled(id_none, start_ts), inside);

    // 2. Random lock: refused inside horizon, succeeds after UnlockScope::Settings challenge.
    let (mut d_rand, id_rand) = daemon(make!(
        BlockConfig, name: "RandOneOff", websites: ["reddit.com"], schedule_enabled: false,
        lock: LockKind::Random, random_length: 24,
    ));
    d_rand.ok(Request::schedule(&id_rand, start_ts, end_ts), now);
    d_rand.refuse(
        Request::cancel_scheduled(&id_rand, start_ts),
        inside,
        ErrorCode::Locked,
    );
    let ch = d_rand.ok(Request::challenge(&id_rand, UnlockScope::Settings), inside);
    let text = ch.as_str().unwrap().to_string();
    let typed_at = inside + min_typing_seconds(text.chars().count()) + 1.0;
    d_rand.ok(
        Request::unlock(&id_rand, text, UnlockScope::Settings),
        typed_at,
    );
    assert!(!d_rand.block(typed_at).commitment_locked);
    d_rand.ok(Request::cancel_scheduled(id_rand, start_ts), typed_at);

    // 3. Password lock: refused inside horizon, succeeds after UnlockScope::Settings unlock.
    let (pw, _) = test_password();
    let (mut d_pw, id_pw) = daemon_with(
        make!(
            BlockConfig, name: "PwOneOff", websites: ["reddit.com"], schedule_enabled: false,
            lock: LockKind::Password,
        ),
        Some(&pw),
    );
    d_pw.ok(Request::schedule(&id_pw, start_ts, end_ts), now);
    d_pw.refuse(
        Request::cancel_scheduled(&id_pw, start_ts),
        inside,
        ErrorCode::Locked,
    );
    let step = d_pw.begin_unlock(&id_pw, &pw, UnlockScope::Settings, inside);
    let hash = match step {
        UnlockStep::VerifyPassword { hash } => hash,
        UnlockStep::Done(r) => panic!("expected VerifyPassword, got {r:?}"),
    };
    assert!(
        d_pw.finish_password_unlock(&id_pw, &hash, true, UnlockScope::Settings, inside)
            .ok
    );
    d_pw.ok(Request::cancel_scheduled(id_pw, start_ts), inside);

    // 4. Cooldown lock: refused inside horizon, succeeds after cooldown countdown and confirm.
    let (mut d_cd, id_cd) = daemon(make!(
        BlockConfig, name: "CdOneOff", websites: ["reddit.com"], schedule_enabled: false,
        lock: LockKind::Cooldown, cooldown_minutes: 5,
    ));
    d_cd.p.settings.warning_minutes = vec![15, 5];
    d_cd.ok(Request::schedule(&id_cd, start_ts, end_ts), now);
    let cd_start = start_ts - 600.0;
    d_cd.refuse(
        Request::cancel_scheduled(&id_cd, start_ts),
        cd_start,
        ErrorCode::Locked,
    );
    let req = d_cd.ok(Request::cooldown(&id_cd), cd_start);
    let unlock_at = req.as_f64().unwrap();
    d_cd.tick(cd_start + 60.0, 60.0, 60.0);
    assert_eq!(d_cd.p.blocks[0].rt.cooldown_unlock_at, unlock_at);
    let confirm_at = unlock_at + 1.0;
    d_cd.ok(
        Request::unlock(&id_cd, "", UnlockScope::Settings),
        confirm_at,
    );
    d_cd.ok(Request::cancel_scheduled(id_cd, start_ts), confirm_at);
}

#[test]
fn cancel_scheduled_session_enforces_exit_cooldown_on_active_unlocked_blocks() {
    let now = 1_800_000_000.0;
    let future_start = now + 7200.0;
    let future_end = future_start + 3600.0;

    // 1. Active unlocked (LockKind::None) block: invalid requests must not arm a cooldown,
    //    valid request arms 30s SchedulePause cooldown and succeeds when retried in grace window.
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "ActiveUnlocked", websites: ["reddit.com"], lock: LockKind::None,
    ));
    d.ok(Request::start(&id, 30), now);
    d.ok(Request::schedule(&id, future_start, future_end), now);

    // Non-finite timestamp and missing session fail before arming exit cooldown.
    d.refuse(
        Request::cancel_scheduled(&id, f64::NAN),
        now + 1.0,
        ErrorCode::InvalidInput,
    );
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());

    d.refuse(
        Request::cancel_scheduled(&id, future_start + 999.0),
        now + 1.0,
        ErrorCode::NotFound,
    );
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());

    // First valid cancel arms the 30-second SchedulePause cooldown.
    d.refuse(
        Request::cancel_scheduled(&id, future_start),
        now + 2.0,
        ErrorCode::Cooldown,
    );
    let cd = d.p.blocks[0]
        .rt
        .exit_cooldowns
        .get(&ExitCooldownAction::SchedulePause)
        .copied()
        .expect("SchedulePause cooldown must be armed");
    assert!((cd.until - (now + 2.0 + EXIT_COOLDOWN_SECONDS)).abs() < 0.01);
    assert_eq!(d.p.blocks[0].config.one_off_sessions.len(), 1);

    // Retry before cooldown expires is still refused.
    d.refuse(
        Request::cancel_scheduled(&id, future_start),
        now + 10.0,
        ErrorCode::Cooldown,
    );
    assert_eq!(d.p.blocks[0].config.one_off_sessions.len(), 1);

    // Retry inside the ready grace window succeeds and removes the session.
    let ready_at = now + 2.0 + EXIT_COOLDOWN_SECONDS + 1.0;
    d.ok(Request::cancel_scheduled(&id, future_start), ready_at);
    assert!(d.p.blocks[0].config.one_off_sessions.is_empty());
    assert!(
        !d.p.blocks[0]
            .rt
            .exit_cooldowns
            .contains_key(&ExitCooldownAction::SchedulePause)
    );

    // 2. Active locked block (Password) after UnlockScope::Settings succeeds without exit cooldown.
    let (pw, _) = test_password();
    let (mut d_pw, id_pw) = daemon_with(
        make!(
            BlockConfig, name: "ActiveLocked", websites: ["reddit.com"], lock: LockKind::Password,
        ),
        Some(&pw),
    );
    d_pw.ok(Request::start(&id_pw, 30), now);
    d_pw.ok(Request::schedule(&id_pw, future_start, future_end), now);
    // Locked attempt fails with Locked and does not arm exit cooldown.
    d_pw.refuse(
        Request::cancel_scheduled(&id_pw, future_start),
        now + 1.0,
        ErrorCode::Locked,
    );
    assert!(d_pw.p.blocks[0].rt.exit_cooldowns.is_empty());

    // Unlock settings, then cancel succeeds immediately without exit cooldown.
    let step = d_pw.begin_unlock(&id_pw, &pw, UnlockScope::Settings, now + 2.0);
    let hash = match step {
        UnlockStep::VerifyPassword { hash } => hash,
        UnlockStep::Done(r) => panic!("expected VerifyPassword, got {r:?}"),
    };
    assert!(
        d_pw.finish_password_unlock(&id_pw, &hash, true, UnlockScope::Settings, now + 2.0)
            .ok
    );
    d_pw.ok(Request::cancel_scheduled(id_pw, future_start), now + 3.0);
    assert!(d_pw.p.blocks[0].config.one_off_sessions.is_empty());
    assert!(d_pw.p.blocks[0].rt.exit_cooldowns.is_empty());
}

#[test]
fn apply_block_update_transition_parity_password_guesses_boot_id_pomodoro_and_locks() {
    // 1. Live password update keeps the new hash and clears self.p.guesses.
    let (password, wrong) = test_password();
    let (mut d, id) = daemon_with(
        make!(BlockConfig, name: "PwBlock", websites: ["reddit.com"], lock: LockKind::Password),
        Some(&password),
    );
    let old_hash = d.p.blocks[0].password_hash.clone();
    d.p.guesses.insert(id.clone(), (2, T + 60.0));
    d.runtime_dirty = false;

    let new_pw = format!("{wrong}-next-2026");
    d.ok(
        Request::UpdateBlock {
            id: id.clone(),
            config: (*d.p.blocks[0].config).clone(),
            password: Some(new_pw),
        },
        T + 1.0,
    );
    assert!(!d.p.blocks[0].password_hash.is_empty());
    assert_ne!(d.p.blocks[0].password_hash, old_hash);
    assert!(!d.p.guesses.contains_key(&id));
    assert!(d.runtime_dirty);

    // 2. protect_boot_id refreshes only when protect_until changes to a future timestamp.
    let mut dp = Daemon::booted("boot-new", Default::default());
    let prot_id = dp.id(
        Request::create(make!(
            BlockConfig, name: "Prot", websites: ["reddit.com"], lock: LockKind::Restart,
            protect_until: T + DAY,
        )),
        T,
    );
    dp.p.blocks[0].rt.protect_boot_id = "boot-old".into();
    dp.runtime_dirty = false;

    let mut same_prot = (*dp.p.blocks[0].config).clone();
    same_prot.websites.push("x.com".into());
    dp.ok(Request::update(&prot_id, same_prot.clone()), T + 5.0);
    assert_eq!(dp.p.blocks[0].rt.protect_boot_id, "boot-old");
    assert!(!dp.runtime_dirty);

    same_prot.protect_until = T + 2.0 * DAY;
    dp.ok(Request::update(prot_id, same_prot), T + 10.0);
    assert_eq!(dp.p.blocks[0].rt.protect_boot_id, "boot-new");
    assert!(dp.runtime_dirty);

    // 3. Pomodoro cycle_start preserves rhythm when unchanged and resets when changed.
    let (mut dpomo, pomo_id) = daemon(make!(
        BlockConfig, name: "Pomo", websites: ["reddit.com"], lock: LockKind::None,
        break_every: 25, break_length: 5,
    ));
    dpomo.ok(Request::start(&pomo_id, 60), T);
    assert_eq!(dpomo.p.blocks[0].rt.cycle_start, T);
    dpomo.runtime_dirty = false;

    let mut same_pomo = (*dpomo.p.blocks[0].config).clone();
    same_pomo.websites.push("x.com".into());
    dpomo.ok(Request::update(&pomo_id, same_pomo.clone()), T + 120.0);
    assert_eq!(dpomo.p.blocks[0].rt.cycle_start, T);
    assert!(!dpomo.runtime_dirty);

    same_pomo.break_every = 30;
    dpomo.ok(Request::update(pomo_id, same_pomo), T + 180.0);
    assert_eq!(dpomo.p.blocks[0].rt.cycle_start, T + 180.0);
    assert!(dpomo.runtime_dirty);

    // 4. Leaving Random and Cooldown locks invalidates stale challenges, backoff, and cooldowns.
    let (mut dl, rand_id) = daemon(make!(
        BlockConfig, name: "Rand", websites: ["reddit.com"], lock: LockKind::Random,
        random_length: 20,
    ));
    let cool_id = dl.id(
        Request::create(make!(
            BlockConfig, name: "Cool", websites: ["x.com"], lock: LockKind::Cooldown,
            cooldown_minutes: 5,
        )),
        T,
    );
    dl.ok(Request::start(&rand_id, 10), T);
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    dl.ok(
        Request::challenge(&rand_id, UnlockScope::Session),
        after_grace,
    );
    dl.random_backoff
        .insert(rand_id.clone(), (1, after_grace + 30.0));
    dl.p.blocks
        .iter_mut()
        .find(|b| b.id == cool_id)
        .unwrap()
        .rt
        .cooldown_unlock_at = T + 300.0;
    dl.announced_cooldowns
        .insert(cool_id.clone(), (T + 300.0) as i64);

    let after_session = T + 700.0;
    dl.ok(
        Request::update(
            &rand_id,
            make!(
                BlockConfig, name: "Rand", websites: ["reddit.com"], lock: LockKind::Strict
            ),
        ),
        after_session,
    );
    assert!(!dl.challenges.contains_key(&rand_id));
    assert!(!dl.random_backoff.contains_key(&rand_id));
    assert!(!dl.challenge_requests.contains_key(&rand_id));

    dl.runtime_dirty = false;
    dl.ok(
        Request::update(
            &cool_id,
            make!(BlockConfig, name: "Cool", websites: ["x.com"], lock: LockKind::Strict),
        ),
        after_session,
    );
    assert!(!dl.announced_cooldowns.contains_key(&cool_id));
    assert_eq!(
        dl.p.blocks
            .iter()
            .find(|b| b.id == cool_id)
            .unwrap()
            .rt
            .cooldown_unlock_at,
        0.0
    );
    assert!(dl.runtime_dirty);
}

#[test]
fn commitment_error_messages_match_lock_kind() {
    use crate::state::blocks::{commitment_locked_error, commitment_weakening_error};

    let now = T;
    let start = T + 120.0;
    let at = format_time(start);
    let when = if at.is_empty() {
        "in 2 minutes".to_string()
    } else {
        format!("at {at} (in 2 minutes)")
    };

    let cases = [
        (
            LockKind::Strict,
            format!("“Focus” starts {when} and is committed, so it can't be paused."),
            format!(
                "“Focus” starts {when} and is committed, so you can't disable the schedule. Wait until the scheduled window ends."
            ),
        ),
        (
            LockKind::Hardcore,
            format!("“Focus” starts {when} and is committed, so it can't be paused."),
            format!(
                "“Focus” starts {when} and is committed, so you can't disable the schedule. Wait until the scheduled window ends."
            ),
        ),
        (
            LockKind::Restart,
            format!("“Focus” starts {when} and is committed until you restart your computer."),
            format!(
                "“Focus” starts {when} and is committed, so you can't disable the schedule. It unlocks after you restart your computer."
            ),
        ),
        (
            LockKind::Random,
            format!("“Focus” starts {when} and is committed. Unlock its settings first."),
            format!(
                "“Focus” starts {when} and is committed, so you can't disable the schedule. Unlock its settings first."
            ),
        ),
    ];

    for (lock, expected_locked, expected_weakening) in cases {
        let cfg = make!(BlockConfig, name: "Focus", lock: lock);
        let locked_err = commitment_locked_error(&cfg, "paused", start, now);
        assert_eq!(locked_err.code, ErrorCode::Locked);
        assert_eq!(locked_err.message, expected_locked);

        let weakening_err = commitment_weakening_error(&cfg, &["disable the schedule"], start, now);
        assert_eq!(weakening_err.code, ErrorCode::Locked);
        assert_eq!(weakening_err.message, expected_weakening);
    }
}

#[test]
fn shrinking_commitment_horizon_via_set_settings_or_import_config_refused_while_committed() {
    let start = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start) as u32;
    let inside_60m = start - 30.0 * 60.0;
    let outside_60m = start - 61.0 * 60.0;

    // 1. Strict weekly block starting in 30m with warning_minutes=[60].
    let (mut d, _id) = daemon(make!(
        BlockConfig, name: "WeeklyStrict", websites: ["reddit.com"],
        schedule: [[mow, mow + 60]], schedule_enabled: true, lock: LockKind::Strict,
    ));
    d.p.settings.warning_minutes = vec![60, 15];

    // Inside the 60m horizon: shrinking commitment_horizon_minutes() via SetSettings is refused.
    assert!(d.block(inside_60m).commitment_locked);
    d.refuse(
        Request::set_settings(make!(Settings, ..d.p.settings.clone(), warning_minutes: vec![])),
        inside_60m,
        ErrorCode::Locked,
    );
    assert_eq!(d.p.settings.warning_minutes, [60, 15]);

    d.refuse(
        Request::set_settings(make!(Settings, ..d.p.settings.clone(), warning_minutes: [15])),
        inside_60m,
        ErrorCode::Locked,
    );

    // Inside the 60m horizon: shrinking via ImportConfig (Merge and Replace) is also refused.
    for mode in [ImportMode::Merge, ImportMode::Replace] {
        let bundle = ExportBundle {
            format_version: EXPORT_FORMAT_VERSION,
            exported_at: Some(inside_60m),
            deepwork_version: Some(deepwork_core::VERSION.into()),
            blocks: Vec::new(),
            custom_lists: Vec::new(),
            settings: make!(Settings, ..d.p.settings.clone(), warning_minutes: vec![]),
            stats: None,
            sessions: None,
        };
        d.refuse(
            Request::import(bundle, mode, false),
            inside_60m,
            ErrorCode::Locked,
        );
        assert_eq!(d.p.settings.warning_minutes, [60, 15]);
    }

    // Keeping commitment_horizon_minutes() unchanged ([60, 15] -> [60]) is allowed.
    d.ok(
        Request::set_settings(make!(Settings, ..d.p.settings.clone(), warning_minutes: [60])),
        inside_60m,
    );
    assert_eq!(d.p.settings.warning_minutes, [60]);

    // Increasing warning_minutes ([15] -> [30]) while inside horizon is allowed.
    d.p.settings.warning_minutes = vec![15];
    let inside_15m = start - 10.0 * 60.0;
    assert!(d.block(inside_15m).commitment_locked);
    d.ok(
        Request::set_settings(make!(Settings, ..d.p.settings.clone(), warning_minutes: [30])),
        inside_15m,
    );
    assert_eq!(d.p.settings.warning_minutes, [30]);

    // Changing [5, 1] -> [] keeps horizon at the 5-minute floor, so it is allowed.
    d.p.settings.warning_minutes = vec![5, 1];
    let inside_5m = start - 2.0 * 60.0;
    assert!(d.block(inside_5m).commitment_locked);
    d.ok(
        Request::set_settings(make!(Settings, ..d.p.settings.clone(), warning_minutes: vec![])),
        inside_5m,
    );
    assert!(d.p.settings.warning_minutes.is_empty());

    // Outside the commitment horizon: shrinking warning_minutes succeeds.
    d.p.settings.warning_minutes = vec![60];
    assert!(!d.block(outside_60m).commitment_locked);
    d.ok(
        Request::set_settings(make!(Settings, ..d.p.settings.clone(), warning_minutes: vec![])),
        outside_60m,
    );
    assert!(d.p.settings.warning_minutes.is_empty());
}

#[test]
fn shrinking_commitment_horizon_respects_one_off_sessions_none_lock_and_settings_unlock() {
    let now = 1_800_000_000.0;
    let start_ts = now + 30.0 * 60.0;
    let end_ts = start_ts + 3600.0;

    // 1. LockKind::None inside the horizon never blocks shrinking warning_minutes.
    let (mut d_none, id_none) = daemon(make!(
        BlockConfig, name: "NoLock", websites: ["reddit.com"], schedule_enabled: false,
        lock: LockKind::None,
    ));
    d_none.p.settings.warning_minutes = vec![60];
    d_none.ok(Request::schedule(id_none, start_ts, end_ts), now);
    d_none.ok(
        Request::set_settings(make!(
            Settings, ..d_none.p.settings.clone(), warning_minutes: vec![],
        )),
        now,
    );

    // 2. Random-locked one-off session (schedule_enabled=false) inside 60m horizon:
    //    refused until UnlockScope::Settings succeeds, then allowed.
    let (mut d_rand, id_rand) = daemon(make!(
        BlockConfig, name: "OneOffRand", websites: ["reddit.com"], schedule_enabled: false,
        lock: LockKind::Random, random_length: 24,
    ));
    d_rand.p.settings.warning_minutes = vec![60];
    d_rand.ok(Request::schedule(&id_rand, start_ts, end_ts), now);
    assert!(d_rand.block(now).commitment_locked);
    d_rand.refuse(
        Request::set_settings(make!(
            Settings, ..d_rand.p.settings.clone(), warning_minutes: vec![],
        )),
        now,
        ErrorCode::Locked,
    );

    // Unlock settings via Random challenge, then shrinking warning_minutes succeeds.
    let ch = d_rand.ok(Request::challenge(&id_rand, UnlockScope::Settings), now);
    let text = ch.as_str().unwrap().to_string();
    let typed_at = now + min_typing_seconds(text.chars().count()) + 1.0;
    d_rand.ok(
        Request::unlock(id_rand, text, UnlockScope::Settings),
        typed_at,
    );
    assert!(!d_rand.block(typed_at).commitment_locked);
    d_rand.ok(
        Request::set_settings(make!(
            Settings, ..d_rand.p.settings.clone(), warning_minutes: vec![],
        )),
        typed_at,
    );
    assert!(d_rand.p.settings.warning_minutes.is_empty());
}

#[test]
fn metering_and_block_page_settings_guarded_when_locked_active_metering_or_frozen() {
    let base_settings = make!(
        Settings, idle_timeout_minutes: 0, foreground_app_metering: false,
        block_message: "Stay focused", block_quotes: ["Deep work"],
        redirect_url: "https://tasks.example.com",
    );

    let weakening_cases = |base: &Settings| {
        vec![
            (
                "enable idle timeout",
                make!(Settings, ..base.clone(), idle_timeout_minutes: 5),
            ),
            (
                "enable foreground app metering",
                make!(Settings, ..base.clone(), foreground_app_metering: true),
            ),
            (
                "change block message",
                make!(Settings, ..base.clone(), block_message: "Different message"),
            ),
            (
                "change block quotes",
                make!(Settings, ..base.clone(), block_quotes: ["Other quote"]),
            ),
            (
                "change redirect URL",
                make!(Settings, ..base.clone(), redirect_url: "https://other.example.com"),
            ),
        ]
    };

    let assert_all_weakening_rejected = |d: &mut Daemon, base: &Settings, now: f64, ctx: &str| {
        for (label, candidate) in weakening_cases(base) {
            let r = d.handle(Request::set_settings(candidate), now);
            assert!(
                !r.ok && r.error_code == Some(ErrorCode::Locked),
                "{ctx}: expected {label} to be rejected as Locked, got {r:?}"
            );
        }
    };

    // 1. Locked block (protected with Strict lock).
    let (mut d_locked, _) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + DAY));
    d_locked.p.settings = base_settings.clone();
    assert_all_weakening_rejected(&mut d_locked, &base_settings, T, "locked block");

    // 2. Active unlocked block.
    let (mut d_active, id_active) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::None));
    d_active.p.settings = base_settings.clone();
    d_active.ok(Request::start(id_active, 30), T);
    assert_all_weakening_rejected(&mut d_active, &base_settings, T + 1.0, "active block");

    // 3. Usage-metering-protected unlocked block (not yet exhausted / not in window).
    let (mut d_metered, _) = daemon(make!(
        BlockConfig, ..sites(), lock: LockKind::None, usage_limit_enabled: true,
        usage_limit_minutes: 30,
    ));
    d_metered.p.settings = base_settings.clone();
    let today = deepwork_core::model::today_key_in(T, &d_metered.effective_zone());
    d_metered.p.blocks[0].rt.usage_used.insert(today, 60.0);
    assert!(!d_metered.p.blocks[0].in_window(T));
    assert!(d_metered.p.blocks[0].usage_metering_protected_in(T, &d_metered.effective_zone()));
    assert_all_weakening_rejected(
        &mut d_metered,
        &base_settings,
        T,
        "usage-metering-protected block",
    );

    // Also verify shrinking a positive idle_timeout_minutes is rejected while
    // strengthening (increasing timeout, setting to 0, turning off foreground
    // metering) is allowed.
    d_metered.p.settings.idle_timeout_minutes = 10;
    d_metered.p.settings.foreground_app_metering = true;
    let r_shrink = d_metered.handle(
        Request::set_settings(make!(
            Settings, ..d_metered.p.settings.clone(), idle_timeout_minutes: 3,
        )),
        T,
    );
    assert!(!r_shrink.ok && r_shrink.error_code == Some(ErrorCode::Locked));

    d_metered.ok(
        Request::set_settings(make!(
            Settings, ..d_metered.p.settings.clone(), idle_timeout_minutes: 20,
        )),
        T,
    );

    d_metered.ok(
        Request::set_settings(make!(
            Settings, ..d_metered.p.settings.clone(), idle_timeout_minutes: 0,
            foreground_app_metering: false,
        )),
        T,
    );

    // 4. Frozen daemon with no blocks.
    let mut d_frozen = Daemon::booted("boot-1", make!(Persisted, settings: base_settings.clone()));
    d_frozen.ok(Request::Freeze { minutes: 10 }, T);
    assert_all_weakening_rejected(&mut d_frozen, &base_settings, T + 1.0, "frozen");

    // 5. Idle daemon (not locked, active, usage-metering-protected, or frozen)
    // allows all metering and global block-page edits.
    let mut d_idle = Daemon::booted("boot-1", make!(Persisted, settings: base_settings.clone()));
    for (_, candidate) in weakening_cases(&base_settings) {
        d_idle.ok(Request::set_settings(candidate), T);
        d_idle.p.settings = base_settings.clone();
    }
}

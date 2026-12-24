use super::*;

#[test]
fn protection_date_follows_the_lock_type() {
    let protect = |lock| BlockConfig {
        lock,
        protect_until: T + 7.0 * DAY,
        ..sites()
    };
    let off = |d: &Daemon| {
        let mut c = (*d.p.blocks[0].config).clone();
        c.protect_until = 0.0;
        c
    };

    // A date needs a lock.
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let r = d.handle(
        Request::CreateBlock {
            config: protect(LockKind::None),
            password: None,
        },
        T,
    );
    assert!(!r.ok);

    // Random text: protected even while off, until the text is typed.
    let (mut d, id) = daemon_with(protect(LockKind::Random), None);
    assert!(d.status(T).blocks[0].locked && d.status(T).blocks[0].protected);
    let upd = |c: BlockConfig| Request::UpdateBlock {
        id: id.clone(),
        config: c,
        password: None,
    };
    assert!(!d.handle(upd(off(&d)), T).ok);
    assert!(!d.handle(Request::DeleteBlock { id: id.clone() }, T).ok);
    let text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Settings,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: text,
                scope: UnlockScope::Settings,
            },
            T + 10.0
        )
        .ok
    );
    d.tick(T + 11.0, 1.0, 1.0); // the unlock survives a tick outside any window
    assert!(
        d.handle(upd(off(&d)), T + 12.0).ok,
        "can remove the date after unlocking"
    );

    // Unlocking without changing anything: protection comes back.
    let (mut d, id) = daemon_with(protect(LockKind::Random), None);
    let text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Settings,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: text,
                scope: UnlockScope::Settings,
            },
            T + 10.0,
        )
        .ok
    );
    assert!(!d.status(T + 60.0).blocks[0].locked);
    d.tick(T + 16.0 * 60.0, 1.0, 1.0);
    assert!(d.status(T + 16.0 * 60.0).blocks[0].locked);

    // Password.
    let (password, wrong) = test_password();
    let (mut d, id) = daemon_with(protect(LockKind::Password), Some(&password));
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: wrong,
                scope: UnlockScope::Settings,
            },
            T
        )
        .ok
    );
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: password,
                scope: UnlockScope::Settings,
            },
            T
        )
        .ok
    );
    assert!(!d.status(T + 1.0).blocks[0].locked);

    // Strict: no way out until the date.
    let (mut d, id) = daemon_with(protect(LockKind::Strict), None);
    let r = d.handle(
        Request::UnlockChallenge {
            id: id.clone(),
            scope: UnlockScope::Settings,
        },
        T,
    );
    assert!(!r.ok && r.error.unwrap().contains("protected until"));
    assert!(d.status(T + 7.0 * DAY - 1.0).blocks[0].locked);
    assert!(!d.status(T + 7.0 * DAY + 1.0).blocks[0].locked);

    // Until restart: lifts after a reboot.
    let (d, _) = daemon_with(protect(LockKind::Restart), None);
    assert!(d.status(T).blocks[0].locked);
    let json = serde_json::to_string(&d.p).unwrap();
    let d2 = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-2".into(),
        Capabilities::all("test"),
    );
    assert!(!d2.status(T).blocks[0].locked);
}

#[test]
fn settings_follow_the_lock_type() {
    let on = Settings {
        block_doh: true,
        https_filter: true,
        ..Settings::default()
    };
    let off = Settings {
        block_doh: false,
        https_filter: false,
        ..Settings::default()
    };
    let set = |d: &mut Daemon, s: &Settings, t: f64| {
        d.handle(
            Request::SetSettings {
                settings: s.clone(),
            },
            t,
        )
        .ok
    };

    // No lock: protections cannot be weakened while actively enforcing,
    // and can be changed again once the block is stopped.
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            ..sites()
        },
        None,
    );
    set(&mut d, &on, T);
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 30,
            pomodoro: None,
        },
        T,
    );
    let r = d.handle(
        Request::SetSettings {
            settings: off.clone(),
        },
        T + 1.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, T + 2.0)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(Request::StopBlock { id }, T + 2.0 + EXIT_COOLDOWN_SECONDS)
            .ok
    );
    assert!(set(&mut d, &off, T + 3.0 + EXIT_COOLDOWN_SECONDS));

    // Random text: locked until unlocked; still protected while enforcing, then free once stopped.
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 8,
            ..sites()
        },
        None,
    );
    set(&mut d, &on, T);
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 30,
            pomodoro: None,
        },
        T,
    );
    assert!(!set(&mut d, &off, T + 1.0));
    assert!(
        set(&mut d, &on, T + 1.0),
        "turning things on is always allowed"
    );
    let text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 2.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: text,
                scope: UnlockScope::Session,
            },
            T + 10.0
        )
        .ok
    );
    assert!(
        !set(&mut d, &off, T + 11.0),
        "still enforcing even after unlock"
    );
    assert!(d.handle(Request::StopBlock { id }, T + 12.0).ok);
    assert!(set(&mut d, &off, T + 13.0));

    // Strict: locked until the block is over.
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    set(&mut d, &on, T);
    d.handle(
        Request::StartBlock {
            id,
            minutes: 30,
            pomodoro: None,
        },
        T,
    );
    assert!(!set(&mut d, &off, T + 60.0));
    d.tick(T + 1801.0, 1.0, 1.0);
    assert!(set(&mut d, &off, T + 1801.0));
}

#[test]
fn locked_schedule_can_only_change_when_off() {
    let cfg = BlockConfig {
        schedule: window_around_t(),
        schedule_enabled: true,
        lock: LockKind::Strict,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, None);
    d.tick(T, 1.0, 1.0);
    let mut off = (*d.p.blocks[0].config).clone();
    off.schedule_enabled = false;
    let upd = |off: &BlockConfig| Request::UpdateBlock {
        id: id.clone(),
        config: off.clone(),
        password: None,
    };
    // during the window: no turning off, stopping or deleting
    assert!(!d.handle(upd(&off), T).ok);
    assert!(!d.handle(Request::StopBlock { id: id.clone() }, T).ok);
    assert!(!d.handle(Request::DeleteBlock { id: id.clone() }, T).ok);
    let mut shorter = (*d.p.blocks[0].config).clone();
    shorter.schedule[0][1] -= 30;
    assert!(!d.handle(upd(&shorter), T).ok);
    // after the window: anything goes
    let after = T + 3601.0;
    d.tick(after, 3601.0, 3601.0);
    assert!(d.handle(upd(&off), after).ok);
    assert!(!d.p.blocks[0].config.schedule_enabled);
}

#[test]
fn empty_block_cannot_start() {
    let (mut d, id) = daemon_with(BlockConfig::default(), None);
    assert!(
        !d.handle(
            Request::StartBlock {
                id,
                minutes: 30,
                pomodoro: None
            },
            T
        )
        .ok
    );
}

#[test]
fn unsupported_features_are_refused() {
    let caps = Capabilities {
        os: "Plan 9".into(),
        websites: true,
        ..Default::default()
    };
    let mut d = Daemon::new(Persisted::default(), "b".into(), caps);
    let create = |d: &mut Daemon, cfg| {
        d.handle(
            Request::CreateBlock {
                config: cfg,
                password: None,
            },
            T,
        )
    };
    let r = create(
        &mut d,
        BlockConfig {
            lock: LockKind::Hardcore,
            ..sites()
        },
    );
    assert_eq!(
        r.error.as_deref(),
        Some("The “Hardcore” lock isn't available on Plan 9 yet")
    );
    assert!(
        !create(
            &mut d,
            BlockConfig {
                lock: LockKind::Restart,
                ..sites()
            }
        )
        .ok
    );
    assert!(
        !create(
            &mut d,
            BlockConfig {
                apps: vec!["steam".into()],
                ..sites()
            }
        )
        .ok
    );
    assert!(
        create(
            &mut d,
            BlockConfig {
                lock: LockKind::Strict,
                ..sites()
            }
        )
        .ok
    );
    assert!(!d.handle(Request::Freeze { minutes: 5 }, T).ok);
    assert_eq!(d.status(T).capabilities.os, "Plan 9");
}

#[test]
fn freeze_limits() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    assert!(!d.handle(Request::Freeze { minutes: 0 }, T).ok);
    assert!(!d.handle(Request::Freeze { minutes: 13 * 60 }, T).ok);
    assert!(d.handle(Request::Freeze { minutes: 5 }, T).ok);
    assert!(d.tick(T + 1.0, 1.0, 1.0).frozen);
    assert!(!d.tick(T + 301.0, 1.0, 1.0).frozen);
}

#[test]
fn stopping_scheduled_block_skips_window() {
    let cfg = BlockConfig {
        schedule: vec![[0, deepwork_core::model::WEEK_MINUTES]],
        schedule_enabled: true,
        lock: LockKind::None,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, None);
    assert!(!d.tick(T, 1.0, 1.0).domains.is_empty());
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, T)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(Request::StopBlock { id }, T + EXIT_COOLDOWN_SECONDS)
            .ok
    );
    assert!(
        d.tick(T + EXIT_COOLDOWN_SECONDS + 1.0, 1.0, 1.0)
            .domains
            .is_empty()
    );
    assert!(
        !d.tick(T + EXIT_COOLDOWN_SECONDS + DAY + 1.0, 1.0, 1.0)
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
    let cfg = BlockConfig {
        name: "Heptabase only".into(),
        apps: vec![ALLOWED.into()],
        app_mode: AppMode::Allow,
        ..Default::default()
    };
    let (mut d, id) = daemon_with(cfg.clone(), None);
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 10,
                pomodoro: None
            },
            T
        )
        .ok,
        "allowing some apps is enough to start"
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(plan.apps.block.is_empty());
    assert_eq!(
        plan.apps.allow_only,
        vec![(vec![ALLOWED.to_string()], "Heptabase only".to_string())]
    );

    // Where apps can't be told apart from the rest, it's refused.
    let mut caps = Capabilities::all("test");
    caps.app_allowlist = false;
    let mut d = Daemon::new(Persisted::default(), "boot-1".into(), caps);
    let r = d.handle(
        Request::CreateBlock {
            config: cfg.clone(),
            password: None,
        },
        T,
    );
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("isn't available"));

    // Locked allow-only block refuses adding apps with an accurate hint.
    let mut locked_cfg = cfg;
    locked_cfg.lock = LockKind::Strict;
    let (mut d, id) = daemon_with(locked_cfg.clone(), None);
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            T
        )
        .ok
    );
    let mut more = locked_cfg;
    more.apps.push(
        if cfg!(target_os = "linux") {
            "/usr/bin/firefox"
        } else {
            "firefox"
        }
        .into(),
    );
    let r = d.handle(
        Request::UpdateBlock {
            id,
            config: more,
            password: None,
        },
        T + STRICT_UNDO_GRACE + 1.0,
    );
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
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );

    let r1 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "B1".into(),
                websites: make_sites("a", 20_000),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r1.ok, "{:?}", r1.error);

    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "B2".into(),
                websites: make_sites("b", 20_000),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r2.ok, "{:?}", r2.error);

    let remaining = MAX_TOTAL_WEBSITES - 40_000;
    let too_many = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "B3".into(),
                websites: make_sites("c", remaining + 1),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(!too_many.ok);
    assert_eq!(too_many.error_code, Some(ErrorCode::InvalidInput));
    assert!(
        too_many
            .error
            .unwrap()
            .contains(&MAX_TOTAL_WEBSITES.to_string())
    );

    let exact = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "B3".into(),
                websites: make_sites("c", remaining),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(exact.ok, "{:?}", exact.error);
    let b3_id = exact.data.as_str().unwrap().to_string();

    let over_update = d.handle(
        Request::UpdateBlock {
            id: b3_id.clone(),
            config: BlockConfig {
                name: "B3".into(),
                websites: make_sites("c", remaining + 1),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(!over_update.ok);
    assert_eq!(over_update.error_code, Some(ErrorCode::InvalidInput));

    let same_count_update = d.handle(
        Request::UpdateBlock {
            id: b3_id.clone(),
            config: BlockConfig {
                name: "B3 renamed".into(),
                websites: make_sites("c", remaining),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(same_count_update.ok, "{:?}", same_count_update.error);

    let reduced_update = d.handle(
        Request::UpdateBlock {
            id: b3_id,
            config: BlockConfig {
                name: "B3 smaller".into(),
                websites: make_sites("c", remaining - 1),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(reduced_update.ok, "{:?}", reduced_update.error);
}

#[test]
fn legacy_over_cap_state_loads_and_allows_non_increasing_updates() {
    let make_sites = |prefix: &str, n: usize| -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i}.example")).collect()
    };
    let blocks: Vec<Block> = ["a", "b", "c"]
        .into_iter()
        .map(|p| {
            Block::new(BlockConfig {
                name: p.into(),
                websites: make_sites(p, 20_000),
                ..Default::default()
            })
        })
        .collect();
    let b0_id = blocks[0].id.clone();
    let persisted = Persisted {
        blocks,
        ..Default::default()
    };
    let mut d = Daemon::new(persisted, "boot-1".into(), Capabilities::all("test"));
    assert_eq!(d.p.blocks.len(), 3);

    // Keeping the website count unchanged is allowed even when already over cap.
    let same = d.handle(
        Request::UpdateBlock {
            id: b0_id.clone(),
            config: BlockConfig {
                name: "a-renamed".into(),
                websites: make_sites("a", 20_000),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(same.ok, "{:?}", same.error);

    // Reducing websites is allowed even if the new total still exceeds the cap.
    let reduced = d.handle(
        Request::UpdateBlock {
            id: b0_id.clone(),
            config: BlockConfig {
                name: "a-reduced".into(),
                websites: make_sites("a", 19_000),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(reduced.ok, "{:?}", reduced.error);

    // Increasing websites while over cap is rejected.
    let increased = d.handle(
        Request::UpdateBlock {
            id: b0_id,
            config: BlockConfig {
                name: "a-increased".into(),
                websites: make_sites("a", 19_001),
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(!increased.ok);
    assert_eq!(increased.error_code, Some(ErrorCode::InvalidInput));

    // App-only block with no websites still works; adding websites does not.
    let app_only = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Apps".into(),
                apps: vec!["steam".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(app_only.ok, "{:?}", app_only.error);

    let with_site = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Extra".into(),
                websites: vec!["extra.example".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(!with_site.ok);
    assert_eq!(with_site.error_code, Some(ErrorCode::InvalidInput));
}

#[test]
fn freeze_blocks_mutations_and_allows_safe_requests() {
    let cfg = BlockConfig {
        lock: LockKind::Random,
        allowance_minutes: 10,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg.clone(), None);
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    // Start a break before the freeze so we can verify EndBreak is still allowed during freeze.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 1.0,
        )
        .ok
    );

    // Freeze for 10 minutes.
    assert!(d.handle(Request::Freeze { minutes: 10 }, T + 2.0).ok);

    let now = T + 3.0;
    // All mutating block commands must be rejected with ErrorCode::Locked during a freeze.
    let upd = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: BlockConfig {
                websites: vec!["reddit.com".into(), "x.com".into()],
                ..cfg.clone()
            },
            password: None,
        },
        now,
    );
    assert!(!upd.ok);
    assert_eq!(upd.error_code, Some(ErrorCode::Locked));

    let del = d.handle(Request::DeleteBlock { id: id.clone() }, now);
    assert!(!del.ok);
    assert_eq!(del.error_code, Some(ErrorCode::Locked));

    let stop = d.handle(Request::StopBlock { id: id.clone() }, now);
    assert!(!stop.ok);
    assert_eq!(stop.error_code, Some(ErrorCode::Locked));

    let chal = d.handle(
        Request::UnlockChallenge {
            id: id.clone(),
            scope: UnlockScope::Session,
        },
        now,
    );
    assert!(!chal.ok);
    assert_eq!(chal.error_code, Some(ErrorCode::Locked));

    let unlock = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: "anything".into(),
            scope: UnlockScope::Session,
        },
        now,
    );
    assert!(!unlock.ok);
    assert_eq!(unlock.error_code, Some(ErrorCode::Locked));

    let cooldown_unlock = d.handle(Request::RequestCooldownUnlock { id: id.clone() }, now);
    assert!(!cooldown_unlock.ok);
    assert_eq!(cooldown_unlock.error_code, Some(ErrorCode::Locked));
    assert!(
        cooldown_unlock
            .error
            .as_deref()
            .is_some_and(|e| e.contains("freeze")),
        "unexpected error: {:?}",
        cooldown_unlock.error
    );

    // Safe / read-only / tightening requests continue to work during a freeze.
    assert!(d.handle(Request::Ping, now).ok);
    assert!(
        d.handle(
            Request::Status {
                known_config_version: None
            },
            now
        )
        .ok
    );
    assert!(d.handle(Request::Events { since: 0 }, now).ok);
    assert!(
        d.handle(
            Request::Stats {
                days: 7,
                start_date: None,
                end_date: None,
                block_id: None,
            },
            now
        )
        .ok
    );
    assert!(d.handle(Request::EndBreak { id: id.clone() }, now).ok);

    // TakeBreak must still be rejected while frozen (now that the block is no longer paused).
    let brk = d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 2,
        },
        now + 1.0,
    );
    assert!(!brk.ok);
    assert_eq!(brk.error_code, Some(ErrorCode::Locked));

    // CreateBlock, StartBlock, and extending Freeze remain allowed.
    let created = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Extra".into(),
                websites: vec!["example.com".into()],
                ..Default::default()
            },
            password: None,
        },
        now + 1.0,
    );
    assert!(created.ok);
    let extra_id = created.data.as_str().unwrap().to_string();
    assert!(
        d.handle(
            Request::StartBlock {
                id: extra_id.clone(),
                minutes: 5,
                pomodoro: None,
            },
            now + 1.0,
        )
        .ok
    );
    assert!(d.handle(Request::Freeze { minutes: 15 }, now + 1.0).ok);

    // Once the freeze expires, mutations succeed again.
    let after = now + 1.0 + 16.0 * 60.0;
    assert!(
        d.handle(
            Request::StopBlock {
                id: extra_id.clone(),
            },
            after,
        )
        .ok
    );
    assert!(d.handle(Request::DeleteBlock { id: extra_id }, after).ok);
}

#[test]
fn unlocked_active_stop_and_delete_require_cooldown_and_can_be_canceled() {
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

    // First StopBlock starts the 30-second cooldown and refuses immediate stop.
    let r = d.handle(Request::StopBlock { id: id.clone() }, T + 5.0);
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    let expected_until = T + 5.0 + EXIT_COOLDOWN_SECONDS;
    assert_eq!(
        d.status(T + 5.0).blocks[0].exit_cooldown_until,
        expected_until
    );
    assert!(d.status(T + 5.0).blocks[0].active);

    // Retrying before expiry refuses without resetting the deadline.
    let r2 = d.handle(Request::StopBlock { id: id.clone() }, T + 15.0);
    assert!(!r2.ok);
    assert_eq!(r2.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(
        d.status(T + 15.0).blocks[0].exit_cooldown_until,
        expected_until
    );

    // Canceling clears the pending cooldown.
    assert!(
        d.handle(Request::CancelExit { id: id.clone() }, T + 20.0)
            .ok
    );
    assert_eq!(d.status(T + 20.0).blocks[0].exit_cooldown_until, 0.0);

    // After canceling, stopping at the old deadline starts a fresh cooldown.
    let r3 = d.handle(Request::StopBlock { id: id.clone() }, expected_until + 1.0);
    assert_eq!(r3.error_code, Some(ErrorCode::Cooldown));
    let new_until = expected_until + 1.0 + EXIT_COOLDOWN_SECONDS;
    assert_eq!(
        d.status(expected_until + 1.0).blocks[0].exit_cooldown_until,
        new_until
    );

    // Once the fresh cooldown expires, StopBlock succeeds.
    assert!(
        d.handle(Request::StopBlock { id: id.clone() }, new_until)
            .ok
    );
    assert!(!d.status(new_until).blocks[0].active);
    assert_eq!(d.status(new_until).blocks[0].exit_cooldown_until, 0.0);

    // Restart and test DeleteBlock cooldown.
    let t2 = new_until + 10.0;
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            t2
        )
        .ok
    );
    let del1 = d.handle(Request::DeleteBlock { id: id.clone() }, t2 + 1.0);
    assert!(!del1.ok);
    assert_eq!(del1.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.p.blocks.len(), 1);

    let del2 = d.handle(
        Request::DeleteBlock { id: id.clone() },
        t2 + 1.0 + EXIT_COOLDOWN_SECONDS,
    );
    assert!(del2.ok);
    assert!(d.p.blocks.is_empty());
}

#[test]
fn extend_exit_extends_ready_window_repeatedly_and_rejects_early_or_expired() {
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
            T
        )
        .ok
    );

    // Calling ExtendExit before any cooldown starts is refused with Cooldown.
    let early0 = d.handle(Request::ExtendExit { id: id.clone() }, T + 1.0);
    assert!(!early0.ok);
    assert_eq!(early0.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.status(T + 1.0).blocks[0].exit_cooldown_until, 0.0);

    // Start the 30-second exit cooldown.
    let start_resp = d.handle(Request::StopBlock { id: id.clone() }, T + 5.0);
    assert!(!start_resp.ok);
    assert_eq!(start_resp.error_code, Some(ErrorCode::Cooldown));
    let expected_until = T + 5.0 + EXIT_COOLDOWN_SECONDS;

    // Calling ExtendExit while the 30-second cooldown is still running is refused
    // and does not bypass or alter the deadline.
    let early1 = d.handle(Request::ExtendExit { id: id.clone() }, T + 15.0);
    assert!(!early1.ok);
    assert_eq!(early1.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(
        d.status(T + 15.0).blocks[0].exit_cooldown_until,
        expected_until
    );

    // Once ready, ExtendExit can extend the grace window at least 10 times without
    // restarting the 30-second cooldown.
    let mut now = expected_until;
    for i in 0..10 {
        now += EXIT_COOLDOWN_GRACE - 30.0;
        let ext = d.handle(Request::ExtendExit { id: id.clone() }, now);
        assert!(ext.ok, "extension {i} should succeed: {:?}", ext.error);
        assert_eq!(d.status(now).blocks[0].exit_cooldown_until, now);
    }

    // After the grace window expires past the last extension, ExtendExit is refused.
    let expired_at = now + EXIT_COOLDOWN_GRACE + 1.0;
    let late = d.handle(Request::ExtendExit { id: id.clone() }, expired_at);
    assert!(!late.ok);
    assert_eq!(late.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.status(expired_at).blocks[0].exit_cooldown_until, 0.0);

    // Starting a new cooldown, reaching ready, extending once, and then stopping succeeds.
    let restart = d.handle(Request::StopBlock { id: id.clone() }, expired_at + 1.0);
    assert_eq!(restart.error_code, Some(ErrorCode::Cooldown));
    let ready_at = expired_at + 1.0 + EXIT_COOLDOWN_SECONDS;
    let ext_at = ready_at + EXIT_COOLDOWN_GRACE - 10.0;
    assert!(d.handle(Request::ExtendExit { id: id.clone() }, ext_at).ok);
    let stop_at = ext_at + EXIT_COOLDOWN_GRACE - 10.0;
    assert!(d.handle(Request::StopBlock { id }, stop_at).ok);
    assert!(!d.status(stop_at).blocks[0].active);
}

#[test]
fn set_settings_refuses_weakening_while_unlocked_block_is_active_including_on_break() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            allowance_minutes: 15,
            ..sites()
        },
        None,
    );
    let on = Settings {
        block_doh: true,
        https_filter: true,
        ..Settings::default()
    };
    let off_doh = Settings {
        block_doh: false,
        https_filter: true,
        ..Settings::default()
    };
    let off_https = Settings {
        block_doh: true,
        https_filter: false,
        ..Settings::default()
    };
    assert!(d.handle(Request::SetSettings { settings: on }, T).ok);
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

    // Both block_doh and https_filter cannot be weakened while actively enforcing.
    let r1 = d.handle(
        Request::SetSettings {
            settings: off_doh.clone(),
        },
        T + 1.0,
    );
    assert!(!r1.ok);
    assert_eq!(r1.error_code, Some(ErrorCode::Locked));

    let r2 = d.handle(
        Request::SetSettings {
            settings: off_https.clone(),
        },
        T + 1.0,
    );
    assert!(!r2.ok);
    assert_eq!(r2.error_code, Some(ErrorCode::Locked));

    // Taking a break on an active unlocked block requires its own 30-second cooldown.
    let br1 = d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 5,
        },
        T + 2.0,
    );
    assert!(!br1.ok);
    assert_eq!(br1.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(
        d.status(T + 2.0).blocks[0].exit_cooldown_action,
        Some(ExitCooldownAction::Break)
    );
    let break_ready = T + 2.0 + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break_ready,
        )
        .ok
    );
    assert!(d.status(break_ready + 1.0).blocks[0].on_break);
    assert!(!d.status(break_ready + 1.0).blocks[0].enforcing);
    assert!(d.status(break_ready + 1.0).blocks[0].active);

    // Global network protections stay locked while the block is in its active window, even on break.
    let r3 = d.handle(
        Request::SetSettings { settings: off_doh },
        break_ready + 1.0,
    );
    assert!(!r3.ok);
    assert_eq!(r3.error_code, Some(ErrorCode::Locked));

    let r4 = d.handle(
        Request::SetSettings {
            settings: off_https.clone(),
        },
        break_ready + 1.0,
    );
    assert!(!r4.ok);
    assert_eq!(r4.error_code, Some(ErrorCode::Locked));

    // Once the block is stopped (no longer in its active window), weakening settings succeeds.
    let stop_arm = break_ready + 2.0;
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, stop_arm)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    let stop_done = stop_arm + EXIT_COOLDOWN_SECONDS;
    assert!(d.handle(Request::StopBlock { id }, stop_done).ok);
    assert!(
        d.handle(
            Request::SetSettings {
                settings: off_https,
            },
            stop_done + 1.0,
        )
        .ok
    );
}

#[test]
fn unlocked_active_weakening_update_requires_cooldown_and_respects_grace_window() {
    let base = BlockConfig {
        lock: LockKind::None,
        websites: vec!["reddit.com".into(), "news.ycombinator.com".into()],
        allowance_minutes: 0,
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

    // Strengthening edits (adding a website) succeed immediately with no cooldown.
    let mut stronger = base.clone();
    stronger.websites.push("youtube.com".into());
    let r_strong = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: stronger.clone(),
            password: None,
        },
        T + 1.0,
    );
    assert!(r_strong.ok, "{:?}", r_strong.error);
    assert_eq!(d.status(T + 1.0).blocks[0].exit_cooldown_until, 0.0);
    assert_eq!(d.status(T + 1.0).blocks[0].exit_cooldown_action, None);

    // Weakening edits (removing a website) require a 30-second Update cooldown.
    let mut weaker = stronger.clone();
    weaker.websites.retain(|w| w != "reddit.com");
    let r1 = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: weaker.clone(),
            password: None,
        },
        T + 5.0,
    );
    assert!(!r1.ok);
    assert_eq!(r1.error_code, Some(ErrorCode::Cooldown));
    let expected_until = T + 5.0 + EXIT_COOLDOWN_SECONDS;
    let st = d.status(T + 5.0);
    assert_eq!(st.blocks[0].exit_cooldown_until, expected_until);
    assert_eq!(
        st.blocks[0].exit_cooldown_action,
        Some(ExitCooldownAction::Update)
    );

    // Waiting past the 60-second grace window expires the cooldown; advance_blocks clears it.
    let expired_at = expected_until + EXIT_COOLDOWN_GRACE + 1.0;
    d.tick(expired_at, 1.0, 1.0);
    assert_eq!(d.status(expired_at).blocks[0].exit_cooldown_until, 0.0);
    assert_eq!(d.status(expired_at).blocks[0].exit_cooldown_action, None);

    // Retrying after grace expiry starts a fresh 30-second cooldown.
    let r2 = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: weaker.clone(),
            password: None,
        },
        expired_at,
    );
    assert!(!r2.ok);
    assert_eq!(r2.error_code, Some(ErrorCode::Cooldown));
    let new_until = expired_at + EXIT_COOLDOWN_SECONDS;

    // Confirming within the 60-second grace window succeeds and applies the weakening edit.
    let r3 = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: weaker.clone(),
            password: None,
        },
        new_until + 10.0,
    );
    assert!(r3.ok, "{:?}", r3.error);
    assert!(
        !d.p.blocks[0]
            .config
            .websites
            .contains(&"reddit.com".to_string())
    );
    assert_eq!(
        d.status(new_until + 10.0).blocks[0].exit_cooldown_until,
        0.0
    );
}

#[test]
fn per_action_exit_cooldowns_are_isolated() {
    let base = BlockConfig {
        lock: LockKind::None,
        websites: vec!["reddit.com".into(), "youtube.com".into()],
        allowance_minutes: 10,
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

    // Arm StopBlock at T + 1.0; it becomes ready at T + 31.0.
    let r_stop = d.handle(Request::StopBlock { id: id.clone() }, T + 1.0);
    assert_eq!(r_stop.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(
        d.status(T + 1.0).blocks[0].exit_cooldown_action,
        Some(ExitCooldownAction::Stop)
    );

    let stop_ready = T + 1.0 + EXIT_COOLDOWN_SECONDS;

    // Even though Stop is ready, Delete, weakening Update, and TakeBreak must each require their own cooldown.
    let r_del = d.handle(Request::DeleteBlock { id: id.clone() }, stop_ready);
    assert!(!r_del.ok);
    assert_eq!(r_del.error_code, Some(ErrorCode::Cooldown));

    let mut weaker = base.clone();
    weaker.websites.retain(|w| w != "reddit.com");
    let r_upd = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: weaker,
            password: None,
        },
        stop_ready + 1.0,
    );
    assert!(!r_upd.ok);
    assert_eq!(r_upd.error_code, Some(ErrorCode::Cooldown));

    let r_brk = d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 5,
        },
        stop_ready + 2.0,
    );
    assert!(!r_brk.ok);
    assert_eq!(r_brk.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(
        d.status(stop_ready + 2.0).blocks[0].exit_cooldown_action,
        Some(ExitCooldownAction::Break)
    );

    // StopBlock itself still succeeds within its own grace window.
    assert!(
        d.handle(Request::StopBlock { id: id.clone() }, stop_ready + 3.0)
            .ok
    );
    assert!(!d.status(stop_ready + 3.0).blocks[0].active);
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
    let (mut d, strict_id) = daemon_with(
        BlockConfig {
            name: "StrictFocus".into(),
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    let hc_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "HardcoreFocus".into(),
                    lock: LockKind::Hardcore,
                    apps: vec!["steam".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();

    // Start Strict block: blocking starts immediately, undo grace lasts 60s.
    assert!(
        d.handle(
            Request::StartBlock {
                id: strict_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert!(d.tick(T + 10.0, 1.0, 1.0).domains.contains("reddit.com"));
    assert!(!d.status(T + 10.0).blocks[0].locked);
    assert_eq!(
        d.status(T + 10.0).blocks[0].undo_grace_until,
        T + STRICT_UNDO_GRACE
    );
    // Stopping within 60 seconds succeeds.
    assert!(
        d.handle(
            Request::StopBlock {
                id: strict_id.clone()
            },
            T + 30.0
        )
        .ok
    );
    assert!(d.tick(T + 31.0, 1.0, 1.0).domains.is_empty());

    // Start again and let 60s grace expire: stopping after grace fails with Locked.
    assert!(
        d.handle(
            Request::StartBlock {
                id: strict_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T + 100.0,
        )
        .ok
    );
    let after = T + 100.0 + STRICT_UNDO_GRACE + 1.0;
    assert!(d.status(after).blocks[0].locked);
    assert_eq!(d.status(after).blocks[0].undo_grace_until, 0.0);
    let stop = d.handle(
        Request::StopBlock {
            id: strict_id.clone(),
        },
        after,
    );
    assert!(!stop.ok);
    assert_eq!(stop.error_code, Some(ErrorCode::Locked));

    // Extending an already-running strict block does NOT grant a new undo grace window.
    assert!(
        d.handle(
            Request::StartBlock {
                id: strict_id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            after + 10.0,
        )
        .ok
    );
    assert!(d.status(after + 11.0).blocks[0].locked);
    assert_eq!(d.status(after + 11.0).blocks[0].undo_grace_until, 0.0);

    // Hardcore block: admin revocation is deferred during 60s grace, stop succeeds inside grace,
    // and arms after 60s.
    assert!(
        d.handle(
            Request::StartBlock {
                id: hc_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T + 500.0,
        )
        .ok
    );
    let plan_grace = d.tick(T + 530.0, 1.0, 1.0);
    assert_eq!(plan_grace.hardcore_until, 0.0);
    assert!(!plan_grace.block_tunnels);
    assert!(
        d.handle(Request::StopBlock { id: hc_id.clone() }, T + 540.0)
            .ok
    );

    assert!(
        d.handle(
            Request::StartBlock {
                id: hc_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T + 600.0,
        )
        .ok
    );
    let hc_after = T + 600.0 + STRICT_UNDO_GRACE + 1.0;
    let plan_armed = d.tick(hc_after, 1.0, 1.0);
    assert_eq!(plan_armed.hardcore_until, T + 600.0 + 30.0 * 60.0);
    assert!(plan_armed.block_tunnels);
    let hc_stop = d.handle(Request::StopBlock { id: hc_id }, hc_after);
    assert!(!hc_stop.ok);
    assert_eq!(hc_stop.error_code, Some(ErrorCode::Locked));
}

#[test]
fn undo_grace_caps_at_schedule_start_and_ends_on_schedule_or_usage_window() {
    let m = deepwork_core::model::minute_of_week(T) as u32;
    assert!(m + 65 <= WEEK_MINUTES);
    let schedule = vec![[m + 2, m + 62]];

    // 1. Strict block with protect_until: starting 10s before schedule caps grace at
    // schedule start, allows StopBlock before schedule without setting skip_until,
    // and keeps protect_until enforced throughout.
    let (mut d, strict_id) = daemon_with(
        BlockConfig {
            name: "ScheduledStrict".into(),
            lock: LockKind::Strict,
            schedule_enabled: true,
            schedule: schedule.clone(),
            protect_until: T + 7200.0,
            ..sites()
        },
        None,
    );
    let sched_start = d.status(T).blocks[0]
        .next_sched_start
        .expect("upcoming scheduled window");
    let start_at = sched_start - 10.0;

    assert!(
        d.handle(
            Request::StartBlock {
                id: strict_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            start_at,
        )
        .ok
    );
    let during_grace = d.status(start_at + 1.0).blocks[0].clone();
    assert!((during_grace.undo_grace_until - sched_start).abs() < 1e-6);
    assert!(!during_grace.session_locked);
    assert!(during_grace.settings_locked);
    assert!(during_grace.protected);

    // Stopping before the schedule starts cancels only the manual session and
    // does not write skip_until.
    assert!(
        d.handle(
            Request::StopBlock {
                id: strict_id.clone(),
            },
            start_at + 5.0,
        )
        .ok
    );
    assert_eq!(d.p.blocks[0].rt.skip_until, 0.0);
    let at_sched_after_undo = d.status(sched_start).blocks[0].clone();
    assert!(at_sched_after_undo.active);
    assert!(at_sched_after_undo.session_locked);
    assert!(at_sched_after_undo.settings_locked);

    // 2. Starting 10s before schedule and letting the schedule begin:
    // StopBlock fails with Locked once the schedule starts, protect_until stays
    // enforced, and tick clears any superseded undo_grace_until timer.
    let (mut d2, strict2_id) = daemon_with(
        BlockConfig {
            name: "ScheduledStrict2".into(),
            lock: LockKind::Strict,
            schedule_enabled: true,
            schedule: schedule.clone(),
            protect_until: T + 7200.0,
            ..sites()
        },
        None,
    );
    assert!(
        d2.handle(
            Request::StartBlock {
                id: strict2_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            start_at,
        )
        .ok
    );
    let at_sched = d2.status(sched_start).blocks[0].clone();
    assert_eq!(at_sched.undo_grace_until, 0.0);
    assert!(at_sched.session_locked);
    assert!(at_sched.settings_locked);
    assert!(at_sched.protected);
    let stop_at_sched = d2.handle(
        Request::StopBlock {
            id: strict2_id.clone(),
        },
        sched_start,
    );
    assert!(!stop_at_sched.ok);
    assert_eq!(stop_at_sched.error_code, Some(ErrorCode::Locked));
    assert_eq!(d2.p.blocks[0].rt.skip_until, 0.0);

    // Even if undo_grace_until were still in the future (e.g. after a clock jump),
    // tick must clear it and mark runtime_dirty once the schedule is active.
    d2.p.blocks[0].rt.undo_grace_until = sched_start + 30.0;
    d2.runtime_dirty = false;
    d2.tick(sched_start + 1.0, 1.0, 1.0);
    assert_eq!(d2.p.blocks[0].rt.undo_grace_until, 0.0);
    assert!(d2.runtime_dirty);

    // 3. Hardcore block started 10s before schedule: admin revocation stays
    // deferred before schedule start and arms immediately on schedule start.
    let (mut d3, hc_id) = daemon_with(
        BlockConfig {
            name: "ScheduledHardcore".into(),
            lock: LockKind::Hardcore,
            schedule_enabled: true,
            schedule,
            apps: vec!["steam".into()],
            ..Default::default()
        },
        None,
    );
    assert!(
        d3.handle(
            Request::StartBlock {
                id: hc_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            start_at,
        )
        .ok
    );
    assert!((d3.status(start_at + 1.0).blocks[0].undo_grace_until - sched_start).abs() < 1e-6);
    let plan_before = d3.tick(start_at + 5.0, 1.0, 1.0);
    assert_eq!(plan_before.hardcore_until, 0.0);
    assert!(!plan_before.block_tunnels);

    let plan_at_sched = d3.tick(sched_start, 1.0, 1.0);
    assert!(plan_at_sched.hardcore_until > sched_start);
    assert!(plan_at_sched.block_tunnels);
    let hc_stop = d3.handle(Request::StopBlock { id: hc_id }, sched_start);
    assert!(!hc_stop.ok);
    assert_eq!(hc_stop.error_code, Some(ErrorCode::Locked));

    // 4. Clearing skip_until in StartBlock during an overlapping schedule or
    // exhausted daily usage window must not grant undo grace.
    let (mut d4, skipped_sched_id) = daemon_with(
        BlockConfig {
            name: "SkippedSched".into(),
            lock: LockKind::Strict,
            schedule_enabled: true,
            schedule: window_around_t(),
            ..sites()
        },
        None,
    );
    d4.p.blocks[0].rt.skip_until = T + 300.0;
    assert!(
        d4.handle(
            Request::StartBlock {
                id: skipped_sched_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert_eq!(d4.p.blocks[0].rt.skip_until, 0.0);
    assert_eq!(d4.p.blocks[0].rt.undo_grace_until, 0.0);
    let stop_sched = d4.handle(
        Request::StopBlock {
            id: skipped_sched_id,
        },
        T + 1.0,
    );
    assert!(!stop_sched.ok);
    assert_eq!(stop_sched.error_code, Some(ErrorCode::Locked));

    let (mut d5, usage_id) = daemon_with(
        BlockConfig {
            name: "UsageStrict".into(),
            lock: LockKind::Strict,
            usage_limit_enabled: true,
            usage_limit_minutes: 30,
            ..sites()
        },
        None,
    );
    d5.p.blocks[0]
        .rt
        .usage_used
        .insert(today_key(T), 30.0 * 60.0);
    d5.p.blocks[0].rt.skip_until = T + 300.0;
    assert!(
        d5.handle(
            Request::StartBlock {
                id: usage_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert_eq!(d5.p.blocks[0].rt.skip_until, 0.0);
    assert_eq!(d5.p.blocks[0].rt.undo_grace_until, 0.0);
    let stop_usage = d5.handle(Request::StopBlock { id: usage_id }, T + 1.0);
    assert!(!stop_usage.ok);
    assert_eq!(stop_usage.error_code, Some(ErrorCode::Locked));
}

#[test]
fn undo_grace_caps_on_schedule_session_and_ends_on_one_off_window() {
    // 1. Strict block: scheduling a later one-off session leaves undo_grace_until
    // and runtime_dirty unchanged; scheduling a near-term one-off session caps
    // undo_grace_until and marks runtime_dirty.
    let (mut d, strict_id) = daemon_with(
        BlockConfig {
            name: "OneOffStrict".into(),
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: strict_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let initial_grace = T + STRICT_UNDO_GRACE;
    assert_eq!(d.p.blocks[0].rt.undo_grace_until, initial_grace);

    // One-off session starting after undo_grace_until leaves grace and runtime_dirty untouched.
    d.runtime_dirty = false;
    let far_start = initial_grace + 3600.0;
    let far_end = far_start + 1800.0;
    assert!(
        d.handle(
            Request::ScheduleSession {
                id: strict_id.clone(),
                start_ts: far_start,
                end_ts: far_end,
            },
            T + 5.0,
        )
        .ok
    );
    assert_eq!(d.p.blocks[0].rt.undo_grace_until, initial_grace);
    assert!(!d.runtime_dirty);

    // Near-term one-off session starting before undo_grace_until caps grace and marks runtime_dirty.
    let near_start = T + 20.0;
    let near_end = near_start + 1800.0;
    assert!(
        d.handle(
            Request::ScheduleSession {
                id: strict_id.clone(),
                start_ts: near_start,
                end_ts: near_end,
            },
            T + 10.0,
        )
        .ok
    );
    assert_eq!(d.p.blocks[0].rt.undo_grace_until, near_start);
    assert!(d.runtime_dirty);

    let before_one_off = d.status(T + 15.0).blocks[0].clone();
    assert_eq!(before_one_off.undo_grace_until, near_start);
    assert!(!before_one_off.session_locked);
    assert!(before_one_off.commitment_locked);
    assert!(before_one_off.settings_locked);

    // At near_start, undo grace ends immediately, StopBlock is rejected with Locked,
    // and the active one-off session is preserved.
    let at_one_off = d.status(near_start).blocks[0].clone();
    assert_eq!(at_one_off.undo_grace_until, 0.0);
    assert!(at_one_off.session_locked);
    assert!(at_one_off.settings_locked);
    let stop_at_one_off = d.handle(
        Request::StopBlock {
            id: strict_id.clone(),
        },
        near_start,
    );
    assert!(!stop_at_one_off.ok);
    assert_eq!(stop_at_one_off.error_code, Some(ErrorCode::Locked));
    assert!(
        d.p.blocks[0]
            .config
            .one_off_sessions
            .contains(&[near_start, near_end])
    );

    // Even if undo_grace_until were left past near_start (e.g. after a clock jump),
    // StopBlock still rejects and tick clears undo_grace_until and marks runtime_dirty.
    d.p.blocks[0].rt.undo_grace_until = near_start + 30.0;
    let stop_after_jump = d.handle(
        Request::StopBlock {
            id: strict_id.clone(),
        },
        near_start + 1.0,
    );
    assert!(!stop_after_jump.ok);
    assert_eq!(stop_after_jump.error_code, Some(ErrorCode::Locked));
    assert!(
        d.p.blocks[0]
            .config
            .one_off_sessions
            .contains(&[near_start, near_end])
    );
    d.runtime_dirty = false;
    d.tick(near_start + 1.0, 1.0, 1.0);
    assert_eq!(d.p.blocks[0].rt.undo_grace_until, 0.0);
    assert!(d.runtime_dirty);

    // 2. Hardcore block: scheduling a near-term one-off session during undo grace
    // keeps admin revocation deferred before one-off start and arms it immediately
    // at one-off start while rejecting StopBlock and preserving one_off_sessions.
    let (mut d2, hc_id) = daemon_with(
        BlockConfig {
            name: "OneOffHardcore".into(),
            lock: LockKind::Hardcore,
            apps: vec!["steam".into()],
            ..Default::default()
        },
        None,
    );
    assert!(
        d2.handle(
            Request::StartBlock {
                id: hc_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let hc_one_off_start = T + 20.0;
    let hc_one_off_end = hc_one_off_start + 2400.0;
    assert!(
        d2.handle(
            Request::ScheduleSession {
                id: hc_id.clone(),
                start_ts: hc_one_off_start,
                end_ts: hc_one_off_end,
            },
            T + 5.0,
        )
        .ok
    );
    assert_eq!(d2.p.blocks[0].rt.undo_grace_until, hc_one_off_start);
    let plan_before = d2.tick(T + 10.0, 1.0, 1.0);
    assert_eq!(plan_before.hardcore_until, 0.0);
    assert!(!plan_before.block_tunnels);

    let plan_at_one_off = d2.tick(hc_one_off_start, 1.0, 1.0);
    assert_eq!(plan_at_one_off.hardcore_until, hc_one_off_end);
    assert!(plan_at_one_off.block_tunnels);
    let hc_stop = d2.handle(Request::StopBlock { id: hc_id }, hc_one_off_start);
    assert!(!hc_stop.ok);
    assert_eq!(hc_stop.error_code, Some(ErrorCode::Locked));
    assert_eq!(
        d2.p.blocks[0].config.one_off_sessions,
        vec![[hc_one_off_start, hc_one_off_end]]
    );

    // 3. Starting manually during an already-active one-off session must not grant undo grace.
    let (mut d3, active_one_off_id) = daemon_with(
        BlockConfig {
            name: "ActiveOneOffStrict".into(),
            lock: LockKind::Strict,
            one_off_sessions: vec![[T - 60.0, T + 1800.0]],
            ..sites()
        },
        None,
    );
    assert!(
        d3.handle(
            Request::StartBlock {
                id: active_one_off_id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert_eq!(d3.p.blocks[0].rt.undo_grace_until, 0.0);
    let stop_active = d3.handle(
        Request::StopBlock {
            id: active_one_off_id,
        },
        T + 1.0,
    );
    assert!(!stop_active.ok);
    assert_eq!(stop_active.error_code, Some(ErrorCode::Locked));
    assert_eq!(
        d3.p.blocks[0].config.one_off_sessions,
        vec![[T - 60.0, T + 1800.0]]
    );

    // 4. Unlocked (LockKind::None) block can still stop and remove an active one-off session.
    let (mut d4, unlocked_id) = daemon_with(
        BlockConfig {
            name: "UnlockedOneOff".into(),
            lock: LockKind::None,
            one_off_sessions: vec![[T - 60.0, T + 1800.0]],
            ..sites()
        },
        None,
    );
    let first_stop = d4.handle(
        Request::StopBlock {
            id: unlocked_id.clone(),
        },
        T,
    );
    assert!(!first_stop.ok);
    assert_eq!(first_stop.error_code, Some(ErrorCode::Cooldown));
    let confirmed_stop = d4.handle(
        Request::StopBlock { id: unlocked_id },
        T + EXIT_COOLDOWN_SECONDS,
    );
    assert!(confirmed_stop.ok);
    assert!(d4.p.blocks[0].config.one_off_sessions.is_empty());
}

#[test]
fn daemon_rejects_protect_until_beyond_90_days() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let too_far = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                lock: LockKind::Strict,
                protect_until: T + 91.0 * DAY,
                ..sites()
            },
            password: None,
        },
        T,
    );
    assert!(!too_far.ok);
    assert!(too_far.error.unwrap().contains("90 days"));

    let ok = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                lock: LockKind::Strict,
                protect_until: T + 90.0 * DAY,
                ..sites()
            },
            password: None,
        },
        T,
    );
    assert!(ok.ok);
    let id = ok.data.as_str().unwrap().to_string();

    let bad_update = d.handle(
        Request::UpdateBlock {
            id,
            config: BlockConfig {
                lock: LockKind::Strict,
                protect_until: T + 120.0 * DAY,
                ..sites()
            },
            password: None,
        },
        T,
    );
    assert!(!bad_update.ok);
    assert!(bad_update.error.unwrap().contains("90 days"));
}

#[test]
fn website_allowlist_capability_is_enforced() {
    let mut caps = Capabilities::all("TestOS");
    caps.website_allowlist = false;
    let mut d = Daemon::new(Persisted::default(), "b1".into(), caps);
    let resp = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "AllowOnly".into(),
                website_mode: WebsiteMode::Allow,
                websites: vec!["docs.rs".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(!resp.ok);
    assert_eq!(resp.error_code, Some(ErrorCode::Unsupported));
}

#[test]
fn weakening_active_unlocked_block_requires_exit_cooldown() {
    let cfg = BlockConfig {
        name: "Focus".into(),
        websites: vec!["example.com".into(), "news.ycombinator.com".into()],
        apps: vec!["steam".into()],
        lists: vec!["social".into()],
        schedule: vec![[0, WEEK_MINUTES]],
        schedule_enabled: true,
        lock: LockKind::None,
        ..Default::default()
    };
    let (mut d, id) = daemon_with(cfg, None);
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

    // Removing websites requires exit cooldown, does not mutate config before expiry,
    // does not reset the deadline on early retry, and respects CancelExit.
    let mut now = T + 5.0;
    let mut drop_site = (*d.p.blocks[0].config).clone();
    drop_site.websites.retain(|w| w != "example.com");
    let r1 = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: drop_site.clone(),
            password: None,
        },
        now,
    );
    assert!(!r1.ok);
    assert_eq!(r1.error_code, Some(ErrorCode::Cooldown));
    assert!(
        d.p.blocks[0]
            .config
            .websites
            .contains(&"example.com".to_string())
    );
    let expected_until = now + EXIT_COOLDOWN_SECONDS;
    assert_eq!(d.status(now).blocks[0].exit_cooldown_until, expected_until);

    let r2 = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: drop_site.clone(),
            password: None,
        },
        now + 10.0,
    );
    assert!(!r2.ok);
    assert_eq!(r2.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(
        d.status(now + 10.0).blocks[0].exit_cooldown_until,
        expected_until
    );

    assert!(
        d.handle(Request::CancelExit { id: id.clone() }, now + 15.0)
            .ok
    );
    assert_eq!(d.status(now + 15.0).blocks[0].exit_cooldown_until, 0.0);

    // Fresh attempt after cancel starts a new cooldown and succeeds after EXIT_COOLDOWN_SECONDS.
    now = expected_until + 1.0;
    let r3 = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: drop_site.clone(),
            password: None,
        },
        now,
    );
    assert_eq!(r3.error_code, Some(ErrorCode::Cooldown));
    now += EXIT_COOLDOWN_SECONDS;
    let r4 = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: drop_site,
            password: None,
        },
        now,
    );
    assert!(r4.ok, "{:?}", r4.error);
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
        let refused = d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: next.clone(),
                password: None,
            },
            now,
        );
        assert!(!refused.ok);
        assert_eq!(refused.error_code, Some(ErrorCode::Cooldown));

        now += EXIT_COOLDOWN_SECONDS;
        let allowed = d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: next,
                password: None,
            },
            now,
        );
        assert!(allowed.ok, "{:?}", allowed.error);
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
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Unlocked".into(),
            websites: vec!["example.com".into()],
            apps: vec!["steam".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );

    // Inactive unlocked block can be weakened immediately without cooldown.
    let mut inactive_weak = (*d.p.blocks[0].config).clone();
    inactive_weak.apps.clear();
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: inactive_weak,
                password: None,
            },
            T
        )
        .ok
    );
    assert!(d.p.blocks[0].config.apps.is_empty());

    // Start the block.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T + 1.0
        )
        .ok
    );

    // Cosmetic edits and adding websites/apps succeed immediately without cooldown.
    let mut stronger = (*d.p.blocks[0].config).clone();
    stronger.name = "Renamed".into();
    stronger.websites.push("reddit.com".into());
    stronger.apps.push("discord".into());
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: stronger,
            password: None,
        },
        T + 2.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.status(T + 2.0).blocks[0].exit_cooldown_until, 0.0);

    // Upgrading lock while also removing a website still requires exit cooldown.
    let mut mixed = (*d.p.blocks[0].config).clone();
    mixed.lock = LockKind::Hardcore;
    mixed.websites.retain(|w| w != "example.com");
    let r_mixed = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: mixed,
            password: None,
        },
        T + 3.0,
    );
    assert!(!r_mixed.ok);
    assert_eq!(r_mixed.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.p.blocks[0].config.lock, LockKind::None);

    // Pure lock upgrade from LockKind::None to LockKind::Hardcore succeeds immediately
    // and clears any pending unlocked exit cooldown.
    let mut hardcore = (*d.p.blocks[0].config).clone();
    hardcore.lock = LockKind::Hardcore;
    let r_hc = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: hardcore,
            password: None,
        },
        T + 4.0,
    );
    assert!(r_hc.ok, "{:?}", r_hc.error);
    assert_eq!(d.p.blocks[0].config.lock, LockKind::Hardcore);
    assert_eq!(d.status(T + 4.0).blocks[0].exit_cooldown_until, 0.0);

    // Upgrading LockKind::None to LockKind::Random with a shorter random_length also succeeds immediately.
    let (mut d2, id2) = daemon_with(
        BlockConfig {
            name: "ToRandom".into(),
            websites: vec!["example.com".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(
        d2.handle(
            Request::StartBlock {
                id: id2.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T
        )
        .ok
    );
    let mut to_random = (*d2.p.blocks[0].config).clone();
    to_random.lock = LockKind::Random;
    to_random.random_length = 12;
    let r_rand = d2.handle(
        Request::UpdateBlock {
            id: id2,
            config: to_random,
            password: None,
        },
        T + 1.0,
    );
    assert!(r_rand.ok, "{:?}", r_rand.error);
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

    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Work".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60], [mow + 120, mow + 180]],
            schedule_enabled: true,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    d.p.settings.warning_minutes = vec![5];

    // Rejects invalid pause timestamps.
    for bad in [0.0, f64::NAN, before, before - 10.0, before + 91.0 * DAY] {
        let r = d.handle(
            Request::PauseSchedule {
                id: id.clone(),
                until: bad,
            },
            before,
        );
        assert!(!r.ok);
        assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));
    }

    // Pause until end of first window (suppresses the first window).
    let r = d.handle(
        Request::PauseSchedule {
            id: id.clone(),
            until: end1,
        },
        before,
    );
    assert!(r.ok, "{:?}", r.error);
    let st = d.status(before);
    assert_eq!(st.blocks[0].schedule_paused_until, end1);
    assert_eq!(st.blocks[0].next_sched_start, Some(start2));

    // Persist and reload across a daemon restart.
    let saved = serde_json::to_string(&d.p).unwrap();
    let loaded: Persisted = serde_json::from_str(&saved).unwrap();
    let mut d = Daemon::new_at(loaded, "boot-1".into(), Capabilities::all("test"), before);

    // No warning fires 5 minutes before the suppressed first window.
    d.tick(before, 1.0, 1.0);
    assert!(
        d.events.iter().all(|e| e.kind != "block_warning"),
        "suppressed window must not emit advance warning"
    );

    // During the first window, schedule stays suppressed.
    assert!(d.tick(mid1, 1.0, 1.0).domains.is_empty());

    // After the pause expires, schedule_paused_until clears and second window enforces.
    d.tick(end1 + 1.0, 1.0, 1.0);
    assert_eq!(d.p.blocks[0].rt.schedule_paused_until, 0.0);
    assert_eq!(d.status(end1 + 1.0).blocks[0].schedule_paused_until, 0.0);
    assert!(
        d.tick(start2 + 60.0, 1.0, 1.0)
            .domains
            .contains("reddit.com")
    );
}

#[test]
fn skip_next_schedule_suppresses_single_window_and_resume_restores_warnings() {
    let start1 = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start1) as u32;
    let before = start1 - 300.0;
    let end1 = start1 + 3600.0;
    let start2 = start1 + 7200.0;

    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Work".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60], [mow + 120, mow + 180]],
            schedule_enabled: true,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    d.p.settings.warning_minutes = vec![5];

    // Emit the 5-minute warning before skipping, then skip the first window.
    d.tick(before, 1.0, 1.0);
    assert_eq!(
        d.events
            .iter()
            .filter(|e| e.kind == "block_warning")
            .count(),
        1
    );

    let r = d.handle(Request::SkipNextSchedule { id: id.clone() }, before + 1.0);
    assert!(r.ok, "{:?}", r.error);
    let st = d.status(before + 1.0);
    assert!(st.blocks[0].config.schedule_enabled);
    assert_eq!(st.blocks[0].schedule_paused_until, end1);
    assert_eq!(st.blocks[0].next_sched_start, Some(start2));

    // Resume clears both schedule_paused_until and skip_until and re-enables warnings.
    d.p.blocks[0].rt.skip_until = end1;
    let r = d.handle(Request::ResumeSchedule { id: id.clone() }, before + 2.0);
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].rt.schedule_paused_until, 0.0);
    assert_eq!(d.p.blocks[0].rt.skip_until, 0.0);
    let st = d.status(before + 2.0);
    assert_eq!(st.blocks[0].schedule_paused_until, 0.0);
    assert_eq!(st.blocks[0].next_sched_start, Some(start1));

    // Advance warning can fire again after resuming.
    d.tick(before + 3.0, 1.0, 1.0);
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
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Work".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            one_off_sessions: vec![[one_off, one_off + 600.0]],
            ..Default::default()
        },
        None,
    );
    d.tick(now, 1.0, 1.0);
    let block = &d.status(now).blocks[0];
    assert_eq!(block.next_sched_start, Some(one_off));
    assert_eq!(block.next_weekly_start, Some(weekly));

    // Skipping is about the weekly window; the session still starts.
    let r = d.handle(Request::SkipNextSchedule { id }, now + 1.0);
    assert!(r.ok, "{:?}", r.error);
    let block = &d.status(now + 1.0).blocks[0];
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
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Protected".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::Strict,
            protect_until: before + DAY,
            ..Default::default()
        },
        None,
    );
    let r = d.handle(
        Request::PauseSchedule {
            id: id.clone(),
            until: end1,
        },
        before,
    );
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    let r = d.handle(Request::SkipNextSchedule { id: id.clone() }, before);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert!(
        d.handle(Request::ResumeSchedule { id: id.clone() }, before)
            .ok
    );

    // 2. Active locked block refuses PauseSchedule and SkipNextSchedule with Locked.
    let (mut d_lock, id_lock) = daemon_with(
        BlockConfig {
            name: "LockedActive".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::Random,
            ..Default::default()
        },
        None,
    );
    let r = d_lock.handle(
        Request::SkipNextSchedule {
            id: id_lock.clone(),
        },
        mid1,
    );
    assert_eq!(r.error_code, Some(ErrorCode::Locked));

    // 3. Frozen daemon refuses PauseSchedule/SkipNextSchedule with Locked, but allows ResumeSchedule.
    let (mut d_frz, id_frz) = daemon_with(
        BlockConfig {
            name: "Frozen".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    d_frz.p.frozen_until = before + 600.0;
    assert_eq!(
        d_frz
            .handle(Request::SkipNextSchedule { id: id_frz.clone() }, before)
            .error_code,
        Some(ErrorCode::Locked)
    );
    assert!(
        d_frz
            .handle(Request::ResumeSchedule { id: id_frz.clone() }, before)
            .ok
    );

    // 4. Active unlocked (LockKind::None) block requires exit cooldown for SkipNextSchedule.
    let (mut d_open, id_open) = daemon_with(
        BlockConfig {
            name: "OpenActive".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    let r1 = d_open.handle(
        Request::SkipNextSchedule {
            id: id_open.clone(),
        },
        mid1,
    );
    assert!(!r1.ok);
    assert_eq!(r1.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(
        d_open.status(mid1).blocks[0].exit_cooldown_action,
        Some(ExitCooldownAction::SchedulePause)
    );
    let ready = mid1 + EXIT_COOLDOWN_SECONDS + 1.0;
    let r2 = d_open.handle(
        Request::SkipNextSchedule {
            id: id_open.clone(),
        },
        ready,
    );
    assert!(r2.ok, "{:?}", r2.error);
    assert_eq!(d_open.p.blocks[0].rt.schedule_paused_until, end1);

    // 5. Daemon::start clears skip_until without wiping future schedule_paused_until.
    d_open.p.blocks[0].rt.skip_until = end1;
    let r_start = d_open.handle(
        Request::StartBlock {
            id: id_open.clone(),
            minutes: 15,
            pomodoro: None,
        },
        ready + 1.0,
    );
    assert!(r_start.ok, "{:?}", r_start.error);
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
    let (mut d, _id) = daemon_with(
        BlockConfig {
            name: "Jump".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    d.tick(before, 1.0, 1.0);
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
    let cfg = BlockConfig {
        name: "No Sports Tabs".into(),
        window_titles: vec!["*sports*".into()],
        lock: LockKind::Strict,
        ..Default::default()
    };
    let (mut d, id) = daemon_with(cfg.clone(), None);
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            T
        )
        .ok,
        "a block with only window_titles must be startable"
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert_eq!(
        plan.window_titles,
        vec![("*sports*".to_string(), "No Sports Tabs".to_string())]
    );

    // Removing a window-title rule while locked (after undo grace) is rejected as weakening.
    let mut weaker = cfg.clone();
    weaker.window_titles.clear();
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: weaker,
            password: None,
        },
        T + 60.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert!(r.error.unwrap().contains("remove window titles"));

    // On unsupported sessions (Wayland / macOS): creating new window_titles is refused.
    let mut caps = Capabilities::all("Linux");
    caps.window_titles = false;
    let mut unsupported = Daemon::new(Persisted::default(), "boot-1".into(), caps.clone());
    let r = unsupported.handle(
        Request::CreateBlock {
            config: cfg.clone(),
            password: None,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Unsupported));

    // Existing blocks that already contain window_titles remain editable without data loss
    // as long as no new window_titles are added.
    let persisted = Persisted {
        blocks: vec![Block::new(BlockConfig {
            name: "Migrated".into(),
            window_titles: vec!["*sports*".into()],
            lock: LockKind::None,
            ..Default::default()
        })],
        ..Default::default()
    };
    let mut migrated = Daemon::new(persisted, "boot-1".into(), caps);
    let migrated_id = migrated.p.blocks[0].id.clone();
    let mut edited = (*migrated.p.blocks[0].config).clone();
    edited.websites.push("example.com".into());
    let ok_edit = migrated.handle(
        Request::UpdateBlock {
            id: migrated_id.clone(),
            config: edited.clone(),
            password: None,
        },
        T,
    );
    assert!(ok_edit.ok, "{:?}", ok_edit.error);
    assert_eq!(migrated.p.blocks[0].config.window_titles, vec!["*sports*"]);

    // Adding a brand-new window-title rule on an unsupported session is still refused.
    edited.window_titles.push("*news*".into());
    let bad_edit = migrated.handle(
        Request::UpdateBlock {
            id: migrated_id,
            config: edited,
            password: None,
        },
        T + 1.0,
    );
    assert!(!bad_edit.ok);
    assert_eq!(bad_edit.error_code, Some(ErrorCode::Unsupported));
}

#[test]
fn start_blocks_starts_multiple_blocks_with_shared_end_time_and_deduplicates() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let create = |d: &mut Daemon, name: &str, site: &str, lock: LockKind| {
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: name.into(),
                    websites: vec![site.into()],
                    lock,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string()
    };
    let id1 = create(&mut d, "Social", "reddit.com", LockKind::None);
    let id2 = create(&mut d, "News", "news.ycombinator.com", LockKind::Strict);
    let id3 = create(&mut d, "Games", "steampowered.com", LockKind::None);

    let r = d.handle(
        Request::StartBlocks {
            ids: vec![id1.clone(), id2.clone(), id1.clone()],
            minutes: 90,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);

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
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let valid_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Valid".into(),
                    websites: vec!["example.com".into()],
                    lock: LockKind::None,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    let empty_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Empty".into(),
                    lock: LockKind::None,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    let hardcore_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Hardcore".into(),
                    websites: vec!["youtube.com".into()],
                    lock: LockKind::Hardcore,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();

    // Empty ID list is rejected.
    let r = d.handle(
        Request::StartBlocks {
            ids: vec![],
            minutes: 30,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));

    // Invalid duration bounds (0 and > MAX_SESSION_MINUTES) are rejected.
    for bad_mins in [0, MAX_SESSION_MINUTES + 1] {
        let r = d.handle(
            Request::StartBlocks {
                ids: vec![valid_id.clone()],
                minutes: bad_mins,
            },
            T,
        );
        assert!(!r.ok);
        assert!(!d.status(T).blocks.iter().any(|b| b.active));
    }

    // Missing block ID rolls back the entire batch: valid_id must remain idle.
    let r = d.handle(
        Request::StartBlocks {
            ids: vec![valid_id.clone(), "does-not-exist".into()],
            minutes: 30,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::NotFound));
    assert!(!d.status(T).blocks.iter().any(|b| b.active));

    // Block with nothing to block rolls back the entire batch.
    let r = d.handle(
        Request::StartBlocks {
            ids: vec![valid_id.clone(), empty_id],
            minutes: 30,
        },
        T,
    );
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("nothing to block"));
    assert!(!d.status(T).blocks.iter().any(|b| b.active));

    // Hardcore duration > 7 days rolls back the entire batch.
    let r = d.handle(
        Request::StartBlocks {
            ids: vec![valid_id.clone(), hardcore_id],
            minutes: 60 * 24 * 8,
        },
        T,
    );
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("7 days"));
    assert!(!d.status(T).blocks.iter().any(|b| b.active));
}

#[test]
fn locked_block_prevents_block_page_edits_while_global_settings_remain_editable() {
    let base = BlockConfig {
        lock: LockKind::Random,
        websites: vec!["reddit.com".into()],
        block_message: "Initial message".into(),
        redirect_url: "https://tasks.example.com".into(),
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

    // Editing block_message on a locked block is refused.
    let mut msg_edit = base.clone();
    msg_edit.block_message = "Changed while locked".into();
    let r_msg = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: msg_edit,
            password: None,
        },
        T + 1.0,
    );
    assert!(!r_msg.ok);
    assert_eq!(r_msg.error_code, Some(ErrorCode::Locked));

    // Editing redirect_url on a locked block is refused.
    let mut redir_edit = base.clone();
    redir_edit.redirect_url = "https://other.example.com".into();
    let r_redir = d.handle(
        Request::UpdateBlock {
            id,
            config: redir_edit,
            password: None,
        },
        T + 2.0,
    );
    assert!(!r_redir.ok);
    assert_eq!(r_redir.error_code, Some(ErrorCode::Locked));

    // Global settings block-page updates are also refused while a block is locked.
    let r_global = d.handle(
        Request::SetSettings {
            settings: Settings {
                block_message: "Global focus".into(),
                block_quotes: vec!["One step at a time".into()],
                redirect_url: "https://notes.example.com".into(),
                ..Settings::default()
            },
        },
        T + 3.0,
    );
    assert!(!r_global.ok);
    assert_eq!(r_global.error_code, Some(ErrorCode::Locked));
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
        let (mut d, id) = daemon_with(
            BlockConfig {
                name: "Deep".into(),
                websites: vec!["reddit.com".into()],
                schedule: vec![[mow, mow + 60]],
                schedule_enabled: true,
                lock,
                protect_until: 0.0,
                ..Default::default()
            },
            None,
        );

        // Just outside the 5-minute horizon: not committed, skip & pause succeed.
        let st_out = d.status(outside);
        assert!(!st_out.blocks[0].commitment_locked);
        assert!(!st_out.blocks[0].settings_locked);
        assert!(!st_out.blocks[0].locked);
        assert!(
            d.handle(Request::SkipNextSchedule { id: id.clone() }, outside)
                .ok
        );
        assert!(
            d.handle(Request::ResumeSchedule { id: id.clone() }, outside)
                .ok
        );
        assert!(
            d.handle(
                Request::PauseSchedule {
                    id: id.clone(),
                    until: end,
                },
                outside,
            )
            .ok
        );
        assert!(
            d.handle(Request::ResumeSchedule { id: id.clone() }, outside)
                .ok
        );

        // Exactly at the 5-minute horizon boundary: committed and locked, but not active/enforcing.
        let plan = d.tick(boundary, 1.0, 1.0);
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
        assert_eq!(
            d.handle(
                Request::PauseSchedule {
                    id: id.clone(),
                    until: end,
                },
                boundary,
            )
            .error_code,
            Some(ErrorCode::Locked)
        );
        assert_eq!(
            d.handle(Request::SkipNextSchedule { id: id.clone() }, inside)
                .error_code,
            Some(ErrorCode::Locked)
        );
        assert_eq!(
            d.handle(Request::DeleteBlock { id: id.clone() }, inside)
                .error_code,
            Some(ErrorCode::Locked)
        );
        let mut weaker = (*d.p.blocks[0].config).clone();
        weaker.schedule_enabled = false;
        assert_eq!(
            d.handle(
                Request::UpdateBlock {
                    id: id.clone(),
                    config: weaker,
                    password: None,
                },
                inside,
            )
            .error_code,
            Some(ErrorCode::Locked)
        );

        // Strengthening update (adding a website) is still permitted.
        let mut stronger = (*d.p.blocks[0].config).clone();
        stronger.websites.push("news.ycombinator.com".into());
        assert!(
            d.handle(
                Request::UpdateBlock {
                    id: id.clone(),
                    config: stronger,
                    password: None,
                },
                inside,
            )
            .ok
        );

        // Strict/Hardcore cannot unlock during the commitment horizon.
        assert_eq!(
            d.handle(
                Request::UnlockChallenge {
                    id: id.clone(),
                    scope: UnlockScope::Settings,
                },
                inside,
            )
            .error_code,
            Some(ErrorCode::Locked)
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
    let (mut d_rand, id_rand) = daemon_with(
        BlockConfig {
            name: "RandSched".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::Random,
            random_length: 24,
            ..Default::default()
        },
        None,
    );
    assert_eq!(
        d_rand
            .handle(
                Request::SkipNextSchedule {
                    id: id_rand.clone(),
                },
                inside,
            )
            .error_code,
        Some(ErrorCode::Locked)
    );
    let ch = d_rand.handle(
        Request::UnlockChallenge {
            id: id_rand.clone(),
            scope: UnlockScope::Settings,
        },
        inside,
    );
    assert!(ch.ok, "{:?}", ch.error);
    let text = ch.data.as_str().unwrap().to_string();
    let typed_at = inside + min_typing_seconds(text.chars().count()) + 1.0;
    let unlocked = d_rand.handle(
        Request::Unlock {
            id: id_rand.clone(),
            response: text,
            scope: UnlockScope::Settings,
        },
        typed_at,
    );
    assert!(unlocked.ok, "{:?}", unlocked.error);
    assert!(!d_rand.status(typed_at).blocks[0].commitment_locked);
    assert!(
        d_rand
            .handle(
                Request::SkipNextSchedule {
                    id: id_rand.clone(),
                },
                typed_at,
            )
            .ok
    );

    // 2. Password lock: refused directly, succeeds after UnlockScope::Settings password unlock.
    let (pw, _) = test_password();
    let (mut d_pw, id_pw) = daemon_with(
        BlockConfig {
            name: "PwSched".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::Password,
            ..Default::default()
        },
        Some(&pw),
    );
    assert_eq!(
        d_pw.handle(
            Request::PauseSchedule {
                id: id_pw.clone(),
                until: end,
            },
            inside,
        )
        .error_code,
        Some(ErrorCode::Locked)
    );
    let step = d_pw.begin_unlock(&id_pw, &pw, UnlockScope::Settings, inside);
    let hash = match step {
        UnlockStep::VerifyPassword { hash } => hash,
        UnlockStep::Done(r) => panic!("expected VerifyPassword, got {r:?}"),
    };
    let done = d_pw.finish_password_unlock(&id_pw, &hash, true, UnlockScope::Settings, inside);
    assert!(done.ok, "{:?}", done.error);
    assert!(
        d_pw.handle(
            Request::PauseSchedule {
                id: id_pw.clone(),
                until: end,
            },
            inside,
        )
        .ok
    );

    // 3. Cooldown lock: refused directly, survives tick while counting down, succeeds after confirm.
    let (mut d_cd, id_cd) = daemon_with(
        BlockConfig {
            name: "CdSched".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::Cooldown,
            cooldown_minutes: 5,
            ..Default::default()
        },
        None,
    );
    d_cd.p.settings.warning_minutes = vec![15, 5];
    let cd_start = start - 600.0;
    assert_eq!(
        d_cd.handle(Request::SkipNextSchedule { id: id_cd.clone() }, cd_start,)
            .error_code,
        Some(ErrorCode::Locked)
    );
    let req = d_cd.handle(
        Request::RequestCooldownUnlock { id: id_cd.clone() },
        cd_start,
    );
    assert!(req.ok, "{:?}", req.error);
    let unlock_at = req.data.as_f64().unwrap();
    // Tick mid-countdown: cooldown_unlock_at must not be cleared while commitment_locked is active.
    d_cd.tick(cd_start + 60.0, 60.0, 60.0);
    assert_eq!(d_cd.p.blocks[0].rt.cooldown_unlock_at, unlock_at);
    // Confirm once countdown finishes (still inside commitment horizon, before window starts).
    let confirm_at = unlock_at + 1.0;
    let res = d_cd.handle(
        Request::Unlock {
            id: id_cd.clone(),
            response: String::new(),
            scope: UnlockScope::Settings,
        },
        confirm_at,
    );
    assert!(res.ok, "{:?}", res.error);
    assert!(
        d_cd.handle(Request::SkipNextSchedule { id: id_cd.clone() }, confirm_at)
            .ok
    );

    // 4. Restart lock: refused directly and refuses challenge.
    let (mut d_rst, id_rst) = daemon_with(
        BlockConfig {
            name: "RstSched".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::Restart,
            ..Default::default()
        },
        None,
    );
    assert_eq!(
        d_rst
            .handle(Request::SkipNextSchedule { id: id_rst.clone() }, inside,)
            .error_code,
        Some(ErrorCode::Locked)
    );
    assert_eq!(
        d_rst
            .handle(
                Request::UnlockChallenge {
                    id: id_rst.clone(),
                    scope: UnlockScope::Settings,
                },
                inside,
            )
            .error_code,
        Some(ErrorCode::Locked)
    );
}

#[test]
fn commitment_horizon_respects_custom_warning_minutes_floor_none_lock_and_timezones() {
    let start = 1_794_398_400.0;
    let mow = deepwork_core::model::minute_of_week(start) as u32;

    // 1. Custom warning_minutes [15, 5] expands horizon to 15 minutes.
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "CustomWarn".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    d.p.settings.warning_minutes = vec![15, 5];
    assert!(!d.status(start - 901.0).blocks[0].commitment_locked);
    assert!(d.status(start - 900.0).blocks[0].commitment_locked);
    d.tick(start - 900.0, 1.0, 1.0);
    assert_eq!(warning_events(&d).len(), 1);
    assert_eq!(
        d.handle(Request::SkipNextSchedule { id: id.clone() }, start - 900.0)
            .error_code,
        Some(ErrorCode::Locked)
    );

    // 2. Empty or short warning_minutes still enforces the 5-minute floor.
    for warnings in [vec![], vec![2]] {
        d.p.settings.warning_minutes = warnings;
        assert!(!d.status(start - 301.0).blocks[0].commitment_locked);
        assert!(d.status(start - 300.0).blocks[0].commitment_locked);
    }

    // 3. LockKind::None is completely unaffected by the commitment horizon.
    let (mut d_none, id_none) = daemon_with(
        BlockConfig {
            name: "Unlocked".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(!d_none.status(start - 60.0).blocks[0].commitment_locked);
    assert!(
        d_none
            .handle(
                Request::SkipNextSchedule {
                    id: id_none.clone(),
                },
                start - 60.0,
            )
            .ok
    );

    // 4. Non-UTC fixed timezone offset (+05:30) and DST-observing IANA timezone.
    let tz_plus530 = fixed_zone(5 * 3600 + 1800);
    let mow_530 = minute_of_week_in(start, &tz_plus530) as u32;
    let (mut d_tz, id_tz) = daemon_with(
        BlockConfig {
            name: "TzBlock".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow_530, mow_530 + 60]],
            schedule_enabled: true,
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    d_tz.zone = Some(tz_plus530);
    assert!(!d_tz.status(start - 301.0).blocks[0].commitment_locked);
    assert!(d_tz.status(start - 300.0).blocks[0].commitment_locked);
    let r_tz: deepwork_core::protocol::Response =
        serde_json::from_slice(&d_tz.handle_prehashed_to_wire_synced(
            Request::SkipNextSchedule { id: id_tz.clone() },
            None,
            start - 300.0,
        ))
        .unwrap();
    assert_eq!(r_tz.error_code, Some(ErrorCode::Locked));

    if let Ok(ny) = TimeZone::get("America/New_York") {
        // 2026-03-08 04:00 EDT (post US spring-forward DST transition, UTC-4 instead of EST UTC-5)
        // UTC timestamp: 2026-03-08T08:00:00Z = 1_772_956_800.0
        let dst_start = 1_772_956_800.0;
        let dst_mow = minute_of_week_in(dst_start, &ny) as u32;
        let (mut d_dst, id_dst) = daemon_with(
            BlockConfig {
                name: "DstBlock".into(),
                websites: vec!["reddit.com".into()],
                schedule: vec![[dst_mow, dst_mow + 60]],
                schedule_enabled: true,
                lock: LockKind::Strict,
                ..Default::default()
            },
            None,
        );
        d_dst.zone = Some(ny);
        // 03:54:59 EDT (301s before 04:00 EDT) -> outside horizon
        assert!(!d_dst.status(dst_start - 301.0).blocks[0].commitment_locked);
        // 03:55:00 EDT (300s before 04:00 EDT) -> inside horizon
        assert!(d_dst.status(dst_start - 300.0).blocks[0].commitment_locked);
        let r_dst: deepwork_core::protocol::Response =
            serde_json::from_slice(&d_dst.handle_prehashed_to_wire_synced(
                Request::SkipNextSchedule { id: id_dst.clone() },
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

    // Arm and wait until the cooldown is ready.
    let arm = d.handle(Request::StopBlock { id: id.clone() }, T + 5.0);
    assert_eq!(arm.error_code, Some(ErrorCode::Cooldown));
    let first_ready = T + 5.0 + EXIT_COOLDOWN_SECONDS;

    // 10 extensions succeed.
    let mut now = first_ready;
    for i in 0..EXIT_COOLDOWN_MAX_EXTENSIONS {
        now += EXIT_COOLDOWN_GRACE - 20.0;
        let ext = d.handle(Request::ExtendExit { id: id.clone() }, now);
        assert!(ext.ok, "extension {i} should succeed: {:?}", ext.error);
        assert_eq!(d.status(now).blocks[0].exit_cooldown_until, now);
    }

    // The 11th extension is refused with Cooldown, and does not advance or clear
    // the still-ready grace window from the 10th extension.
    let eleventh_at = now + 10.0;
    let eleventh = d.handle(Request::ExtendExit { id: id.clone() }, eleventh_at);
    assert!(!eleventh.ok);
    assert_eq!(eleventh.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.status(eleventh_at).blocks[0].exit_cooldown_until, now);

    // Completing the action within the 10th extension's grace window still succeeds.
    assert!(
        d.handle(Request::StopBlock { id: id.clone() }, eleventh_at + 5.0)
            .ok
    );
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());

    // Restart the block and verify the lifetime cap also blocks extensions even if
    // the extension count is below EXIT_COOLDOWN_MAX_EXTENSIONS.
    let t2 = eleventh_at + 10.0;
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
                pomodoro: None,
            },
            t2,
        )
        .ok
    );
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
    let capped = d.handle(Request::ExtendExit { id: id.clone() }, at_lifetime_cap);
    assert!(!capped.ok);
    assert_eq!(capped.error_code, Some(ErrorCode::Cooldown));
}

#[test]
fn extend_exit_is_refused_during_freeze_and_freeze_clears_armed_cooldowns() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
    );
    let mut cfg1 = BlockConfig {
        name: "One".into(),
        lock: LockKind::None,
        ..sites()
    };
    let mut cfg2 = BlockConfig {
        name: "Two".into(),
        lock: LockKind::None,
        ..sites()
    };
    cfg1.websites = vec!["reddit.com".into()];
    cfg2.websites = vec!["youtube.com".into()];
    assert!(
        d.handle(
            Request::CreateBlock {
                config: cfg1,
                password: None,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::CreateBlock {
                config: cfg2,
                password: None,
            },
            T,
        )
        .ok
    );
    let b1 = d.p.blocks[0].id.clone();
    let b2 = d.p.blocks[1].id.clone();
    assert!(
        d.handle(
            Request::StartBlock {
                id: b1.clone(),
                minutes: 120,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: b2.clone(),
                minutes: 120,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // Arm ready exit cooldowns on both blocks.
    assert_eq!(
        d.handle(Request::StopBlock { id: b1.clone() }, T + 1.0)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert_eq!(
        d.handle(Request::StopBlock { id: b2.clone() }, T + 1.0)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    let ready = T + 1.0 + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(Request::ExtendExit { id: b1.clone() }, ready + 5.0)
            .ok
    );

    // Manual freeze clears armed exit cooldowns on every block immediately.
    let freeze_at = ready + 10.0;
    assert!(d.handle(Request::Freeze { minutes: 2 }, freeze_at).ok);
    assert!(d.p.blocks.iter().all(|b| b.rt.exit_cooldowns.is_empty()));

    // ExtendExit is refused with Locked while frozen.
    let during_freeze = d.handle(Request::ExtendExit { id: b1.clone() }, freeze_at + 10.0);
    assert!(!during_freeze.ok);
    assert_eq!(during_freeze.error_code, Some(ErrorCode::Locked));

    // After the manual freeze ends, previously armed cooldowns are gone so StopBlock
    // requires a fresh 30-second cooldown.
    let after_manual = freeze_at + 121.0;
    let stop_after = d.handle(Request::StopBlock { id: b1.clone() }, after_manual);
    assert!(!stop_after.ok);
    assert_eq!(stop_after.error_code, Some(ErrorCode::Cooldown));

    // Scheduled freeze: schedule a 10-minute freeze starting 2 minutes from now.
    let sched_start = after_manual + 120.0;
    let m_start = deepwork_core::model::minute_of_week(sched_start) as u32;
    let mut settings = d.p.settings.clone();
    settings.freeze_schedule = vec![[m_start, (m_start + 10) % WEEK_MINUTES]];
    settings.freeze_schedule_enabled = true;
    assert!(
        d.handle(Request::SetSettings { settings }, after_manual + 1.0)
            .ok
    );

    // Let the freshly armed Stop cooldown on b1 become ready before the scheduled freeze.
    let ready_before_sched = after_manual + EXIT_COOLDOWN_SECONDS + 1.0;
    assert!(
        d.handle(
            Request::ExtendExit { id: b1.clone() },
            ready_before_sched + 5.0
        )
        .ok
    );
    assert!(!d.p.blocks[0].rt.exit_cooldowns.is_empty());

    // Enter the scheduled freeze: ExtendExit is refused with Locked and tick clears cooldowns.
    let in_sched_freeze = sched_start + 60.0;
    let during_sched = d.handle(Request::ExtendExit { id: b1.clone() }, in_sched_freeze);
    assert!(!during_sched.ok);
    assert_eq!(during_sched.error_code, Some(ErrorCode::Locked));
    d.tick(in_sched_freeze, 1.0, 1.0);
    assert!(d.p.blocks.iter().all(|b| b.rt.exit_cooldowns.is_empty()));

    // After the scheduled freeze ends, StopBlock again requires a fresh cooldown.
    let after_sched = sched_start + 11.0 * 60.0;
    let stop_after_sched = d.handle(Request::StopBlock { id: b1 }, after_sched);
    assert!(!stop_after_sched.ok);
    assert_eq!(stop_after_sched.error_code, Some(ErrorCode::Cooldown));
}

#[test]
fn legacy_persisted_exit_cooldown_json_loads_and_respects_extension_cap() {
    use deepwork_core::model::{BlockRuntime, EXIT_COOLDOWN_MAX_EXTENSIONS};

    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            ..sites()
        },
        None,
    );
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
    for i in 0..EXIT_COOLDOWN_MAX_EXTENSIONS {
        now += 30.0;
        let ext = d.handle(Request::ExtendExit { id: id.clone() }, now);
        assert!(
            ext.ok,
            "legacy extension {i} should succeed: {:?}",
            ext.error
        );
    }
    let eleventh = d.handle(Request::ExtendExit { id }, now + 10.0);
    assert!(!eleventh.ok);
    assert_eq!(eleventh.error_code, Some(ErrorCode::Cooldown));
}

#[test]
fn one_off_session_validation_merging_enforcement_and_pruning() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Focus".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    let now = 1_800_000_000.0;

    // Rejects past start, <1 minute duration, and >30 days duration.
    assert!(
        !d.handle(
            Request::ScheduleSession {
                id: id.clone(),
                start_ts: now - 60.0,
                end_ts: now + 3600.0,
            },
            now
        )
        .ok
    );
    assert!(
        !d.handle(
            Request::ScheduleSession {
                id: id.clone(),
                start_ts: now + 600.0,
                end_ts: now + 630.0,
            },
            now
        )
        .ok
    );
    assert!(
        !d.handle(
            Request::ScheduleSession {
                id: id.clone(),
                start_ts: now + 600.0,
                end_ts: now + 600.0 + (MAX_SESSION_MINUTES as f64 + 1.0) * 60.0,
            },
            now
        )
        .ok
    );

    // Rejects empty block.
    let (mut d_empty, empty_id) = daemon_with(
        BlockConfig {
            name: "Empty".into(),
            ..Default::default()
        },
        None,
    );
    assert!(
        !d_empty
            .handle(
                Request::ScheduleSession {
                    id: empty_id,
                    start_ts: now + 600.0,
                    end_ts: now + 4200.0,
                },
                now
            )
            .ok
    );

    // Rejects hardcore one-off session longer than 7 days.
    let (mut d_hc, hc_id) = daemon_with(
        BlockConfig {
            name: "Hardcore".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Hardcore,
            ..Default::default()
        },
        None,
    );
    assert!(
        !d_hc
            .handle(
                Request::ScheduleSession {
                    id: hc_id,
                    start_ts: now + 3600.0,
                    end_ts: now + 3600.0 + 8.0 * DAY,
                },
                now
            )
            .ok
    );

    // Schedule two overlapping sessions -> merged into a single [now+600, now+5400] window.
    let s1 = now + 600.0;
    let e1 = now + 3600.0;
    let s2 = now + 2400.0;
    let e2 = now + 5400.0;
    assert!(
        d.handle(
            Request::ScheduleSession {
                id: id.clone(),
                start_ts: s1,
                end_ts: e1,
            },
            now
        )
        .ok
    );
    assert!(
        d.handle(
            Request::ScheduleSession {
                id: id.clone(),
                start_ts: s2,
                end_ts: e2,
            },
            now
        )
        .ok
    );
    assert_eq!(d.p.blocks[0].config.one_off_sessions, vec![[s1, e2]]);
    assert_eq!(d.status(now).blocks[0].upcoming_sessions, vec![[s1, e2]]);

    // Enforces once now enters [s1, e2).
    let plan_before = d.tick(s1 - 10.0, 1.0, 1.0);
    assert!(plan_before.domains.is_empty());
    let plan_during = d.tick(s1 + 10.0, 20.0, 20.0);
    assert!(plan_during.domains.contains("reddit.com"));
    assert!(d.status(s1 + 10.0).blocks[0].active);

    // ExportConfig excludes expired one-off sessions even before the next tick.
    let export_resp = d.handle(
        Request::ExportConfig {
            include_stats: false,
        },
        e2 + 5.0,
    );
    assert!(export_resp.ok);
    let bundle: deepwork_core::protocol::ExportBundle =
        serde_json::from_value(export_resp.data).unwrap();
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
    let (mut d_prot, prot_id) = daemon_with(
        BlockConfig {
            name: "Protected".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Strict,
            protect_until: now + DAY,
            ..Default::default()
        },
        None,
    );
    assert!(
        d_prot
            .handle(
                Request::ScheduleSession {
                    id: prot_id.clone(),
                    start_ts,
                    end_ts,
                },
                now
            )
            .ok
    );
    let cancel_locked = d_prot.handle(
        Request::CancelScheduledSession {
            id: prot_id,
            start_ts,
        },
        now + 1.0,
    );
    assert!(!cancel_locked.ok);
    assert_eq!(cancel_locked.error_code, Some(ErrorCode::Locked));

    // 2. Unlocked block receives advance warnings, shifts on clock jump, and can cancel.
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Planned".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    d.p.settings.warning_minutes = vec![5];
    assert!(
        d.handle(
            Request::ScheduleSession {
                id: id.clone(),
                start_ts,
                end_ts,
            },
            now
        )
        .ok
    );

    // At 5 minutes before start_ts, advance warning fires.
    d.tick(start_ts - 300.0, 1.0, 1.0);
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
    let cancel_ok = d.handle(
        Request::CancelScheduledSession {
            id: id.clone(),
            start_ts: shifted[0],
        },
        jump_base + 3602.0,
    );
    assert!(cancel_ok.ok, "{:?}", cancel_ok.error);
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
            BlockConfig {
                name: format!("OneOff-{lock:?}"),
                websites: vec!["reddit.com".into()],
                schedule_enabled: false,
                lock,
                cooldown_minutes: 5,
                random_length: 24,
                protect_until: 0.0,
                ..Default::default()
            },
            password,
        );
        assert!(
            d.handle(
                Request::ScheduleSession {
                    id: id.clone(),
                    start_ts,
                    end_ts,
                },
                now,
            )
            .ok
        );

        // Outside the 5-minute commitment horizon: not committed, cancelling succeeds.
        let st_out = d.status(outside);
        assert!(!st_out.blocks[0].commitment_locked);
        assert!(!st_out.blocks[0].settings_locked);
        assert!(!st_out.blocks[0].locked);
        let cancel_out = d.handle(
            Request::CancelScheduledSession {
                id: id.clone(),
                start_ts,
            },
            outside,
        );
        assert!(cancel_out.ok, "{lock:?}: {:?}", cancel_out.error);
        assert!(d.p.blocks[0].config.one_off_sessions.is_empty());

        // Re-schedule and verify commitment lock inside the horizon.
        assert!(
            d.handle(
                Request::ScheduleSession {
                    id: id.clone(),
                    start_ts,
                    end_ts,
                },
                outside,
            )
            .ok
        );

        let st_in = d.status(boundary);
        assert!(st_in.blocks[0].commitment_locked, "{lock:?}");
        assert!(st_in.blocks[0].settings_locked, "{lock:?}");
        assert!(st_in.blocks[0].locked, "{lock:?}");
        assert!(!st_in.blocks[0].active, "{lock:?}");
        assert!(!st_in.blocks[0].enforcing, "{lock:?}");

        assert_eq!(
            d.handle(
                Request::CancelScheduledSession {
                    id: id.clone(),
                    start_ts,
                },
                inside,
            )
            .error_code,
            Some(ErrorCode::Locked),
            "{lock:?} must reject CancelScheduledSession inside commitment horizon"
        );
        assert_eq!(
            d.handle(Request::DeleteBlock { id: id.clone() }, inside)
                .error_code,
            Some(ErrorCode::Locked),
            "{lock:?} must reject DeleteBlock inside commitment horizon"
        );
        let mut weaker = (*d.p.blocks[0].config).clone();
        weaker.one_off_sessions.clear();
        assert_eq!(
            d.handle(
                Request::UpdateBlock {
                    id: id.clone(),
                    config: weaker,
                    password: None,
                },
                inside,
            )
            .error_code,
            Some(ErrorCode::Locked),
            "{lock:?} must reject weakening UpdateBlock inside commitment horizon"
        );

        // Once the one-off session starts, commitment_locked clears while active lock takes over.
        let st_active = d.status(active);
        assert!(!st_active.blocks[0].commitment_locked, "{lock:?}");
        assert!(st_active.blocks[0].active, "{lock:?}");
        assert!(st_active.blocks[0].settings_locked, "{lock:?}");
        assert_eq!(
            d.handle(
                Request::CancelScheduledSession {
                    id: id.clone(),
                    start_ts,
                },
                active,
            )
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
    let (mut d_none, id_none) = daemon_with(
        BlockConfig {
            name: "NoLockOneOff".into(),
            websites: vec!["reddit.com".into()],
            schedule_enabled: false,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(
        d_none
            .handle(
                Request::ScheduleSession {
                    id: id_none.clone(),
                    start_ts,
                    end_ts,
                },
                now,
            )
            .ok
    );
    assert!(!d_none.status(inside).blocks[0].commitment_locked);
    let r_none = d_none.handle(
        Request::CancelScheduledSession {
            id: id_none,
            start_ts,
        },
        inside,
    );
    assert!(r_none.ok, "{:?}", r_none.error);

    // 2. Random lock: refused inside horizon, succeeds after UnlockScope::Settings challenge.
    let (mut d_rand, id_rand) = daemon_with(
        BlockConfig {
            name: "RandOneOff".into(),
            websites: vec!["reddit.com".into()],
            schedule_enabled: false,
            lock: LockKind::Random,
            random_length: 24,
            ..Default::default()
        },
        None,
    );
    assert!(
        d_rand
            .handle(
                Request::ScheduleSession {
                    id: id_rand.clone(),
                    start_ts,
                    end_ts,
                },
                now,
            )
            .ok
    );
    assert_eq!(
        d_rand
            .handle(
                Request::CancelScheduledSession {
                    id: id_rand.clone(),
                    start_ts,
                },
                inside,
            )
            .error_code,
        Some(ErrorCode::Locked)
    );
    let ch = d_rand.handle(
        Request::UnlockChallenge {
            id: id_rand.clone(),
            scope: UnlockScope::Settings,
        },
        inside,
    );
    assert!(ch.ok, "{:?}", ch.error);
    let text = ch.data.as_str().unwrap().to_string();
    let typed_at = inside + min_typing_seconds(text.chars().count()) + 1.0;
    assert!(
        d_rand
            .handle(
                Request::Unlock {
                    id: id_rand.clone(),
                    response: text,
                    scope: UnlockScope::Settings,
                },
                typed_at,
            )
            .ok
    );
    assert!(!d_rand.status(typed_at).blocks[0].commitment_locked);
    let r_rand = d_rand.handle(
        Request::CancelScheduledSession {
            id: id_rand,
            start_ts,
        },
        typed_at,
    );
    assert!(r_rand.ok, "{:?}", r_rand.error);

    // 3. Password lock: refused inside horizon, succeeds after UnlockScope::Settings unlock.
    let (pw, _) = test_password();
    let (mut d_pw, id_pw) = daemon_with(
        BlockConfig {
            name: "PwOneOff".into(),
            websites: vec!["reddit.com".into()],
            schedule_enabled: false,
            lock: LockKind::Password,
            ..Default::default()
        },
        Some(&pw),
    );
    assert!(
        d_pw.handle(
            Request::ScheduleSession {
                id: id_pw.clone(),
                start_ts,
                end_ts,
            },
            now,
        )
        .ok
    );
    assert_eq!(
        d_pw.handle(
            Request::CancelScheduledSession {
                id: id_pw.clone(),
                start_ts,
            },
            inside,
        )
        .error_code,
        Some(ErrorCode::Locked)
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
    let r_pw = d_pw.handle(
        Request::CancelScheduledSession {
            id: id_pw,
            start_ts,
        },
        inside,
    );
    assert!(r_pw.ok, "{:?}", r_pw.error);

    // 4. Cooldown lock: refused inside horizon, succeeds after cooldown countdown and confirm.
    let (mut d_cd, id_cd) = daemon_with(
        BlockConfig {
            name: "CdOneOff".into(),
            websites: vec!["reddit.com".into()],
            schedule_enabled: false,
            lock: LockKind::Cooldown,
            cooldown_minutes: 5,
            ..Default::default()
        },
        None,
    );
    d_cd.p.settings.warning_minutes = vec![15, 5];
    assert!(
        d_cd.handle(
            Request::ScheduleSession {
                id: id_cd.clone(),
                start_ts,
                end_ts,
            },
            now,
        )
        .ok
    );
    let cd_start = start_ts - 600.0;
    assert_eq!(
        d_cd.handle(
            Request::CancelScheduledSession {
                id: id_cd.clone(),
                start_ts,
            },
            cd_start,
        )
        .error_code,
        Some(ErrorCode::Locked)
    );
    let req = d_cd.handle(
        Request::RequestCooldownUnlock { id: id_cd.clone() },
        cd_start,
    );
    assert!(req.ok, "{:?}", req.error);
    let unlock_at = req.data.as_f64().unwrap();
    d_cd.tick(cd_start + 60.0, 60.0, 60.0);
    assert_eq!(d_cd.p.blocks[0].rt.cooldown_unlock_at, unlock_at);
    let confirm_at = unlock_at + 1.0;
    assert!(
        d_cd.handle(
            Request::Unlock {
                id: id_cd.clone(),
                response: String::new(),
                scope: UnlockScope::Settings,
            },
            confirm_at,
        )
        .ok
    );
    let r_cd = d_cd.handle(
        Request::CancelScheduledSession {
            id: id_cd,
            start_ts,
        },
        confirm_at,
    );
    assert!(r_cd.ok, "{:?}", r_cd.error);
}

#[test]
fn cancel_scheduled_session_enforces_exit_cooldown_on_active_unlocked_blocks() {
    let now = 1_800_000_000.0;
    let future_start = now + 7200.0;
    let future_end = future_start + 3600.0;

    // 1. Active unlocked (LockKind::None) block: invalid requests must not arm a cooldown,
    //    valid request arms 30s SchedulePause cooldown and succeeds when retried in grace window.
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "ActiveUnlocked".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::None,
            ..Default::default()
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
            now,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::ScheduleSession {
                id: id.clone(),
                start_ts: future_start,
                end_ts: future_end,
            },
            now,
        )
        .ok
    );

    // Non-finite timestamp and missing session fail before arming exit cooldown.
    let bad_ts = d.handle(
        Request::CancelScheduledSession {
            id: id.clone(),
            start_ts: f64::NAN,
        },
        now + 1.0,
    );
    assert_eq!(bad_ts.error_code, Some(ErrorCode::InvalidInput));
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());

    let missing = d.handle(
        Request::CancelScheduledSession {
            id: id.clone(),
            start_ts: future_start + 999.0,
        },
        now + 1.0,
    );
    assert_eq!(missing.error_code, Some(ErrorCode::NotFound));
    assert!(d.p.blocks[0].rt.exit_cooldowns.is_empty());

    // First valid cancel arms the 30-second SchedulePause cooldown.
    let first = d.handle(
        Request::CancelScheduledSession {
            id: id.clone(),
            start_ts: future_start,
        },
        now + 2.0,
    );
    assert!(!first.ok);
    assert_eq!(first.error_code, Some(ErrorCode::Cooldown));
    let cd = d.p.blocks[0]
        .rt
        .exit_cooldowns
        .get(&ExitCooldownAction::SchedulePause)
        .copied()
        .expect("SchedulePause cooldown must be armed");
    assert!((cd.until - (now + 2.0 + EXIT_COOLDOWN_SECONDS)).abs() < 0.01);
    assert_eq!(d.p.blocks[0].config.one_off_sessions.len(), 1);

    // Retry before cooldown expires is still refused.
    let too_early = d.handle(
        Request::CancelScheduledSession {
            id: id.clone(),
            start_ts: future_start,
        },
        now + 10.0,
    );
    assert!(!too_early.ok);
    assert_eq!(too_early.error_code, Some(ErrorCode::Cooldown));
    assert_eq!(d.p.blocks[0].config.one_off_sessions.len(), 1);

    // Retry inside the ready grace window succeeds and removes the session.
    let ready_at = now + 2.0 + EXIT_COOLDOWN_SECONDS + 1.0;
    let second = d.handle(
        Request::CancelScheduledSession {
            id: id.clone(),
            start_ts: future_start,
        },
        ready_at,
    );
    assert!(second.ok, "{:?}", second.error);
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
        BlockConfig {
            name: "ActiveLocked".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Password,
            ..Default::default()
        },
        Some(&pw),
    );
    assert!(
        d_pw.handle(
            Request::StartBlock {
                id: id_pw.clone(),
                minutes: 30,
                pomodoro: None,
            },
            now,
        )
        .ok
    );
    assert!(
        d_pw.handle(
            Request::ScheduleSession {
                id: id_pw.clone(),
                start_ts: future_start,
                end_ts: future_end,
            },
            now,
        )
        .ok
    );
    // Locked attempt fails with Locked and does not arm exit cooldown.
    let locked = d_pw.handle(
        Request::CancelScheduledSession {
            id: id_pw.clone(),
            start_ts: future_start,
        },
        now + 1.0,
    );
    assert_eq!(locked.error_code, Some(ErrorCode::Locked));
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
    let after_unlock = d_pw.handle(
        Request::CancelScheduledSession {
            id: id_pw,
            start_ts: future_start,
        },
        now + 3.0,
    );
    assert!(after_unlock.ok, "{:?}", after_unlock.error);
    assert!(d_pw.p.blocks[0].config.one_off_sessions.is_empty());
    assert!(d_pw.p.blocks[0].rt.exit_cooldowns.is_empty());
}

#[test]
fn apply_block_update_transition_parity_password_guesses_boot_id_pomodoro_and_locks() {
    // 1. Live password update keeps the new hash and clears self.p.guesses.
    let (password, wrong) = test_password();
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "PwBlock".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Password,
            ..Default::default()
        },
        Some(&password),
    );
    let old_hash = d.p.blocks[0].password_hash.clone();
    d.p.guesses.insert(id.clone(), (2, T + 60.0));
    d.runtime_dirty = false;

    let new_pw = format!("{wrong}-next-2026");
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: (*d.p.blocks[0].config).clone(),
            password: Some(new_pw),
        },
        T + 1.0,
    );
    assert!(r.ok, "{:?}", r.error);
    assert!(!d.p.blocks[0].password_hash.is_empty());
    assert_ne!(d.p.blocks[0].password_hash, old_hash);
    assert!(!d.p.guesses.contains_key(&id));
    assert!(d.runtime_dirty);

    // 2. protect_boot_id refreshes only when protect_until changes to a future timestamp.
    let mut dp = Daemon::new(
        Persisted::default(),
        "boot-new".into(),
        Capabilities::all("test"),
    );
    let prot_id = dp
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Prot".into(),
                    websites: vec!["reddit.com".into()],
                    lock: LockKind::Restart,
                    protect_until: T + DAY,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    dp.p.blocks[0].rt.protect_boot_id = "boot-old".into();
    dp.runtime_dirty = false;

    let mut same_prot = (*dp.p.blocks[0].config).clone();
    same_prot.websites.push("x.com".into());
    assert!(
        dp.handle(
            Request::UpdateBlock {
                id: prot_id.clone(),
                config: same_prot.clone(),
                password: None,
            },
            T + 5.0,
        )
        .ok
    );
    assert_eq!(dp.p.blocks[0].rt.protect_boot_id, "boot-old");
    assert!(!dp.runtime_dirty);

    same_prot.protect_until = T + 2.0 * DAY;
    assert!(
        dp.handle(
            Request::UpdateBlock {
                id: prot_id,
                config: same_prot,
                password: None,
            },
            T + 10.0,
        )
        .ok
    );
    assert_eq!(dp.p.blocks[0].rt.protect_boot_id, "boot-new");
    assert!(dp.runtime_dirty);

    // 3. Pomodoro cycle_start preserves rhythm when unchanged and resets when changed.
    let (mut dpomo, pomo_id) = daemon_with(
        BlockConfig {
            name: "Pomo".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::None,
            break_every: 25,
            break_length: 5,
            ..Default::default()
        },
        None,
    );
    assert!(
        dpomo
            .handle(
                Request::StartBlock {
                    id: pomo_id.clone(),
                    minutes: 60,
                    pomodoro: None,
                },
                T,
            )
            .ok
    );
    assert_eq!(dpomo.p.blocks[0].rt.cycle_start, T);
    dpomo.runtime_dirty = false;

    let mut same_pomo = (*dpomo.p.blocks[0].config).clone();
    same_pomo.websites.push("x.com".into());
    assert!(
        dpomo
            .handle(
                Request::UpdateBlock {
                    id: pomo_id.clone(),
                    config: same_pomo.clone(),
                    password: None,
                },
                T + 120.0,
            )
            .ok
    );
    assert_eq!(dpomo.p.blocks[0].rt.cycle_start, T);
    assert!(!dpomo.runtime_dirty);

    same_pomo.break_every = 30;
    assert!(
        dpomo
            .handle(
                Request::UpdateBlock {
                    id: pomo_id,
                    config: same_pomo,
                    password: None,
                },
                T + 180.0,
            )
            .ok
    );
    assert_eq!(dpomo.p.blocks[0].rt.cycle_start, T + 180.0);
    assert!(dpomo.runtime_dirty);

    // 4. Leaving Random and Cooldown locks invalidates stale challenges, backoff, and cooldowns.
    let (mut dl, rand_id) = daemon_with(
        BlockConfig {
            name: "Rand".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Random,
            random_length: 20,
            ..Default::default()
        },
        None,
    );
    let cool_id = dl
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Cool".into(),
                    websites: vec!["x.com".into()],
                    lock: LockKind::Cooldown,
                    cooldown_minutes: 5,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        dl.handle(
            Request::StartBlock {
                id: rand_id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    assert!(
        dl.handle(
            Request::UnlockChallenge {
                id: rand_id.clone(),
                scope: UnlockScope::Session,
            },
            after_grace,
        )
        .ok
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
    assert!(
        dl.handle(
            Request::UpdateBlock {
                id: rand_id.clone(),
                config: BlockConfig {
                    name: "Rand".into(),
                    websites: vec!["reddit.com".into()],
                    lock: LockKind::Strict,
                    ..Default::default()
                },
                password: None,
            },
            after_session,
        )
        .ok
    );
    assert!(!dl.challenges.contains_key(&rand_id));
    assert!(!dl.random_backoff.contains_key(&rand_id));
    assert!(!dl.challenge_requests.contains_key(&rand_id));

    dl.runtime_dirty = false;
    assert!(
        dl.handle(
            Request::UpdateBlock {
                id: cool_id.clone(),
                config: BlockConfig {
                    name: "Cool".into(),
                    websites: vec!["x.com".into()],
                    lock: LockKind::Strict,
                    ..Default::default()
                },
                password: None,
            },
            after_session,
        )
        .ok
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
        let cfg = BlockConfig {
            name: "Focus".into(),
            lock,
            ..Default::default()
        };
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
    let (mut d, _id) = daemon_with(
        BlockConfig {
            name: "WeeklyStrict".into(),
            websites: vec!["reddit.com".into()],
            schedule: vec![[mow, mow + 60]],
            schedule_enabled: true,
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    d.p.settings.warning_minutes = vec![60, 15];

    // Inside the 60m horizon: shrinking commitment_horizon_minutes() via SetSettings is refused.
    assert!(d.status(inside_60m).blocks[0].commitment_locked);
    let r_clear = d.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![],
                ..d.p.settings.clone()
            },
        },
        inside_60m,
    );
    assert!(!r_clear.ok);
    assert_eq!(r_clear.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.settings.warning_minutes, vec![60, 15]);

    let r_shrink = d.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![15],
                ..d.p.settings.clone()
            },
        },
        inside_60m,
    );
    assert!(!r_shrink.ok);
    assert_eq!(r_shrink.error_code, Some(ErrorCode::Locked));

    // Inside the 60m horizon: shrinking via ImportConfig (Merge and Replace) is also refused.
    for mode in [ImportMode::Merge, ImportMode::Replace] {
        let bundle = ExportBundle {
            format_version: EXPORT_FORMAT_VERSION,
            exported_at: Some(inside_60m),
            deepwork_version: Some(deepwork_core::VERSION.into()),
            blocks: Vec::new(),
            custom_lists: Vec::new(),
            settings: Settings {
                warning_minutes: vec![],
                ..d.p.settings.clone()
            },
            stats: None,
            sessions: None,
        };
        let r_import = d.handle(
            Request::ImportConfig {
                bundle,
                mode,
                import_stats: false,
            },
            inside_60m,
        );
        assert!(!r_import.ok, "ImportConfig ({mode:?}) must fail");
        assert_eq!(r_import.error_code, Some(ErrorCode::Locked));
        assert_eq!(d.p.settings.warning_minutes, vec![60, 15]);
    }

    // Keeping commitment_horizon_minutes() unchanged ([60, 15] -> [60]) is allowed.
    let r_same = d.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![60],
                ..d.p.settings.clone()
            },
        },
        inside_60m,
    );
    assert!(r_same.ok, "{:?}", r_same.error);
    assert_eq!(d.p.settings.warning_minutes, vec![60]);

    // Increasing warning_minutes ([15] -> [30]) while inside horizon is allowed.
    d.p.settings.warning_minutes = vec![15];
    let inside_15m = start - 10.0 * 60.0;
    assert!(d.status(inside_15m).blocks[0].commitment_locked);
    let r_inc = d.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![30],
                ..d.p.settings.clone()
            },
        },
        inside_15m,
    );
    assert!(r_inc.ok, "{:?}", r_inc.error);
    assert_eq!(d.p.settings.warning_minutes, vec![30]);

    // Changing [5, 1] -> [] keeps horizon at the 5-minute floor, so it is allowed.
    d.p.settings.warning_minutes = vec![5, 1];
    let inside_5m = start - 2.0 * 60.0;
    assert!(d.status(inside_5m).blocks[0].commitment_locked);
    let r_floor = d.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![],
                ..d.p.settings.clone()
            },
        },
        inside_5m,
    );
    assert!(r_floor.ok, "{:?}", r_floor.error);
    assert!(d.p.settings.warning_minutes.is_empty());

    // Outside the commitment horizon: shrinking warning_minutes succeeds.
    d.p.settings.warning_minutes = vec![60];
    assert!(!d.status(outside_60m).blocks[0].commitment_locked);
    let r_outside = d.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![],
                ..d.p.settings.clone()
            },
        },
        outside_60m,
    );
    assert!(r_outside.ok, "{:?}", r_outside.error);
    assert!(d.p.settings.warning_minutes.is_empty());
}

#[test]
fn shrinking_commitment_horizon_respects_one_off_sessions_none_lock_and_settings_unlock() {
    let now = 1_800_000_000.0;
    let start_ts = now + 30.0 * 60.0;
    let end_ts = start_ts + 3600.0;

    // 1. LockKind::None inside the horizon never blocks shrinking warning_minutes.
    let (mut d_none, id_none) = daemon_with(
        BlockConfig {
            name: "NoLock".into(),
            websites: vec!["reddit.com".into()],
            schedule_enabled: false,
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    d_none.p.settings.warning_minutes = vec![60];
    assert!(
        d_none
            .handle(
                Request::ScheduleSession {
                    id: id_none,
                    start_ts,
                    end_ts,
                },
                now,
            )
            .ok
    );
    let r_none = d_none.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![],
                ..d_none.p.settings.clone()
            },
        },
        now,
    );
    assert!(r_none.ok, "{:?}", r_none.error);

    // 2. Random-locked one-off session (schedule_enabled=false) inside 60m horizon:
    //    refused until UnlockScope::Settings succeeds, then allowed.
    let (mut d_rand, id_rand) = daemon_with(
        BlockConfig {
            name: "OneOffRand".into(),
            websites: vec!["reddit.com".into()],
            schedule_enabled: false,
            lock: LockKind::Random,
            random_length: 24,
            ..Default::default()
        },
        None,
    );
    d_rand.p.settings.warning_minutes = vec![60];
    assert!(
        d_rand
            .handle(
                Request::ScheduleSession {
                    id: id_rand.clone(),
                    start_ts,
                    end_ts,
                },
                now,
            )
            .ok
    );
    assert!(d_rand.status(now).blocks[0].commitment_locked);
    let r_locked = d_rand.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![],
                ..d_rand.p.settings.clone()
            },
        },
        now,
    );
    assert!(!r_locked.ok);
    assert_eq!(r_locked.error_code, Some(ErrorCode::Locked));

    // Unlock settings via Random challenge, then shrinking warning_minutes succeeds.
    let ch = d_rand.handle(
        Request::UnlockChallenge {
            id: id_rand.clone(),
            scope: UnlockScope::Settings,
        },
        now,
    );
    assert!(ch.ok, "{:?}", ch.error);
    let text = ch.data.as_str().unwrap().to_string();
    let typed_at = now + min_typing_seconds(text.chars().count()) + 1.0;
    assert!(
        d_rand
            .handle(
                Request::Unlock {
                    id: id_rand,
                    response: text,
                    scope: UnlockScope::Settings,
                },
                typed_at,
            )
            .ok
    );
    assert!(!d_rand.status(typed_at).blocks[0].commitment_locked);
    let r_unlocked = d_rand.handle(
        Request::SetSettings {
            settings: Settings {
                warning_minutes: vec![],
                ..d_rand.p.settings.clone()
            },
        },
        typed_at,
    );
    assert!(r_unlocked.ok, "{:?}", r_unlocked.error);
    assert!(d_rand.p.settings.warning_minutes.is_empty());
}

#[test]
fn metering_and_block_page_settings_guarded_when_locked_active_metering_or_frozen() {
    let base_settings = Settings {
        idle_timeout_minutes: 0,
        foreground_app_metering: false,
        block_message: "Stay focused".into(),
        block_quotes: vec!["Deep work".into()],
        redirect_url: "https://tasks.example.com".into(),
        ..Settings::default()
    };

    let weakening_cases = |base: &Settings| {
        vec![
            (
                "enable idle timeout",
                Settings {
                    idle_timeout_minutes: 5,
                    ..base.clone()
                },
            ),
            (
                "enable foreground app metering",
                Settings {
                    foreground_app_metering: true,
                    ..base.clone()
                },
            ),
            (
                "change block message",
                Settings {
                    block_message: "Different message".into(),
                    ..base.clone()
                },
            ),
            (
                "change block quotes",
                Settings {
                    block_quotes: vec!["Other quote".into()],
                    ..base.clone()
                },
            ),
            (
                "change redirect URL",
                Settings {
                    redirect_url: "https://other.example.com".into(),
                    ..base.clone()
                },
            ),
        ]
    };

    let assert_all_weakening_rejected = |d: &mut Daemon, base: &Settings, now: f64, ctx: &str| {
        for (label, candidate) in weakening_cases(base) {
            let r = d.handle(
                Request::SetSettings {
                    settings: candidate,
                },
                now,
            );
            assert!(
                !r.ok && r.error_code == Some(ErrorCode::Locked),
                "{ctx}: expected {label} to be rejected as Locked, got {r:?}"
            );
        }
    };

    // 1. Locked block (protected with Strict lock).
    let (mut d_locked, _) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            protect_until: T + DAY,
            ..sites()
        },
        None,
    );
    d_locked.p.settings = base_settings.clone();
    assert_all_weakening_rejected(&mut d_locked, &base_settings, T, "locked block");

    // 2. Active unlocked block.
    let (mut d_active, id_active) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            ..sites()
        },
        None,
    );
    d_active.p.settings = base_settings.clone();
    assert!(
        d_active
            .handle(
                Request::StartBlock {
                    id: id_active,
                    minutes: 30,
                    pomodoro: None,
                },
                T,
            )
            .ok
    );
    assert_all_weakening_rejected(&mut d_active, &base_settings, T + 1.0, "active block");

    // 3. Usage-metering-protected unlocked block (not yet exhausted / not in window).
    let (mut d_metered, _) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            usage_limit_enabled: true,
            usage_limit_minutes: 30,
            ..sites()
        },
        None,
    );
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
        Request::SetSettings {
            settings: Settings {
                idle_timeout_minutes: 3,
                ..d_metered.p.settings.clone()
            },
        },
        T,
    );
    assert!(!r_shrink.ok && r_shrink.error_code == Some(ErrorCode::Locked));

    let r_longer = d_metered.handle(
        Request::SetSettings {
            settings: Settings {
                idle_timeout_minutes: 20,
                ..d_metered.p.settings.clone()
            },
        },
        T,
    );
    assert!(r_longer.ok, "{:?}", r_longer.error);

    let r_stricter = d_metered.handle(
        Request::SetSettings {
            settings: Settings {
                idle_timeout_minutes: 0,
                foreground_app_metering: false,
                ..d_metered.p.settings.clone()
            },
        },
        T,
    );
    assert!(r_stricter.ok, "{:?}", r_stricter.error);

    // 4. Frozen daemon with no blocks.
    let mut d_frozen = Daemon::new(
        Persisted {
            settings: base_settings.clone(),
            ..Persisted::default()
        },
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert!(d_frozen.handle(Request::Freeze { minutes: 10 }, T).ok);
    assert_all_weakening_rejected(&mut d_frozen, &base_settings, T + 1.0, "frozen");

    // 5. Idle daemon (not locked, active, usage-metering-protected, or frozen)
    // allows all metering and global block-page edits.
    let mut d_idle = Daemon::new(
        Persisted {
            settings: base_settings.clone(),
            ..Persisted::default()
        },
        "boot-1".into(),
        Capabilities::all("test"),
    );
    for (label, candidate) in weakening_cases(&base_settings) {
        let r = d_idle.handle(
            Request::SetSettings {
                settings: candidate,
            },
            T,
        );
        assert!(r.ok, "idle daemon should allow {label}: {:?}", r.error);
        d_idle.p.settings = base_settings.clone();
    }
}

use super::*;

#[test]
fn hardcore_blocks() {
    let hardcore = BlockConfig {
        lock: LockKind::Hardcore,
        apps: vec!["steam".into()],
        ..Default::default()
    };
    let (mut d, id) = daemon_with(hardcore.clone(), None);
    let off = Settings {
        block_doh: false,
        https_filter: false,
        ..Settings::default()
    };
    assert!(d.handle(Request::SetSettings { settings: off }, T).ok);
    assert_eq!(d.tick(T, 1.0, 1.0).hardcore_until, 0.0);

    // At most 7 days in one go.
    let start = |d: &mut Daemon, minutes, now| {
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes,
                pomodoro: None,
            },
            now,
        )
    };
    assert!(!start(&mut d, 7 * 24 * 60 + 1, T).ok);
    assert!(start(&mut d, 120, T).ok);
    assert!(
        !start(&mut d, 7 * 24 * 60, T + 60.0).ok,
        "extending counts too"
    );

    // During the 60s undo grace window, hardcore admin revocation has not armed yet.
    assert_eq!(d.tick(T + 1.0, 1.0, 1.0).hardcore_until, 0.0);

    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    let plan = d.tick(after_grace, 1.0, 1.0);
    assert_eq!(plan.hardcore_until, T + 120.0 * 60.0);
    assert!(plan.block_tunnels);
    // The VPN list comes with it, and the network protections are on
    // even though the settings say otherwise.
    assert!(plan.domains.contains("torproject.org"));
    assert!(plan.apps.block.iter().any(|(a, _)| a == "openvpn"));
    assert!(plan.block_doh && plan.https_filter);

    // Strict: no stopping, no unlocking, no changing the lock.
    assert!(
        !d.handle(Request::StopBlock { id: id.clone() }, after_grace + 1.0)
            .ok
    );
    assert!(
        !d.handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            after_grace + 1.0
        )
        .ok
    );
    assert!(
        !d.handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Settings,
            },
            after_grace + 1.0
        )
        .ok
    );
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: BlockConfig {
                lock: LockKind::Strict,
                ..hardcore.clone()
            },
            password: None,
        },
        after_grace + 1.0,
    );
    assert!(!r.ok);

    // A break unblocks websites and apps, while administrator rights and
    // VPN tunnel blocking stay active.
    let mut b = d.p.blocks[0].clone();
    b.rt.pause_until = T + 600.0;
    d.p.blocks[0] = b;
    let plan = d.tick(after_grace + 2.0, 1.0, 1.0);
    assert_eq!(plan.hardcore_until, T + 120.0 * 60.0);
    assert!(plan.block_tunnels && plan.domains.is_empty());

    // Over: everything comes back.
    let plan = d.tick(T + 121.0 * 60.0, 1.0, 1.0);
    assert_eq!(plan.hardcore_until, 0.0);
    assert!(!plan.block_tunnels);
}

#[test]
fn hardcore_blocks_together_stop_after_7_days() {
    let hardcore = |name: &str| BlockConfig {
        name: name.into(),
        lock: LockKind::Hardcore,
        apps: vec!["steam".into()],
        ..Default::default()
    };
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let mut ids = vec![];
    for name in ["A", "B", "C"] {
        let r = d.handle(
            Request::CreateBlock {
                config: hardcore(name),
                password: None,
            },
            T,
        );
        ids.push(r.data.as_str().unwrap().to_string());
    }
    let start = |d: &mut Daemon, i: usize, minutes, now| {
        d.handle(
            Request::StartBlock {
                id: ids[i].clone(),
                minutes,
                pomodoro: None,
            },
            now,
        )
    };
    let day = 24 * 60;
    assert!(start(&mut d, 0, 6 * day, T).ok);
    // Hardcore arms once the 60-second undo grace window ends.
    let armed = T + STRICT_UNDO_GRACE;
    tick_through(&mut d, armed, T + 5.0 * DAY);
    // A second hardcore block continues the stretch: 7 days from `armed`.
    let r = start(&mut d, 1, 3 * day, T + 5.0 * DAY);
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("at most 7 days"));
    assert!(start(&mut d, 1, 2 * day, T + 5.0 * DAY).ok);
    let plan = tick_through(
        &mut d,
        T + 5.0 * DAY + STRICT_UNDO_GRACE,
        T + 7.0 * DAY - 60.0,
    );
    assert_eq!(plan.hardcore_until, T + 7.0 * DAY);
    let plan = tick_through(&mut d, T + 7.0 * DAY - 60.0, armed + 7.0 * DAY + 600.0);
    assert_eq!(plan.hardcore_until, 0.0);

    // Right after, a third one can't take the rights away again...
    let r = start(&mut d, 2, day, armed + 7.0 * DAY + 600.0);
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("back for an hour"));
    // ...but once they've been back for an hour, it can.
    let later = armed + 7.0 * DAY + 600.0 + HARDCORE_BREAK;
    tick_through(&mut d, armed + 7.0 * DAY + 600.0, later);
    assert!(start(&mut d, 2, day, later).ok);
    assert_eq!(
        d.tick(later + STRICT_UNDO_GRACE + 1.0, 1.0, 1.0)
            .hardcore_until,
        later + DAY
    );
}

/// However hardcore windows are chained (here: a session longer than
/// allowed, as a schedule could make it), rights come back after 7 days.
#[test]
fn hardcore_rights_come_back_after_7_days() {
    let (mut d, _) = daemon_with(
        BlockConfig {
            lock: LockKind::Hardcore,
            apps: vec!["steam".into()],
            ..Default::default()
        },
        None,
    );
    d.p.blocks[0].rt.session_start = T;
    d.p.blocks[0].rt.session_until = T + 10.0 * DAY;
    let plan = tick_through(&mut d, T, T + 6.0 * DAY);
    assert_eq!(plan.hardcore_until, T + 7.0 * DAY);
    let plan = tick_through(&mut d, T + 6.0 * DAY, T + 7.0 * DAY + 60.0);
    assert_eq!(plan.hardcore_until, 0.0, "rights are back");
    assert!(plan.block_tunnels, "the block itself goes on");
    assert!(
        d.events
            .iter()
            .any(|e| e.kind == "hardcore_break" && e.ts >= T + 7.0 * DAY)
    );
    let plan = tick_through(&mut d, T + 7.0 * DAY + 60.0, T + 7.0 * DAY + 3000.0);
    assert_eq!(plan.hardcore_until, 0.0, "for an hour");
    let back = T + 7.0 * DAY + 60.0 + HARDCORE_BREAK;
    let plan = tick_through(&mut d, T + 7.0 * DAY + 3000.0, back);
    assert_eq!(plan.hardcore_until, T + 10.0 * DAY, "then hardcore again");
    // The stretch survives a restart of the service.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d2 = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert_eq!(
        d2.tick(back + 60.0, 1.0, 1.0).hardcore_until,
        T + 10.0 * DAY
    );
    assert_eq!(d2.p.hardcore_since, d.p.hardcore_since);
}

/// An unlocked block running for 30 days can't be made hardcore: that
/// would keep administrator rights away for longer than 7 days.
#[test]
fn long_sessions_cant_become_hardcore() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            apps: vec!["steam".into()],
            ..Default::default()
        },
        None,
    );
    let hardcore = BlockConfig {
        lock: LockKind::Hardcore,
        ..(*d.p.blocks[0].config).clone()
    };
    let update = |d: &mut Daemon, now| {
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: hardcore.clone(),
                password: None,
            },
            now,
        )
    };
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30 * 24 * 60,
                pomodoro: None,
            },
            T
        )
        .ok
    );
    let r = update(&mut d, T + 60.0);
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("at most 7 days"));
    assert_ne!(d.p.blocks[0].config.lock, LockKind::Hardcore);

    let r = d.handle(Request::StopBlock { id: id.clone() }, T + 120.0);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    assert!(
        d.handle(
            Request::StopBlock { id: id.clone() },
            T + 120.0 + EXIT_COOLDOWN_SECONDS
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
                pomodoro: None,
            },
            T + 180.0
        )
        .ok
    );
    assert!(update(&mut d, T + 240.0).ok, "a short one may");
    // Once hardcore, adding to it is fine.
    let mut more = (*d.p.blocks[0].config).clone();
    more.apps.push("lutris".into());
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: more,
            password: None,
        },
        T + 300.0,
    );
    assert!(r.ok, "{:?}", r.error);
}

#[test]
fn hardcore_schedules_leave_time_free() {
    let week = |ranges: Vec<[u32; 2]>| BlockConfig {
        lock: LockKind::Hardcore,
        websites: vec!["reddit.com".into()],
        schedule: ranges,
        schedule_enabled: true,
        ..Default::default()
    };
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let create = |d: &mut Daemon, cfg| {
        d.handle(
            Request::CreateBlock {
                config: cfg,
                password: None,
            },
            T,
        )
    };
    let r = create(&mut d, week(vec![[0, WEEK_MINUTES]]));
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("leave some time free"));
    // Fine alone, but not together with a block covering the rest.
    assert!(create(&mut d, week(vec![[0, 5000]])).ok);
    assert!(!create(&mut d, week(vec![[5000, WEEK_MINUTES]])).ok);
    assert!(create(&mut d, week(vec![[5000, WEEK_MINUTES - 30]])).ok);
    // Strict blocks may cover the whole week.
    let strict = BlockConfig {
        lock: LockKind::Strict,
        ..week(vec![[0, WEEK_MINUTES]])
    };
    assert!(create(&mut d, strict).ok);
}

#[test]
fn hardcore_break_keeps_tunnel_blocking_while_unblocking_sites_and_apps() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Hardcore,
            allowance_minutes: 10,
            websites: vec!["reddit.com".into()],
            apps: vec!["steam".into()],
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
            T,
        )
        .ok
    );
    // Advance past the 60s undo grace window so Hardcore enforcement is active.
    let plan = d.tick(T + 61.0, 1.0, 1.0);
    assert!(plan.block_tunnels);
    assert!(plan.domains.contains("reddit.com"));
    assert!(plan.apps.block.iter().any(|(a, _)| a == "steam"));

    // Start an allowance break: websites and apps unblock, VPN tunnels stay blocked.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 70.0,
        )
        .ok
    );
    let plan = d.tick(T + 71.0, 1.0, 1.0);
    assert!(plan.block_tunnels);
    assert!(plan.domains.is_empty());
    assert!(plan.apps.block.is_empty());
    assert!(!plan.block_doh && !plan.https_filter);

    // When the Hardcore window ends, tunnel blocking stops too.
    let plan = d.tick(T + 61.0 * 60.0, 1.0, 1.0);
    assert!(!plan.block_tunnels);
}

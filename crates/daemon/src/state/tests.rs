use super::*;

const T: f64 = 1_800_000_000.0;

fn daemon_with(cfg: BlockConfig, password: Option<&str>) -> (Daemon, String) {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let r = d.handle(
        Request::CreateBlock {
            config: cfg,
            password: password.map(Into::into),
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let id = r.data.as_str().unwrap().to_string();
    (d, id)
}

/// A password and a wrong guess, generated so that no password is
/// written into the code.
fn test_password() -> (String, String) {
    let password = random_text(12);
    let wrong = password[1..].to_string();
    (password, wrong)
}

fn sites() -> BlockConfig {
    BlockConfig {
        name: "Social".into(),
        websites: vec!["reddit.com".into()],
        ..Default::default()
    }
}

#[test]
fn start_tick_and_plan() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            apps: vec!["steam".into()],
            ..sites()
        },
        None,
    );
    assert!(d.tick(T, 1.0, 1.0).domains.is_empty());
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30
            },
            T
        )
        .ok
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert_eq!(
        plan.apps.block,
        vec![("steam".to_string(), "Social".to_string())]
    );
    assert!(d.tick(T + 31.0 * 60.0, 1.0, 1.0).domains.is_empty());
    // session cleared after it ended
    assert_eq!(d.p.blocks[0].rt.session_until, 0.0);
}

#[test]
fn filter_lists_are_enforced() {
    let cfg = BlockConfig {
        lists: vec!["games".into()],
        ..Default::default()
    };
    let (mut d, id) = daemon_with(cfg, None);
    assert!(
        d.handle(Request::StartBlock { id, minutes: 10 }, T).ok,
        "a list alone is enough to start"
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(plan.domains.contains("store.steampowered.com"));
    assert!(plan.apps.block.iter().any(|(a, _)| a == "steam"));
}

#[test]
fn network_settings() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    assert!(
        d.p.settings.block_doh,
        "encrypted DNS blocking is on by default"
    );
    // nothing running: no network measures
    let plan = d.tick(T, 1.0, 1.0);
    assert!(!plan.block_doh && !plan.https_filter);
    let on = Settings {
        block_doh: true,
        https_filter: true,
        ..Settings::default()
    };
    assert!(d.handle(Request::SetSettings { settings: on }, T).ok);
    d.handle(Request::StartBlock { id, minutes: 30 }, T);
    let plan = d.tick(T + STRICT_UNDO_GRACE + 1.0, 1.0, 1.0);
    assert!(plan.block_doh && plan.https_filter);
    // locked: can't relax
    let off = Settings {
        block_doh: false,
        https_filter: false,
        ..Settings::default()
    };
    let r = d.handle(
        Request::SetSettings { settings: off },
        T + STRICT_UNDO_GRACE + 2.0,
    );
    assert!(!r.ok);
    assert!(
        r.error
            .unwrap()
            .contains("turn off encrypted DNS blocking or turn off HTTPS filtering")
    );
    assert!(d.status(T + STRICT_UNDO_GRACE + 2.0).settings.https_filter);
}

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

/// Tick every half hour from `from` to `to`, like the service does
/// every second; returns the last plan.
fn tick_through(d: &mut Daemon, from: f64, to: f64) -> Arc<Plan> {
    let mut t = from;
    let mut plan = d.tick(t, 1.0, 1.0);
    while t < to {
        t = (t + 1800.0).min(to);
        plan = d.tick(t, 1.0, 1.0);
    }
    plan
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
                minutes: 30 * 24 * 60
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
                minutes: 120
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
    d.handle(Request::StartBlock { id, minutes: 30 }, T);
    assert!(!set(&mut d, &off, T + 60.0));
    d.tick(T + 1801.0, 1.0, 1.0);
    assert!(set(&mut d, &off, T + 1801.0));
}

/// A schedule window from one hour before `T` to one hour after.
fn window_around_t() -> Vec<[u32; 2]> {
    let m = deepwork_core::model::minute_of_week(T) as u32;
    assert!(m >= 60 && m + 60 <= deepwork_core::model::WEEK_MINUTES);
    vec![[m - 60, m + 60]]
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

/// Websites added to a locked block, which is allowed, go behind the
/// ones it already blocked, so they can't push those out of the hosts
/// file's subdomains or Chromium's 1000-entry blocklist.
#[test]
fn websites_of_locked_blocks_come_first() {
    // A big unlocked block from before.
    let many: Vec<String> = (0..3000).map(|i| format!("a{i:04}.example")).collect();
    let (mut d, big) = daemon_with(
        BlockConfig {
            name: "Imported".into(),
            websites: many.clone(),
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                lock: LockKind::Strict,
                ..sites()
            },
            password: None,
        },
        T,
    );
    let locked = r.data.as_str().unwrap().to_string();
    for id in [&big, &locked] {
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T,
        );
    }
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    let plan = d.tick(after_grace, 1.0, 1.0);
    assert_eq!(plan.priority[0], "reddit.com");
    assert_eq!(plan.priority.len(), plan.domains.len());

    // Add thousands of sites that sort before it to the locked block.
    let mut cfg = (*d.p.blocks[1].config).clone();
    cfg.websites
        .extend((0..3000).map(|i| format!("a{i:04}.earlier")));
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: locked.clone(),
                config: cfg,
                password: None,
            },
            after_grace + 1.0
        )
        .ok
    );
    let plan = d.tick(after_grace + 2.0, 1.0, 1.0);
    assert_eq!(plan.priority[0], "reddit.com");
    assert!(plan.priority[1].ends_with(".earlier"));
    assert!(plan.priority[3001].ends_with(".example"));
    // Kept through a restart, forgotten once the lock is over.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert_eq!(
        d.tick(after_grace + 3.0, 1.0, 1.0).priority[0],
        "reddit.com"
    );
    d.tick(T + 3601.0, 1.0, 1.0);
    assert!(d.p.lock_order.is_empty());
}

/// A block protected until a date is locked while it isn't running too, so
/// websites added then (or right after it was made) still go behind the
/// ones it had once it runs.
#[test]
fn websites_of_protected_blocks_keep_their_place() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            protect_until: T + 7.0 * DAY,
            ..sites()
        },
        None,
    );
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites
        .extend((0..3000).map(|i| format!("a{i:04}.earlier")));
    let update = Request::UpdateBlock {
        id: id.clone(),
        config: cfg,
        password: None,
    };
    assert!(d.handle(update, T).ok);
    d.tick(T + 1.0, 1.0, 1.0);
    assert!(d.p.lock_order.contains_key("reddit.com"));

    let start = Request::StartBlock { id, minutes: 60 };
    assert!(d.handle(start, T + DAY).ok);
    let plan = d.tick(T + DAY, 1.0, 1.0);
    assert_eq!(plan.priority[0], "reddit.com");
    assert!(plan.priority[1].ends_with(".earlier"));
}

#[test]
fn lock_order_tracks_dirty_dedup_and_resets_across_updates_and_ticks() {
    let protect_until = T + 7.0 * DAY;
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            protect_until,
            websites: vec![
                "reddit.com".into(),
                "reddit.com".into(),
                "news.ycombinator.com".into(),
            ],
            ..Default::default()
        },
        None,
    );

    // Protected (non-enforcing) block enters lock_order during build_plan, deduplicating sites.
    d.config_dirty = false;
    let plan = d.tick(T, 1.0, 1.0);
    assert!(plan.domains.is_empty());
    assert!(
        d.config_dirty,
        "recording new locked sites marks config dirty"
    );
    assert_eq!(d.p.lock_order.len(), 2);
    assert_eq!(d.p.lock_order.get("news.ycombinator.com"), Some(&0));
    assert_eq!(d.p.lock_order.get("reddit.com"), Some(&1));
    assert_eq!(d.p.next_lock_order, 2);

    // Steady-state tick does not re-dirty state or advance next_lock_order.
    d.config_dirty = false;
    d.tick(T + 1.0, 1.0, 1.0);
    assert!(!d.config_dirty);
    assert_eq!(d.p.next_lock_order, 2);

    // Updating the locked block with a new site (plus duplicates) assigns the next slot on tick.
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites.push("alpha.example".into());
    cfg.websites.push("alpha.example".into());
    assert!(
        d.handle(
            Request::UpdateBlock {
                id,
                config: cfg,
                password: None,
            },
            T + 2.0,
        )
        .ok
    );
    d.config_dirty = false;
    d.tick(T + 3.0, 1.0, 1.0);
    assert!(
        d.config_dirty,
        "recording newly added locked site marks config dirty"
    );
    assert_eq!(d.p.lock_order.get("alpha.example"), Some(&2));
    assert_eq!(d.p.next_lock_order, 3);

    // Once protection expires and no block is locked, lock_order is pruned and next_lock_order resets to 0.
    d.config_dirty = false;
    d.tick(protect_until + 1.0, 1.0, 1.0);
    assert!(d.config_dirty, "pruning lock_order marks config dirty");
    assert!(d.p.lock_order.is_empty());
    assert_eq!(d.p.next_lock_order, 0);

    // Subsequent tick with empty lock_order stays clean.
    d.config_dirty = false;
    d.tick(protect_until + 2.0, 1.0, 1.0);
    assert!(!d.config_dirty);
    assert_eq!(d.p.next_lock_order, 0);
}

#[test]
fn empty_block_cannot_start() {
    let (mut d, id) = daemon_with(BlockConfig::default(), None);
    assert!(!d.handle(Request::StartBlock { id, minutes: 30 }, T).ok);
}

#[test]
fn random_lock_flow() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 10,
            ..sites()
        },
        None,
    );
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 60,
        },
        T,
    );
    d.tick(T, 1.0, 1.0);
    let r = d.handle(Request::StopBlock { id: id.clone() }, T + 5.0);
    assert!(!r.ok);
    assert!(
        !d.handle(Request::DeleteBlock { id: id.clone() }, T + 5.0)
            .ok
    );
    // weakening edit refused, strengthening accepted
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites.clear();
    assert!(
        !d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: cfg,
                password: None
            },
            T + 5.0
        )
        .ok
    );
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites.push("youtube.com".into());
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: cfg,
                password: None
            },
            T + 5.0
        )
        .ok
    );

    let text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 6.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(text.len(), deepwork_core::model::MIN_RANDOM_LENGTH as usize);
    // Wrong answer is rejected and rotates the challenge.
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: text[1..].to_string(),
                scope: UnlockScope::Session,
            },
            T + 12.0
        )
        .ok
    );
    let rotated = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 12.5,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(rotated, text);
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: rotated,
                scope: UnlockScope::Session,
            },
            T + 20.0
        )
        .ok
    );
    assert!(d.handle(Request::StopBlock { id: id.clone() }, T + 21.0).ok);
    assert!(d.tick(T + 22.0, 1.0, 1.0).domains.is_empty());
}

#[test]
fn password_lock_flow() {
    let (password, wrong) = test_password();
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Password,
            ..sites()
        },
        Some(&password),
    );
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 60,
        },
        T,
    );
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: wrong,
                scope: UnlockScope::Session,
            },
            T + 1.0
        )
        .ok
    );
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: password,
                scope: UnlockScope::Session,
            },
            T + 1.0
        )
        .ok
    );
    assert!(!d.status(T + 2.0).blocks[0].session_locked);
    assert!(d.status(T + 2.0).blocks[0].settings_locked);
}

#[test]
fn password_lock_requires_password() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                lock: LockKind::Password,
                ..sites()
            },
            password: None,
        },
        T,
    );
    assert!(!r.ok);
}

#[test]
fn strict_cannot_be_unlocked() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 60,
        },
        T,
    );
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    assert!(
        !d.handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            after_grace
        )
        .ok
    );
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            after_grace
        )
        .ok
    );
    assert!(d.handle(Request::StopBlock { id }, T + 3601.0).ok);
}

#[test]
fn restart_lock_survives_until_new_boot() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Restart,
            ..sites()
        },
        None,
    );
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 60,
        },
        T,
    );
    assert!(!d.handle(Request::StopBlock { id: id.clone() }, T + 1.0).ok);
    // simulate reboot: reload persisted state with a new boot id
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d2 = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-2".into(),
        Capabilities::all("test"),
    );
    d2.tick(T + 100.0, 1.0, 1.0);
    assert!(d2.handle(Request::StopBlock { id }, T + 101.0).ok);
}

#[test]
fn restart_lock_manual_start_during_rebooted_schedule_relocks() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Restart,
            schedule: vec![[0, WEEK_MINUTES]],
            schedule_enabled: true,
            ..sites()
        },
        None,
    );
    d.tick(T, 1.0, 1.0);
    assert!(!d.handle(Request::StopBlock { id: id.clone() }, T + 1.0).ok);

    // Simulate reboot while the scheduled window is still active.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d2 = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-2".into(),
        Capabilities::all("test"),
    );
    d2.tick(T + 100.0, 1.0, 1.0);
    assert!(!d2.p.blocks[0].locked(T + 100.0, "boot-2"));

    // Starting a manual session on the new boot must rebind the restart lock.
    assert!(
        d2.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T + 101.0,
        )
        .ok
    );
    assert!(
        !d2.handle(Request::StopBlock { id: id.clone() }, T + 102.0)
            .ok
    );

    // Another reboot unlocks it again.
    let json = serde_json::to_string(&d2.p).unwrap();
    let mut d3 = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-3".into(),
        Capabilities::all("test"),
    );
    d3.tick(T + 200.0, 1.0, 1.0);
    assert!(d3.handle(Request::StopBlock { id }, T + 201.0).ok);
}

#[test]
fn restart_lock_manual_start_relocks_reboot_unlocked_session() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Restart,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T,
        )
        .ok
    );
    assert!(!d.handle(Request::StopBlock { id: id.clone() }, T + 1.0).ok);

    // Simulate reboot: the manual session is still active, but unlocked on the new boot.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d2 = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-2".into(),
        Capabilities::all("test"),
    );
    d2.tick(T + 100.0, 1.0, 1.0);
    assert!(!d2.p.blocks[0].locked(T + 100.0, "boot-2"));

    // Calling StartBlock on the reboot-unlocked manual session re-locks it to boot-2.
    assert!(
        d2.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T + 101.0,
        )
        .ok
    );
    assert!(
        !d2.handle(Request::StopBlock { id: id.clone() }, T + 102.0)
            .ok
    );

    // Another reboot unlocks it again.
    let json = serde_json::to_string(&d2.p).unwrap();
    let mut d3 = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-3".into(),
        Capabilities::all("test"),
    );
    d3.tick(T + 200.0, 1.0, 1.0);
    assert!(d3.handle(Request::StopBlock { id }, T + 201.0).ok);
}

#[test]
fn allowance_breaks() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    assert!(
        !d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5
            },
            T
        )
        .ok,
        "not running"
    );
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 120,
        },
        T,
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 15
            },
            T + 1.0
        )
        .ok
    );
    assert!(d.tick(T + 2.0, 1.0, 1.0).domains.is_empty(), "paused");
    assert!(
        !d.tick(T + 1.0 + 601.0, 1.0, 1.0).domains.is_empty(),
        "allowance used up"
    );
    assert!(
        !d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1
            },
            T + 700.0
        )
        .ok
    );
}

#[test]
fn end_break_refunds() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            ..sites()
        },
        None,
    );
    d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 120,
        },
        T,
    );
    d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 10,
        },
        T,
    );
    d.handle(Request::EndBreak { id: id.clone() }, T + 60.0);
    assert!((d.p.blocks[0].allowance_left(T + 60.0) - 540.0).abs() < 1e-6);
}

#[test]
fn clock_jump_preserves_remaining_time() {
    let (mut d, id) = daemon_with(sites(), None);
    d.handle(Request::StartBlock { id, minutes: 60 }, T);
    d.tick(T + 1.0, 1.0, 1.0);
    // wall clock jumps two hours ahead within one tick
    let jumped = T + 2.0 + 7200.0;
    let plan = d.tick(jumped, 7201.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!((d.p.blocks[0].rt.session_until - (T + 3600.0 + 7200.0)).abs() < 1.0);
}

#[test]
fn kills_are_counted() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    d.record_kills(
        T,
        vec![
            ("steam".into(), "Games".into()),
            ("steam".into(), "Games".into()),
        ],
    );
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.blocked_apps, 2);
    assert_eq!(day.apps["steam"], 2);
    let ev: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 1 }, T).data).unwrap();
    assert_eq!(ev.len(), 1);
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

fn pomodoro_block(cfg: BlockConfig) -> BlockConfig {
    BlockConfig {
        break_every: 25,
        break_length: 5,
        lock: LockKind::Strict,
        ..cfg
    }
}

/// Fewer or shorter breaks are allowed while locked. The new rhythm starts
/// with focus, instead of counting from the window's start, where minute 33
/// of 30 + 5 would be a break.
#[test]
fn a_new_break_rhythm_starts_with_focus() {
    let (mut d, id) = daemon_with(pomodoro_block(sites()), None);
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120
            },
            T
        )
        .ok
    );
    d.tick(T + 1.0, 1.0, 1.0);
    let t = T + 33.0 * 60.0;
    d.tick(t, 1.0, 1.0);
    assert!(d.p.blocks[0].enforcing(t));
    for (every, length) in [(30, 5), (30, 1)] {
        let mut cfg = (*d.p.blocks[0].config).clone();
        (cfg.break_every, cfg.break_length) = (every, length);
        let r = d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: cfg,
                password: None,
            },
            t,
        );
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(
            d.p.blocks[0].pomodoro(t + 60.0),
            Some((false, (every as f64 - 1.0) * 60.0))
        );
        d.tick(t + 60.0, 1.0, 1.0);
        assert!(d.p.blocks[0].enforcing(t + 60.0));
    }
}

/// Adding schedule time before a running window (allowed while locked)
/// moves the window's start, but not the rhythm of its breaks.
#[test]
fn earlier_schedule_time_keeps_the_break_rhythm() {
    let m = deepwork_core::model::minute_of_week(T) as u32;
    assert!(m >= 60 && m + 60 <= WEEK_MINUTES);
    // 33 minutes into the window: focus.
    let cfg = pomodoro_block(BlockConfig {
        schedule: vec![[m - 33, m + 60]],
        schedule_enabled: true,
        ..sites()
    });
    for tick_first in [true, false] {
        let (mut d, id) = daemon_with(cfg.clone(), None);
        if tick_first {
            d.tick(T, 1.0, 1.0);
        }
        assert!(d.p.blocks[0].enforcing(T));
        // 25 more minutes before it: the window has run for 58 minutes, which
        // counted from its new start would be a break.
        let mut earlier = cfg.clone();
        earlier.schedule = vec![[m - 58, m + 60]];
        let r = d.handle(
            Request::UpdateBlock {
                id,
                config: earlier,
                password: None,
            },
            T,
        );
        assert!(r.ok, "{:?}", r.error);
        d.tick(T + 1.0, 1.0, 1.0);
        assert!(d.p.blocks[0].enforcing(T + 1.0), "tick first: {tick_first}");
    }
}

/// Wrong passwords: a few are free, then everyone waits longer and longer
/// between guesses, up to five minutes.
#[test]
fn guessing_passwords_gets_slow() {
    let (password, wrong) = test_password();
    let cfg = BlockConfig {
        lock: LockKind::Password,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, Some(&password));
    let start = Request::StartBlock {
        id: id.clone(),
        minutes: 600,
    };
    assert!(d.handle(start, T).ok);
    let unlock = |d: &mut Daemon, response: &str, t: f64| {
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: response.into(),
                scope: UnlockScope::Session,
            },
            t,
        )
        .error
        .unwrap_or_default()
    };
    for _ in 0..4 {
        assert_eq!(unlock(&mut d, &wrong, T), "Wrong password");
    }
    assert_eq!(
        unlock(&mut d, &wrong, T),
        "Wrong password. Try again in 5 seconds."
    );
    assert_eq!(
        unlock(&mut d, &password, T + 4.0),
        "Too many wrong passwords. Try again in 1 second.",
        "not even the right one"
    );
    assert_eq!(
        unlock(&mut d, &wrong, T + 5.0),
        "Wrong password. Try again in 10 seconds."
    );
    // Many guesses later, the wait stops growing.
    d.p.guesses.insert(id.clone(), (40, 0.0));
    assert_eq!(
        unlock(&mut d, &wrong, T + 15.0),
        "Wrong password. Try again in 5 minutes."
    );
    // After the wait the right password works, and the count starts over.
    assert_eq!(unlock(&mut d, &password, T + 315.0), "");
    assert!(d.p.guesses.is_empty());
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
        d.handle(Request::StartBlock { id, minutes: 10 }, T).ok,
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
                minutes: 10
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
fn refusals_report_machine_readable_codes() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Focus".into(),
            websites: vec!["example.com".into()],
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    let invalid = d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 0,
        },
        T,
    );
    assert_eq!(invalid.error_code, Some(ErrorCode::InvalidInput));

    let started = d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 10,
        },
        T,
    );
    assert!(started.ok);
    assert_eq!(started.error_code, None);
    let locked = d.handle(Request::StopBlock { id }, T + STRICT_UNDO_GRACE + 1.0);
    assert_eq!(locked.error_code, Some(ErrorCode::Locked));

    d.caps.freeze = false;
    let unsupported = d.handle(Request::Freeze { minutes: 10 }, T);
    assert_eq!(unsupported.error_code, Some(ErrorCode::Unsupported));

    let missing = d.handle(
        Request::DeleteBlock {
            id: "missing".into(),
        },
        T,
    );
    assert_eq!(missing.error_code, Some(ErrorCode::NotFound));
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

    // Normal midnight rollover in `sys` still restores the full allowance.
    assert_eq!(d.p.blocks[0].allowance_left(t + DAY), 600.0);
}

#[test]
fn update_stats_tracks_stats_dirty() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            ..sites()
        },
        None,
    );
    d.config_dirty = false;
    d.runtime_dirty = false;
    d.stats_dirty = false;

    // Idle tick does not mark stats_dirty.
    d.tick(T, 1.0, 1.0);
    assert!(!d.stats_dirty);

    // Active enforcing tick increments focus_seconds and marks stats_dirty.
    assert!(d.handle(Request::StartBlock { id, minutes: 10 }, T).ok);
    d.config_dirty = false;
    d.runtime_dirty = false;
    d.stats_dirty = false;
    d.tick(T + 1.0, 1.0, 1.0);
    assert!(d.stats_dirty);
    assert!(!d.config_dirty);
    assert!(!d.runtime_dirty);

    // Trimming old stats marks stats_dirty even when idle.
    let mut idle = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    for i in 0..405 {
        idle.p
            .stats
            .insert(today_key(T - (i as f64) * DAY), DayStats::default());
    }
    idle.tick(T, 1.0, 1.0);
    assert!(idle.stats_dirty);
}

#[test]
fn stale_password_verification_is_rejected_if_hash_changed() {
    let (password, _) = test_password();
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Password,
            ..sites()
        },
        Some(&password),
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T,
        )
        .ok
    );
    let hash = match d.begin_unlock(&id, &password, UnlockScope::Session, T + 1.0) {
        UnlockStep::VerifyPassword { hash } => hash,
        UnlockStep::Done(r) => panic!("expected VerifyPassword, got {r:?}"),
    };
    // Simulate password hash changing while verification was in flight.
    d.p.blocks[0].password_hash = "pbkdf2$00$00".into();
    let resp = d.finish_password_unlock(&id, &hash, true, UnlockScope::Session, T + 2.0);
    assert!(!resp.ok);
    assert!(d.status(T + 2.0).blocks[0].locked);
    assert!(!d.verifying.contains(&id));
}

#[test]
fn steady_state_tick_reuses_cached_plan() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    assert!(d.handle(Request::StartBlock { id, minutes: 60 }, T).ok);

    let first = d.tick(T, 1.0, 1.0);
    let gen_after_first = d.plan_generation;
    assert_eq!(gen_after_first, 1);
    assert!(first.domains.contains("reddit.com"));

    for step in 1..=5 {
        let next = d.tick(T + step as f64, 1.0, 1.0);
        assert!(
            Arc::ptr_eq(&first, &next),
            "unchanged tick {step} should reuse cached Arc<Plan>"
        );
        assert_eq!(d.plan_generation, gen_after_first);
    }
}

#[test]
fn plan_rebuilds_on_requests_and_time_transitions() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 10,
            allowance_minutes: 10,
            ..sites()
        },
        None,
    );

    // Initial tick builds generation 1.
    let p0 = d.tick(T, 1.0, 1.0);
    assert_eq!(d.plan_generation, 1);
    assert!(p0.domains.is_empty());

    // StartBlock -> enforces on next tick.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T + 1.0
        )
        .ok
    );
    let p_start = d.tick(T + 1.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 2);
    assert!(!Arc::ptr_eq(&p0, &p_start));
    assert!(p_start.domains.contains("reddit.com"));

    // UpdateBlock (adding a website while locked) -> rebuilds on next tick.
    let mut updated_cfg = (*d.p.blocks[0].config).clone();
    updated_cfg.websites.push("news.ycombinator.com".into());
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: updated_cfg,
                password: None,
            },
            T + 2.0
        )
        .ok
    );
    let p_update = d.tick(T + 2.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 3);
    assert!(p_update.domains.contains("news.ycombinator.com"));

    // TakeBreak -> pauses enforcement on next tick.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 3.0
        )
        .ok
    );
    let p_break = d.tick(T + 3.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 4);
    assert!(p_break.domains.is_empty());

    // EndBreak -> resumes enforcement on next tick.
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 4.0).ok);
    let p_resumed = d.tick(T + 4.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 5);
    assert!(p_resumed.domains.contains("reddit.com"));

    // SetSettings -> updates plan flags on next tick.
    let mut settings = d.p.settings.clone();
    settings.https_filter = true;
    assert!(d.handle(Request::SetSettings { settings }, T + 5.0).ok);
    let p_settings = d.tick(T + 5.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 6);
    assert!(p_settings.https_filter);

    // Freeze -> sets plan.frozen on next tick.
    assert!(d.handle(Request::Freeze { minutes: 1 }, T + 6.0).ok);
    let p_frozen = d.tick(T + 6.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 7);
    assert!(p_frozen.frozen);

    // Thaw -> clears plan.frozen on next tick.
    let p_thawed = d.tick(T + 70.0, 64.0, 64.0);
    assert_eq!(d.plan_generation, 8);
    assert!(!p_thawed.frozen);

    // Unlock settings -> removes block from settings-locked set and prunes lock_order on next tick.
    let challenge = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Settings,
            },
            T + 71.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: challenge,
                scope: UnlockScope::Settings,
            },
            T + 80.0
        )
        .ok
    );
    let _p_unlocked = d.tick(T + 80.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 9);
    assert!(d.p.lock_order.is_empty());

    // Unlock session, then StopBlock -> stops enforcing on next tick.
    let session_challenge = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 81.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: session_challenge,
                scope: UnlockScope::Session,
            },
            T + 90.0
        )
        .ok
    );
    assert!(d.handle(Request::StopBlock { id: id.clone() }, T + 91.0).ok);
    let p_stopped = d.tick(T + 91.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 10);
    assert!(p_stopped.domains.is_empty());

    // CreateBlock -> marks plan dirty and increments generation on next tick.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Second".into(),
                websites: vec!["example.org".into()],
                ..Default::default()
            },
            password: None,
        },
        T + 92.0,
    );
    assert!(r.ok);
    let id2 = r.data.as_str().unwrap().to_string();
    let _p_created = d.tick(T + 92.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 11);

    // DeleteBlock -> marks plan dirty and increments generation on next tick.
    assert!(d.handle(Request::DeleteBlock { id: id2 }, T + 93.0).ok);
    let _p_deleted = d.tick(T + 93.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 12);

    // Scheduled window start and end transitions.
    let mut sched_d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let r = sched_d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Scheduled".into(),
                websites: vec!["scheduled.example".into()],
                schedule: window_around_t(),
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        T - 3700.0,
    );
    assert!(r.ok);
    let p_before = sched_d.tick(T - 3700.0, 1.0, 1.0);
    assert!(p_before.domains.is_empty());
    let g1 = sched_d.plan_generation;

    // Enter scheduled window.
    let p_in = sched_d.tick(T, 3700.0, 3700.0);
    assert!(p_in.domains.contains("scheduled.example"));
    assert_eq!(sched_d.plan_generation, g1 + 1);

    // Steady tick inside scheduled window reuses cached plan.
    let p_in2 = sched_d.tick(T + 1.0, 1.0, 1.0);
    assert!(Arc::ptr_eq(&p_in, &p_in2));
    assert_eq!(sched_d.plan_generation, g1 + 1);

    // Exit scheduled window.
    let p_after = sched_d.tick(T + 3700.0, 3699.0, 3699.0);
    assert!(p_after.domains.is_empty());
    assert_eq!(sched_d.plan_generation, g1 + 2);

    // Pomodoro break transitions (focus -> break -> focus).
    let (mut pomo_d, pomo_id) = daemon_with(
        BlockConfig {
            break_every: 25,
            break_length: 5,
            ..sites()
        },
        None,
    );
    assert!(
        pomo_d
            .handle(
                Request::StartBlock {
                    id: pomo_id,
                    minutes: 60,
                },
                T
            )
            .ok
    );
    let p_focus1 = pomo_d.tick(T, 1.0, 1.0);
    assert!(p_focus1.domains.contains("reddit.com"));
    let g_focus1 = pomo_d.plan_generation;

    // Steady-state during focus reuses cached plan.
    let p_focus1_again = pomo_d.tick(T + 10.0, 10.0, 10.0);
    assert!(Arc::ptr_eq(&p_focus1, &p_focus1_again));
    assert_eq!(pomo_d.plan_generation, g_focus1);

    // Enter Pomodoro break at 25 min + 1s.
    let p_pomo_break = pomo_d.tick(T + 25.0 * 60.0 + 1.0, 1.0, 1.0);
    assert!(p_pomo_break.domains.is_empty());
    assert_eq!(pomo_d.plan_generation, g_focus1 + 1);

    // Return to focus at 30 min + 1s.
    let p_focus2 = pomo_d.tick(T + 30.0 * 60.0 + 1.0, 1.0, 1.0);
    assert!(p_focus2.domains.contains("reddit.com"));
    assert_eq!(pomo_d.plan_generation, g_focus1 + 2);
}

#[test]
fn locked_update_places_new_websites_after_existing_in_priority() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Locked".into(),
            websites: vec!["zeta.example".into(), "middle.example".into()],
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    let p1 = d.tick(after_grace, 1.0, 1.0);
    assert_eq!(p1.priority, vec!["middle.example", "zeta.example"]);
    let gen1 = d.plan_generation;

    // Add websites that sort alphabetically before the existing locked ones.
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites.push("beta.example".into());
    cfg.websites.push("alpha.example".into());
    assert!(
        d.handle(
            Request::UpdateBlock {
                id,
                config: cfg,
                password: None,
            },
            after_grace + 1.0
        )
        .ok
    );
    let p2 = d.tick(after_grace + 2.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, gen1 + 1);
    assert_eq!(
        p2.priority,
        vec![
            "middle.example",
            "zeta.example",
            "alpha.example",
            "beta.example",
        ]
    );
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
fn config_version_increments_on_config_and_settings_mutations() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let v0 = d.status(T).config_version;
    assert_eq!(v0, 1);

    // CreateBlock bumps version.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                lock: LockKind::None,
                ..sites()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok);
    let id = r.data.as_str().unwrap().to_string();
    let v1 = d.status(T).config_version;
    assert_eq!(v1, v0 + 1);

    // Runtime-only operations do not bump config_version.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 10
            },
            T
        )
        .ok
    );
    assert_eq!(d.status(T).config_version, v1);
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, T)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert_eq!(d.status(T).config_version, v1);
    assert!(
        d.handle(
            Request::StopBlock { id: id.clone() },
            T + EXIT_COOLDOWN_SECONDS
        )
        .ok
    );
    assert_eq!(d.status(T + EXIT_COOLDOWN_SECONDS).config_version, v1);

    // UpdateBlock bumps version.
    let mut updated = sites();
    updated.websites.push("example.com".into());
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: updated,
                password: None,
            },
            T
        )
        .ok
    );
    let v2 = d.status(T).config_version;
    assert_eq!(v2, v1 + 1);

    // Failed UpdateBlock does not bump version.
    assert!(
        !d.handle(
            Request::UpdateBlock {
                id: "missing".into(),
                config: sites(),
                password: None,
            },
            T
        )
        .ok
    );
    assert_eq!(d.status(T).config_version, v2);

    // SetSettings bumps version.
    assert!(
        d.handle(
            Request::SetSettings {
                settings: Settings {
                    block_doh: true,
                    https_filter: true,
                    ..Settings::default()
                },
            },
            T
        )
        .ok
    );
    let v3 = d.status(T).config_version;
    assert_eq!(v3, v2 + 1);

    // DeleteBlock bumps version.
    assert!(d.handle(Request::DeleteBlock { id }, T).ok);
    let v4 = d.status(T).config_version;
    assert_eq!(v4, v3 + 1);
}

#[test]
fn status_omits_configs_only_when_known_version_matches() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Work".into(),
            websites: vec!["reddit.com".into(), "news.ycombinator.com".into()],
            apps: vec!["steam".into()],
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30
            },
            T
        )
        .ok
    );
    let ver = d.config_version;

    // Omitted version returns full configs.
    let full_wire = d.handle_to_wire(
        Request::Status {
            known_config_version: None,
        },
        T + 5.0,
    );
    let full_text = std::str::from_utf8(&full_wire).unwrap();
    assert!(full_text.contains("reddit.com"));
    let full_resp: Response<Status> = serde_json::from_slice(&full_wire).unwrap();
    assert!(full_resp.ok);
    assert!(!full_resp.data.configs_omitted);
    assert_eq!(full_resp.data.config_version, ver);
    assert_eq!(full_resp.data.blocks[0].config.websites.len(), 2);
    assert_eq!(full_resp.data.blocks[0].effective_website_count, 2);
    assert_eq!(full_resp.data.blocks[0].effective_app_count, 1);

    // Stale version also returns full configs.
    let stale_wire = d.handle_to_wire(
        Request::Status {
            known_config_version: Some(ver - 1),
        },
        T + 5.0,
    );
    let stale_resp: Response<Status> = serde_json::from_slice(&stale_wire).unwrap();
    assert!(!stale_resp.data.configs_omitted);
    assert_eq!(stale_resp.data.blocks[0].config.websites.len(), 2);

    // Matching version omits BlockConfig on the wire while keeping counts & runtime state.
    let slim_wire = d.handle_to_wire(
        Request::Status {
            known_config_version: Some(ver),
        },
        T + 5.0,
    );
    let slim_text = std::str::from_utf8(&slim_wire).unwrap();
    assert!(!slim_text.contains("reddit.com"));
    assert!(!slim_text.contains("news.ycombinator.com"));
    assert!(!slim_text.contains("\"config\""));
    let slim_resp: Response<Status> = serde_json::from_slice(&slim_wire).unwrap();
    assert!(slim_resp.ok);
    assert!(slim_resp.data.configs_omitted);
    assert_eq!(slim_resp.data.config_version, ver);
    assert!(slim_resp.data.blocks[0].active);
    assert!(slim_resp.data.blocks[0].enforcing);
    assert_eq!(slim_resp.data.blocks[0].effective_website_count, 2);
    assert_eq!(slim_resp.data.blocks[0].effective_app_count, 1);
    assert!(slim_resp.data.blocks[0].config.websites.is_empty());
}

#[test]
fn status_wire_matches_status_across_lock_cooldown_grace_and_count_fields() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );

    // 1. Strict block with websites, apps, and break allowance -> active undo grace,
    //    session/settings lock, lock_reason, effective counts, and break cooldown.
    let strict_id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Strict".into(),
                    websites: vec!["reddit.com".into(), "x.com".into()],
                    apps: vec!["steam".into()],
                    lock: LockKind::Strict,
                    allowance_minutes: 15,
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
                id: strict_id.clone(),
                minutes: 60,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: strict_id.clone(),
                minutes: 2,
            },
            T + 1.0,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::EndBreak {
                id: strict_id.clone(),
            },
            T + 2.0,
        )
        .ok
    );

    // 2. Cooldown-locked block with an active claim window -> cooldown_unlock_at
    //    and cooldown_claim_until populated.
    let cooldown_id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Cooldown".into(),
                    websites: vec!["youtube.com".into()],
                    lock: LockKind::Cooldown,
                    cooldown_minutes: 5,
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
                id: cooldown_id.clone(),
                minutes: 60,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::RequestCooldownUnlock {
                id: cooldown_id.clone(),
            },
            T + 2.0,
        )
        .ok
    );

    // 3. Unlocked block with pending exit cooldown -> exit_cooldown_until populated.
    let exit_id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "ExitCooldown".into(),
                    websites: vec!["news.ycombinator.com".into()],
                    lock: LockKind::None,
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
                id: exit_id.clone(),
                minutes: 60,
            },
            T,
        )
        .ok
    );
    // First stop triggers the exit cooldown instead of stopping immediately.
    assert_eq!(
        d.handle(Request::StopBlock { id: exit_id }, T + 2.0)
            .error_code,
        Some(ErrorCode::Cooldown)
    );

    // At T + 3.0: strict block still in undo grace & break cooldown, cooldown block
    // has pending cooldown_unlock_at, unlocked block has active exit_cooldown_until.
    let check_pending = T + 3.0;
    let wire_pending = d.handle_to_wire(
        Request::Status {
            known_config_version: None,
        },
        check_pending,
    );
    let resp_pending: Response<Status> = serde_json::from_slice(&wire_pending).unwrap();
    assert!(resp_pending.ok);
    let expected_pending = d.status(check_pending);
    assert_eq!(resp_pending.data, expected_pending);

    let strict = &resp_pending.data.blocks[0];
    assert!(strict.undo_grace_until > check_pending);
    assert!(strict.break_cooldown_until > check_pending);
    assert_eq!(strict.effective_website_count, 2);
    assert_eq!(strict.effective_app_count, 1);

    let cooldown = &resp_pending.data.blocks[1];
    assert!(cooldown.locked);
    assert!(cooldown.session_locked);
    assert!(cooldown.settings_locked);
    assert_eq!(cooldown.lock_reason, Some(LockKind::Cooldown));
    assert!(cooldown.cooldown_unlock_at > check_pending);
    assert_eq!(cooldown.cooldown_claim_until, 0.0);

    let exit = &resp_pending.data.blocks[2];
    assert!(!exit.locked);
    assert!(exit.exit_cooldown_until > check_pending);
    assert_eq!(exit.exit_cooldown_action, Some(ExitCooldownAction::Stop));

    // After the undo grace window and 5-minute cooldown elapse, the strict block is
    // locked and the cooldown block exposes both cooldown_unlock_at and cooldown_claim_until.
    let check_claim = T + 2.0 + 5.0 * 60.0 + 1.0;
    let wire_claim = d.handle_to_wire(
        Request::Status {
            known_config_version: None,
        },
        check_claim,
    );
    let resp_claim: Response<Status> = serde_json::from_slice(&wire_claim).unwrap();
    assert!(resp_claim.ok);
    assert_eq!(resp_claim.data, d.status(check_claim));
    let strict_after = &resp_claim.data.blocks[0];
    assert!(strict_after.locked);
    assert!(strict_after.session_locked);
    assert!(strict_after.settings_locked);
    assert_eq!(strict_after.lock_reason, Some(LockKind::Strict));
    assert_eq!(strict_after.undo_grace_until, 0.0);
    assert!(resp_claim.data.blocks[1].cooldown_unlock_at > 0.0);
    assert!(resp_claim.data.blocks[1].cooldown_claim_until > check_claim);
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
    assert!(d.handle(Request::StartBlock { id, minutes: 60 }, T).ok);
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
fn random_unlock_rejects_instant_and_rotates_on_failure() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 24,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
            },
            T
        )
        .ok
    );

    let first = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 1.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(first.len(), 24);

    // Instant submission (0.2s < min_typing_seconds(24)) is rejected and rotates challenge.
    let fast = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: first.clone(),
            scope: UnlockScope::Session,
        },
        T + 1.2,
    );
    assert!(!fast.ok);
    assert!(
        fast.error.as_deref().unwrap_or("").contains("too quickly"),
        "unexpected error: {:?}",
        fast.error
    );

    // Re-submitting the old challenge even after waiting still fails because it was rotated.
    let stale = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: first.clone(),
            scope: UnlockScope::Session,
        },
        T + 20.0,
    );
    assert!(!stale.ok);

    // Fetching the rotated challenge succeeds immediately without tripping rate limits.
    let second = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 20.1,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(second.len(), 24);
    assert_ne!(second, first);

    // Submitting at human typing speed (>= min_typing_seconds(24)) unlocks the block.
    let wait = min_typing_seconds(second.len()) + 0.5;
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: second,
                scope: UnlockScope::Session,
            },
            T + 20.1 + wait
        )
        .ok
    );
    assert!(!d.status(T + 25.0).blocks[0].session_locked);
}

#[test]
fn random_unlock_expires_stale_challenge() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 24,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );

    let text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 1.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();

    // After RANDOM_CHALLENGE_TTL, the challenge is expired and rejected.
    let expired_at = T + 1.0 + RANDOM_CHALLENGE_TTL + 1.0;
    let r = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: text.clone(),
            scope: UnlockScope::Session,
        },
        expired_at,
    );
    assert!(!r.ok);
    assert!(
        r.error.as_deref().unwrap_or("").contains("expired"),
        "unexpected error: {:?}",
        r.error
    );

    // Client can fetch the rotated challenge and unlock normally.
    let fresh = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            expired_at + 0.1,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(fresh, text);
    assert!(
        d.handle(
            Request::Unlock {
                id,
                response: fresh,
                scope: UnlockScope::Session,
            },
            expired_at + 10.0
        )
        .ok
    );
}

#[test]
fn random_unlock_enforces_exponential_backoff() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 24,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );

    let mut now = T + 1.0;
    // First (RANDOM_FREE_ATTEMPTS - 1) failures do not trigger backoff yet.
    for _ in 0..(RANDOM_FREE_ATTEMPTS - 1) {
        let ch = d
            .handle(
                Request::UnlockChallenge {
                    id: id.clone(),
                    scope: UnlockScope::Session,
                },
                now,
            )
            .data
            .as_str()
            .unwrap()
            .to_string();
        let r = d.handle(
            Request::Unlock {
                id: id.clone(),
                response: ch,
                scope: UnlockScope::Session,
            },
            now + 0.1, // too fast
        );
        assert!(!r.ok);
        assert!(
            !r.error.as_deref().unwrap_or("").contains("try again in"),
            "unexpected early backoff: {:?}",
            r.error
        );
        now += 0.2;
    }

    // Attempt RANDOM_FREE_ATTEMPTS triggers FIRST_GUESS_WAIT (5s) backoff.
    let ch = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            now,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    let r = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: ch,
            scope: UnlockScope::Session,
        },
        now + 0.1,
    );
    assert!(!r.ok);
    assert!(
        r.error.as_deref().unwrap_or("").contains("5 seconds"),
        "expected 5s backoff: {:?}",
        r.error
    );

    // Submitting during the backoff window is refused even with the right rotated text.
    let rotated = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            now + 0.2,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    let blocked = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: rotated.clone(),
            scope: UnlockScope::Session,
        },
        now + 4.0,
    );
    assert!(!blocked.ok);
    assert!(
        blocked
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Too many failed unlock attempts"),
        "expected backoff refusal: {:?}",
        blocked.error
    );

    // Next failure after backoff expires doubles the wait to 10 seconds.
    now += FIRST_GUESS_WAIT + 4.0;
    let r2 = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: "wrong".into(),
            scope: UnlockScope::Session,
        },
        now,
    );
    assert!(!r2.ok);
    assert!(
        r2.error.as_deref().unwrap_or("").contains("10 seconds"),
        "expected 10s doubled backoff: {:?}",
        r2.error
    );

    // After waiting out the 10s backoff and typing the rotated challenge, unlock succeeds.
    let final_ch = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            now + 0.5,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id,
                response: final_ch,
                scope: UnlockScope::Session,
            },
            now + 11.0
        )
        .ok
    );
}

#[test]
fn random_unlock_challenge_requests_are_rate_limited() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 24,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );

    // First request succeeds.
    assert!(
        d.handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 1.0,
        )
        .ok
    );

    // Immediate second request while an active challenge is already delivered is rate-limited.
    let rapid = d.handle(
        Request::UnlockChallenge {
            id: id.clone(),
            scope: UnlockScope::Session,
        },
        T + 2.0,
    );
    assert!(!rapid.ok);
    assert!(
        rapid.error.as_deref().unwrap_or("").contains("Please wait"),
        "unexpected rapid challenge error: {:?}",
        rapid.error
    );

    // Repeated spaced requests hit the per-window cap (MAX_CHALLENGE_REQUESTS in CHALLENGE_RATE_WINDOW).
    let mut now = T + 1.0 + CHALLENGE_MIN_INTERVAL + 0.5;
    for _ in 1..MAX_CHALLENGE_REQUESTS {
        assert!(
            d.handle(
                Request::UnlockChallenge {
                    id: id.clone(),
                    scope: UnlockScope::Session,
                },
                now,
            )
            .ok
        );
        now += CHALLENGE_MIN_INTERVAL + 0.5;
    }
    let capped = d.handle(
        Request::UnlockChallenge {
            id: id.clone(),
            scope: UnlockScope::Session,
        },
        now,
    );
    assert!(!capped.ok);
    assert!(
        capped
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Too many challenge requests"),
        "unexpected window cap error: {:?}",
        capped.error
    );
}

#[test]
fn legacy_short_random_length_persisted_state_loads_and_unlocks() {
    let mut block = Block::new(BlockConfig {
        lock: LockKind::Random,
        random_length: 8,
        ..sites()
    });
    block.rt.session_start = T;
    block.rt.session_until = T + 1800.0;
    let id = block.id.clone();
    let persisted = Persisted {
        format: STATE_FORMAT,
        blocks: vec![block],
        ..Default::default()
    };
    let json = serde_json::to_string(&persisted).unwrap();
    let loaded: Persisted = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded.blocks[0].config.random_length, 8);

    let mut d = Daemon::new(loaded, "boot-1".into(), Capabilities::all("test"));
    let text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 1.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(text.len(), 8);
    // Floor still blocks instant submission on legacy short challenges.
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: text,
                scope: UnlockScope::Session,
            },
            T + 1.1
        )
        .ok
    );
    let rotated = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 1.5,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id,
                response: rotated,
                scope: UnlockScope::Session,
            },
            T + 1.5 + min_typing_seconds(8) + 0.5
        )
        .ok
    );
}

#[test]
fn session_unlock_does_not_allow_weakening_or_deleting_protected_block() {
    let cfg = BlockConfig {
        lock: LockKind::Random,
        random_length: 24,
        protect_until: T + 7.0 * DAY,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg.clone(), None);
    assert!(
        d.handle(
            Request::SetSettings {
                settings: Settings {
                    block_doh: true,
                    https_filter: true,
                    ..Settings::default()
                },
            },
            T
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );

    let text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 1.0,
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

    let st = &d.status(T + 11.0).blocks[0];
    assert!(!st.session_locked);
    assert!(st.settings_locked);
    assert!(st.locked);

    // Weakening config, deleting block, and relaxing global settings are all still locked.
    let mut weakened = cfg.clone();
    weakened.websites.clear();
    let r_upd = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: weakened,
            password: None,
        },
        T + 11.0,
    );
    assert!(!r_upd.ok && r_upd.error_code == Some(ErrorCode::Locked));

    let r_del = d.handle(Request::DeleteBlock { id: id.clone() }, T + 11.0);
    assert!(!r_del.ok && r_del.error_code == Some(ErrorCode::Locked));

    let r_set = d.handle(
        Request::SetSettings {
            settings: Settings {
                block_doh: false,
                https_filter: false,
                ..Settings::default()
            },
        },
        T + 11.0,
    );
    assert!(!r_set.ok && r_set.error_code == Some(ErrorCode::Locked));

    // Stopping the active session is allowed, and settings protection remains active afterwards.
    assert!(d.handle(Request::StopBlock { id: id.clone() }, T + 12.0).ok);
    let after = &d.status(T + 13.0).blocks[0];
    assert!(!after.active);
    assert!(!after.session_locked);
    assert!(after.settings_locked);
    assert!(after.protected);
}

#[test]
fn settings_unlock_does_not_allow_stopping_active_session() {
    let cfg = BlockConfig {
        lock: LockKind::Random,
        random_length: 24,
        protect_until: T + 7.0 * DAY,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg.clone(), None);
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );

    let text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Settings,
            },
            T + 1.0,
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

    let st = &d.status(T + 11.0).blocks[0];
    assert!(st.session_locked);
    assert!(!st.settings_locked);
    assert!(st.locked);

    // Stopping is still refused while only settings are unlocked.
    let r_stop = d.handle(Request::StopBlock { id: id.clone() }, T + 11.0);
    assert!(!r_stop.ok && r_stop.error_code == Some(ErrorCode::Locked));

    // Weakening settings is permitted during the 15-minute settings window.
    let mut weakened = cfg.clone();
    weakened.websites.clear();
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: weakened,
                password: None,
            },
            T + 12.0
        )
        .ok
    );

    // Completing a session unlock now permits stopping the active session.
    let s_text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 13.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: s_text,
                scope: UnlockScope::Session,
            },
            T + 22.0
        )
        .ok
    );
    assert!(d.handle(Request::StopBlock { id }, T + 23.0).ok);
}

#[test]
fn unlock_grace_windows_are_capped_on_long_sessions_and_full_week_schedules() {
    // 30-day session with Random lock.
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 24,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: MAX_SESSION_MINUTES,
            },
            T
        )
        .ok
    );

    let s_text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 1.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: s_text,
                scope: UnlockScope::Session,
            },
            T + 10.0
        )
        .ok
    );
    assert!(!d.status(T + 10.0 + SESSION_UNLOCK_GRACE - 1.0).blocks[0].session_locked);
    d.tick(T + 10.0 + SESSION_UNLOCK_GRACE + 1.0, 1.0, 1.0);
    assert!(d.status(T + 10.0 + SESSION_UNLOCK_GRACE + 1.0).blocks[0].session_locked);

    let cfg_text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Settings,
            },
            T + 20.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: cfg_text,
                scope: UnlockScope::Settings,
            },
            T + 30.0
        )
        .ok
    );
    assert!(!d.status(T + 30.0 + UNLOCK_GRACE - 1.0).blocks[0].settings_locked);
    d.tick(T + 30.0 + UNLOCK_GRACE + 1.0, 1.0, 1.0);
    assert!(d.status(T + 30.0 + UNLOCK_GRACE + 1.0).blocks[0].settings_locked);

    // Full-week schedule with Password lock.
    let (password, _) = test_password();
    let (mut d2, id2) = daemon_with(
        BlockConfig {
            lock: LockKind::Password,
            schedule: vec![[0, WEEK_MINUTES]],
            schedule_enabled: true,
            ..sites()
        },
        Some(&password),
    );
    assert!(
        d2.handle(
            Request::Unlock {
                id: id2.clone(),
                response: password.clone(),
                scope: UnlockScope::Session,
            },
            T
        )
        .ok
    );
    assert!(!d2.status(T + SESSION_UNLOCK_GRACE - 1.0).blocks[0].session_locked);
    assert!(d2.status(T + SESSION_UNLOCK_GRACE + 1.0).blocks[0].session_locked);

    assert!(
        d2.handle(
            Request::Unlock {
                id: id2,
                response: password,
                scope: UnlockScope::Settings,
            },
            T
        )
        .ok
    );
    assert!(!d2.status(T + UNLOCK_GRACE - 1.0).blocks[0].settings_locked);
    assert!(d2.status(T + UNLOCK_GRACE + 1.0).blocks[0].settings_locked);
}

#[test]
fn challenge_scope_isolation_and_cross_scope_password_backoff() {
    // Random challenge issued for Session cannot unlock Settings.
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 24,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );
    let s_text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 1.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: s_text.clone(),
                scope: UnlockScope::Settings,
            },
            T + 10.0
        )
        .ok
    );
    // Requesting a Settings challenge invalidates the prior Session challenge.
    let _cfg_text = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Settings,
            },
            T + 11.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        !d.handle(
            Request::Unlock {
                id,
                response: s_text,
                scope: UnlockScope::Session,
            },
            T + 20.0
        )
        .ok
    );
    // Password guess backoff triggered on Session also blocks Settings.
    let (password, wrong) = test_password();
    let (mut d2, id2) = daemon_with(
        BlockConfig {
            lock: LockKind::Password,
            ..sites()
        },
        Some(&password),
    );
    assert!(
        d2.handle(
            Request::StartBlock {
                id: id2.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );
    for _ in 0..FREE_GUESSES {
        assert!(
            !d2.handle(
                Request::Unlock {
                    id: id2.clone(),
                    response: wrong.clone(),
                    scope: UnlockScope::Session,
                },
                T + 1.0
            )
            .ok
        );
    }
    let blocked = d2.handle(
        Request::Unlock {
            id: id2,
            response: password,
            scope: UnlockScope::Settings,
        },
        T + 2.0,
    );
    assert!(!blocked.ok);
    assert!(blocked.error.unwrap().contains("Too many wrong passwords"));
}

#[test]
fn legacy_state_format_1_with_unlocked_until_loads_cleanly() {
    let raw = r#"{
        "format": 1,
        "blocks": [{
            "id": "legacy1",
            "config": {
                "name": "Focus",
                "websites": ["reddit.com"],
                "lock": "random",
                "protect_until": 2000000000.0
            },
            "rt": {
                "session_start": 1700000000.0,
                "session_until": 1800000000.0,
                "unlocked_until": 1900000000.0
            }
        }]
    }"#;
    let persisted: Persisted = serde_json::from_str(raw).unwrap();
    let d = Daemon::new(persisted, "boot-1".into(), Capabilities::all("test"));
    let st = &d.status(1_750_000_000.0).blocks[0];
    assert!(st.session_locked);
    assert!(st.settings_locked);
    assert!(st.locked);
}

#[test]
fn cooldown_unlock_persists_across_restart_and_requires_claim_window() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 10,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T,
        )
        .ok
    );
    let plan = d.tick(T, 1.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!(d.status(T).blocks[0].locked);

    // Cannot unlock before requesting cooldown.
    let early = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: String::new(),
            scope: UnlockScope::Session,
        },
        T + 1.0,
    );
    assert!(!early.ok);
    assert_eq!(early.error_code, Some(ErrorCode::Locked));

    // Request cooldown unlock (10 min = 600s).
    let req = d.handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 5.0);
    assert!(req.ok);
    let unlock_at = req.data.as_f64().unwrap();
    assert_eq!(unlock_at, T + 605.0);

    // Calling request again does not reset or shorten the countdown.
    let req2 = d.handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 100.0);
    assert!(req2.ok);
    assert_eq!(req2.data.as_f64().unwrap(), unlock_at);

    // Blocking remains active during countdown, and unlock fails early.
    let plan = d.tick(T + 300.0, 1.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!(d.status(T + 300.0).blocks[0].locked);
    assert_eq!(d.status(T + 300.0).blocks[0].cooldown_unlock_at, unlock_at);
    assert_eq!(d.status(T + 300.0).blocks[0].cooldown_claim_until, 0.0);
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            T + 300.0,
        )
        .ok
    );

    // Simulated daemon restart preserves the persisted cooldown timestamp.
    let saved = serde_json::to_string(&d.p).unwrap();
    let mut d = Daemon::new(
        serde_json::from_str(&saved).unwrap(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert!(d.tick(T + 500.0, 1.0, 1.0).domains.contains("reddit.com"));
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            T + 500.0,
        )
        .ok
    );

    // Once countdown finishes, blocking STILL stays active until user confirms within claim window.
    let ready_at = unlock_at + 10.0;
    assert!(d.tick(ready_at, 1.0, 1.0).domains.contains("reddit.com"));
    let st = d.status(ready_at);
    assert!(st.blocks[0].locked);
    assert_eq!(st.blocks[0].cooldown_unlock_at, unlock_at);
    assert_eq!(
        st.blocks[0].cooldown_claim_until,
        unlock_at + COOLDOWN_CLAIM_WINDOW
    );

    // Confirm unlock during claim window succeeds, allowing stop.
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            ready_at,
        )
        .ok
    );
    let unlocked_st = d.status(ready_at + 1.0);
    assert!(!unlocked_st.blocks[0].session_locked);
    assert!(unlocked_st.blocks[0].settings_locked);
    assert!(
        d.handle(Request::StopBlock { id: id.clone() }, ready_at + 1.0)
            .ok
    );
    assert!(d.tick(ready_at + 2.0, 1.0, 1.0).domains.is_empty());
}

#[test]
fn cooldown_claim_window_expiration_cancellation_and_clock_jump() {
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
            },
            T,
        )
        .ok
    );

    // Request, then cancel -> stays locked and cannot unlock.
    assert!(
        d.handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 1.0)
            .ok
    );
    assert!(
        d.handle(Request::CancelCooldownUnlock { id: id.clone() }, T + 10.0)
            .ok
    );
    assert_eq!(d.status(T + 10.0).blocks[0].cooldown_unlock_at, 0.0);
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            T + 400.0,
        )
        .ok
    );

    // Request again, then let claim window expire -> stays locked, unlock rejected.
    let req = d.handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 500.0);
    let unlock_at = req.data.as_f64().unwrap();
    let expired = unlock_at + COOLDOWN_CLAIM_WINDOW + 1.0;
    assert!(d.tick(expired, 1.0, 1.0).domains.contains("reddit.com"));
    assert!(d.status(expired).blocks[0].locked);
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            expired,
        )
        .ok
    );

    // Clock jump forward does not bypass a pending cooldown.
    let req = d.handle(
        Request::RequestCooldownUnlock { id: id.clone() },
        expired + 10.0,
    );
    let before_jump = req.data.as_f64().unwrap();
    let jumped = expired + 10.0 + 3600.0;
    d.tick(jumped, 3600.0, 1.0);
    assert!(d.p.blocks[0].rt.cooldown_unlock_at > jumped);
    assert!(
        d.p.blocks[0].rt.cooldown_unlock_at > before_jump + 3500.0,
        "cooldown timer should shift with wall clock jump"
    );
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            jumped + 1.0,
        )
        .ok
    );
}

#[test]
fn early_break_end_charges_minimum_minute_and_requires_full_minute_to_start() {
    let (mut d, id) = daemon_with(
        BlockConfig {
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
            },
            T,
        )
        .ok
    );

    // Ending a 10-minute break after 2 seconds still charges 60 seconds.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 10,
            },
            T,
        )
        .ok
    );
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 2.0).ok);
    assert!((d.p.blocks[0].allowance_left(T + 2.0) - 540.0).abs() < 1e-6);

    // Ending a 1-minute break after 2 seconds refunds nothing (full 60s grant charged).
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 10.0,
        )
        .ok
    );
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 12.0).ok);
    assert!((d.p.blocks[0].allowance_left(T + 12.0) - 480.0).abs() < 1e-6);

    // Ending after more than 60 seconds keeps exact refund behavior.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 20.0,
        )
        .ok
    );
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 110.0).ok);
    assert!((d.p.blocks[0].allowance_left(T + 110.0) - 390.0).abs() < 1e-6);

    // Less than 60 seconds of allowance left cannot start another break.
    d.p.blocks[0]
        .rt
        .allowance_used
        .insert(today_key(T + 120.0), 541.0);
    assert!((d.p.blocks[0].allowance_left(T + 120.0) - 59.0).abs() < 1e-6);
    assert!(
        !d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 120.0,
        )
        .ok
    );
}

#[test]
fn break_cooldown_enforced_for_strict_and_hardcore_blocks() {
    for lock in [LockKind::Strict, LockKind::Hardcore] {
        let (mut d, id) = daemon_with(
            BlockConfig {
                lock,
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
                },
                T,
            )
            .ok
        );

        // Early end sets a 5-minute cooldown.
        assert!(
            d.handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 2,
                },
                T + 10.0,
            )
            .ok
        );
        assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 12.0).ok);
        let status = d.status(T + 12.0);
        assert!((status.blocks[0].break_cooldown_until - (T + 312.0)).abs() < 1e-6);

        let rejected = d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 100.0,
        );
        assert!(!rejected.ok);
        assert_eq!(rejected.error_code, Some(ErrorCode::Locked));
        assert!(
            rejected
                .error
                .as_deref()
                .is_some_and(|m| m.contains("4 minutes")),
            "expected remaining wait in error: {:?}",
            rejected.error
        );

        // Once cooldown passes, another break is allowed.
        assert!(
            d.handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 1,
                },
                T + 312.0,
            )
            .ok
        );

        // Natural break expiry sets cooldown from pause_until + 300s, not now + 300s.
        // Break ends at T + 372.0; tick arrives 20 seconds late at T + 392.0.
        d.tick(T + 392.0, 1.0, 1.0);
        assert!((d.p.blocks[0].rt.break_cooldown_until - (T + 672.0)).abs() < 1e-6);
        assert!(
            !d.handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 1,
                },
                T + 671.0,
            )
            .ok
        );
        assert!(
            d.handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 1,
                },
                T + 672.0,
            )
            .ok
        );
    }

    // Unlocked blocks do not get the 5-minute locked break cooldown,
    // though each TakeBreak still requires the 30-second exit cooldown.
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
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
            },
            T,
        )
        .ok
    );
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            T + 1.0,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    let t_break1 = T + 1.0 + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            t_break1,
        )
        .ok
    );
    assert!(
        d.handle(Request::EndBreak { id: id.clone() }, t_break1 + 4.0)
            .ok
    );
    assert_eq!(d.status(t_break1 + 4.0).blocks[0].break_cooldown_until, 0.0);
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            t_break1 + 5.0,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 1,
            },
            t_break1 + 5.0 + EXIT_COOLDOWN_SECONDS,
        )
        .ok
    );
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
    assert!(d.handle(Request::Stats { days: 7 }, now).ok);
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
fn freeze_started_mid_password_verification_rejects_finish_password_unlock() {
    let (pw, _) = test_password();
    let cfg = BlockConfig {
        lock: LockKind::Password,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, Some(&pw));
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
            },
            T,
        )
        .ok
    );

    // Phase 1 begins before the freeze.
    let hash = match d.begin_unlock(&id, &pw, UnlockScope::Session, T + 1.0) {
        UnlockStep::VerifyPassword { hash } => hash,
        UnlockStep::Done(r) => panic!("expected VerifyPassword, got {r:?}"),
    };

    // A freeze starts while off-lock PBKDF2 verification is running.
    assert!(d.handle(Request::Freeze { minutes: 5 }, T + 2.0).ok);

    // Phase 3 must reject the unlock with ErrorCode::Locked and clear `verifying`.
    let resp = d.finish_password_unlock(&id, &hash, true, UnlockScope::Session, T + 3.0);
    assert!(!resp.ok);
    assert_eq!(resp.error_code, Some(ErrorCode::Locked));
    assert!(!d.verifying.contains(&id));
    assert!(d.p.blocks[0].locked(T + 3.0, "boot-1"));

    // A fresh begin_unlock during the freeze is also rejected immediately.
    match d.begin_unlock(&id, &pw, UnlockScope::Session, T + 4.0) {
        UnlockStep::Done(r) => {
            assert!(!r.ok);
            assert_eq!(r.error_code, Some(ErrorCode::Locked));
        }
        UnlockStep::VerifyPassword { .. } => panic!("begin_unlock should reject during freeze"),
    }
}

#[test]
fn failed_password_guess_marks_dirty_and_survives_restart() {
    let (password, wrong) = test_password();
    let cfg = BlockConfig {
        lock: LockKind::Password,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, Some(&password));
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T
        )
        .ok
    );

    // Each failed guess marks runtime_dirty even though Unlock returns an error.
    for i in 0..5 {
        d.config_dirty = false;
        d.runtime_dirty = false;
        let resp = d.handle(
            Request::Unlock {
                id: id.clone(),
                response: wrong.clone(),
                scope: UnlockScope::Session,
            },
            T,
        );
        assert!(!resp.ok);
        assert!(
            d.runtime_dirty,
            "failed guess #{i} must mark runtime state dirty"
        );
        assert!(!d.config_dirty);
    }

    // Roundtrip Persisted through JSON (simulating daemon restart).
    let json = serde_json::to_vec(&d.p).unwrap();
    let reloaded: Persisted = serde_json::from_slice(&json).unwrap();
    assert_eq!(reloaded.format, STATE_FORMAT);
    let mut restarted = Daemon::new_at(
        reloaded,
        "boot-2".into(),
        Capabilities::all("test"),
        T + 1.0,
    );

    // Immediately after restart, even the right password is blocked by the 5s backoff.
    let blocked = restarted.handle(
        Request::Unlock {
            id: id.clone(),
            response: password.clone(),
            scope: UnlockScope::Session,
        },
        T + 1.0,
    );
    assert!(!blocked.ok);
    assert!(
        blocked
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Too many wrong passwords"),
        "unexpected error: {:?}",
        blocked.error
    );

    // After the 5s window elapses, the right password unlocks and clears persisted guesses.
    let ok = restarted.handle(
        Request::Unlock {
            id: id.clone(),
            response: password,
            scope: UnlockScope::Session,
        },
        T + 5.0,
    );
    assert!(ok.ok, "{:?}", ok.error);
    assert!(restarted.p.guesses.is_empty());
}

#[test]
fn password_guesses_cleared_on_password_change_lock_change_and_delete() {
    let (password, wrong) = test_password();
    let cfg = BlockConfig {
        lock: LockKind::Password,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg.clone(), Some(&password));
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 10,
            },
            T
        )
        .ok
    );
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: wrong.clone(),
                scope: UnlockScope::Session,
            },
            T
        )
        .ok
    );
    assert!(d.p.guesses.contains_key(&id));

    // After session ends, changing the password clears backoff state.
    let after = T + 700.0;
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: cfg.clone(),
                password: Some("new-secret-password".into()),
            },
            after
        )
        .ok
    );
    assert!(!d.p.guesses.contains_key(&id));

    // Record another failed guess, then switch lock away from Password -> clears backoff.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 10,
            },
            after
        )
        .ok
    );
    assert!(
        !d.handle(
            Request::Unlock {
                id: id.clone(),
                response: wrong.clone(),
                scope: UnlockScope::Session,
            },
            after
        )
        .ok
    );
    assert!(d.p.guesses.contains_key(&id));
    let after2 = after + 700.0;
    let unlocked_cfg = BlockConfig {
        lock: LockKind::None,
        ..cfg
    };
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: unlocked_cfg,
                password: None,
            },
            after2
        )
        .ok
    );
    assert!(!d.p.guesses.contains_key(&id));

    // Deleting a block clears any remaining guess entry.
    d.p.guesses.insert(id.clone(), (3, after2 + 10.0));
    assert!(d.handle(Request::DeleteBlock { id: id.clone() }, after2).ok);
    assert!(!d.p.guesses.contains_key(&id));
}

#[test]
fn startup_clamps_future_guess_deadlines_on_clock_jump() {
    let (password, _) = test_password();
    let cfg = BlockConfig {
        lock: LockKind::Password,
        ..sites()
    };
    let (mut d, id) = daemon_with(cfg, Some(&password));
    d.p.guesses.insert(id.clone(), (10, T + 86_400.0));
    d.p.guesses.insert("deleted-block".into(), (5, T + 100.0));

    let clamped = Daemon::new_at(d.p.clone(), "boot-2".into(), Capabilities::all("test"), T);
    assert!(!clamped.p.guesses.contains_key("deleted-block"));
    let (count, next) = clamped.p.guesses[&id];
    assert_eq!(count, 10);
    assert_eq!(next, T + MAX_GUESS_WAIT);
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
                minutes: 30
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
                minutes: 30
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
                minutes: 30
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
                minutes: 120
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
                minutes: 30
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

fn warning_events(d: &Daemon) -> Vec<&Event> {
    d.events
        .iter()
        .filter(|e| e.kind == "block_warning")
        .collect()
}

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
    assert!(d.p.blocks[0].enforcing(start));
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
                minutes: 60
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
    assert!(d.p.blocks[0].enforcing(break_end));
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
                minutes: 60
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
    assert!(d.handle(Request::StartBlock { id, minutes: 30 }, T).ok);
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
                minutes: 60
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
fn website_blocks_are_counted_capped_and_mark_stats_dirty() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    assert!(!d.config_dirty);
    assert!(!d.runtime_dirty);
    assert!(!d.stats_dirty);

    // Zero counts are ignored and do not mark stats_dirty.
    d.record_website_blocks(T, BTreeMap::from([("reddit.com".into(), 0)]));
    assert!(!d.config_dirty);
    assert!(!d.runtime_dirty);
    assert!(!d.stats_dirty);
    assert!(d.p.stats.is_empty());

    // Fill up to the 100-domain per-day cap.
    let mut batch = BTreeMap::new();
    for i in 0..MAX_STATS_WEBSITES_PER_DAY {
        batch.insert(format!("site-{i:03}.example"), 1);
    }
    d.record_website_blocks(T, batch);
    assert!(
        !d.config_dirty && !d.runtime_dirty,
        "website blocks should use stats_dirty, not config_dirty/runtime_dirty"
    );
    assert!(d.stats_dirty);

    // 101st distinct domain still increments blocked_websites total, but does not grow map.
    // Existing domain continues incrementing its per-domain tally.
    d.record_website_blocks(
        T,
        BTreeMap::from([
            ("overflow.example".into(), 5),
            ("site-000.example".into(), 3),
        ]),
    );
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.websites.len(), MAX_STATS_WEBSITES_PER_DAY);
    assert!(!day.websites.contains_key("overflow.example"));
    assert_eq!(day.websites["site-000.example"], 4);
    assert_eq!(day.blocked_websites, MAX_STATS_WEBSITES_PER_DAY as u32 + 8);

    // Persisted state round-trips through JSON (daemon restart).
    let json = serde_json::to_vec_pretty(&d.p).unwrap();
    let reloaded: Persisted = serde_json::from_slice(&json).unwrap();
    let reloaded_day = &reloaded.stats[&today_key(T)];
    assert_eq!(reloaded_day.blocked_websites, day.blocked_websites);
    assert_eq!(reloaded_day.websites, day.websites);
}

#[test]
fn manual_break_emits_break_events_without_block_ended_or_duplicate_start() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Focus".into(),
            lock: LockKind::None,
            websites: vec!["example.com".into()],
            allowance_minutes: 30,
            ..Default::default()
        },
        None,
    );
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_started"]
    );
    d.events.clear();

    // Start a 5-minute manual break: emits break_started with resume time, not block_ended.
    let break_start = T + 60.0;
    let resume_at = break_start + 5.0 * 60.0;
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break_start - EXIT_COOLDOWN_SECONDS,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break_start,
        )
        .ok
    );
    d.tick(break_start + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_started"]
    );
    assert!(
        d.events[0].body.contains(&format_time(resume_at)),
        "expected resume time in body, got: {}",
        d.events[0].body
    );
    d.events.clear();

    // End the break early while still in window: emits break_ended, not block_started.
    let end_early = break_start + 120.0;
    assert!(d.handle(Request::EndBreak { id: id.clone() }, end_early).ok);
    d.tick(end_early + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_ended"]
    );
    d.events.clear();

    // Take another break and let it expire naturally: emits break_started then break_ended.
    let break2_arm = end_early + 10.0;
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break2_arm,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    let break2 = break2_arm + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            break2,
        )
        .ok
    );
    d.tick(break2 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_started"]
    );
    d.events.clear();

    d.tick(break2 + 5.0 * 60.0 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_ended"]
    );
    d.events.clear();

    // Stopping the block emits block_ended.
    let stop_at = break2 + 6.0 * 60.0;
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, stop_at)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    let stop_done = stop_at + EXIT_COOLDOWN_SECONDS;
    assert!(d.handle(Request::StopBlock { id }, stop_done).ok);
    d.tick(stop_done + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_ended"]
    );
}

#[test]
fn pomodoro_break_emits_break_events_and_window_expiry_emits_block_ended() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Pomodoro".into(),
            websites: vec!["example.com".into()],
            break_every: 25,
            break_length: 5,
            ..Default::default()
        },
        None,
    );
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    assert!(d.handle(Request::StartBlock { id, minutes: 60 }, T).ok);
    d.tick(T, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_started"]
    );
    d.events.clear();

    // Enter pomodoro break at T + 25m.
    let break_tick = T + 25.0 * 60.0 + 1.0;
    d.tick(break_tick, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_started"]
    );
    assert!(
        d.events[0].body.contains(&format_time(T + 30.0 * 60.0)),
        "expected pomodoro resume time in body, got: {}",
        d.events[0].body
    );
    d.events.clear();

    // Pomodoro break ends at T + 30m: emits break_ended, not block_started.
    d.tick(T + 30.0 * 60.0 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["break_ended"]
    );
    d.events.clear();

    // Window expires at T + 60m: emits block_ended.
    d.tick(T + 60.0 * 60.0 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_ended"]
    );
}

#[test]
fn stopping_or_expiring_during_break_emits_block_ended() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Work".into(),
            lock: LockKind::None,
            websites: vec!["example.com".into()],
            allowance_minutes: 30,
            ..Default::default()
        },
        None,
    );
    // Advance break-end warnings are tested separately; keep this test focused on lifecycle events.
    d.p.settings.warning_minutes.clear();
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 10,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 60.0 - EXIT_COOLDOWN_SECONDS,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 60.0,
        )
        .ok
    );
    d.tick(T + 61.0, 1.0, 1.0);
    d.events.clear();

    // Stop while on a break -> emits block_ended, not break_ended.
    assert_eq!(
        d.handle(Request::StopBlock { id: id.clone() }, T + 120.0)
            .error_code,
        Some(ErrorCode::Cooldown)
    );
    let stop_done = T + 120.0 + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(Request::StopBlock { id: id.clone() }, stop_done)
            .ok
    );
    d.tick(stop_done + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_ended"]
    );
    d.events.clear();

    // Start again, take a break that outlasts the window, let window expire -> block_ended.
    let t2 = stop_done + 60.0;
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 3,
            },
            t2,
        )
        .ok
    );
    d.tick(t2, 1.0, 1.0);
    assert_eq!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            t2 + 60.0 - EXIT_COOLDOWN_SECONDS,
        )
        .error_code,
        Some(ErrorCode::Cooldown)
    );
    assert!(
        d.handle(Request::TakeBreak { id, minutes: 5 }, t2 + 60.0,)
            .ok
    );
    d.tick(t2 + 61.0, 1.0, 1.0);
    d.events.clear();

    d.tick(t2 + 3.0 * 60.0 + 1.0, 1.0, 1.0);
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        vec!["block_ended"]
    );
}

#[test]
fn concurrent_block_transitions_emit_distinct_sequence_numbers() {
    let b1 = Block::new(BlockConfig {
        name: "First".into(),
        websites: vec!["example.com".into()],
        ..Default::default()
    });
    let b2 = Block::new(BlockConfig {
        name: "Second".into(),
        websites: vec!["example.org".into()],
        ..Default::default()
    });
    let id1 = b1.id.clone();
    let id2 = b2.id.clone();
    let mut d = Daemon::new(
        Persisted {
            blocks: vec![b1, b2],
            ..Default::default()
        },
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id1,
                minutes: 10,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2,
                minutes: 10,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    assert_eq!(d.events.len(), 2);
    assert_eq!(d.events[0].kind, "block_started");
    assert_eq!(d.events[1].kind, "block_started");
    assert_ne!(d.events[0].seq, d.events[1].seq);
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
fn build_plan_attaches_block_metadata_per_domain() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    let r1 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Morning Focus".into(),
                websites: vec!["reddit.com".into(), "news.ycombinator.com".into()],
                allowance_minutes: 10,
                lock: LockKind::None,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id1: String = serde_json::from_value(r1.data).unwrap();
    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Deep Sprint".into(),
                websites: vec!["reddit.com".into()],
                allowance_minutes: 0,
                lock: LockKind::Strict,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id2: String = serde_json::from_value(r2.data).unwrap();

    // Start only Morning Focus for 30 minutes: both domains have break_available = true.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id1.clone(),
                minutes: 30
            },
            T
        )
        .ok
    );
    let plan = d.tick(T, 1.0, 1.0);
    let reddit = plan.domain_meta.get("reddit.com").unwrap();
    assert_eq!(reddit.block_name, "Morning Focus");
    assert_eq!(reddit.unblock_at, Some(T + 1800.0));
    assert!(reddit.break_available);
    let hn = plan.domain_meta.get("news.ycombinator.com").unwrap();
    assert_eq!(hn.block_name, "Morning Focus");
    assert!(hn.break_available);

    // Start Deep Sprint for 90 minutes (no allowance): reddit.com now takes the later
    // unblock timestamp and marks break_available = false, while news.ycombinator.com stays unaffected.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2,
                minutes: 90
            },
            T + 1.0
        )
        .ok
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    let reddit = plan.domain_meta.get("reddit.com").unwrap();
    assert_eq!(reddit.block_name, "Deep Sprint");
    assert_eq!(reddit.unblock_at, Some(T + 1.0 + 5400.0));
    assert!(!reddit.break_available);
    let hn = plan.domain_meta.get("news.ycombinator.com").unwrap();
    assert_eq!(hn.block_name, "Morning Focus");
    assert!(hn.break_available);
}

#[test]
fn record_site_blocks_emits_events_and_respects_max_events() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    d.record_site_blocks(
        T,
        vec![
            SiteBlockEvent {
                host: "reddit.com".into(),
                meta: Some(BlockMeta {
                    block_name: "Deep Focus".into(),
                    unblock_at: Some(T + 1800.0),
                    break_available: true,
                }),
            },
            SiteBlockEvent {
                host: "example.com".into(),
                meta: None,
            },
        ],
    );

    let events: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 0 }, T).data).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "site_blocked");
    assert_eq!(events[0].title, "reddit.com is blocked");
    assert!(events[0].body.contains("Blocked by “Deep Focus”"));
    assert!(events[0].body.contains("30 min"));
    assert!(events[0].body.contains("break available"));
    assert_eq!(events[1].kind, "site_blocked");
    assert_eq!(events[1].title, "example.com is blocked");
    assert_eq!(events[1].body, "Blocked by DeepWork.");

    // Pushing beyond MAX_EVENTS keeps the queue bounded at MAX_EVENTS.
    let burst: Vec<SiteBlockEvent> = (0..(MAX_EVENTS + 25))
        .map(|i| SiteBlockEvent {
            host: format!("site{i}.example"),
            meta: None,
        })
        .collect();
    d.record_site_blocks(T + 1.0, burst);
    let events: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 0 }, T + 1.0).data).unwrap();
    assert_eq!(events.len(), MAX_EVENTS);
    assert_eq!(
        events.last().unwrap().title,
        format!("site{}.example is blocked", MAX_EVENTS + 24)
    );
}

#[test]
fn export_redacts_password_hash_and_runtime_and_serves_under_read_lock() {
    let (password, _) = test_password();
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Secret".into(),
            websites: vec!["reddit.com".into()],
            lock: LockKind::Password,
            ..Default::default()
        },
        Some(&password),
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
            },
            T,
        )
        .ok
    );
    d.p.stats.insert(
        "2026-01-01".into(),
        DayStats {
            focus_seconds: 1200.0,
            blocked_apps: 3,
            apps: BTreeMap::from([("steam".into(), 3)]),
            ..Default::default()
        },
    );

    // Export without stats via handle_read_to_wire (shared read-lock path).
    let wire = d
        .handle_read_to_wire(
            &Request::ExportConfig {
                include_stats: false,
            },
            T + 5.0,
        )
        .expect("ExportConfig must be handled under read lock");
    let raw = std::str::from_utf8(&wire).unwrap();
    assert!(!raw.contains("password_hash"));
    assert!(!raw.contains("session_until"));
    assert!(!raw.contains("lock_boot_id"));
    assert!(!raw.contains(&d.p.blocks[0].password_hash));

    let resp: Response<ExportBundle> = serde_json::from_slice(&wire).unwrap();
    assert!(resp.ok);
    let bundle = resp.data;
    assert_eq!(bundle.format_version, EXPORT_FORMAT_VERSION);
    assert_eq!(bundle.blocks.len(), 1);
    assert!(bundle.blocks[0].had_password);
    assert_eq!(bundle.blocks[0].config.name, "Secret");
    assert_eq!(bundle.blocks[0].config.lock, LockKind::Password);
    assert!(bundle.stats.is_none());

    // Export with stats includes full stats history.
    let wire_stats = d
        .handle_read_to_wire(
            &Request::ExportConfig {
                include_stats: true,
            },
            T + 5.0,
        )
        .unwrap();
    let resp_stats: Response<ExportBundle> = serde_json::from_slice(&wire_stats).unwrap();
    assert!(resp_stats.ok);
    let stats = resp_stats.data.stats.expect("stats included");
    assert_eq!(stats.get("2026-01-01").unwrap().focus_seconds, 1200.0);
}

#[test]
fn import_into_empty_daemon_restores_blocks_settings_and_stats() {
    let mut src = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let r = src.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Work".into(),
                websites: vec!["youtube.com".into()],
                lists: vec!["social".into()],
                schedule: vec![[540, 1020]],
                schedule_enabled: true,
                lock: LockKind::Random,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok);
    assert!(
        src.handle(
            Request::SetSettings {
                settings: Settings {
                    block_doh: true,
                    https_filter: true,
                    ..Default::default()
                },
            },
            T,
        )
        .ok
    );
    src.p.stats.insert(
        "2026-02-10".into(),
        DayStats {
            focus_seconds: 3600.0,
            blocked_apps: 2,
            apps: BTreeMap::from([("discord".into(), 2)]),
            ..Default::default()
        },
    );

    let wire = src
        .handle_read_to_wire(
            &Request::ExportConfig {
                include_stats: true,
            },
            T + 1.0,
        )
        .unwrap();
    let bundle: ExportBundle = serde_json::from_slice::<Response<ExportBundle>>(&wire)
        .unwrap()
        .data;

    let mut dst = Daemon::new(
        Persisted::default(),
        "boot-2".into(),
        Capabilities::all("test"),
    );
    let v_before = dst.config_version;
    let resp = dst.handle(
        Request::ImportConfig {
            bundle,
            mode: ImportMode::Replace,
            import_stats: true,
        },
        T + 2.0,
    );
    assert!(resp.ok, "{:?}", resp.error);
    let report: ImportReport = serde_json::from_value(resp.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.blocks_updated, 0);
    assert_eq!(report.blocks_skipped, 0);
    assert!(report.settings_applied);
    assert_eq!(report.stats_days_merged, 1);
    assert!(report.warnings.is_empty());

    assert!(dst.config_version > v_before);
    assert!(dst.config_dirty);
    assert!(dst.runtime_dirty);
    assert_eq!(dst.p.blocks.len(), 1);
    assert_eq!(dst.p.blocks[0].config.name, "Work");
    assert_eq!(dst.p.blocks[0].config.websites, vec!["youtube.com"]);
    assert_eq!(dst.p.blocks[0].config.lists, vec!["social"]);
    assert_eq!(dst.p.blocks[0].config.schedule, vec![[540, 1020]]);
    assert!(dst.p.settings.https_filter);
    assert_eq!(dst.p.stats.get("2026-02-10").unwrap().focus_seconds, 3600.0);
}

#[test]
fn import_merge_and_stats_keep_higher_daily_totals() {
    let (mut d, existing_id) = daemon_with(
        BlockConfig {
            name: "Social".into(),
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        None,
    );
    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Untouched".into(),
                websites: vec!["news.ycombinator.com".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r2.ok);
    d.p.stats.insert(
        "2026-03-01".into(),
        DayStats {
            focus_seconds: 1800.0,
            blocked_apps: 5,
            apps: BTreeMap::from([("steam".into(), 5)]),
            blocked_websites: 4,
            websites: BTreeMap::from([("reddit.com".into(), 4)]),
        },
    );

    let bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: Some(T),
        deepwork_version: Some(deepwork_core::VERSION.into()),
        blocks: vec![
            ExportBlock {
                id: Some(existing_id.clone()),
                config: BlockConfig {
                    name: "Social".into(),
                    websites: vec!["reddit.com".into(), "x.com".into()],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "Untouched".into(),
                    websites: vec!["news.ycombinator.com".into()],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "Games".into(),
                    lists: vec!["games".into()],
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        settings: Settings::default(),
        stats: Some(BTreeMap::from([
            (
                "2026-03-01".into(),
                DayStats {
                    focus_seconds: 2400.0,
                    blocked_apps: 2,
                    apps: BTreeMap::from([("steam".into(), 2), ("discord".into(), 1)]),
                    blocked_websites: 7,
                    websites: BTreeMap::from([("reddit.com".into(), 2), ("x.com".into(), 5)]),
                },
            ),
            (
                "2026-03-02".into(),
                DayStats {
                    focus_seconds: 600.0,
                    blocked_apps: 1,
                    apps: BTreeMap::from([("discord".into(), 1)]),
                    ..Default::default()
                },
            ),
        ])),
    };

    let resp = d.handle(
        Request::ImportConfig {
            bundle,
            mode: ImportMode::Merge,
            import_stats: true,
        },
        T + 1.0,
    );
    assert!(resp.ok, "{:?}", resp.error);
    let report: ImportReport = serde_json::from_value(resp.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.blocks_updated, 1);
    assert_eq!(report.blocks_skipped, 1);
    assert_eq!(report.stats_days_merged, 2);

    assert_eq!(d.p.blocks.len(), 3);
    let social = d.p.blocks.iter().find(|b| b.id == existing_id).unwrap();
    assert_eq!(social.config.websites, vec!["reddit.com", "x.com"]);
    let day1 = d.p.stats.get("2026-03-01").unwrap();
    assert_eq!(day1.focus_seconds, 2400.0);
    assert_eq!(day1.blocked_apps, 5);
    assert_eq!(day1.apps.get("steam"), Some(&5));
    assert_eq!(day1.apps.get("discord"), Some(&1));
    assert_eq!(day1.blocked_websites, 7);
    assert_eq!(day1.websites.get("reddit.com"), Some(&4));
    assert_eq!(day1.websites.get("x.com"), Some(&5));
    assert_eq!(d.p.stats.get("2026-03-02").unwrap().focus_seconds, 600.0);
}

#[test]
fn import_refuses_replace_and_weakening_while_locked_or_frozen() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Locked".into(),
            websites: vec!["reddit.com".into(), "x.com".into()],
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::SetSettings {
                settings: Settings {
                    block_doh: true,
                    https_filter: true,
                    ..Default::default()
                },
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
            },
            T,
        )
        .ok
    );

    let snapshot_blocks = d.p.blocks.clone();
    let snapshot_settings = d.p.settings.clone();
    let ver_before = d.config_version;
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;

    // 1. Replace mode while a block is locked -> ErrorCode::Locked, zero state changes.
    let replace_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![],
        settings: d.p.settings.clone(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: replace_bundle.clone(),
            mode: ImportMode::Replace,
            import_stats: false,
        },
        after_grace,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks, snapshot_blocks);
    assert_eq!(d.config_version, ver_before);

    // 2. Weakening global Settings while locked -> ErrorCode::Locked, zero state changes.
    let weak_settings_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![],
        settings: Settings {
            block_doh: false,
            https_filter: false,
            ..Default::default()
        },
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: weak_settings_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        after_grace,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.settings, snapshot_settings);
    assert_eq!(d.config_version, ver_before);

    // 3. Weakening a locked block in Merge mode -> ErrorCode::Locked, zero state changes.
    let weak_block_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Locked".into(),
                websites: vec!["reddit.com".into()], // removed x.com!
                lock: LockKind::Strict,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: d.p.settings.clone(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: weak_block_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        after_grace,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks, snapshot_blocks);

    // 4. Non-weakening Merge update to locked block (adding a site) succeeds.
    let stronger_bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: Some(id.clone()),
            config: BlockConfig {
                name: "Locked".into(),
                websites: vec!["reddit.com".into(), "x.com".into(), "tiktok.com".into()],
                lock: LockKind::Strict,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: d.p.settings.clone(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: stronger_bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        after_grace,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].config.websites.len(), 3);

    // 5. Replace mode during an active freeze -> ErrorCode::Locked.
    let mut frozen_d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert!(frozen_d.handle(Request::Freeze { minutes: 10 }, T).ok);
    let r = frozen_d.handle(
        Request::ImportConfig {
            bundle: replace_bundle,
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T + 1.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));
}

#[test]
fn import_downgrades_password_lock_and_warns() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: Some(T),
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: None,
            config: BlockConfig {
                name: "Guarded".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Password,
                protect_until: T + 3600.0,
                ..Default::default()
            },
            had_password: true,
        }],
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let report: ImportReport = serde_json::from_value(r.data).unwrap();
    assert_eq!(report.blocks_added, 1);
    assert_eq!(report.warnings.len(), 1);
    assert!(report.warnings[0].contains("password"));
    assert_eq!(d.p.blocks[0].config.lock, LockKind::None);
    assert_eq!(d.p.blocks[0].config.protect_until, 0.0);
    assert!(d.p.blocks[0].password_hash.is_empty());
}

#[test]
fn import_rejects_future_format_limits_capabilities_hardcore_atomically() {
    let (mut d, _id) = daemon_with(sites(), None);
    let orig_blocks = d.p.blocks.clone();
    let orig_settings = d.p.settings.clone();
    let orig_ver = d.config_version;

    // Future format_version
    let future = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION + 1,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![],
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: future,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::InvalidInput));
    assert_eq!(d.p.blocks, orig_blocks);
    assert_eq!(d.config_version, orig_ver);

    // Atomic rollback: block 1 valid, block 2 invalid (bad website) -> neither applied.
    let partial = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "GoodBlock".into(),
                    websites: vec!["example.com".into()],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "BadBlock".into(),
                    websites: vec!["not a valid domain!!!".into()],
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        settings: Settings {
            block_doh: false,
            https_filter: true,
            ..Default::default()
        },
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: partial,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(d.p.blocks, orig_blocks);
    assert_eq!(d.p.settings, orig_settings);
    assert_eq!(d.config_version, orig_ver);

    // Exceeding MAX_BLOCKS
    let too_many = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: (0..MAX_BLOCKS)
            .map(|i| ExportBlock {
                id: None,
                config: BlockConfig {
                    name: format!("B{i}"),
                    ..Default::default()
                },
                had_password: false,
            })
            .collect(),
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: too_many,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(d.p.blocks, orig_blocks);

    // Exceeding MAX_TOTAL_WEBSITES across 3 blocks of 20_000 sites each (60_000 > 50_000)
    let big_sites: Vec<String> = (0..20_000)
        .map(|i| format!("site{i}.example.com"))
        .collect();
    let too_many_sites = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: (0..3)
            .map(|i| ExportBlock {
                id: None,
                config: BlockConfig {
                    name: format!("Big{i}"),
                    websites: big_sites.clone(),
                    ..Default::default()
                },
                had_password: false,
            })
            .collect(),
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: too_many_sites,
            mode: ImportMode::Replace,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(d.p.blocks, orig_blocks);

    // Full-week hardcore schedule rejected atomically
    let full_week_hardcore = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "HC1".into(),
                    websites: vec!["reddit.com".into()],
                    lock: LockKind::Hardcore,
                    schedule_enabled: true,
                    schedule: vec![[0, 5000]],
                    ..Default::default()
                },
                had_password: false,
            },
            ExportBlock {
                id: None,
                config: BlockConfig {
                    name: "HC2".into(),
                    websites: vec!["x.com".into()],
                    lock: LockKind::Hardcore,
                    schedule_enabled: true,
                    schedule: vec![[5000, WEEK_MINUTES]],
                    ..Default::default()
                },
                had_password: false,
            },
        ],
        settings: Settings::default(),
        stats: None,
    };
    let r = d.handle(
        Request::ImportConfig {
            bundle: full_week_hardcore,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(d.p.blocks, orig_blocks);

    // Unsupported OS capability rejected atomically
    let mut limited_caps = Capabilities::all("Windows");
    limited_caps.hardcore = false;
    let mut limited = Daemon::new(Persisted::default(), "boot-1".into(), limited_caps);
    let unsupported = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: vec![ExportBlock {
            id: None,
            config: BlockConfig {
                name: "HC".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Hardcore,
                ..Default::default()
            },
            had_password: false,
        }],
        settings: Settings::default(),
        stats: None,
    };
    let r = limited.handle(
        Request::ImportConfig {
            bundle: unsupported,
            mode: ImportMode::Merge,
            import_stats: false,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Unsupported));
    assert!(limited.p.blocks.is_empty());
}

#[test]
fn website_allowlist_plan_intersection_and_network_protections() {
    let mut d = Daemon::new(
        Persisted::default(),
        "b1".into(),
        Capabilities::all("Linux"),
    );
    // Even with settings off, enforcing an allowlist block turns on block_doh and https_filter.
    d.p.settings = Settings {
        block_doh: false,
        https_filter: false,
        ..Settings::default()
    };

    // Block 1: Allow docs.rs, rust-lang.org, github.com (locked).
    let id1: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Research".into(),
                    website_mode: WebsiteMode::Allow,
                    websites: vec![
                        "docs.rs".into(),
                        "rust-lang.org".into(),
                        "github.com".into(),
                    ],
                    lock: LockKind::Strict,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();
    // Block 2: Allow sub.docs.rs, rust-lang.org, github.com (unlocked).
    let id2: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "StrictResearch".into(),
                    website_mode: WebsiteMode::Allow,
                    websites: vec![
                        "sub.docs.rs".into(),
                        "rust-lang.org".into(),
                        "github.com".into(),
                    ],
                    lock: LockKind::None,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();
    // Block 3: Deny github.com.
    let id3: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "NoGitHub".into(),
                    website_mode: WebsiteMode::Block,
                    websites: vec!["github.com".into()],
                    lock: LockKind::None,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();

    for id in [&id1, &id2, &id3] {
        assert!(
            d.handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 60,
                },
                T,
            )
            .ok
        );
    }

    let plan = d.tick(T + STRICT_UNDO_GRACE + 1.0, 0.0, 0.0);
    assert!(plan.block_doh);
    assert!(plan.https_filter);
    assert_eq!(plan.allow_domains.len(), 2);
    assert!(plan.domains.contains("github.com"));
    // Fail-closed intersection:
    // - github.com is denied by Block 3 -> excluded
    // - docs.rs is not permitted by Block 2 -> excluded
    // - sub.docs.rs is permitted by Block 1 (via docs.rs) and Block 2 -> included
    // - rust-lang.org is permitted by both -> included, and comes before unlocked sub.docs.rs!
    assert_eq!(
        plan.allowed_priority,
        vec!["rust-lang.org".to_string(), "sub.docs.rs".to_string()]
    );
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
fn max_blocks_tick_and_status_wire_do_not_recompile_schedules() {
    use deepwork_core::model::{
        DEFAULT_WARNING_MINUTES, minute_of_week_call_count, schedule_compile_count,
    };

    let week_start = T - minute_of_week_in(T, &system_zone()) * 60.0;
    let mut d = Daemon::new(
        Persisted::default(),
        "perf-boot".into(),
        Capabilities::all("test"),
    );
    let mon_1000 = week_start + 10.0 * 3600.0;
    let mon_0855 = week_start + 8.0 * 3600.0 + 55.0 * 60.0;
    d.follow_zone_with(system_zone(), mon_1000);

    let schedule: Vec<[u32; 2]> = (0..5)
        .map(|day| [day * 1440 + 9 * 60, day * 1440 + 17 * 60])
        .chain([[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]])
        .collect();
    for i in 0..MAX_BLOCKS {
        let cfg = BlockConfig {
            name: format!("Block {i}"),
            websites: vec![format!("site{i}.example.com")],
            schedule: schedule.clone(),
            schedule_enabled: true,
            lock: if i % 3 == 0 {
                LockKind::Strict
            } else {
                LockKind::None
            },
            break_every: if i % 2 == 0 { 25 } else { 0 },
            break_length: if i % 2 == 0 { 5 } else { 0 },
            ..Default::default()
        };
        let r = d.handle(
            Request::CreateBlock {
                config: cfg,
                password: None,
            },
            mon_1000,
        );
        assert!(r.ok, "{:?}", r.error);
    }
    assert_eq!(d.p.blocks.len(), MAX_BLOCKS);
    assert_eq!(d.compiled_schedules.len(), MAX_BLOCKS);
    assert_eq!(d.p.settings.warning_minutes, DEFAULT_WARNING_MINUTES);

    let req = Request::Status {
        known_config_version: Some(d.config_version),
    };

    // Active pass: tick + status_wire must perform 0 schedule compilations and 1 minute_of_week_in each.
    let c0 = schedule_compile_count();
    let m0 = minute_of_week_call_count();
    let plan = d.tick(mon_1000, 1.0, 1.0);
    assert_eq!(schedule_compile_count(), c0);
    assert_eq!(minute_of_week_call_count(), m0 + 1);
    assert_eq!(plan.domains.len(), MAX_BLOCKS);

    let c1 = schedule_compile_count();
    let m1 = minute_of_week_call_count();
    let wire = d
        .handle_read_to_wire(&req, mon_1000)
        .expect("status handled under read lock");
    assert!(!wire.is_empty());
    assert_eq!(schedule_compile_count(), c1);
    assert_eq!(minute_of_week_call_count(), m1 + 1);

    // Inactive pass with advance warnings active for all 500 blocks: still 0 compilations and 1 minute_of_week_in.
    let c2 = schedule_compile_count();
    let m2 = minute_of_week_call_count();
    let plan_off = d.tick(mon_0855, 1.0, 1.0);
    assert_eq!(schedule_compile_count(), c2);
    assert_eq!(minute_of_week_call_count(), m2 + 1);
    assert!(plan_off.domains.is_empty());

    // block_status helper also uses compiled schedules without recompiling.
    let c3 = schedule_compile_count();
    let bs = d.block_status(&d.p.blocks[0], mon_1000);
    assert_eq!(schedule_compile_count(), c3);
    assert_eq!(bs.id, d.status(mon_1000).blocks[0].id);
    assert!(bs.active && bs.enforcing && bs.locked);
}

#[test]
fn compiled_schedule_lifecycle_and_break_resume_warnings() {
    use deepwork_core::model::schedule_compile_count;

    let week_start = T - minute_of_week_in(T, &system_zone()) * 60.0;
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let mon_0900 = week_start + 9.0 * 3600.0;
    d.follow_zone_with(system_zone(), mon_0900);

    let cfg = BlockConfig {
        name: "Deep".into(),
        websites: vec!["reddit.com".into()],
        schedule: vec![[9 * 60, 10 * 60], [11 * 60, 12 * 60]],
        schedule_enabled: true,
        lock: LockKind::None,
        allowance_minutes: 60,
        break_every: 25,
        break_length: 5,
        ..Default::default()
    };
    let id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: cfg.clone(),
                password: None,
            },
            mon_0900,
        )
        .data,
    )
    .unwrap();
    assert!(d.compiled_schedules.contains_key(&id));

    // Start enforcing at 09:00, then take a 10-minute manual break at 09:18 so
    // pause_until = 09:28 falls inside the 09:25-09:30 pomodoro break -> resumes at 09:30.
    let _ = d.tick(mon_0900, 1.0, 1.0);
    let mon_0918 = mon_0900 + 18.0 * 60.0;
    let r = d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 10,
        },
        mon_0918 - EXIT_COOLDOWN_SECONDS,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    let r = d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 10,
        },
        mon_0918,
    );
    assert!(r.ok, "{:?}", r.error);
    // At 09:25 (5 minutes before 09:30), a BreakEnd warning should fire with 0 recompilations.
    let mon_0925 = mon_0900 + 25.0 * 60.0;
    let c0 = schedule_compile_count();
    let _ = d.tick(mon_0925, 1.0, 1.0);
    assert_eq!(schedule_compile_count(), c0);
    assert!(
        d.events
            .iter()
            .any(|e| e.kind == "block_warning" && e.title == "Deep resumes soon"),
        "expected break-end warning at 09:25 for 09:30 resume"
    );

    // Update schedule to 13:00-14:00: weakening an active unlocked block requires
    // the exit cooldown first, then updates the compiled schedule immediately.
    let updated = BlockConfig {
        schedule: vec![[13 * 60, 14 * 60]],
        ..cfg
    };
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: updated.clone(),
            password: None,
        },
        mon_0925 + 1.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    let update_at = mon_0925 + 1.0 + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: updated,
                password: None,
            },
            update_at,
        )
        .ok
    );
    let c1 = schedule_compile_count();
    let _ = d.tick(update_at + 1.0, 1.0, 1.0);
    assert_eq!(schedule_compile_count(), c1);
    assert!(!d.status(update_at + 1.0).blocks[0].active);
    let mon_1330 = week_start + 13.5 * 3600.0;
    assert!(d.status(mon_1330).blocks[0].active);

    // Delete block: compiled schedule entry must be removed.
    assert!(
        d.handle(Request::DeleteBlock { id: id.clone() }, update_at + 2.0)
            .ok
    );
    assert!(!d.compiled_schedules.contains_key(&id));
}

#[test]
#[ignore = "manual benchmark: run with --release -- --ignored --nocapture"]
fn bench_max_blocks_tick_and_status_wire() {
    use std::time::Instant;

    let mut d = Daemon::new(
        Persisted::default(),
        "bench-boot".into(),
        Capabilities::all("test"),
    );
    let week_start = T - minute_of_week_in(T, &system_zone()) * 60.0;
    let mon_1000 = week_start + 10.0 * 3600.0;
    d.follow_zone_with(system_zone(), mon_1000);
    let schedule: Vec<[u32; 2]> = (0..5)
        .map(|day| [day * 1440 + 9 * 60, day * 1440 + 17 * 60])
        .chain([[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]])
        .collect();
    for i in 0..MAX_BLOCKS {
        let cfg = BlockConfig {
            name: format!("Block {i}"),
            websites: vec![format!("site{i}.example.com")],
            schedule: schedule.clone(),
            schedule_enabled: true,
            lock: if i % 3 == 0 {
                LockKind::Strict
            } else {
                LockKind::None
            },
            break_every: if i % 2 == 0 { 25 } else { 0 },
            break_length: if i % 2 == 0 { 5 } else { 0 },
            ..Default::default()
        };
        let r = d.handle(
            Request::CreateBlock {
                config: cfg,
                password: None,
            },
            T,
        );
        assert!(r.ok, "{:?}", r.error);
    }
    assert_eq!(d.p.blocks.len(), MAX_BLOCKS);
    assert_eq!(
        d.p.settings.warning_minutes,
        deepwork_core::model::DEFAULT_WARNING_MINUTES
    );

    d.follow_zone_with(system_zone(), mon_1000);
    let req = Request::Status {
        known_config_version: Some(d.config_version),
    };

    // Warmup
    for step in 0..5 {
        let now = mon_1000 + step as f64;
        let _ = d.tick(now, 1.0, 1.0);
        let _ = d.handle_read_to_wire(&req, now);
    }

    let iters = 200u32;
    let t0 = Instant::now();
    for step in 0..iters {
        let now = mon_1000 + 10.0 + step as f64;
        let _ = std::hint::black_box(d.tick(now, 1.0, 1.0));
    }
    let tick_elapsed = t0.elapsed();

    let t1 = Instant::now();
    for step in 0..iters {
        let now = mon_1000 + 10.0 + step as f64;
        let _ = std::hint::black_box(d.handle_read_to_wire(&req, now));
    }
    let status_elapsed = t1.elapsed();

    println!(
        "BENCH MAX_BLOCKS={MAX_BLOCKS} iters={iters}: tick={:.3} ms/op ({:.1} us/op), status_wire={:.3} ms/op ({:.1} us/op)",
        tick_elapsed.as_secs_f64() * 1000.0 / iters as f64,
        tick_elapsed.as_secs_f64() * 1_000_000.0 / iters as f64,
        status_elapsed.as_secs_f64() * 1000.0 / iters as f64,
        status_elapsed.as_secs_f64() * 1_000_000.0 / iters as f64,
    );
}

#[test]
fn visit_effective_websites_matches_effective_websites_across_modes_and_exceptions() {
    let vpn_domain = deepwork_core::lists::get(HARDCORE_LIST).unwrap().websites[0];
    let cases = [
        // Plain block without exceptions.
        BlockConfig {
            websites: vec!["reddit.com".into(), "sub.reddit.com".into()],
            lists: vec!["social".into()],
            ..Default::default()
        },
        // Block with exact, subdomain, and non-matching exceptions.
        BlockConfig {
            websites: vec![
                "example.com".into(),
                "a.b.example.com".into(),
                "notexample.com".into(),
                "keep.org".into(),
            ],
            lists: vec!["social".into()],
            website_exceptions: vec!["example.com".into(), "instagram.com".into()],
            ..Default::default()
        },
        // Hardcore block with exceptions targeting both HARDCORE_LIST and non-hardcore domains.
        BlockConfig {
            lock: LockKind::Hardcore,
            websites: vec![
                "example.com".into(),
                "sub.example.com".into(),
                format!("sub.{vpn_domain}"),
            ],
            lists: vec!["social".into()],
            website_exceptions: vec![
                vpn_domain.into(),
                "example.com".into(),
                "instagram.com".into(),
            ],
            ..Default::default()
        },
        // Allowlist mode with filter lists and non-empty website_exceptions (ignored in Allow mode).
        BlockConfig {
            website_mode: WebsiteMode::Allow,
            websites: vec!["docs.rs".into()],
            lists: vec!["social".into()],
            website_exceptions: vec!["instagram.com".into()],
            ..Default::default()
        },
        // Hardcore allowlist mode.
        BlockConfig {
            lock: LockKind::Hardcore,
            website_mode: WebsiteMode::Allow,
            websites: vec!["docs.rs".into()],
            website_exceptions: vec![vpn_domain.into()],
            ..Default::default()
        },
    ];

    for (idx, cfg) in cases.iter().enumerate() {
        let mut visited = BTreeSet::new();
        visit_effective_websites(cfg, |site| {
            visited.insert(site.to_string());
        });
        assert_eq!(
            visited,
            cfg.effective_websites(),
            "case {idx}: visit_effective_websites diverged from BlockConfig::effective_websites"
        );
    }
}

#[test]
fn plan_priority_unlocked_empty_lock_order_is_alphabetical() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Unlocked".into(),
            websites: vec![
                "z.example".into(),
                "a.example".into(),
                "m.example".into(),
                "b.example".into(),
            ],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(d.handle(Request::StartBlock { id, minutes: 60 }, T).ok);
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(d.p.lock_order.is_empty());
    assert_eq!(
        plan.priority,
        vec![
            "a.example".to_string(),
            "b.example".to_string(),
            "m.example".to_string(),
            "z.example".to_string(),
        ]
    );
}

#[test]
fn plan_priority_mixed_locked_unlocked_and_boundary_lock_order() {
    let (mut d, locked_id) = daemon_with(
        BlockConfig {
            name: "Locked".into(),
            websites: vec![
                "z.example".into(),
                "m.example".into(),
                "d.example".into(),
                "b.example".into(),
                "c.example".into(),
            ],
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    let unlocked_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Unlocked".into(),
                    websites: vec!["e.example".into(), "a.example".into()],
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

    for id in [&locked_id, &unlocked_id] {
        assert!(
            d.handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 60,
                },
                T,
            )
            .ok
        );
    }

    // Seed persisted lock_order with non-alphabetical order, duplicate keys,
    // and a boundary u64::MAX key to verify stable tie-breaking.
    d.p.lock_order = Arc::new(BTreeMap::from([
        ("z.example".into(), 0),
        ("m.example".into(), 1),
        ("d.example".into(), 2),
        ("b.example".into(), 2),
        ("c.example".into(), u64::MAX),
    ]));
    d.plan_dirty = true;

    let plan = d.tick(T + STRICT_UNDO_GRACE + 1.0, 1.0, 1.0);
    let mut expected: Vec<String> = plan.domains.iter().cloned().collect();
    expected.sort_by_key(|site| d.p.lock_order.get(site).copied().unwrap_or(u64::MAX));
    assert_eq!(
        expected,
        vec![
            "z.example".to_string(),
            "m.example".to_string(),
            "b.example".to_string(),
            "d.example".to_string(),
            "a.example".to_string(),
            "c.example".to_string(),
            "e.example".to_string(),
        ]
    );
    assert_eq!(plan.priority, expected);
}

#[test]
fn allowed_priority_empty_mixed_and_boundary_lock_order() {
    // 1. Empty lock_order: unlocked allowlist stays alphabetical without sorting.
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "AllowUnlocked".into(),
            website_mode: WebsiteMode::Allow,
            websites: vec!["z.example".into(), "a.example".into(), "m.example".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(d.handle(Request::StartBlock { id, minutes: 60 }, T).ok);
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(d.p.lock_order.is_empty());
    assert_eq!(
        plan.allowed_priority,
        vec![
            "a.example".to_string(),
            "m.example".to_string(),
            "z.example".to_string(),
        ]
    );

    // 2. Mixed locked/unlocked allowlist domains with duplicate and u64::MAX keys.
    let (mut d, locked_id) = daemon_with(
        BlockConfig {
            name: "AllowLocked".into(),
            website_mode: WebsiteMode::Allow,
            websites: vec![
                "z.example".into(),
                "m.example".into(),
                "d.example".into(),
                "b.example".into(),
                "c.example".into(),
                "parent.example".into(),
            ],
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    let unlocked_allow_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "AllowUnlocked".into(),
                    website_mode: WebsiteMode::Allow,
                    websites: vec![
                        "z.example".into(),
                        "m.example".into(),
                        "d.example".into(),
                        "b.example".into(),
                        "c.example".into(),
                        // Subdomains of locked `parent.example` are permitted by both blocks
                        // while remaining absent from `lock_order`.
                        "a.parent.example".into(),
                        "e.parent.example".into(),
                    ],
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

    for id in [&locked_id, &unlocked_allow_id] {
        assert!(
            d.handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 60,
                },
                T,
            )
            .ok
        );
    }

    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    d.p.lock_order = Arc::new(BTreeMap::from([
        ("z.example".into(), 0),
        ("m.example".into(), 1),
        ("d.example".into(), 2),
        ("b.example".into(), 2),
        ("c.example".into(), u64::MAX),
        ("parent.example".into(), 3),
    ]));
    d.plan_dirty = true;

    let plan = d.tick(after_grace, 1.0, 1.0);
    assert!(!d.p.lock_order.contains_key("a.parent.example"));
    assert!(!d.p.lock_order.contains_key("e.parent.example"));
    let mut expected = vec![
        "a.parent.example".to_string(),
        "b.example".to_string(),
        "c.example".to_string(),
        "d.example".to_string(),
        "e.parent.example".to_string(),
        "m.example".to_string(),
        "z.example".to_string(),
    ];
    expected.sort_by_key(|site| d.p.lock_order.get(site).copied().unwrap_or(u64::MAX));
    assert_eq!(
        expected,
        vec![
            "z.example".to_string(),
            "m.example".to_string(),
            "b.example".to_string(),
            "d.example".to_string(),
            "a.parent.example".to_string(),
            "c.example".to_string(),
            "e.parent.example".to_string(),
        ]
    );
    assert_eq!(plan.allowed_priority, expected);
}

#[test]
fn website_allowlist_parent_with_denied_subdomain_enforces_deny_precedence() {
    use std::collections::HashSet;

    let mut d = Daemon::new(
        Persisted::default(),
        "b1".into(),
        Capabilities::all("Linux"),
    );

    // Block 1: Allow parent domain example.com and unrelated docs.rs.
    let id1: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "AllowParent".into(),
                    website_mode: WebsiteMode::Allow,
                    websites: vec!["example.com".into(), "docs.rs".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();
    // Block 2: Deny subdomain bad.example.com.
    let id2: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "DenySubdomain".into(),
                    website_mode: WebsiteMode::Block,
                    websites: vec!["bad.example.com".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();

    for id in [&id1, &id2] {
        assert!(
            d.handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 60,
                },
                T,
            )
            .ok
        );
    }

    let plan = d.tick(T + 1.0, 0.0, 0.0);
    assert!(plan.domains.contains("bad.example.com"));
    assert_eq!(plan.priority, vec!["bad.example.com".to_string()]);
    assert_eq!(
        plan.allowed_priority,
        vec!["docs.rs".to_string(), "example.com".to_string()]
    );

    // Linux WebRules evaluates blocked before allowlists.
    let rules = crate::webfilter::WebRules {
        blocked: plan.domains.iter().cloned().collect::<HashSet<_>>(),
        allowlists: plan
            .allow_domains
            .iter()
            .map(|s| s.iter().cloned().collect::<HashSet<_>>())
            .collect(),
    };
    assert!(!rules.is_blocked("example.com"));
    assert!(!rules.is_blocked("good.example.com"));
    assert!(rules.is_blocked("bad.example.com"));
    assert!(rules.is_blocked("deep.bad.example.com"));
    assert!(rules.is_blocked("other.org"));

    // Chromium policy preserves "*" + denied subdomain in URLBlocklist and parent in URLAllowlist.
    let chrome = crate::browser::chromium_policy(&plan.priority, Some(&plan.allowed_priority));
    assert_eq!(
        chrome["URLBlocklist"],
        serde_json::json!(["*", "bad.example.com"])
    );
    assert_eq!(
        chrome["URLAllowlist"],
        serde_json::json!(["docs.rs", "example.com"])
    );

    // Firefox policy writes bad.example.com to Block and omits *://*.example.com/* from Exceptions.
    let ff = crate::browser::firefox_policy(
        &serde_json::json!({"policies": {}}),
        &serde_json::json!({"policies": {}}),
        &plan.priority,
        Some(&plan.allowed_priority),
    );
    let block = ff
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    let exceptions = ff
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(block.contains(&serde_json::json!("<all_urls>")));
    assert!(block.contains(&serde_json::json!("*://bad.example.com/*")));
    assert!(block.contains(&serde_json::json!("*://*.bad.example.com/*")));
    assert!(exceptions.contains(&serde_json::json!("*://example.com/*")));
    assert!(!exceptions.contains(&serde_json::json!("*://*.example.com/*")));
    assert!(exceptions.contains(&serde_json::json!("*://docs.rs/*")));
    assert!(exceptions.contains(&serde_json::json!("*://*.docs.rs/*")));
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
fn block_blocks_nothing_handles_empty_allowlists_exceptions_and_cache_fallback() {
    let start = T + 600.0;
    let local_mow = deepwork_core::model::minute_of_week(start) as u32;
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );

    // 1. Empty WebsiteMode::Allow block: block_counts is (0, 0), yet it blocks all websites.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Strict Web Allow".into(),
                website_mode: WebsiteMode::Allow,
                websites: vec![],
                schedule: vec![[local_mow, local_mow + 60]],
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let web_allow_id: String = serde_json::from_value(r.data).unwrap();
    assert_eq!(d.block_counts.get(&web_allow_id), Some(&(0, 0)));
    assert!(!d.block_blocks_nothing(&d.p.blocks[0]));

    // 2. Empty AppMode::Allow block: block_counts is (0, 0), yet it blocks all apps.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Strict App Allow".into(),
                app_mode: AppMode::Allow,
                apps: vec![],
                schedule: vec![[local_mow, local_mow + 60]],
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let app_allow_id: String = serde_json::from_value(r.data).unwrap();
    assert_eq!(d.block_counts.get(&app_allow_id), Some(&(0, 0)));
    assert!(!d.block_blocks_nothing(&d.p.blocks[1]));

    // 3. Normal block whose websites are all covered by website_exceptions -> blocks nothing.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "All Excepted".into(),
                websites: vec!["example.com".into(), "sub.example.com".into()],
                website_exceptions: vec!["example.com".into()],
                schedule: vec![[local_mow, local_mow + 60]],
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let excepted_id: String = serde_json::from_value(r.data).unwrap();
    assert_eq!(d.block_counts.get(&excepted_id), Some(&(0, 0)));
    assert!(d.block_blocks_nothing(&d.p.blocks[2]));

    // 4. Hardcore block whose own websites are all excepted -> still blocks HARDCORE_LIST.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Hardcore Excepted".into(),
                lock: LockKind::Hardcore,
                websites: vec!["example.com".into()],
                website_exceptions: vec!["example.com".into()],
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let hardcore_id: String = serde_json::from_value(r.data).unwrap();
    assert!(!d.block_blocks_nothing(&d.p.blocks[3]));

    // Scheduled warnings fire for both empty allowlists, never for the all-excepted block.
    d.tick(start - 300.0, 1.0, 1.0);
    let warnings = warning_events(&d);
    assert_eq!(warnings.len(), 2);
    assert!(
        warnings
            .iter()
            .any(|e| e.title.contains("Strict Web Allow"))
    );
    assert!(
        warnings
            .iter()
            .any(|e| e.title.contains("Strict App Allow"))
    );
    assert!(!warnings.iter().any(|e| e.title.contains("All Excepted")));

    // Starting empty allowlist and hardcore blocks succeeds; starting all-excepted fails.
    assert!(
        d.handle(
            Request::StartBlock {
                id: web_allow_id.clone(),
                minutes: 10,
            },
            start - 250.0,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: app_allow_id.clone(),
                minutes: 10,
            },
            start - 250.0,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: hardcore_id.clone(),
                minutes: 10,
            },
            start - 250.0,
        )
        .ok
    );
    assert!(
        !d.handle(
            Request::StartBlock {
                id: excepted_id.clone(),
                minutes: 10,
            },
            start - 250.0,
        )
        .ok
    );

    // Fallback when block_counts lacks an entry still returns exact results.
    d.block_counts.clear();
    assert!(!d.block_blocks_nothing(&d.p.blocks[0]));
    assert!(!d.block_blocks_nothing(&d.p.blocks[1]));
    assert!(d.block_blocks_nothing(&d.p.blocks[2]));
    assert!(!d.block_blocks_nothing(&d.p.blocks[3]));
}

#[test]
fn steady_state_tick_stays_fast_with_large_website_lists() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );

    // Two large active enforcing blocks + one idle scheduled block with exceptions.
    for i in 0..2 {
        let websites: Vec<String> = (0..5_000)
            .map(|j| format!("site-{i}-{j}.example.com"))
            .collect();
        let r = d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: format!("Large Active {i}"),
                    websites,
                    website_exceptions: vec!["allowed.example.com".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        );
        assert!(r.ok);
        let id: String = serde_json::from_value(r.data).unwrap();
        assert!(d.handle(Request::StartBlock { id, minutes: 60 }, T).ok);
    }

    let idle_websites: Vec<String> = (0..2_000)
        .map(|j| format!("idle-{j}.example.org"))
        .collect();
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Large Idle".into(),
                websites: idle_websites,
                website_exceptions: vec!["allowed.example.org".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok);

    // Warm up plan cache.
    let first_plan = d.tick(T + 1.0, 1.0, 1.0);
    let second_plan = d.tick(T + 2.0, 1.0, 1.0);
    assert!(std::sync::Arc::ptr_eq(&first_plan, &second_plan));

    let started = std::time::Instant::now();
    for step in 0..50 {
        let plan = d.tick(T + 3.0 + step as f64, 1.0, 1.0);
        assert!(std::sync::Arc::ptr_eq(&first_plan, &plan));
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(250),
        "50 steady-state ticks with 12k domains took {elapsed:?}, expected < 250ms"
    );
}

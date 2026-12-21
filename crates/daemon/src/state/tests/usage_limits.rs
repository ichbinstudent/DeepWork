use super::*;

#[test]
fn usage_limit_metering_activates_enforcement_and_emits_events() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
    );
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Social".into(),
                websites: vec!["reddit.com".into()],
                apps: vec!["discord".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 15,
                lock: LockKind::Random,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let id = r.data.as_str().unwrap().to_string();

    // Before exhaustion, the block is not enforcing, but its app & website
    // targets are metered and the HTTPS filter is enabled for observation.
    let plan = d.tick(T, 1.0, 1.0);
    assert!(plan.domains.is_empty());
    assert!(plan.apps.is_empty());
    assert!(plan.https_filter);
    assert!(plan.meter_websites.contains_key(&id));
    assert_eq!(plan.meter_apps.block.len(), 1);
    assert_eq!(plan.meter_apps.block[0].0, id);

    // Record 10 minutes + 1 second of active usage (in bounded 5s steps):
    // remaining quota drops below 5 minutes, emitting a low-quota warning.
    let mut t = T;
    for _ in 0..121 {
        t += 5.0;
        d.record_metered_usage(t, 5.0, HashSet::from([id.clone()]));
    }
    let st = d.block_status(&d.p.blocks[0], t);
    assert!(!st.active);
    assert!(st.usage_metering);
    assert!(!st.usage_exhausted);
    assert!((st.usage_left - 295.0).abs() < 0.01);
    assert!(
        d.events
            .iter()
            .any(|e| e.kind == "usage_warning" && e.title.contains("Social")),
        "expected usage_warning event, got {:?}",
        d.events
    );

    // Exhaust the remaining 295 seconds.
    for _ in 0..59 {
        t += 5.0;
        d.record_metered_usage(t, 5.0, HashSet::from([id.clone()]));
    }
    assert!(d.p.blocks[0].usage_exhausted(t));

    // Next tick enforces immediately (within 1 tick) and emits usage_limit_reached.
    let plan = d.tick(t + 1.0, 1.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!(plan.apps.block.iter().any(|(a, _)| a == "discord"));
    assert!(plan.meter_apps.is_empty());
    assert!(plan.meter_websites.is_empty());

    let st = d.block_status(&d.p.blocks[0], t + 1.0);
    assert!(st.active);
    assert!(st.enforcing);
    assert!(st.usage_exhausted);
    assert!(!st.usage_metering);
    assert_eq!(st.usage_left, 0.0);
    assert!(
        d.events
            .iter()
            .any(|e| e.kind == "usage_limit_reached" && e.title.contains("Social")),
        "expected usage_limit_reached event, got {:?}",
        d.events
    );
}

#[test]
fn usage_limit_rolls_over_at_local_midnight() {
    let zone = fixed_zone(0);
    let mut d = Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
        T,
    );
    d.follow_zone_with(zone.clone(), T);
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Chat".into(),
                apps: vec!["discord".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 10,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id = r.data.as_str().unwrap().to_string();

    // 23:58:00 UTC on 2027-01-15
    let late = 1_799_971_080.0;
    let midnight = 1_799_971_200.0;
    d.p.blocks[0].rt.usage_used.insert(today_key(late), 600.0);
    d.plan_dirty = true;

    let plan = d.tick(late, 1.0, 1.0);
    assert!(plan.apps.block.iter().any(|(a, _)| a == "discord"));
    assert!(d.block_status(&d.p.blocks[0], late).usage_exhausted);

    // Advance past midnight: enforcement ends and full quota is restored.
    let plan = d.tick(midnight + 1.0, 121.0, 121.0);
    assert!(plan.apps.is_empty());
    assert!(plan.meter_apps.block.iter().any(|(bid, _)| bid == &id));
    let st = d.block_status(&d.p.blocks[0], midnight + 1.0);
    assert!(!st.active);
    assert!(!st.usage_exhausted);
    assert_eq!(st.usage_left, 600.0);
}

#[test]
fn usage_limit_clock_jump_and_monotonic_delta_safety() {
    let mut d = Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
        T,
    );
    d.follow_zone_with(fixed_zone(0), T);
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Social".into(),
                websites: vec!["reddit.com".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 10,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id = r.data.as_str().unwrap().to_string();
    d.tick(T, 1.0, 1.0);

    // Huge monotonic delta (e.g. system sleep) is clamped to 5 seconds.
    d.record_metered_usage(T + 3600.0, 3600.0, HashSet::from([id.clone()]));
    assert!((d.p.blocks[0].usage_used_today(T) - 5.0).abs() < 0.01);

    // Exhaust quota today, then jump the wall clock forward by 2 days without
    // advancing monotonic time: usage must carry over to the new date key.
    d.p.blocks[0].rt.usage_used.insert(today_key(T), 600.0);
    let jumped_now = T + 2.0 * DAY;
    let plan = d.tick(jumped_now, 2.0 * DAY, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!(d.p.blocks[0].usage_exhausted(jumped_now));
}

#[test]
fn usage_limit_persists_across_restart() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
    );
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Social".into(),
                apps: vec!["discord".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 10,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id = r.data.as_str().unwrap().to_string();
    d.tick(T, 1.0, 1.0);
    d.record_metered_usage(T + 5.0, 5.0, HashSet::from([id.clone()]));
    d.record_metered_usage(T + 10.0, 5.0, HashSet::from([id.clone()]));
    assert!(d.runtime_dirty);

    // Round-trip Persisted state through JSON to simulate daemon restart.
    let saved = serde_json::to_string(&d.p).unwrap();
    let restored: Persisted = serde_json::from_str(&saved).unwrap();
    let d2 = Daemon::new(restored, "boot-1".into(), Capabilities::all("Linux"));
    let st = d2.block_status(&d2.p.blocks[0], T + 10.0);
    assert!((st.usage_left - 590.0).abs() < 0.01);
}

#[test]
fn locked_usage_limited_block_rejects_disabling_or_raising_limit() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Social".into(),
            websites: vec!["reddit.com".into()],
            usage_limit_enabled: true,
            usage_limit_minutes: 30,
            lock: LockKind::Random,
            protect_until: T + DAY,
            ..Default::default()
        },
        None,
    );

    // Disabling returns ErrorCode::Locked.
    let mut disabled = (*d.p.blocks[0].config).clone();
    disabled.usage_limit_enabled = false;
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: disabled,
            password: None,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));

    // Raising daily minutes returns ErrorCode::Locked.
    let mut raised = (*d.p.blocks[0].config).clone();
    raised.usage_limit_minutes = 60;
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: raised,
            password: None,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Locked));

    // Lowering daily minutes is allowed while locked.
    let mut lowered = (*d.p.blocks[0].config).clone();
    lowered.usage_limit_minutes = 15;
    let r = d.handle(
        Request::UpdateBlock {
            id,
            config: lowered,
            password: None,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(d.p.blocks[0].config.usage_limit_minutes, 15);
}

#[test]
fn platform_capability_checks_for_usage_limits() {
    // Windows: apps=true, https_filter=false
    let mut win_caps = Capabilities::all("Windows");
    win_caps.https_filter = false;
    win_caps.usage_limit_websites = false;
    let mut d_win = Daemon::new(Persisted::default(), "boot-1".into(), win_caps);

    // Website-only usage limit is refused with ErrorCode::Unsupported.
    let r = d_win.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "WebOnly".into(),
                websites: vec!["reddit.com".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 15,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Unsupported));

    // App usage limit is allowed on Windows.
    let r = d_win.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "AppsOnly".into(),
                apps: vec!["discord".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 15,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);

    // macOS: apps=false, https_filter=false
    let mut mac_caps = Capabilities::all("macOS");
    mac_caps.apps = false;
    mac_caps.https_filter = false;
    mac_caps.usage_limit_apps = false;
    mac_caps.usage_limit_websites = false;
    let mut d_mac = Daemon::new(Persisted::default(), "boot-1".into(), mac_caps);

    let r = d_mac.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "MacBlock".into(),
                websites: vec!["reddit.com".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 15,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Unsupported));
}

#[test]
fn idle_and_locked_ticks_pause_focus_stats_and_metered_usage() {
    use std::time::Duration;

    use crate::platform::UserActivity;

    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
    );

    // Default idle_timeout_minutes is 3 (180s).
    assert!(d.is_user_active(None));
    assert!(d.is_user_active(Some(UserActivity {
        locked: false,
        idle_for: Some(Duration::from_secs(179)),
    })));
    assert!(!d.is_user_active(Some(UserActivity {
        locked: false,
        idle_for: Some(Duration::from_secs(180)),
    })));
    assert!(!d.is_user_active(Some(UserActivity {
        locked: true,
        idle_for: Some(Duration::ZERO),
    })));

    // Setting idle_timeout_minutes = 0 disables idle pause, but screen lock still pauses.
    d.p.settings.idle_timeout_minutes = 0;
    assert!(d.is_user_active(Some(UserActivity {
        locked: false,
        idle_for: Some(Duration::from_secs(600)),
    })));
    assert!(!d.is_user_active(Some(UserActivity {
        locked: true,
        idle_for: Some(Duration::ZERO),
    })));
    d.p.settings.idle_timeout_minutes = 3;

    // Create one enforcing focus block and two usage-limited blocks (app + website).
    let focus_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Focus".into(),
                    websites: vec!["news.example".into()],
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
        d.handle(
            Request::StartBlock {
                id: focus_id,
                minutes: 30,
                pomodoro: None,
            },
            T
        )
        .ok
    );

    let app_limit_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Chat".into(),
                    apps: vec!["discord".into()],
                    usage_limit_enabled: true,
                    usage_limit_minutes: 10,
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

    let web_limit_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "SocialWeb".into(),
                    websites: vec!["reddit.com".into()],
                    usage_limit_enabled: true,
                    usage_limit_minutes: 10,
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

    let metered = HashSet::from([app_limit_id.clone(), web_limit_id.clone()]);

    // Active tick: focus_seconds and both app/website usage_used advance.
    d.tick_with_activity(T + 5.0, 5.0, 5.0, true);
    d.record_metered_usage_with_activity(T + 5.0, 5.0, metered.clone(), true);
    let focus_after_active = d.p.stats[&today_key(T + 5.0)].focus_seconds;
    assert!((focus_after_active - 5.0).abs() < 0.01);
    assert!((d.p.blocks[1].usage_used_today(T + 5.0) - 5.0).abs() < 0.01);
    assert!((d.p.blocks[2].usage_used_today(T + 5.0) - 5.0).abs() < 0.01);
    assert!(d.block_status(&d.p.blocks[1], T + 5.0).usage_metering);

    // Idle/locked tick: neither focus_seconds nor app/website usage_used advances,
    // and active metering status clears.
    d.tick_with_activity(T + 10.0, 5.0, 5.0, false);
    d.record_metered_usage_with_activity(T + 10.0, 5.0, metered.clone(), false);
    let focus_after_idle = d.p.stats[&today_key(T + 10.0)].focus_seconds;
    assert!((focus_after_idle - 5.0).abs() < 0.01);
    assert!((d.p.blocks[1].usage_used_today(T + 10.0) - 5.0).abs() < 0.01);
    assert!((d.p.blocks[2].usage_used_today(T + 10.0) - 5.0).abs() < 0.01);
    assert!(!d.block_status(&d.p.blocks[1], T + 10.0).usage_metering);
    assert!(!d.block_status(&d.p.blocks[2], T + 10.0).usage_metering);

    // Resuming activity continues accounting cleanly.
    d.tick_with_activity(T + 15.0, 5.0, 5.0, true);
    d.record_metered_usage_with_activity(T + 15.0, 5.0, metered, true);
    let focus_after_resume = d.p.stats[&today_key(T + 15.0)].focus_seconds;
    assert!((focus_after_resume - 10.0).abs() < 0.01);
    assert!((d.p.blocks[1].usage_used_today(T + 15.0) - 10.0).abs() < 0.01);
    assert!((d.p.blocks[2].usage_used_today(T + 15.0) - 10.0).abs() < 0.01);
}

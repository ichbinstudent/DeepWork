use super::*;

#[test]
fn usage_limit_metering_activates_enforcement_and_emits_events() {
    let mut d = Daemon::fresh();
    let r = d.ok(
        Request::create(make!(
            BlockConfig, name: "Social", websites: ["reddit.com"], apps: ["discord"],
            usage_limit_enabled: true, usage_limit_minutes: 15, lock: LockKind::Random,
        )),
        T,
    );
    let id = r.as_str().unwrap().to_string();

    // Before exhaustion, the block is not enforcing, but its app & website
    // targets are metered and the HTTPS filter is enabled for observation.
    let plan = d.step(T);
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
    let plan = d.step(t + 1.0);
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
    let zone = system_zone();
    let mut d = Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
        T,
    );
    d.follow_zone_with(zone.clone(), T);
    let r = d.handle(
        Request::create(make!(
            BlockConfig, name: "Chat", apps: ["discord"], usage_limit_enabled: true,
            usage_limit_minutes: 10,
        )),
        T,
    );
    let id = r.data.as_str().unwrap().to_string();

    // Ticks go by the system's zone: 23:58:00 there, wherever this runs.
    let (_, midnight) = deepwork_core::model::local_day_bounds_in(T, &zone).unwrap();
    let late = midnight - 120.0;
    d.p.blocks[0].rt.usage_used.insert(today_key(late), 600.0);
    d.plan_dirty = true;

    let plan = d.step(late);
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
        Request::create(make!(
            BlockConfig, name: "Social", websites: ["reddit.com"], usage_limit_enabled: true,
            usage_limit_minutes: 10,
        )),
        T,
    );
    let id = r.data.as_str().unwrap().to_string();
    d.step(T);

    // Huge monotonic delta (e.g. system sleep) is clamped to 5 seconds.
    d.record_metered_usage(T + 3600.0, 3600.0, HashSet::from([id.clone()]));
    assert!((d.p.blocks[0].usage_used_today_in(T, &current_zone()) - 5.0).abs() < 0.01);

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
    let mut d = Daemon::fresh();
    let r = d.handle(
        Request::create(make!(
            BlockConfig, name: "Social", apps: ["discord"], usage_limit_enabled: true,
            usage_limit_minutes: 10,
        )),
        T,
    );
    let id = r.data.as_str().unwrap().to_string();
    d.step(T);
    d.record_metered_usage(T + 5.0, 5.0, HashSet::from([id.clone()]));
    d.record_metered_usage(T + 10.0, 5.0, HashSet::from([id.clone()]));
    assert!(d.runtime_dirty);

    // Round-trip Persisted state through JSON to simulate daemon restart.
    let saved = serde_json::to_string(&d.p).unwrap();
    let restored: Persisted = serde_json::from_str(&saved).unwrap();
    let d2 = Daemon::booted("boot-1", restored);
    let st = d2.block_status(&d2.p.blocks[0], T + 10.0);
    assert!((st.usage_left - 590.0).abs() < 0.01);
}

#[test]
fn locked_usage_limited_block_rejects_disabling_or_raising_limit() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Social", websites: ["reddit.com"], usage_limit_enabled: true,
        usage_limit_minutes: 30, lock: LockKind::Random, protect_until: T + DAY,
    ));

    // Disabling returns ErrorCode::Locked.
    let mut disabled = (*d.p.blocks[0].config).clone();
    disabled.usage_limit_enabled = false;
    d.refuse(Request::update(&id, disabled), T, ErrorCode::Locked);

    // Raising daily minutes returns ErrorCode::Locked.
    let mut raised = (*d.p.blocks[0].config).clone();
    raised.usage_limit_minutes = 60;
    d.refuse(Request::update(&id, raised), T, ErrorCode::Locked);

    // Lowering daily minutes is allowed while locked.
    let mut lowered = (*d.p.blocks[0].config).clone();
    lowered.usage_limit_minutes = 15;
    d.ok(Request::update(id, lowered), T);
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
    d_win.refuse(
        Request::create(make!(
            BlockConfig, name: "WebOnly", websites: ["reddit.com"], usage_limit_enabled: true,
            usage_limit_minutes: 15,
        )),
        T,
        ErrorCode::Unsupported,
    );

    // App usage limit is allowed on Windows.
    d_win.ok(
        Request::create(make!(
            BlockConfig, name: "AppsOnly", apps: ["discord"], usage_limit_enabled: true,
            usage_limit_minutes: 15,
        )),
        T,
    );

    // macOS: apps=false, https_filter=false
    let mut mac_caps = Capabilities::all("macOS");
    mac_caps.apps = false;
    mac_caps.https_filter = false;
    mac_caps.usage_limit_apps = false;
    mac_caps.usage_limit_websites = false;
    let mut d_mac = Daemon::new(Persisted::default(), "boot-1".into(), mac_caps);

    d_mac.refuse(
        Request::create(make!(
            BlockConfig, name: "MacBlock", websites: ["reddit.com"], usage_limit_enabled: true,
            usage_limit_minutes: 15,
        )),
        T,
        ErrorCode::Unsupported,
    );
}

#[test]
fn metering_usage_limit_locks_edits_delete_and_import_without_protect_until() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Social", websites: ["reddit.com"], usage_limit_enabled: true,
        usage_limit_minutes: 30, lock: LockKind::Random, protect_until: 0.0,
    ));
    d.step(T);
    assert!(!d.block_status(&d.p.blocks[0], T).settings_locked);

    // Record 5 seconds of metered usage today (far below 30m limit).
    let t = T + 5.0;
    d.record_metered_usage(t, 5.0, HashSet::from([id.clone()]));
    let st = d.block_status(&d.p.blocks[0], t);
    assert!(!st.active);
    assert!(!st.enforcing);
    assert!(!st.session_locked);
    assert!(st.settings_locked);
    assert!(st.locked);
    assert!(!st.protected);

    // Disabling returns ErrorCode::Locked.
    let mut disabled = (*d.p.blocks[0].config).clone();
    disabled.usage_limit_enabled = false;
    d.refuse(Request::update(&id, disabled.clone()), t, ErrorCode::Locked);

    // Raising daily minutes returns ErrorCode::Locked.
    let mut raised = (*d.p.blocks[0].config).clone();
    raised.usage_limit_minutes = 60;
    d.refuse(Request::update(&id, raised), t, ErrorCode::Locked);

    // Deleting returns ErrorCode::Locked.
    d.refuse(Request::delete(&id), t, ErrorCode::Locked);

    // Importing a weakened config returns ErrorCode::Locked.
    let exported = d.ok(
        Request::ExportConfig {
            include_stats: false,
        },
        t,
    );
    let mut bundle: ExportBundle = serde_json::from_value(exported).unwrap();
    bundle.blocks[0].config.usage_limit_minutes = 60;
    d.refuse(
        Request::import(bundle, ImportMode::Merge, false),
        t,
        ErrorCode::Locked,
    );

    // Lowering daily minutes is still allowed while metering is locked.
    let mut lowered = (*d.p.blocks[0].config).clone();
    lowered.usage_limit_minutes = 20;
    d.ok(Request::update(&id, lowered), t);
    assert_eq!(d.p.blocks[0].config.usage_limit_minutes, 20);

    // Unlocking settings via Random challenge temporarily allows weakening edits.
    let ch = d.ok(Request::challenge(&id, UnlockScope::Settings), t);
    let text = ch.as_str().unwrap().to_string();
    let unlock_t = t + 30.0;
    d.ok(Request::unlock(&id, text, UnlockScope::Settings), unlock_t);
    assert!(!d.block_status(&d.p.blocks[0], unlock_t).settings_locked);

    d.ok(Request::update(id, disabled), unlock_t);
}

#[test]
fn strict_and_hardcore_metering_blocks_lock_today_and_unlock_at_midnight() {
    for lock in [LockKind::Strict, LockKind::Hardcore] {
        let mut d = Daemon::new_at(
            Persisted::default(),
            "boot-1".into(),
            Capabilities::all("Linux"),
            T,
        );
        let r = d.ok(
            Request::create(make!(
                BlockConfig, name: "Focus", websites: ["reddit.com"], usage_limit_enabled: true,
                usage_limit_minutes: 30, lock: lock, protect_until: 0.0,
            )),
            T,
        );
        let id = r.as_str().unwrap().to_string();

        // 23:55:00 local time on the current day.
        let (_, midnight) = deepwork_core::model::local_day_bounds_in(T, &current_zone()).unwrap();
        let late = midnight - 300.0;
        d.step(late);
        d.record_metered_usage(late + 5.0, 5.0, HashSet::from([id.clone()]));
        let t = late + 5.0;

        // Settings are locked, but enforcement and Hardcore admin revocation are inactive.
        let st = d.block_status(&d.p.blocks[0], t);
        assert!(st.settings_locked, "{lock:?}");
        assert!(!st.active, "{lock:?}");
        assert!(!st.enforcing, "{lock:?}");
        assert!(!st.session_locked, "{lock:?}");
        assert!(d.p.blocks[0].hardcore_until(t).is_none(), "{lock:?}");
        let plan = d.step(t + 1.0);
        assert!(plan.domains.is_empty(), "{lock:?}");
        assert_eq!(plan.hardcore_until, 0.0, "{lock:?}");

        // Delete is rejected with ErrorCode::Locked.
        d.refuse(Request::delete(&id), t + 1.0, ErrorCode::Locked);

        // UnlockChallenge returns a clear usage-limit message instead of formatting protect_until = 0.
        let ch = d.handle(Request::challenge(&id, UnlockScope::Settings), t + 1.0);
        assert!(!ch.ok, "{lock:?}");
        assert_eq!(ch.error_code, Some(ErrorCode::Locked), "{lock:?}");
        let err = ch.error.as_deref().unwrap_or("");
        assert!(
            err.contains("usage limit starts over"),
            "expected usage limit message for {lock:?}, got: {err}"
        );
        assert!(
            !err.contains("1970") && !err.contains("1969"),
            "unexpected epoch timestamp in message for {lock:?}: {err}"
        );

        // After local midnight, usage_used_today_in resets to 0 and settings unlock cleanly.
        let after_midnight = midnight + 5.0;
        d.tick(after_midnight, 305.0, 305.0);
        assert_eq!(
            d.p.blocks[0].usage_used_today_in(after_midnight, &current_zone()),
            0.0
        );
        let st_after = d.block_status(&d.p.blocks[0], after_midnight);
        assert!(!st_after.settings_locked, "{lock:?}");
        d.ok(Request::delete(id), after_midnight);
    }
}

#[test]
fn restart_lock_initializes_boot_id_on_first_metered_usage_and_lifts_after_reboot() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Social", websites: ["reddit.com"], usage_limit_enabled: true,
        usage_limit_minutes: 30, lock: LockKind::Restart, protect_until: 0.0,
    ));
    d.step(T);
    assert!(d.p.blocks[0].rt.lock_boot_id.is_empty());

    // First metered usage binds lock_boot_id to boot-1 and survives ticks.
    let t = T + 5.0;
    d.record_metered_usage(t, 5.0, HashSet::from([id.clone()]));
    assert_eq!(d.p.blocks[0].rt.lock_boot_id, "boot-1");
    assert!(d.runtime_dirty);
    d.step(t + 1.0);
    assert_eq!(d.p.blocks[0].rt.lock_boot_id, "boot-1");
    assert!(d.block_status(&d.p.blocks[0], t + 1.0).settings_locked);

    // Deleting fails on the same boot.
    d.refuse(Request::delete(&id), t + 1.0, ErrorCode::Locked);

    // After rebooting into boot-2, metering protection is lifted and stays lifted across ticks.
    let saved = serde_json::to_string(&d.p).unwrap();
    let restored: Persisted = serde_json::from_str(&saved).unwrap();
    let mut d2 = Daemon::booted("boot-2", restored);
    d2.tick(t + 10.0, 9.0, 9.0);
    assert_eq!(d2.p.blocks[0].rt.lock_boot_id, "boot-1");
    assert!(!d2.block_status(&d2.p.blocks[0], t + 10.0).settings_locked);
    d2.ok(Request::delete(id), t + 10.0);
}

#[test]
fn unlocked_metering_block_enforces_exit_cooldown_for_weakening_and_delete() {
    let (mut d, id) = daemon(make!(
        BlockConfig, name: "Social", websites: ["reddit.com"], usage_limit_enabled: true,
        usage_limit_minutes: 30, lock: LockKind::None, protect_until: 0.0,
    ));
    d.step(T);
    let t = T + 5.0;
    d.record_metered_usage(t, 5.0, HashSet::from([id.clone()]));
    assert!(!d.block_status(&d.p.blocks[0], t).settings_locked);

    // Strengthening (lowering limit) succeeds immediately with no cooldown.
    let mut lowered = (*d.p.blocks[0].config).clone();
    lowered.usage_limit_minutes = 20;
    d.ok(Request::update(&id, lowered), t);

    // Weakening (raising limit) requires exit cooldown.
    let mut raised = (*d.p.blocks[0].config).clone();
    raised.usage_limit_minutes = 45;
    d.refuse(Request::update(&id, raised.clone()), t, ErrorCode::Cooldown);

    // Cooldown survives ticks and is surfaced in BlockStatus while metering.
    d.step(t + 1.0);
    let st = d.block_status(&d.p.blocks[0], t + 1.0);
    assert!(st.exit_cooldown_until > t + 1.0);
    assert_eq!(st.exit_cooldown_action, Some(ExitCooldownAction::Update));

    // Once cooldown elapses, extend_exit works and the weakening update succeeds.
    let ready = t + EXIT_COOLDOWN_SECONDS;
    d.ok(Request::extend_exit(&id), ready);
    d.ok(Request::update(&id, raised), ready + 1.0);

    // Deleting a metering LockKind::None block also enforces exit cooldown.
    let del_t = ready + 2.0;
    d.refuse(Request::delete(&id), del_t, ErrorCode::Cooldown);
    d.step(del_t + 1.0);
    let st_del = d.block_status(&d.p.blocks[0], del_t + 1.0);
    assert_eq!(
        st_del.exit_cooldown_action,
        Some(ExitCooldownAction::Delete)
    );
    d.ok(Request::delete(id), del_t + EXIT_COOLDOWN_SECONDS);
}

#[test]
fn idle_and_locked_ticks_pause_focus_stats_and_metered_usage() {
    use std::time::Duration;

    use crate::platform::UserActivity;

    let mut d = Daemon::fresh();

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
    let focus_id = d.id(
        Request::create(make!(BlockConfig, name: "Focus", websites: ["news.example"])),
        T,
    );
    d.ok(Request::start(focus_id, 30), T);

    let app_limit_id = d.id(
        Request::create(make!(
            BlockConfig, name: "Chat", apps: ["discord"], usage_limit_enabled: true,
            usage_limit_minutes: 10,
        )),
        T,
    );

    let web_limit_id = d.id(
        Request::create(make!(
            BlockConfig, name: "SocialWeb", websites: ["reddit.com"],
            usage_limit_enabled: true, usage_limit_minutes: 10,
        )),
        T,
    );

    let metered = HashSet::from([app_limit_id.clone(), web_limit_id.clone()]);

    // Active tick: focus_seconds and both app/website usage_used advance.
    d.tick_with_activity(T + 5.0, 5.0, 5.0, true);
    d.record_metered_usage_with_activity(T + 5.0, 5.0, metered.clone(), true);
    let focus_after_active = d.p.stats[&today_key(T + 5.0)].focus_seconds;
    assert!((focus_after_active - 5.0).abs() < 0.01);
    assert!((d.p.blocks[1].usage_used_today_in(T + 5.0, &current_zone()) - 5.0).abs() < 0.01);
    assert!((d.p.blocks[2].usage_used_today_in(T + 5.0, &current_zone()) - 5.0).abs() < 0.01);
    assert!(d.block_status(&d.p.blocks[1], T + 5.0).usage_metering);

    // Idle/locked tick: neither focus_seconds nor app/website usage_used advances,
    // and active metering status clears.
    d.tick_with_activity(T + 10.0, 5.0, 5.0, false);
    d.record_metered_usage_with_activity(T + 10.0, 5.0, metered.clone(), false);
    let focus_after_idle = d.p.stats[&today_key(T + 10.0)].focus_seconds;
    assert!((focus_after_idle - 5.0).abs() < 0.01);
    assert!((d.p.blocks[1].usage_used_today_in(T + 10.0, &current_zone()) - 5.0).abs() < 0.01);
    assert!((d.p.blocks[2].usage_used_today_in(T + 10.0, &current_zone()) - 5.0).abs() < 0.01);
    assert!(!d.block_status(&d.p.blocks[1], T + 10.0).usage_metering);
    assert!(!d.block_status(&d.p.blocks[2], T + 10.0).usage_metering);

    // Resuming activity continues accounting cleanly.
    d.tick_with_activity(T + 15.0, 5.0, 5.0, true);
    d.record_metered_usage_with_activity(T + 15.0, 5.0, metered, true);
    let focus_after_resume = d.p.stats[&today_key(T + 15.0)].focus_seconds;
    assert!((focus_after_resume - 10.0).abs() < 0.01);
    assert!((d.p.blocks[1].usage_used_today_in(T + 15.0, &current_zone()) - 10.0).abs() < 0.01);
    assert!((d.p.blocks[2].usage_used_today_in(T + 15.0, &current_zone()) - 10.0).abs() < 0.01);
}

#[test]
fn locked_usage_limit_fails_closed_when_input_unavailable_and_tracks_kernel_idle() {
    use std::time::Duration;

    use crate::platform::UserActivity;

    let (mut d, id) = daemon(make!(
        BlockConfig, name: "StrictChat", apps: ["discord"], usage_limit_enabled: true,
        usage_limit_minutes: 10, lock: LockKind::Strict,
    ));
    let metered = HashSet::from([id]);

    // When trusted input tracking is unavailable (None), Daemon::is_user_active
    // fails closed as active so locked daily usage limits keep metering.
    let active_unavail = d.is_user_active(None);
    assert!(active_unavail);
    d.tick_with_activity(T + 5.0, 5.0, 5.0, active_unavail);
    d.record_metered_usage_with_activity(T + 5.0, 5.0, metered.clone(), active_unavail);
    let st1 = d.block_status(&d.p.blocks[0], T + 5.0);
    assert!(st1.usage_metering);
    assert!((st1.usage_left - 595.0).abs() < 0.01);

    // Recent kernel input (below 180s idle timeout) keeps metering active.
    let active_recent = d.is_user_active(Some(UserActivity {
        locked: false,
        idle_for: Some(Duration::from_secs(10)),
    }));
    assert!(active_recent);
    d.tick_with_activity(T + 10.0, 5.0, 5.0, active_recent);
    d.record_metered_usage_with_activity(T + 10.0, 5.0, metered.clone(), active_recent);
    let st2 = d.block_status(&d.p.blocks[0], T + 10.0);
    assert!(st2.usage_metering);
    assert!((st2.usage_left - 590.0).abs() < 0.01);

    // Only once kernel input has been idle for idle_timeout_minutes (180s) does metering pause.
    let active_idle = d.is_user_active(Some(UserActivity {
        locked: false,
        idle_for: Some(Duration::from_secs(180)),
    }));
    assert!(!active_idle);
    d.tick_with_activity(T + 15.0, 5.0, 5.0, active_idle);
    d.record_metered_usage_with_activity(T + 15.0, 5.0, metered, active_idle);
    let st3 = d.block_status(&d.p.blocks[0], T + 15.0);
    assert!(!st3.usage_metering);
    assert!((st3.usage_left - 590.0).abs() < 0.01);
}

#[test]
fn rule_aware_usage_limit_validation_across_platforms() {
    let linux_caps = Capabilities::all("Linux");
    let mut win_caps = Capabilities::all("Windows");
    win_caps.https_filter = false;
    win_caps.usage_limit_websites = false;
    let mut mac_caps = Capabilities::all("macOS");
    mac_caps.apps = false;
    mac_caps.https_filter = false;
    mac_caps.usage_limit_apps = false;
    mac_caps.usage_limit_websites = false;

    let mut d_linux = Daemon::new(Persisted::default(), "boot-1".into(), linux_caps);
    let mut d_win = Daemon::new(Persisted::default(), "boot-1".into(), win_caps);
    let mut d_mac = Daemon::new(Persisted::default(), "boot-1".into(), mac_caps);

    let cases_rejected_everywhere = [
        (
            "Empty",
            make!(
                BlockConfig, name: "Empty", usage_limit_enabled: true, usage_limit_minutes: 15,
            ),
        ),
        (
            "PathOnly",
            make!(
                BlockConfig, name: "PathOnly", websites: ["youtube.com/shorts"],
                usage_limit_enabled: true, usage_limit_minutes: 15,
            ),
        ),
        (
            "WildcardOnly",
            make!(
                BlockConfig, name: "WildcardOnly", websites: ["reddit.com/r/*/top"],
                usage_limit_enabled: true, usage_limit_minutes: 15,
            ),
        ),
        (
            "WindowTitleOnly",
            make!(
                BlockConfig, name: "WindowTitleOnly", window_titles: ["*sports*"],
                usage_limit_enabled: true, usage_limit_minutes: 15,
            ),
        ),
        (
            "PathAndWindowTitle",
            make!(
                BlockConfig, name: "PathAndWindowTitle", websites: ["youtube.com/shorts"],
                window_titles: ["*sports*"], usage_limit_enabled: true, usage_limit_minutes: 15,
            ),
        ),
    ];

    for (label, cfg) in &cases_rejected_everywhere {
        for (os_label, daemon) in [
            ("Linux", &mut d_linux),
            ("Windows", &mut d_win),
            ("macOS", &mut d_mac),
        ] {
            let r = daemon.handle(Request::create(cfg.clone()), T);
            assert!(
                !r.ok && r.error_code == Some(ErrorCode::Unsupported),
                "{label} on {os_label} should fail with Unsupported, got ok={} code={:?} err={:?}",
                r.ok,
                r.error_code,
                r.error
            );
        }
    }

    // Enabling usage limit on an existing path-only block via UpdateBlock also fails.
    let create_path = d_linux.ok(
        Request::create(make!(
            BlockConfig, name: "ExistingPath", websites: ["youtube.com/shorts"],
        )),
        T,
    );
    let path_id = create_path.as_str().unwrap().to_string();
    d_linux.refuse(
        Request::update(
            path_id,
            make!(
                BlockConfig, name: "ExistingPath", websites: ["youtube.com/shorts"],
                usage_limit_enabled: true, usage_limit_minutes: 20,
            ),
        ),
        T,
        ErrorCode::Unsupported,
    );

    // Mixed bare domain + URL path: succeeds on Linux, rejected on Windows and macOS.
    let mixed_web = make!(
        BlockConfig, name: "MixedWeb", websites: ["reddit.com", "youtube.com/shorts"],
        usage_limit_enabled: true, usage_limit_minutes: 20,
    );
    d_linux.ok(Request::create(mixed_web.clone()), T);
    for (os_label, daemon) in [("Windows", &mut d_win), ("macOS", &mut d_mac)] {
        let r = daemon.handle(Request::create(mixed_web.clone()), T);
        assert!(
            !r.ok && r.error_code == Some(ErrorCode::Unsupported),
            "MixedWeb on {os_label} should be rejected"
        );
    }

    // Mixed app + website + window title: succeeds on Linux and Windows, rejected on macOS.
    let mixed_app_web = make!(
        BlockConfig, name: "MixedAppWeb", apps: ["discord"],
        websites: ["youtube.com/shorts", "reddit.com"], window_titles: ["*sports*"],
        usage_limit_enabled: true, usage_limit_minutes: 20,
    );
    d_linux.ok(Request::create(mixed_app_web.clone()), T);
    d_win.ok(Request::create(mixed_app_web.clone()), T);
    d_mac.refuse(Request::create(mixed_app_web), T, ErrorCode::Unsupported);
}

#[test]
fn persisted_block_with_existing_usage_limit_remains_editable_without_meterable_rules() {
    let legacy = Block::new(make!(
        BlockConfig, name: "LegacyPathLimit", websites: ["youtube.com/shorts"],
        usage_limit_enabled: true, usage_limit_minutes: 30,
    ));
    let id = legacy.id.clone();
    let persisted = make!(Persisted, blocks: [legacy]);
    let mut d = Daemon::booted("boot-1", persisted);

    let mut edited = (*d.p.blocks[0].config).clone();
    edited.name = "LegacyPathLimit Renamed".into();
    d.ok(Request::update(id, edited), T);
    assert_eq!(d.p.blocks[0].config.name, "LegacyPathLimit Renamed");
    assert!(d.p.blocks[0].config.usage_limit_enabled);
    assert_eq!(d.p.blocks[0].config.usage_limit_minutes, 30);
}

#[test]
fn periodic_usage_limit_exhausts_and_resets_at_next_local_hour() {
    let zone = system_zone();
    // Align to 15 minutes before the next hour boundary so 10 minutes of usage
    // stays strictly inside the first hour before rolling over at `next_hour`.
    let (hour_start, next_hour) =
        deepwork_core::model::usage_period_bounds_in(T, 60, &zone).unwrap();
    let start_t = hour_start + 45.0 * 60.0;

    let mut d = Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
        start_t,
    );
    d.follow_zone_with(zone.clone(), start_t);
    let r = d.ok(
        Request::create(make!(
            BlockConfig, name: "Hourly", apps: ["discord"], usage_limit_enabled: true,
            usage_limit_minutes: 10, usage_limit_period_minutes: 60,
        )),
        start_t,
    );
    let id = r.as_str().unwrap().to_string();

    d.step(start_t);
    // Record 10 minutes (600s) of usage in 5s increments.
    let mut t = start_t;
    for _ in 0..120 {
        t += 5.0;
        d.record_metered_usage(t, 5.0, HashSet::from([id.clone()]));
    }
    let before_reset = next_hour - 10.0;
    let plan = d.step(before_reset);
    assert!(plan.apps.block.iter().any(|(a, _)| a == "discord"));
    let st = d.block_status(&d.p.blocks[0], before_reset);
    assert!(st.usage_exhausted);
    assert_eq!(st.usage_left, 0.0);

    // Advance past the top of the hour: enforcement stops and full 10m quota is restored.
    let after_reset = next_hour + 1.0;
    let plan = d.tick(after_reset, 11.0, 11.0);
    assert!(plan.apps.is_empty());
    assert!(plan.meter_apps.block.iter().any(|(bid, _)| bid == &id));
    let st = d.block_status(&d.p.blocks[0], after_reset);
    assert!(!st.active);
    assert!(!st.usage_exhausted);
    assert_eq!(st.usage_left, 600.0);
}

#[test]
fn periodic_usage_limit_carries_over_across_clock_jump_and_locks_period() {
    let zone = system_zone();
    let mut d = Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
        T,
    );
    d.follow_zone_with(zone.clone(), T);
    let r = d.handle(
        Request::create(make!(
            BlockConfig, name: "LockedHourly", websites: ["reddit.com"],
            usage_limit_enabled: true, usage_limit_minutes: 10, usage_limit_period_minutes: 120,
            lock: LockKind::Random, protect_until: T + DAY,
        )),
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let id = r.data.as_str().unwrap().to_string();

    // Shortening period from 120m to 60m while locked is rejected.
    let mut shorter = (*d.p.blocks[0].config).clone();
    shorter.usage_limit_period_minutes = 60;
    d.refuse(Request::update(&id, shorter), T, ErrorCode::Locked);

    // Exhaust quota in the current 2h bucket, then jump wall clock forward 6h without
    // monotonic time advancing: usage must carry over into the new bucket.
    let bucket_key = d.p.blocks[0].usage_period_key_in(T, &zone);
    d.p.blocks[0].rt.usage_used.insert(bucket_key, 600.0);
    let jumped = T + 6.0 * 3600.0;
    let plan = d.tick(jumped, 6.0 * 3600.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!(d.p.blocks[0].usage_exhausted_in(jumped, &zone));
}

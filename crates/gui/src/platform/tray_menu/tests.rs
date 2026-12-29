use super::test_util::*;
use super::*;

#[test]
fn idle_and_offline() {
    let stopped = ClientError::ServiceNotRunning;
    let (look, items) = compute(None, Some(&stopped), 0.0, Some(true), false);
    assert_eq!(look.icon, "offline");
    assert!(items.iter().any(|i| i.action == Some(Action::Quit)));
    let (look, items) = compute(
        Some(&status(vec![block(false, false)])),
        None,
        0.0,
        Some(true),
        false,
    );
    assert_eq!(look.icon, "idle");
    assert_eq!(look.label, "");
    assert!(items.iter().any(|i| i.label == "Start a block"));

    let (look, items) = compute(Some(&status(vec![])), None, 0.0, Some(true), false);
    assert_eq!(look.icon, "idle");
    assert!(
        items
            .iter()
            .any(|i| i.label == "Create a block…" && i.action == Some(Action::Open(Some("focus"))))
    );
}

/// The app has just started: nothing says that the service isn't running.
#[test]
fn no_answer_yet_is_not_offline() {
    let (look, items) = compute(None, None, 0.0, Some(true), false);
    assert_eq!(look.icon, "idle");
    assert_eq!(look.tooltip, "Connecting…");
    assert_eq!(look.accessible_desc, "DeepWork — Connecting");
    assert_eq!(items[0].label, "Connecting…");
    for action in [Action::Open(None), Action::Quit] {
        assert!(items.iter().any(|i| i.action == Some(action.clone())));
    }
}

#[test]
fn locked_block_shows_timer_and_unlock() {
    let (look, items) = compute(
        Some(&status(vec![block(true, true)])),
        None,
        0.0,
        Some(true),
        false,
    );
    assert_eq!(look.icon, "locked");
    assert_eq!(look.label, "1h 05m");
    let sub = items.iter().find(|i| i.label.contains("Social")).unwrap();
    assert!(
        sub.children
            .iter()
            .any(|c| c.action == Some(Action::Unlock("b1".into())))
    );
    assert!(
        !sub.children
            .iter()
            .any(|c| c.action == Some(Action::Stop("b1".into())))
    );
    // A flat theme icon marks the lock, no (colored) emoji anywhere.
    assert_eq!(sub.icon, Some(LOCK_ICON));
    fn all(items: &[Item]) -> Vec<&Item> {
        items
            .iter()
            .flat_map(|i| std::iter::once(i).chain(all(&i.children)))
            .collect()
    }
    assert!(all(&items).iter().all(|i| {
        i.label.is_ascii()
            || i.label
                .chars()
                .all(|c| (c as u32) < 0x2000 || "—…".contains(c))
    }));
    let (look, _) = compute(
        Some(&status(vec![block(true, true)])),
        None,
        0.0,
        Some(false),
        false,
    );
    assert_eq!(look.label, "");
    // Without a timer toggle the countdown is still there (for the tooltip).
    let (look, items) = compute(
        Some(&status(vec![block(true, true)])),
        None,
        0.0,
        None,
        false,
    );
    assert_eq!(look.label, "1h 05m");
    assert!(items.iter().all(|i| i.action != Some(Action::ToggleTimer)));
}

#[test]
fn tray_menu_labels_include_lock_text_and_stay_ascii_safe() {
    let mut unlocked_active = block(true, false);
    unlocked_active.id = "u_act".into();
    unlocked_active.config_mut().name = "Work".into();
    unlocked_active.config_mut().lock = LockKind::None;

    let mut locked_active = block(true, true);
    locked_active.id = "l_act".into();
    locked_active.config_mut().name = "Social".into();
    locked_active.config_mut().lock = LockKind::Strict;

    let mut unlocked_idle = block(false, false);
    unlocked_idle.id = "u_idle".into();
    unlocked_idle.config_mut().name = "News".into();
    unlocked_idle.config_mut().lock = LockKind::None;

    let mut locked_idle = block(false, false);
    locked_idle.id = "l_idle".into();
    locked_idle.config_mut().name = "Gaming".into();
    locked_idle.config_mut().lock = LockKind::Hardcore;

    let (_, items) = compute(
        Some(&status(vec![
            unlocked_active,
            locked_active,
            unlocked_idle,
            locked_idle,
        ])),
        None,
        0.0,
        Some(true),
        false,
    );

    let act_locked = items
        .iter()
        .find(|i| i.label.starts_with("Social —"))
        .unwrap();
    assert!(
        act_locked.label.ends_with(" (Locked)"),
        "{}",
        act_locked.label
    );
    assert_eq!(act_locked.icon, Some(LOCK_ICON));

    let act_unlocked = items
        .iter()
        .find(|i| i.label.starts_with("Work —"))
        .unwrap();
    assert!(!act_unlocked.label.contains("(Locked)"));
    assert_eq!(act_unlocked.icon, None);
    assert!(
        act_unlocked
            .children
            .iter()
            .any(|c| c.label == "Stop…" && c.action == Some(Action::Stop("u_act".into())))
    );

    let start_menu = items.iter().find(|i| i.label == "Start a block").unwrap();
    let idle_locked = start_menu
        .children
        .iter()
        .find(|i| i.label.starts_with("Gaming"))
        .unwrap();
    assert_eq!(idle_locked.label, "Gaming (Lock: Hardcore)");
    assert_eq!(idle_locked.icon, Some(LOCK_ICON));
    assert!(
        idle_locked
            .children
            .iter()
            .any(|c| c.label == "25 minutes…"
                && c.action == Some(Action::Start("l_idle".into(), 25)))
    );

    let idle_unlocked = start_menu
        .children
        .iter()
        .find(|i| i.label.starts_with("News"))
        .unwrap();
    assert_eq!(idle_unlocked.label, "News");
    assert_eq!(idle_unlocked.icon, None);
    assert!(
        idle_unlocked.children.iter().any(
            |c| c.label == "25 minutes" && c.action == Some(Action::Start("u_idle".into(), 25))
        )
    );

    fn all(items: &[Item]) -> Vec<&Item> {
        items
            .iter()
            .flat_map(|i| std::iter::once(i).chain(all(&i.children)))
            .collect()
    }
    assert!(all(&items).iter().all(|i| {
        i.label.is_ascii()
            || i.label
                .chars()
                .all(|c| (c as u32) < 0x2000 || "—…".contains(c))
    }));
}

#[test]
fn accessible_desc_covers_all_six_icon_states() {
    let stopped = ClientError::ServiceNotRunning;
    let (offline, _) = compute(None, Some(&stopped), 0.0, Some(true), false);
    assert_eq!(offline.icon, "offline");
    assert!(offline.accessible_desc.starts_with("DeepWork"));
    assert!(offline.accessible_desc.contains("Offline"));

    let (idle, _) = compute(
        Some(&status(vec![block(false, false)])),
        None,
        0.0,
        Some(true),
        false,
    );
    assert_eq!(idle.icon, "idle");
    assert!(idle.accessible_desc.starts_with("DeepWork"));
    assert!(idle.accessible_desc.contains("Not blocking anything"));

    let (active, _) = compute(
        Some(&status(vec![block(true, false)])),
        None,
        0.0,
        Some(true),
        false,
    );
    assert_eq!(active.icon, "active");
    assert!(active.accessible_desc.contains("Blocking until"));
    assert!(active.accessible_desc.contains("1h 05m left"));

    let (locked, _) = compute(
        Some(&status(vec![block(true, true)])),
        None,
        0.0,
        Some(false),
        false,
    );
    assert_eq!(locked.icon, "locked");
    assert_eq!(locked.label, "");
    assert!(locked.accessible_desc.contains("locked"));
    assert!(locked.accessible_desc.contains("1h 05m left"));

    let mut on_break = block(true, false);
    on_break.enforcing = false;
    on_break.on_break = true;
    on_break.paused = true;
    on_break.pause_until = 300.0;
    let (brk, _) = compute(Some(&status(vec![on_break])), None, 0.0, Some(true), false);
    assert_eq!(brk.icon, "break");
    assert!(brk.accessible_desc.contains("On a break until"));
    assert!(brk.accessible_desc.contains("5m left"));

    let mut frozen_status = status(vec![]);
    frozen_status.frozen_until = 1800.0;
    let (frozen, _) = compute(Some(&frozen_status), None, 0.0, Some(true), false);
    assert_eq!(frozen.icon, "frozen");
    assert!(frozen.accessible_desc.contains("Frozen until"));
    assert!(frozen.accessible_desc.contains("30m left"));

    let mut coach_warn_status = status(vec![]);
    coach_warn_status.coach = Some(deepwork_core::coach::CoachStatus {
        session_id: "c1".into(),
        intent: "Thesis Expose".into(),
        started_at: 0.0,
        planned_end_at: 1800.0,
        visual_state: deepwork_core::coach::CoachVisualState::AmbientDrift,
        ..Default::default()
    });
    let (coach_warn, coach_items) = compute(Some(&coach_warn_status), None, 0.0, Some(true), false);
    assert_eq!(coach_warn.icon, "coach-warn");
    assert!(coach_warn.accessible_desc.contains("Focus Coach check-in"));
    assert!(coach_warn.accessible_desc.contains("30m left"));
    assert!(
        coach_items
            .iter()
            .any(|i| i.action == Some(Action::StopCoach))
    );

    let looks = [offline, idle, active, locked, brk, frozen, coach_warn];
    let icons: std::collections::BTreeSet<&str> = looks.iter().map(|l| l.icon).collect();
    let expected_icons: std::collections::BTreeSet<&str> = ICONS.iter().copied().collect();
    assert_eq!(icons, expected_icons);

    let descs: std::collections::BTreeSet<&str> =
        looks.iter().map(|l| l.accessible_desc.as_str()).collect();
    assert_eq!(descs.len(), ICONS.len());
    for l in &looks {
        assert!(
            l.accessible_desc.encode_utf16().count() < 127,
            "{}",
            l.accessible_desc
        );
        let mut win_tip = format!("{} \u{2013} {}", l.title, l.tooltip);
        if !l.label.is_empty() {
            win_tip.push_str(&format!(" ({} left)", l.label));
        }
        assert!(win_tip.encode_utf16().count() < 127, "{win_tip}");
    }
}

#[test]
fn tray_menu_handles_cooldown_states_and_undo_grace() {
    let mut cd_idle_req = block(true, true);
    cd_idle_req.id = "cd1".into();
    cd_idle_req.config_mut().name = "Focus".into();
    cd_idle_req.config_mut().lock = LockKind::Cooldown;

    let mut cd_pending = block(true, true);
    cd_pending.id = "cd2".into();
    cd_pending.config_mut().name = "Pending".into();
    cd_pending.config_mut().lock = LockKind::Cooldown;
    cd_pending.cooldown_unlock_at = 600.0;

    let mut cd_claim = block(true, true);
    cd_claim.id = "cd3".into();
    cd_claim.config_mut().name = "Ready".into();
    cd_claim.config_mut().lock = LockKind::Cooldown;
    cd_claim.cooldown_claim_until = 200.0;

    let mut grace = block(true, false);
    grace.id = "g1".into();
    grace.config_mut().name = "StrictGrace".into();
    grace.config_mut().lock = LockKind::Strict;
    grace.undo_grace_until = 50.0;

    let (_, items) = compute(
        Some(&status(vec![cd_idle_req, cd_pending, cd_claim, grace])),
        None,
        0.0,
        Some(true),
        false,
    );

    let sub1 = items
        .iter()
        .find(|i| i.label.starts_with("Focus —"))
        .unwrap();
    assert!(
        sub1.children
            .iter()
            .any(|c| c.label == "Unlock…" && c.action == Some(Action::Unlock("cd1".into())))
    );

    let sub2 = items
        .iter()
        .find(|i| i.label.starts_with("Pending —"))
        .unwrap();
    assert!(sub2.children.iter().any(|c| {
        c.label == "Cooldown pending…" && c.action == Some(Action::Unlock("cd2".into()))
    }));

    let sub3 = items
        .iter()
        .find(|i| i.label.starts_with("Ready —"))
        .unwrap();
    assert!(
        sub3.children
            .iter()
            .any(|c| c.label == "Confirm unlock…" && c.action == Some(Action::Unlock("cd3".into())))
    );

    let sub4 = items
        .iter()
        .find(|i| i.label.starts_with("StrictGrace —"))
        .unwrap();
    assert!(
        sub4.children
            .iter()
            .any(|c| c.label == "Undo start" && c.action == Some(Action::Stop("g1".into())))
    );
}

#[test]
fn tray_menu_tracks_session_lock_independently_of_settings_protection() {
    // Active protected block with session locked and settings unlocked: tray still shows Unlock.
    let mut settings_unlocked = block(true, true);
    settings_unlocked.id = "b_sess_locked".into();
    settings_unlocked.protected = true;
    settings_unlocked.session_locked = true;
    settings_unlocked.settings_locked = false;
    let (look, items) = compute(
        Some(&status(vec![settings_unlocked])),
        None,
        0.0,
        Some(true),
        false,
    );
    assert_eq!(look.icon, "locked");
    let sub = items.iter().find(|i| i.label.contains("Social")).unwrap();
    assert!(
        sub.children
            .iter()
            .any(|c| c.action == Some(Action::Unlock("b_sess_locked".into())))
    );
    assert!(
        !sub.children
            .iter()
            .any(|c| c.action == Some(Action::Stop("b_sess_locked".into())))
    );

    // Active protected block with session unlocked and settings still locked: tray shows Stop….
    let mut session_unlocked = block(true, true);
    session_unlocked.id = "b_sess_unlocked".into();
    session_unlocked.protected = true;
    session_unlocked.session_locked = false;
    session_unlocked.settings_locked = true;
    let (look, items) = compute(
        Some(&status(vec![session_unlocked])),
        None,
        0.0,
        Some(true),
        false,
    );
    assert_eq!(look.icon, "active");
    let sub = items.iter().find(|i| i.label.contains("Social")).unwrap();
    assert!(
        sub.children
            .iter()
            .any(|c| c.label == "Stop…" && c.action == Some(Action::Stop("b_sess_unlocked".into())))
    );
}

#[test]
fn tray_menu_shows_break_cooldown_instead_of_take_break_action() {
    let mut b = block(true, true);
    b.config_mut().allowance_minutes = 10;
    b.allowance_left = 300.0;
    b.break_cooldown_until = 180.0;
    let (_, items) = compute(Some(&status(vec![b])), None, 0.0, Some(true), false);
    let sub = items.iter().find(|item| !item.children.is_empty()).unwrap();
    assert!(sub.children.iter().any(|item| !item.enabled
        && item.action.is_none()
        && item.label.contains("Break cooldown")));
    assert!(
        !sub.children
            .iter()
            .any(|item| matches!(item.action, Some(Action::Break(_))))
    );
}

#[test]
fn freeze_item_omitted_when_unsupported_on_windows() {
    let mut s = status(vec![block(false, false)]);
    s.capabilities = deepwork_core::protocol::Capabilities {
        os: "Windows".into(),
        websites: true,
        website_allowlist: true,
        website_allowlist_network: false,
        browser_policies: true,
        chromium_policies: true,
        firefox_policies: true,
        apps: true,
        app_allowlist: true,
        window_titles: true,
        encrypted_dns: false,
        https_filter: false,
        tunnels: false,
        freeze: false,
        restart_lock: true,
        hardcore: false,
        usage_limit_apps: true,
        usage_limit_websites: false,
        idle_detection: true,
        foreground_metering: true,
        foreground_context: true,
    };
    let (_, items) = compute(Some(&s), None, 0.0, None, false);
    assert!(!items.iter().any(|i| {
        i.label == "Freeze computer"
            || i.label == "Freeze computer…"
            || i.action == Some(Action::Open(Some("freeze")))
            || matches!(i.action, Some(Action::Freeze(_) | Action::SkipNextFreeze))
    }));
}

#[test]
fn freeze_item_included_when_supported_or_legacy_daemon() {
    let expected_children = [
        ("15 minutes…", Action::Freeze(15)),
        ("30 minutes…", Action::Freeze(30)),
        ("1 hour…", Action::Freeze(60)),
        ("2 hours…", Action::Freeze(120)),
        ("4 hours…", Action::Freeze(240)),
        ("Other duration…", Action::Open(Some("freeze"))),
    ];

    // Explicit Linux capabilities with freeze supported.
    let mut linux = status(vec![block(false, false)]);
    linux.capabilities = deepwork_core::protocol::Capabilities::all("Linux");
    let (_, items) = compute(Some(&linux), None, 0.0, Some(true), false);
    let sub = items.iter().find(|i| i.label == "Freeze computer").unwrap();
    assert_eq!(sub.action, None);
    let actual: Vec<(&str, Option<Action>)> = sub
        .children
        .iter()
        .map(|c| (c.label.as_str(), c.action.clone()))
        .collect();
    assert_eq!(
        actual,
        expected_children
            .iter()
            .map(|(l, a)| (*l, Some(a.clone())))
            .collect::<Vec<_>>()
    );

    // Legacy daemon leaves capabilities.os empty (even with freeze == false).
    let mut legacy = status(vec![block(false, false)]);
    legacy.capabilities = deepwork_core::protocol::Capabilities::default();
    assert!(legacy.capabilities.os.is_empty());
    assert!(!legacy.capabilities.freeze);
    let (_, items) = compute(Some(&legacy), None, 0.0, Some(true), false);
    let sub = items.iter().find(|i| i.label == "Freeze computer").unwrap();
    assert_eq!(sub.children.len(), expected_children.len());
}

#[test]
fn no_consecutive_separators_when_all_blocks_active_and_freeze_unsupported() {
    let mut s = status(vec![block(true, false)]);
    s.capabilities = make!(deepwork_core::protocol::Capabilities, os: "Windows", freeze: false);
    let (_, items) = compute(Some(&s), None, 0.0, None, false);
    assert!(
        !items.windows(2).any(|w| w[0].separator && w[1].separator),
        "{items:?}"
    );
}

#[test]
fn offline_states_emit_distinct_tooltip_menu_and_accessible_desc() {
    let cases = [
        ClientError::ServiceNotRunning,
        ClientError::PermissionDenied,
        ClientError::SpoofedService,
        ClientError::Protocol("bad json".into()),
        ClientError::Unavailable("timed out".into()),
    ];

    let mut tooltips = std::collections::BTreeSet::new();
    let mut headers = std::collections::BTreeSet::new();
    let mut descs = std::collections::BTreeSet::new();

    for err in &cases {
        let (look, items) = compute(None, Some(err), 0.0, Some(true), false);
        assert_eq!(look.icon, "offline");
        assert!(look.accessible_desc.starts_with("DeepWork — Offline"));
        assert!(
            look.accessible_desc.encode_utf16().count() < 127,
            "{err:?} {}",
            look.accessible_desc
        );
        let win_tip = format!("{} \u{2013} {}", look.title, look.tooltip);
        assert!(win_tip.encode_utf16().count() < 127, "{err:?} {win_tip}");
        let header = items.first().unwrap().label.clone();
        assert!(!items[0].enabled);
        assert!(tooltips.insert(look.tooltip));
        assert!(headers.insert(header));
        assert!(descs.insert(look.accessible_desc));
    }

    assert_eq!(tooltips.len(), cases.len());
    assert_eq!(headers.len(), cases.len());
    assert_eq!(descs.len(), cases.len());
}

#[test]
fn locked_blocks_use_ellipsis_for_duration_and_add_time_labels() {
    let mut blocks = Vec::new();
    for (idx, lock) in LockKind::ALL.into_iter().enumerate() {
        let mut idle = block(false, false);
        idle.id = format!("idle_{idx}");
        idle.config_mut().name = format!("Idle {idx}");
        idle.config_mut().lock = lock;
        blocks.push(idle);

        let mut active = block(true, lock != LockKind::None);
        active.id = format!("active_{idx}");
        active.config_mut().name = format!("Active {idx}");
        active.config_mut().lock = lock;
        blocks.push(active);
    }

    // Active block with LockKind::None but locked == true must still require confirmation.
    let mut active_locked_none = block(true, true);
    active_locked_none.id = "active_locked_none".into();
    active_locked_none.config_mut().name = "LockedNone".into();
    active_locked_none.config_mut().lock = LockKind::None;
    blocks.push(active_locked_none);

    let (_, items) = compute(Some(&status(blocks)), None, 0.0, Some(true), false);
    let start_menu = items.iter().find(|i| i.label == "Start a block").unwrap();

    for (idx, lock) in LockKind::ALL.into_iter().enumerate() {
        let idle_sub = start_menu
            .children
            .iter()
            .find(|i| i.label.starts_with(&format!("Idle {idx}")))
            .unwrap();
        let expected_idle: Vec<&str> = if lock == LockKind::None {
            vec![
                "25 minutes",
                "1 hour",
                "2 hours",
                "4 hours",
                "Other duration…",
            ]
        } else {
            vec![
                "25 minutes…",
                "1 hour…",
                "2 hours…",
                "4 hours…",
                "Other duration…",
            ]
        };
        let actual_idle: Vec<&str> = idle_sub.children.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(actual_idle, expected_idle, "idle lock {lock:?}");

        let active_sub = items
            .iter()
            .find(|i| i.label.starts_with(&format!("Active {idx} —")))
            .unwrap();
        let expected_add = if lock == LockKind::None {
            ["Add 15 minutes", "Add 1 hour"]
        } else {
            ["Add 15 minutes…", "Add 1 hour…"]
        };
        assert_eq!(
            [
                active_sub.children[0].label.as_str(),
                active_sub.children[1].label.as_str()
            ],
            expected_add,
            "{lock:?}"
        );
    }

    let locked_none_sub = items
        .iter()
        .find(|i| i.label.starts_with("LockedNone —"))
        .unwrap();
    assert_eq!(
        [
            locked_none_sub.children[0].label.as_str(),
            locked_none_sub.children[1].label.as_str()
        ],
        ["Add 15 minutes…", "Add 1 hour…"]
    );

    fn all(items: &[Item]) -> Vec<&Item> {
        items
            .iter()
            .flat_map(|i| std::iter::once(i).chain(all(&i.children)))
            .collect()
    }
    assert!(all(&items).iter().all(|i| {
        i.label.is_ascii()
            || i.label
                .chars()
                .all(|c| (c as u32) < 0x2000 || "—…".contains(c))
    }));
}

fn assert_clean_separators(items: &[Item]) {
    assert!(!items.first().is_some_and(|i| i.separator), "{items:?}");
    assert!(!items.last().is_some_and(|i| i.separator), "{items:?}");
    assert!(
        !items.windows(2).any(|w| w[0].separator && w[1].separator),
        "{items:?}"
    );
    for item in items {
        if !item.children.is_empty() {
            assert_clean_separators(&item.children);
        }
    }
}

fn assert_ascii_safe_labels(items: &[Item]) {
    for item in items {
        assert!(
            item.label.is_ascii()
                || item
                    .label
                    .chars()
                    .all(|c| (c as u32) < 0x2000 || "—…".contains(c)),
            "{}",
            item.label
        );
        assert_ascii_safe_labels(&item.children);
    }
}

#[test]
fn freeze_submenu_shows_skip_action_or_skipped_info_and_hides_when_frozen() {
    let now = 1_700_000_000.0;

    // Scheduled freeze active (not yet skipped): shows separator + skip action.
    let mut s = status(vec![block(false, false)]);
    s.capabilities = deepwork_core::protocol::Capabilities::all("Linux");
    s.settings.freeze_schedule_enabled = true;
    s.settings.freeze_schedule = vec![[1380, 1440]];
    s.freeze_skip_until = 0.0;
    let (_, items) = compute(Some(&s), None, now, Some(true), false);
    assert_clean_separators(&items);
    assert_ascii_safe_labels(&items);
    let sub = items.iter().find(|i| i.label == "Freeze computer").unwrap();
    assert!(sub.children[6].separator);
    assert_eq!(sub.children[7].label, "Skip next scheduled freeze…");
    assert_eq!(sub.children[7].action, Some(Action::SkipNextFreeze));

    // Scheduled freeze already skipped (outside window): shows disabled info item + Restore action.
    s.freeze_skip_until = now + 3600.0;
    let (_, items) = compute(Some(&s), None, now, Some(true), false);
    assert_clean_separators(&items);
    assert_ascii_safe_labels(&items);
    let sub = items.iter().find(|i| i.label == "Freeze computer").unwrap();
    assert!(sub.children[6].separator);
    assert!(!sub.children[7].enabled);
    assert_eq!(sub.children[7].action, None);
    assert!(
        sub.children[7]
            .label
            .starts_with("Next freeze skipped until ")
    );
    assert_eq!(sub.children[8].label, "Restore scheduled freeze");
    assert_eq!(sub.children[8].action, Some(Action::ResumeFreezeSchedule));
    assert!(
        !sub.children
            .iter()
            .any(|c| c.action == Some(Action::SkipNextFreeze))
    );

    // Skipped while inside the active window: Restore label includes ellipsis to indicate dialog.
    let m = deepwork_core::model::minute_of_week(now) as u32;
    if m + 60 <= deepwork_core::model::WEEK_MINUTES {
        s.settings.freeze_schedule = vec![[m.saturating_sub(10), m + 50]];
        let (_, items) = compute(Some(&s), None, now, Some(true), false);
        let sub = items.iter().find(|i| i.label == "Freeze computer").unwrap();
        assert_eq!(sub.children[8].label, "Restore scheduled freeze…");
        assert_eq!(sub.children[8].action, Some(Action::ResumeFreezeSchedule));
    }

    // Freeze schedule disabled: no skip item or extra separator.
    s.settings.freeze_schedule_enabled = false;
    s.freeze_skip_until = 0.0;
    let (_, items) = compute(Some(&s), None, now, Some(true), false);
    let sub = items.iter().find(|i| i.label == "Freeze computer").unwrap();
    assert_eq!(sub.children.len(), 6);

    // Already frozen: Freeze computer submenu is hidden altogether.
    s.settings.freeze_schedule_enabled = true;
    s.frozen_until = now + 900.0;
    let (_, items) = compute(Some(&s), None, now, Some(true), false);
    assert_clean_separators(&items);
    assert!(!items.iter().any(|i| i.label == "Freeze computer"));
}

#[test]
fn block_schedule_controls_cover_idle_active_paused_and_locked_states() {
    let now = 1_700_000_000.0;

    let make_scheduled = |id: &str, name: &str, active: bool, locked: bool| {
        let mut b = block(active, locked);
        b.id = id.into();
        b.config_mut().name = name.into();
        b.config_mut().lock = if locked {
            LockKind::Random
        } else {
            LockKind::None
        };
        b.config_mut().schedule_enabled = true;
        b.config_mut().schedule = vec![[540, 1020]];
        b
    };

    let idle_unlocked = make_scheduled("iu", "IdleUnlocked", false, false);
    let idle_locked = make_scheduled("il", "IdleLocked", false, true);
    let mut idle_paused = make_scheduled("ip", "IdlePaused", false, false);
    idle_paused.schedule_paused_until = now + 7200.0;

    let active_unlocked = make_scheduled("au", "ActiveUnlocked", true, false);
    let active_locked = make_scheduled("al", "ActiveLocked", true, true);
    let mut active_paused = make_scheduled("ap", "ActivePaused", true, false);
    active_paused.schedule_paused_until = now + 7200.0;

    let mut idle_disabled = make_scheduled("id", "IdleDisabled", false, false);
    idle_disabled.config_mut().schedule_enabled = false;

    let (_, items) = compute(
        Some(&status(vec![
            idle_unlocked,
            idle_locked,
            idle_paused,
            active_unlocked,
            active_locked,
            active_paused,
            idle_disabled,
        ])),
        None,
        now,
        Some(true),
        false,
    );
    assert_clean_separators(&items);
    assert_ascii_safe_labels(&items);

    let start_menu = items.iter().find(|i| i.label == "Start a block").unwrap();

    // Idle unlocked: no ellipsis on skip, ellipsis on pause.
    let iu = start_menu
        .children
        .iter()
        .find(|i| i.label == "IdleUnlocked")
        .unwrap();
    assert!(iu.children.iter().any(|c| {
        c.label == "Skip next scheduled window"
            && c.action == Some(Action::SkipNextSchedule("iu".into()))
    }));
    assert!(iu.children.iter().any(|c| {
        c.label == "Pause schedule…" && c.action == Some(Action::PauseSchedule("iu".into()))
    }));

    // Idle locked: ellipsis on skip and pause.
    let il = start_menu
        .children
        .iter()
        .find(|i| i.label.starts_with("IdleLocked"))
        .unwrap();
    assert!(il.children.iter().any(|c| {
        c.label == "Skip next scheduled window…"
            && c.action == Some(Action::SkipNextSchedule("il".into()))
    }));
    assert!(il.children.iter().any(|c| {
        c.label == "Pause schedule…" && c.action == Some(Action::PauseSchedule("il".into()))
    }));

    // Idle paused: info item + Resume schedule, no skip/pause.
    let ip = start_menu
        .children
        .iter()
        .find(|i| i.label == "IdlePaused")
        .unwrap();
    assert!(ip.children.iter().any(|c| {
        !c.enabled && c.action.is_none() && c.label.starts_with("Schedule paused until ")
    }));
    assert!(ip.children.iter().any(|c| {
        c.label == "Resume schedule" && c.action == Some(Action::ResumeSchedule("ip".into()))
    }));
    assert!(!ip.children.iter().any(|c| matches!(
        c.action,
        Some(Action::SkipNextSchedule(_) | Action::PauseSchedule(_))
    )));

    // Idle with disabled schedule: no schedule controls.
    let id = start_menu
        .children
        .iter()
        .find(|i| i.label == "IdleDisabled")
        .unwrap();
    assert!(!id.children.iter().any(|c| matches!(
        c.action,
        Some(Action::SkipNextSchedule(_) | Action::PauseSchedule(_) | Action::ResumeSchedule(_))
    )));

    // Active unlocked: ellipsis on skip (cooldown) and pause.
    let au = items
        .iter()
        .find(|i| i.label.starts_with("ActiveUnlocked —"))
        .unwrap();
    assert!(au.children.iter().any(|c| {
        c.label == "Skip next scheduled window…"
            && c.action == Some(Action::SkipNextSchedule("au".into()))
    }));
    assert!(au.children.iter().any(|c| {
        c.label == "Pause schedule…" && c.action == Some(Action::PauseSchedule("au".into()))
    }));

    // Active locked: ellipsis on skip (unlock) and pause.
    let al = items
        .iter()
        .find(|i| i.label.starts_with("ActiveLocked —"))
        .unwrap();
    assert!(al.children.iter().any(|c| {
        c.label == "Skip next scheduled window…"
            && c.action == Some(Action::SkipNextSchedule("al".into()))
    }));

    // Active paused: info item + Resume schedule.
    let ap = items
        .iter()
        .find(|i| i.label.starts_with("ActivePaused —"))
        .unwrap();
    assert!(ap.children.iter().any(|c| {
        !c.enabled && c.action.is_none() && c.label.starts_with("Schedule paused until ")
    }));
    assert!(ap.children.iter().any(|c| {
        c.label == "Resume schedule" && c.action == Some(Action::ResumeSchedule("ap".into()))
    }));
}

#[test]
fn mini_timer_toggle_reflects_open_state_on_linux_windows_and_offline() {
    let s = status(vec![block(true, false)]);

    // Linux (show_timer = Some(true)), mini-timer closed
    let (_, items) = compute(Some(&s), None, 0.0, Some(true), false);
    let mini = items
        .iter()
        .find(|i| i.action == Some(Action::ToggleMiniTimer))
        .unwrap();
    assert_eq!(mini.label, "Show mini-timer");
    assert_eq!(mini.toggle, Some(false));

    // Linux, mini-timer open
    let (_, items) = compute(Some(&s), None, 0.0, Some(true), true);
    let mini = items
        .iter()
        .find(|i| i.action == Some(Action::ToggleMiniTimer))
        .unwrap();
    assert_eq!(mini.toggle, Some(true));

    // Windows (show_timer = None), mini-timer open
    let (_, items) = compute(Some(&s), None, 0.0, None, true);
    assert!(items.iter().all(|i| i.action != Some(Action::ToggleTimer)));
    let mini = items
        .iter()
        .find(|i| i.action == Some(Action::ToggleMiniTimer))
        .unwrap();
    assert_eq!(mini.toggle, Some(true));

    // Offline tray also exposes the mini-timer toggle
    let (_, items) = compute(None, None, 0.0, None, true);
    let mini = items
        .iter()
        .find(|i| i.action == Some(Action::ToggleMiniTimer))
        .unwrap();
    assert_eq!(mini.toggle, Some(true));
}

#[test]
fn audio_mute_toggle_reflects_muted_state_online_and_offline() {
    let s = status(vec![block(true, false)]);

    let (_, items) = compute_with_audio(Some(&s), None, 0.0, Some(true), false, false);
    let mute = items
        .iter()
        .find(|i| i.action == Some(Action::ToggleAudioMute))
        .unwrap();
    assert_eq!(mute.label, "Mute audio");
    assert_eq!(mute.toggle, Some(false));

    let (_, items) = compute_with_audio(Some(&s), None, 0.0, None, false, true);
    let mute = items
        .iter()
        .find(|i| i.action == Some(Action::ToggleAudioMute))
        .unwrap();
    assert_eq!(mute.toggle, Some(true));

    let (_, items) = compute_with_audio(None, None, 0.0, None, false, true);
    let mute = items
        .iter()
        .find(|i| i.action == Some(Action::ToggleAudioMute))
        .unwrap();
    assert_eq!(mute.toggle, Some(true));
}

#[test]
fn locks_send_the_user_to_a_dialog() {
    for lock in LockKind::ALL {
        for (active, locked) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut block = block(active, locked);
            block.config_mut().lock = lock;
            assert_eq!(needs_confirmation(&block), locked || lock != LockKind::None);
            assert_eq!(schedule_skip_needs_dialog(&block), active || locked);
        }
    }
}

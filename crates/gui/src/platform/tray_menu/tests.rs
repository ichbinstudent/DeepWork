use super::test_util::*;
use super::*;

#[test]
fn idle_and_offline() {
    let (look, items) = compute(None, None, 0.0, Some(true));
    assert_eq!(look.icon, "offline");
    assert!(items.iter().any(|i| i.action == Some(Action::Quit)));
    let (look, items) = compute(
        Some(&status(vec![block(false, false)])),
        None,
        0.0,
        Some(true),
    );
    assert_eq!(look.icon, "idle");
    assert_eq!(look.label, "");
    assert!(items.iter().any(|i| i.label == "Start a block"));

    let (look, items) = compute(Some(&status(vec![])), None, 0.0, Some(true));
    assert_eq!(look.icon, "idle");
    assert!(
        items
            .iter()
            .any(|i| i.label == "Create a block…" && i.action == Some(Action::Open(Some("focus"))))
    );
}

#[test]
fn locked_block_shows_timer_and_unlock() {
    let (look, items) = compute(
        Some(&status(vec![block(true, true)])),
        None,
        0.0,
        Some(true),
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
    );
    assert_eq!(look.label, "");
    // Without a timer toggle the countdown is still there (for the tooltip).
    let (look, items) = compute(Some(&status(vec![block(true, true)])), None, 0.0, None);
    assert_eq!(look.label, "1h 05m");
    assert!(items.iter().all(|i| i.action != Some(Action::ToggleTimer)));
}

#[test]
fn tray_menu_labels_include_lock_text_and_stay_ascii_safe() {
    let mut unlocked_active = block(true, false);
    unlocked_active.id = "u_act".into();
    unlocked_active.config.name = "Work".into();
    unlocked_active.config.lock = LockKind::None;

    let mut locked_active = block(true, true);
    locked_active.id = "l_act".into();
    locked_active.config.name = "Social".into();
    locked_active.config.lock = LockKind::Strict;

    let mut unlocked_idle = block(false, false);
    unlocked_idle.id = "u_idle".into();
    unlocked_idle.config.name = "News".into();
    unlocked_idle.config.lock = LockKind::None;

    let mut locked_idle = block(false, false);
    locked_idle.id = "l_idle".into();
    locked_idle.config.name = "Gaming".into();
    locked_idle.config.lock = LockKind::Hardcore;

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
    let (offline, _) = compute(None, None, 0.0, Some(true));
    assert_eq!(offline.icon, "offline");
    assert!(offline.accessible_desc.starts_with("DeepWork"));
    assert!(offline.accessible_desc.contains("Offline"));

    let (idle, _) = compute(
        Some(&status(vec![block(false, false)])),
        None,
        0.0,
        Some(true),
    );
    assert_eq!(idle.icon, "idle");
    assert!(idle.accessible_desc.starts_with("DeepWork"));
    assert!(idle.accessible_desc.contains("Not blocking anything"));

    let (active, _) = compute(
        Some(&status(vec![block(true, false)])),
        None,
        0.0,
        Some(true),
    );
    assert_eq!(active.icon, "active");
    assert!(active.accessible_desc.contains("Blocking until"));
    assert!(active.accessible_desc.contains("1h 05m left"));

    let (locked, _) = compute(
        Some(&status(vec![block(true, true)])),
        None,
        0.0,
        Some(false),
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
    let (brk, _) = compute(Some(&status(vec![on_break])), None, 0.0, Some(true));
    assert_eq!(brk.icon, "break");
    assert!(brk.accessible_desc.contains("On a break until"));
    assert!(brk.accessible_desc.contains("5m left"));

    let mut frozen_status = status(vec![]);
    frozen_status.frozen_until = 1800.0;
    let (frozen, _) = compute(Some(&frozen_status), None, 0.0, Some(true));
    assert_eq!(frozen.icon, "frozen");
    assert!(frozen.accessible_desc.contains("Frozen until"));
    assert!(frozen.accessible_desc.contains("30m left"));

    let looks = [offline, idle, active, locked, brk, frozen];
    let icons: std::collections::BTreeSet<&str> = looks.iter().map(|l| l.icon).collect();
    let expected_icons: std::collections::BTreeSet<&str> = ICONS.iter().copied().collect();
    assert_eq!(icons, expected_icons);

    let descs: std::collections::BTreeSet<&str> =
        looks.iter().map(|l| l.accessible_desc.as_str()).collect();
    assert_eq!(descs.len(), ICONS.len());
    for l in &looks {
        assert!(
            l.accessible_desc.encode_utf16().count() < 127,
            "accessible_desc too long: {}",
            l.accessible_desc
        );
        let mut win_tip = format!("{} \u{2013} {}", l.title, l.tooltip);
        if !l.label.is_empty() {
            win_tip.push_str(&format!(" ({} left)", l.label));
        }
        assert!(
            win_tip.encode_utf16().count() < 127,
            "windows tip too long: {win_tip}"
        );
    }
}

#[test]
fn tray_menu_handles_cooldown_states_and_undo_grace() {
    let mut cd_idle_req = block(true, true);
    cd_idle_req.id = "cd1".into();
    cd_idle_req.config.name = "Focus".into();
    cd_idle_req.config.lock = LockKind::Cooldown;

    let mut cd_pending = block(true, true);
    cd_pending.id = "cd2".into();
    cd_pending.config.name = "Pending".into();
    cd_pending.config.lock = LockKind::Cooldown;
    cd_pending.cooldown_unlock_at = 600.0;

    let mut cd_claim = block(true, true);
    cd_claim.id = "cd3".into();
    cd_claim.config.name = "Ready".into();
    cd_claim.config.lock = LockKind::Cooldown;
    cd_claim.cooldown_claim_until = 200.0;

    let mut grace = block(true, false);
    grace.id = "g1".into();
    grace.config.name = "StrictGrace".into();
    grace.config.lock = LockKind::Strict;
    grace.undo_grace_until = 50.0;

    let (_, items) = compute(
        Some(&status(vec![cd_idle_req, cd_pending, cd_claim, grace])),
        None,
        0.0,
        Some(true),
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
    let (look, items) = compute(Some(&status(vec![session_unlocked])), None, 0.0, Some(true));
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
    b.config.allowance_minutes = 10;
    b.allowance_left = 300.0;
    b.break_cooldown_until = 180.0;
    let (_, items) = compute(Some(&status(vec![b])), None, 0.0, Some(true));
    let sub = items
        .iter()
        .find(|item| !item.children.is_empty())
        .expect("active block submenu");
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
    };
    let (_, items) = compute(Some(&s), None, 0.0, None);
    assert!(
        !items.iter().any(
            |i| i.label == "Freeze computer…" || i.action == Some(Action::Open(Some("freeze")))
        )
    );
}

#[test]
fn freeze_item_included_when_supported_or_legacy_daemon() {
    // Explicit Linux capabilities with freeze supported.
    let mut linux = status(vec![block(false, false)]);
    linux.capabilities = deepwork_core::protocol::Capabilities::all("Linux");
    let (_, items) = compute(Some(&linux), None, 0.0, Some(true));
    assert!(
        items.iter().any(
            |i| i.label == "Freeze computer…" && i.action == Some(Action::Open(Some("freeze")))
        )
    );

    // Legacy daemon leaves capabilities.os empty (even with freeze == false).
    let mut legacy = status(vec![block(false, false)]);
    legacy.capabilities = deepwork_core::protocol::Capabilities::default();
    assert!(legacy.capabilities.os.is_empty());
    assert!(!legacy.capabilities.freeze);
    let (_, items) = compute(Some(&legacy), None, 0.0, Some(true));
    assert!(
        items.iter().any(
            |i| i.label == "Freeze computer…" && i.action == Some(Action::Open(Some("freeze")))
        )
    );
}

#[test]
fn no_consecutive_separators_when_all_blocks_active_and_freeze_unsupported() {
    let mut s = status(vec![block(true, false)]);
    s.capabilities = deepwork_core::protocol::Capabilities {
        os: "Windows".into(),
        freeze: false,
        ..Default::default()
    };
    let (_, items) = compute(Some(&s), None, 0.0, None);
    assert!(
        !items.windows(2).any(|w| w[0].separator && w[1].separator),
        "found consecutive separators in {items:?}"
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
        let (look, items) = compute(None, Some(err), 0.0, Some(true));
        assert_eq!(look.icon, "offline");
        assert!(look.accessible_desc.starts_with("DeepWork — Offline"));
        assert!(
            look.accessible_desc.encode_utf16().count() < 127,
            "accessible_desc too long for {err:?}: {}",
            look.accessible_desc
        );
        let win_tip = format!("{} \u{2013} {}", look.title, look.tooltip);
        assert!(
            win_tip.encode_utf16().count() < 127,
            "windows tip too long for {err:?}: {win_tip}"
        );
        let header = items
            .first()
            .expect("offline header info item")
            .label
            .clone();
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
        idle.config.name = format!("Idle {idx}");
        idle.config.lock = lock;
        blocks.push(idle);

        let mut active = block(true, lock != LockKind::None);
        active.id = format!("active_{idx}");
        active.config.name = format!("Active {idx}");
        active.config.lock = lock;
        blocks.push(active);
    }

    // Active block with LockKind::None but locked == true must still require confirmation.
    let mut active_locked_none = block(true, true);
    active_locked_none.id = "active_locked_none".into();
    active_locked_none.config.name = "LockedNone".into();
    active_locked_none.config.lock = LockKind::None;
    blocks.push(active_locked_none);

    let (_, items) = compute(Some(&status(blocks)), None, 0.0, Some(true));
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
                active_sub.children[1].label.as_str(),
            ],
            expected_add,
            "active lock {lock:?}"
        );
    }

    let locked_none_sub = items
        .iter()
        .find(|i| i.label.starts_with("LockedNone —"))
        .unwrap();
    assert_eq!(
        [
            locked_none_sub.children[0].label.as_str(),
            locked_none_sub.children[1].label.as_str(),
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

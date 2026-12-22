use super::*;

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
            pomodoro: None,
        },
        T,
    );
    assert_eq!(invalid.error_code, Some(ErrorCode::InvalidInput));

    let started = d.handle(
        Request::StartBlock {
            id: id.clone(),
            minutes: 10,
            pomodoro: None,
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
                minutes: 10,
                pomodoro: None,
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
                minutes: 30,
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
fn state_recovery_is_exposed_in_status_and_cleared_by_dismiss_request() {
    use deepwork_core::protocol::{StateRecoveryOutcome, StateRecoveryStatus};

    let mut d = Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
        T,
    );
    // Clean daemon omits state_recovery from wire Status JSON.
    let clean_wire = d.handle_to_wire(
        Request::Status {
            known_config_version: None,
        },
        T,
    );
    let clean_text = String::from_utf8(clean_wire).unwrap();
    assert!(!clean_text.contains("state_recovery"));
    assert!(d.status(T).state_recovery.is_none());

    // Setting startup recovery exposes it on both full and slim status responses.
    let notice = StateRecoveryStatus {
        outcome: StateRecoveryOutcome::RestoredFromBackup,
        reason: "Saved state could not be read, so DeepWork restored the previous backup.".into(),
        corrupt_path: Some("/var/lib/deepwork/state.json.corrupt".into()),
    };
    d.state_recovery = Some(notice.clone());

    let full_wire = d.handle_to_wire(
        Request::Status {
            known_config_version: None,
        },
        T,
    );
    let full_resp: Response<Status> = serde_json::from_slice(&full_wire).unwrap();
    assert!(full_resp.ok);
    assert_eq!(full_resp.data.state_recovery.as_ref(), Some(&notice));

    let slim_wire = d.handle_to_wire(
        Request::Status {
            known_config_version: Some(d.config_version),
        },
        T,
    );
    let slim_resp: Response<Status> = serde_json::from_slice(&slim_wire).unwrap();
    assert!(slim_resp.ok);
    assert_eq!(slim_resp.data.state_recovery.as_ref(), Some(&notice));

    // Dismissing clears the active notice without dirtying persisted files.
    d.config_dirty = false;
    d.runtime_dirty = false;
    let dismiss = d.handle(Request::DismissStateRecovery, T);
    assert!(dismiss.ok);
    assert!(!d.config_dirty);
    assert!(!d.runtime_dirty);
    assert!(d.status(T).state_recovery.is_none());

    let after_wire = d.handle_to_wire(
        Request::Status {
            known_config_version: None,
        },
        T,
    );
    let after_text = String::from_utf8(after_wire).unwrap();
    assert!(!after_text.contains("state_recovery"));
}

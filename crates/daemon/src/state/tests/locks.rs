use deepwork_core::model::{BlockRuntime, COOLDOWN_CLAIM_MAX_EXTENSIONS};

use super::*;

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
            pomodoro: None,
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
            pomodoro: None,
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
            pomodoro: None,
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
            pomodoro: None,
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
fn restart_lock_persists_across_same_boot_restart_and_unlocks_on_new_boot() {
    let mut caps = Capabilities::all("Windows");
    caps.restart_lock = true;
    let mut d = Daemon::new(Persisted::default(), "win-boot-42".into(), caps.clone());
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                lock: LockKind::Restart,
                ..sites()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let id = r.data.as_str().unwrap().to_string();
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
    assert_eq!(d.p.blocks[0].rt.lock_boot_id, "win-boot-42");

    // Simulate daemon/service restart on the SAME Windows boot: lock must hold.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut same_boot = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "win-boot-42".into(),
        caps.clone(),
    );
    same_boot.tick(T + 30.0, 1.0, 1.0);
    assert!(
        !same_boot
            .handle(Request::StopBlock { id: id.clone() }, T + 31.0)
            .ok
    );

    // Simulate full Windows reboot (new BootId): lock must lift automatically.
    let json2 = serde_json::to_string(&same_boot.p).unwrap();
    let mut next_boot = Daemon::new(
        serde_json::from_str(&json2).unwrap(),
        "win-boot-43".into(),
        caps,
    );
    next_boot.tick(T + 120.0, 1.0, 1.0);
    assert!(next_boot.handle(Request::StopBlock { id }, T + 121.0).ok);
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
        pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
fn daemon_unlock_grace_matches_core_unlock_scope() {
    assert_eq!(SESSION_UNLOCK_GRACE, UnlockScope::Session.grace_seconds());
    assert_eq!(UNLOCK_GRACE, UnlockScope::Settings.grace_seconds());
    assert_eq!(SESSION_UNLOCK_GRACE, 5.0 * 60.0);
    assert_eq!(UNLOCK_GRACE, 15.0 * 60.0);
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
                pomodoro: None,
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
fn cooldown_ready_emits_once_and_cooldown_expired_resets_unlock_at() {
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
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);

    let req_t = T + 10.0;
    let unlock_at = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, req_t)
        .data
        .as_f64()
        .unwrap();
    assert_eq!(unlock_at, req_t + 5.0 * 60.0);

    // Before the cooldown finishes, no cooldown events are emitted.
    d.tick(unlock_at - 1.0, 1.0, 1.0);
    assert!(
        !d.events
            .iter()
            .any(|e| e.kind == "cooldown_ready" || e.kind == "cooldown_expired")
    );

    // Entering the claim window emits exactly one `cooldown_ready` across repeated ticks.
    d.tick(unlock_at, 1.0, 1.0);
    d.tick(unlock_at + 10.0, 10.0, 10.0);
    d.tick(unlock_at + 60.0, 50.0, 50.0);
    let ready: Vec<&Event> = d
        .events
        .iter()
        .filter(|e| e.kind == "cooldown_ready")
        .collect();
    assert_eq!(ready.len(), 1);
    assert!(ready[0].title.contains("ready to unlock"));
    assert!(ready[0].body.contains("claim window"));
    assert!(d.announced_cooldowns.contains_key(&id));

    // Missing the 5-minute claim window emits one `cooldown_expired` and resets `cooldown_unlock_at`.
    let expired_t = unlock_at + COOLDOWN_CLAIM_WINDOW;
    d.tick(expired_t, 1.0, 1.0);
    d.tick(expired_t + 10.0, 10.0, 10.0);
    let expired: Vec<&Event> = d
        .events
        .iter()
        .filter(|e| e.kind == "cooldown_expired")
        .collect();
    assert_eq!(expired.len(), 1);
    assert!(expired[0].title.contains("expired"));
    assert!(expired[0].body.contains("stayed locked"));
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert!(!d.announced_cooldowns.contains_key(&id));
    assert!(d.status(expired_t + 10.0).blocks[0].session_locked);

    // Requesting a fresh cooldown emits a new `cooldown_ready` when its window opens.
    let second_req = expired_t + 20.0;
    let second_unlock_at = d
        .handle(
            Request::RequestCooldownUnlock { id: id.clone() },
            second_req,
        )
        .data
        .as_f64()
        .unwrap();
    d.tick(second_unlock_at, 1.0, 1.0);
    let ready_count = d
        .events
        .iter()
        .filter(|e| e.kind == "cooldown_ready")
        .count();
    assert_eq!(ready_count, 2);
}

#[test]
fn cooldown_expired_not_emitted_on_cancel_unlock_or_natural_block_end() {
    // 1. Cancel cooldown during claim window -> no cooldown_expired.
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
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    let unlock_at = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 1.0)
        .data
        .as_f64()
        .unwrap();
    d.tick(unlock_at, 1.0, 1.0);
    assert!(d.announced_cooldowns.contains_key(&id));
    assert!(
        d.handle(
            Request::CancelCooldownUnlock { id: id.clone() },
            unlock_at + 5.0,
        )
        .ok
    );
    assert!(!d.announced_cooldowns.contains_key(&id));
    d.tick(unlock_at + COOLDOWN_CLAIM_WINDOW + 10.0, 1.0, 1.0);
    assert!(!d.events.iter().any(|e| e.kind == "cooldown_expired"));

    // 2. Confirm unlock during claim window -> no cooldown_expired.
    let req2 = unlock_at + COOLDOWN_CLAIM_WINDOW + 20.0;
    let unlock_at2 = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, req2)
        .data
        .as_f64()
        .unwrap();
    d.tick(unlock_at2, 1.0, 1.0);
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            unlock_at2 + 5.0,
        )
        .ok
    );
    assert!(!d.announced_cooldowns.contains_key(&id));
    d.tick(unlock_at2 + COOLDOWN_CLAIM_WINDOW + 10.0, 1.0, 1.0);
    assert!(!d.events.iter().any(|e| e.kind == "cooldown_expired"));

    // 3. Block session ends naturally while claim window is open -> no cooldown_expired.
    let (mut d2, id2) = daemon_with(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 5,
            ..sites()
        },
        None,
    );
    assert!(
        d2.handle(
            Request::StartBlock {
                id: id2.clone(),
                minutes: 7,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d2.tick(T, 1.0, 1.0);
    let unlock_at3 = d2
        .handle(Request::RequestCooldownUnlock { id: id2.clone() }, T + 1.0)
        .data
        .as_f64()
        .unwrap();
    d2.tick(unlock_at3, 1.0, 1.0);
    assert_eq!(
        d2.events
            .iter()
            .filter(|e| e.kind == "cooldown_ready")
            .count(),
        1
    );
    // Session ends at T + 420.0 (before claim window ends at T + 601.0).
    d2.tick(T + 425.0, 1.0, 1.0);
    assert_eq!(d2.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert!(!d2.announced_cooldowns.contains_key(&id2));
    assert!(!d2.events.iter().any(|e| e.kind == "cooldown_expired"));
}

#[test]
fn cooldown_ready_is_not_duplicated_across_clock_jump() {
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
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    let unlock_at = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 1.0)
        .data
        .as_f64()
        .unwrap();
    d.tick(unlock_at, 1.0, 1.0);
    assert_eq!(
        d.events
            .iter()
            .filter(|e| e.kind == "cooldown_ready")
            .count(),
        1
    );

    // Jump wall clock forward by 60 seconds while monotonic only advances 1 second.
    d.tick(unlock_at + 60.0, 60.0, 1.0);
    assert_eq!(
        d.events
            .iter()
            .filter(|e| e.kind == "cooldown_ready")
            .count(),
        1
    );
}

#[test]
fn extend_cooldown_unlock_extends_claim_window_repeatedly_without_duplicate_events() {
    use deepwork_core::model::{COOLDOWN_CLAIM_MAX_EXTENSIONS, COOLDOWN_CLAIM_MAX_LIFETIME};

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
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);

    let req_t = T + 10.0;
    let unlock_at = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, req_t)
        .data
        .as_f64()
        .unwrap();
    assert_eq!(unlock_at, req_t + 5.0 * 60.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, unlock_at);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 0);

    // Enter the claim window: emits exactly one cooldown_ready event.
    d.tick(unlock_at, 1.0, 1.0);
    assert_eq!(
        d.events
            .iter()
            .filter(|e| e.kind == "cooldown_ready")
            .count(),
        1
    );

    // Extend up to COOLDOWN_CLAIM_MAX_EXTENSIONS (10) consecutive times without
    // duplicating cooldown_ready or unlocking the block automatically.
    let mut now = unlock_at;
    for i in 1..=COOLDOWN_CLAIM_MAX_EXTENSIONS {
        now += 240.0;
        d.runtime_dirty = false;
        let resp = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, now);
        assert!(resp.ok, "extension {i} failed at {now}: {:?}", resp.error);
        assert!(d.runtime_dirty);
        assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, now);
        assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, unlock_at);
        assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, i);
        assert_eq!(d.announced_cooldowns.get(&id), Some(&(now.round() as i64)));

        let st = d.status(now);
        assert!(st.blocks[0].session_locked);
        assert_eq!(
            st.blocks[0].cooldown_claim_until,
            now + COOLDOWN_CLAIM_WINDOW
        );
        assert_eq!(
            st.blocks[0].cooldown_can_extend,
            i < COOLDOWN_CLAIM_MAX_EXTENSIONS
        );

        // Ticking after extension must not emit a duplicate cooldown_ready event.
        d.tick(now + 1.0, 1.0, 1.0);
        assert_eq!(
            d.events
                .iter()
                .filter(|e| e.kind == "cooldown_ready")
                .count(),
            1
        );
    }

    // The 11th extension is rejected with Locked without modifying or clearing
    // the active claim window from the 10th extension.
    let eleventh_at = now + 10.0;
    d.runtime_dirty = false;
    let eleventh = d.handle(
        Request::ExtendCooldownUnlock { id: id.clone() },
        eleventh_at,
    );
    assert!(!eleventh.ok);
    assert_eq!(eleventh.error_code, Some(ErrorCode::Locked));
    assert!(!d.runtime_dirty);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, now);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, unlock_at);
    assert_eq!(
        d.p.blocks[0].rt.cooldown_unlock_extensions,
        COOLDOWN_CLAIM_MAX_EXTENSIONS
    );
    let st_eleventh = d.status(eleventh_at);
    assert_eq!(
        st_eleventh.blocks[0].cooldown_claim_until,
        now + COOLDOWN_CLAIM_WINDOW
    );
    assert!(!st_eleventh.blocks[0].cooldown_can_extend);

    // Explicit unlock still succeeds within the 10th extension's claim window
    // and clears all cooldown unlock tracking metadata.
    let claim_t = now + COOLDOWN_CLAIM_WINDOW - 5.0;
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            claim_t,
        )
        .ok
    );
    assert!(!d.status(claim_t).blocks[0].session_locked);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 0);

    // Restart the block and verify the lifetime cap also blocks extensions even
    // when cooldown_unlock_extensions is below COOLDOWN_CLAIM_MAX_EXTENSIONS.
    let t2 = claim_t + 10.0;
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
    let ready2 = t2 + 5.0 * 60.0;
    d.p.blocks[0].rt.cooldown_unlock_at = ready2 + COOLDOWN_CLAIM_MAX_LIFETIME - 10.0;
    d.p.blocks[0].rt.cooldown_unlock_first_ready_at = ready2;
    d.p.blocks[0].rt.cooldown_unlock_extensions = 2;
    let at_lifetime_cap = ready2 + COOLDOWN_CLAIM_MAX_LIFETIME;
    let capped = d.handle(
        Request::ExtendCooldownUnlock { id: id.clone() },
        at_lifetime_cap,
    );
    assert!(!capped.ok);
    assert_eq!(capped.error_code, Some(ErrorCode::Locked));
    assert_eq!(
        d.p.blocks[0].rt.cooldown_unlock_at,
        ready2 + COOLDOWN_CLAIM_MAX_LIFETIME - 10.0
    );
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: String::new(),
                scope: UnlockScope::Session,
            },
            at_lifetime_cap + 5.0,
        )
        .ok
    );

    // Legacy runtime state (cooldown_unlock_first_ready_at == 0.0) falls back to
    // cooldown_unlock_at and still enforces the 10-extension cap.
    let t3 = at_lifetime_cap + 20.0;
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 120,
                pomodoro: None,
            },
            t3,
        )
        .ok
    );
    let legacy_ready = t3 + 10.0;
    d.p.blocks[0].rt.cooldown_unlock_at = legacy_ready;
    d.p.blocks[0].rt.cooldown_unlock_first_ready_at = 0.0;
    d.p.blocks[0].rt.cooldown_unlock_extensions = 0;
    let mut legacy_now = legacy_ready;
    for i in 1..=COOLDOWN_CLAIM_MAX_EXTENSIONS {
        legacy_now += 10.0;
        let resp = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, legacy_now);
        assert!(resp.ok, "legacy extension {i} failed: {:?}", resp.error);
        assert_eq!(
            d.p.blocks[0].rt.cooldown_unlock_first_ready_at,
            legacy_ready
        );
        assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, i);
    }
    let legacy_eleventh = d.handle(Request::ExtendCooldownUnlock { id }, legacy_now + 10.0);
    assert!(!legacy_eleventh.ok);
    assert_eq!(legacy_eleventh.error_code, Some(ErrorCode::Locked));
}

#[test]
fn extend_cooldown_unlock_rejects_early_expired_non_cooldown_and_frozen() {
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
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);

    // 1. Before any cooldown is requested -> ErrorCode::Locked.
    let before_req = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, T + 5.0);
    assert!(!before_req.ok);
    assert_eq!(before_req.error_code, Some(ErrorCode::Locked));

    // 2. While cooldown is still counting down -> ErrorCode::Locked.
    let req_t = T + 10.0;
    let unlock_at = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, req_t)
        .data
        .as_f64()
        .unwrap();
    let during_count = d.handle(
        Request::ExtendCooldownUnlock { id: id.clone() },
        unlock_at - 10.0,
    );
    assert!(!during_count.ok);
    assert_eq!(during_count.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, unlock_at);

    // 3. After the claim window expires -> ErrorCode::Locked and resets runtime state.
    d.tick(unlock_at, 1.0, 1.0);
    assert!(d.announced_cooldowns.contains_key(&id));
    let expired_t = unlock_at + COOLDOWN_CLAIM_WINDOW;
    let after_exp = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, expired_t);
    assert!(!after_exp.ok);
    assert_eq!(after_exp.error_code, Some(ErrorCode::Locked));
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert!(!d.announced_cooldowns.contains_key(&id));

    // 4. Non-Cooldown lock kinds -> ErrorCode::Locked.
    for kind in [LockKind::None, LockKind::Strict, LockKind::Random] {
        let (mut d2, id2) = daemon_with(
            BlockConfig {
                lock: kind,
                ..sites()
            },
            None,
        );
        let resp = d2.handle(Request::ExtendCooldownUnlock { id: id2 }, T + 1.0);
        assert!(!resp.ok);
        assert_eq!(resp.error_code, Some(ErrorCode::Locked));
    }

    // 5. During an active freeze -> ErrorCode::Locked.
    let req2 = expired_t + 10.0;
    let unlock_at2 = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, req2)
        .data
        .as_f64()
        .unwrap();
    d.tick(unlock_at2, 1.0, 1.0);
    assert!(
        d.handle(Request::Freeze { minutes: 5 }, unlock_at2 + 5.0)
            .ok
    );
    let frozen_resp = d.handle(
        Request::ExtendCooldownUnlock { id: id.clone() },
        unlock_at2 + 10.0,
    );
    assert!(!frozen_resp.ok);
    assert_eq!(frozen_resp.error_code, Some(ErrorCode::Locked));
}

#[test]
fn check_challenge_rate_limit_enforces_interval_cap_and_window_pruning() {
    use crate::state::locks::{CHALLENGE_RATE_WINDOW, check_challenge_rate_limit};

    let mut recent = VecDeque::new();

    // First request is always allowed and recorded.
    assert!(check_challenge_rate_limit(&mut recent, false, T).is_ok());
    assert_eq!(recent.len(), 1);

    // Rapid follow-up with an active delivered challenge is rejected without recording.
    let rapid = check_challenge_rate_limit(&mut recent, true, T + 1.0)
        .expect_err("expected min-interval rate limit");
    assert!(
        rapid.message.contains("Please wait"),
        "unexpected rapid error: {}",
        rapid.message
    );
    assert_eq!(recent.len(), 1);

    // Rapid follow-up without an active delivered challenge bypasses min-interval gating.
    assert!(check_challenge_rate_limit(&mut recent, false, T + 1.0).is_ok());
    assert_eq!(recent.len(), 2);

    // Fill up to MAX_CHALLENGE_REQUESTS within the sliding window.
    let mut now = T + CHALLENGE_MIN_INTERVAL + 1.0;
    while recent.len() < MAX_CHALLENGE_REQUESTS {
        assert!(check_challenge_rate_limit(&mut recent, true, now).is_ok());
        now += CHALLENGE_MIN_INTERVAL + 1.0;
    }

    // Next request inside the window hits the per-window cap without recording.
    let capped = check_challenge_rate_limit(&mut recent, true, now)
        .expect_err("expected per-window cap rate limit");
    assert!(
        capped.message.contains("Too many challenge requests"),
        "unexpected cap error: {}",
        capped.message
    );
    assert_eq!(recent.len(), MAX_CHALLENGE_REQUESTS);

    // Once the earliest timestamp falls out of CHALLENGE_RATE_WINDOW, it is pruned and a new request succeeds.
    let after_window = T + CHALLENGE_RATE_WINDOW;
    assert!(check_challenge_rate_limit(&mut recent, true, after_window).is_ok());
    assert!(
        recent.front().is_some_and(|&ts| ts > T),
        "expected expired timestamps to be pruned: {recent:?}"
    );
    assert_eq!(recent.back().copied(), Some(after_window));
}

#[test]
fn strict_challenge_refusal_preserves_branch_priority() {
    use crate::state::locks::{ChallengeContext, strict_challenge_refusal};

    let commit_ts = T + 300.0;
    let formatted_commit = format_time(commit_ts);
    let until = format_time(T + 3600.0);

    // 1. protected_only takes precedence over metering_only and commitment_start.
    let protected = strict_challenge_refusal(&ChallengeContext {
        locked_for_scope: true,
        lock: LockKind::Strict,
        random_len: 1,
        protected_only: true,
        metering_only: true,
        commitment_start: Some(commit_ts),
        until: until.clone(),
    });
    assert_eq!(protected.code, ErrorCode::Locked);
    assert_eq!(
        protected.message,
        format!("This block is strict. Its settings stay protected until {until}.")
    );

    // 2. metering_only takes precedence over commitment_start.
    let metering = strict_challenge_refusal(&ChallengeContext {
        locked_for_scope: true,
        lock: LockKind::Hardcore,
        random_len: 1,
        protected_only: false,
        metering_only: true,
        commitment_start: Some(commit_ts),
        until: until.clone(),
    });
    assert_eq!(metering.code, ErrorCode::Locked);
    assert_eq!(
        metering.message,
        "This block is strict. Its settings stay locked until midnight while today's daily usage limit is active."
    );

    // 3. commitment_start takes precedence over the generic strict fallback.
    let committed = strict_challenge_refusal(&ChallengeContext {
        locked_for_scope: true,
        lock: LockKind::Strict,
        random_len: 1,
        protected_only: false,
        metering_only: false,
        commitment_start: Some(commit_ts),
        until: until.clone(),
    });
    assert_eq!(committed.code, ErrorCode::Locked);
    assert_eq!(
        committed.message,
        format!(
            "This block is strict and starts soon (at {formatted_commit}). It can't be skipped, paused, or weakened once committed."
        )
    );

    // 4. Fallback message when none of the special flags are set.
    let fallback = strict_challenge_refusal(&ChallengeContext {
        locked_for_scope: true,
        lock: LockKind::Hardcore,
        random_len: 1,
        protected_only: false,
        metering_only: false,
        commitment_start: None,
        until,
    });
    assert_eq!(fallback.code, ErrorCode::Locked);
    assert_eq!(
        fallback.message,
        "This block is strict. It ends when the time is up."
    );
}

#[test]
fn extend_cooldown_unlock_enforces_max_lifetime_bound() {
    use deepwork_core::model::COOLDOWN_CLAIM_MAX_LIFETIME;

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
                minutes: 180,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let unlock_at = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 10.0)
        .data
        .as_f64()
        .unwrap();

    // Simulate an active claim window whose initial ready timestamp has reached
    // COOLDOWN_CLAIM_MAX_LIFETIME even with fewer than 10 extensions recorded.
    let at_cap = unlock_at + COOLDOWN_CLAIM_MAX_LIFETIME;
    d.p.blocks[0].rt.cooldown_unlock_at = at_cap - 30.0;
    d.p.blocks[0].rt.cooldown_unlock_first_ready_at = unlock_at;
    d.p.blocks[0].rt.cooldown_unlock_extensions = 2;

    assert!(d.status(at_cap - 1.0).blocks[0].cooldown_can_extend);
    assert!(!d.status(at_cap).blocks[0].cooldown_can_extend);

    let resp = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, at_cap);
    assert!(!resp.ok);
    assert_eq!(resp.error_code, Some(ErrorCode::Locked));

    // Confirming unlock still succeeds within the remaining claim window.
    assert!(
        d.handle(
            Request::Unlock {
                id,
                response: String::new(),
                scope: UnlockScope::Session,
            },
            at_cap + 1.0,
        )
        .ok
    );
}

#[test]
fn freeze_clears_armed_cooldown_unlocks_on_manual_and_scheduled_freeze() {
    use deepwork_core::model::WEEK_MINUTES;

    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 5,
            ..sites()
        },
        None,
    );
    d.caps.freeze = true;
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 180,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // Arm a cooldown unlock, enter its claim window, and extend once.
    let unlock_at = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 10.0)
        .data
        .as_f64()
        .unwrap();
    d.tick(unlock_at, 1.0, 1.0);
    assert!(d.announced_cooldowns.contains_key(&id));
    assert!(
        d.handle(
            Request::ExtendCooldownUnlock { id: id.clone() },
            unlock_at + 60.0
        )
        .ok
    );
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 1);

    // Manual 2-minute freeze clears cooldown unlock state and announced_cooldowns immediately.
    let freeze_at = unlock_at + 70.0;
    assert!(d.handle(Request::Freeze { minutes: 2 }, freeze_at).ok);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 0);
    assert!(!d.announced_cooldowns.contains_key(&id));

    // After the 2-minute freeze ends, the old 5-minute claim window must NOT survive.
    let after_manual = freeze_at + 125.0;
    let unlock_after = d.handle(
        Request::Unlock {
            id: id.clone(),
            response: String::new(),
            scope: UnlockScope::Session,
        },
        after_manual,
    );
    assert!(!unlock_after.ok);
    assert_eq!(unlock_after.error_code, Some(ErrorCode::Locked));

    // Schedule a 3-minute freeze starting 7 minutes after `after_manual` so a freshly
    // armed 5-minute cooldown enters its claim window before the scheduled freeze starts.
    let sched_start = after_manual + 7.0 * 60.0;
    let m_start = deepwork_core::model::minute_of_week(sched_start) as u32;
    let mut settings = d.p.settings.clone();
    settings.freeze_schedule = vec![[m_start, (m_start + 3) % WEEK_MINUTES]];
    settings.freeze_schedule_enabled = true;
    assert!(
        d.handle(Request::SetSettings { settings }, after_manual + 1.0)
            .ok
    );

    let unlock_at2 = d
        .handle(
            Request::RequestCooldownUnlock { id: id.clone() },
            after_manual + 10.0,
        )
        .data
        .as_f64()
        .unwrap();
    d.tick(unlock_at2 + 10.0, 1.0, 1.0);
    assert!(d.announced_cooldowns.contains_key(&id));
    assert!(d.p.blocks[0].rt.cooldown_unlock_at > 0.0);

    // Tick during the scheduled freeze: cooldown unlock state and announcements are cleared.
    let in_sched = sched_start + 30.0;
    d.tick(in_sched, 1.0, 1.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 0);
    assert!(!d.announced_cooldowns.contains_key(&id));

    // After the 3-minute scheduled freeze ends, unlock requires a fresh cooldown.
    let after_sched = sched_start + 4.0 * 60.0;
    let unlock_after_sched = d.handle(
        Request::Unlock {
            id,
            response: String::new(),
            scope: UnlockScope::Session,
        },
        after_sched,
    );
    assert!(!unlock_after_sched.ok);
    assert_eq!(unlock_after_sched.error_code, Some(ErrorCode::Locked));
}

#[test]
fn clock_jump_shifts_cooldown_first_ready_at_and_preserves_extension_cap() {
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
                minutes: 240,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);

    let unlock_at = d
        .handle(Request::RequestCooldownUnlock { id: id.clone() }, T + 10.0)
        .data
        .as_f64()
        .unwrap();
    let first_ext = unlock_at + 60.0;
    assert!(
        d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, first_ext)
            .ok
    );
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, unlock_at);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 1);

    // Forward wall-clock jump of +2 hours while 1 monotonic second passes.
    let fwd_skew = 7200.0;
    let after_fwd = first_ext + 1.0 + fwd_skew;
    d.tick(after_fwd, fwd_skew + 1.0, 1.0);
    assert!((d.p.blocks[0].rt.cooldown_unlock_at - (first_ext + fwd_skew)).abs() < 1e-6);
    assert!(
        (d.p.blocks[0].rt.cooldown_unlock_first_ready_at - (unlock_at + fwd_skew)).abs() < 1e-6
    );
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 1);

    // Backward wall-clock jump of -1 hour while 1 monotonic second passes.
    let bwd_skew = -3600.0;
    let after_bwd = after_fwd + 1.0 + bwd_skew;
    d.tick(after_bwd, bwd_skew + 1.0, 1.0);
    assert!((d.p.blocks[0].rt.cooldown_unlock_at - (first_ext + fwd_skew + bwd_skew)).abs() < 1e-6);
    assert!(
        (d.p.blocks[0].rt.cooldown_unlock_first_ready_at - (unlock_at + fwd_skew + bwd_skew)).abs()
            < 1e-6
    );
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 1);

    // Remaining 9 extensions succeed, and the 11th is refused with Locked.
    let mut now = after_bwd;
    for i in 1..COOLDOWN_CLAIM_MAX_EXTENSIONS {
        now += 120.0;
        let ext = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, now);
        assert!(
            ext.ok,
            "extension {i} after clock jumps should succeed: {:?}",
            ext.error
        );
    }
    let eleventh = d.handle(Request::ExtendCooldownUnlock { id }, now + 10.0);
    assert!(!eleventh.ok);
    assert_eq!(eleventh.error_code, Some(ErrorCode::Locked));
}

#[test]
fn legacy_runtime_cooldown_unlock_reloads_and_enforces_extension_cap() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 5,
            ..sites()
        },
        None,
    );
    let ready_at = T + 300.0;
    let legacy_rt: BlockRuntime = serde_json::from_str(&format!(
        r#"{{
            "session_start": {T},
            "session_until": {},
            "cooldown_unlock_at": {ready_at}
        }}"#,
        T + 14400.0
    ))
    .unwrap();
    assert_eq!(legacy_rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(legacy_rt.cooldown_unlock_extensions, 0);
    d.p.blocks[0].rt = legacy_rt;

    assert!(d.status(ready_at + 10.0).blocks[0].cooldown_can_extend);

    let mut now = ready_at;
    for i in 0..COOLDOWN_CLAIM_MAX_EXTENSIONS {
        now += 120.0;
        let ext = d.handle(Request::ExtendCooldownUnlock { id: id.clone() }, now);
        assert!(
            ext.ok,
            "legacy extension {i} should succeed: {:?}",
            ext.error
        );
        // First extension must materialize cooldown_unlock_first_ready_at from the legacy unlock_at.
        assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, ready_at);
    }
    let eleventh = d.handle(Request::ExtendCooldownUnlock { id }, now + 10.0);
    assert!(!eleventh.ok);
    assert_eq!(eleventh.error_code, Some(ErrorCode::Locked));
}

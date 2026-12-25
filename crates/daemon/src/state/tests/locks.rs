use deepwork_core::model::{BlockRuntime, COOLDOWN_CLAIM_MAX_EXTENSIONS};

use super::*;

#[test]
fn random_lock_flow() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 10));
    d.handle(Request::start(&id, 60), T);
    d.step(T);
    d.refuse(Request::stop(&id), T + 5.0, ());
    assert!(!d.handle(Request::delete(&id), T + 5.0).ok);
    // weakening edit refused, strengthening accepted
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites.clear();
    assert!(!d.handle(Request::update(&id, cfg), T + 5.0).ok);
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites.push("youtube.com".into());
    d.ok(Request::update(&id, cfg), T + 5.0);

    let text = d.id(Request::challenge(&id, UnlockScope::Session), T + 6.0);
    assert_eq!(text.len(), deepwork_core::model::MIN_RANDOM_LENGTH as usize);
    // Wrong answer is rejected and rotates the challenge.
    assert!(
        !d.handle(
            Request::unlock(&id, text[1..].to_string(), UnlockScope::Session),
            T + 12.0
        )
        .ok
    );
    let rotated = d.id(Request::challenge(&id, UnlockScope::Session), T + 12.5);
    assert_ne!(rotated, text);
    d.ok(
        Request::unlock(&id, rotated, UnlockScope::Session),
        T + 20.0,
    );
    d.ok(Request::stop(&id), T + 21.0);
    assert!(d.step(T + 22.0).domains.is_empty());
}

#[test]
fn password_lock_flow() {
    let (password, wrong) = test_password();
    let (mut d, id) = daemon_with(
        make!(BlockConfig, ..sites(), lock: LockKind::Password),
        Some(&password),
    );
    d.handle(Request::start(&id, 60), T);
    assert!(
        !d.handle(Request::unlock(&id, wrong, UnlockScope::Session), T + 1.0)
            .ok
    );
    d.ok(
        Request::unlock(&id, password, UnlockScope::Session),
        T + 1.0,
    );
    assert!(!d.block(T + 2.0).session_locked);
    assert!(d.block(T + 2.0).settings_locked);
}

#[test]
fn password_lock_requires_password() {
    let mut d = Daemon::booted("b", Default::default());
    d.refuse(
        Request::create(make!(BlockConfig, ..sites(), lock: LockKind::Password)),
        T,
        (),
    );
}

#[test]
fn strict_cannot_be_unlocked() {
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::Strict));
    d.handle(Request::start(&id, 60), T);
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    assert!(
        !d.handle(Request::challenge(&id, UnlockScope::Session), after_grace)
            .ok
    );
    assert!(
        !d.handle(Request::unlock(&id, "", UnlockScope::Session), after_grace)
            .ok
    );
    d.ok(Request::stop(id), T + 3601.0);
}

#[test]
fn restart_lock_survives_until_new_boot() {
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::Restart));
    d.handle(Request::start(&id, 60), T);
    assert!(!d.handle(Request::stop(&id), T + 1.0).ok);
    // simulate reboot: reload persisted state with a new boot id
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d2 = Daemon::booted("boot-2", serde_json::from_str(&json).unwrap());
    d2.step(T + 100.0);
    d2.ok(Request::stop(id), T + 101.0);
}

#[test]
fn restart_lock_persists_across_same_boot_restart_and_unlocks_on_new_boot() {
    let mut caps = Capabilities::all("Windows");
    caps.restart_lock = true;
    let mut d = Daemon::new(Persisted::default(), "win-boot-42".into(), caps.clone());
    let r = d.ok(
        Request::create(make!(BlockConfig, ..sites(), lock: LockKind::Restart)),
        T,
    );
    let id = r.as_str().unwrap().to_string();
    d.ok(Request::start(&id, 60), T);
    assert_eq!(d.p.blocks[0].rt.lock_boot_id, "win-boot-42");

    // Simulate daemon/service restart on the SAME Windows boot: lock must hold.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut same_boot = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "win-boot-42".into(),
        caps.clone(),
    );
    same_boot.step(T + 30.0);
    assert!(!same_boot.handle(Request::stop(&id), T + 31.0).ok);

    // Simulate full Windows reboot (new BootId): lock must lift automatically.
    let json2 = serde_json::to_string(&same_boot.p).unwrap();
    let mut next_boot = Daemon::new(
        serde_json::from_str(&json2).unwrap(),
        "win-boot-43".into(),
        caps,
    );
    next_boot.step(T + 120.0);
    next_boot.ok(Request::stop(id), T + 121.0);
}

#[test]
fn restart_lock_manual_start_during_rebooted_schedule_relocks() {
    let (mut d, id) = daemon(make!(
        BlockConfig, ..sites(), lock: LockKind::Restart, schedule: [[0, WEEK_MINUTES]],
        schedule_enabled: true,
    ));
    d.step(T);
    assert!(!d.handle(Request::stop(&id), T + 1.0).ok);

    // Simulate reboot while the scheduled window is still active.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d2 = Daemon::booted("boot-2", serde_json::from_str(&json).unwrap());
    d2.step(T + 100.0);
    assert!(!d2.p.blocks[0].locked(T + 100.0, "boot-2"));

    // Starting a manual session on the new boot must rebind the restart lock.
    d2.ok(Request::start(&id, 60), T + 101.0);
    assert!(!d2.handle(Request::stop(&id), T + 102.0).ok);

    // Another reboot unlocks it again.
    let json = serde_json::to_string(&d2.p).unwrap();
    let mut d3 = Daemon::booted("boot-3", serde_json::from_str(&json).unwrap());
    d3.step(T + 200.0);
    d3.ok(Request::stop(id), T + 201.0);
}

#[test]
fn restart_lock_manual_start_relocks_reboot_unlocked_session() {
    let (mut d, id) = daemon(make!(BlockConfig, ..sites(), lock: LockKind::Restart));
    d.ok(Request::start(&id, 60), T);
    assert!(!d.handle(Request::stop(&id), T + 1.0).ok);

    // Simulate reboot: the manual session is still active, but unlocked on the new boot.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d2 = Daemon::booted("boot-2", serde_json::from_str(&json).unwrap());
    d2.step(T + 100.0);
    assert!(!d2.p.blocks[0].locked(T + 100.0, "boot-2"));

    // Calling StartBlock on the reboot-unlocked manual session re-locks it to boot-2.
    d2.ok(Request::start(&id, 60), T + 101.0);
    assert!(!d2.handle(Request::stop(&id), T + 102.0).ok);

    // Another reboot unlocks it again.
    let json = serde_json::to_string(&d2.p).unwrap();
    let mut d3 = Daemon::booted("boot-3", serde_json::from_str(&json).unwrap());
    d3.step(T + 200.0);
    d3.ok(Request::stop(id), T + 201.0);
}

/// Wrong passwords: a few are free, then everyone waits longer and longer
/// between guesses, up to five minutes.
#[test]
fn guessing_passwords_gets_slow() {
    let (password, wrong) = test_password();
    let cfg = make!(BlockConfig, ..sites(), lock: LockKind::Password);
    let (mut d, id) = daemon_with(cfg, Some(&password));
    let start = Request::start(&id, 600);
    d.ok(start, T);
    let unlock = |d: &mut Daemon, response: &str, t: f64| {
        d.handle(Request::unlock(&id, response, UnlockScope::Session), t)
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
        make!(BlockConfig, ..sites(), lock: LockKind::Password),
        Some(&password),
    );
    d.ok(Request::start(&id, 60), T);
    let hash = match d.begin_unlock(&id, &password, UnlockScope::Session, T + 1.0) {
        UnlockStep::VerifyPassword { hash } => hash,
        UnlockStep::Done(r) => panic!("expected VerifyPassword, got {r:?}"),
    };
    // Simulate password hash changing while verification was in flight.
    d.p.blocks[0].password_hash = "pbkdf2$00$00".into();
    let resp = d.finish_password_unlock(&id, &hash, true, UnlockScope::Session, T + 2.0);
    assert!(!resp.ok);
    assert!(d.block(T + 2.0).locked);
    assert!(!d.verifying.contains(&id));
}

#[test]
fn random_unlock_rejects_instant_and_rotates_on_failure() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24));
    d.ok(Request::start(&id, 30), T);

    let first = d.id(Request::challenge(&id, UnlockScope::Session), T + 1.0);
    assert_eq!(first.len(), 24);

    // Instant submission (0.2s < min_typing_seconds(24)) is rejected and rotates challenge.
    d.refuse(
        Request::unlock(&id, &first, UnlockScope::Session),
        T + 1.2,
        "too quickly",
    );

    // Re-submitting the old challenge even after waiting still fails because it was rotated.
    d.refuse(
        Request::unlock(&id, &first, UnlockScope::Session),
        T + 20.0,
        (),
    );

    // Fetching the rotated challenge succeeds immediately without tripping rate limits.
    let second = d.id(Request::challenge(&id, UnlockScope::Session), T + 20.1);
    assert_eq!(second.len(), 24);
    assert_ne!(second, first);

    // Submitting at human typing speed (>= min_typing_seconds(24)) unlocks the block.
    let wait = min_typing_seconds(second.len()) + 0.5;
    d.ok(
        Request::unlock(&id, second, UnlockScope::Session),
        T + 20.1 + wait,
    );
    assert!(!d.block(T + 25.0).session_locked);
}

#[test]
fn random_unlock_expires_stale_challenge() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24));
    d.ok(Request::start(&id, 60), T);

    let text = d.id(Request::challenge(&id, UnlockScope::Session), T + 1.0);

    // After RANDOM_CHALLENGE_TTL, the challenge is expired and rejected.
    let expired_at = T + 1.0 + RANDOM_CHALLENGE_TTL + 1.0;
    d.refuse(
        Request::unlock(&id, &text, UnlockScope::Session),
        expired_at,
        "expired",
    );

    // Client can fetch the rotated challenge and unlock normally.
    let fresh = d.id(
        Request::challenge(&id, UnlockScope::Session),
        expired_at + 0.1,
    );
    assert_ne!(fresh, text);
    d.ok(
        Request::unlock(id, fresh, UnlockScope::Session),
        expired_at + 10.0,
    );
}

#[test]
fn random_unlock_enforces_exponential_backoff() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24));
    d.ok(Request::start(&id, 60), T);

    let mut now = T + 1.0;
    // First (RANDOM_FREE_ATTEMPTS - 1) failures do not trigger backoff yet.
    for _ in 0..(RANDOM_FREE_ATTEMPTS - 1) {
        let ch = d.id(Request::challenge(&id, UnlockScope::Session), now);
        let r = d.handle(
            Request::unlock(&id, ch, UnlockScope::Session),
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
    let ch = d.id(Request::challenge(&id, UnlockScope::Session), now);
    d.refuse(
        Request::unlock(&id, ch, UnlockScope::Session),
        now + 0.1,
        "5 seconds",
    );

    // Submitting during the backoff window is refused even with the right rotated text.
    let rotated = d.id(Request::challenge(&id, UnlockScope::Session), now + 0.2);
    d.refuse(
        Request::unlock(&id, &rotated, UnlockScope::Session),
        now + 4.0,
        "Too many failed unlock attempts",
    );

    // Next failure after backoff expires doubles the wait to 10 seconds.
    now += FIRST_GUESS_WAIT + 4.0;
    d.refuse(
        Request::unlock(&id, "wrong", UnlockScope::Session),
        now,
        "10 seconds",
    );

    // After waiting out the 10s backoff and typing the rotated challenge, unlock succeeds.
    let final_ch = d.id(Request::challenge(&id, UnlockScope::Session), now + 0.5);
    d.ok(
        Request::unlock(id, final_ch, UnlockScope::Session),
        now + 11.0,
    );
}

#[test]
fn random_unlock_challenge_requests_are_rate_limited() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24));
    d.ok(Request::start(&id, 60), T);

    // First request succeeds.
    d.ok(Request::challenge(&id, UnlockScope::Session), T + 1.0);

    // Immediate second request while an active challenge is already delivered is rate-limited.
    d.refuse(
        Request::challenge(&id, UnlockScope::Session),
        T + 2.0,
        "Please wait",
    );

    // Repeated spaced requests hit the per-window cap (MAX_CHALLENGE_REQUESTS in CHALLENGE_RATE_WINDOW).
    let mut now = T + 1.0 + CHALLENGE_MIN_INTERVAL + 0.5;
    for _ in 1..MAX_CHALLENGE_REQUESTS {
        d.ok(Request::challenge(&id, UnlockScope::Session), now);
        now += CHALLENGE_MIN_INTERVAL + 0.5;
    }
    d.refuse(
        Request::challenge(&id, UnlockScope::Session),
        now,
        "Too many challenge requests",
    );
}

#[test]
fn legacy_short_random_length_persisted_state_loads_and_unlocks() {
    let mut block = Block::new(make!(
        BlockConfig, ..sites(), lock: LockKind::Random, random_length: 8,
    ));
    block.rt.session_start = T;
    block.rt.session_until = T + 1800.0;
    let id = block.id.clone();
    let persisted = make!(Persisted, format: STATE_FORMAT, blocks: [block]);
    let json = serde_json::to_string(&persisted).unwrap();
    let loaded: Persisted = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded.blocks[0].config.random_length, 8);

    let mut d = Daemon::booted("boot-1", loaded);
    let text = d.id(Request::challenge(&id, UnlockScope::Session), T + 1.0);
    assert_eq!(text.len(), 8);
    // Floor still blocks instant submission on legacy short challenges.
    assert!(
        !d.handle(Request::unlock(&id, text, UnlockScope::Session), T + 1.1)
            .ok
    );
    let rotated = d.id(Request::challenge(&id, UnlockScope::Session), T + 1.5);
    d.ok(
        Request::unlock(id, rotated, UnlockScope::Session),
        T + 1.5 + min_typing_seconds(8) + 0.5,
    );
}

#[test]
fn session_unlock_does_not_allow_weakening_or_deleting_protected_block() {
    let cfg = make!(
        BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24,
        protect_until: T + 7.0 * DAY,
    );
    let (mut d, id) = daemon(cfg.clone());
    d.ok(
        Request::set_settings(make!(Settings, block_doh: true, https_filter: true)),
        T,
    );
    d.ok(Request::start(&id, 60), T);

    let text = d.id(Request::challenge(&id, UnlockScope::Session), T + 1.0);
    d.ok(Request::unlock(&id, text, UnlockScope::Session), T + 10.0);

    let st = &d.block(T + 11.0);
    assert!(!st.session_locked);
    assert!(st.settings_locked);
    assert!(st.locked);

    // Weakening config, deleting block, and relaxing global settings are all still locked.
    let mut weakened = cfg.clone();
    weakened.websites.clear();
    let r_upd = d.handle(Request::update(&id, weakened), T + 11.0);
    assert!(!r_upd.ok && r_upd.error_code == Some(ErrorCode::Locked));

    let r_del = d.handle(Request::delete(&id), T + 11.0);
    assert!(!r_del.ok && r_del.error_code == Some(ErrorCode::Locked));

    let r_set = d.handle(
        Request::set_settings(make!(Settings, block_doh: false, https_filter: false)),
        T + 11.0,
    );
    assert!(!r_set.ok && r_set.error_code == Some(ErrorCode::Locked));

    // Stopping the active session is allowed, and settings protection remains active afterwards.
    d.ok(Request::stop(&id), T + 12.0);
    let after = &d.block(T + 13.0);
    assert!(!after.active);
    assert!(!after.session_locked);
    assert!(after.settings_locked);
    assert!(after.protected);
}

#[test]
fn settings_unlock_does_not_allow_stopping_active_session() {
    let cfg = make!(
        BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24,
        protect_until: T + 7.0 * DAY,
    );
    let (mut d, id) = daemon(cfg.clone());
    d.ok(Request::start(&id, 60), T);

    let text = d.id(Request::challenge(&id, UnlockScope::Settings), T + 1.0);
    d.ok(Request::unlock(&id, text, UnlockScope::Settings), T + 10.0);

    let st = &d.block(T + 11.0);
    assert!(st.session_locked);
    assert!(!st.settings_locked);
    assert!(st.locked);

    // Stopping is still refused while only settings are unlocked.
    let r_stop = d.handle(Request::stop(&id), T + 11.0);
    assert!(!r_stop.ok && r_stop.error_code == Some(ErrorCode::Locked));

    // Weakening settings is permitted during the 15-minute settings window.
    let mut weakened = cfg.clone();
    weakened.websites.clear();
    d.ok(Request::update(&id, weakened), T + 12.0);

    // Completing a session unlock now permits stopping the active session.
    let s_text = d.id(Request::challenge(&id, UnlockScope::Session), T + 13.0);
    d.ok(Request::unlock(&id, s_text, UnlockScope::Session), T + 22.0);
    d.ok(Request::stop(id), T + 23.0);
}

#[test]
fn unlock_grace_windows_are_capped_on_long_sessions_and_full_week_schedules() {
    // 30-day session with Random lock.
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24));
    d.ok(Request::start(&id, MAX_SESSION_MINUTES), T);

    let s_text = d.id(Request::challenge(&id, UnlockScope::Session), T + 1.0);
    d.ok(Request::unlock(&id, s_text, UnlockScope::Session), T + 10.0);
    assert!(
        !d.block(T + 10.0 + SESSION_UNLOCK_GRACE - 1.0)
            .session_locked
    );
    d.step(T + 10.0 + SESSION_UNLOCK_GRACE + 1.0);
    assert!(
        d.block(T + 10.0 + SESSION_UNLOCK_GRACE + 1.0)
            .session_locked
    );

    let cfg_text = d.id(Request::challenge(&id, UnlockScope::Settings), T + 20.0);
    d.ok(
        Request::unlock(&id, cfg_text, UnlockScope::Settings),
        T + 30.0,
    );
    assert!(!d.block(T + 30.0 + UNLOCK_GRACE - 1.0).settings_locked);
    d.step(T + 30.0 + UNLOCK_GRACE + 1.0);
    assert!(d.block(T + 30.0 + UNLOCK_GRACE + 1.0).settings_locked);

    // Full-week schedule with Password lock.
    let (password, _) = test_password();
    let (mut d2, id2) = daemon_with(
        make!(
            BlockConfig, ..sites(), lock: LockKind::Password, schedule: [[0, WEEK_MINUTES]],
            schedule_enabled: true,
        ),
        Some(&password),
    );
    d2.ok(Request::unlock(&id2, &password, UnlockScope::Session), T);
    assert!(!d2.block(T + SESSION_UNLOCK_GRACE - 1.0).session_locked);
    assert!(d2.block(T + SESSION_UNLOCK_GRACE + 1.0).session_locked);

    d2.ok(Request::unlock(id2, password, UnlockScope::Settings), T);
    assert!(!d2.block(T + UNLOCK_GRACE - 1.0).settings_locked);
    assert!(d2.block(T + UNLOCK_GRACE + 1.0).settings_locked);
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
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24));
    d.ok(Request::start(&id, 60), T);
    let s_text = d.id(Request::challenge(&id, UnlockScope::Session), T + 1.0);
    assert!(
        !d.handle(
            Request::unlock(&id, &s_text, UnlockScope::Settings),
            T + 10.0
        )
        .ok
    );
    // Requesting a Settings challenge invalidates the prior Session challenge.
    let _cfg_text = d.id(Request::challenge(&id, UnlockScope::Settings), T + 11.0);
    assert!(
        !d.handle(Request::unlock(id, s_text, UnlockScope::Session), T + 20.0)
            .ok
    );
    // Password guess backoff triggered on Session also blocks Settings.
    let (password, wrong) = test_password();
    let (mut d2, id2) = daemon_with(
        make!(BlockConfig, ..sites(), lock: LockKind::Password),
        Some(&password),
    );
    d2.ok(Request::start(&id2, 60), T);
    for _ in 0..FREE_GUESSES {
        assert!(
            !d2.handle(Request::unlock(&id2, &wrong, UnlockScope::Session), T + 1.0)
                .ok
        );
    }
    d2.refuse(
        Request::unlock(id2, password, UnlockScope::Settings),
        T + 2.0,
        "Too many wrong passwords",
    );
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
    let d = Daemon::booted("boot-1", persisted);
    let st = &d.block(1_750_000_000.0);
    assert!(st.session_locked);
    assert!(st.settings_locked);
    assert!(st.locked);
}

#[test]
fn cooldown_unlock_persists_across_restart_and_requires_claim_window() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 10));
    d.ok(Request::start(&id, 60), T);
    let plan = d.step(T);
    assert!(plan.domains.contains("reddit.com"));
    assert!(d.block(T).locked);

    // Cannot unlock before requesting cooldown.
    d.refuse(
        Request::unlock(&id, "", UnlockScope::Session),
        T + 1.0,
        ErrorCode::Locked,
    );

    // Request cooldown unlock (10 min = 600s).
    let req = d.ok(Request::cooldown(&id), T + 5.0);
    let unlock_at = req.as_f64().unwrap();
    assert_eq!(unlock_at, T + 605.0);

    // Calling request again does not reset or shorten the countdown.
    let req2 = d.ok(Request::cooldown(&id), T + 100.0);
    assert_eq!(req2.as_f64().unwrap(), unlock_at);

    // Blocking remains active during countdown, and unlock fails early.
    let plan = d.step(T + 300.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!(d.block(T + 300.0).locked);
    assert_eq!(d.block(T + 300.0).cooldown_unlock_at, unlock_at);
    assert_eq!(d.block(T + 300.0).cooldown_claim_until, 0.0);
    assert!(
        !d.handle(Request::unlock(&id, "", UnlockScope::Session), T + 300.0)
            .ok
    );

    // Simulated daemon restart preserves the persisted cooldown timestamp.
    let saved = serde_json::to_string(&d.p).unwrap();
    let mut d = Daemon::booted("boot-1", serde_json::from_str(&saved).unwrap());
    assert!(d.step(T + 500.0).domains.contains("reddit.com"));
    assert!(
        !d.handle(Request::unlock(&id, "", UnlockScope::Session), T + 500.0)
            .ok
    );

    // Once countdown finishes, blocking STILL stays active until user confirms within claim window.
    let ready_at = unlock_at + 10.0;
    assert!(d.step(ready_at).domains.contains("reddit.com"));
    let st = d.status(ready_at);
    assert!(st.blocks[0].locked);
    assert_eq!(st.blocks[0].cooldown_unlock_at, unlock_at);
    assert_eq!(
        st.blocks[0].cooldown_claim_until,
        unlock_at + COOLDOWN_CLAIM_WINDOW
    );

    // Confirm unlock during claim window succeeds, allowing stop.
    d.ok(Request::unlock(&id, "", UnlockScope::Session), ready_at);
    let unlocked_st = d.status(ready_at + 1.0);
    assert!(!unlocked_st.blocks[0].session_locked);
    assert!(unlocked_st.blocks[0].settings_locked);
    d.ok(Request::stop(&id), ready_at + 1.0);
    assert!(d.step(ready_at + 2.0).domains.is_empty());
}

#[test]
fn cooldown_claim_window_expiration_cancellation_and_clock_jump() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.ok(Request::start(&id, 120), T);

    // Request, then cancel -> stays locked and cannot unlock.
    d.ok(Request::cooldown(&id), T + 1.0);
    d.ok(Request::cancel_cooldown(&id), T + 10.0);
    assert_eq!(d.block(T + 10.0).cooldown_unlock_at, 0.0);
    assert!(
        !d.handle(Request::unlock(&id, "", UnlockScope::Session), T + 400.0)
            .ok
    );

    // Request again, then let claim window expire -> stays locked, unlock rejected.
    let req = d.handle(Request::cooldown(&id), T + 500.0);
    let unlock_at = req.data.as_f64().unwrap();
    let expired = unlock_at + COOLDOWN_CLAIM_WINDOW + 1.0;
    assert!(d.step(expired).domains.contains("reddit.com"));
    assert!(d.block(expired).locked);
    assert!(
        !d.handle(Request::unlock(&id, "", UnlockScope::Session), expired)
            .ok
    );

    // Clock jump forward does not bypass a pending cooldown.
    let req = d.handle(Request::cooldown(&id), expired + 10.0);
    let before_jump = req.data.as_f64().unwrap();
    let jumped = expired + 10.0 + 3600.0;
    d.tick(jumped, 3600.0, 1.0);
    assert!(d.p.blocks[0].rt.cooldown_unlock_at > jumped);
    assert!(
        d.p.blocks[0].rt.cooldown_unlock_at > before_jump + 3500.0,
        "cooldown timer should shift with wall clock jump"
    );
    assert!(
        !d.handle(Request::unlock(&id, "", UnlockScope::Session), jumped + 1.0)
            .ok
    );
}

#[test]
fn freeze_started_mid_password_verification_rejects_finish_password_unlock() {
    let (pw, _) = test_password();
    let cfg = make!(BlockConfig, ..sites(), lock: LockKind::Password);
    let (mut d, id) = daemon_with(cfg, Some(&pw));
    d.ok(Request::start(&id, 30), T);

    // Phase 1 begins before the freeze.
    let hash = match d.begin_unlock(&id, &pw, UnlockScope::Session, T + 1.0) {
        UnlockStep::VerifyPassword { hash } => hash,
        UnlockStep::Done(r) => panic!("expected VerifyPassword, got {r:?}"),
    };

    // A freeze starts while off-lock PBKDF2 verification is running.
    d.ok(Request::Freeze { minutes: 5 }, T + 2.0);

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
    let cfg = make!(BlockConfig, ..sites(), lock: LockKind::Password);
    let (mut d, id) = daemon_with(cfg, Some(&password));
    d.ok(Request::start(&id, 60), T);

    // Each failed guess marks runtime_dirty even though Unlock returns an error.
    for i in 0..5 {
        d.config_dirty = false;
        d.runtime_dirty = false;
        d.refuse(Request::unlock(&id, &wrong, UnlockScope::Session), T, ());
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
    restarted.refuse(
        Request::unlock(&id, &password, UnlockScope::Session),
        T + 1.0,
        "Too many wrong passwords",
    );

    // After the 5s window elapses, the right password unlocks and clears persisted guesses.
    restarted.ok(
        Request::unlock(&id, password, UnlockScope::Session),
        T + 5.0,
    );
    assert!(restarted.p.guesses.is_empty());
}

#[test]
fn password_guesses_cleared_on_password_change_lock_change_and_delete() {
    let (password, wrong) = test_password();
    let cfg = make!(BlockConfig, ..sites(), lock: LockKind::Password);
    let (mut d, id) = daemon_with(cfg.clone(), Some(&password));
    d.ok(Request::start(&id, 10), T);
    assert!(
        !d.handle(Request::unlock(&id, &wrong, UnlockScope::Session), T)
            .ok
    );
    assert!(d.p.guesses.contains_key(&id));

    // After session ends, changing the password clears backoff state.
    let after = T + 700.0;
    d.ok(
        Request::UpdateBlock {
            id: id.clone(),
            config: cfg.clone(),
            password: Some("new-secret-password".into()),
        },
        after,
    );
    assert!(!d.p.guesses.contains_key(&id));

    // Record another failed guess, then switch lock away from Password -> clears backoff.
    d.ok(Request::start(&id, 10), after);
    assert!(
        !d.handle(Request::unlock(&id, &wrong, UnlockScope::Session), after)
            .ok
    );
    assert!(d.p.guesses.contains_key(&id));
    let after2 = after + 700.0;
    let unlocked_cfg = make!(BlockConfig, ..cfg, lock: LockKind::None);
    d.ok(Request::update(&id, unlocked_cfg), after2);
    assert!(!d.p.guesses.contains_key(&id));

    // Deleting a block clears any remaining guess entry.
    d.p.guesses.insert(id.clone(), (3, after2 + 10.0));
    d.ok(Request::delete(&id), after2);
    assert!(!d.p.guesses.contains_key(&id));
}

#[test]
fn startup_clamps_future_guess_deadlines_on_clock_jump() {
    let (password, _) = test_password();
    let cfg = make!(BlockConfig, ..sites(), lock: LockKind::Password);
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
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.ok(Request::start(&id, 60), T);
    d.step(T);

    let req_t = T + 10.0;
    let unlock_at = d
        .handle(Request::cooldown(&id), req_t)
        .data
        .as_f64()
        .unwrap();
    assert_eq!(unlock_at, req_t + 5.0 * 60.0);

    // Before the cooldown finishes, no cooldown events are emitted.
    d.step(unlock_at - 1.0);
    assert!(
        !d.events
            .iter()
            .any(|e| e.kind == "cooldown_ready" || e.kind == "cooldown_expired")
    );

    // Entering the claim window emits exactly one `cooldown_ready` across repeated ticks.
    d.step(unlock_at);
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
    d.step(expired_t);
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
    assert!(d.block(expired_t + 10.0).session_locked);

    // Requesting a fresh cooldown emits a new `cooldown_ready` when its window opens.
    let second_req = expired_t + 20.0;
    let second_unlock_at = d
        .handle(Request::cooldown(&id), second_req)
        .data
        .as_f64()
        .unwrap();
    d.step(second_unlock_at);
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
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.ok(Request::start(&id, 60), T);
    d.step(T);
    let unlock_at = d
        .handle(Request::cooldown(&id), T + 1.0)
        .data
        .as_f64()
        .unwrap();
    d.step(unlock_at);
    assert!(d.announced_cooldowns.contains_key(&id));
    d.ok(Request::cancel_cooldown(&id), unlock_at + 5.0);
    assert!(!d.announced_cooldowns.contains_key(&id));
    d.step(unlock_at + COOLDOWN_CLAIM_WINDOW + 10.0);
    assert!(!d.events.iter().any(|e| e.kind == "cooldown_expired"));

    // 2. Confirm unlock during claim window -> no cooldown_expired.
    let req2 = unlock_at + COOLDOWN_CLAIM_WINDOW + 20.0;
    let unlock_at2 = d
        .handle(Request::cooldown(&id), req2)
        .data
        .as_f64()
        .unwrap();
    d.step(unlock_at2);
    d.ok(
        Request::unlock(&id, "", UnlockScope::Session),
        unlock_at2 + 5.0,
    );
    assert!(!d.announced_cooldowns.contains_key(&id));
    d.step(unlock_at2 + COOLDOWN_CLAIM_WINDOW + 10.0);
    assert!(!d.events.iter().any(|e| e.kind == "cooldown_expired"));

    // 3. Block session ends naturally while claim window is open -> no cooldown_expired.
    let (mut d2, id2) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d2.ok(Request::start(&id2, 7), T);
    d2.step(T);
    let unlock_at3 = d2
        .handle(Request::cooldown(&id2), T + 1.0)
        .data
        .as_f64()
        .unwrap();
    d2.step(unlock_at3);
    assert_eq!(
        d2.events
            .iter()
            .filter(|e| e.kind == "cooldown_ready")
            .count(),
        1
    );
    // Session ends at T + 420.0 (before claim window ends at T + 601.0).
    d2.step(T + 425.0);
    assert_eq!(d2.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert!(!d2.announced_cooldowns.contains_key(&id2));
    assert!(!d2.events.iter().any(|e| e.kind == "cooldown_expired"));
}

#[test]
fn cooldown_ready_is_not_duplicated_across_clock_jump() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.ok(Request::start(&id, 60), T);
    d.step(T);
    let unlock_at = d
        .handle(Request::cooldown(&id), T + 1.0)
        .data
        .as_f64()
        .unwrap();
    d.step(unlock_at);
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

    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.ok(Request::start(&id, 120), T);
    d.step(T);

    let req_t = T + 10.0;
    let unlock_at = d
        .handle(Request::cooldown(&id), req_t)
        .data
        .as_f64()
        .unwrap();
    assert_eq!(unlock_at, req_t + 5.0 * 60.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, unlock_at);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 0);

    // Enter the claim window: emits exactly one cooldown_ready event.
    d.step(unlock_at);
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
        d.ok(Request::extend_cooldown(&id), now);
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
        d.step(now + 1.0);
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
    d.refuse(
        Request::extend_cooldown(&id),
        eleventh_at,
        ErrorCode::Locked,
    );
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
    d.ok(Request::unlock(&id, "", UnlockScope::Session), claim_t);
    assert!(!d.block(claim_t).session_locked);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 0);

    // Restart the block and verify the lifetime cap also blocks extensions even
    // when cooldown_unlock_extensions is below COOLDOWN_CLAIM_MAX_EXTENSIONS.
    let t2 = claim_t + 10.0;
    d.ok(Request::start(&id, 120), t2);
    let ready2 = t2 + 5.0 * 60.0;
    d.p.blocks[0].rt.cooldown_unlock_at = ready2 + COOLDOWN_CLAIM_MAX_LIFETIME - 10.0;
    d.p.blocks[0].rt.cooldown_unlock_first_ready_at = ready2;
    d.p.blocks[0].rt.cooldown_unlock_extensions = 2;
    let at_lifetime_cap = ready2 + COOLDOWN_CLAIM_MAX_LIFETIME;
    d.refuse(
        Request::extend_cooldown(&id),
        at_lifetime_cap,
        ErrorCode::Locked,
    );
    assert_eq!(
        d.p.blocks[0].rt.cooldown_unlock_at,
        ready2 + COOLDOWN_CLAIM_MAX_LIFETIME - 10.0
    );
    d.ok(
        Request::unlock(&id, "", UnlockScope::Session),
        at_lifetime_cap + 5.0,
    );

    // Legacy runtime state (cooldown_unlock_first_ready_at == 0.0) falls back to
    // cooldown_unlock_at and still enforces the 10-extension cap.
    let t3 = at_lifetime_cap + 20.0;
    d.ok(Request::start(&id, 120), t3);
    let legacy_ready = t3 + 10.0;
    d.p.blocks[0].rt.cooldown_unlock_at = legacy_ready;
    d.p.blocks[0].rt.cooldown_unlock_first_ready_at = 0.0;
    d.p.blocks[0].rt.cooldown_unlock_extensions = 0;
    let mut legacy_now = legacy_ready;
    for i in 1..=COOLDOWN_CLAIM_MAX_EXTENSIONS {
        legacy_now += 10.0;
        d.ok(Request::extend_cooldown(&id), legacy_now);
        assert_eq!(
            d.p.blocks[0].rt.cooldown_unlock_first_ready_at,
            legacy_ready
        );
        assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, i);
    }
    d.refuse(
        Request::extend_cooldown(id),
        legacy_now + 10.0,
        ErrorCode::Locked,
    );
}

#[test]
fn extend_cooldown_unlock_rejects_early_expired_non_cooldown_and_frozen() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.ok(Request::start(&id, 60), T);
    d.step(T);

    // 1. Before any cooldown is requested -> ErrorCode::Locked.
    d.refuse(Request::extend_cooldown(&id), T + 5.0, ErrorCode::Locked);

    // 2. While cooldown is still counting down -> ErrorCode::Locked.
    let req_t = T + 10.0;
    let unlock_at = d
        .handle(Request::cooldown(&id), req_t)
        .data
        .as_f64()
        .unwrap();
    d.refuse(
        Request::extend_cooldown(&id),
        unlock_at - 10.0,
        ErrorCode::Locked,
    );
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, unlock_at);

    // 3. After the claim window expires -> ErrorCode::Locked and resets runtime state.
    d.step(unlock_at);
    assert!(d.announced_cooldowns.contains_key(&id));
    let expired_t = unlock_at + COOLDOWN_CLAIM_WINDOW;
    d.refuse(Request::extend_cooldown(&id), expired_t, ErrorCode::Locked);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert!(!d.announced_cooldowns.contains_key(&id));

    // 4. Non-Cooldown lock kinds -> ErrorCode::Locked.
    for kind in [LockKind::None, LockKind::Strict, LockKind::Random] {
        let (mut d2, id2) = daemon(make!(BlockConfig, ..sites(), lock: kind));
        d2.refuse(Request::extend_cooldown(id2), T + 1.0, ErrorCode::Locked);
    }

    // 5. During an active freeze -> ErrorCode::Locked.
    let req2 = expired_t + 10.0;
    let unlock_at2 = d
        .handle(Request::cooldown(&id), req2)
        .data
        .as_f64()
        .unwrap();
    d.step(unlock_at2);
    d.ok(Request::Freeze { minutes: 5 }, unlock_at2 + 5.0);
    d.refuse(
        Request::extend_cooldown(&id),
        unlock_at2 + 10.0,
        ErrorCode::Locked,
    );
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
        "This block is strict. Its settings stay locked until its usage limit starts over."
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

    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.ok(Request::start(&id, 180), T);
    let unlock_at = d
        .handle(Request::cooldown(&id), T + 10.0)
        .data
        .as_f64()
        .unwrap();

    // Simulate an active claim window whose initial ready timestamp has reached
    // COOLDOWN_CLAIM_MAX_LIFETIME even with fewer than 10 extensions recorded.
    let at_cap = unlock_at + COOLDOWN_CLAIM_MAX_LIFETIME;
    d.p.blocks[0].rt.cooldown_unlock_at = at_cap - 30.0;
    d.p.blocks[0].rt.cooldown_unlock_first_ready_at = unlock_at;
    d.p.blocks[0].rt.cooldown_unlock_extensions = 2;

    assert!(d.block(at_cap - 1.0).cooldown_can_extend);
    assert!(!d.block(at_cap).cooldown_can_extend);

    d.refuse(Request::extend_cooldown(&id), at_cap, ErrorCode::Locked);

    // Confirming unlock still succeeds within the remaining claim window.
    d.ok(Request::unlock(id, "", UnlockScope::Session), at_cap + 1.0);
}

#[test]
fn freeze_clears_armed_cooldown_unlocks_on_manual_and_scheduled_freeze() {
    use deepwork_core::model::WEEK_MINUTES;

    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.caps.freeze = true;
    d.ok(Request::start(&id, 180), T);

    // Arm a cooldown unlock, enter its claim window, and extend once.
    let unlock_at = d
        .handle(Request::cooldown(&id), T + 10.0)
        .data
        .as_f64()
        .unwrap();
    d.step(unlock_at);
    assert!(d.announced_cooldowns.contains_key(&id));
    d.ok(Request::extend_cooldown(&id), unlock_at + 60.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 1);

    // Manual 2-minute freeze clears cooldown unlock state and announced_cooldowns immediately.
    let freeze_at = unlock_at + 70.0;
    d.ok(Request::Freeze { minutes: 2 }, freeze_at);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 0);
    assert!(!d.announced_cooldowns.contains_key(&id));

    // After the 2-minute freeze ends, the old 5-minute claim window must NOT survive.
    let after_manual = freeze_at + 125.0;
    d.refuse(
        Request::unlock(&id, "", UnlockScope::Session),
        after_manual,
        ErrorCode::Locked,
    );

    // Schedule a 3-minute freeze starting 7 minutes after `after_manual` so a freshly
    // armed 5-minute cooldown enters its claim window before the scheduled freeze starts.
    let sched_start = after_manual + 7.0 * 60.0;
    let m_start = deepwork_core::model::minute_of_week(sched_start) as u32;
    let mut settings = d.p.settings.clone();
    settings.freeze_schedule = vec![[m_start, (m_start + 3) % WEEK_MINUTES]];
    settings.freeze_schedule_enabled = true;
    d.ok(Request::set_settings(settings), after_manual + 1.0);

    let unlock_at2 = d
        .handle(Request::cooldown(&id), after_manual + 10.0)
        .data
        .as_f64()
        .unwrap();
    d.step(unlock_at2 + 10.0);
    assert!(d.announced_cooldowns.contains_key(&id));
    assert!(d.p.blocks[0].rt.cooldown_unlock_at > 0.0);

    // Tick during the scheduled freeze: cooldown unlock state and announcements are cleared.
    let in_sched = sched_start + 30.0;
    d.step(in_sched);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(d.p.blocks[0].rt.cooldown_unlock_extensions, 0);
    assert!(!d.announced_cooldowns.contains_key(&id));

    // After the 3-minute scheduled freeze ends, unlock requires a fresh cooldown.
    let after_sched = sched_start + 4.0 * 60.0;
    d.refuse(
        Request::unlock(id, "", UnlockScope::Session),
        after_sched,
        ErrorCode::Locked,
    );
}

#[test]
fn clock_jump_shifts_cooldown_first_ready_at_and_preserves_extension_cap() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.ok(Request::start(&id, 240), T);
    d.step(T);

    let unlock_at = d
        .handle(Request::cooldown(&id), T + 10.0)
        .data
        .as_f64()
        .unwrap();
    let first_ext = unlock_at + 60.0;
    d.ok(Request::extend_cooldown(&id), first_ext);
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
    for _ in 1..COOLDOWN_CLAIM_MAX_EXTENSIONS {
        now += 120.0;
        d.ok(Request::extend_cooldown(&id), now);
    }
    d.refuse(Request::extend_cooldown(id), now + 10.0, ErrorCode::Locked);
}

#[test]
fn legacy_runtime_cooldown_unlock_reloads_and_enforces_extension_cap() {
    let (mut d, id) =
        daemon(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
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

    assert!(d.block(ready_at + 10.0).cooldown_can_extend);

    let mut now = ready_at;
    for _ in 0..COOLDOWN_CLAIM_MAX_EXTENSIONS {
        now += 120.0;
        d.ok(Request::extend_cooldown(&id), now);
        // First extension must materialize cooldown_unlock_first_ready_at from the legacy unlock_at.
        assert_eq!(d.p.blocks[0].rt.cooldown_unlock_first_ready_at, ready_at);
    }
    d.refuse(Request::extend_cooldown(id), now + 10.0, ErrorCode::Locked);
}

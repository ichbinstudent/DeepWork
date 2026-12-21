use super::super::*;
use super::block;

#[test]
fn manual_session_and_locks() {
    let mut b = block(BlockConfig {
        lock: LockKind::Random,
        ..Default::default()
    });
    let now = 1_000_000.0;
    assert!(!b.locked(now, "boot"));
    b.rt.session_start = now;
    b.rt.session_until = now + 3600.0;
    assert!(b.enforcing(now) && b.session_locked(now, "boot") && b.settings_locked(now, "boot"));
    // Unlocking the session does not unlock settings.
    b.rt.session_unlocked_until = now + 300.0;
    assert!(!b.session_locked(now, "boot"));
    assert!(b.settings_locked(now, "boot"));
    assert!(b.locked(now, "boot"));
    // Unlocking settings does not unlock an expired session lock.
    b.rt.settings_unlocked_until = now + 900.0;
    assert!(!b.settings_locked(now, "boot"));
    assert!(!b.locked(now, "boot"));
    assert!(b.session_locked(now + 400.0, "boot"));
    assert!(!b.settings_locked(now + 400.0, "boot"));
    assert!(!b.locked(now + 4000.0, "boot"));
    assert!(!b.enforcing(now + 4000.0));
}

#[test]
fn restart_lock_releases_after_reboot() {
    let mut b = block(BlockConfig {
        lock: LockKind::Restart,
        ..Default::default()
    });
    b.rt.session_until = 2000.0;
    b.rt.lock_boot_id = "boot-a".into();
    assert!(b.locked(1000.0, "boot-a"));
    assert!(!b.locked(1000.0, "boot-b"));
}

#[test]
fn protection_locks_outside_window() {
    let mut b = block(BlockConfig {
        protect_until: 5000.0,
        lock: LockKind::Random,
        ..Default::default()
    });
    assert!(!b.session_locked(1000.0, "x"));
    assert!(b.settings_locked(1000.0, "x"));
    assert!(b.locked(1000.0, "x"));
    assert!(!b.locked(6000.0, "x"));
    // A session unlock does not lift settings protection.
    b.rt.session_unlocked_until = 2000.0;
    assert!(b.settings_locked(1500.0, "x"));
    // A settings unlock lifts the protection for a while.
    b.rt.settings_unlocked_until = 2000.0;
    assert!(!b.settings_locked(1500.0, "x"));
    assert!(!b.locked(1500.0, "x"));
    assert!(b.settings_locked(2500.0, "x"));
    assert!(b.locked(2500.0, "x"));
}

#[test]
fn legacy_runtime_with_unlocked_until_deserializes_cleanly() {
    let json = r#"{
        "session_start": 100.0,
        "session_until": 500.0,
        "unlocked_until": 9999.0
    }"#;
    let rt: BlockRuntime = serde_json::from_str(json).unwrap();
    assert_eq!(rt.session_start, 100.0);
    assert_eq!(rt.session_until, 500.0);
    assert_eq!(rt.session_unlocked_until, 0.0);
    assert_eq!(rt.settings_unlocked_until, 0.0);
}

#[test]
fn protocol_unlock_requests_default_scope_to_session() {
    use crate::protocol::Request;

    let req: Request = serde_json::from_str(r#"{"cmd":"unlock_challenge","id":"b1"}"#).unwrap();
    match req {
        Request::UnlockChallenge { id, scope } => {
            assert_eq!(id, "b1");
            assert_eq!(scope, UnlockScope::Session);
        }
        other => panic!("unexpected request: {other:?}"),
    }

    let req: Request =
        serde_json::from_str(r#"{"cmd":"unlock","id":"b1","response":"abc"}"#).unwrap();
    match req {
        Request::Unlock {
            id,
            response,
            scope,
        } => {
            assert_eq!(id, "b1");
            assert_eq!(response, "abc");
            assert_eq!(scope, UnlockScope::Session);
        }
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
fn restart_lock_lifts_protection_after_reboot() {
    let mut b = block(BlockConfig {
        protect_until: 5000.0,
        lock: LockKind::Restart,
        ..Default::default()
    });
    b.rt.protect_boot_id = "boot-a".into();
    assert!(b.locked(1000.0, "boot-a"));
    assert!(!b.protection_active(1000.0, "boot-b"));
    assert!(!b.locked(1000.0, "boot-b"));
}

#[test]
fn passwords_roundtrip() {
    // Generated, so no password is written into the code.
    let password = random_text(12);
    let other = password[1..].to_string();
    let h = hash_password(&password);
    let h2 = hash_password(&password);
    assert_ne!(h, h2);
    assert!(verify_password(&password, &h));
    assert!(verify_password(&password, &h2));
    assert!(!verify_password(&other, &h));
    assert!(!verify_password(&password, "garbage"));
}

#[test]
fn random_text_uses_alphabet() {
    assert_eq!(random_text(0), "");
    let t = random_text(50);
    assert_eq!(t.len(), 50);
    assert!(t.bytes().all(|c| RANDOM_ALPHABET.contains(&c)));
}

#[test]
fn cooldown_config_validation_weakening_and_serde_defaults() {
    let now = 1_700_000_000.0;
    // Serde backward compatibility: old JSON without cooldown_minutes or runtime fields loads cleanly.
    let old_cfg: BlockConfig = serde_json::from_str(r#"{"name":"Focus","lock":"strict"}"#).unwrap();
    assert_eq!(old_cfg.cooldown_minutes, DEFAULT_COOLDOWN_MINUTES);
    let old_rt: BlockRuntime = serde_json::from_str(r#"{"session_until":100.0}"#).unwrap();
    assert_eq!(old_rt.cooldown_unlock_at, 0.0);
    assert_eq!(old_rt.undo_grace_until, 0.0);

    // Clamping cooldown_minutes to 5..=120.
    let low = validate_config_at(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 1,
            ..Default::default()
        },
        now,
    )
    .unwrap();
    assert_eq!(low.cooldown_minutes, MIN_COOLDOWN_MINUTES);
    let high = validate_config_at(
        BlockConfig {
            lock: LockKind::Cooldown,
            cooldown_minutes: 500,
            ..Default::default()
        },
        now,
    )
    .unwrap();
    assert_eq!(high.cooldown_minutes, MAX_COOLDOWN_MINUTES);

    // Shortening cooldown delay counts as weakening; lengthening does not.
    let mut longer = low.clone();
    longer.cooldown_minutes = 30;
    assert!(weakening_reasons(&low, &longer, false).is_empty());
    assert_eq!(
        weakening_reasons(&longer, &low, false),
        vec!["shorten the cooldown delay"]
    );
    assert!(!LockKind::Cooldown.is_strict());
}

#[test]
fn unlock_scope_presentation_and_grace_durations() {
    assert_eq!(SESSION_UNLOCK_GRACE, 300.0);
    assert_eq!(SETTINGS_UNLOCK_GRACE, 900.0);

    assert_eq!(UnlockScope::Session.grace_seconds(), SESSION_UNLOCK_GRACE);
    assert_eq!(UnlockScope::Session.grace_minutes(), 5);
    assert_eq!(UnlockScope::Session.grace_label(), "5 minutes");
    assert_eq!(UnlockScope::Session.label(), "Session");
    assert_eq!(UnlockScope::Session.dialog_title(), "Unlock session");
    assert_eq!(
        UnlockScope::Session.cooldown_dialog_title(),
        "Session cooldown unlock"
    );
    assert_eq!(UnlockScope::Session.action_label(), "Unlock Session");
    assert_eq!(
        UnlockScope::Session.confirm_action_label(),
        "Confirm Session Unlock"
    );
    assert_eq!(UnlockScope::Session.target_phrase(), "the running session");
    assert_eq!(UnlockScope::Session.cli_arg(), "session");

    assert_eq!(UnlockScope::Settings.grace_seconds(), SETTINGS_UNLOCK_GRACE);
    assert_eq!(UnlockScope::Settings.grace_minutes(), 15);
    assert_eq!(UnlockScope::Settings.grace_label(), "15 minutes");
    assert_eq!(UnlockScope::Settings.label(), "Settings");
    assert_eq!(UnlockScope::Settings.dialog_title(), "Unlock settings");
    assert_eq!(
        UnlockScope::Settings.cooldown_dialog_title(),
        "Settings cooldown unlock"
    );
    assert_eq!(UnlockScope::Settings.action_label(), "Unlock Settings");
    assert_eq!(
        UnlockScope::Settings.confirm_action_label(),
        "Confirm Settings Unlock"
    );
    assert_eq!(UnlockScope::Settings.target_phrase(), "settings");
    assert_eq!(UnlockScope::Settings.cli_arg(), "settings");
}

#[test]
fn usage_metering_protects_settings_across_locks_without_starting_enforcement() {
    let now = 1_799_970_000.0;
    let today = today_key(now);
    let tomorrow = now + DAY;

    for lock in [
        LockKind::Random,
        LockKind::Password,
        LockKind::Cooldown,
        LockKind::Restart,
        LockKind::Strict,
        LockKind::Hardcore,
    ] {
        let mut b = block(BlockConfig {
            websites: vec!["reddit.com".into()],
            usage_limit_enabled: true,
            usage_limit_minutes: 30,
            lock,
            protect_until: 0.0,
            ..Default::default()
        });

        // Before any metered usage today, settings are unlocked.
        assert!(!b.usage_metering_protected(now), "{lock:?}");
        assert!(!b.settings_locked(now, "boot-a"), "{lock:?}");
        assert!(
            !b.settings_locked_for_window(now, "boot-a", false),
            "{lock:?}"
        );

        // Partial usage today locks settings without activating window/enforcement/hardcore.
        b.rt.usage_used.insert(today.clone(), 60.0);
        assert!(b.usage_metering_protected(now), "{lock:?}");
        assert!(!b.in_window(now), "{lock:?}");
        assert!(!b.enforcing(now), "{lock:?}");
        assert!(!b.session_locked(now, "boot-a"), "{lock:?}");
        assert!(b.hardcore_until(now).is_none(), "{lock:?}");
        assert!(b.settings_locked(now, "boot-a"), "{lock:?}");
        assert!(
            b.settings_locked_for_window(now, "boot-a", false),
            "{lock:?}"
        );
        assert!(b.locked(now, "boot-a"), "{lock:?}");

        // settings_unlocked_until temporarily lifts metering protection.
        b.rt.settings_unlocked_until = now + 300.0;
        assert!(!b.settings_locked(now, "boot-a"), "{lock:?}");
        assert!(
            !b.settings_locked_for_window(now, "boot-a", false),
            "{lock:?}"
        );
        b.rt.settings_unlocked_until = 0.0;

        // skip_until suppresses metering protection.
        b.rt.skip_until = now + 60.0;
        assert!(!b.usage_metering_protected(now), "{lock:?}");
        assert!(!b.settings_locked(now, "boot-a"), "{lock:?}");
        b.rt.skip_until = 0.0;

        // Next day resets usage_used_today to 0 and unlocks settings.
        assert!(!b.usage_metering_protected(tomorrow), "{lock:?}");
        assert!(!b.settings_locked(tomorrow, "boot-a"), "{lock:?}");
    }

    // LockKind::None is metering-protected (for exit cooldown) but not settings_locked.
    let mut unlocked = block(BlockConfig {
        websites: vec!["reddit.com".into()],
        usage_limit_enabled: true,
        usage_limit_minutes: 30,
        lock: LockKind::None,
        protect_until: 0.0,
        ..Default::default()
    });
    unlocked.rt.usage_used.insert(today.clone(), 60.0);
    assert!(unlocked.usage_metering_protected(now));
    assert!(!unlocked.settings_locked(now, "boot-a"));
    assert!(!unlocked.settings_locked_for_window(now, "boot-a", false));

    // LockKind::Restart respects lock_boot_id across reboot.
    let mut restart = block(BlockConfig {
        websites: vec!["reddit.com".into()],
        usage_limit_enabled: true,
        usage_limit_minutes: 30,
        lock: LockKind::Restart,
        protect_until: 0.0,
        ..Default::default()
    });
    restart.rt.usage_used.insert(today, 60.0);
    restart.rt.lock_boot_id = "boot-a".into();
    assert!(restart.settings_locked(now, "boot-a"));
    assert!(!restart.settings_locked(now, "boot-b"));
    assert!(!restart.settings_locked_for_window(now, "boot-b", false));
}

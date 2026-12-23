use super::super::*;
use super::{block, validate_config_at, weakening_reasons};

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
    assert!(
        b.in_window(now)
            && !b.on_break(now)
            && b.session_locked(now, "boot")
            && b.settings_locked(now, "boot")
    );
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
    assert!(!(b.in_window(now + 4000.0) && !b.on_break(now + 4000.0)));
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
    assert_eq!(old_rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(old_rt.cooldown_unlock_extensions, 0);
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
            !b.settings_locked_for_window(now, "boot-a", false, false),
            "{lock:?}"
        );

        // Partial usage today locks settings without activating window/enforcement/hardcore.
        b.rt.usage_used.insert(today.clone(), 60.0);
        assert!(b.usage_metering_protected(now), "{lock:?}");
        assert!(!b.in_window(now), "{lock:?}");
        assert!(!(b.in_window(now) && !b.on_break(now)), "{lock:?}");
        assert!(!b.session_locked(now, "boot-a"), "{lock:?}");
        assert!(b.hardcore_until(now).is_none(), "{lock:?}");
        assert!(b.settings_locked(now, "boot-a"), "{lock:?}");
        assert!(
            b.settings_locked_for_window(now, "boot-a", false, false),
            "{lock:?}"
        );
        assert!(b.locked(now, "boot-a"), "{lock:?}");

        // settings_unlocked_until temporarily lifts metering protection.
        b.rt.settings_unlocked_until = now + 300.0;
        assert!(!b.settings_locked(now, "boot-a"), "{lock:?}");
        assert!(
            !b.settings_locked_for_window(now, "boot-a", false, false),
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
    assert!(!unlocked.settings_locked_for_window(now, "boot-a", false, false));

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
    assert!(!restart.settings_locked_for_window(now, "boot-b", false, false));
}

#[test]
fn exit_cooldown_deserializes_legacy_f64_and_structured_json() {
    let legacy_json = r#"{
        "session_until": 1700001000.0,
        "exit_cooldowns": {
            "stop": 1700000030.0,
            "update": 1700000045
        }
    }"#;
    let legacy: BlockRuntime = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(
        legacy.exit_cooldowns.get(&ExitCooldownAction::Stop),
        Some(&ExitCooldown {
            until: 1700000030.0,
            first_ready_at: 1700000030.0,
            extensions: 0,
        })
    );
    assert_eq!(
        legacy.exit_cooldowns.get(&ExitCooldownAction::Update),
        Some(&ExitCooldown {
            until: 1700000045.0,
            first_ready_at: 1700000045.0,
            extensions: 0,
        })
    );

    let structured_json = r#"{
        "exit_cooldowns": {
            "stop": { "until": 1700000090.0, "first_ready_at": 1700000030.0, "extensions": 2 },
            "break": { "until": 1700000050.0 }
        }
    }"#;
    let structured: BlockRuntime = serde_json::from_str(structured_json).unwrap();
    assert_eq!(
        structured.exit_cooldowns.get(&ExitCooldownAction::Stop),
        Some(&ExitCooldown {
            until: 1700000090.0,
            first_ready_at: 1700000030.0,
            extensions: 2,
        })
    );
    assert_eq!(
        structured.exit_cooldowns.get(&ExitCooldownAction::Break),
        Some(&ExitCooldown {
            until: 1700000050.0,
            first_ready_at: 1700000050.0,
            extensions: 0,
        })
    );

    let encoded = serde_json::to_string(&structured).unwrap();
    let roundtrip: BlockRuntime = serde_json::from_str(&encoded).unwrap();
    assert_eq!(roundtrip, structured);
}

#[test]
fn cooldown_claim_extension_bounds_and_legacy_runtime_fallback() {
    use super::{
        COOLDOWN_CLAIM_MAX_EXTENSIONS, COOLDOWN_CLAIM_MAX_LIFETIME, COOLDOWN_CLAIM_WINDOW,
    };

    // Legacy runtime JSON without cooldown_unlock_first_ready_at / cooldown_unlock_extensions.
    let legacy_json = r#"{
        "session_until": 1700010000.0,
        "cooldown_unlock_at": 1700000300.0
    }"#;
    let mut rt: BlockRuntime = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(rt.cooldown_unlock_at, 1700000300.0);
    assert_eq!(rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(rt.cooldown_unlock_extensions, 0);
    assert_eq!(rt.cooldown_effective_first_ready_at(), 1700000300.0);
    assert!(!rt.can_extend_cooldown(1700000299.0));
    assert!(rt.can_extend_cooldown(1700000300.0));
    assert!(rt.can_extend_cooldown(1700000300.0 + COOLDOWN_CLAIM_WINDOW - 1.0));
    assert!(!rt.can_extend_cooldown(1700000300.0 + COOLDOWN_CLAIM_WINDOW));

    // Count cap enforced at COOLDOWN_CLAIM_MAX_EXTENSIONS.
    rt.cooldown_unlock_first_ready_at = 1700000300.0;
    rt.cooldown_unlock_extensions = COOLDOWN_CLAIM_MAX_EXTENSIONS;
    assert!(!rt.can_extend_cooldown(1700000300.0 + 10.0));

    // Lifetime cap enforced even when extension count is below the cap.
    rt.cooldown_unlock_extensions = 1;
    let at_lifetime_cap = rt.cooldown_unlock_first_ready_at + COOLDOWN_CLAIM_MAX_LIFETIME;
    rt.cooldown_unlock_at = at_lifetime_cap - 10.0;
    assert!(rt.can_extend_cooldown(at_lifetime_cap - 1.0));
    assert!(!rt.can_extend_cooldown(at_lifetime_cap));

    // clear_cooldown_unlock resets all three fields together.
    assert!(rt.clear_cooldown_unlock());
    assert_eq!(rt.cooldown_unlock_at, 0.0);
    assert_eq!(rt.cooldown_unlock_first_ready_at, 0.0);
    assert_eq!(rt.cooldown_unlock_extensions, 0);
    assert!(!rt.clear_cooldown_unlock());
}

#[test]
fn undo_grace_ends_on_scheduled_and_usage_windows() {
    use super::{MON, ts, ts_in};

    let utc = fixed_zone(0);
    let sched_start_utc = ts_in(2026, 11, MON, 9, 0, &utc);
    let before_utc = sched_start_utc - 10.0;

    let mut b = block(BlockConfig {
        lock: LockKind::Hardcore,
        schedule_enabled: true,
        schedule: vec![[9 * 60, 10 * 60]],
        usage_limit_enabled: true,
        usage_limit_minutes: 30,
        ..Default::default()
    });
    let compiled = CompiledSchedule::new(&b.config.schedule);
    b.rt.session_start = before_utc;
    b.rt.session_until = before_utc + 1800.0;
    // Intentionally leave undo_grace_until past sched_start_utc to verify
    // evaluation-time gating even if the stored timer was not capped.
    b.rt.undo_grace_until = before_utc + STRICT_UNDO_GRACE;

    // Before the scheduled window starts: undo grace is active.
    let mow_before = minute_of_week_in(before_utc, &utc);
    assert!(b.in_undo_grace_in(before_utc, &utc));
    assert!(b.in_undo_grace_at(before_utc, &compiled, mow_before, &utc));

    // At schedule start: undo grace ends immediately.
    let mow_sched = minute_of_week_in(sched_start_utc, &utc);
    assert!(!b.in_undo_grace_in(sched_start_utc, &utc));
    assert!(!b.in_undo_grace_at(sched_start_utc, &compiled, mow_sched, &utc));

    // Same check in the system time zone through Block::in_undo_grace,
    // session_locked, settings_locked, and hardcore_until.
    let sched_start_local = ts(2026, 11, MON, 9, 0);
    let before_local = sched_start_local - 10.0;
    b.rt.session_start = before_local;
    b.rt.session_until = before_local + 1800.0;
    b.rt.undo_grace_until = before_local + STRICT_UNDO_GRACE;

    assert!(b.in_undo_grace(before_local));
    assert!(!b.session_locked(before_local, "boot"));
    assert!(!b.settings_locked(before_local, "boot"));
    assert_eq!(b.hardcore_until(before_local), None);

    assert!(!b.in_undo_grace(sched_start_local));
    assert!(b.session_locked(sched_start_local, "boot"));
    assert!(b.settings_locked(sched_start_local, "boot"));
    assert!(b.hardcore_until(sched_start_local).is_some());

    // Outside any scheduled window, an active daily usage window also ends undo grace.
    let noon_local = ts(2026, 11, MON, 12, 0);
    b.rt.session_start = noon_local;
    b.rt.session_until = noon_local + 1800.0;
    b.rt.undo_grace_until = noon_local + STRICT_UNDO_GRACE;
    assert!(b.in_undo_grace(noon_local));

    b.rt.usage_used.insert(today_key(noon_local), 30.0 * 60.0);
    assert!(b.usage_window(noon_local).is_some());
    assert!(!b.in_undo_grace(noon_local));
    assert!(b.session_locked(noon_local, "boot"));
    assert!(b.settings_locked(noon_local, "boot"));
    assert!(b.hardcore_until(noon_local).is_some());

    // Outside weekly schedules and usage exhaustion, an active one-off session
    // also ends undo grace immediately.
    let one_off_start = ts_in(2026, 11, MON, 15, 0, &utc);
    let before_one_off = one_off_start - 10.0;
    let mut one_off_block = block(BlockConfig {
        lock: LockKind::Hardcore,
        one_off_sessions: vec![[one_off_start, one_off_start + 1800.0]],
        ..Default::default()
    });
    let empty_compiled = CompiledSchedule::new(&one_off_block.config.schedule);
    one_off_block.rt.session_start = before_one_off;
    one_off_block.rt.session_until = before_one_off + 1800.0;
    // Intentionally leave undo_grace_until past one_off_start to verify
    // evaluation-time gating even if the stored timer was not capped.
    one_off_block.rt.undo_grace_until = before_one_off + STRICT_UNDO_GRACE;

    let mow_before_one_off = minute_of_week_in(before_one_off, &utc);
    assert!(one_off_block.in_undo_grace_in(before_one_off, &utc));
    assert!(one_off_block.in_undo_grace_at(
        before_one_off,
        &empty_compiled,
        mow_before_one_off,
        &utc
    ));
    assert!(one_off_block.in_undo_grace(before_one_off));
    assert!(!one_off_block.session_locked(before_one_off, "boot"));
    assert!(!one_off_block.settings_locked(before_one_off, "boot"));
    assert_eq!(one_off_block.hardcore_until(before_one_off), None);

    let mow_one_off = minute_of_week_in(one_off_start, &utc);
    assert!(one_off_block.one_off_window(one_off_start).is_some());
    assert!(!one_off_block.in_undo_grace_in(one_off_start, &utc));
    assert!(!one_off_block.in_undo_grace_at(one_off_start, &empty_compiled, mow_one_off, &utc));
    assert!(!one_off_block.in_undo_grace(one_off_start));
    assert!(one_off_block.session_locked(one_off_start, "boot"));
    assert!(one_off_block.settings_locked(one_off_start, "boot"));
    assert_eq!(
        one_off_block.hardcore_until(one_off_start),
        Some(one_off_start + 1800.0)
    );
}

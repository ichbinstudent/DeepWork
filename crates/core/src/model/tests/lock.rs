use super::*;

const LOCKED: [LockKind; 6] = [
    LockKind::Random,
    LockKind::Password,
    LockKind::Cooldown,
    LockKind::Restart,
    LockKind::Strict,
    LockKind::Hardcore,
];

/// Whether the session and the settings of `b` are locked at `now`.
fn locks(b: &Block, now: f64) -> [bool; 2] {
    let locks = [
        b.session_locked(now, "boot"),
        b.settings_locked(now, "boot"),
    ];
    assert_eq!(b.locked(now, "boot"), locks.contains(&true));
    locks
}

fn locked_block(lock: LockKind, protect_until: f64) -> Block {
    block(make!(BlockConfig, lock: lock, protect_until: protect_until))
}

#[test]
fn session_and_settings_are_unlocked_separately() {
    let mut b = locked_block(LockKind::Random, 0.0);
    let now = 1_000_000.0;
    assert_eq!(locks(&b, now), [false, false]);
    b.rt.session_start = now;
    b.rt.session_until = now + 3600.0;
    assert!(b.enforcing(now));
    assert_eq!(locks(&b, now), [true, true]);
    b.rt.session_unlocked_until = now + 300.0;
    assert_eq!(locks(&b, now), [false, true]);
    b.rt.settings_unlocked_until = now + 900.0;
    assert_eq!(locks(&b, now), [false, false]);
    assert_eq!(locks(&b, now + 400.0), [true, false]);
    assert_eq!(locks(&b, now + 4000.0), [false, false]);
    assert!(!b.enforcing(now + 4000.0));
}

#[test]
fn restart_opens_a_restart_lock() {
    let mut b = locked_block(LockKind::Restart, 0.0);
    b.rt.session_until = 2000.0;
    b.rt.lock_boot_id = "boot-a".into();
    assert!(b.locked(1000.0, "boot-a") && !b.locked(1000.0, "boot-b"));

    let mut b = locked_block(LockKind::Restart, 5000.0);
    b.rt.protect_boot_id = "boot-a".into();
    assert!(b.locked(1000.0, "boot-a") && !b.locked(1000.0, "boot-b"));
    assert!(!b.protection_active(1000.0, "boot-b"));
}

#[test]
fn protection_locks_settings_outside_sessions() {
    let mut b = locked_block(LockKind::Random, 5000.0);
    assert_eq!(locks(&b, 1000.0), [false, true]);
    assert_eq!(locks(&b, 6000.0), [false, false]);
    b.rt.session_unlocked_until = 2000.0;
    assert_eq!(locks(&b, 1500.0), [false, true]);
    b.rt.settings_unlocked_until = 2000.0;
    assert_eq!(locks(&b, 1500.0), [false, false]);
    assert_eq!(locks(&b, 2500.0), [false, true]);
}

#[test]
fn passwords_roundtrip() {
    // Generated, so no password is written into the code.
    let password = random_text(12);
    let hashes = [hash_password(&password), hash_password(&password)];
    assert_ne!(hashes[0], hashes[1]);
    assert!(hashes.iter().all(|h| verify_password(&password, h)));
    assert!(!verify_password(&password[1..], &hashes[0]));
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
fn cooldown_minutes_have_limits_and_shorter_ones_are_weaker() {
    let valid = |minutes: u32| {
        validate_config(make!(BlockConfig, lock: LockKind::Cooldown, cooldown_minutes: minutes))
            .unwrap()
    };
    assert_eq!(valid(1).cooldown_minutes, MIN_COOLDOWN_MINUTES);
    assert_eq!(valid(500).cooldown_minutes, MAX_COOLDOWN_MINUTES);
    assert!(weakening_reasons(&valid(5), &valid(30), false).is_empty());
    assert_eq!(
        weakening_reasons(&valid(30), &valid(5), false),
        ["shorten the cooldown delay"]
    );
    assert!(!LockKind::Cooldown.is_strict());
}

#[test]
fn words_for_what_is_unlocked() {
    let words = |s: UnlockScope| {
        let titles = [s.label(), s.dialog_title(), s.cooldown_dialog_title()];
        let buttons = [s.action_label(), s.confirm_action_label()];
        let rest = [s.target_phrase(), s.cli_arg(), s.grace_label()];
        format!(
            "{}|{}|{}|{}",
            titles.join("|"),
            buttons.join("|"),
            rest.join("|"),
            s.grace_seconds()
        )
    };
    assert_eq!(
        words(UnlockScope::Session),
        "Session|Unlock session|Session cooldown unlock|Unlock Session|Confirm Session Unlock\
         |the running session|session|5 minutes|300"
    );
    assert_eq!(
        words(UnlockScope::Settings),
        "Settings|Unlock settings|Settings cooldown unlock|Unlock Settings|Confirm Settings Unlock\
         |settings|settings|15 minutes|900"
    );
}

#[test]
fn a_used_limit_locks_settings_without_turning_the_block_on() {
    let now = at("16 12:00");
    let limited = |lock| {
        block(make!(
            BlockConfig, websites: ["reddit.com"], usage_limit_enabled: true,
            usage_limit_minutes: 30, lock: lock,
        ))
    };
    let used = r#""usage_used": {"2026-11-16": 60.0}"#;
    for lock in LOCKED {
        let unused = limited(lock);
        assert!(!unused.usage_metering_protected(now), "{lock:?}");
        assert_eq!(locks(&unused, now), [false, false], "{lock:?}");

        let b = with(&unused, "", used);
        assert!(b.usage_metering_protected(now), "{lock:?}");
        assert!(
            !b.in_window(now) && b.hardcore_until(now).is_none(),
            "{lock:?}"
        );
        assert_eq!(locks(&b, now), [false, true], "{lock:?}");
        let unlocked = with(
            &b,
            "",
            &format!(r#""settings_unlocked_until": {}"#, now + 300.0),
        );
        assert_eq!(locks(&unlocked, now), [false, false], "{lock:?}");
        // Neither while it's skipped nor on the next day.
        let skipped = with(&b, "", &format!(r#""skip_until": {}"#, now + 60.0));
        for (b, now) in [(&skipped, now), (&b, now + DAY)] {
            assert!(!b.usage_metering_protected(now), "{lock:?}");
            assert_eq!(locks(b, now), [false, false], "{lock:?}");
        }
    }
    // Without a lock it only has to wait.
    let b = with(&limited(LockKind::None), "", used);
    assert!(b.usage_metering_protected(now));
    assert_eq!(locks(&b, now), [false, false]);
    let restarted = with(
        &limited(LockKind::Restart),
        "",
        &format!(r#"{used}, "lock_boot_id": "old""#),
    );
    assert!(restarted.settings_locked(now, "old"));
    assert_eq!(locks(&restarted, now), [false, false]);
}

/// Older versions wrote less: just the end of a wait, no number of extensions,
/// and one time for both unlocks.
#[test]
fn runtime_state_of_older_versions() {
    let read = |json: &str| serde_json::from_str::<BlockRuntime>(json).unwrap();
    let rt = read(r#"{"session_start": 100.0, "session_until": 500.0, "unlocked_until": 9999.0}"#);
    assert_eq!(
        rt,
        make!(BlockRuntime, session_start: 100.0, session_until: 500.0)
    );

    let rt = read(
        r#"{"exit_cooldowns": {"stop": 30.0, "update": 45, "break": {"until": 50.0},
            "delete": {"until": 90.0, "first_ready_at": 30.0, "extensions": 2}}}"#,
    );
    let expected = [
        (ExitCooldownAction::Stop, ExitCooldown::new(30.0)),
        (
            ExitCooldownAction::Delete,
            ExitCooldown {
                until: 90.0,
                first_ready_at: 30.0,
                extensions: 2,
            },
        ),
        (ExitCooldownAction::Update, ExitCooldown::new(45.0)),
        (ExitCooldownAction::Break, ExitCooldown::new(50.0)),
    ];
    assert_eq!(rt.exit_cooldowns, expected.into());
    assert_eq!(read(&serde_json::to_string(&rt).unwrap()), rt);

    let rt = read(r#"{"cooldown_unlock_at": 300.0}"#);
    assert_eq!(rt, make!(BlockRuntime, cooldown_unlock_at: 300.0));
    assert_eq!(rt.cooldown_effective_first_ready_at(), 300.0);
}

#[test]
fn a_cooldown_unlock_can_be_extended_only_so_often_and_so_long() {
    let can = |at: f64, first: f64, extensions: u32, now: f64| {
        let rt = make!(
            BlockRuntime, cooldown_unlock_at: at, cooldown_unlock_first_ready_at: first,
            cooldown_unlock_extensions: extensions,
        );
        rt.can_extend_cooldown(now)
    };
    assert!(!can(300.0, 0.0, 0, 299.0));
    assert!(can(300.0, 0.0, 0, 300.0) && can(300.0, 0.0, 0, 299.0 + COOLDOWN_CLAIM_WINDOW));
    assert!(!can(300.0, 0.0, 0, 300.0 + COOLDOWN_CLAIM_WINDOW));
    assert!(!can(300.0, 300.0, COOLDOWN_CLAIM_MAX_EXTENSIONS, 310.0));
    let end = 300.0 + COOLDOWN_CLAIM_MAX_LIFETIME;
    assert!(can(end - 10.0, 300.0, 1, end - 1.0));
    assert!(!can(end - 10.0, 300.0, 1, end));

    let mut rt = make!(
        BlockRuntime, cooldown_unlock_at: 1.0, cooldown_unlock_first_ready_at: 1.0,
        cooldown_unlock_extensions: 1,
    );
    assert!(rt.clear_cooldown_unlock());
    assert_eq!(rt, BlockRuntime::default());
    assert!(!rt.clear_cooldown_unlock());
}

/// A strict session can be undone for a moment, but not while the schedule, a
/// planned session or a used up limit would keep the block on.
#[test]
fn undo_ends_when_something_else_keeps_the_block_on() {
    let (nine, noon) = (at("16 09:00"), at("16 12:00"));
    let hardcore = with(&weekly(&[[9, 10]]), r#""lock": "hardcore""#, "");
    let limit = r#""usage_limit_enabled": true, "usage_limit_minutes": 30"#;
    let planned = format!(r#""one_off_sessions": [[{noon}, {}]]"#, noon + 1800.0);
    let used = r#""usage_used": {"2026-11-16": 1800.0}"#;
    for (json, rt, start, on_at, until) in [
        ("", "", nine - 10.0, nine, nine + 3600.0),
        (&planned, "", noon - 10.0, noon, noon + 1800.0),
        (limit, used, noon, noon, at("17 00:00")),
    ] {
        let mut b = with(&hardcore, json, "");
        b.rt.session_start = start;
        b.rt.session_until = start + 1200.0;
        b.rt.undo_grace_until = start + STRICT_UNDO_GRACE;
        assert!(b.in_undo_grace(start));
        assert_eq!(locks(&b, start), [false, false]);
        assert_eq!(b.hardcore_until(start), None);

        let b = with(&b, "", rt);
        assert!(!b.in_undo_grace(on_at), "{json}");
        assert_eq!(locks(&b, on_at), [true, true], "{json}");
        assert_eq!(b.hardcore_until(on_at), Some(until), "{json}");
    }
}

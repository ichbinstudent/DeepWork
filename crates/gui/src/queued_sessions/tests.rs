use deepwork_core::format_time;
use deepwork_core::model::{LockKind, MAX_ONE_OFF_SESSIONS};
use deepwork_core::protocol::BlockStatus;

use super::{QueuedSessionCancelMode, derive_cancel_mode, derive_queued_sessions_state};

fn block_with_sessions(name: &str, sessions: Vec<[f64; 2]>) -> BlockStatus {
    BlockStatus {
        id: "b1".into(),
        config: deepwork_core::model::BlockConfig {
            name: name.into(),
            ..Default::default()
        },
        upcoming_sessions: sessions,
        ..Default::default()
    }
}

#[test]
fn derive_queued_sessions_returns_none_when_empty() {
    let b = block_with_sessions("Deep Work", vec![]);
    assert_eq!(derive_queued_sessions_state(&b), None);
}

#[test]
fn derive_queued_sessions_single_session_unlocked() {
    let s1 = 1_800_000_000.0;
    let e1 = s1 + 3600.0;
    let b = block_with_sessions("Deep Work", vec![[s1, e1]]);

    let state = derive_queued_sessions_state(&b).expect("single session state");
    assert_eq!(state.count, 1);
    assert_eq!(state.extra_count, 0);
    assert_eq!(state.pill_label, format!("Starts {}", format_time(s1)));
    assert_eq!(state.extra_badge, None);
    assert_eq!(state.popover_heading, "Scheduled session");
    assert_eq!(state.editor_heading, "Scheduled one-off sessions");
    assert_eq!(state.cancel_mode, QueuedSessionCancelMode::Direct);
    assert!(
        state
            .button_accessible_label
            .contains("1 scheduled session")
    );
    assert!(state.button_accessible_label.contains("Deep Work"));
    assert!(state.button_tooltip.contains("click to view or cancel"));

    assert_eq!(state.items.len(), 1);
    assert_eq!(state.items[0].start_ts, s1);
    assert_eq!(state.items[0].end_ts, e1);
    assert_eq!(state.items[0].start_label, format_time(s1));
    assert_eq!(state.items[0].duration_label, "1h 00m");
    assert!(
        state.items[0]
            .cancel_accessible_label
            .contains(&format_time(s1))
    );
    assert!(state.items[0].cancel_accessible_label.contains("Deep Work"));
}

#[test]
fn derive_queued_sessions_multiple_sessions_on_active_block() {
    let s1 = 1_800_000_000.0;
    let s2 = s1 + 7200.0;
    let s3 = s1 + 14_400.0;
    let mut b = block_with_sessions(
        "Writing",
        vec![[s1, s1 + 1800.0], [s2, s2 + 5400.0], [s3, s3 + 3600.0]],
    );
    b.active = true;

    let state = derive_queued_sessions_state(&b).expect("multi session state");
    assert_eq!(state.count, 3);
    assert_eq!(state.extra_count, 2);
    assert_eq!(state.pill_label, format!("Starts {}", format_time(s1)));
    assert_eq!(state.extra_badge.as_deref(), Some("+2"));
    assert_eq!(state.popover_heading, "Scheduled sessions (3)");
    assert_eq!(state.editor_heading, "Scheduled one-off sessions (3)");
    assert!(
        state
            .button_accessible_label
            .contains("3 scheduled sessions")
    );
    assert_eq!(state.items.len(), 3);
    assert_eq!(state.items[0].duration_label, "30m");
    assert_eq!(state.items[1].duration_label, "1h 30m");
    assert_eq!(state.items[2].duration_label, "1h 00m");
    assert_eq!(state.items[1].start_ts, s2);
    assert_eq!(state.items[2].start_ts, s3);
}

#[test]
fn derive_queued_sessions_handles_max_one_off_sessions() {
    let base = 1_800_000_000.0;
    let sessions: Vec<[f64; 2]> = (0..MAX_ONE_OFF_SESSIONS)
        .map(|i| {
            let s = base + (i as f64) * 3600.0;
            [s, s + 1800.0]
        })
        .collect();
    let b = block_with_sessions("Study", sessions);

    let state = derive_queued_sessions_state(&b).expect("max sessions state");
    assert_eq!(state.count, MAX_ONE_OFF_SESSIONS);
    assert_eq!(state.extra_count, MAX_ONE_OFF_SESSIONS - 1);
    assert_eq!(
        state.extra_badge.as_deref(),
        Some(format!("+{}", MAX_ONE_OFF_SESSIONS - 1).as_str())
    );
    assert_eq!(state.items.len(), MAX_ONE_OFF_SESSIONS);
}

#[test]
fn derive_cancel_mode_distinguishes_unlocked_interactive_and_strict_locks() {
    let s1 = 1_800_000_000.0;
    let mut b = block_with_sessions("Focus", vec![[s1, s1 + 1800.0]]);

    // Unlocked block allows direct cancellation even if session_locked is set.
    b.session_locked = true;
    assert_eq!(derive_cancel_mode(&b), QueuedSessionCancelMode::Direct);
    b.session_locked = false;

    // Interactive locks prompt for unlock.
    for lock in [LockKind::Password, LockKind::Random, LockKind::Cooldown] {
        b.config.lock = lock;
        b.settings_locked = true;
        b.commitment_locked = false;
        let mode = derive_cancel_mode(&b);
        assert!(
            matches!(mode, QueuedSessionCancelMode::UnlockRequired { .. }),
            "expected UnlockRequired for {lock:?}, got {mode:?}"
        );
        let state = derive_queued_sessions_state(&b).unwrap();
        assert!(
            state.items[0]
                .cancel_accessible_label
                .starts_with("Unlock and cancel"),
            "got: {}",
            state.items[0].cancel_accessible_label
        );

        // Commitment-only lock mentions commitment.
        b.settings_locked = false;
        b.commitment_locked = true;
        let mode = derive_cancel_mode(&b);
        assert!(
            matches!(
                mode,
                QueuedSessionCancelMode::UnlockRequired { ref explanation }
                    if explanation.contains("Committed")
            ),
            "expected committed UnlockRequired for {lock:?}, got {mode:?}"
        );
    }

    // Strict, Hardcore, and Restart locks show non-interactive locked indicator + explanation.
    for lock in [LockKind::Strict, LockKind::Hardcore, LockKind::Restart] {
        b.config.lock = lock;
        b.settings_locked = true;
        b.commitment_locked = false;
        let mode = derive_cancel_mode(&b);
        assert!(
            matches!(
                mode,
                QueuedSessionCancelMode::StrictLocked {
                    indicator: "Locked",
                    ..
                }
            ),
            "expected StrictLocked for {lock:?}, got {mode:?}"
        );
        let state = derive_queued_sessions_state(&b).unwrap();
        assert!(
            state.items[0]
                .locked_accessible_label
                .contains("Cannot cancel"),
            "got: {}",
            state.items[0].locked_accessible_label
        );
    }

    // Protected settings with LockKind::None shows Protected indicator.
    b.config.lock = LockKind::None;
    b.settings_locked = true;
    b.commitment_locked = false;
    b.protected = true;
    assert!(matches!(
        derive_cancel_mode(&b),
        QueuedSessionCancelMode::StrictLocked {
            indicator: "Protected",
            ..
        }
    ));
}

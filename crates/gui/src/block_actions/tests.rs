use deepwork_core::client::ClientError;
use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::{BlockStatus, ErrorCode};

use super::*;

fn active_block(lock: LockKind, session_locked: bool) -> BlockStatus {
    BlockStatus {
        id: "b1".into(),
        config: BlockConfig {
            name: "Focus".into(),
            lock,
            ..Default::default()
        },
        active: true,
        enforcing: true,
        locked: session_locked,
        session_locked,
        settings_locked: session_locked,
        ..Default::default()
    }
}

#[test]
fn is_unlockable_lock_matches_expected_variants() {
    for lock in LockKind::ALL {
        let expected = matches!(
            lock,
            LockKind::Random | LockKind::Password | LockKind::Cooldown
        );
        assert_eq!(is_unlockable_lock(lock), expected, "lock={lock:?}");
    }
}

#[test]
fn break_action_covers_all_transitions_and_boundaries() {
    let now = 1000.0;

    // No allowance configured -> None.
    let mut b = active_block(LockKind::None, false);
    assert_eq!(break_action(&b, now), BreakAction::None);

    // Allowance configured, but less than 60s left -> None.
    b.config.allowance_minutes = 15;
    b.allowance_left = 59.9;
    assert_eq!(break_action(&b, now), BreakAction::None);

    // Exactly 60s left, no cooldown -> Available.
    b.allowance_left = 60.0;
    assert_eq!(
        break_action(&b, now),
        BreakAction::Available {
            allowance_left_secs: 60.0
        }
    );

    // Cooldown boundary: equal to now -> Available.
    b.break_cooldown_until = now;
    assert_eq!(
        break_action(&b, now),
        BreakAction::Available {
            allowance_left_secs: 60.0
        }
    );

    // Active cooldown -> Cooldown with remaining seconds.
    b.break_cooldown_until = now + 125.0;
    assert_eq!(
        break_action(&b, now),
        BreakAction::Cooldown {
            remaining_secs: 125.0
        }
    );

    // Paused takes precedence over cooldown and allowance.
    b.paused = true;
    assert_eq!(break_action(&b, now), BreakAction::EndBreak);

    // Paused with zero allowance still offers EndBreak.
    b.config.allowance_minutes = 0;
    b.allowance_left = 0.0;
    assert_eq!(break_action(&b, now), BreakAction::EndBreak);
}

#[test]
fn stop_action_covers_undo_grace_unlocked_unlockable_cooldown_and_hard_locks() {
    let now = 1000.0;

    // Undo grace overrides both unlocked and locked sessions (including cooldown).
    let mut grace = active_block(LockKind::Strict, true);
    grace.undo_grace_until = now + 30.0;
    assert_eq!(stop_action(&grace, now), StopAction::UndoGrace);

    // Boundary: undo_grace_until == now is no longer in grace.
    grace.undo_grace_until = now;
    assert_eq!(
        stop_action(&grace, now),
        StopAction::LockedUntilEnd {
            until_restart: false
        }
    );

    // Unlocked session -> Stop regardless of configured lock kind.
    for lock in LockKind::ALL {
        let b = active_block(lock, false);
        assert_eq!(stop_action(&b, now), StopAction::Stop, "lock={lock:?}");
    }

    // Unlockable non-cooldown locks -> Unlock(Ready).
    for lock in [LockKind::Random, LockKind::Password] {
        let mut b = active_block(lock, true);
        // Cooldown timestamps on non-cooldown locks are ignored.
        b.cooldown_claim_until = now + 60.0;
        b.cooldown_unlock_at = now + 120.0;
        assert_eq!(
            stop_action(&b, now),
            StopAction::Unlock(UnlockActionState::Ready),
            "lock={lock:?}"
        );
    }

    // Cooldown lock states: Ready -> CooldownPending -> CooldownClaim.
    let mut cd = active_block(LockKind::Cooldown, true);
    assert_eq!(
        stop_action(&cd, now),
        StopAction::Unlock(UnlockActionState::Ready)
    );

    // Crossing cooldown_unlock_at before the daemon updates cooldown_claim_until -> CooldownClaim.
    cd.cooldown_unlock_at = now;
    assert_eq!(
        stop_action(&cd, now),
        StopAction::Unlock(UnlockActionState::CooldownClaim)
    );

    // Once the derived 5-minute claim window has elapsed -> Ready.
    cd.cooldown_unlock_at = now - deepwork_core::model::COOLDOWN_CLAIM_WINDOW;
    assert_eq!(
        stop_action(&cd, now),
        StopAction::Unlock(UnlockActionState::Ready)
    );

    cd.cooldown_unlock_at = now + 300.0;
    assert_eq!(
        stop_action(&cd, now),
        StopAction::Unlock(UnlockActionState::CooldownPending)
    );

    // Claim window takes precedence over pending timestamp.
    cd.cooldown_claim_until = now + 60.0;
    assert_eq!(
        stop_action(&cd, now),
        StopAction::Unlock(UnlockActionState::CooldownClaim)
    );

    // Claim window expired, no pending -> Ready.
    cd.cooldown_claim_until = now;
    cd.cooldown_unlock_at = 0.0;
    assert_eq!(
        stop_action(&cd, now),
        StopAction::Unlock(UnlockActionState::Ready)
    );

    // Non-unlockable locks -> LockedUntilEnd with until_restart flag.
    assert_eq!(
        stop_action(&active_block(LockKind::Restart, true), now),
        StopAction::LockedUntilEnd {
            until_restart: true
        }
    );
    for lock in [LockKind::Strict, LockKind::Hardcore, LockKind::None] {
        assert_eq!(
            stop_action(&active_block(lock, true), now),
            StopAction::LockedUntilEnd {
                until_restart: false
            },
            "lock={lock:?}"
        );
    }
}

#[test]
fn classify_offline_error_maps_all_client_error_variants() {
    assert_eq!(
        classify_offline_error(None),
        OfflineCategory::ServiceNotRunning
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::ServiceNotRunning)),
        OfflineCategory::ServiceNotRunning
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::PermissionDenied)),
        OfflineCategory::PermissionDenied
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::SpoofedService)),
        OfflineCategory::PipeSpoofed
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::Protocol("bad json".into()))),
        OfflineCategory::Protocol("bad json")
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::Unavailable("timed out".into()))),
        OfflineCategory::Unavailable("timed out")
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::Refused {
            message: "busy".into(),
            code: None,
        })),
        OfflineCategory::Unavailable("busy")
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::Refused {
            message: "nope".into(),
            code: Some(ErrorCode::Unauthorized),
        })),
        OfflineCategory::PermissionDenied
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::Unavailable(
            "the service isn't running. Is DeepWork installed?".into()
        ))),
        OfflineCategory::ServiceNotRunning
    );
    assert_eq!(
        classify_offline_error(Some(&ClientError::Unavailable(
            "you aren't allowed to connect to it".into()
        ))),
        OfflineCategory::PermissionDenied
    );
}

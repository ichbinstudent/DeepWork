//! Pure view-model helpers for active-block actions and daemon offline
//! classification, shared across the tray menu, dashboard, window, and editor.
//!
//! Kept free of GTK/libadwaita dependencies so all state transitions can be
//! unit-tested without a display server.

use deepwork_core::client::{ClientError, OfflineKind};
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, CooldownPhase};

/// Whether `lock` can be lifted early through an interactive unlock flow.
pub fn is_unlockable_lock(lock: LockKind) -> bool {
    matches!(
        lock,
        LockKind::Random | LockKind::Password | LockKind::Cooldown
    )
}

/// Break action available for an active block at timestamp `now`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BreakAction {
    /// The block is currently paused on a manual break and can be resumed.
    EndBreak,
    /// Break allowance remains, but the post-break cooldown has not elapsed.
    Cooldown { remaining_secs: f64 },
    /// A manual break can be started now with the remaining daily allowance.
    Available { allowance_left_secs: f64 },
    /// No break action is available for this block.
    None,
}

/// Derive the break action for an active block at timestamp `now`.
pub fn break_action(b: &BlockStatus, now: f64) -> BreakAction {
    if b.paused {
        BreakAction::EndBreak
    } else if b.config.allowance_minutes > 0 && b.allowance_left >= 60.0 {
        if b.break_cooldown_until > now {
            BreakAction::Cooldown {
                remaining_secs: b.break_cooldown_until - now,
            }
        } else {
            BreakAction::Available {
                allowance_left_secs: b.allowance_left,
            }
        }
    } else {
        BreakAction::None
    }
}

/// Interactive unlock sub-state for a session-locked unlockable block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlockActionState {
    /// Ready to start an unlock attempt (random code, password, or cooldown request).
    Ready,
    /// A cooldown unlock request is in progress and waiting out its timer.
    CooldownPending,
    /// The cooldown timer elapsed and the claim window is currently open.
    CooldownClaim,
}

/// Primary stop/undo/unlock action for an active block at timestamp `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopAction {
    /// Within the short post-start undo grace window.
    UndoGrace,
    /// Session is not locked and can be stopped directly.
    Stop,
    /// Session is locked with an unlockable lock kind.
    Unlock(UnlockActionState),
    /// Session is locked with a non-unlockable lock kind (`Strict`, `Hardcore`, `Restart`).
    LockedUntilEnd { until_restart: bool },
}

/// Derive the stop/undo/unlock action for an active block at timestamp `now`.
pub fn stop_action(b: &BlockStatus, now: f64) -> StopAction {
    if b.undo_grace_until > now {
        StopAction::UndoGrace
    } else if !b.session_locked {
        StopAction::Stop
    } else if is_unlockable_lock(b.config.lock) {
        let state = if b.config.lock == LockKind::Cooldown {
            match b.cooldown_phase(now) {
                CooldownPhase::Claimable { .. } => UnlockActionState::CooldownClaim,
                CooldownPhase::Pending { .. } => UnlockActionState::CooldownPending,
                CooldownPhase::Idle => UnlockActionState::Ready,
            }
        } else {
            UnlockActionState::Ready
        };
        StopAction::Unlock(state)
    } else {
        StopAction::LockedUntilEnd {
            until_restart: b.config.lock == LockKind::Restart,
        }
    }
}

/// GUI-level classification of why the daemon cannot be reached or used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineCategory<'a> {
    ServiceNotRunning,
    PermissionDenied,
    PipeSpoofed,
    Protocol(&'a str),
    Unavailable(&'a str),
}

/// Classify a daemon connection or protocol error for offline GUI surfaces.
pub fn classify_offline_error(error: Option<&ClientError>) -> OfflineCategory<'_> {
    let Some(err) = error else {
        return OfflineCategory::ServiceNotRunning;
    };
    match err.offline_kind() {
        OfflineKind::ServiceStopped => OfflineCategory::ServiceNotRunning,
        OfflineKind::PermissionDenied => OfflineCategory::PermissionDenied,
        OfflineKind::PipeSpoofed => OfflineCategory::PipeSpoofed,
        OfflineKind::Other => match err {
            ClientError::Protocol(detail) => OfflineCategory::Protocol(detail.as_str()),
            ClientError::Unavailable(detail)
            | ClientError::Refused {
                message: detail, ..
            } => OfflineCategory::Unavailable(detail.as_str()),
            ClientError::ServiceNotRunning => OfflineCategory::ServiceNotRunning,
            ClientError::PermissionDenied => OfflineCategory::PermissionDenied,
            ClientError::SpoofedService => OfflineCategory::PipeSpoofed,
        },
    }
}

#[cfg(test)]
mod tests;

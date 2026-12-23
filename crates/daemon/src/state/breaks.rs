use deepwork_core::model::{Block, ExitCooldownAction, LockKind, today_key};
use deepwork_core::protocol::ErrorCode;

use super::warnings::WarningKind;
use super::{Daemon, R, RequestError, seconds_text};

/// Minimum allowance debited per break (prevents 1-second peeks from
/// stretching a small allowance indefinitely).
pub(super) const MIN_BREAK_CHARGE: f64 = 60.0;
/// Cooldown between consecutive breaks on Strict and Hardcore blocks.
pub(super) const LOCKED_BREAK_COOLDOWN: f64 = 5.0 * 60.0;

pub(super) fn has_break_cooldown(lock: LockKind) -> bool {
    matches!(lock, LockKind::Strict | LockKind::Hardcore)
}

pub(super) fn effective_break_cooldown_until(b: &Block, now: f64) -> f64 {
    let mut until = b.rt.break_cooldown_until;
    if b.rt.pause_until != 0.0 && b.rt.pause_until <= now && has_break_cooldown(b.config.lock) {
        until = until.max(b.rt.pause_until + LOCKED_BREAK_COOLDOWN);
    }
    if until > now { until } else { 0.0 }
}

impl Daemon {
    pub(super) fn take_break(&mut self, id: &str, minutes: u32, now: f64) -> R<f64> {
        self.check_not_frozen(now)?;
        let b = self.block_mut(id)?;
        if b.config.allowance_minutes == 0 {
            return Err("This block has no break allowance".into());
        }
        if !b.in_window(now) {
            return Err("This block isn't running".into());
        }
        if b.paused(now) {
            return Err("You're already on a break".into());
        }
        let cooldown_until = effective_break_cooldown_until(b, now);
        if cooldown_until > now {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "Wait {} before taking another break.",
                    seconds_text(cooldown_until - now)
                ),
            ));
        }
        let left = b.allowance_left(now);
        if left < MIN_BREAK_CHARGE {
            return Err("You've used today's allowance".into());
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Break, "Taking a break from", now)?;
        let b = self.block_mut(id)?;
        let grant = (minutes.max(1) as f64 * 60.0).min(left);
        let key = today_key(now);
        b.rt.pause_until = now + grant;
        b.rt.pause_grant = grant;
        b.rt.pause_key = key.clone();
        *b.rt.allowance_used.entry(key).or_default() += grant;
        self.runtime_dirty = true;
        self.plan_dirty = true;
        self.sent_warnings
            .retain(|k| !(k.block_id == id && k.kind == WarningKind::BreakEnd));
        Ok(grant)
    }

    pub(super) fn end_break(&mut self, id: &str, now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        if b.paused(now) {
            let remaining = (b.rt.pause_until - now).max(0.0);
            let refund = if b.rt.pause_grant > 0.0 {
                remaining.min((b.rt.pause_grant - MIN_BREAK_CHARGE).max(0.0))
            } else {
                remaining
            };
            let key = if b.rt.pause_key.is_empty() {
                today_key(now)
            } else {
                b.rt.pause_key.clone()
            };
            let used = b.rt.allowance_used.entry(key).or_default();
            *used = (*used - refund).max(0.0);
            b.rt.pause_until = 0.0;
            b.rt.pause_grant = 0.0;
            b.rt.pause_key.clear();
            if has_break_cooldown(b.config.lock) {
                b.rt.break_cooldown_until =
                    b.rt.break_cooldown_until.max(now + LOCKED_BREAK_COOLDOWN);
            }
            self.runtime_dirty = true;
            self.plan_dirty = true;
            self.sent_warnings
                .retain(|k| !(k.block_id == id && k.kind == WarningKind::BreakEnd));
        }
        Ok(())
    }
}

/// When a block currently on a manual or pomodoro break is scheduled to resume.
pub(super) fn break_resume_time(
    b: &Block,
    now: f64,
    window: Option<(f64, f64)>,
    non_manual_active: bool,
) -> Option<f64> {
    let manual = b.paused(now).then_some(b.rt.pause_until);
    let pomodoro = b
        .pomodoro_for_window_scoped(now, window, non_manual_active)
        .and_then(|(on_break, left)| on_break.then_some(now + left));
    match (manual, pomodoro) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

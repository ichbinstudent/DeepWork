use deepwork_core::model::{Block, ExitCooldownAction, LockKind, today_key};
use deepwork_core::protocol::ErrorCode;

use super::warnings::WarningKind;
use super::{Daemon, R, refuse, seconds_text, upcoming};

/// Minimum allowance debited per break (prevents 1-second peeks from
/// stretching a small allowance indefinitely).
pub(super) const MIN_BREAK_CHARGE: f64 = 60.0;
/// Cooldown between consecutive breaks on Strict and Hardcore blocks.
pub(super) const LOCKED_BREAK_COOLDOWN: f64 = 5.0 * 60.0;

pub(super) fn has_break_cooldown(lock: LockKind) -> bool {
    lock.is_strict()
}

pub(super) fn effective_break_cooldown_until(b: &Block, now: f64) -> f64 {
    let mut until = b.rt.break_cooldown_until;
    if b.rt.pause_until != 0.0 && b.rt.pause_until <= now && has_break_cooldown(b.config.lock) {
        until = until.max(b.rt.pause_until + LOCKED_BREAK_COOLDOWN);
    }
    upcoming(until, now)
}

impl Daemon {
    pub(super) fn take_break(&mut self, id: &str, minutes: u32, now: f64) -> R<f64> {
        self.check_not_frozen(now)?;
        let b = self.find_block(id)?;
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
            let wait = seconds_text(cooldown_until - now);
            return refuse(
                ErrorCode::Locked,
                format!("Wait {wait} before taking another break."),
            );
        }
        let left = b.allowance_left(now);
        if left < MIN_BREAK_CHARGE {
            return Err("You've used today's allowance".into());
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Break, "Taking a break from", now)?;
        let rt = &mut self.block_mut(id)?.rt;
        let grant = (minutes.max(1) as f64 * 60.0).min(left);
        let day = today_key(now);
        rt.pause_until = now + grant;
        rt.pause_grant = grant;
        rt.pause_key.clone_from(&day);
        *rt.allowance_used.entry(day).or_default() += grant;
        self.runtime_changed();
        self.forget_warnings(id, WarningKind::BreakEnd);
        Ok(grant)
    }

    pub(super) fn end_break(&mut self, id: &str, now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        if !b.paused(now) {
            return Ok(());
        }
        let rt = &mut b.rt;
        let mut refund = rt.pause_until - now;
        if rt.pause_grant > 0.0 {
            refund = refund.min((rt.pause_grant - MIN_BREAK_CHARGE).max(0.0));
        }
        let day = match rt.pause_key.is_empty() {
            true => today_key(now),
            false => rt.pause_key.clone(),
        };
        let used = rt.allowance_used.entry(day).or_default();
        *used = (*used - refund).max(0.0);
        rt.end_pause();
        if has_break_cooldown(b.config.lock) {
            rt.break_cooldown_until = rt.break_cooldown_until.max(now + LOCKED_BREAK_COOLDOWN);
        }
        self.runtime_changed();
        self.forget_warnings(id, WarningKind::BreakEnd);
        Ok(())
    }
}

/// When a block currently on a manual or pomodoro break is scheduled to resume.
pub(super) fn break_resume_time(b: &Block, now: f64) -> Option<f64> {
    let manual = b.paused(now).then_some(b.rt.pause_until);
    let pomodoro = b.pomodoro_detail(now).filter(|p| p.phase.is_break());
    let ends = [manual, pomodoro.map(|p| now + p.seconds_until_switch)];
    ends.into_iter().flatten().reduce(f64::max)
}

use deepwork_core::model::{
    ExitCooldownAction, MAX_SCHEDULE_PAUSE_DAYS, MAX_SCHEDULE_PAUSE_SECONDS, minute_of_week_in,
    schedule_window_in,
};
use deepwork_core::protocol::ErrorCode;

use super::blocks::commitment_locked_error;
use super::warnings::WarningKind;
use super::{Daemon, R, RequestError};

impl Daemon {
    pub(super) fn pause_schedule(&mut self, id: &str, until: f64, now: f64) -> R<()> {
        if !until.is_finite() || until <= now {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Pick a future date and time to pause the schedule until",
            ));
        }
        if until > now + MAX_SCHEDULE_PAUSE_SECONDS {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!("Schedules can be paused for at most {MAX_SCHEDULE_PAUSE_DAYS} days"),
            ));
        }
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            if !b.config.schedule_enabled || b.config.schedule.is_empty() {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    format!("“{}” does not have an active schedule", b.config.name),
                ));
            }
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            if b.settings_locked_for_window(now, &boot, in_window, in_undo_grace)
                || b.session_locked_for_window(now, &boot, in_window, in_undo_grace)
            {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!("“{}” is locked. Unlock it first.", b.config.name),
                ));
            }
            if let Some(start) =
                self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            {
                return Err(commitment_locked_error(&b.config, "paused", start, now));
            }
        }
        self.require_exit_cooldown(
            id,
            ExitCooldownAction::SchedulePause,
            "Pausing the schedule for",
            now,
        )?;
        let b = self.block_mut(id)?;
        b.rt.schedule_paused_until = until;
        self.sent_warnings
            .retain(|k| !(k.block_id == id && k.kind == WarningKind::Schedule));
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn skip_next_schedule(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let target_end = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            if !b.config.schedule_enabled || b.config.schedule.is_empty() {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    format!("“{}” does not have an active schedule", b.config.name),
                ));
            }
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            if b.settings_locked_for_window(now, &boot, in_window, in_undo_grace)
                || b.session_locked_for_window(now, &boot, in_window, in_undo_grace)
            {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!("“{}” is locked. Unlock it first.", b.config.name),
                ));
            }
            if let Some(start) =
                self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            {
                return Err(commitment_locked_error(&b.config, "skipped", start, now));
            }
            let compiled = self.compiled_schedules.get(id);
            let current_sched = match compiled {
                Some(c) => b.sched_window_at(now, c, mow),
                None => b.sched_window_in(now, &zone),
            };
            if let Some((_, end)) = current_sched {
                end
            } else {
                let next_start = match compiled {
                    Some(c) => b.next_weekly_sched_start_at(now, c, mow, &zone),
                    None => b.next_weekly_sched_start_in(now, &zone),
                };
                let Some(start) = next_start else {
                    return Err(RequestError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "“{}” has no upcoming scheduled window to skip",
                            b.config.name
                        ),
                    ));
                };
                // Probe 1 second inside the window (every normalized range is >= 60s)
                // to avoid floating-point boundary rounding at the exact start edge.
                let probe = start + 1.0;
                let window = match compiled {
                    Some(c) => c.window_in(probe, &zone),
                    None => schedule_window_in(&b.config.schedule, probe, &zone),
                };
                let Some((_, end)) = window else {
                    return Err(RequestError::new(
                        ErrorCode::InvalidInput,
                        format!(
                            "“{}” has no upcoming scheduled window to skip",
                            b.config.name
                        ),
                    ));
                };
                end
            }
        };
        let target_end = target_end.min(now + MAX_SCHEDULE_PAUSE_SECONDS);
        if !target_end.is_finite() || target_end <= now {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Could not determine the end of the next scheduled window",
            ));
        }
        self.require_exit_cooldown(
            id,
            ExitCooldownAction::SchedulePause,
            "Skipping the schedule for",
            now,
        )?;
        let b = self.block_mut(id)?;
        b.rt.schedule_paused_until = b.rt.schedule_paused_until.max(target_end);
        self.sent_warnings
            .retain(|k| !(k.block_id == id && k.kind == WarningKind::Schedule));
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn resume_schedule(&mut self, id: &str) -> R<()> {
        let b = self.block_mut(id)?;
        b.rt.schedule_paused_until = 0.0;
        b.rt.skip_until = 0.0;
        self.sent_warnings
            .retain(|k| !(k.block_id == id && k.kind == WarningKind::Schedule));
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }
}

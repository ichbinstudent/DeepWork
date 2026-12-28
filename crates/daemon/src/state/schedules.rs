use deepwork_core::model::{
    Block, ExitCooldownAction, MAX_SCHEDULE_PAUSE_DAYS, MAX_SCHEDULE_PAUSE_SECONDS, schedule_window,
};

use super::sessions::locked_first;
use super::warnings::WarningKind;
use super::{Daemon, R};

impl Daemon {
    fn check_schedule_mutable(&self, id: &str, action: &str, now: f64) -> R<&Block> {
        self.check_not_frozen(now)?;
        let b = self.find_block(id)?;
        if !b.config.schedule_enabled || b.config.schedule.is_empty() {
            return Err(format!("“{}” does not have an active schedule", b.config.name).into());
        }
        if b.locked(now, &self.boot_id) {
            return locked_first(b);
        }
        self.check_not_committed(b, action, now)?;
        Ok(b)
    }

    fn override_schedule(&mut self, id: &str, until: f64, what: &str, now: f64) -> R<()> {
        self.require_exit_cooldown(id, ExitCooldownAction::SchedulePause, what, now)?;
        self.block_mut(id)?.rt.schedule_paused_until = until;
        self.schedule_override_changed(id);
        Ok(())
    }

    pub(super) fn schedule_override_changed(&mut self, id: &str) {
        self.forget_warnings(id, WarningKind::Schedule);
        self.runtime_changed();
    }

    pub(super) fn pause_schedule(&mut self, id: &str, until: f64, now: f64) -> R<()> {
        if !until.is_finite() || until <= now {
            return Err("Pick a future date and time to pause the schedule until".into());
        }
        if until > now + MAX_SCHEDULE_PAUSE_SECONDS {
            let days = MAX_SCHEDULE_PAUSE_DAYS;
            return Err(format!("Schedules can be paused for at most {days} days").into());
        }
        self.check_schedule_mutable(id, "paused", now)?;
        self.override_schedule(id, until, "Pausing the schedule for", now)
    }

    pub(super) fn skip_next_schedule(&mut self, id: &str, now: f64) -> R<()> {
        let b = self.check_schedule_mutable(id, "skipped", now)?;
        let next = || {
            let start = b.next_weekly_sched_start(now)?;
            schedule_window(&b.config.schedule, start + 1.0)
        };
        let Some((_, end)) = b.sched_window(now).or_else(next) else {
            let name = &b.config.name;
            return Err(format!("“{name}” has no upcoming scheduled window to skip").into());
        };
        let until = end.min(now + MAX_SCHEDULE_PAUSE_SECONDS);
        let until = until.max(b.rt.schedule_paused_until);
        self.override_schedule(id, until, "Skipping the schedule for", now)
    }

    pub(super) fn resume_schedule(&mut self, id: &str) -> R<()> {
        let rt = &mut self.block_mut(id)?.rt;
        (rt.schedule_paused_until, rt.skip_until) = (0.0, 0.0);
        self.schedule_override_changed(id);
        Ok(())
    }
}

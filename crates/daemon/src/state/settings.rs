use deepwork_core::model::{
    CompiledSchedule, EXIT_COOLDOWN_GRACE, EXIT_COOLDOWN_SECONDS, MAX_WARNING_MINUTES, Settings,
    TimeZone, current_zone, freeze_schedule_weakening, minute_of_week_in, settings_weakening,
    validate_settings,
};
use deepwork_core::protocol::{
    ErrorCode, FreezeBlockGuard, FreezeBlockGuardReason, FreezeGuardStatus,
};

use super::blocks::commitment_weakening_error;
use super::warnings::WarningKind;
use super::{Daemon, MAX_FREEZE_MINUTES, R, RequestError, join_human, seconds_text};

/// Minimum lead time (minutes) before a scheduled freeze starts during which
/// weakening or skipping the freeze schedule requires an exit cooldown.
const MIN_FREEZE_GUARD_MINUTES: u32 = 15;

impl Daemon {
    fn freeze_guard_window_seconds(&self) -> f64 {
        let max_warning = self
            .p
            .settings
            .warning_minutes
            .iter()
            .copied()
            .filter(|&m| m > 0 && m <= MAX_WARNING_MINUTES)
            .max()
            .unwrap_or(0);
        max_warning.max(MIN_FREEZE_GUARD_MINUTES) as f64 * 60.0
    }

    fn freeze_imminent_at(&self, now: f64, zone: &TimeZone, mow: f64) -> bool {
        let Some((start, _)) = self.next_scheduled_freeze_window(now, zone, mow) else {
            return false;
        };
        let remaining = start - now;
        remaining > 0.0 && remaining <= self.freeze_guard_window_seconds()
    }

    fn freeze_imminent(&self, now: f64) -> bool {
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        self.freeze_imminent_at(now, &zone, mow)
    }

    fn blocking_block_for_freeze(
        &self,
        include_session_lock: bool,
        now: f64,
        zone: &TimeZone,
        mow: f64,
    ) -> Option<FreezeBlockGuard> {
        if let Some(b) = self.p.blocks.iter().find(|b| {
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, zone);
            self.block_settings_locked_at(b, now, mow, zone, in_window, in_undo_grace)
                || (include_session_lock
                    && b.session_locked_for_window(now, &self.boot_id, in_window, in_undo_grace))
        }) {
            return Some(FreezeBlockGuard {
                block_name: b.config.name.clone(),
                reason: FreezeBlockGuardReason::Locked,
            });
        }
        if let Some(b) = self.p.blocks.iter().find(|b| {
            self.block_window_at(b, now, mow).is_some() || b.usage_metering_protected_in(now, zone)
        }) {
            return Some(FreezeBlockGuard {
                block_name: b.config.name.clone(),
                reason: FreezeBlockGuardReason::Active,
            });
        }
        None
    }

    pub(super) fn freeze_guard_status_at(
        &self,
        now: f64,
        zone: &TimeZone,
        mow: f64,
    ) -> FreezeGuardStatus {
        if !self.caps.freeze || !self.p.settings.freeze_schedule_enabled {
            return FreezeGuardStatus::default();
        }
        FreezeGuardStatus {
            weaken_blocked_by: self.blocking_block_for_freeze(false, now, zone, mow),
            skip_blocked_by: self.blocking_block_for_freeze(true, now, zone, mow),
            imminent_cooldown_required: self.freeze_imminent_at(now, zone, mow),
        }
    }

    fn require_freeze_exit_cooldown(&mut self, action_desc: &str, now: f64) -> R<()> {
        if !self.freeze_imminent(now) {
            return Ok(());
        }
        let until = self.p.freeze_exit_cooldown_until;
        if until > 0.0 && now >= until && now <= until + EXIT_COOLDOWN_GRACE {
            self.p.freeze_exit_cooldown_until = 0.0;
            self.runtime_dirty = true;
            return Ok(());
        }
        if until == 0.0 || now > until + EXIT_COOLDOWN_GRACE {
            self.p.freeze_exit_cooldown_until = now + EXIT_COOLDOWN_SECONDS;
            self.runtime_dirty = true;
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!(
                    "{action_desc} requires a {}-second cooldown. Try again in {}.",
                    EXIT_COOLDOWN_SECONDS as u64,
                    seconds_text(EXIT_COOLDOWN_SECONDS)
                ),
            ));
        }
        let remaining = until - now;
        Err(RequestError::new(
            ErrorCode::Cooldown,
            format!(
                "Freeze schedule cooldown active. Try again in {}.",
                seconds_text(remaining)
            ),
        ))
    }

    fn check_no_blocking_blocks(
        &self,
        action: &str,
        include_session_lock: bool,
        now: f64,
        zone: &TimeZone,
        mow: f64,
    ) -> R<()> {
        if let Some(guard) = self.blocking_block_for_freeze(include_session_lock, now, zone, mow) {
            let msg = match guard.reason {
                FreezeBlockGuardReason::Locked | FreezeBlockGuardReason::Unknown => format!(
                    "“{}” is locked, so you can't {action} right now.",
                    guard.block_name
                ),
                FreezeBlockGuardReason::Active => format!(
                    "“{}” is currently active, so you can't {action} right now.",
                    guard.block_name
                ),
            };
            return Err(RequestError::new(ErrorCode::Locked, msg));
        }
        Ok(())
    }

    pub(super) fn check_settings_change(&mut self, settings: &Settings, now: f64) -> R<()> {
        if !self.caps.freeze
            && (settings.freeze_schedule_enabled
                || settings.freeze_schedule != self.p.settings.freeze_schedule)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Freeze isn't available on {} yet", self.caps.os),
            ));
        }
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let frozen = self.is_frozen(now);
        let reasons = settings_weakening(&self.p.settings, settings);
        if !reasons.is_empty() {
            let action = join_human(&reasons);
            self.check_no_blocking_blocks(&action, false, now, &zone, mow)?;
            if frozen {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    "Settings can't be relaxed during a freeze",
                ));
            }
        }
        if settings.commitment_horizon_minutes() < self.p.settings.commitment_horizon_minutes()
            && let Some((b, start)) = self.p.blocks.iter().find_map(|b| {
                let in_window = self.block_window_at(b, now, mow).is_some();
                let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
                self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
                    .map(|start| (b, start))
            })
        {
            return Err(commitment_weakening_error(
                &b.config,
                &["shorten the advance warning horizon"],
                start,
                now,
            ));
        }
        let freeze_reasons = freeze_schedule_weakening(&self.p.settings, settings);
        if !freeze_reasons.is_empty() {
            let action = join_human(&freeze_reasons);
            self.check_no_blocking_blocks(&action, false, now, &zone, mow)?;
            if frozen {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!("You can't {action} during a freeze."),
                ));
            }
            self.require_freeze_exit_cooldown("Weakening the freeze schedule", now)?;
        }
        Ok(())
    }

    pub(super) fn set_settings(&mut self, settings: Settings, now: f64) -> R<()> {
        let settings = validate_settings(settings).map_err(|e| e.0)?;
        self.check_settings_change(&settings, now)?;
        let schedule_changed = settings.freeze_schedule != self.p.settings.freeze_schedule
            || settings.freeze_schedule_enabled != self.p.settings.freeze_schedule_enabled;
        self.p.settings = settings;
        if schedule_changed {
            self.compiled_freeze_schedule = CompiledSchedule::new(&self.p.settings.freeze_schedule);
            self.sent_warnings
                .retain(|k| k.kind != WarningKind::FreezeStarting);
        }
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn freeze(&mut self, minutes: u32, now: f64) -> R<()> {
        if !self.caps.freeze {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Freeze isn't available on {} yet", self.caps.os),
            ));
        }
        if minutes == 0 || minutes > MAX_FREEZE_MINUTES {
            return Err("Freeze for between 1 minute and 12 hours".into());
        }
        self.p.frozen_until = self.p.frozen_until.max(now + minutes as f64 * 60.0);
        for b in &mut self.p.blocks {
            b.rt.exit_cooldowns.clear();
            b.clear_cooldown_unlock();
        }
        self.announced_cooldowns.clear();
        self.runtime_dirty = true;
        self.plan_dirty = true;
        self.push_event(
            now,
            "frozen",
            "Frozen".into(),
            "Your computer will stay locked until the timer ends.".into(),
        );
        Ok(())
    }

    pub(super) fn skip_next_freeze(&mut self, now: f64) -> R<f64> {
        if !self.caps.freeze {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Freeze isn't available on {} yet", self.caps.os),
            ));
        }
        if self.is_frozen(now) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "Can't skip a freeze that is already active",
            ));
        }
        if !self.p.settings.freeze_schedule_enabled || self.compiled_freeze_schedule.is_empty() {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "No scheduled freeze is enabled",
            ));
        }
        if self.p.freeze_skip_until > now {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "The next scheduled freeze is already skipped",
            ));
        }
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        self.check_no_blocking_blocks("skip the next freeze", true, now, &zone, mow)?;
        let Some((_, end)) = self.next_scheduled_freeze_window(now, &zone, mow) else {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "No upcoming scheduled freeze found",
            ));
        };
        self.require_freeze_exit_cooldown("Skipping the next freeze", now)?;
        self.p.freeze_skip_until = end;
        self.sent_warnings
            .retain(|k| k.kind != WarningKind::FreezeStarting);
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(end)
    }

    pub(super) fn resume_freeze_schedule(&mut self) -> R<()> {
        if !self.caps.freeze {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Freeze isn't available on {} yet", self.caps.os),
            ));
        }
        self.p.freeze_skip_until = 0.0;
        self.sent_warnings
            .retain(|k| k.kind != WarningKind::FreezeStarting);
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }
}

use deepwork_core::model::{
    EXIT_COOLDOWN_SECONDS, ExitCooldown, Settings, freeze_schedule_weakening, settings_weakening,
    validate_settings,
};
use deepwork_core::protocol::{
    ErrorCode, FreezeBlockGuard, FreezeBlockGuardReason, FreezeGuardStatus,
};

use super::blocks::commitment_weakening_error;
use super::sessions::exit_cooldown_needed;
use super::{Daemon, MAX_FREEZE_MINUTES, R, join_human, refuse, seconds_text};

/// Minimum lead time (minutes) before a scheduled freeze starts during which
/// weakening or skipping the freeze schedule requires an exit cooldown.
const MIN_FREEZE_GUARD_MINUTES: u32 = 15;

impl Daemon {
    /// Whether a scheduled freeze starts soon: within the longest time to warn.
    pub(super) fn freeze_imminent(&self, now: f64) -> bool {
        let minutes = self
            .warning_leads()
            .into_iter()
            .fold(MIN_FREEZE_GUARD_MINUTES, u32::max);
        let next = self.next_scheduled_freeze(now);
        next.is_some_and(|(start, _)| start - now <= minutes as f64 * 60.0)
    }

    /// The block that keeps the freeze schedule from being changed: a locked
    /// one, or else one that is on.
    fn freeze_blocker(&self, include_session_lock: bool, now: f64) -> Option<FreezeBlockGuard> {
        let blocks = &self.p.blocks;
        let locked = blocks.iter().find(|b| {
            self.settings_locked(b, now)
                || include_session_lock && b.session_locked(now, &self.boot_id)
        });
        let active = || {
            let mut blocks = blocks.iter();
            blocks.find(|b| b.in_window(now) || b.usage_metering_protected(now))
        };
        let (b, reason) = match locked {
            Some(b) => (b, FreezeBlockGuardReason::Locked),
            None => (active()?, FreezeBlockGuardReason::Active),
        };
        let block_name = b.config.name.clone();
        Some(FreezeBlockGuard { block_name, reason })
    }

    pub(super) fn freeze_guard_status(&self, now: f64) -> FreezeGuardStatus {
        if !self.caps.freeze || !self.p.settings.freeze_schedule_enabled {
            return FreezeGuardStatus::default();
        }
        FreezeGuardStatus {
            weaken_blocked_by: self.freeze_blocker(false, now),
            skip_blocked_by: self.freeze_blocker(true, now),
            imminent_cooldown_required: self.freeze_imminent(now),
        }
    }

    fn check_no_blocker(&self, action: &str, include_session_lock: bool, now: f64) -> R<()> {
        let Some(guard) = self.freeze_blocker(include_session_lock, now) else {
            return Ok(());
        };
        let is = match guard.reason {
            FreezeBlockGuardReason::Active => "currently active",
            _ => "locked",
        };
        let name = guard.block_name;
        refuse(
            ErrorCode::Locked,
            format!("“{name}” is {is}, so you can't {action} right now."),
        )
    }

    fn check_freeze_supported(&self) -> R<()> {
        if self.caps.freeze {
            return Ok(());
        }
        let os = &self.caps.os;
        refuse(
            ErrorCode::Unsupported,
            format!("Freeze isn't available on {os} yet"),
        )
    }

    /// Makes someone wait before they weaken a freeze schedule that is about to
    /// start: refused until a wait is over, which starts with the first try.
    fn require_freeze_exit_cooldown(&mut self, action: &str, now: f64) -> R<()> {
        if !self.freeze_imminent(now) {
            return Ok(());
        }
        let wait = ExitCooldown::new(self.p.freeze_exit_cooldown_until);
        if wait.is_valid(now) && !wait.is_ready(now) {
            let left = seconds_text(wait.until - now);
            let message = format!("Freeze schedule cooldown active. Try again in {left}.");
            return refuse(ErrorCode::Cooldown, message);
        }
        self.runtime_dirty = true;
        if wait.is_ready(now) {
            self.p.freeze_exit_cooldown_until = 0.0;
            return Ok(());
        }
        self.p.freeze_exit_cooldown_until = now + EXIT_COOLDOWN_SECONDS;
        exit_cooldown_needed(action)
    }

    pub(super) fn check_settings_change(&mut self, new: &Settings, now: f64) -> R<()> {
        let old = &self.p.settings;
        if new.freeze_schedule_enabled || new.freeze_schedule != old.freeze_schedule {
            self.check_freeze_supported()?;
        }
        let frozen = self.is_frozen(now);
        let reasons = settings_weakening(old, new);
        if !reasons.is_empty() {
            self.check_no_blocker(&join_human(&reasons), false, now)?;
            if frozen {
                return refuse(
                    ErrorCode::Locked,
                    "Settings can't be relaxed during a freeze",
                );
            }
        }
        if new.commitment_horizon_minutes() < old.commitment_horizon_minutes() {
            for b in &self.p.blocks {
                if let Some(start) = self.commitment(b, now) {
                    let reasons = ["shorten the advance warning horizon"];
                    return Err(commitment_weakening_error(&b.config, &reasons, start, now));
                }
            }
        }
        let reasons = freeze_schedule_weakening(old, new);
        if !reasons.is_empty() {
            let action = join_human(&reasons);
            self.check_no_blocker(&action, false, now)?;
            if frozen {
                return refuse(
                    ErrorCode::Locked,
                    format!("You can't {action} during a freeze."),
                );
            }
            self.require_freeze_exit_cooldown("Weakening the freeze schedule", now)?;
        }
        Ok(())
    }

    pub(super) fn set_settings(&mut self, settings: Settings, now: f64) -> R<()> {
        let settings = validate_settings(settings)?;
        self.check_settings_change(&settings, now)?;
        let old = std::mem::replace(&mut self.p.settings, settings);
        let new = &self.p.settings;
        if new.freeze_schedule != old.freeze_schedule
            || new.freeze_schedule_enabled != old.freeze_schedule_enabled
        {
            self.forget_freeze_warnings();
        }
        self.config_changed();
        Ok(())
    }

    pub(super) fn freeze(&mut self, minutes: u32, now: f64) -> R<()> {
        self.check_freeze_supported()?;
        if minutes == 0 || minutes > MAX_FREEZE_MINUTES {
            return Err("Freeze for between 1 minute and 12 hours".into());
        }
        self.p.frozen_until = self.p.frozen_until.max(now + minutes as f64 * 60.0);
        for b in &mut self.p.blocks {
            b.rt.exit_cooldowns.clear();
            b.rt.clear_cooldown_unlock();
        }
        self.announced_cooldowns.clear();
        self.runtime_changed();
        let body = "Your computer will stay locked until the timer ends.";
        self.push_event(now, "frozen", "Frozen", body);
        Ok(())
    }

    pub(super) fn skip_next_freeze(&mut self, now: f64) -> R<f64> {
        self.check_freeze_supported()?;
        if self.is_frozen(now) {
            return refuse(
                ErrorCode::Locked,
                "Can't skip a freeze that is already active",
            );
        }
        if self.freeze_schedule().is_none() {
            return Err("No scheduled freeze is enabled".into());
        }
        if self.p.freeze_skip_until > now {
            return Err("The next scheduled freeze is already skipped".into());
        }
        self.check_no_blocker("skip the next freeze", true, now)?;
        let Some((_, end)) = self.next_scheduled_freeze(now) else {
            return Err("No upcoming scheduled freeze found".into());
        };
        self.require_freeze_exit_cooldown("Skipping the next freeze", now)?;
        self.p.freeze_skip_until = end;
        self.forget_freeze_warnings();
        self.runtime_changed();
        Ok(end)
    }

    pub(super) fn resume_freeze_schedule(&mut self) -> R<()> {
        self.check_freeze_supported()?;
        self.p.freeze_skip_until = 0.0;
        self.forget_freeze_warnings();
        self.runtime_changed();
        Ok(())
    }
}

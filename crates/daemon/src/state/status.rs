use std::sync::Arc;

use deepwork_core::model::{Block, EXIT_COOLDOWN_GRACE};
use deepwork_core::protocol::{BlockStatus, Status};

use super::breaks::effective_break_cooldown_until;
use super::{Daemon, unlocked_active, upcoming};

impl Daemon {
    pub(super) fn block_status(&self, b: &Block, now: f64) -> BlockStatus {
        let window = b.window(now);
        let commitment_locked = self.commitment(b, now).is_some();
        let settings_locked = commitment_locked || b.settings_locked(now, &self.boot_id);
        let session_locked = b.session_locked(now, &self.boot_id);
        let locked = session_locked || settings_locked;
        let pomodoro_detail = b.pomodoro_detail(now);
        let on_break = b.on_break(now);
        let enforcing = window.is_some() && !on_break;
        let next_weekly_start = b.next_weekly_sched_start(now);
        let claim_until = b.cooldown_claim_until(now);
        let has_cooldown = b.cooldown_pending(now) || claim_until.is_some();
        let exits = b.rt.exit_cooldowns.iter();
        let exit = exits
            .filter(|(_, cd)| unlocked_active(b, now) && cd.is_valid(now))
            .max_by(|a, b| a.1.until.total_cmp(&b.1.until));
        let counts = self.block_counts.get(&b.id).copied();
        let (effective_website_count, effective_app_count) =
            counts.unwrap_or_else(|| b.config.counts(&self.p.custom_lists));
        BlockStatus {
            id: b.id.clone(),
            config: Arc::clone(&b.config),
            has_password: !b.password_hash.is_empty(),
            active: window.is_some(),
            enforcing,
            locked,
            session_locked,
            settings_locked,
            commitment_locked,
            on_break,
            paused: b.paused(now),
            session_until: upcoming(b.rt.session_until, now),
            window_start: window.map(|w| w.0),
            window_end: window.map(|w| w.1),
            schedule_paused_until: if b.config.schedule_enabled {
                upcoming(b.schedule_suppressed_until(), now)
            } else {
                0.0
            },
            next_sched_start: b.next_sched_start(now),
            next_weekly_start,
            upcoming_sessions: b.upcoming_one_off_sessions(now),
            pause_until: upcoming(b.rt.pause_until, now),
            break_cooldown_until: effective_break_cooldown_until(b, now),
            pomodoro: pomodoro_detail.map(|d| (d.phase.is_break(), d.seconds_until_switch)),
            pomodoro_detail,
            allowance_left: b.allowance_left(now),
            usage_left: b.usage_left(now),
            usage_metering: self.active_metered_blocks.contains(&b.id)
                && b.usage_limit_active()
                && !b.usage_exhausted(now)
                && !enforcing
                && !on_break,
            usage_exhausted: b.usage_exhausted(now),
            lock_reason: locked.then_some(b.config.lock),
            protected: b.protection_active(now, &self.boot_id),
            effective_website_count,
            effective_app_count,
            cooldown_unlock_at: if has_cooldown {
                b.rt.cooldown_unlock_at
            } else {
                0.0
            },
            cooldown_claim_until: claim_until.unwrap_or(0.0),
            cooldown_can_extend: b.cooldown_can_extend(now),
            undo_grace_until: if b.in_undo_grace(now) {
                b.rt.undo_grace_until
            } else {
                0.0
            },
            exit_cooldown_until: exit.map_or(0.0, |(_, cd)| cd.until),
            exit_cooldown_action: exit.map(|(action, _)| *action),
        }
    }

    /// All that the app shows; without the settings of blocks and lists for a
    /// client that knows them already.
    pub(super) fn status_for(&self, now: f64, known_config_version: Option<u64>) -> Status {
        let configs_omitted = known_config_version == Some(self.config_version);
        let exit_cooldown = self.p.freeze_exit_cooldown_until;
        let mut status = Status {
            version: deepwork_core::VERSION.into(),
            now,
            frozen_until: self.effective_frozen_until(now),
            freeze_skip_until: upcoming(self.p.freeze_skip_until, now),
            freeze_exit_cooldown_until: if now <= exit_cooldown + EXIT_COOLDOWN_GRACE {
                exit_cooldown
            } else {
                0.0
            },
            freeze_guard: self.freeze_guard_status(now),
            blocks: self
                .p
                .blocks
                .iter()
                .map(|b| self.block_status(b, now))
                .collect(),
            custom_lists: Vec::new(),
            settings: self.p.settings.clone(),
            net: self.net.clone(),
            browser_policies: self.browser_policies.clone(),
            extension: self.extension().status(now),
            hardcore: self.hardcore.clone(),
            capabilities: self.caps.clone(),
            config_version: self.config_version,
            configs_omitted,
            state_recovery: self.state_recovery.clone(),
            coach: self.coach_status(now),
        };
        if configs_omitted {
            status
                .blocks
                .iter_mut()
                .for_each(|b| b.config = Default::default());
        } else {
            status.custom_lists.clone_from(&self.p.custom_lists);
        }
        status
    }
}

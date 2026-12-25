use deepwork_core::model::{
    Block, BlockConfig, CustomList, EXIT_COOLDOWN_GRACE, ExitCooldownAction, LockKind,
    PomodoroDetail, Settings, TimeZone, current_zone, minute_of_week_in,
};
#[cfg(test)]
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::protocol::{
    BrowserPolicyStatus, Capabilities, ExtensionStatus, FreezeGuardStatus, HardcoreStatus,
    NetStatus, StateRecoveryStatus,
};
use serde::Serialize;

use super::Daemon;
use super::breaks::effective_break_cooldown_until;

impl Daemon {
    fn block_status_wire<'a>(
        &'a self,
        b: &'a Block,
        now: f64,
        mow: f64,
        zone: &TimeZone,
        omit_config: bool,
    ) -> BlockStatusWire<'a> {
        let window = self.block_window_at(b, now, mow);
        let in_window = window.is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, zone);
        let session_locked =
            b.session_locked_for_window(now, &self.boot_id, in_window, in_undo_grace);
        let commitment_locked = self
            .commitment_locked_at(b, now, mow, zone, in_window, in_undo_grace)
            .is_some();
        let settings_locked =
            b.settings_locked_for_window(now, &self.boot_id, in_window, in_undo_grace)
                || commitment_locked;
        let locked = session_locked || settings_locked;
        let protected = b.protection_active(now, &self.boot_id);
        let paused = b.paused(now);
        let non_manual_active = self.block_non_manual_window_active_at(b, now, mow, zone);
        let pomodoro_detail = b.pomodoro_detail_for_window_scoped(now, window, non_manual_active);
        let pomodoro = pomodoro_detail.map(|d| (d.phase.is_break(), d.seconds_until_switch));
        let on_break = paused || pomodoro.is_some_and(|p| p.0);
        let enforcing = in_window && !on_break;
        let (effective_website_count, effective_app_count) = self.block_counts_for(b);
        let exit_cooldown = active_exit_cooldown_for_window(b, now, in_window, zone);
        let suppressed_until = b.schedule_suppressed_until();
        let schedule_paused_until = if b.config.schedule_enabled && suppressed_until > now {
            suppressed_until
        } else {
            0.0
        };
        let next_weekly_start = match self.compiled_schedules.get(&b.id) {
            Some(compiled) => b.next_weekly_sched_start_at(now, compiled, mow, zone),
            None => b.next_weekly_sched_start_in(now, zone),
        };
        let next_sched_start = [next_weekly_start, b.next_one_off_start(now)]
            .into_iter()
            .flatten()
            .min_by(f64::total_cmp);
        let upcoming_sessions = b.upcoming_one_off_sessions(now);
        BlockStatusWire {
            id: &b.id,
            config: (!omit_config).then_some(b.config.as_ref()),
            has_password: !b.password_hash.is_empty(),
            active: in_window,
            enforcing,
            locked,
            session_locked,
            settings_locked,
            commitment_locked,
            on_break,
            paused,
            session_until: if b.session_active(now) {
                b.rt.session_until
            } else {
                0.0
            },
            window_start: window.map(|w| w.0),
            window_end: window.map(|w| w.1),
            schedule_paused_until,
            next_sched_start,
            next_weekly_start,
            upcoming_sessions,
            pause_until: if paused { b.rt.pause_until } else { 0.0 },
            break_cooldown_until: effective_break_cooldown_until(b, now),
            pomodoro,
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
            protected,
            effective_website_count,
            effective_app_count,
            cooldown_unlock_at: if b.cooldown_pending(now) || b.cooldown_claim_until(now).is_some()
            {
                b.rt.cooldown_unlock_at
            } else {
                0.0
            },
            cooldown_claim_until: b.cooldown_claim_until(now).unwrap_or(0.0),
            cooldown_can_extend: b.cooldown_can_extend(now),
            undo_grace_until: if in_undo_grace {
                b.rt.undo_grace_until
            } else {
                0.0
            },
            exit_cooldown_until: exit_cooldown.map_or(0.0, |(_, until)| until),
            exit_cooldown_action: exit_cooldown.map(|(action, _)| action),
        }
    }

    #[cfg(test)]
    pub fn block_status(&self, b: &Block, now: f64) -> BlockStatus {
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        BlockStatus::from(self.block_status_wire(b, now, mow, &zone, false))
    }

    #[cfg(test)]
    pub fn status(&self, now: f64) -> Status {
        Status::from(self.status_wire(now, None))
    }

    pub(super) fn status_wire(
        &self,
        now: f64,
        known_config_version: Option<u64>,
    ) -> StatusWire<'_> {
        let omit_configs = known_config_version == Some(self.config_version);
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        StatusWire {
            version: deepwork_core::VERSION,
            now,
            frozen_until: self.effective_frozen_until_at(now, mow),
            freeze_skip_until: if self.p.freeze_skip_until > now {
                self.p.freeze_skip_until
            } else {
                0.0
            },
            freeze_exit_cooldown_until: if self.p.freeze_exit_cooldown_until > 0.0
                && now <= self.p.freeze_exit_cooldown_until + EXIT_COOLDOWN_GRACE
            {
                self.p.freeze_exit_cooldown_until
            } else {
                0.0
            },
            freeze_guard: self.freeze_guard_status_at(now, &zone, mow),
            blocks: self
                .p
                .blocks
                .iter()
                .map(|b| self.block_status_wire(b, now, mow, &zone, omit_configs))
                .collect(),
            custom_lists: (!omit_configs).then_some(self.p.custom_lists.as_slice()),
            settings: &self.p.settings,
            net: &self.net,
            browser_policies: &self.browser_policies,
            extension: self.extension_status(now),
            hardcore: &self.hardcore,
            capabilities: &self.caps,
            config_version: self.config_version,
            configs_omitted: omit_configs,
            state_recovery: self.state_recovery.as_ref(),
        }
    }
}

fn active_exit_cooldown_for_window(
    b: &Block,
    now: f64,
    in_window: bool,
    zone: &TimeZone,
) -> Option<(ExitCooldownAction, f64)> {
    if !in_window && !b.usage_metering_protected_in(now, zone) {
        return None;
    }
    b.rt.exit_cooldowns
        .iter()
        .filter(|&(_, cd)| cd.is_valid(now))
        .max_by(|a, b| a.1.until.total_cmp(&b.1.until))
        .map(|(&action, cd)| (action, cd.until))
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

#[derive(Serialize)]
pub(super) struct BlockStatusWire<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    config: Option<&'a BlockConfig>,
    has_password: bool,
    active: bool,
    enforcing: bool,
    locked: bool,
    session_locked: bool,
    settings_locked: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    commitment_locked: bool,
    on_break: bool,
    paused: bool,
    session_until: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    window_start: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window_end: Option<f64>,
    #[serde(skip_serializing_if = "is_zero_f64")]
    schedule_paused_until: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_sched_start: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_weekly_start: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    upcoming_sessions: Vec<[f64; 2]>,
    pause_until: f64,
    break_cooldown_until: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pomodoro: Option<(bool, f64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pomodoro_detail: Option<PomodoroDetail>,
    allowance_left: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    usage_left: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    usage_metering: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    usage_exhausted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    lock_reason: Option<LockKind>,
    protected: bool,
    effective_website_count: usize,
    effective_app_count: usize,
    cooldown_unlock_at: f64,
    cooldown_claim_until: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    cooldown_can_extend: bool,
    undo_grace_until: f64,
    exit_cooldown_until: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_cooldown_action: Option<ExitCooldownAction>,
}

#[derive(Serialize)]
pub(super) struct StatusWire<'a> {
    version: &'static str,
    now: f64,
    frozen_until: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    freeze_skip_until: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    freeze_exit_cooldown_until: f64,
    #[serde(skip_serializing_if = "FreezeGuardStatus::is_default")]
    freeze_guard: FreezeGuardStatus,
    blocks: Vec<BlockStatusWire<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_lists: Option<&'a [CustomList]>,
    settings: &'a Settings,
    net: &'a NetStatus,
    browser_policies: &'a BrowserPolicyStatus,
    #[serde(skip_serializing_if = "ExtensionStatus::is_default")]
    extension: ExtensionStatus,
    hardcore: &'a HardcoreStatus,
    capabilities: &'a Capabilities,
    config_version: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    configs_omitted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_recovery: Option<&'a StateRecoveryStatus>,
}

#[cfg(test)]
impl From<BlockStatusWire<'_>> for BlockStatus {
    fn from(wire: BlockStatusWire<'_>) -> Self {
        let BlockStatusWire {
            id,
            config,
            has_password,
            active,
            enforcing,
            locked,
            session_locked,
            settings_locked,
            commitment_locked,
            on_break,
            paused,
            session_until,
            window_start,
            window_end,
            schedule_paused_until,
            next_sched_start,
            next_weekly_start,
            upcoming_sessions,
            pause_until,
            break_cooldown_until,
            pomodoro,
            pomodoro_detail,
            allowance_left,
            usage_left,
            usage_metering,
            usage_exhausted,
            lock_reason,
            protected,
            effective_website_count,
            effective_app_count,
            cooldown_unlock_at,
            cooldown_claim_until,
            cooldown_can_extend,
            undo_grace_until,
            exit_cooldown_until,
            exit_cooldown_action,
        } = wire;
        Self {
            id: id.to_owned(),
            config: config.cloned().unwrap_or_default(),
            has_password,
            active,
            enforcing,
            locked,
            session_locked,
            settings_locked,
            commitment_locked,
            on_break,
            paused,
            session_until,
            window_start,
            window_end,
            schedule_paused_until,
            next_sched_start,
            next_weekly_start,
            upcoming_sessions,
            pause_until,
            break_cooldown_until,
            pomodoro,
            pomodoro_detail,
            allowance_left,
            usage_left,
            usage_metering,
            usage_exhausted,
            lock_reason,
            protected,
            effective_website_count,
            effective_app_count,
            cooldown_unlock_at,
            cooldown_claim_until,
            cooldown_can_extend,
            undo_grace_until,
            exit_cooldown_until,
            exit_cooldown_action,
        }
    }
}

#[cfg(test)]
impl From<StatusWire<'_>> for Status {
    fn from(wire: StatusWire<'_>) -> Self {
        let StatusWire {
            version,
            now,
            frozen_until,
            freeze_skip_until,
            freeze_exit_cooldown_until,
            freeze_guard,
            blocks,
            custom_lists,
            settings,
            net,
            browser_policies,
            extension,
            hardcore,
            capabilities,
            config_version,
            configs_omitted,
            state_recovery,
        } = wire;
        Self {
            version: version.into(),
            now,
            frozen_until,
            freeze_skip_until,
            freeze_exit_cooldown_until,
            freeze_guard,
            blocks: blocks.into_iter().map(BlockStatus::from).collect(),
            custom_lists: custom_lists.map(<[CustomList]>::to_vec).unwrap_or_default(),
            settings: settings.clone(),
            net: net.clone(),
            browser_policies: browser_policies.clone(),
            extension,
            hardcore: hardcore.clone(),
            capabilities: capabilities.clone(),
            config_version,
            configs_omitted,
            state_recovery: state_recovery.cloned(),
        }
    }
}

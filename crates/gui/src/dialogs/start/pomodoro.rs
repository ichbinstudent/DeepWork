//! Pomodoro session helpers and switch/rounds UI section for the single-block start dialog.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{MAX_SESSION_MINUTES, PomodoroOverride};
use deepwork_core::protocol::BlockStatus;

use crate::util::MODE_DURATION;

use super::timer_controls::TimerControls;

pub(crate) const DEFAULT_SESSION_POMODORO: PomodoroOverride = PomodoroOverride {
    break_every: 25,
    break_length: 5,
    long_break_length: 15,
    long_break_every: 4,
};

/// Total session minutes needed for `rounds` focus intervals under `pomo`
/// (including the `rounds - 1` short/long breaks between focus intervals).
pub(crate) fn pomodoro_rounds_minutes(pomo: PomodoroOverride, rounds: u32) -> u32 {
    if rounds == 0 || pomo.break_every == 0 {
        return 0;
    }
    let focus = rounds.saturating_mul(pomo.break_every);
    let breaks_count = rounds - 1;
    let breaks = if pomo.has_long_breaks() {
        let long_breaks = breaks_count / pomo.long_break_every;
        let short_breaks = breaks_count - long_breaks;
        short_breaks
            .saturating_mul(pomo.break_length)
            .saturating_add(long_breaks.saturating_mul(pomo.long_break_length))
    } else {
        breaks_count.saturating_mul(pomo.break_length)
    };
    focus.saturating_add(breaks).min(MAX_SESSION_MINUTES)
}

pub(crate) fn format_pomodoro_rhythm(pomo: PomodoroOverride) -> String {
    if pomo.has_long_breaks() {
        format!(
            "{}m focus · {}m break · {}m long every {}",
            pomo.break_every, pomo.break_length, pomo.long_break_length, pomo.long_break_every
        )
    } else {
        format!("{}m focus · {}m break", pomo.break_every, pomo.break_length)
    }
}

/// Compute the `Request::StartBlock` Pomodoro override for a session launch.
pub(crate) fn start_pomodoro_override(
    current: &BlockStatus,
    want_on: bool,
    session_pomo: PomodoroOverride,
) -> Option<PomodoroOverride> {
    let config_on = current.config.pomodoro_config().is_enabled();
    if want_on {
        if config_on || current.pomodoro.is_some() {
            None
        } else {
            Some(session_pomo)
        }
    } else if config_on || current.pomodoro.is_some() {
        Some(PomodoroOverride::disabled())
    } else {
        None
    }
}

/// If enabling Pomodoro breaks in the start dialog is disallowed by the block's
/// lock state, returns a user-facing subtitle explaining why the toggle is disabled.
pub(crate) fn pomodoro_switch_lock_reason(
    block: &BlockStatus,
    extending: bool,
    initial_pomo_on: bool,
) -> Option<&'static str> {
    if initial_pomo_on {
        return None;
    }
    if extending && block.locked {
        Some("Locked: Pomodoro breaks can't be added while running")
    } else if block.commitment_locked {
        Some("Locked: Pomodoro breaks can't be added before a committed schedule")
    } else if block.settings_locked {
        Some("Locked: Pomodoro breaks can't be added while settings are protected")
    } else {
        None
    }
}

#[derive(Clone)]
pub(super) struct PomodoroSection {
    group: adw::PreferencesGroup,
    switch: adw::SwitchRow,
    rounds_row: adw::SpinRow,
    session_pomo: PomodoroOverride,
}

impl PomodoroSection {
    pub(super) fn new(block: &BlockStatus, extending: bool) -> Self {
        let saved_pomo = block.config.pomodoro_config();
        let session_pomo = if saved_pomo.is_enabled() {
            saved_pomo
        } else {
            DEFAULT_SESSION_POMODORO
        };
        let initial_pomo_on = if extending {
            block.pomodoro.is_some()
        } else {
            saved_pomo.is_enabled()
        };
        let switch = adw::SwitchRow::builder()
            .title("Pomodoro breaks")
            .subtitle(format_pomodoro_rhythm(session_pomo))
            .active(initial_pomo_on)
            .build();
        if let Some(reason) = pomodoro_switch_lock_reason(block, extending, initial_pomo_on) {
            switch.set_sensitive(false);
            switch.set_subtitle(reason);
        }
        let rounds_row = adw::SpinRow::with_range(0.0, 24.0, 1.0);
        rounds_row.set_title("Work rounds");
        rounds_row.set_subtitle("0 to set duration manually");
        rounds_row.set_value(0.0);
        rounds_row.set_visible(initial_pomo_on);

        let group = adw::PreferencesGroup::new();
        group.add(&switch);
        group.add(&rounds_row);

        Self {
            group,
            switch,
            rounds_row,
            session_pomo,
        }
    }

    pub(super) fn group(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn reset_rounds(&self) {
        self.rounds_row.set_value(0.0);
    }

    pub(super) fn override_for(&self, current: &BlockStatus) -> Option<PomodoroOverride> {
        start_pomodoro_override(current, self.switch.is_active(), self.session_pomo)
    }

    pub(super) fn sync_visibility(&self, mode: u32, is_later: bool) {
        self.group.set_visible(!is_later);
        self.rounds_row
            .set_visible(self.switch.is_active() && mode == MODE_DURATION);
    }

    pub(super) fn connect_signals(
        &self,
        timer: &TimerControls,
        on_rounds_minutes: Rc<dyn Fn(u32)>,
    ) {
        {
            let pomo = self.clone();
            let timer = timer.clone();
            let on_rounds = on_rounds_minutes.clone();
            self.switch.connect_active_notify(move |sw| {
                let active = sw.is_active();
                pomo.rounds_row
                    .set_visible(active && timer.mode() == MODE_DURATION);
                if !active {
                    timer.with_updating(|| pomo.reset_rounds());
                } else {
                    let r = pomo.rounds_row.value() as u32;
                    if r > 0 {
                        on_rounds(pomodoro_rounds_minutes(pomo.session_pomo, r));
                    }
                }
            });
        }
        {
            let timer = timer.clone();
            let session_pomo = self.session_pomo;
            self.rounds_row.connect_value_notify(move |row| {
                if !timer.is_updating() {
                    let r = row.value() as u32;
                    if r > 0 {
                        on_rounds_minutes(pomodoro_rounds_minutes(session_pomo, r));
                    }
                }
            });
        }
    }
}

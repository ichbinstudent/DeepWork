//! Pomodoro breaks in the dialog that starts a block.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{MAX_SESSION_MINUTES, PomodoroOverride};
use deepwork_core::protocol::BlockStatus;

use super::timer::Timer;
use crate::util::MODE_DURATION;

pub(super) const DEFAULT: PomodoroOverride = PomodoroOverride {
    break_every: 25,
    break_length: 5,
    long_break_length: 15,
    long_break_every: 4,
};

/// How many minutes so many rounds of work take, with the breaks between them.
pub(super) fn minutes_for(rhythm: PomodoroOverride, rounds: u32) -> u32 {
    let breaks = rounds.saturating_sub(1);
    let long = if rhythm.has_long_breaks() {
        breaks / rhythm.long_break_every
    } else {
        0
    };
    let minutes = rounds * rhythm.break_every
        + (breaks - long) * rhythm.break_length
        + long * rhythm.long_break_length;
    minutes.min(MAX_SESSION_MINUTES)
}

pub(super) fn describe(rhythm: PomodoroOverride) -> String {
    let PomodoroOverride {
        break_every,
        break_length,
        long_break_length,
        long_break_every,
    } = rhythm;
    let mut text = format!("{break_every}m focus · {break_length}m break");
    if rhythm.has_long_breaks() {
        text += &format!(" · {long_break_length}m long every {long_break_every}");
    }
    text
}

fn has_breaks(block: &BlockStatus) -> bool {
    block.config.pomodoro_config().is_enabled() || block.pomodoro.is_some()
}

/// What to send to the service so that the session has breaks or not, if it
/// wouldn't be like that anyway.
pub(super) fn override_for(
    block: &BlockStatus,
    wanted: bool,
    rhythm: PomodoroOverride,
) -> Option<PomodoroOverride> {
    let change = if wanted {
        rhythm
    } else {
        PomodoroOverride::disabled()
    };
    (wanted != has_breaks(block)).then_some(change)
}

/// Why breaks can't be turned on, which would weaken a locked block.
pub(super) fn why_locked(block: &BlockStatus, is_on: bool) -> Option<&'static str> {
    if is_on {
        None
    } else if block.active && block.locked {
        Some("Locked: Pomodoro breaks can't be added while running")
    } else if block.commitment_locked {
        Some("Locked: Pomodoro breaks can't be added before a committed schedule")
    } else if block.settings_locked {
        Some("Locked: Pomodoro breaks can't be added while settings are protected")
    } else {
        None
    }
}

pub(super) struct Pomodoro {
    pub(super) group: adw::PreferencesGroup,
    switch: adw::SwitchRow,
    rounds: adw::SpinRow,
    rhythm: PomodoroOverride,
}

impl Pomodoro {
    pub(super) fn new(block: &BlockStatus) -> Self {
        let saved = block.config.pomodoro_config();
        let rhythm = if saved.is_enabled() { saved } else { DEFAULT };
        let is_on = if block.active {
            block.pomodoro.is_some()
        } else {
            saved.is_enabled()
        };
        let locked = why_locked(block, is_on);
        let subtitle = locked.map_or_else(|| describe(rhythm), String::from);
        let switch = adw::SwitchRow::builder()
            .title("Pomodoro breaks")
            .subtitle(subtitle)
            .active(is_on)
            .sensitive(locked.is_none())
            .build();
        let rounds = crate::util::number_row(0.0, 24.0, 1.0);
        rounds.set_title("Work rounds");
        rounds.set_subtitle("0 to set duration manually");
        rounds.set_visible(is_on);
        let group = adw::PreferencesGroup::new();
        group.add(&switch);
        group.add(&rounds);
        Self {
            group,
            switch,
            rounds,
            rhythm,
        }
    }

    /// The duration isn't that of a number of rounds any more.
    pub(super) fn reset_rounds(&self) {
        self.rounds.set_value(0.0);
    }

    pub(super) fn override_for(&self, block: &BlockStatus) -> Option<PomodoroOverride> {
        override_for(block, self.switch.is_active(), self.rhythm)
    }

    pub(super) fn show_rounds(&self, timer: &Timer) {
        self.rounds
            .set_visible(self.switch.is_active() && timer.mode.get() == MODE_DURATION);
    }

    /// `chosen` gets the minutes when a number of rounds is chosen.
    pub(super) fn connect(self: &Rc<Self>, timer: &Rc<Timer>, chosen: impl Fn(u32) + 'static) {
        self.switch.connect_active_notify(with!(
            [timer],
            weak!([this = self], |switch| {
                this.show_rounds(&timer);
                if !switch.is_active() {
                    timer.quietly(|| this.reset_rounds());
                }
            })
        ));
        let (timer, rhythm) = (timer.clone(), self.rhythm);
        self.rounds.connect_value_notify(move |rounds| {
            let rounds = rounds.value() as u32;
            if rounds > 0 && !timer.is_quiet() {
                chosen(minutes_for(rhythm, rounds));
            }
        });
    }
}

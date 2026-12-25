//! The planned sessions of a block, on the Focus page and in its editor.

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;

use crate::a11y;
use crate::util::{pill, text_button_labeled};

/// How to cancel a planned session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Cancelling {
    Free,
    /// After unlocking the block, as the text says.
    Unlock(&'static str),
    /// Not now: what to show instead of the button, and why.
    Locked(&'static str, &'static str),
}

impl Cancelling {
    pub(crate) fn of(b: &BlockStatus) -> Self {
        use LockKind::*;
        if !b.settings_locked && !b.commitment_locked {
            return Self::Free;
        }
        let why = match (b.config.lock, b.settings_locked) {
            (Password | Random | Cooldown, false) => {
                return Self::Unlock("Committed — unlock required to cancel scheduled sessions.");
            }
            (Password | Random | Cooldown, true) => {
                return Self::Unlock(
                    "Block is locked — unlock required to cancel scheduled sessions.",
                );
            }
            (None, _) if b.protected => {
                let why = "Settings are protected — scheduled sessions can't be cancelled until protection ends.";
                return Self::Locked("Protected", why);
            }
            (None, _) => "Block is locked — scheduled sessions can't be cancelled right now.",
            (Strict, false) => {
                "Committed — strict blocks can't cancel scheduled sessions once locked in."
            }
            (Strict, true) => {
                "Strict lock is active — scheduled sessions can't be cancelled until it ends."
            }
            (Hardcore, false) => {
                "Committed — hardcore blocks can't cancel scheduled sessions once locked in."
            }
            (Hardcore, true) => {
                "Hardcore lock is active — scheduled sessions can't be cancelled until it ends."
            }
            (Restart, false) => {
                "Committed — unlocks after a restart before scheduled sessions can be cancelled."
            }
            (Restart, true) => {
                "Unlocks after a restart — scheduled sessions can't be cancelled until then."
            }
        };
        Self::Locked("Locked", why)
    }

    /// What to know before cancelling one.
    pub(crate) fn explanation(self) -> Option<&'static str> {
        match self {
            Self::Free => None,
            Self::Unlock(text) | Self::Locked(_, text) => Some(text),
        }
    }

    /// A button that calls `cancel` for the session at `start`, or a label that
    /// says why there is none.
    pub(crate) fn control(
        self,
        name: &str,
        start: f64,
        cancel: impl Fn(&gtk::Button) + 'static,
    ) -> gtk::Widget {
        let session = format!("session starting at {} for {name}", format_time(start));
        let label = match self {
            Self::Locked(label, why) => {
                let locked = pill(label, "locked");
                locked.set_tooltip_text(Some(why));
                a11y::set_label(&locked, &format!("Cannot cancel {session}: {why}"));
                return locked.upcast();
            }
            Self::Unlock(_) => format!("Unlock and cancel scheduled {session}"),
            Self::Free => format!("Cancel scheduled {session}"),
        };
        let button = text_button_labeled("Cancel", &["flat"], &label);
        button.connect_clicked(cancel);
        button.upcast()
    }
}

#[cfg(test)]
mod tests;

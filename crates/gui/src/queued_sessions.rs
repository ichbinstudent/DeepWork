//! Pure view-model derivation for queued one-off sessions shown in Focus row
//! popovers and the block editor's Schedule section.

use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;

use crate::util::short_duration;

/// How cancellation behaves for a block's queued one-off sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QueuedSessionCancelMode {
    /// Block is unlocked (`!settings_locked && !commitment_locked`).
    Direct,
    /// Block is locked with an interactive lock (`Password`, `Random`, `Cooldown`).
    UnlockRequired { explanation: String },
    /// Block is locked with a non-interactive lock (`Strict`, `Hardcore`, `Restart`, or `protected`).
    StrictLocked {
        indicator: &'static str,
        explanation: String,
    },
}

impl QueuedSessionCancelMode {
    pub(crate) fn explanation(&self) -> Option<&str> {
        match self {
            Self::Direct => None,
            Self::UnlockRequired { explanation } | Self::StrictLocked { explanation, .. } => {
                Some(explanation.as_str())
            }
        }
    }
}

/// Display model for a single queued one-off session entry.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QueuedSessionItem {
    pub start_ts: f64,
    pub end_ts: f64,
    pub start_label: String,
    pub duration_label: String,
    pub cancel_accessible_label: String,
    pub locked_accessible_label: String,
}

/// Pure display state for queued one-off sessions on both Focus rows and the block editor.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QueuedSessionsViewState {
    pub count: usize,
    pub extra_count: usize,
    pub pill_label: String,
    pub extra_badge: Option<String>,
    pub button_accessible_label: String,
    pub button_tooltip: String,
    pub popover_heading: String,
    pub editor_heading: String,
    pub cancel_mode: QueuedSessionCancelMode,
    pub items: Vec<QueuedSessionItem>,
}

/// Derive the cancellation mode for queued one-off sessions on `b`.
pub(crate) fn derive_cancel_mode(b: &BlockStatus) -> QueuedSessionCancelMode {
    if !b.settings_locked && !b.commitment_locked {
        return QueuedSessionCancelMode::Direct;
    }

    let commitment_only = b.commitment_locked && !b.settings_locked;
    match b.config.lock {
        LockKind::Strict => QueuedSessionCancelMode::StrictLocked {
            indicator: "Locked",
            explanation: if commitment_only {
                "Committed — strict blocks can't cancel scheduled sessions once locked in.".into()
            } else {
                "Strict lock is active — scheduled sessions can't be cancelled until it ends."
                    .into()
            },
        },
        LockKind::Hardcore => QueuedSessionCancelMode::StrictLocked {
            indicator: "Locked",
            explanation: if commitment_only {
                "Committed — hardcore blocks can't cancel scheduled sessions once locked in.".into()
            } else {
                "Hardcore lock is active — scheduled sessions can't be cancelled until it ends."
                    .into()
            },
        },
        LockKind::Restart => QueuedSessionCancelMode::StrictLocked {
            indicator: "Locked",
            explanation: if commitment_only {
                "Committed — unlocks after a restart before scheduled sessions can be cancelled."
                    .into()
            } else {
                "Unlocks after a restart — scheduled sessions can't be cancelled until then.".into()
            },
        },
        LockKind::Password | LockKind::Random | LockKind::Cooldown => {
            QueuedSessionCancelMode::UnlockRequired {
                explanation: if commitment_only {
                    "Committed — unlock required to cancel scheduled sessions.".into()
                } else {
                    "Block is locked — unlock required to cancel scheduled sessions.".into()
                },
            }
        }
        LockKind::None => {
            if b.protected {
                QueuedSessionCancelMode::StrictLocked {
                    indicator: "Protected",
                    explanation: "Settings are protected — scheduled sessions can't be cancelled \
                                  until protection ends."
                        .into(),
                }
            } else {
                QueuedSessionCancelMode::StrictLocked {
                    indicator: "Locked",
                    explanation: "Block is locked — scheduled sessions can't be cancelled right \
                                  now."
                        .into(),
                }
            }
        }
    }
}

/// Derive the Focus-row pill/popover and editor section state for a block's
/// queued one-off sessions. Returns `None` when no sessions are queued.
pub(crate) fn derive_queued_sessions_state(b: &BlockStatus) -> Option<QueuedSessionsViewState> {
    let first = b.upcoming_sessions.first()?;
    let count = b.upcoming_sessions.len();
    let extra_count = count.saturating_sub(1);
    let first_start = format_time(first[0]);
    let pill_label = format!("Starts {first_start}");
    let extra_badge = (extra_count > 0).then(|| format!("+{extra_count}"));
    let cancel_mode = derive_cancel_mode(b);

    let button_accessible_label = if count == 1 {
        format!(
            "1 scheduled session for {}, starting at {first_start}",
            b.config.name
        )
    } else {
        format!(
            "{count} scheduled sessions for {}, next starting at {first_start}",
            b.config.name
        )
    };

    let session_noun = if count == 1 { "session" } else { "sessions" };
    let button_tooltip = match &cancel_mode {
        QueuedSessionCancelMode::Direct => {
            format!("{count} scheduled {session_noun} — click to view or cancel")
        }
        QueuedSessionCancelMode::UnlockRequired { .. } => {
            format!("{count} scheduled {session_noun} — unlock required to cancel")
        }
        QueuedSessionCancelMode::StrictLocked { explanation, .. } => {
            format!("{count} scheduled {session_noun} — {explanation}")
        }
    };

    let popover_heading = if count == 1 {
        "Scheduled session".into()
    } else {
        format!("Scheduled sessions ({count})")
    };
    let editor_heading = if count == 1 {
        "Scheduled one-off sessions".into()
    } else {
        format!("Scheduled one-off sessions ({count})")
    };

    let items = b
        .upcoming_sessions
        .iter()
        .map(|&[start_ts, end_ts]| {
            let start_label = format_time(start_ts);
            let duration_label = short_duration((end_ts - start_ts).max(0.0));
            let cancel_accessible_label = match &cancel_mode {
                QueuedSessionCancelMode::UnlockRequired { .. } => format!(
                    "Unlock and cancel scheduled session starting at {start_label} for {}",
                    b.config.name
                ),
                _ => format!(
                    "Cancel scheduled session starting at {start_label} for {}",
                    b.config.name
                ),
            };
            let locked_accessible_label = match &cancel_mode {
                QueuedSessionCancelMode::StrictLocked { explanation, .. } => format!(
                    "Cannot cancel session starting at {start_label} for {}: {explanation}",
                    b.config.name
                ),
                _ => String::new(),
            };
            QueuedSessionItem {
                start_ts,
                end_ts,
                start_label,
                duration_label,
                cancel_accessible_label,
                locked_accessible_label,
            }
        })
        .collect();

    Some(QueuedSessionsViewState {
        count,
        extra_count,
        pill_label,
        extra_badge,
        button_accessible_label,
        button_tooltip,
        popover_heading,
        editor_heading,
        cancel_mode,
        items,
    })
}

#[cfg(test)]
mod tests;

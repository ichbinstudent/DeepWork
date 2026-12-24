//! Pure, GTK-free presentation state for the floating mini-timer window.

use deepwork_core::model::PomodoroPhase;
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::{format_clock, format_duration};

use crate::block_actions::{BreakAction, StopAction, UnlockActionState, break_action, stop_action};
use crate::platform::tray_menu::needs_confirmation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiniTimerPhase {
    Offline,
    Idle,
    Focus,
    PomodoroFocus,
    Break,
    PomodoroBreak,
    Frozen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MiniTimerBreakControl {
    None,
    EndBreak {
        block_id: String,
        block_name: String,
    },
    TakeBreak {
        block_id: String,
        block_name: String,
        tooltip: String,
    },
    Cooldown {
        block_id: String,
        block_name: String,
        tooltip: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MiniTimerStopControl {
    None,
    Stop {
        block_id: String,
        block_name: String,
        undo_grace: bool,
    },
    Unlock {
        block_id: String,
        block_name: String,
        state: UnlockActionState,
    },
    Locked {
        block_id: String,
        block_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiniTimerState {
    pub phase: MiniTimerPhase,
    pub phase_label: String,
    pub phase_css_class: &'static str,
    pub title: String,
    pub countdown: String,
    pub dot_color: Option<String>,
    pub primary_block_id: Option<String>,
    pub primary_block_name: Option<String>,
    pub overflow_count: usize,
    pub overflow_tooltip: Option<String>,
    pub can_add_time: bool,
    pub add_time_needs_confirm: bool,
    pub break_control: MiniTimerBreakControl,
    pub stop_control: MiniTimerStopControl,
    pub is_active: bool,
}

fn select_primary<'a>(active: &[&'a BlockStatus]) -> Option<&'a BlockStatus> {
    active.iter().copied().max_by(|a, b| {
        a.window_end
            .unwrap_or(0.0)
            .total_cmp(&b.window_end.unwrap_or(0.0))
    })
}

fn derive_break_control(primary: &BlockStatus, now: f64, is_multi: bool) -> MiniTimerBreakControl {
    match break_action(primary, now) {
        BreakAction::EndBreak => MiniTimerBreakControl::EndBreak {
            block_id: primary.id.clone(),
            block_name: primary.config.name.clone(),
        },
        BreakAction::Cooldown { remaining_secs } => {
            let duration = format_duration(remaining_secs);
            let tooltip = if is_multi {
                format!(
                    "Break cooldown for {} ({duration} left)",
                    primary.config.name
                )
            } else {
                format!("Break cooldown ({duration} left)")
            };
            MiniTimerBreakControl::Cooldown {
                block_id: primary.id.clone(),
                block_name: primary.config.name.clone(),
                tooltip,
            }
        }
        BreakAction::Available {
            allowance_left_secs,
        } => {
            let duration = format_duration(allowance_left_secs);
            let tooltip = if is_multi {
                format!(
                    "Take a break from {} ({duration} left today)",
                    primary.config.name
                )
            } else {
                format!("Take a break ({duration} left today)")
            };
            MiniTimerBreakControl::TakeBreak {
                block_id: primary.id.clone(),
                block_name: primary.config.name.clone(),
                tooltip,
            }
        }
        BreakAction::None => MiniTimerBreakControl::None,
    }
}

fn derive_stop_control(primary: &BlockStatus, now: f64) -> MiniTimerStopControl {
    match stop_action(primary, now) {
        StopAction::UndoGrace => MiniTimerStopControl::Stop {
            block_id: primary.id.clone(),
            block_name: primary.config.name.clone(),
            undo_grace: true,
        },
        StopAction::Stop => MiniTimerStopControl::Stop {
            block_id: primary.id.clone(),
            block_name: primary.config.name.clone(),
            undo_grace: false,
        },
        StopAction::Unlock(state) => MiniTimerStopControl::Unlock {
            block_id: primary.id.clone(),
            block_name: primary.config.name.clone(),
            state,
        },
        StopAction::LockedUntilEnd { .. } => MiniTimerStopControl::Locked {
            block_id: primary.id.clone(),
            block_name: primary.config.name.clone(),
        },
    }
}

fn derive_block_phase(
    block: &BlockStatus,
    now: f64,
) -> (MiniTimerPhase, String, &'static str, f64) {
    if !block.enforcing || block.paused {
        if block.paused {
            return (
                MiniTimerPhase::Break,
                "Break".into(),
                "break",
                (block.pause_until - now).max(0.0),
            );
        }
        if let Some(detail) = block.pomodoro_detail {
            let label = if detail.phase == PomodoroPhase::LongBreak {
                "Long Break".into()
            } else {
                "Pomodoro Break".into()
            };
            return (
                MiniTimerPhase::PomodoroBreak,
                label,
                "break",
                detail.seconds_until_switch.max(0.0),
            );
        }
        if let Some((_, left)) = block.pomodoro {
            return (
                MiniTimerPhase::PomodoroBreak,
                "Pomodoro Break".into(),
                "break",
                left.max(0.0),
            );
        }
        return (MiniTimerPhase::Break, "Break".into(), "break", 0.0);
    }

    let is_pomodoro_focus = block
        .pomodoro_detail
        .is_some_and(|d| d.phase == PomodoroPhase::Focus)
        || matches!(block.pomodoro, Some((false, _)));
    let (phase, phase_label, countdown_secs) = if is_pomodoro_focus {
        let secs = block
            .pomodoro_detail
            .map(|d| d.seconds_until_switch.max(0.0))
            .or_else(|| block.pomodoro.map(|(_, left)| left.max(0.0)))
            .unwrap_or_else(|| {
                block
                    .window_end
                    .map(|end| (end - now).max(0.0))
                    .unwrap_or(0.0)
            });
        let label = match block.pomodoro_detail {
            Some(detail) if detail.cycles_per_long_break > 0 => {
                format!("Pomodoro {}/{}", detail.cycle, detail.cycles_per_long_break)
            }
            _ => "Pomodoro".into(),
        };
        (MiniTimerPhase::PomodoroFocus, label, secs)
    } else {
        let secs = block
            .window_end
            .map(|end| (end - now).max(0.0))
            .unwrap_or(0.0);
        (MiniTimerPhase::Focus, "Focus".into(), secs)
    };
    let phase_css_class = if block.session_locked {
        "locked"
    } else {
        "active"
    };
    (phase, phase_label, phase_css_class, countdown_secs)
}

fn format_overflow_tooltip(others: &[(&BlockStatus, String)]) -> Option<String> {
    if others.is_empty() {
        return None;
    }
    let header = if others.len() == 1 {
        "1 other active block:".to_string()
    } else {
        format!("{} other active blocks:", others.len())
    };
    let mut lines = Vec::with_capacity(others.len() + 1);
    lines.push(header);
    for (block, phase_label) in others {
        lines.push(format!("{} — {phase_label}", block.config.name));
    }
    Some(lines.join("\n"))
}

/// Derive the compact mini-timer presentation state from the current daemon status.
pub fn derive_mini_timer_state(status: Option<&Status>, now: f64) -> MiniTimerState {
    let Some(status) = status else {
        return MiniTimerState {
            phase: MiniTimerPhase::Offline,
            phase_label: "Offline".into(),
            phase_css_class: "",
            title: "DeepWork".into(),
            countdown: "--:--".into(),
            dot_color: None,
            primary_block_id: None,
            primary_block_name: None,
            overflow_count: 0,
            overflow_tooltip: None,
            can_add_time: false,
            add_time_needs_confirm: false,
            break_control: MiniTimerBreakControl::None,
            stop_control: MiniTimerStopControl::None,
            is_active: false,
        };
    };

    if status.frozen_until > now {
        return MiniTimerState {
            phase: MiniTimerPhase::Frozen,
            phase_label: "Frozen".into(),
            phase_css_class: "locked",
            title: "Screen Frozen".into(),
            countdown: format_clock(status.frozen_until - now),
            dot_color: Some("blue".into()),
            primary_block_id: None,
            primary_block_name: None,
            overflow_count: 0,
            overflow_tooltip: None,
            can_add_time: false,
            add_time_needs_confirm: false,
            break_control: MiniTimerBreakControl::None,
            stop_control: MiniTimerStopControl::None,
            is_active: true,
        };
    }

    let active: Vec<&BlockStatus> = status.blocks.iter().filter(|b| b.active).collect();
    let Some(primary) = select_primary(&active) else {
        return MiniTimerState {
            phase: MiniTimerPhase::Idle,
            phase_label: "Idle".into(),
            phase_css_class: "",
            title: "DeepWork".into(),
            countdown: "Ready".into(),
            dot_color: None,
            primary_block_id: None,
            primary_block_name: None,
            overflow_count: 0,
            overflow_tooltip: None,
            can_add_time: false,
            add_time_needs_confirm: false,
            break_control: MiniTimerBreakControl::None,
            stop_control: MiniTimerStopControl::None,
            is_active: false,
        };
    };

    let others: Vec<(&BlockStatus, String)> = active
        .iter()
        .copied()
        .filter(|b| !std::ptr::eq(*b, primary))
        .map(|b| (b, derive_block_phase(b, now).1))
        .collect();
    let overflow_count = others.len();
    let overflow_tooltip = format_overflow_tooltip(&others);
    let is_multi = overflow_count > 0;

    let primary_name = primary.config.name.clone();
    let break_control = derive_break_control(primary, now, is_multi);
    let stop_control = derive_stop_control(primary, now);
    let add_time_needs_confirm = needs_confirmation(primary);
    let (phase, phase_label, phase_css_class, countdown_secs) = derive_block_phase(primary, now);

    MiniTimerState {
        phase,
        phase_label,
        phase_css_class,
        title: primary_name.clone(),
        countdown: format_clock(countdown_secs),
        dot_color: Some(primary.config.color.clone()),
        primary_block_id: Some(primary.id.clone()),
        primary_block_name: Some(primary_name),
        overflow_count,
        overflow_tooltip,
        can_add_time: true,
        add_time_needs_confirm,
        break_control,
        stop_control,
        is_active: true,
    }
}

/// Deduplicated screen reader announcement metadata derived from a [`MiniTimerState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiniTimerAnnouncement {
    /// Stable phase key that excludes the ticking `countdown` so 1-second ticks
    /// never trigger repeated announcements.
    pub key: String,
    /// Spoken summary announced when the phase changes.
    pub message: String,
    /// Whether the announcement should use `High` priority (`Offline`, `Frozen`).
    pub urgent: bool,
}

/// Map `state` to a stable announcement key, spoken summary, and urgency flag.
pub fn mini_timer_announcement(state: &MiniTimerState) -> MiniTimerAnnouncement {
    match state.phase {
        MiniTimerPhase::Offline => MiniTimerAnnouncement {
            key: "offline".into(),
            message: "DeepWork service offline.".into(),
            urgent: true,
        },
        MiniTimerPhase::Frozen => MiniTimerAnnouncement {
            key: "frozen".into(),
            message: "Screen frozen.".into(),
            urgent: true,
        },
        MiniTimerPhase::Idle => MiniTimerAnnouncement {
            key: "idle".into(),
            message: "No active focus session.".into(),
            urgent: false,
        },
        MiniTimerPhase::Focus => MiniTimerAnnouncement {
            key: format!("focus:{}", state.title),
            message: format!("{}: {}.", state.phase_label, state.title),
            urgent: false,
        },
        MiniTimerPhase::PomodoroFocus => MiniTimerAnnouncement {
            key: format!("pomodoro_focus:{}:{}", state.phase_label, state.title),
            message: format!("{}: {}.", state.phase_label, state.title),
            urgent: false,
        },
        MiniTimerPhase::Break => MiniTimerAnnouncement {
            key: format!("break:{}", state.title),
            message: format!("{}: {}.", state.phase_label, state.title),
            urgent: false,
        },
        MiniTimerPhase::PomodoroBreak => MiniTimerAnnouncement {
            key: format!("pomodoro_break:{}:{}", state.phase_label, state.title),
            message: format!("{}: {}.", state.phase_label, state.title),
            urgent: false,
        },
    }
}

/// Returns true when `auto_show` should present the mini-timer on a rising edge
/// from inactive to active.
pub fn should_auto_show(auto_show_enabled: bool, was_active: bool, is_active: bool) -> bool {
    auto_show_enabled && !was_active && is_active
}

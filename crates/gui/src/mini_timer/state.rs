//! What the mini timer shows, without GTK.

use deepwork_core::coach::{CoachMood, CoachStatus, CoachVisualState, live_words};
use deepwork_core::model::PomodoroPhase;
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::{format_clock, format_duration};

use crate::block_actions::{BreakAction, StopAction, UnlockActionState, break_action, stop_action};
use crate::coach::visual_state_badge;
use crate::platform::Action;
use crate::platform::tray_menu::needs_confirmation;

const QUICK_ADD_MINUTES: u32 = 15;

/// Where a window goes to be on the screen as a whole, or with a margin, into the
/// lower right corner. Both are given as left, top, right, and bottom.
#[cfg(any(windows, test))]
pub fn place(window: [i32; 4], screen: [i32; 4], margin: Option<i32>) -> (i32, i32) {
    let [left, top, right, bottom] = window;
    let (last_x, last_y) = (screen[2] - (right - left), screen[3] - (bottom - top));
    let (x, y) = match margin {
        Some(margin) => (last_x - margin, last_y - margin),
        None => (left.min(last_x), top.min(last_y)),
    };
    (x.max(screen[0]), y.max(screen[1]))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Offline,
    Idle,
    Frozen,
    Active,
    /// A Focus Coach session, and no block.
    Coach,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub icon: &'static str,
    pub tooltip: String,
    /// What screen readers call it: always with the block's name.
    pub name: String,
    pub action: Action,
}

/// How a Focus Coach session is going.
#[derive(Debug, Clone, PartialEq)]
pub struct Coach {
    pub goal: String,
    /// "Focused", "Drift detected", "Away", …
    pub phase: &'static str,
    pub class: &'static str,
    pub mood: CoachMood,
    /// What the coach says.
    pub line: String,
    /// What a screen reader says. A short look elsewhere isn't worth a word, and nobody
    /// hears it while they're away.
    news: String,
}

impl Coach {
    fn new(coach: &CoachStatus, now: f64) -> Self {
        let (phase, class) = if coach.is_away() {
            ("Away", "break")
        } else {
            visual_state_badge(coach.visual_state)
        };
        let (news, _) = visual_state_badge(match coach.visual_state {
            CoachVisualState::Grace => CoachVisualState::Focused,
            state => state,
        });
        let words = live_words(coach, now);
        Self {
            goal: coach.intent.clone(),
            phase,
            class,
            mood: words.mood,
            line: words.line,
            news: format!("{news}: {}.", coach.intent),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub state: State,
    /// "Focus", "Pomodoro 2/4", "Break", …
    pub phase: String,
    pub class: &'static str,
    pub title: String,
    pub countdown: String,
    pub color: Option<String>,
    /// The other active blocks, as "Name — Focus".
    pub others: Vec<String>,
    pub coach: Option<Coach>,
    pub break_button: Option<Button>,
    pub add_button: Option<Button>,
    pub stop_button: Option<Button>,
}

/// The phase of an active block, its style class, and the seconds left.
fn phase(b: &BlockStatus, now: f64) -> (String, &'static str, f64) {
    let detail = b.pomodoro_detail;
    let switch = detail.map(|d| d.seconds_until_switch);
    let switch = switch.or(b.pomodoro.map(|(_, left)| left));
    let (label, class, left) = if b.paused {
        ("Break".into(), "break", b.pause_until - now)
    } else if !b.enforcing {
        let label = match detail {
            Some(d) if d.phase == PomodoroPhase::LongBreak => "Long Break",
            _ if switch.is_some() => "Pomodoro Break",
            _ => "Break",
        };
        (label.into(), "break", switch.unwrap_or(0.0))
    } else {
        let class = if b.session_locked { "locked" } else { "active" };
        let is_focus = detail.is_some_and(|d| d.phase == PomodoroPhase::Focus)
            || matches!(b.pomodoro, Some((false, _)));
        match (switch, detail) {
            (Some(left), Some(d)) if is_focus && d.cycles_per_long_break > 0 => (
                format!("Pomodoro {}/{}", d.cycle, d.cycles_per_long_break),
                class,
                left,
            ),
            (Some(left), _) if is_focus => ("Pomodoro".into(), class, left),
            _ => (
                "Focus".into(),
                class,
                b.window_end.map_or(0.0, |end| end - now),
            ),
        }
    };
    (label, class, left.max(0.0))
}

/// The buttons for a break, more time, and to stop `b`. The tooltips only name
/// it if other blocks are active too.
fn buttons(b: &BlockStatus, now: f64, is_multi: bool) -> [Option<Button>; 3] {
    let (id, name) = (&b.id, &b.config.name);
    let button = |icon, tooltip: String, name: String, action| {
        Some(Button {
            icon,
            tooltip,
            name,
            action,
        })
    };
    let named = |text: String, else_text: &str| if is_multi { text } else { else_text.into() };
    let coffee = "dw-coffee-symbolic";
    let pause = match break_action(b, now) {
        BreakAction::None => None,
        BreakAction::EndBreak => {
            let text = format!("End break for {name}");
            button(
                "",
                named(text.clone(), "End break"),
                text,
                Action::EndBreak(id.clone()),
            )
        }
        BreakAction::Cooldown { remaining_secs } => {
            let text = format!("Break cooldown for {name}");
            let left = format_duration(remaining_secs);
            let tooltip = format!("{} ({left} left)", named(text.clone(), "Break cooldown"));
            button(coffee, tooltip, text, Action::Break(id.clone()))
        }
        BreakAction::Available {
            allowance_left_secs,
        } => {
            let text = format!("Take a break from {name}");
            let left = format_duration(allowance_left_secs);
            let tooltip = format!(
                "{} ({left} left today)",
                named(text.clone(), "Take a break")
            );
            button(coffee, tooltip, text, Action::Break(id.clone()))
        }
    };
    let (stop, lock) = ("media-playback-stop-symbolic", "changes-prevent-symbolic");
    let end = match stop_action(b, now) {
        StopAction::UndoGrace => {
            let text = format!("Undo start {name}");
            button(
                stop,
                named(text.clone(), "Undo start"),
                text,
                Action::Stop(id.clone()),
            )
        }
        StopAction::Stop => {
            let tooltip = named(format!("Stop {name}"), "Stop block");
            button(
                stop,
                tooltip,
                format!("Stop block {name}"),
                Action::Stop(id.clone()),
            )
        }
        StopAction::Unlock(state) => {
            let action = match state {
                UnlockActionState::CooldownClaim => "Confirm unlock",
                UnlockActionState::CooldownPending => "Cooldown pending",
                UnlockActionState::Ready => "Unlock block",
            };
            let text = format!("{action} for {name}");
            let tooltip = match state {
                UnlockActionState::Ready => format!("Unlock {name}"),
                _ => text.clone(),
            };
            button(
                lock,
                named(tooltip, action),
                text,
                Action::Unlock(id.clone()),
            )
        }
        StopAction::LockedUntilEnd { .. } => {
            let text = format!("{name} is locked");
            button(
                lock,
                named(text.clone(), "Locked"),
                text,
                Action::Unlock(id.clone()),
            )
        }
    };
    let text = format!("Add {QUICK_ADD_MINUTES} minutes to {name}");
    let tooltip = if needs_confirmation(b) {
        format!("{text}…")
    } else {
        text.clone()
    };
    let add = button(
        "",
        tooltip,
        text,
        Action::AddTime(id.clone(), QUICK_ADD_MINUTES),
    );
    [pause, add, end]
}

impl View {
    pub fn new(status: Option<&Status>, now: f64) -> Self {
        let plain = |state, phase: &str, title: &str, countdown: String| Self {
            state,
            phase: phase.into(),
            class: "",
            title: title.into(),
            countdown,
            color: None,
            others: vec![],
            coach: None,
            break_button: None,
            add_button: None,
            stop_button: None,
        };
        let Some(status) = status else {
            return plain(State::Offline, "Offline", "DeepWork", "--:--".into());
        };
        if status.frozen_until > now {
            let left = format_clock(status.frozen_until - now);
            let view = plain(State::Frozen, "Frozen", "Screen Frozen", left);
            return Self {
                class: "locked",
                color: Some("blue".into()),
                ..view
            };
        }
        let coach = status.coach.as_ref();
        // The block that ends last counts.
        let end = |b: &BlockStatus| b.window_end.unwrap_or(0.0);
        let active = || status.blocks.iter().filter(|b| b.active);
        let Some(block) = active().max_by(|a, b| end(a).total_cmp(&end(b))) else {
            let Some(status) = coach else {
                return plain(State::Idle, "Idle", "DeepWork", "Ready".into());
            };
            let coach = Coach::new(status, now);
            let left = format_clock((status.planned_end_at - now).max(0.0));
            let view = plain(State::Coach, coach.phase, &coach.goal, left);
            return Self {
                class: coach.class,
                color: Some("blue".into()),
                stop_button: Some(Button {
                    icon: "media-playback-stop-symbolic",
                    tooltip: "End and review".into(),
                    name: format!("End Focus Coach session {}", coach.goal),
                    action: Action::StopCoach,
                }),
                coach: Some(coach),
                ..view
            };
        };
        let others = active().filter(|b| !std::ptr::eq(*b, block));
        let others: Vec<_> = others
            .map(|b| format!("{} — {}", b.config.name, phase(b, now).0))
            .collect();
        let (phase, class, left) = phase(block, now);
        let [break_button, add_button, stop_button] = buttons(block, now, !others.is_empty());
        Self {
            class,
            color: Some(block.config.color.clone()),
            others,
            coach: coach.map(|coach| Coach::new(coach, now)),
            break_button,
            add_button,
            stop_button,
            ..plain(
                State::Active,
                &phase,
                &block.config.name,
                format_clock(left),
            )
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state, State::Frozen | State::Active | State::Coach)
    }

    /// What a screen reader says when this changes, and whether that is urgent.
    pub fn announcement(&self) -> (String, bool) {
        let coach = self.coach.as_ref().map_or("", |coach| &coach.news);
        match self.state {
            State::Offline => ("DeepWork service offline.".into(), true),
            State::Frozen => ("Screen frozen.".into(), true),
            State::Idle => ("No active focus session.".into(), false),
            State::Active => {
                let block = format!("{}: {}. {coach}", self.phase, self.title);
                (block.trim_end().into(), false)
            }
            State::Coach => (coach.into(), false),
        }
    }
}

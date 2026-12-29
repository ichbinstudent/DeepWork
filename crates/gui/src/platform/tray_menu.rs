//! What the tray shows, independent of how the OS displays it: the icon,
//! tooltip, countdown and menu for a status.

use deepwork_core::client::ClientError;
use deepwork_core::model::{LockKind, freeze_restore_window};
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::{format_duration, format_time};
use gtk::{gio, glib};

use crate::block_actions::{
    BreakAction, OfflineCategory, StopAction, UnlockActionState, break_action,
    classify_offline_error, stop_action,
};
use crate::platform::Action;

/// The tray icons, one per state (`resources/tray/deepwork-<name>-symbolic.svg`).
pub const ICONS: &[&str] = &[
    "idle",
    "active",
    "locked",
    "break",
    "frozen",
    "offline",
    "coach-warn",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub toggle: Option<bool>,
    pub action: Option<Action>,
    pub children: Vec<Item>,
    /// A symbolic icon from the icon theme, drawn in the menu's text color
    /// (where the tray shows menu icons).
    pub icon: Option<&'static str>,
}

/// Marks locked blocks (flat and single-colored, unlike an emoji).
pub const LOCK_ICON: &str = "changes-prevent-symbolic";

impl Item {
    pub fn new(label: impl Into<String>, action: Action) -> Self {
        Self {
            label: label.into(),
            enabled: true,
            separator: false,
            toggle: None,
            action: Some(action),
            children: vec![],
            icon: None,
        }
    }
    pub fn info(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            enabled: false,
            separator: false,
            toggle: None,
            action: None,
            children: vec![],
            icon: None,
        }
    }
    pub fn submenu(label: impl Into<String>, children: Vec<Item>) -> Self {
        Self {
            label: label.into(),
            enabled: true,
            separator: false,
            toggle: None,
            action: None,
            children,
            icon: None,
        }
    }
    pub fn with_icon(mut self, icon: Option<&'static str>) -> Self {
        self.icon = icon;
        self
    }
    pub fn separator() -> Self {
        Self {
            label: String::new(),
            enabled: true,
            separator: true,
            toggle: None,
            action: None,
            children: vec![],
            icon: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub icon: &'static str,
    pub title: String,
    /// The countdown shown next to the icon (empty when hidden).
    pub label: String,
    pub tooltip: String,
    /// Dynamic status description for assistive technologies (e.g. `IconAccessibleDesc`).
    pub accessible_desc: String,
}

#[cfg_attr(windows, allow(dead_code))] // no timer next to the icon there
pub fn load_show_timer() -> bool {
    crate::prefs::load_show_timer()
}

#[cfg_attr(windows, allow(dead_code))]
pub fn save_show_timer(on: bool) {
    crate::prefs::save_show_timer(on);
}

pub fn icon_svg(name: &str) -> Option<glib::Bytes> {
    gio::resources_lookup_data(
        &format!("/io/github/ichbinstudent/DeepWork/tray/deepwork-{name}-symbolic.svg"),
        gio::ResourceLookupFlags::NONE,
    )
    .ok()
}

/// An icon at `size` pixels with its glyph in `color` (e.g. `#ffffff`).
pub fn render(name: &str, size: i32, color: &str) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    let svg = icon_svg(name)?;
    let svg = String::from_utf8_lossy(&svg).replace("#222", color);
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(svg.as_bytes()));
    let pb = gtk::gdk_pixbuf::Pixbuf::from_stream_at_scale(
        &stream,
        size,
        size,
        true,
        gio::Cancellable::NONE,
    )
    .ok()?;
    if pb.has_alpha() {
        Some(pb)
    } else {
        pb.add_alpha(false, 0, 0, 0).ok()
    }
}

/// "1h 05m", "42m", "<1m"
fn short_clock(secs: f64) -> String {
    let m = (secs / 60.0).ceil() as u64;
    if m >= 60 {
        format!("{}h {:02}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}

fn block_left(b: &BlockStatus, now: f64) -> String {
    match b.window_end {
        Some(end) => format!(
            "{} left",
            format_duration(((end - now) / 60.0).ceil() * 60.0)
        ),
        None => String::new(),
    }
}

/// Whether starting or extending `block` from the tray menu must open the
/// confirmation dialog instead of calling the daemon immediately.
pub fn needs_confirmation(block: &BlockStatus) -> bool {
    block.config.lock != LockKind::None || block.locked
}

/// Whether skipping the next scheduled window for `block` from the tray menu
/// must open a dialog (unlock or exit cooldown) instead of running directly.
pub fn schedule_skip_needs_dialog(block: &BlockStatus) -> bool {
    block.active || block.locked || block.settings_locked || block.session_locked
}

fn append_schedule_items(items: &mut Vec<Item>, b: &BlockStatus, now: f64) {
    if !b.config.schedule_enabled || b.config.schedule.is_empty() {
        return;
    }
    items.push(Item::separator());
    if b.schedule_paused_until > now {
        items.push(Item::info(format!(
            "Schedule paused until {}",
            format_time(b.schedule_paused_until)
        )));
        items.push(Item::new(
            "Resume schedule",
            Action::ResumeSchedule(b.id.clone()),
        ));
    } else {
        let skip_suffix = if schedule_skip_needs_dialog(b) {
            "…"
        } else {
            ""
        };
        items.push(Item::new(
            format!("Skip next scheduled window{skip_suffix}"),
            Action::SkipNextSchedule(b.id.clone()),
        ));
        items.push(Item::new(
            "Pause schedule…",
            Action::PauseSchedule(b.id.clone()),
        ));
    }
}

fn freeze_submenu(s: &Status, now: f64) -> Item {
    let mut children: Vec<Item> = [
        (15, "15 minutes…"),
        (30, "30 minutes…"),
        (60, "1 hour…"),
        (120, "2 hours…"),
        (240, "4 hours…"),
    ]
    .iter()
    .map(|(m, label)| Item::new(*label, Action::Freeze(*m)))
    .collect();
    children.push(Item::new("Other duration…", Action::Open(Some("freeze"))));

    if s.settings.freeze_schedule_enabled && !s.settings.freeze_schedule.is_empty() {
        children.push(Item::separator());
        if s.freeze_skip_until > now {
            children.push(Item::info(format!(
                "Next freeze skipped until {}",
                format_time(s.freeze_skip_until)
            )));
            let window = freeze_restore_window(&s.settings, s.freeze_skip_until, now);
            let label = if window.is_some() {
                "Restore scheduled freeze…"
            } else {
                "Restore scheduled freeze"
            };
            children.push(Item::new(label, Action::ResumeFreezeSchedule));
        } else {
            children.push(Item::new(
                "Skip next scheduled freeze…",
                Action::SkipNextFreeze,
            ));
        }
    }
    Item::submenu("Freeze computer", children)
}

fn format_locked_block_label(base: String, lock_suffix: Option<String>) -> String {
    match lock_suffix {
        Some(suffix) => format!("{base} ({suffix})"),
        None => base,
    }
}

fn format_accessible_desc(headline: &str, countdown: &str) -> String {
    if countdown.is_empty() {
        format!("DeepWork — {headline}")
    } else {
        format!("DeepWork — {headline} ({countdown} left)")
    }
}

// ----------------------------------------------------------------------------- state -> look/menu

fn offline_tray(
    error: Option<&ClientError>,
    mini_timer_open: bool,
    audio_muted: bool,
) -> (Look, Vec<Item>) {
    // Without an error, the service hasn't answered yet: the app has just started.
    let category = error.map(|error| classify_offline_error(Some(error)));
    let (tooltip, menu_info, accessible_headline) = match category {
        None => ("Connecting…", "Connecting…", "Connecting"),
        Some(OfflineCategory::ServiceNotRunning) => (
            "The DeepWork service isn't running",
            "Service isn't running",
            "Offline, the DeepWork service isn't running",
        ),
        Some(OfflineCategory::PermissionDenied) => (
            "Access to the DeepWork service was denied",
            "Access denied",
            "Offline, access to the DeepWork service was denied",
        ),
        Some(OfflineCategory::PipeSpoofed) => (
            "Security warning: unexpected DeepWork service",
            "Security warning: unexpected service",
            "Offline, another program is posing as the DeepWork service",
        ),
        Some(OfflineCategory::Protocol(_)) => (
            "Invalid response from the DeepWork service",
            "Service protocol error",
            "Offline, invalid response from the DeepWork service",
        ),
        Some(OfflineCategory::Unavailable(_)) => (
            "Can't reach the DeepWork service",
            "Service unavailable",
            "Offline, can't reach the DeepWork service",
        ),
    };
    let look = Look {
        icon: if error.is_some() { "offline" } else { "idle" },
        title: "DeepWork".into(),
        label: String::new(),
        tooltip: tooltip.into(),
        accessible_desc: format_accessible_desc(accessible_headline, ""),
    };
    let mut mini = Item::new("Show mini-timer", Action::ToggleMiniTimer);
    mini.toggle = Some(mini_timer_open);
    let mut mute_audio = Item::new("Mute audio", Action::ToggleAudioMute);
    mute_audio.toggle = Some(audio_muted);
    let items = vec![
        Item::info(menu_info),
        Item::separator(),
        mini,
        mute_audio,
        Item::new("Open DeepWork", Action::Open(None)),
        Item::new("Quit", Action::Quit),
    ];
    (look, items)
}

fn short_intent(intent: &str, max_chars: usize) -> String {
    let count = intent.chars().count();
    if count <= max_chars {
        intent.to_string()
    } else {
        let prefix: String = intent.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

fn global_status_look(
    s: &Status,
    active: &[&BlockStatus],
    now: f64,
    frozen: bool,
) -> (&'static str, String, String) {
    let enforcing = active.iter().any(|b| b.enforcing);
    let end = active
        .iter()
        .filter_map(|b| b.window_end)
        .fold(0.0, f64::max);

    if frozen {
        (
            "frozen",
            format!("Frozen until {}", format_time(s.frozen_until)),
            short_clock(s.frozen_until - now),
        )
    } else if let Some(coach) = s
        .coach
        .as_ref()
        .filter(|c| c.visual_state.is_ambient_warning())
    {
        let left = (coach.planned_end_at - now).max(0.0);
        let label = if enforcing {
            short_clock(end - now)
        } else {
            short_clock(left)
        };
        (
            "coach-warn",
            format!("Focus Coach check-in — {}", short_intent(&coach.intent, 48)),
            label,
        )
    } else if !active.is_empty() && !enforcing {
        let back = active
            .iter()
            .map(|b| {
                if b.paused {
                    b.pause_until
                } else {
                    now + b.pomodoro.map(|p| p.1).unwrap_or(0.0)
                }
            })
            .fold(f64::MAX, f64::min);
        (
            "break",
            format!("On a break until {}", format_time(back)),
            short_clock(back - now),
        )
    } else if enforcing {
        let locked = active.iter().any(|b| b.session_locked);
        (
            if locked { "locked" } else { "active" },
            format!(
                "Blocking until {}{}",
                format_time(end),
                if locked { " · locked" } else { "" }
            ),
            short_clock(end - now),
        )
    } else if let Some(coach) = s.coach.as_ref() {
        (
            "active",
            format!(
                "Focus Coach until {} — {}",
                format_time(coach.planned_end_at),
                short_intent(&coach.intent, 48)
            ),
            short_clock((coach.planned_end_at - now).max(0.0)),
        )
    } else {
        ("idle", "Not blocking anything".to_string(), String::new())
    }
}

fn active_block_submenu(b: &BlockStatus, now: f64) -> Item {
    let suffix = if needs_confirmation(b) { "…" } else { "" };
    let mut sub = vec![
        Item::new(
            format!("Add 15 minutes{suffix}"),
            Action::AddTime(b.id.clone(), 15),
        ),
        Item::new(
            format!("Add 1 hour{suffix}"),
            Action::AddTime(b.id.clone(), 60),
        ),
    ];
    match break_action(b, now) {
        BreakAction::EndBreak => {
            sub.push(Item::new("End break", Action::EndBreak(b.id.clone())));
        }
        BreakAction::Cooldown { remaining_secs } => {
            sub.push(Item::info(format!(
                "Break cooldown ({} left)",
                format_duration(remaining_secs)
            )));
        }
        BreakAction::Available {
            allowance_left_secs,
        } => {
            sub.push(Item::new(
                format!(
                    "Take a break… ({} left today)",
                    format_duration(allowance_left_secs)
                ),
                Action::Break(b.id.clone()),
            ));
        }
        BreakAction::None => {}
    }
    sub.push(Item::separator());
    match stop_action(b, now) {
        StopAction::UndoGrace => {
            sub.push(Item::new("Undo start", Action::Stop(b.id.clone())));
        }
        StopAction::Stop => {
            sub.push(Item::new("Stop…", Action::Stop(b.id.clone())));
        }
        StopAction::Unlock(state) => {
            let unlock_label = match state {
                UnlockActionState::CooldownClaim => "Confirm unlock…",
                UnlockActionState::CooldownPending => "Cooldown pending…",
                UnlockActionState::Ready => "Unlock…",
            };
            sub.push(Item::new(unlock_label, Action::Unlock(b.id.clone())));
        }
        StopAction::LockedUntilEnd { until_restart } => {
            sub.push(Item::info(if until_restart {
                "Locked until restart"
            } else {
                "Locked until it ends"
            }));
        }
    }
    append_schedule_items(&mut sub, b, now);
    let state = if b.on_break {
        "on a break".to_string()
    } else {
        block_left(b, now)
    };
    let label = format_locked_block_label(
        format!("{} — {state}", b.config.name),
        b.session_locked.then(|| "Locked".to_string()),
    );
    Item::submenu(label, sub).with_icon(b.session_locked.then_some(LOCK_ICON))
}

fn idle_preset_menu(idle: &[&BlockStatus], now: f64) -> Item {
    let blocks = idle
        .iter()
        .map(|b| {
            let suffix = if needs_confirmation(b) { "…" } else { "" };
            let mut durations: Vec<Item> = [
                (25, "25 minutes"),
                (60, "1 hour"),
                (120, "2 hours"),
                (240, "4 hours"),
            ]
            .iter()
            .map(|(m, l)| Item::new(format!("{l}{suffix}"), Action::Start(b.id.clone(), *m)))
            .collect();
            durations.push(Item::new(
                "Other duration…",
                Action::StartCustom(b.id.clone()),
            ));
            append_schedule_items(&mut durations, b, now);
            let label = format_locked_block_label(
                b.config.name.clone(),
                (b.config.lock != LockKind::None)
                    .then(|| format!("Lock: {}", b.config.lock.label())),
            );
            Item::submenu(label, durations)
                .with_icon((b.config.lock != LockKind::None).then_some(LOCK_ICON))
        })
        .collect();
    Item::submenu("Start a block", blocks)
}

/// The tray's look and menu for a status. `show_timer` is the "show timer"
/// menu toggle, where the tray can show text next to the icon (`None`: it
/// can't, and the countdown goes in [`Look::label`] for the tooltip).
/// `mini_timer_open` controls the checked state of the floating mini-timer toggle.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compute(
    status: Option<&Status>,
    error: Option<&ClientError>,
    now: f64,
    show_timer: Option<bool>,
    mini_timer_open: bool,
) -> (Look, Vec<Item>) {
    compute_with_audio(status, error, now, show_timer, mini_timer_open, false)
}

/// Same as [`compute`], with the checked state of the audio mute toggle.
pub fn compute_with_audio(
    status: Option<&Status>,
    error: Option<&ClientError>,
    now: f64,
    show_timer: Option<bool>,
    mini_timer_open: bool,
    audio_muted: bool,
) -> (Look, Vec<Item>) {
    let Some(s) = status else {
        return offline_tray(error, mini_timer_open, audio_muted);
    };

    let active: Vec<&BlockStatus> = s.blocks.iter().filter(|b| b.active).collect();
    let idle: Vec<&BlockStatus> = s.blocks.iter().filter(|b| !b.active).collect();
    let frozen = s.frozen_until > now;

    let (icon, headline, label) = global_status_look(s, &active, now, frozen);
    let mut items = vec![Item::info(headline.clone())];

    if !active.is_empty() {
        items.push(Item::separator());
        items.extend(active.iter().map(|b| active_block_submenu(b, now)));
    }

    let mut actions = vec![];
    if s.coach.is_some() {
        actions.push(Item::new("End Focus Coach session", Action::StopCoach));
    } else {
        actions.push(Item::new("Start Focus Coach…", Action::StartCoach));
    }
    if !idle.is_empty() {
        actions.push(idle_preset_menu(&idle, now));
    } else if s.blocks.is_empty() {
        actions.push(Item::new("Create a block…", Action::Open(Some("focus"))));
    }
    let can_freeze = s.capabilities.os.is_empty() || s.capabilities.freeze;
    if !frozen && can_freeze {
        actions.push(freeze_submenu(s, now));
    }
    if !actions.is_empty() {
        items.push(Item::separator());
        items.extend(actions);
    }
    items.push(Item::separator());
    if let Some(on) = show_timer {
        let mut timer = Item::new("Show timer in top bar", Action::ToggleTimer);
        timer.toggle = Some(on);
        items.push(timer);
    }
    let mut mini = Item::new("Show mini-timer", Action::ToggleMiniTimer);
    mini.toggle = Some(mini_timer_open);
    items.push(mini);
    let mut mute_audio = Item::new("Mute audio", Action::ToggleAudioMute);
    mute_audio.toggle = Some(audio_muted);
    items.push(mute_audio);
    items.push(Item::new("Open DeepWork", Action::Open(None)));
    items.push(Item::new("Quit", Action::Quit));

    let accessible_desc = format_accessible_desc(&headline, &label);
    let look = Look {
        icon,
        title: "DeepWork".into(),
        label: if show_timer != Some(false) {
            label
        } else {
            String::new()
        },
        tooltip: headline,
        accessible_desc,
    };
    (look, items)
}

#[cfg(test)]
pub mod test_util {
    use super::*;
    use deepwork_core::model::BlockConfig;

    pub fn block(active: bool, locked: bool) -> BlockStatus {
        deepwork_core::make!(
            BlockStatus, id: "b1",
            config: deepwork_core::make!(BlockConfig, name: "Social", lock: LockKind::Random),
            active: active, enforcing: active, locked: locked, session_locked: active && locked,
            settings_locked: locked, window_start: active.then_some(0.0),
            window_end: active.then_some(3900.0),
        )
    }

    pub fn status(blocks: Vec<BlockStatus>) -> Status {
        deepwork_core::make!(Status, version: "x", blocks: blocks)
    }
}

#[cfg(test)]
mod tests;

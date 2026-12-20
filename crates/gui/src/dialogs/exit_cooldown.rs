use adw::prelude::*;
use deepwork_core::model::EXIT_COOLDOWN_GRACE;

use crate::a11y;

const EXIT_COOLDOWN_WARNING_SECONDS: f64 = 15.0;
pub(crate) const EXIT_COOLDOWN_ANNOUNCE_KEY: &str = "exit_cooldown";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitCooldownPhase {
    Starting,
    Counting,
    Ready,
    Warning,
    Expired,
}

impl ExitCooldownPhase {
    pub(crate) fn state_key(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Counting => "counting",
            Self::Ready => "ready",
            Self::Warning => "warning",
            Self::Expired => "expired",
        }
    }
}

pub(crate) struct ExitCooldownView {
    pub(crate) phase: ExitCooldownPhase,
    pub(crate) countdown: String,
    pub(crate) detail: String,
    pub(crate) can_stop: bool,
    pub(crate) show_extend: bool,
    pub(crate) announcement: Option<String>,
    pub(crate) priority: gtk::AccessibleAnnouncementPriority,
}

pub(crate) fn format_grace_remaining(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    if mins > 0 && rem > 0 {
        format!("{mins}m {rem}s")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{rem}s")
    }
}

pub(crate) fn exit_cooldown_status_box() -> gtk::Box {
    let timer_box = a11y::status_region(4, "Exit cooldown status");
    timer_box.set_orientation(gtk::Orientation::Vertical);
    timer_box.set_halign(gtk::Align::Center);
    timer_box
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn describe_exit_cooldown(
    exit_cooldown_until: f64,
    now: f64,
    saw_cooldown: bool,
) -> ExitCooldownView {
    describe_exit_cooldown_for(
        exit_cooldown_until,
        now,
        saw_cooldown,
        "Stop Block",
        "Ready to stop.",
    )
}

pub(super) fn describe_exit_cooldown_for(
    exit_cooldown_until: f64,
    now: f64,
    saw_cooldown: bool,
    confirm_label: &str,
    ready_detail: &str,
) -> ExitCooldownView {
    if exit_cooldown_until > now {
        let left = (exit_cooldown_until - now).ceil().max(1.0) as u64;
        let wait_text = if left == 1 {
            "1 second".to_string()
        } else {
            format!("{left} seconds")
        };
        ExitCooldownView {
            phase: ExitCooldownPhase::Counting,
            countdown: format!("{left}s"),
            detail: format!("Wait {wait_text} before confirming"),
            can_stop: false,
            show_extend: false,
            announcement: Some(format!(
                "Exit cooldown started. Wait {wait_text} before confirming."
            )),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        }
    } else if exit_cooldown_until > 0.0 {
        let grace_left = exit_cooldown_until + EXIT_COOLDOWN_GRACE - now;
        if grace_left <= 0.0 {
            ExitCooldownView {
                phase: ExitCooldownPhase::Expired,
                countdown: "Expired".to_string(),
                detail: "Ready window expired. A new 30-second cooldown is required.".to_string(),
                can_stop: false,
                show_extend: false,
                announcement: Some(
                    "Ready window expired. A new 30-second cooldown is required.".to_string(),
                ),
                priority: gtk::AccessibleAnnouncementPriority::High,
            }
        } else {
            let secs = grace_left.ceil().max(1.0) as u64;
            let remaining = format_grace_remaining(secs);
            if grace_left <= EXIT_COOLDOWN_WARNING_SECONDS {
                ExitCooldownView {
                    phase: ExitCooldownPhase::Warning,
                    countdown: "Ready".to_string(),
                    detail: format!("{ready_detail} Window expires in {remaining}."),
                    can_stop: true,
                    show_extend: true,
                    announcement: Some(format!(
                        "Ready window expires in {remaining}. Select {confirm_label} or Extend 1 min."
                    )),
                    priority: gtk::AccessibleAnnouncementPriority::High,
                }
            } else {
                ExitCooldownView {
                    phase: ExitCooldownPhase::Ready,
                    countdown: "Ready".to_string(),
                    detail: format!("{ready_detail} Window expires in {remaining}."),
                    can_stop: true,
                    show_extend: true,
                    announcement: Some(format!(
                        "{ready_detail} Window expires in {remaining}. You can select {confirm_label} or extend by 1 minute."
                    )),
                    priority: gtk::AccessibleAnnouncementPriority::Medium,
                }
            }
        }
    } else if saw_cooldown {
        ExitCooldownView {
            phase: ExitCooldownPhase::Expired,
            countdown: "Expired".to_string(),
            detail: "Ready window expired. A new 30-second cooldown is required.".to_string(),
            can_stop: false,
            show_extend: false,
            announcement: Some(
                "Ready window expired. A new 30-second cooldown is required.".to_string(),
            ),
            priority: gtk::AccessibleAnnouncementPriority::High,
        }
    } else {
        ExitCooldownView {
            phase: ExitCooldownPhase::Starting,
            countdown: "Starting…".to_string(),
            detail: "Starting exit cooldown…".to_string(),
            can_stop: false,
            show_extend: false,
            announcement: None,
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        }
    }
}

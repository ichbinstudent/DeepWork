//! OS-specific parts of the app. Everything else is plain GTK and runs
//! wherever GTK 4 and libadwaita do.
//!
//! - [`tray`]: the top-bar / system-tray indicator (what it shows is in
//!   [`tray_menu`])
//! - [`apps`]: turning installed apps into block rules, and listing the
//!   apps that are running
//!
//! Features the service can't provide on an OS are reported in
//! `Status::capabilities`; pages hide or disable them.

#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
pub(crate) mod app_cache;
pub mod dnd_model;
#[cfg(not(windows))]
pub(crate) mod gio_apps;
pub mod hotkey_model;
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))] // no tray there
pub mod tray_menu;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{apps, dnd, hotkeys, tray};

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub use windows::{apps, dnd, hotkeys, tray};

#[cfg(not(any(target_os = "linux", windows)))]
mod fallback;
#[cfg(not(any(target_os = "linux", windows)))]
pub use fallback::{apps, dnd, hotkeys, tray};

// Compile the fallbacks in Linux test builds too, so they don't rot.
#[cfg(all(test, target_os = "linux"))]
#[allow(dead_code)]
mod fallback;

/// Urgency/severity of a desktop notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationUrgency {
    /// Routine informational status (respects Windows Quiet Time).
    Info,
    /// Important warning such as the 7-day hardcore admin recovery window (bypasses Quiet Time).
    Warning,
    /// Actionable failure such as a tray command error (bypasses Quiet Time).
    Error,
}

impl NotificationUrgency {
    #[cfg(any(windows, test))]
    pub fn is_urgent(self) -> bool {
        matches!(self, Self::Warning | Self::Error)
    }
}

/// Something the user picked in the tray menu (no tray on some systems).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Open(Option<&'static str>),
    Start(String, u32),
    StartCustom(String),
    AddTime(String, u32),
    Stop(String),
    Unlock(String),
    Break(String),
    EndBreak(String),
    Freeze(u32),
    SkipNextFreeze,
    ResumeFreezeSchedule,
    PauseSchedule(String),
    SkipNextSchedule(String),
    ResumeSchedule(String),
    ToggleTimer,
    ToggleMiniTimer,
    ToggleAudioMute,
    StartCoach,
    StopCoach,
    /// Shows how the latest Focus Coach session went.
    ReviewCoach,
    Quit,
}

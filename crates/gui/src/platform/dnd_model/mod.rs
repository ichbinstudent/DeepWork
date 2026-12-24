//! Cross-platform native Do Not Disturb model, focus-block state reconciliation,
//! and ownership/restoration state machine.

use deepwork_core::protocol::{BlockStatus, Status};

use crate::prefs::DndPrefs;

/// Default message shown when automatic OS Do Not Disturb is unavailable on the current desktop.
#[cfg_attr(windows, allow(dead_code))]
pub const UNSUPPORTED_DND_DETAIL: &str = "Automatic Do Not Disturb is not supported on this \
    desktop environment. You can use Automation hooks below to toggle notifications with a \
    custom command.";

/// Which native OS notification suppression backend is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum DndBackendKind {
    Gnome,
    KdePlasma,
    Xfce,
    Windows,
    Unsupported,
}

/// Live capability and enforcement state reported by the OS Do Not Disturb backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DndStatus {
    pub backend: DndBackendKind,
    pub available: bool,
    /// True while DeepWork is actively suppressing OS notifications for a focus block.
    pub active: bool,
    /// Status, hint, or error message displayed inline in Settings.
    pub detail: Option<String>,
    pub is_error: bool,
}

impl DndStatus {
    #[cfg_attr(windows, allow(dead_code))]
    pub fn unsupported(detail: impl Into<String>) -> Self {
        Self {
            backend: DndBackendKind::Unsupported,
            available: false,
            active: false,
            detail: Some(detail.into()),
            is_error: false,
        }
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub fn checking(backend: DndBackendKind) -> Self {
        Self {
            backend,
            available: false,
            active: false,
            detail: Some("Checking desktop Do Not Disturb support…".to_string()),
            is_error: false,
        }
    }
}

/// Returns `true` if `block` should keep OS Do Not Disturb active under `pause_during_breaks`.
pub fn block_qualifies_for_dnd(block: &BlockStatus, pause_during_breaks: bool) -> bool {
    if block.enforcing {
        return !(pause_during_breaks && block.on_break);
    }
    if !block.active {
        return false;
    }
    if block.on_break {
        !pause_during_breaks
    } else {
        !block.paused
    }
}

/// Compute whether OS Do Not Disturb should be enabled for the current daemon `status` and `prefs`.
pub fn desired_dnd(status: Option<&Status>, prefs: &DndPrefs) -> bool {
    if !prefs.enabled {
        return false;
    }
    let Some(status) = status else {
        return false;
    };
    status
        .blocks
        .iter()
        .any(|block| block_qualifies_for_dnd(block, prefs.pause_during_breaks))
}

/// Action the OS backend should execute in response to a state-machine transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DndAction {
    /// No OS call required.
    NoOp,
    /// Snapshot the prior OS DND state and enable DND if it is not already enabled.
    Acquire,
    /// Restore OS DND to the given value (`false` when DeepWork enabled it).
    Restore(bool),
}

/// Pure state machine tracking DeepWork's ownership of OS Do Not Disturb and
/// coordinating asynchronous OS reads/writes without losing transitions.
#[derive(Debug, Default)]
pub struct DndStateMachine {
    /// Whether DeepWork is currently holding an active DND session for enforcing blocks.
    engaged: bool,
    /// Snapshot of the OS DND state taken immediately before DeepWork engaged.
    /// `Some(false)` means OS DND was off and DeepWork enabled it (so DeepWork must restore `false`).
    /// `Some(true)` means the user already had OS DND on (so DeepWork must not turn it off).
    prior_os_dnd: Option<bool>,
    /// Most recent desired state requested by the controller.
    latest_desired: bool,
    /// Whether an asynchronous OS acquire or restore operation is currently running.
    in_flight: bool,
}

impl DndStateMachine {
    pub fn new() -> Self {
        Self::default()
    }

    /// True while DeepWork is actively suppressing notifications for a focus block.
    pub fn is_active(&self) -> bool {
        self.engaged && self.prior_os_dnd == Some(false)
    }

    /// Latest desired DND state recorded by the controller.
    #[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
    pub fn latest_desired(&self) -> bool {
        self.latest_desired
    }

    /// Record a new desired DND state and return the next OS action to run (if any).
    pub fn set_desired(&mut self, desired: bool) -> DndAction {
        self.latest_desired = desired;
        self.next_action()
    }

    /// Complete an in-flight `Acquire` operation.
    /// `prior_os_dnd` is the OS DND state observed before DeepWork enabled DND.
    pub fn on_acquire_complete(&mut self, result: Result<bool, ()>) -> DndAction {
        self.in_flight = false;
        match result {
            Ok(prior) => {
                self.engaged = true;
                self.prior_os_dnd = Some(prior);
                // If desired flipped to false while acquire was in flight, restore immediately.
                self.next_action()
            }
            Err(()) => {
                self.engaged = false;
                self.prior_os_dnd = None;
                DndAction::NoOp
            }
        }
    }

    /// Complete an in-flight `Restore` operation.
    pub fn on_restore_complete(&mut self, result: Result<(), ()>) -> DndAction {
        self.in_flight = false;
        let _ = result;
        self.engaged = false;
        self.prior_os_dnd = None;
        // If desired flipped back to true while restore was in flight, acquire immediately.
        self.next_action()
    }

    /// Determine whether a synchronous restore is needed on clean application shutdown.
    /// Returns `Some(false)` only when DeepWork actually enabled OS DND.
    pub fn shutdown_restore_target(&mut self) -> Option<bool> {
        let target = if self.engaged && self.prior_os_dnd == Some(false) {
            Some(false)
        } else {
            None
        };
        self.engaged = false;
        self.prior_os_dnd = None;
        self.latest_desired = false;
        self.in_flight = false;
        target
    }

    fn next_action(&mut self) -> DndAction {
        if self.in_flight {
            return DndAction::NoOp;
        }
        if self.latest_desired && !self.engaged {
            self.in_flight = true;
            return DndAction::Acquire;
        }
        if !self.latest_desired && self.engaged {
            match self.prior_os_dnd {
                Some(false) => {
                    self.in_flight = true;
                    return DndAction::Restore(false);
                }
                Some(true) | None => {
                    // User already had DND enabled (or we never mutated OS state): release cleanly.
                    self.engaged = false;
                    self.prior_os_dnd = None;
                    return DndAction::NoOp;
                }
            }
        }
        DndAction::NoOp
    }
}

/// Ordered candidate Linux DND backends derived from `XDG_CURRENT_DESKTOP`.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub fn detect_linux_desktop(xdg_current_desktop: Option<&str>) -> Vec<DndBackendKind> {
    let mut candidates = Vec::new();
    let Some(raw) = xdg_current_desktop else {
        return candidates;
    };
    for part in raw.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        let lower = part.to_ascii_lowercase();
        let kind = if lower.contains("gnome") || lower == "unity" || lower == "budgie" {
            Some(DndBackendKind::Gnome)
        } else if lower.contains("kde") || lower.contains("plasma") {
            Some(DndBackendKind::KdePlasma)
        } else if lower.contains("xfce") {
            Some(DndBackendKind::Xfce)
        } else {
            None
        };
        if let Some(kind) = kind
            && !candidates.contains(&kind)
        {
            candidates.push(kind);
        }
    }
    candidates
}

#[cfg(test)]
mod tests;

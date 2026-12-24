//! Pure state models and schedule helpers for the Freeze page.

use deepwork_core::model::{
    CompiledSchedule, EXIT_COOLDOWN_GRACE, EXIT_COOLDOWN_SECONDS, Settings, current_zone,
    freeze_restore_window_at, freeze_schedule_weakening, normalize_schedule,
    validate_freeze_schedule,
};
use deepwork_core::protocol::{FreezeBlockGuard, FreezeBlockGuardReason, FreezeGuardStatus};
use deepwork_core::{describe_schedule, format_duration, format_time};

use crate::util::MODE_DURATION;

pub(super) const CHOICES: &[(u32, &str)] = &[
    (15, "15 min"),
    (30, "30 min"),
    (60, "1 hour"),
    (120, "2 hours"),
    (240, "4 hours"),
];

pub(super) const DESCRIPTION: &str = "Lock your whole computer for a while. The screen locks right away and \
     locks again every time it's unlocked, until the timer runs out. There's no way to end it early.";

const IMMINENT_FREEZE_SECS: f64 = 60.0 * 60.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NextFreezeDisplay {
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) can_skip: bool,
    pub(super) can_restore: bool,
    pub(super) restore_locks_until: Option<u64>,
    pub(super) imminent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FreezeGuardNotice {
    pub(super) icon_name: &'static str,
    pub(super) message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RestorePromptCopy {
    pub(super) heading: &'static str,
    pub(super) body: String,
    pub(super) confirm_label: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FreezeCooldownDisplay {
    pub(super) message: String,
    pub(super) ready: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WeakeningPromptCopy {
    pub(super) heading: &'static str,
    pub(super) body: &'static str,
    pub(super) confirm_label: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RemoteSync {
    Unchanged,
    UpdatedClean,
    UpdatedWhileDirty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SaveStart {
    AlreadySaving,
    Invalid(String),
    Started {
        ranges: Vec<[u32; 2]>,
        enabled: bool,
    },
}

/// Pure UI state for the immediate-freeze controls (duration vs. until-time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ImmediateFreezeState {
    pub(super) mode: u32,
    pub(super) minutes: u32,
}

impl ImmediateFreezeState {
    pub(super) fn new() -> Self {
        Self {
            mode: MODE_DURATION,
            minutes: 30,
        }
    }
}

/// Pure draft/saved reconciliation state machine for the recurring freeze schedule.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct ScheduleDraftState {
    draft_ranges: Vec<[u32; 2]>,
    draft_enabled: bool,
    saved_ranges: Vec<[u32; 2]>,
    saved_enabled: bool,
    syncing: bool,
    saving: bool,
    dirty: bool,
}

impl ScheduleDraftState {
    pub(super) fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(super) fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub(super) fn is_saving(&self) -> bool {
        self.saving
    }

    pub(super) fn set_syncing(&mut self, syncing: bool) {
        self.syncing = syncing;
    }

    pub(super) fn can_save_or_reset(&self) -> bool {
        self.dirty && !self.saving
    }

    pub(super) fn subtitle(&self) -> String {
        describe_schedule(&self.draft_ranges)
    }

    #[cfg(test)]
    pub(super) fn draft_ranges(&self) -> &[[u32; 2]] {
        &self.draft_ranges
    }

    #[cfg(test)]
    pub(super) fn draft_enabled(&self) -> bool {
        self.draft_enabled
    }

    #[cfg(test)]
    pub(super) fn saved_ranges(&self) -> &[[u32; 2]] {
        &self.saved_ranges
    }

    #[cfg(test)]
    pub(super) fn saved_enabled(&self) -> bool {
        self.saved_enabled
    }

    fn recompute_dirty(&mut self) {
        self.dirty =
            self.draft_ranges != self.saved_ranges || self.draft_enabled != self.saved_enabled;
    }

    /// Applies a preset range list (normalized) to the draft and returns the normalized ranges.
    pub(super) fn apply_preset(&mut self, ranges: &[[u32; 2]]) -> Vec<[u32; 2]> {
        let next = normalize_schedule(ranges);
        self.draft_ranges = next.clone();
        self.recompute_dirty();
        next
    }

    /// Updates the draft from a `ScheduleGrid` change. Returns `Some(normalized)` when the
    /// grid should be re-synced with normalized ranges.
    pub(super) fn apply_grid_change(&mut self, ranges: &[[u32; 2]]) -> Option<Vec<[u32; 2]>> {
        let normalized = normalize_schedule(ranges);
        let needs_grid_sync = normalized.as_slice() != ranges;
        self.draft_ranges = normalized;
        self.recompute_dirty();
        needs_grid_sync.then(|| self.draft_ranges.clone())
    }

    /// Handles a switch toggle. Returns `false` when suppressed by an active widget sync.
    pub(super) fn set_draft_enabled(&mut self, enabled: bool) -> bool {
        if self.syncing {
            return false;
        }
        self.draft_enabled = enabled;
        self.recompute_dirty();
        true
    }

    /// Discards local draft edits and returns `(saved_ranges, saved_enabled)`.
    pub(super) fn reset(&mut self) -> (Vec<[u32; 2]>, bool) {
        self.draft_ranges = self.saved_ranges.clone();
        self.draft_enabled = self.saved_enabled;
        self.recompute_dirty();
        (self.draft_ranges.clone(), self.draft_enabled)
    }

    /// Validates the draft without entering the `saving` state.
    pub(super) fn validate_draft(&self) -> SaveStart {
        if self.saving {
            return SaveStart::AlreadySaving;
        }
        match validate_freeze_schedule(&self.draft_ranges) {
            Ok(ranges) => SaveStart::Started {
                ranges,
                enabled: self.draft_enabled,
            },
            Err(e) => SaveStart::Invalid(e.0),
        }
    }

    /// Validates the draft and enters the `saving` state if not already saving.
    pub(super) fn begin_save(&mut self) -> SaveStart {
        let res = self.validate_draft();
        if matches!(res, SaveStart::Started { .. }) {
            self.saving = true;
        }
        res
    }

    /// Completes an in-flight save. Passing `Some((ranges, enabled))` commits the saved
    /// daemon state to both `saved_*` and `draft_*`; passing `None` preserves the draft.
    pub(super) fn finish_save(&mut self, synced: Option<(&[[u32; 2]], bool)>) {
        self.saving = false;
        if let Some((ranges, enabled)) = synced {
            self.saved_ranges = ranges.to_vec();
            self.saved_enabled = enabled;
            self.draft_ranges = ranges.to_vec();
            self.draft_enabled = enabled;
        }
        self.recompute_dirty();
    }

    /// Reconciles incoming daemon settings against local saved and draft state.
    pub(super) fn reconcile_remote(
        &mut self,
        remote_ranges: &[[u32; 2]],
        remote_enabled: bool,
    ) -> RemoteSync {
        let remote_changed =
            self.saved_ranges.as_slice() != remote_ranges || self.saved_enabled != remote_enabled;
        if !remote_changed {
            return RemoteSync::Unchanged;
        }
        self.saved_ranges = remote_ranges.to_vec();
        self.saved_enabled = remote_enabled;
        if !self.dirty {
            self.draft_ranges = self.saved_ranges.clone();
            self.draft_enabled = self.saved_enabled;
            self.recompute_dirty();
            RemoteSync::UpdatedClean
        } else {
            self.recompute_dirty();
            RemoteSync::UpdatedWhileDirty
        }
    }
}

pub(super) fn bedtime_daily_ranges() -> Vec<[u32; 2]> {
    let mut ranges = Vec::new();
    for d in 0..7u32 {
        ranges.push([d * 1440 + 23 * 60, (d + 1) * 1440]);
        ranges.push([d * 1440, d * 1440 + 7 * 60]);
    }
    normalize_schedule(&ranges)
}

pub(super) fn weeknights_ranges() -> Vec<[u32; 2]> {
    let mut ranges = Vec::new();
    // Sun..Thu 23:00-24:00 -> Mon..Fri 00:00-07:00
    for d in [6u32, 0, 1, 2, 3] {
        ranges.push([d * 1440 + 23 * 60, (d + 1) * 1440]);
        let next_d = (d + 1) % 7;
        ranges.push([next_d * 1440, next_d * 1440 + 7 * 60]);
    }
    normalize_schedule(&ranges)
}

pub(super) fn lunch_weekdays_ranges() -> Vec<[u32; 2]> {
    normalize_schedule(
        &(0..5u32)
            .map(|d| [d * 1440 + 12 * 60, d * 1440 + 13 * 60])
            .collect::<Vec<_>>(),
    )
}

pub(super) fn schedule_presets() -> Vec<(&'static str, Vec<[u32; 2]>)> {
    vec![
        ("Bedtime 23–07", bedtime_daily_ranges()),
        ("Weeknights 23–07", weeknights_ranges()),
        ("Lunch 12–13", lunch_weekdays_ranges()),
        ("Clear", vec![]),
    ]
}

pub(super) fn next_freeze_display(
    settings: &Settings,
    freeze_skip_until: f64,
    now: f64,
    frozen: bool,
    freeze_supported: bool,
) -> Option<NextFreezeDisplay> {
    if !freeze_supported
        || frozen
        || !settings.freeze_schedule_enabled
        || settings.freeze_schedule.is_empty()
    {
        return None;
    }
    let compiled = CompiledSchedule::new(&settings.freeze_schedule);
    let zone = current_zone();
    if freeze_skip_until > now {
        let next_at = compiled.next_start_from_in(freeze_skip_until, true, &zone);
        let subtitle = match next_at {
            Some(ts) => format!(
                "Skipped until {} · resumes {}",
                format_time(freeze_skip_until),
                format_time(ts)
            ),
            None => format!("Skipped until {}", format_time(freeze_skip_until)),
        };
        let restore_locks_until = freeze_restore_window_at(settings, freeze_skip_until, now, &zone)
            .map(|(_, end)| end.ceil() as u64);
        return Some(NextFreezeDisplay {
            title: "Next freeze skipped".into(),
            subtitle,
            can_skip: false,
            can_restore: true,
            restore_locks_until,
            imminent: false,
        });
    }
    let next_at = compiled.next_start_from_in(now, false, &zone)?;
    let remaining = (next_at - now).max(0.0);
    let imminent = remaining <= IMMINENT_FREEZE_SECS;
    Some(NextFreezeDisplay {
        title: if imminent {
            "Scheduled freeze starting soon".into()
        } else {
            "Next scheduled freeze".into()
        },
        subtitle: format!(
            "Starts {} (in {})",
            format_time(next_at),
            format_duration(remaining)
        ),
        can_skip: true,
        can_restore: false,
        restore_locks_until: None,
        imminent,
    })
}

fn guard_reason_phrase(reason: FreezeBlockGuardReason) -> &'static str {
    match reason {
        FreezeBlockGuardReason::Locked | FreezeBlockGuardReason::Unknown => "locked",
        FreezeBlockGuardReason::Active => "currently active",
    }
}

/// Inline guidance explaining why weakening edits are blocked by a block lock.
pub(super) fn weaken_blocked_message(guard: &FreezeBlockGuard) -> String {
    format!(
        "“{}” is {}, so weakening edits to the freeze schedule are paused. Strengthening edits \
         are still allowed.",
        guard.block_name,
        guard_reason_phrase(guard.reason)
    )
}

/// Inline guidance explaining why skipping the next freeze is blocked by a block lock.
pub(super) fn skip_blocked_message(guard: &FreezeBlockGuard) -> String {
    format!(
        "“{}” is {}, so skipping the next freeze is paused right now.",
        guard.block_name,
        guard_reason_phrase(guard.reason)
    )
}

/// Upfront inline guard notice for `ScheduleSection` derived from the daemon's
/// `FreezeGuardStatus`, or `None` when no guard notice should be shown.
pub(super) fn freeze_guard_notice(
    guard: &FreezeGuardStatus,
    cooldown_active: bool,
    freeze_supported: bool,
    frozen: bool,
) -> Option<FreezeGuardNotice> {
    if !freeze_supported || frozen {
        return None;
    }
    match (&guard.weaken_blocked_by, &guard.skip_blocked_by) {
        (Some(weaken), Some(skip)) if weaken.block_name == skip.block_name => {
            let phrase = if matches!(
                (weaken.reason, skip.reason),
                (
                    FreezeBlockGuardReason::Active,
                    FreezeBlockGuardReason::Active
                )
            ) {
                "currently active"
            } else {
                "locked"
            };
            Some(FreezeGuardNotice {
                icon_name: "dialog-warning-symbolic",
                message: format!(
                    "“{}” is {phrase} — weakening edits and skipping the next freeze are paused. \
                     Strengthening edits are still allowed.",
                    weaken.block_name
                ),
            })
        }
        (Some(weaken), Some(skip)) => Some(FreezeGuardNotice {
            icon_name: "dialog-warning-symbolic",
            message: format!(
                "Weakening edits are paused while “{}” is {}, and skipping is paused while “{}” \
                 is {}. Strengthening edits are still allowed.",
                weaken.block_name,
                guard_reason_phrase(weaken.reason),
                skip.block_name,
                guard_reason_phrase(skip.reason)
            ),
        }),
        (Some(weaken), None) => Some(FreezeGuardNotice {
            icon_name: "dialog-warning-symbolic",
            message: weaken_blocked_message(weaken),
        }),
        (None, Some(skip)) => {
            let mut message = skip_blocked_message(skip);
            if guard.imminent_cooldown_required && !cooldown_active {
                message.push_str(&format!(
                    " Weakening edits require a {}-second pre-freeze cooldown.",
                    EXIT_COOLDOWN_SECONDS as u64
                ));
            }
            Some(FreezeGuardNotice {
                icon_name: "dialog-warning-symbolic",
                message,
            })
        }
        (None, None) if guard.imminent_cooldown_required && !cooldown_active => {
            Some(FreezeGuardNotice {
                icon_name: "alarm-symbolic",
                message: format!(
                    "A scheduled freeze starts soon — weakening the schedule or skipping requires \
                     a {}-second pre-freeze cooldown before taking effect.",
                    EXIT_COOLDOWN_SECONDS as u64
                ),
            })
        }
        (None, None) => None,
    }
}

/// Confirmation dialog copy when restoring a skipped freeze during an active window.
pub(super) fn restore_confirmation_copy(window_end: f64) -> RestorePromptCopy {
    RestorePromptCopy {
        heading: "Restore active freeze window?",
        body: format!(
            "A scheduled freeze window is active right now. Restoring it will lock your computer \
             immediately until {}.",
            format_time(window_end)
        ),
        confirm_label: "Restore & Lock Now",
    }
}

/// Returns confirmation dialog copy when saving `new` weakens an active freeze
/// schedule in `old`, or `None` for strengthening / non-weakening edits.
pub(super) fn weakening_confirmation_copy(
    old: &Settings,
    new: &Settings,
) -> Option<WeakeningPromptCopy> {
    if freeze_schedule_weakening(old, new).is_empty() {
        return None;
    }
    if !new.freeze_schedule_enabled {
        Some(WeakeningPromptCopy {
            heading: "Disable freeze schedule?",
            body: "Your computer will no longer lock automatically on this schedule.",
            confirm_label: "Disable Schedule",
        })
    } else {
        Some(WeakeningPromptCopy {
            heading: "Shorten freeze schedule?",
            body: "Scheduled freeze time will be removed from your weekly schedule.",
            confirm_label: "Save Changes",
        })
    }
}

/// Formats inline pre-freeze cooldown feedback from the daemon's
/// `freeze_exit_cooldown_until` deadline, or `None` when inactive/expired.
pub(super) fn freeze_cooldown_display(
    cooldown_until: f64,
    now: f64,
) -> Option<FreezeCooldownDisplay> {
    if cooldown_until <= 0.0 {
        return None;
    }
    if cooldown_until > now {
        let left = (cooldown_until - now).ceil().max(1.0) as u64;
        let secs = if left == 1 {
            "1 second".to_string()
        } else {
            format!("{left} seconds")
        };
        return Some(FreezeCooldownDisplay {
            message: format!("Pre-freeze cooldown active — try again in {secs}."),
            ready: false,
        });
    }
    let grace_left = cooldown_until + EXIT_COOLDOWN_GRACE - now;
    if grace_left <= 0.0 {
        return None;
    }
    let left = grace_left.ceil().max(1.0) as u64;
    let secs = if left == 1 {
        "1 second".to_string()
    } else {
        format!("{left} seconds")
    };
    Some(FreezeCooldownDisplay {
        message: format!("Pre-freeze cooldown complete — retry now (expires in {secs})."),
        ready: true,
    })
}

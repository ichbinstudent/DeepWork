//! The texts of the Freeze page, and its suggested schedules.

use deepwork_core::model::{
    EXIT_COOLDOWN_GRACE, EXIT_COOLDOWN_SECONDS, Settings, freeze_schedule_weakening,
    next_schedule_window, normalize_schedule,
};
use deepwork_core::protocol::{FreezeBlockGuard, FreezeBlockGuardReason, FreezeGuardStatus};
use deepwork_core::{format_duration, format_time};

use crate::util::plural;

pub(super) const CHOICES: &[(u32, &str)] = &[
    (15, "15 min"),
    (30, "30 min"),
    (60, "1 hour"),
    (120, "2 hours"),
    (240, "4 hours"),
];

pub(super) const DESCRIPTION: &str = "Lock your whole computer for a while. The screen locks right away and \
     locks again every time it's unlocked, until the timer runs out. There's no way to end it early.";

/// 23:00 to 7:00, from the evening of `days` on.
fn nights(days: &[u32]) -> Vec<[u32; 2]> {
    let ranges = days.iter().flat_map(|day| {
        let next_day = (day + 1) % 7 * 1440;
        [
            [day * 1440 + 23 * 60, (day + 1) * 1440],
            [next_day, next_day + 7 * 60],
        ]
    });
    normalize_schedule(&ranges.collect::<Vec<_>>())
}

pub(super) fn schedule_presets() -> [(&'static str, Vec<[u32; 2]>); 4] {
    let lunch = (0..5).map(|day| [day * 1440 + 12 * 60, day * 1440 + 13 * 60]);
    [
        ("Bedtime 23–07", nights(&[0, 1, 2, 3, 4, 5, 6])),
        ("Weeknights 23–07", nights(&[6, 0, 1, 2, 3])),
        ("Lunch 12–13", lunch.collect()),
        ("Clear", vec![]),
    ]
}

/// What the page says about the next scheduled freeze.
pub(super) struct NextFreeze {
    pub(super) title: &'static str,
    pub(super) subtitle: String,
    pub(super) is_skipped: bool,
    pub(super) is_soon: bool,
}

pub(super) fn next_freeze(settings: &Settings, skip_until: f64, now: f64) -> Option<NextFreeze> {
    if !settings.freeze_schedule_enabled || settings.freeze_schedule.is_empty() {
        return None;
    }
    let is_skipped = skip_until > now;
    let from = if is_skipped { skip_until } else { now };
    let next = next_schedule_window(&settings.freeze_schedule, from, is_skipped);
    let next = next.map(|(start, _)| start);
    if is_skipped {
        let resumes = next.map(|at| format!(" · resumes {}", format_time(at)));
        let until = format_time(skip_until);
        return Some(NextFreeze {
            title: "Next freeze skipped",
            subtitle: format!("Skipped until {until}{}", resumes.unwrap_or_default()),
            is_skipped,
            is_soon: false,
        });
    }
    let remaining = (next? - now).max(0.0);
    let is_soon = remaining <= 3600.0;
    let title = if is_soon {
        "Scheduled freeze starting soon"
    } else {
        "Next scheduled freeze"
    };
    let (at, wait) = (format_time(next?), format_duration(remaining));
    let subtitle = format!("Starts {at} (in {wait})");
    Some(NextFreeze {
        title,
        subtitle,
        is_skipped,
        is_soon,
    })
}

fn reason(guard: &FreezeBlockGuard) -> &'static str {
    match guard.reason {
        FreezeBlockGuardReason::Locked | FreezeBlockGuardReason::Unknown => "locked",
        FreezeBlockGuardReason::Active => "currently active",
    }
}

/// Why the schedule can't get weaker.
pub(super) fn weaken_blocked(guard: &FreezeBlockGuard) -> String {
    let (name, reason) = (&guard.block_name, reason(guard));
    format!(
        "“{name}” is {reason}, so weakening edits to the freeze schedule are paused. Strengthening edits are still allowed."
    )
}

/// Why the next freeze can't be skipped.
pub(super) fn skip_blocked(guard: &FreezeBlockGuard) -> String {
    let (name, reason) = (&guard.block_name, reason(guard));
    format!("“{name}” is {reason}, so skipping the next freeze is paused right now.")
}

/// An icon and what stands in the way of changes, including a cooldown that
/// isn't running yet.
pub(super) fn guard_notice(
    guard: &FreezeGuardStatus,
    is_cooling_down: bool,
) -> Option<(&'static str, String)> {
    let needs_cooldown = guard.imminent_cooldown_required && !is_cooling_down;
    let message = match (&guard.weaken_blocked_by, &guard.skip_blocked_by) {
        (Some(weaken), Some(skip)) if weaken.block_name == skip.block_name => {
            let is_active = weaken.reason == FreezeBlockGuardReason::Active;
            let reason = reason(if is_active { skip } else { weaken });
            format!(
                "“{}” is {reason} — weakening edits and skipping the next freeze are paused. Strengthening edits are still allowed.",
                weaken.block_name
            )
        }
        (Some(weaken), Some(skip)) => format!(
            "Weakening edits are paused while “{}” is {}, and skipping is paused while “{}” is {}. Strengthening edits are still allowed.",
            weaken.block_name,
            reason(weaken),
            skip.block_name,
            reason(skip)
        ),
        (Some(weaken), None) => weaken_blocked(weaken),
        (None, Some(skip)) if needs_cooldown => format!(
            "{} Weakening edits require a {EXIT_COOLDOWN_SECONDS}-second pre-freeze cooldown.",
            skip_blocked(skip)
        ),
        (None, Some(skip)) => skip_blocked(skip),
        (None, None) if needs_cooldown => {
            let message = format!(
                "A scheduled freeze starts soon — weakening the schedule or skipping requires a {EXIT_COOLDOWN_SECONDS}-second pre-freeze cooldown before taking effect."
            );
            return Some(("alarm-symbolic", message));
        }
        (None, None) => return None,
    };
    Some(("dialog-warning-symbolic", message))
}

/// The question to ask before a change that weakens the schedule: its heading,
/// its text and the button for it.
pub(super) fn weakening_question(old: &Settings, new: &Settings) -> Option<[&'static str; 3]> {
    if freeze_schedule_weakening(old, new).is_empty() {
        None
    } else if new.freeze_schedule_enabled {
        Some([
            "Shorten freeze schedule?",
            "Scheduled freeze time will be removed from your weekly schedule.",
            "Save Changes",
        ])
    } else {
        Some([
            "Disable freeze schedule?",
            "Your computer will no longer lock automatically on this schedule.",
            "Disable Schedule",
        ])
    }
}

/// What to say about the cooldown until `until`, or the short time after it in
/// which changes are possible, and whether it's over.
pub(super) fn describe_cooldown(until: f64, now: f64) -> Option<(String, bool)> {
    let is_over = until <= now;
    let end = if is_over {
        until + EXIT_COOLDOWN_GRACE
    } else {
        until
    };
    if until <= 0.0 || end <= now {
        return None;
    }
    let left = plural((end - now).ceil().max(1.0) as usize, "second", "seconds");
    let message = if is_over {
        format!("Pre-freeze cooldown complete — retry now (expires in {left}).")
    } else {
        format!("Pre-freeze cooldown active — try again in {left}.")
    };
    Some((message, is_over))
}

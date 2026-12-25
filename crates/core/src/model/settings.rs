use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::schedule::{WEEK_MINUTES, normalize_schedule, schedule_minutes};
use super::validation::{
    ValidationError, invalid, validate_block_message, validate_block_quotes, validate_redirect_url,
};

/// Default advance warning lead times (in minutes) before a scheduled block
/// starts, a break ends, or a scheduled freeze begins.
pub const DEFAULT_WARNING_MINUTES: &[u32] = &[5, 1];
/// Minimum pre-window commitment horizon (in minutes) for locked scheduled blocks,
/// even if advance warnings are disabled or configured shorter.
pub const MIN_COMMITMENT_HORIZON_MINUTES: u32 = 5;
/// Maximum number of distinct advance warning lead times.
pub const MAX_WARNING_MINUTES_COUNT: usize = 5;
/// Maximum advance warning lead time in minutes.
pub const MAX_WARNING_MINUTES: u32 = 60;
/// Maximum continuous duration of any scheduled freeze window (12 hours).
pub const MAX_FREEZE_SCHEDULE_WINDOW_MINUTES: u32 = 12 * 60;
/// Minimum unlocked gap between consecutive scheduled freeze windows (30 minutes).
pub const MIN_FREEZE_SCHEDULE_GAP_MINUTES: u32 = 30;
/// Maximum number of global motivational quotes.
pub const MAX_BLOCK_QUOTES: usize = 50;
/// Default OS inactivity timeout (in minutes) before focus stats and usage
/// metering pause.
pub const DEFAULT_IDLE_TIMEOUT_MINUTES: u32 = 3;
/// Maximum configurable OS inactivity timeout in minutes (4 hours).
pub const MAX_IDLE_TIMEOUT_MINUTES: u32 = 240;
/// Default daily focus goal (in minutes) required to count toward a streak.
pub const DEFAULT_STREAK_GOAL_MINUTES: u32 = 10;
/// Minimum configurable daily streak goal in minutes.
pub const MIN_STREAK_GOAL_MINUTES: u32 = 1;
/// Maximum configurable daily streak goal in minutes (24 hours).
pub const MAX_STREAK_GOAL_MINUTES: u32 = 1440;

fn default_streak_goal_minutes() -> u32 {
    DEFAULT_STREAK_GOAL_MINUTES
}

fn is_default_streak_goal(v: &u32) -> bool {
    *v == DEFAULT_STREAK_GOAL_MINUTES
}

/// Global switches that make website blocking harder to get around, plus
/// notification, block-page, activity gating, and recurring freeze preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// While websites are blocked, stop apps from using encrypted DNS
    /// (DNS over HTTPS / TLS) servers that would bypass `/etc/hosts`.
    pub block_doh: bool,
    /// While websites are blocked, route user web traffic through a local
    /// filter that checks the site name (TLS SNI / HTTP Host).
    pub https_filter: bool,
    /// Lead times (in minutes, sorted descending) for advance desktop warnings
    /// before a scheduled block starts, a break ends, or a scheduled freeze
    /// begins. Empty disables warnings.
    pub warning_minutes: Vec<u32>,
    /// Weekly recurring freeze schedule (`[start_min, end_min]` in `0..WEEK_MINUTES`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub freeze_schedule: Vec<[u32; 2]>,
    /// Whether the recurring weekly freeze schedule is active.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub freeze_schedule_enabled: bool,
    /// Global default custom message shown on HTTP/HTTPS block pages (with the
    /// companion browser extension) and desktop notifications.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub block_message: String,
    /// Global list of motivational quotes rotated across blocks when no custom message is set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block_quotes: Vec<String>,
    /// Global default HTTP/HTTPS redirect URL for blocked websites (plain HTTP
    /// requests, and HTTPS tabs when the companion browser extension is installed).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub redirect_url: String,
    /// Minutes of OS inactivity before focus stats and usage metering pause
    /// (`0` disables idle pause; screen-lock still pauses accounting).
    pub idle_timeout_minutes: u32,
    /// Whether daily app usage limits only meter processes matching the active
    /// foreground window when supported by the desktop session.
    pub foreground_app_metering: bool,
    /// Daily focus goal (in minutes, 1..=1440) required to count a day toward
    /// the focus streak on the Statistics page.
    #[serde(
        default = "default_streak_goal_minutes",
        skip_serializing_if = "is_default_streak_goal"
    )]
    pub streak_goal_minutes: u32,
}

impl Settings {
    /// Pre-window commitment horizon in minutes for locked scheduled blocks:
    /// the largest valid configured warning lead time, floored at
    /// [`MIN_COMMITMENT_HORIZON_MINUTES`].
    pub fn commitment_horizon_minutes(&self) -> u32 {
        self.warning_minutes
            .iter()
            .copied()
            .filter(|&m| m > 0 && m <= MAX_WARNING_MINUTES)
            .max()
            .unwrap_or(0)
            .max(MIN_COMMITMENT_HORIZON_MINUTES)
    }

    /// Pre-window commitment horizon in seconds for locked scheduled blocks.
    pub fn commitment_horizon_seconds(&self) -> f64 {
        self.commitment_horizon_minutes() as f64 * 60.0
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            block_doh: true,
            https_filter: false,
            warning_minutes: DEFAULT_WARNING_MINUTES.to_vec(),
            freeze_schedule: Vec::new(),
            freeze_schedule_enabled: false,
            block_message: String::new(),
            block_quotes: Vec::new(),
            redirect_url: String::new(),
            idle_timeout_minutes: DEFAULT_IDLE_TIMEOUT_MINUTES,
            foreground_app_metering: true,
            streak_goal_minutes: DEFAULT_STREAK_GOAL_MINUTES,
        }
    }
}

/// Validate and normalize advance warning lead times (1..=60 minutes, up to 5
/// distinct values, sorted descending). An empty slice disables warnings.
pub fn validate_warning_minutes(minutes: &[u32]) -> Result<Vec<u32>, ValidationError> {
    let mut unique = BTreeSet::new();
    for &m in minutes {
        if m == 0 || m > MAX_WARNING_MINUTES {
            return invalid(format!(
                "Warning times must be between 1 and {MAX_WARNING_MINUTES} minutes"
            ));
        }
        unique.insert(m);
    }
    if unique.len() > MAX_WARNING_MINUTES_COUNT {
        return invalid(format!(
            "Choose at most {MAX_WARNING_MINUTES_COUNT} warning times"
        ));
    }
    Ok(unique.into_iter().rev().collect())
}

/// Parse comma-separated advance warning minutes (e.g. `"5, 1"`). An empty or
/// whitespace-only string disables warnings.
pub fn parse_warning_minutes(input: &str) -> Result<Vec<u32>, ValidationError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut parsed = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return invalid(
                "Enter comma-separated whole numbers between 1 and 60 (for example, 5, 1)",
            );
        }
        let mins = token.parse::<u32>().map_err(|_| {
            ValidationError(format!(
                "“{token}” is not a valid number of minutes (enter whole numbers between 1 and {MAX_WARNING_MINUTES})"
            ))
        })?;
        parsed.push(mins);
    }
    validate_warning_minutes(&parsed)
}

/// Format advance warning lead times as a comma-separated string (e.g. `"5, 1"`).
pub fn format_warning_minutes(minutes: &[u32]) -> String {
    minutes
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Validate and normalize a weekly recurring freeze schedule.
///
/// Each continuous window (including across the Sunday→Monday wrap) must stay
/// within [`MAX_FREEZE_SCHEDULE_WINDOW_MINUTES`] (12 hours), and consecutive
/// windows must leave at least [`MIN_FREEZE_SCHEDULE_GAP_MINUTES`] (30 minutes)
/// of unlocked time so users cannot lock themselves out permanently.
pub fn validate_freeze_schedule(ranges: &[[u32; 2]]) -> Result<Vec<[u32; 2]>, ValidationError> {
    let normalized = normalize_schedule(ranges);
    if normalized.is_empty() {
        return Ok(Vec::new());
    }

    if normalized.len() == 1 && normalized[0] == [0, WEEK_MINUTES] {
        return invalid(
            "Scheduled freeze windows can be at most 12 hours and must leave at least a 30-minute unlocked gap",
        );
    }

    // Build cyclic continuous windows, merging across the Sunday->Monday wrap
    // when ranges touch both 0 and WEEK_MINUTES.
    let wraps = normalized.first().is_some_and(|r| r[0] == 0)
        && normalized.last().is_some_and(|r| r[1] == WEEK_MINUTES);
    let mut windows: Vec<(u32, u32, u32)> = Vec::with_capacity(normalized.len());
    if wraps {
        let first = normalized[0];
        let last = *normalized.last().unwrap();
        let dur = (WEEK_MINUTES - last[0]) + first[1];
        windows.push((last[0], first[1], dur));
        for r in &normalized[1..normalized.len() - 1] {
            windows.push((r[0], r[1], r[1] - r[0]));
        }
    } else {
        for r in &normalized {
            windows.push((r[0], r[1], r[1] - r[0]));
        }
    }

    for &(_, _, dur) in &windows {
        if dur > MAX_FREEZE_SCHEDULE_WINDOW_MINUTES {
            return invalid("Each continuous scheduled freeze window can be at most 12 hours");
        }
    }

    // Check unlocked gaps between consecutive windows (including wrap-around).
    if windows.len() == 1 {
        let gap = WEEK_MINUTES - windows[0].2;
        if gap < MIN_FREEZE_SCHEDULE_GAP_MINUTES {
            return invalid(format!(
                "Scheduled freeze windows must leave at least a {MIN_FREEZE_SCHEDULE_GAP_MINUTES}-minute unlocked gap between them"
            ));
        }
    } else if wraps {
        // windows[0] starts at last[0] and ends at first[1] (after 0).
        // windows[1..n] are strictly inside (first[1], last[0]) in ascending order.
        let mut prev_end = windows[0].1;
        for &(start, end, _) in &windows[1..] {
            if start - prev_end < MIN_FREEZE_SCHEDULE_GAP_MINUTES {
                return invalid(format!(
                    "Scheduled freeze windows must leave at least a {MIN_FREEZE_SCHEDULE_GAP_MINUTES}-minute unlocked gap between them"
                ));
            }
            prev_end = end;
        }
        if windows[0].0 - prev_end < MIN_FREEZE_SCHEDULE_GAP_MINUTES {
            return invalid(format!(
                "Scheduled freeze windows must leave at least a {MIN_FREEZE_SCHEDULE_GAP_MINUTES}-minute unlocked gap between them"
            ));
        }
    } else {
        for pair in windows.windows(2) {
            if pair[1].0 - pair[0].1 < MIN_FREEZE_SCHEDULE_GAP_MINUTES {
                return invalid(format!(
                    "Scheduled freeze windows must leave at least a {MIN_FREEZE_SCHEDULE_GAP_MINUTES}-minute unlocked gap between them"
                ));
            }
        }
        let wrap_gap = (WEEK_MINUTES - windows.last().unwrap().1) + windows[0].0;
        if wrap_gap < MIN_FREEZE_SCHEDULE_GAP_MINUTES {
            return invalid(format!(
                "Scheduled freeze windows must leave at least a {MIN_FREEZE_SCHEDULE_GAP_MINUTES}-minute unlocked gap between them"
            ));
        }
    }

    Ok(normalized)
}

/// Validate OS inactivity timeout in minutes (`0` disables idle pause; max [`MAX_IDLE_TIMEOUT_MINUTES`]).
pub fn validate_idle_timeout_minutes(minutes: u32) -> Result<u32, ValidationError> {
    if minutes > MAX_IDLE_TIMEOUT_MINUTES {
        return invalid(format!(
            "Idle timeout must be between 0 and {MAX_IDLE_TIMEOUT_MINUTES} minutes"
        ));
    }
    Ok(minutes)
}

/// Validate daily streak goal in minutes (`MIN_STREAK_GOAL_MINUTES..=MAX_STREAK_GOAL_MINUTES`).
pub fn validate_streak_goal_minutes(minutes: u32) -> Result<u32, ValidationError> {
    if !(MIN_STREAK_GOAL_MINUTES..=MAX_STREAK_GOAL_MINUTES).contains(&minutes) {
        return invalid(format!(
            "Daily streak goal must be between {MIN_STREAK_GOAL_MINUTES} and {MAX_STREAK_GOAL_MINUTES} minutes"
        ));
    }
    Ok(minutes)
}

/// Validate and normalize [`Settings`] coming from a client.
pub fn validate_settings(mut settings: Settings) -> Result<Settings, ValidationError> {
    settings.warning_minutes = validate_warning_minutes(&settings.warning_minutes)?;
    settings.freeze_schedule = validate_freeze_schedule(&settings.freeze_schedule)?;
    settings.block_message = validate_block_message(&settings.block_message)?;
    settings.block_quotes = validate_block_quotes(&settings.block_quotes)?;
    settings.redirect_url = validate_redirect_url(&settings.redirect_url)?;
    settings.idle_timeout_minutes = validate_idle_timeout_minutes(settings.idle_timeout_minutes)?;
    settings.streak_goal_minutes = validate_streak_goal_minutes(settings.streak_goal_minutes)?;
    Ok(settings)
}

/// Changes that weaken blocking, slow usage metering, or alter global block
/// pages (refused while locked, active, usage-metering-protected, or frozen).
pub fn settings_weakening(old: &Settings, new: &Settings) -> Vec<&'static str> {
    let mut r = vec![];
    if old.block_doh && !new.block_doh {
        r.push("turn off encrypted DNS blocking");
    }
    if old.https_filter && !new.https_filter {
        r.push("turn off HTTPS filtering");
    }
    if old.idle_timeout_minutes == 0 && new.idle_timeout_minutes > 0 {
        r.push("enable the idle timeout");
    } else if new.idle_timeout_minutes > 0 && new.idle_timeout_minutes < old.idle_timeout_minutes {
        r.push("shorten the idle timeout");
    }
    if !old.foreground_app_metering && new.foreground_app_metering {
        r.push("turn on foreground-only app metering");
    }
    if old.block_message != new.block_message {
        r.push("change the block message");
    }
    if old.block_quotes != new.block_quotes {
        r.push("change the block quotes");
    }
    if old.redirect_url != new.redirect_url {
        r.push("change the redirect URL");
    }
    r
}

/// Changes that disable or shrink an enabled freeze schedule (refused while
/// locked, while a block is active, or while frozen, and gated by a pre-freeze
/// cooldown when the next scheduled freeze is imminent).
pub fn freeze_schedule_weakening(old: &Settings, new: &Settings) -> Vec<&'static str> {
    let mut r = vec![];
    if old.freeze_schedule_enabled {
        if !new.freeze_schedule_enabled {
            r.push("turn off the freeze schedule");
        } else if !schedule_minutes(&old.freeze_schedule)
            .is_subset(&schedule_minutes(&new.freeze_schedule))
        {
            r.push("remove scheduled freeze time");
        }
    }
    r
}

/// Returns `Some((start, end))` if clearing an active `freeze_skip_until` at
/// `now` would immediately enter a scheduled freeze window ending at `end`.
pub fn freeze_restore_window_at(
    settings: &Settings,
    freeze_skip_until: f64,
    now: f64,
    zone: &super::TimeZone,
) -> Option<(f64, f64)> {
    if freeze_skip_until <= now
        || !settings.freeze_schedule_enabled
        || settings.freeze_schedule.is_empty()
    {
        return None;
    }
    super::schedule_window_in(&settings.freeze_schedule, now, zone)
}

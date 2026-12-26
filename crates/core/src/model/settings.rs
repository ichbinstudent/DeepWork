use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::schedule::{
    WEEK_MINUTES, Window, four_weeks, normalize_schedule, schedule_minutes, schedule_window,
};
use crate::coach::CoachStrictness;
use crate::is_default;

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

fn is_default_streak_goal(minutes: &u32) -> bool {
    *minutes == DEFAULT_STREAK_GOAL_MINUTES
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
    #[serde(skip_serializing_if = "is_default")]
    pub freeze_schedule: Vec<[u32; 2]>,
    /// Whether the recurring weekly freeze schedule is active.
    #[serde(skip_serializing_if = "is_default")]
    pub freeze_schedule_enabled: bool,
    /// Global default custom message shown on HTTP/HTTPS block pages (with the
    /// companion browser extension) and desktop notifications.
    #[serde(skip_serializing_if = "is_default")]
    pub block_message: String,
    /// Global list of motivational quotes rotated across blocks when no custom message is set.
    #[serde(skip_serializing_if = "is_default")]
    pub block_quotes: Vec<String>,
    /// Global default HTTP/HTTPS redirect URL for blocked websites (plain HTTP
    /// requests, and HTTPS tabs when the companion browser extension is installed).
    #[serde(skip_serializing_if = "is_default")]
    pub redirect_url: String,
    /// Minutes of OS inactivity before focus stats and usage metering pause
    /// (`0` disables idle pause; screen-lock still pauses accounting).
    pub idle_timeout_minutes: u32,
    /// Whether daily app usage limits only meter processes matching the active
    /// foreground window when supported by the desktop session.
    pub foreground_app_metering: bool,
    /// Daily focus goal (in minutes, 1..=1440) required to count a day toward
    /// the focus streak on the Statistics page.
    #[serde(skip_serializing_if = "is_default_streak_goal")]
    pub streak_goal_minutes: u32,
    /// How soon Focus Coach reacts, also in a session that runs already.
    #[serde(skip_serializing_if = "is_default")]
    pub coach_strictness: CoachStrictness,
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
            coach_strictness: CoachStrictness::default(),
        }
    }
}

/// Validate and normalize advance warning lead times (1..=60 minutes, up to 5
/// distinct values, sorted descending). An empty slice disables warnings.
pub fn validate_warning_minutes(minutes: &[u32]) -> Result<Vec<u32>, ValidationError> {
    let unique: BTreeSet<u32> = minutes.iter().copied().collect();
    if unique
        .iter()
        .any(|m| !(1..=MAX_WARNING_MINUTES).contains(m))
    {
        return invalid(format!(
            "Warning times must be between 1 and {MAX_WARNING_MINUTES} minutes"
        ));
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
    if input.trim().is_empty() {
        return Ok(Vec::new());
    }
    let parse = |part: &str| {
        match part.trim() {
        "" => invalid("Enter comma-separated whole numbers between 1 and 60 (for example, 5, 1)"),
        number => number.parse().or_else(|_| {
            invalid(format!(
                "“{number}” is not a valid number of minutes (enter whole numbers between 1 and {MAX_WARNING_MINUTES})"
            ))
        }),
    }
    };
    validate_warning_minutes(&input.split(',').map(parse).collect::<Result<Vec<_>, _>>()?)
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
    if normalized == [[0, WEEK_MINUTES]] {
        return invalid(
            "Scheduled freeze windows can be at most 12 hours and must leave at least a 30-minute unlocked gap",
        );
    }
    let windows = four_weeks(&normalized);
    if windows
        .iter()
        .any(|w| w[1] - w[0] > MAX_FREEZE_SCHEDULE_WINDOW_MINUTES)
    {
        return invalid("Each continuous scheduled freeze window can be at most 12 hours");
    }
    if windows
        .windows(2)
        .any(|w| w[1][0] - w[0][1] < MIN_FREEZE_SCHEDULE_GAP_MINUTES)
    {
        return invalid(format!(
            "Scheduled freeze windows must leave at least a {MIN_FREEZE_SCHEDULE_GAP_MINUTES}-minute unlocked gap between them"
        ));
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
    let (was_idle, idle) = (old.idle_timeout_minutes, new.idle_timeout_minutes);
    let changes = [
        (
            old.block_doh && !new.block_doh,
            "turn off encrypted DNS blocking",
        ),
        (
            old.https_filter && !new.https_filter,
            "turn off HTTPS filtering",
        ),
        (was_idle == 0 && idle > 0, "enable the idle timeout"),
        (idle > 0 && idle < was_idle, "shorten the idle timeout"),
        (
            !old.foreground_app_metering && new.foreground_app_metering,
            "turn on foreground-only app metering",
        ),
        (
            old.block_message != new.block_message,
            "change the block message",
        ),
        (
            old.block_quotes != new.block_quotes,
            "change the block quotes",
        ),
        (
            old.redirect_url != new.redirect_url,
            "change the redirect URL",
        ),
    ];
    changes
        .into_iter()
        .filter_map(|(weaker, change)| weaker.then_some(change))
        .collect()
}

/// Changes that disable or shrink an enabled freeze schedule (refused while
/// locked, while a block is active, or while frozen, and gated by a pre-freeze
/// cooldown when the next scheduled freeze is imminent).
pub fn freeze_schedule_weakening(old: &Settings, new: &Settings) -> Vec<&'static str> {
    let kept = || {
        schedule_minutes(&old.freeze_schedule).is_subset(&schedule_minutes(&new.freeze_schedule))
    };
    match (old.freeze_schedule_enabled, new.freeze_schedule_enabled) {
        (true, false) => vec!["turn off the freeze schedule"],
        (true, true) if !kept() => vec!["remove scheduled freeze time"],
        _ => vec![],
    }
}

/// The scheduled freeze that would start right away if `freeze_skip_until`
/// were lifted at `now`.
pub fn freeze_restore_window(
    settings: &Settings,
    freeze_skip_until: f64,
    now: f64,
) -> Option<Window> {
    if freeze_skip_until <= now || !settings.freeze_schedule_enabled {
        return None;
    }
    schedule_window(&settings.freeze_schedule, now)
}

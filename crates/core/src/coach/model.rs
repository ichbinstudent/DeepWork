//! Data model, validation, and formatting helpers for the Adaptive Focus Coach.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::voice::CoachMoment;
use crate::is_default;
use crate::model::{MAX_SESSION_MINUTES, ValidationError};

fn invalid<T>(msg: impl Into<String>) -> Result<T, ValidationError> {
    Err(ValidationError(msg.into()))
}

/// Maximum character length of a user-entered session intent.
pub const MAX_INTENT_CHARS: usize = 200;
/// Maximum character length of a workflow tag.
pub const MAX_WORKFLOW_TAG_CHARS: usize = 40;
/// Maximum character length of a stored window or tab title.
pub const MAX_TITLE_CHARS: usize = 256;
/// Maximum character length of an optional note attached to a parked item.
pub const MAX_PARKING_NOTE_CHARS: usize = 300;
/// Maximum character length of a parked URL.
pub const MAX_PARKING_URL_CHARS: usize = 2048;
/// Default duration (minutes) for a standalone Coach session.
pub const DEFAULT_COACH_DURATION_MINUTES: u32 = 45;
/// Default snooze duration (minutes) for Stage 2 friction.
pub const DEFAULT_SNOOZE_MINUTES: u32 = 5;
/// Maximum snooze duration (minutes) accepted from a Stage 2 action.
pub const MAX_SNOOZE_MINUTES: u32 = 30;
/// Suggested workflow tags shown in the session setup UI.
pub const WORKFLOW_TAG_PRESETS: &[&str] = &[
    "Coding",
    "Writing",
    "Research",
    "Design",
    "Communication",
    "Admin",
];

/// Tunable thresholds for drift detection, rhythm heuristics, and escalation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachConfig {
    /// Brief glances below this dwell duration do not count as drift.
    pub grace_seconds: f64,
    /// Sustained on-task focus required before accumulated drift on a target resets.
    pub focus_reset_seconds: f64,
    /// Active drift duration before Stage 1 (Ambient) triggers.
    pub stage1_drift_seconds: f64,
    /// Active drift duration before Stage 2 (Friction) triggers.
    pub stage2_drift_seconds: f64,
    /// Active foreground dwell on the distracting target while a Stage 2 nudge
    /// is open before it counts as actively ignored.
    pub stage2_ignore_seconds: f64,
    /// Active foreground dwell on the distracting target after dismissing Stage 2
    /// before that dismissal counts as an active ignore.
    pub dismiss_grace_seconds: f64,
    /// Sustained on-task focus while a Stage 2 nudge is open before it clears
    /// automatically with no ignore penalty.
    pub nudge_return_clear_seconds: f64,
    /// Active foreground dwell on a snoozed target after its snooze expires
    /// before escalating to Stage 3.
    pub snooze_expiry_grace_seconds: f64,
    /// Active ignores/dismissals of Stage 2 for the same target in one session
    /// before escalating to Stage 3 (Hard Block).
    pub stage2_max_ignores: u32,
    /// Extra active drift seconds after an ignore before Stage 2 re-triggers.
    pub stage2_rearm_seconds: f64,
    /// Default snooze length in minutes.
    pub default_snooze_minutes: u32,
    /// Sliding window (seconds) for context-switching and tab-spiral heuristics.
    pub switching_window_seconds: f64,
    /// Context switches per minute threshold for Stage 1 high-switching hint.
    pub high_switching_per_min: f64,
    /// Transient contexts shorter than this (seconds) are ignored as alt-tab bounces.
    pub switching_bounce_seconds: f64,
    /// Distinct new domains/searches in the sliding window required for a tab spiral.
    pub tab_spiral_min_domains: usize,
    /// Maximum median dwell time (seconds) for a tab spiral.
    pub tab_spiral_max_median_dwell_secs: f64,
    /// Minimum seconds between Stage 1 ambient notifications.
    pub ambient_cooldown_seconds: f64,
}

impl Default for CoachConfig {
    fn default() -> Self {
        Self {
            grace_seconds: 45.0,
            focus_reset_seconds: 30.0,
            stage1_drift_seconds: 120.0,
            stage2_drift_seconds: 210.0,
            stage2_ignore_seconds: 45.0,
            dismiss_grace_seconds: 15.0,
            nudge_return_clear_seconds: 10.0,
            snooze_expiry_grace_seconds: 10.0,
            stage2_max_ignores: 2,
            stage2_rearm_seconds: 60.0,
            default_snooze_minutes: DEFAULT_SNOOZE_MINUTES,
            switching_window_seconds: 180.0,
            high_switching_per_min: 6.0,
            switching_bounce_seconds: 2.0,
            tab_spiral_min_domains: 4,
            tab_spiral_max_median_dwell_secs: 15.0,
            ambient_cooldown_seconds: 120.0,
        }
    }
}

impl CoachConfig {
    /// Seconds on a distraction until the hint and until the question, unless
    /// something was learned about it.
    pub const fn reaction_secs(&self, strictness: CoachStrictness) -> [f64; 2] {
        [
            self.stage1_drift_seconds * strictness.patience(),
            self.stage2_drift_seconds * strictness.patience(),
        ]
    }
}

/// How soon Focus Coach hints and asks. It doesn't change what is blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoachStrictness {
    Lenient,
    #[default]
    Normal,
    Strict,
}

impl CoachStrictness {
    pub const ALL: [Self; 3] = [Self::Lenient, Self::Normal, Self::Strict];

    /// The factor for the time until the hint and the question.
    pub const fn patience(self) -> f64 {
        match self {
            Self::Lenient => 2.0,
            Self::Normal => 1.0,
            Self::Strict => 0.5,
        }
    }

    /// A title less similar to the goal than the first value may be a distraction.
    /// More similar than the second one, it belongs to the task.
    pub const fn similarity_limits(self) -> (f32, f32) {
        match self {
            Self::Lenient => (0.12, 0.18),
            Self::Normal => (0.18, 0.22),
            Self::Strict => (0.22, 0.26),
        }
    }
}

/// Parameters provided by the user when starting a Focus Coach session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachSessionSetup {
    pub intent: String,
    #[serde(skip_serializing_if = "is_default")]
    pub workflow_tag: Option<String>,
    /// Planned duration in minutes (used for standalone Coach sessions; when
    /// attached to `StartBlock`, defaults to the block duration if 0).
    #[serde(default)]
    pub duration_minutes: u32,
    /// Optional existing block IDs to start alongside this Coach session.
    #[serde(skip_serializing_if = "is_default")]
    pub block_ids: Vec<String>,
}

/// Origin of a context sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSource {
    #[default]
    Desktop,
    Browser,
}

impl ContextSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Browser => "browser",
        }
    }
}

/// Classification of the user's current foreground activity against the session intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextClassification {
    OnTask,
    #[default]
    Neutral,
    Drift,
    Idle,
}

impl ContextClassification {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OnTask => "on_task",
            Self::Neutral => "neutral",
            Self::Drift => "drift",
            Self::Idle => "idle",
        }
    }
}

/// Kind of target referenced by an intervention or escalation rule.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    #[default]
    Domain,
    App,
    Session,
}

impl TargetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Domain => "domain",
            Self::App => "app",
            Self::Session => "session",
        }
    }
}

/// What decided how a context was classified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScorerKind {
    /// The built-in lists, the tag, and the words of the goal.
    #[default]
    Rules,
    /// Earlier answers, or the user's own rule.
    Learned,
    /// "Belongs to task" in this session.
    SessionOverride,
    /// What the title means.
    Embedding,
}

impl ScorerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rules => "rules",
            Self::Learned => "learned",
            Self::SessionOverride => "session_override",
            Self::Embedding => "embedding",
        }
    }
}

/// Three-stage intervention escalation ladder.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum InterventionStage {
    #[default]
    Ambient,
    Friction,
    HardBlock,
}

impl InterventionStage {
    pub const fn as_i64(self) -> i64 {
        match self {
            Self::Ambient => 1,
            Self::Friction => 2,
            Self::HardBlock => 3,
        }
    }
}

/// Reason an intervention was emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionTrigger {
    #[default]
    Drift,
    HighSwitching,
    TabSpiral,
    SnoozeExpired,
    RepeatedIgnore,
}

impl InterventionTrigger {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Drift => "drift",
            Self::HighSwitching => "high_switching",
            Self::TabSpiral => "tab_spiral",
            Self::SnoozeExpired => "snooze_expired",
            Self::RepeatedIgnore => "repeated_ignore",
        }
    }
}

/// High-level visual state for the tray icon, dashboard, and extension badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoachVisualState {
    #[default]
    Focused,
    Grace,
    AmbientDrift,
    HighSwitching,
    Friction,
    HardBlocked,
}

impl CoachVisualState {
    pub const fn is_ambient_warning(self) -> bool {
        matches!(
            self,
            Self::AmbientDrift | Self::HighSwitching | Self::Friction
        )
    }
}

/// Action taken by the user on a Stage 2 friction intervention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CoachActionKind {
    Snooze {
        #[serde(default = "default_snooze_minutes")]
        minutes: u32,
    },
    ParkAndClose {
        #[serde(default, skip_serializing_if = "is_default")]
        note: Option<String>,
    },
    BelongsToTask,
    Dismiss,
}

fn default_snooze_minutes() -> u32 {
    DEFAULT_SNOOZE_MINUTES
}

impl CoachActionKind {
    pub const fn db_label(&self) -> &'static str {
        match self {
            Self::Snooze { .. } => "snooze_5m",
            Self::ParkAndClose { .. } => "park_and_close",
            Self::BelongsToTask => "belongs_to_task",
            Self::Dismiss => "dismissed",
        }
    }
}

/// Active Stage 2 friction intervention awaiting user response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachIntervention {
    pub id: String,
    pub session_id: String,
    pub stage: InterventionStage,
    pub trigger: InterventionTrigger,
    pub target_kind: TargetKind,
    pub target_key: String,
    pub display_label: String,
    pub title: String,
    /// What helps right now.
    #[serde(skip_serializing_if = "is_default")]
    pub tip: String,
    /// Whether it was only noticed by what the title means. Then answers are only
    /// about this title, and nothing gets blocked.
    #[serde(skip_serializing_if = "is_default")]
    pub by_meaning: bool,
    /// Full URL kept in memory only so `ParkAndClose` can save it to the
    /// parking lot; never persisted to `context_events`.
    #[serde(skip_serializing_if = "is_default")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub tab_id: Option<i64>,
    #[serde(skip_serializing_if = "is_default")]
    pub browser: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub pid: Option<u32>,
    pub session_intent: String,
    pub triggered_at: f64,
    pub snooze_minutes: u32,
    /// True when the browser extension renders an in-page Shadow-DOM overlay
    /// (Firefox); false when the GTK desktop modal handles the nudge (Chromium
    /// or desktop apps).
    #[serde(skip_serializing_if = "is_default")]
    pub in_browser_overlay: bool,
}

/// Pending tab-close instruction delivered from the daemon to the extension
/// after the user clicks "Park & close" in the desktop modal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachTabCloseCommand {
    pub command_id: String,
    #[serde(skip_serializing_if = "is_default")]
    pub browser: Option<String>,
    pub tab_id: i64,
    pub domain: String,
}

/// A website or an app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachTarget {
    pub kind: TargetKind,
    pub key: String,
}

/// Live Focus Coach status exposed inside [`crate::protocol::Status`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachStatus {
    pub session_id: String,
    pub intent: String,
    #[serde(skip_serializing_if = "is_default")]
    pub workflow_tag: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub linked_block_ids: Vec<String>,
    pub started_at: f64,
    pub planned_end_at: f64,
    pub visual_state: CoachVisualState,
    pub focus_secs: u64,
    pub drift_secs: u64,
    pub idle_secs: u64,
    /// Seconds at the computer since the last distraction.
    #[serde(skip_serializing_if = "is_default")]
    pub focus_streak_secs: u64,
    /// Seconds at the computer since the last break.
    #[serde(skip_serializing_if = "is_default")]
    pub since_break_secs: u64,
    /// Seconds on what distracts the user now, or what the open question is about.
    #[serde(skip_serializing_if = "is_default")]
    pub distraction_secs: u64,
    /// How often that was a distraction in this session.
    #[serde(skip_serializing_if = "is_default")]
    pub distraction_count: u32,
    /// Until when the active target is allowed.
    #[serde(skip_serializing_if = "is_default")]
    pub snoozed_until: Option<f64>,
    pub switches_per_min: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub tab_spiral: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub active_target: Option<String>,
    /// What was last used apart from DeepWork, if the user can still mark it as
    /// a distraction.
    #[serde(skip_serializing_if = "is_default")]
    pub markable_target: Option<CoachTarget>,
    pub active_classification: ContextClassification,
    #[serde(skip_serializing_if = "is_default")]
    pub pending_intervention: Option<CoachIntervention>,
    #[serde(skip_serializing_if = "is_default")]
    pub hard_blocked_domains: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub hard_blocked_apps: Vec<String>,
    pub parked_count: usize,
    pub desktop_tracking_available: bool,
    /// What happened so far. Only the latest ones are kept.
    #[serde(skip_serializing_if = "is_default")]
    pub moments: Vec<CoachMoment>,
}

impl CoachStatus {
    /// Whether nobody is at the computer. A question waits for an answer until then.
    pub fn is_away(&self) -> bool {
        self.pending_intervention.is_none()
            && self.active_classification == ContextClassification::Idle
    }
}

/// Compact Coach state exposed to the browser companion extension inside
/// [`crate::protocol::ExtensionState`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachExtensionState {
    pub active: bool,
    pub session_id: String,
    pub intent: String,
    pub visual_state: CoachVisualState,
    #[serde(skip_serializing_if = "is_default")]
    pub pending_intervention: Option<CoachIntervention>,
    #[serde(skip_serializing_if = "is_default")]
    pub pending_close_tabs: Vec<CoachTabCloseCommand>,
}

/// Browser event kind reported by the companion extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabEventKind {
    #[default]
    Activated,
    Updated,
    WindowFocus,
}

/// Tab context telemetry sent by the browser companion extension while a Coach
/// session is active.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachTabEvent {
    pub tab_id: i64,
    pub domain: String,
    /// Full URL (used transiently for search-query detection and Parking Lot
    /// storage if parked; never stored in `context_events`).
    #[serde(skip_serializing_if = "is_default")]
    pub url: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "is_default")]
    pub browser: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub version: Option<String>,
    #[serde(default)]
    pub event_kind: TabEventKind,
}

/// Unified foreground sample fed into the Coach engine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextSample {
    pub source: ContextSource,
    pub app_id: Option<String>,
    pub domain: Option<String>,
    /// Transient full URL for browser tabs (never persisted to `context_events`).
    pub url: Option<String>,
    pub title: String,
    pub tab_id: Option<i64>,
    pub browser: Option<String>,
    pub pid: Option<u32>,
    /// True when the active browser supports an in-page Shadow-DOM overlay.
    pub supports_browser_overlay: bool,
}

/// Kind of item saved in the Parking Lot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParkingTargetKind {
    #[default]
    Tab,
    App,
}

impl ParkingTargetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tab => "tab",
            Self::App => "app",
        }
    }
}

/// Lifecycle state of a parked distraction item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParkingItemStatus {
    #[default]
    Pending,
    Opened,
    Archived,
}

impl ParkingItemStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Opened => "opened",
            Self::Archived => "archived",
        }
    }
}

/// A distraction parked during a session and surfaced only after the session ends.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParkingLotItem {
    pub id: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub workflow_tag: Option<String>,
    pub target_kind: ParkingTargetKind,
    pub title: String,
    #[serde(skip_serializing_if = "is_default")]
    pub domain: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub app_id: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub note: String,
    pub parked_at: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub revealed_at: Option<f64>,
    pub status: ParkingItemStatus,
}

/// Per-target drift summary inside a [`PostSessionReview`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DriftTriggerSummary {
    pub target_kind: TargetKind,
    pub target_key: String,
    pub drift_secs: u64,
    pub intervention_count: u32,
    /// Whether only what its titles mean gave it away.
    #[serde(skip_serializing_if = "is_default")]
    pub by_meaning: bool,
}

/// Compact post-session summary (designed to be scanned in <= 30 seconds).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostSessionReview {
    pub session_id: String,
    pub intent: String,
    #[serde(skip_serializing_if = "is_default")]
    pub workflow_tag: Option<String>,
    pub started_at: f64,
    pub ended_at: f64,
    pub focus_secs: u64,
    pub drift_secs: u64,
    pub idle_secs: u64,
    /// Ratio of focus time over active (`focus + drift`) time in `0.0..=1.0`.
    pub focus_ratio: f64,
    pub switch_count: u64,
    pub peak_switches_per_min: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub peak_switch_at: Option<f64>,
    #[serde(skip_serializing_if = "is_default")]
    pub top_drift_triggers: Vec<DriftTriggerSummary>,
    #[serde(skip_serializing_if = "is_default")]
    pub parked_items: Vec<ParkingLotItem>,
}

/// Scope for privacy reset of the local Coach SQLite database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoachResetScope {
    #[default]
    All,
    EventsOnly,
    ParkingLot,
    /// What was learned from the answers, and the user's own rules.
    WeightsOnly,
}

/// Truncate a string to at most `max_chars` Unicode scalar values, trimming
/// leading/trailing whitespace and stripping control characters.
pub fn sanitize_text(raw: &str, max_chars: usize) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Normalize a hostname (lowercase, strip leading `www.` and trailing `.`).
pub fn normalize_domain(raw: &str) -> Option<String> {
    let mut host = raw.trim().to_ascii_lowercase();
    if let Some((_, rest)) = host.split_once("://") {
        host = rest.to_string();
    }
    if let Some((before_path, _)) = host.split_once(['/', '?', '#']) {
        host = before_path.to_string();
    }
    if let Some((before_port, _)) = host.rsplit_once(':')
        && !before_port.contains(']')
        && !before_port.contains(':')
    {
        host = before_port.to_string();
    }
    let host = host.trim_matches(['[', ']', '.']);
    let host = host.strip_prefix("www.").unwrap_or(host);
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
    {
        return None;
    }
    Some(host.to_string())
}

/// Normalize a desktop app or process identifier (lowercase basename without `.exe`).
pub fn normalize_app_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    let lower = base.to_ascii_lowercase();
    let stripped = lower.strip_suffix(".exe").unwrap_or(&lower).trim();
    if stripped.is_empty() {
        return None;
    }
    Some(stripped.chars().take(128).collect())
}

/// Normalize an optional workflow tag to trimmed lowercase (preserving readable
/// ASCII/Unicode letters, digits, spaces, `-`, `_`).
pub fn normalize_workflow_tag(raw: Option<&str>) -> Result<Option<String>, ValidationError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if raw.chars().count() > MAX_WORKFLOW_TAG_CHARS {
        return invalid(format!(
            "Workflow tag must be at most {MAX_WORKFLOW_TAG_CHARS} characters"
        ));
    }
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_lowercase();
    if cleaned.is_empty() {
        return Ok(None);
    }
    Ok(Some(cleaned))
}

/// Validate a safe HTTP/HTTPS URL for Parking Lot storage (rejects `javascript:`,
/// `file:`, embedded credentials, and control characters).
pub fn sanitize_parking_url(raw: Option<&str>) -> Option<String> {
    let cleaned = raw?.trim();
    if cleaned.is_empty()
        || cleaned.len() > MAX_PARKING_URL_CHARS
        || cleaned.chars().any(char::is_control)
    {
        return None;
    }
    let lower = cleaned.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(cleaned.to_string())
}

/// Validate and normalize [`CoachSessionSetup`].
pub fn validate_coach_setup(
    mut setup: CoachSessionSetup,
    require_duration: bool,
) -> Result<CoachSessionSetup, ValidationError> {
    let intent = sanitize_text(&setup.intent, MAX_INTENT_CHARS);
    if intent.is_empty() {
        return invalid("Enter a short session goal before starting Focus Coach");
    }
    if setup.intent.trim().chars().count() > MAX_INTENT_CHARS {
        return invalid(format!(
            "Session goal must be at most {MAX_INTENT_CHARS} characters"
        ));
    }
    setup.intent = intent;
    setup.workflow_tag = normalize_workflow_tag(setup.workflow_tag.as_deref())?;
    if require_duration
        && (setup.duration_minutes == 0 || setup.duration_minutes > MAX_SESSION_MINUTES)
    {
        return invalid("Pick a session duration between 1 minute and 30 days");
    }
    let mut seen = BTreeSet::new();
    setup.block_ids.retain(|id| {
        let trimmed = id.trim();
        !trimmed.is_empty() && seen.insert(trimmed.to_string())
    });
    Ok(setup)
}

/// Format parked items into a Markdown checklist suitable for saving as `later.md`.
pub fn format_parking_lot_markdown(
    items: &[ParkingLotItem],
    session_intent: Option<&str>,
) -> String {
    let mut out = String::from("# Parking Lot\n\n");
    if let Some(intent) = session_intent.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("_Parked during: {intent}_\n\n"));
    }
    if items.is_empty() {
        out.push_str("_No parked items._\n");
        return out;
    }
    for item in items {
        let check = match item.status {
            ParkingItemStatus::Pending => " ",
            ParkingItemStatus::Opened | ParkingItemStatus::Archived => "x",
        };
        let title = if item.title.trim().is_empty() {
            item.domain
                .as_deref()
                .or(item.app_id.as_deref())
                .unwrap_or("Untitled")
        } else {
            item.title.trim()
        };
        if let Some(url) = item.url.as_deref().filter(|u| !u.is_empty()) {
            out.push_str(&format!("- [{check}] [{title}]({url})"));
        } else if let Some(domain) = item.domain.as_deref().filter(|d| !d.is_empty()) {
            out.push_str(&format!("- [{check}] {title} (`{domain}`)"));
        } else if let Some(app) = item.app_id.as_deref().filter(|a| !a.is_empty()) {
            out.push_str(&format!("- [{check}] {title} (`{app}`)"));
        } else {
            out.push_str(&format!("- [{check}] {title}"));
        }
        if let Some(tag) = item.workflow_tag.as_deref().filter(|t| !t.is_empty()) {
            out.push_str(&format!(" #{tag}"));
        }
        if !item.note.trim().is_empty() {
            out.push_str(&format!(" — {}", item.note.trim()));
        }
        out.push('\n');
    }
    out
}

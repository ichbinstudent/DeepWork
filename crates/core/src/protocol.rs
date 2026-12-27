//! Wire protocol between the GUI/CLI and the daemon.
//!
//! One JSON object per line over a local socket (a Unix socket on Linux and
//! macOS, a named pipe on Windows). Each request gets exactly one response
//! line: `{"ok": true, "data": ...}` or `{"ok": false, "error": "..."}`.
//! Refusals may also carry an `error_code` for clients.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::coach::{
    CoachActionKind, CoachExtensionState, CoachResetScope, CoachSessionSetup, CoachStatus,
    CoachTabEvent, CoachTarget, DEFAULT_INSIGHT_DAYS, ParkingItemStatus, RatedTitle, RulePin,
};
use crate::is_default;
use crate::model::{
    BlockConfig, COOLDOWN_CLAIM_WINDOW, CustomList, LockKind, PomodoroDetail, PomodoroOverride,
    Settings,
};
pub use crate::model::{ExitCooldownAction, PomodoroPhase, UnlockScope};
use crate::sync::SyncChange;

#[cfg(target_os = "linux")]
pub const DEFAULT_SOCKET: &str = "/run/deepwork/deepwork.sock";
#[cfg(target_os = "macos")]
pub const DEFAULT_SOCKET: &str = "/var/run/deepwork.sock";
#[cfg(windows)]
pub const DEFAULT_SOCKET: &str = r"\\.\pipe\deepwork";
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub const DEFAULT_SOCKET: &str = "/var/run/deepwork.sock";

/// Maximum serialized IPC frame size (4 MiB), enforced by both client and daemon.
pub const MAX_IPC_FRAME: usize = 4 << 20;

/// Current version of the portable JSON backup bundle format.
pub const EXPORT_FORMAT_VERSION: u32 = 1;

pub fn socket_path() -> String {
    std::env::var("DEEPWORK_SOCKET").unwrap_or_else(|_| DEFAULT_SOCKET.to_string())
}

/// Portable representation of a single block in an [`ExportBundle`].
///
/// Omits daemon runtime state (`BlockRuntime`) and password hashes (`password_hash`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportBlock {
    #[serde(skip_serializing_if = "is_default")]
    pub id: Option<String>,
    pub config: BlockConfig,
    #[serde(default, skip_serializing_if = "is_default")]
    pub had_password: bool,
}

/// Versioned JSON backup of DeepWork blocks, settings, and optional statistics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportBundle {
    pub format_version: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub exported_at: Option<f64>,
    #[serde(skip_serializing_if = "is_default")]
    pub deepwork_version: Option<String>,
    #[serde(default)]
    pub blocks: Vec<ExportBlock>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub custom_lists: Vec<CustomList>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(skip_serializing_if = "is_default")]
    pub stats: Option<Stats>,
    #[serde(skip_serializing_if = "is_default")]
    pub sessions: Option<Vec<SessionRecord>>,
}

/// How [`Request::ImportConfig`] reconciles imported blocks with existing ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    /// Add new blocks and update matching existing blocks without removing others.
    #[default]
    Merge,
    /// Replace all existing blocks (and stats when requested) with the bundle.
    Replace,
}

/// Summary returned by [`Request::ImportConfig`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportReport {
    pub blocks_added: usize,
    pub blocks_updated: usize,
    pub blocks_skipped: usize,
    pub custom_lists_added: usize,
    pub custom_lists_updated: usize,
    pub custom_lists_skipped: usize,
    pub settings_applied: bool,
    pub stats_days_merged: usize,
    #[serde(skip_serializing_if = "is_default")]
    pub sessions_merged: usize,
    #[serde(skip_serializing_if = "is_default")]
    pub warnings: Vec<String>,
}

fn default_session_limit() -> usize {
    50
}

fn default_insight_days() -> u32 {
    DEFAULT_INSIGHT_DAYS
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Status {
        #[serde(skip_serializing_if = "is_default")]
        known_config_version: Option<u64>,
    },
    Events {
        since: u64,
    },
    Stats {
        #[serde(default)]
        days: u32,
        #[serde(skip_serializing_if = "is_default")]
        start_date: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        end_date: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        block_id: Option<String>,
    },
    SessionHistory {
        #[serde(skip_serializing_if = "is_default")]
        start_date: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        end_date: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        block_id: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        query: Option<String>,
        #[serde(default)]
        offset: usize,
        #[serde(default = "default_session_limit")]
        limit: usize,
    },
    UpdateSessionNote {
        id: String,
        note: String,
    },
    CreateBlock {
        config: BlockConfig,
        password: Option<String>,
    },
    UpdateBlock {
        id: String,
        config: BlockConfig,
        password: Option<String>,
    },
    DeleteBlock {
        id: String,
    },
    CreateCustomList {
        list: CustomList,
    },
    UpdateCustomList {
        id: String,
        list: CustomList,
        #[serde(default)]
        merge_only: bool,
    },
    DeleteCustomList {
        id: String,
    },
    StartBlock {
        id: String,
        minutes: u32,
        #[serde(skip_serializing_if = "is_default")]
        pomodoro: Option<PomodoroOverride>,
        #[serde(default, skip_serializing_if = "is_default")]
        coach: Option<CoachSessionSetup>,
    },
    StartBlocks {
        ids: Vec<String>,
        minutes: u32,
        #[serde(default, skip_serializing_if = "is_default")]
        coach: Option<CoachSessionSetup>,
    },
    StartCoachSession {
        setup: CoachSessionSetup,
    },
    StopCoachSession,
    CoachAction {
        intervention_id: String,
        action: CoachActionKind,
    },
    CoachReview {
        #[serde(default, skip_serializing_if = "is_default")]
        session_id: Option<String>,
    },
    CoachParkingLot {
        #[serde(default)]
        include_archived: bool,
    },
    CoachUpdateParkingItem {
        id: i64,
        status: ParkingItemStatus,
    },
    CoachDeleteParkingItem {
        id: i64,
    },
    CoachResetData {
        #[serde(default)]
        scope: CoachResetScope,
    },
    CoachInsights {
        #[serde(default = "default_insight_days")]
        days: u32,
    },
    /// What Focus Coach learned and the user's own rules.
    CoachRules,
    /// Set the user's own rule for sessions with a tag, or go back to what was
    /// learned. `"*"` is for sessions without a tag, and for tags without a rule.
    CoachPinRule {
        workflow_tag: String,
        target: CoachTarget,
        #[serde(default, skip_serializing_if = "is_default")]
        pin: Option<RulePin>,
    },
    CoachForgetRule {
        workflow_tag: String,
        target: CoachTarget,
    },
    /// What a title means for the goal of a session, from the program with the
    /// language model. The answer is what to rate next, if anything.
    CoachRateTitle {
        session_id: String,
        #[serde(default, skip_serializing_if = "is_default")]
        rated: Option<RatedTitle>,
    },
    ScheduleSession {
        id: String,
        start_ts: f64,
        end_ts: f64,
    },
    CancelScheduledSession {
        id: String,
        start_ts: f64,
    },
    StopBlock {
        id: String,
    },
    CancelExit {
        id: String,
    },
    ExtendExit {
        id: String,
    },
    UnlockChallenge {
        id: String,
        #[serde(default)]
        scope: UnlockScope,
    },
    Unlock {
        id: String,
        response: String,
        #[serde(default)]
        scope: UnlockScope,
    },
    RequestCooldownUnlock {
        id: String,
    },
    CancelCooldownUnlock {
        id: String,
    },
    ExtendCooldownUnlock {
        id: String,
    },
    TakeBreak {
        id: String,
        minutes: u32,
    },
    EndBreak {
        id: String,
    },
    PauseSchedule {
        id: String,
        until: f64,
    },
    SkipNextSchedule {
        id: String,
    },
    ResumeSchedule {
        id: String,
    },
    Freeze {
        minutes: u32,
    },
    SkipNextFreeze,
    ResumeFreezeSchedule,
    SetSettings {
        settings: Settings,
    },
    ExportConfig {
        #[serde(default)]
        include_stats: bool,
    },
    ImportConfig {
        bundle: ExportBundle,
        #[serde(default)]
        mode: ImportMode,
        #[serde(default)]
        import_stats: bool,
    },
    DismissStateRecovery,
    /// What other computers can have in common with this one, for the program that syncs.
    SyncState {
        /// Leaves out what the asker has already.
        #[serde(default, skip_serializing_if = "is_default")]
        known_config_tag: Option<String>,
    },
    /// Takes over a change from another computer, if the user could make it here, too.
    SyncApply {
        change: SyncChange,
    },
    /// Read-only active website block snapshot for the companion browser extension.
    ExtensionState {
        #[serde(skip_serializing_if = "is_default")]
        browser: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        version: Option<String>,
    },
    /// Read-only notification that the companion browser extension rendered an
    /// in-tab block page or redirect for `host` (used to suppress duplicate
    /// desktop notifications).
    ExtensionBlockRendered {
        host: String,
        #[serde(skip_serializing_if = "is_default")]
        browser: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        version: Option<String>,
    },
    /// Active tab context reported by the companion extension during a Focus Coach session.
    ExtensionCoachTabEvent {
        event: CoachTabEvent,
    },
    /// User response to an active Stage 2 Focus Coach nudge from the companion extension.
    ExtensionCoachAction {
        intervention_id: String,
        action: CoachActionKind,
        #[serde(skip_serializing_if = "is_default")]
        browser: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        version: Option<String>,
    },
    /// Acknowledge that the companion extension executed a queued tab-close command.
    ExtensionCoachAckClose {
        command_id: String,
        #[serde(skip_serializing_if = "is_default")]
        browser: Option<String>,
        #[serde(skip_serializing_if = "is_default")]
        version: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Locked,
    Cooldown,
    Unsupported,
    InvalidInput,
    NotFound,
    Unauthorized,
    #[serde(other)]
    Unknown,
}

/// Short ways to make the requests that are sent most.
macro_rules! requests {
    ($($(#[$doc:meta])* $name:ident($($arg:ident: $ty:ty),*) => $variant:ident { $($field:ident: $value:expr),* };)*) => {
        impl Request {
            $($(#[$doc])* pub fn $name($($arg: $ty),*) -> Self {
                Self::$variant { $($field: $value),* }
            })*
        }
    };
}

requests! {
    status() => Status { known_config_version: None };
    note(id: impl Into<String>, note: impl Into<String>) => UpdateSessionNote { id: id.into(), note: note.into() };
    /// Without a password.
    create(config: BlockConfig) => CreateBlock { config: config, password: None };
    /// Keeps the password.
    update(id: impl Into<String>, config: BlockConfig) => UpdateBlock { id: id.into(), config: config, password: None };
    delete(id: impl Into<String>) => DeleteBlock { id: id.into() };
    create_list(list: CustomList) => CreateCustomList { list: list };
    update_list(id: impl Into<String>, list: CustomList) => UpdateCustomList { id: id.into(), list: list, merge_only: false };
    delete_list(id: impl Into<String>) => DeleteCustomList { id: id.into() };
    /// With the block's own Pomodoro rhythm.
    start(id: impl Into<String>, minutes: u32) => StartBlock { id: id.into(), minutes: minutes, pomodoro: None, coach: None };
    schedule(id: impl Into<String>, start_ts: f64, end_ts: f64) => ScheduleSession { id: id.into(), start_ts: start_ts, end_ts: end_ts };
    cancel_scheduled(id: impl Into<String>, start_ts: f64) => CancelScheduledSession { id: id.into(), start_ts: start_ts };
    stop(id: impl Into<String>) => StopBlock { id: id.into() };
    cancel_exit(id: impl Into<String>) => CancelExit { id: id.into() };
    extend_exit(id: impl Into<String>) => ExtendExit { id: id.into() };
    challenge(id: impl Into<String>, scope: UnlockScope) => UnlockChallenge { id: id.into(), scope: scope };
    unlock(id: impl Into<String>, response: impl Into<String>, scope: UnlockScope) => Unlock { id: id.into(), response: response.into(), scope: scope };
    cooldown(id: impl Into<String>) => RequestCooldownUnlock { id: id.into() };
    cancel_cooldown(id: impl Into<String>) => CancelCooldownUnlock { id: id.into() };
    extend_cooldown(id: impl Into<String>) => ExtendCooldownUnlock { id: id.into() };
    take_break(id: impl Into<String>, minutes: u32) => TakeBreak { id: id.into(), minutes: minutes };
    end_break(id: impl Into<String>) => EndBreak { id: id.into() };
    pause(id: impl Into<String>, until: f64) => PauseSchedule { id: id.into(), until: until };
    skip_next(id: impl Into<String>) => SkipNextSchedule { id: id.into() };
    resume(id: impl Into<String>) => ResumeSchedule { id: id.into() };
    set_settings(settings: Settings) => SetSettings { settings: settings };
    import(bundle: ExportBundle, mode: ImportMode, import_stats: bool) => ImportConfig { bundle: bundle, mode: mode, import_stats: import_stats };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response<T = serde_json::Value> {
    pub ok: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub error_code: Option<ErrorCode>,
    #[serde(default)]
    pub data: T,
}

impl<T> Response<T> {
    /// Construct a typed success response without an intermediate `serde_json::Value`.
    pub fn typed_ok(data: T) -> Self {
        Self {
            ok: true,
            error: None,
            error_code: None,
            data,
        }
    }
}

impl Response {
    pub fn ok(data: impl Serialize) -> Self {
        Self::typed_ok(serde_json::to_value(data).unwrap_or_default())
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self::refusal(None, msg)
    }

    pub fn refusal(code: impl Into<Option<ErrorCode>>, msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
            error_code: code.into(),
            data: serde_json::Value::Null,
        }
    }
}

/// What a client gets to see about a block (never the password hash).
/// Fields missing from an older service's answer take their defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockStatus {
    pub id: String,
    /// Left out in answers to clients that know this version of the settings.
    #[serde(skip_serializing_if = "is_default")]
    pub config: Arc<BlockConfig>,
    pub has_password: bool,
    /// In a manual session or scheduled window (even during a break).
    pub active: bool,
    /// Actively blocking right now.
    pub enforcing: bool,
    pub locked: bool,
    pub session_locked: bool,
    pub settings_locked: bool,
    /// Upcoming scheduled window is within the pre-window commitment horizon
    /// and currently locking schedule/settings changes.
    #[serde(skip_serializing_if = "is_default")]
    pub commitment_locked: bool,
    pub on_break: bool,
    pub paused: bool,
    pub session_until: f64,
    pub window_start: Option<f64>,
    pub window_end: Option<f64>,
    /// Effective schedule pause or skip deadline (`0.0` when inactive).
    #[serde(skip_serializing_if = "is_default")]
    pub schedule_paused_until: f64,
    /// Timestamp of the next upcoming scheduled window start after `now`,
    /// respecting any active schedule pause or skip.
    #[serde(skip_serializing_if = "is_default")]
    pub next_sched_start: Option<f64>,
    /// Like `next_sched_start`, but only for the weekly schedule: the start that
    /// skipping or pausing the schedule is about.
    #[serde(skip_serializing_if = "is_default")]
    pub next_weekly_start: Option<f64>,
    /// Upcoming one-off scheduled sessions `[start_ts, end_ts]` (`start_ts > now`).
    #[serde(skip_serializing_if = "is_default")]
    pub upcoming_sessions: Vec<[f64; 2]>,
    pub pause_until: f64,
    /// Cooldown deadline before another break may start (0 = none).
    pub break_cooldown_until: f64,
    /// `(on_break, seconds_until_switch)` for pomodoro blocks.
    pub pomodoro: Option<(bool, f64)>,
    /// Detailed pomodoro phase, break duration, and cycle progress.
    #[serde(skip_serializing_if = "is_default")]
    pub pomodoro_detail: Option<PomodoroDetail>,
    pub allowance_left: f64,
    /// Remaining daily usage seconds before automatic enforcement activates.
    pub usage_left: f64,
    /// Whether the daemon is actively metering app or website usage for this block right now.
    pub usage_metering: bool,
    /// Whether this block has exhausted its daily usage quota today.
    pub usage_exhausted: bool,
    /// Why the lock is held, e.g. "random" or "protected".
    pub lock_reason: Option<LockKind>,
    pub protected: bool,
    /// Precomputed count of effective websites (own + filter lists).
    pub effective_website_count: usize,
    /// Precomputed count of effective blocked apps (own + filter lists).
    pub effective_app_count: usize,
    /// When a pending cooldown unlock finishes counting down (`0.0` = none).
    pub cooldown_unlock_at: f64,
    /// End of the active cooldown unlock claim window (`0.0` = not ready).
    pub cooldown_claim_until: f64,
    /// Whether the active cooldown unlock claim window may still be extended.
    #[serde(skip_serializing_if = "is_default")]
    pub cooldown_can_extend: bool,
    /// End of the short undo grace window for a newly started Strict/Hardcore
    /// session (`0.0` = not in grace window).
    pub undo_grace_until: f64,
    /// Pending exit cooldown deadline for an active unlocked block (0 = none).
    pub exit_cooldown_until: f64,
    /// Action kind for the pending exit cooldown (`None` = no active exit cooldown).
    #[serde(skip_serializing_if = "is_default")]
    pub exit_cooldown_action: Option<ExitCooldownAction>,
}

impl BlockStatus {
    pub fn config_mut(&mut self) -> &mut BlockConfig {
        Arc::make_mut(&mut self.config)
    }
}

/// Derived cooldown unlock phase for a [`BlockStatus`] at a given timestamp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CooldownPhase {
    /// No active cooldown countdown or claim window.
    Idle,
    /// Cooldown is counting down until `unlock_at`.
    Pending { unlock_at: f64 },
    /// Cooldown has finished and unlock may be confirmed until `claim_until`.
    Claimable { claim_until: f64 },
}

impl BlockStatus {
    /// Where a cooldown unlock is at `now`, which may be after the answer came:
    /// if the wait is over since then, the time to confirm has started.
    pub fn cooldown_phase(&self, now: f64) -> CooldownPhase {
        let unlock_at = self.cooldown_unlock_at;
        let reported = self.cooldown_claim_until;
        let expected = unlock_at + COOLDOWN_CLAIM_WINDOW;
        if reported > now {
            CooldownPhase::Claimable {
                claim_until: reported,
            }
        } else if unlock_at > now {
            CooldownPhase::Pending { unlock_at }
        } else if unlock_at > 0.0 && reported <= 0.0 && now < expected {
            CooldownPhase::Claimable {
                claim_until: expected,
            }
        } else {
            CooldownPhase::Idle
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub version: String,
    pub now: f64,
    pub frozen_until: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub freeze_skip_until: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub freeze_exit_cooldown_until: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub freeze_guard: FreezeGuardStatus,
    pub blocks: Vec<BlockStatus>,
    pub custom_lists: Vec<CustomList>,
    pub settings: Settings,
    pub net: NetStatus,
    pub browser_policies: BrowserPolicyStatus,
    #[serde(skip_serializing_if = "is_default")]
    pub extension: ExtensionStatus,
    pub hardcore: HardcoreStatus,
    pub capabilities: Capabilities,
    pub config_version: u64,
    #[serde(skip_serializing_if = "is_default")]
    pub configs_omitted: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub state_recovery: Option<StateRecoveryStatus>,
    #[serde(skip_serializing_if = "is_default")]
    pub coach: Option<CoachStatus>,
}

/// Why a block is currently preventing freeze schedule weakening or skipping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FreezeBlockGuardReason {
    /// Block is locked (settings lock, commitment lock, or session lock for skips).
    #[default]
    Locked,
    /// Block is currently active (in a session/window or usage-metering protected).
    Active,
    /// Unknown reason from a newer daemon.
    #[serde(other)]
    Unknown,
}

/// Identifies a block that is currently preventing freeze schedule weakening or skipping.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FreezeBlockGuard {
    pub block_name: String,
    pub reason: FreezeBlockGuardReason,
}

/// Daemon-verified summary of active guards on recurring freeze schedule changes and skips.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FreezeGuardStatus {
    /// Block preventing weakening edits to the freeze schedule (`check_settings_change`,
    /// which excludes session-only locks).
    #[serde(skip_serializing_if = "is_default")]
    pub weaken_blocked_by: Option<FreezeBlockGuard>,
    /// Block preventing skipping the next scheduled freeze (`skip_next_freeze`,
    /// which also includes `session_locked` blocks).
    #[serde(skip_serializing_if = "is_default")]
    pub skip_blocked_by: Option<FreezeBlockGuard>,
    /// True when the next scheduled freeze starts within the daemon's imminent guard window
    /// and weakening or skipping requires the pre-freeze exit cooldown.
    #[serde(skip_serializing_if = "is_default")]
    pub imminent_cooldown_required: bool,
}

/// Outcome of recovering missing or corrupted daemon state files at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateRecoveryOutcome {
    /// Restored previous state from a `.bak` backup copy.
    RestoredFromBackup,
    /// No usable primary or backup file existed; started with empty state.
    ResetToEmpty,
    /// Unknown outcome from a newer daemon.
    #[default]
    #[serde(other)]
    Unknown,
}

/// Notice reported in [`Status::state_recovery`] when the daemon recovered from
/// missing or corrupted state files on startup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StateRecoveryStatus {
    /// Whether state was restored from backup or reset to empty.
    pub outcome: StateRecoveryOutcome,
    /// Plain-language explanation of what happened.
    pub reason: String,
    /// Path to the preserved `.corrupt` file, if corruption was detected and saved.
    #[serde(skip_serializing_if = "is_default")]
    pub corrupt_path: Option<String>,
}

/// How thoroughly website allowlist mode is enforced on this platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebsiteAllowlistCoverage {
    /// System-wide HTTPS filtering enforces the allowlist across all browsers and apps.
    Full,
    /// Only browser policies enforce the allowlist (no system-wide HTTPS filter).
    BrowserOnly,
    /// Website allowlist mode is not supported.
    None,
}

/// What the service can do on this operating system. Features that are
/// missing are refused by the service and hidden or disabled in the app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    /// "Linux", "macOS", "Windows"…
    pub os: String,
    /// Block websites through the hosts file.
    pub websites: bool,
    /// Block every website except some ([`crate::model::WebsiteMode::Allow`]),
    /// via browser policies or the HTTPS filter.
    pub website_allowlist: bool,
    /// Website allowlist is enforced system-wide by the network HTTPS filter
    /// (rather than browser policies alone).
    pub website_allowlist_network: bool,
    /// Browser policies (URL blocklists, DNS over HTTPS off).
    pub browser_policies: bool,
    /// Chromium-based browser policies (Chrome, Edge, Brave, Chromium) are active.
    pub chromium_policies: bool,
    /// Firefox `policies.json` policies are active.
    pub firefox_policies: bool,
    /// Close blocked applications.
    pub apps: bool,
    /// Tell apps apart from the rest of the system, so a block can close
    /// every app except some ([`crate::model::AppMode::Allow`]).
    pub app_allowlist: bool,
    /// Politely close visible windows whose title matches wildcard patterns
    /// (supported on Windows and Linux X11).
    pub window_titles: bool,
    /// Block encrypted DNS servers.
    pub encrypted_dns: bool,
    /// Check the site name of every web connection.
    pub https_filter: bool,
    /// Refuse traffic through VPN tunnels.
    pub tunnels: bool,
    /// Lock the screen for a while.
    pub freeze: bool,
    /// Tell reboots apart (needed by the "Until restart" lock).
    pub restart_lock: bool,
    /// Take administrator rights away (needed by the "Hardcore" lock).
    pub hardcore: bool,
    /// Automatically meter running applications for daily usage limits.
    pub usage_limit_apps: bool,
    /// Automatically meter website visits via the HTTPS filter for daily usage limits.
    pub usage_limit_websites: bool,
    /// Detect OS user inactivity and screen-lock state for focus stats and usage metering.
    pub idle_detection: bool,
    /// Inspect the active foreground window PID so app usage limits meter only foreground apps.
    pub foreground_metering: bool,
    /// Inspect the active foreground window title and PID for Focus Coach desktop tracking.
    pub foreground_context: bool,
}

impl Capabilities {
    /// Everything supported (for tests and tools).
    pub fn all(os: &str) -> Self {
        Capabilities {
            os: os.into(),
            websites: true,
            website_allowlist: true,
            website_allowlist_network: true,
            browser_policies: true,
            chromium_policies: true,
            firefox_policies: true,
            apps: true,
            app_allowlist: true,
            window_titles: true,
            encrypted_dns: true,
            https_filter: true,
            tunnels: true,
            freeze: true,
            restart_lock: true,
            hardcore: true,
            usage_limit_apps: true,
            usage_limit_websites: true,
            idle_detection: true,
            foreground_metering: true,
            foreground_context: true,
        }
    }

    pub fn website_allowlist_coverage(&self) -> WebsiteAllowlistCoverage {
        if !self.website_allowlist {
            WebsiteAllowlistCoverage::None
        } else if self.website_allowlist_network || self.https_filter {
            WebsiteAllowlistCoverage::Full
        } else {
            WebsiteAllowlistCoverage::BrowserOnly
        }
    }

    pub fn supports_lock(&self, lock: LockKind) -> bool {
        match lock {
            LockKind::Restart => self.restart_lock,
            LockKind::Hardcore => self.hardcore,
            _ => true,
        }
    }
}

/// Hardcore mode: administrator rights are taken away while a hardcore
/// block runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardcoreStatus {
    /// Administrator rights are blocked until this time (0 = not now).
    pub until: f64,
    /// Ways in that couldn't be closed, e.g. "sudo: /etc/sudoers.d is missing".
    pub warnings: Vec<String>,
}

/// State of the network-level protections.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetStatus {
    /// The firewall (nftables) can be used.
    pub firewall_available: bool,
    /// Encrypted DNS servers are being blocked right now.
    pub doh_blocked: bool,
    /// Web traffic is going through the HTTPS filter right now.
    pub filtering: bool,
    /// Traffic through VPN tunnels is refused right now (hardcore mode).
    pub tunnels_blocked: bool,
    /// Connections refused by the HTTPS filter since the service started.
    pub filtered_connections: u64,
    pub error: Option<String>,
}

/// Enforcement state for a single detected browser's enterprise policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserEnforcementState {
    /// No website block is active; no browser policy needs to be applied.
    #[default]
    Idle,
    /// Enterprise policy is applied and enforced.
    Enforcing,
    /// Enterprise policy was updated while active; browser restart is needed.
    RestartRequired,
    /// Policy directory is writable by non-administrators and was skipped.
    SkippedNonAdmin,
    /// Applying the browser policy failed.
    Error,
    /// Unknown state from a newer daemon.
    #[serde(other)]
    Unknown,
}

/// Per-browser enterprise policy status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserEntry {
    /// Human-readable browser name (e.g. "Chrome", "Edge", "Firefox").
    pub name: String,
    /// Current enforcement state for this browser.
    pub state: BrowserEnforcementState,
}

/// Live status of browser enterprise policies reported by the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserPolicyStatus {
    /// Detected browsers and their current policy enforcement state.
    pub browsers: Vec<BrowserEntry>,
    /// Whether Firefox was skipped because its policy directory is writable by
    /// non-administrators.
    pub firefox_skipped_non_admin: bool,
    /// Whether updated Firefox policies were written while a website block is
    /// active, requiring a Firefox restart to take effect.
    pub firefox_restart_required: bool,
    /// Whether a Firefox that was started during a website block is still
    /// running. It keeps the block it read then until it is restarted.
    #[serde(skip_serializing_if = "is_default")]
    pub firefox_restart_to_unblock: bool,
    /// Number of blocked domains omitted because the list exceeded Chromium's
    /// 1,000-entry policy limit.
    pub chromium_blocked_truncated: usize,
    /// Number of allowed domains omitted because the list exceeded Chromium's
    /// 1,000-entry policy limit.
    pub chromium_allowed_truncated: usize,
    /// Number of blocked domains omitted because the list exceeded Firefox's
    /// 1,000-entry policy limit.
    pub firefox_blocked_truncated: usize,
    /// Number of allowed domains omitted because the list exceeded Firefox's
    /// 1,000-entry policy limit.
    pub firefox_allowed_truncated: usize,
    /// Number of Firefox allowlist or path-exception rules suppressed (in whole
    /// or for subdomains) because a conflicting narrower path or subdomain block
    /// takes precedence.
    pub firefox_exceptions_suppressed: usize,
    /// Last browser policy write error from the enforcer, if any.
    #[serde(skip_serializing_if = "is_default")]
    pub error: Option<String>,
}

/// Live connection status of the companion browser extension reported by the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionStatus {
    /// Whether any companion browser extension has recently checked in.
    pub connected: bool,
    /// Connected browsers (e.g. `"Chrome"`, `"Firefox"`).
    #[serde(skip_serializing_if = "is_default")]
    pub browsers: Vec<String>,
    /// Extension version, the oldest one if the connected browsers have different ones.
    #[serde(skip_serializing_if = "is_default")]
    pub version: Option<String>,
    /// Unix timestamp (whole seconds) of the most recent heartbeat (`0` if never seen).
    pub last_seen_secs: u64,
}

impl ExtensionStatus {
    /// Whether a browser has an extension from before Focus Coach, which doesn't say what is in
    /// front. After an update of DeepWork, browsers keep the old one until they restart.
    pub fn is_too_old_for_coach(&self) -> bool {
        let version = self.version.as_deref();
        let age = version.and_then(|version| crate::compare_versions(version, "0.7.0"));
        self.connected && age.is_some_and(std::cmp::Ordering::is_lt)
    }
}

/// Active block metadata exposed read-only to the companion browser extension.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionBlockMeta {
    pub block_id: String,
    pub block_name: String,
    #[serde(skip_serializing_if = "is_default")]
    pub unblock_at: Option<f64>,
    pub break_available: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub redirect_url: Option<String>,
}

impl ExtensionBlockMeta {
    /// Adds another block of the same website: the one that ends last counts,
    /// and a break only helps if both have one.
    pub fn merge(&mut self, other: &Self) {
        let break_available = self.break_available && other.break_available;
        if other.unblock_at > self.unblock_at {
            self.clone_from(other);
        }
        self.break_available = break_available;
    }
}

/// Active website allowlist rule exposed read-only to the companion browser extension.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionAllowlist {
    pub block_id: String,
    pub rules: Vec<String>,
    pub meta: ExtensionBlockMeta,
}

/// Read-only snapshot of active website blocking rules and block-page metadata
/// returned to the companion browser extension by [`Request::ExtensionState`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionState {
    pub now: f64,
    pub active: bool,
    pub plan_generation: u64,
    #[serde(skip_serializing_if = "is_default")]
    pub blocked_rules: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub exceptions: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub url_patterns: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub url_pattern_exceptions: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub allowlists: Vec<ExtensionAllowlist>,
    #[serde(skip_serializing_if = "is_default")]
    pub domain_meta: BTreeMap<String, ExtensionBlockMeta>,
    #[serde(skip_serializing_if = "is_default")]
    pub rule_meta: BTreeMap<String, ExtensionBlockMeta>,
    #[serde(skip_serializing_if = "is_default")]
    pub coach: Option<CoachExtensionState>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub ts: f64,
    /// "app_blocked", "block_started", "block_ended", "frozen", ...
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "is_default")]
    pub block_id: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub block_name: Option<String>,
}

/// Per-block daily statistics breakdown stored inside [`DayStats::blocks`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockDayStats {
    pub focus_seconds: f64,
    /// When that was, see [`crate::model::add_times`].
    #[serde(skip_serializing_if = "is_default")]
    pub times: Vec<[u32; 2]>,
    pub blocked_apps: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub apps: BTreeMap<String, u32>,
    pub blocked_websites: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub websites: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DayStats {
    pub focus_seconds: f64,
    /// When that was, see [`crate::model::add_times`]. Older versions didn't note it.
    #[serde(skip_serializing_if = "is_default")]
    pub times: Vec<[u32; 2]>,
    pub blocked_apps: u32,
    pub apps: BTreeMap<String, u32>,
    pub blocked_websites: u32,
    pub websites: BTreeMap<String, u32>,
    #[serde(skip_serializing_if = "is_default")]
    pub blocks: BTreeMap<String, BlockDayStats>,
}

impl DayStats {
    /// What of this day is about one block, itself in [`DayStats::blocks`] with
    /// `retain_block`.
    pub fn project_block(&self, block_id: &str, retain_block: bool) -> Self {
        let Some(b) = self.blocks.get(block_id).cloned() else {
            return Self::default();
        };
        let blocks = retain_block
            .then(|| (block_id.to_string(), b.clone()))
            .into_iter()
            .collect();
        let BlockDayStats {
            focus_seconds,
            times,
            blocked_apps,
            apps,
            blocked_websites,
            websites,
        } = b;
        Self {
            focus_seconds,
            times,
            blocked_apps,
            apps,
            blocked_websites,
            websites,
            blocks,
        }
    }
}

/// date (YYYY-MM-DD) -> stats
pub type Stats = BTreeMap<String, DayStats>;

/// Whether a date is in a range, whose ends can be empty as well as missing.
pub fn is_in_range(date: &str, [start, end]: [Option<&str>; 2]) -> bool {
    let end = end.filter(|end| !end.is_empty());
    start.is_none_or(|start| date >= start) && end.is_none_or(|end| date <= end)
}

/// What triggered a focus session in [`SessionRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionTrigger {
    #[default]
    Manual,
    Scheduled,
    UsageLimit,
    Freeze,
    #[serde(other)]
    Unknown,
}

/// Well-known [`SessionRecord::block_id`] used for computer freeze sessions.
pub const FREEZE_SESSION_BLOCK_ID: &str = "freeze";

/// Maximum length in characters for [`SessionRecord::note`].
pub const MAX_SESSION_NOTE_CHARS: usize = 500;

/// A single recorded focus session persisted in the daemon's session history.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionRecord {
    pub id: String,
    pub block_id: String,
    pub block_name: String,
    pub trigger: SessionTrigger,
    pub start_ts: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub end_ts: Option<f64>,
    pub focus_seconds: f64,
    pub blocked_count: u32,
    #[serde(skip_serializing_if = "is_default")]
    pub note: String,
}

/// Paginated response for [`Request::SessionHistory`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionHistoryPage {
    pub sessions: Vec<SessionRecord>,
    pub total: usize,
    pub has_more: bool,
}

#[cfg(test)]
mod tests;

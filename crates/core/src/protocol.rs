//! Wire protocol between the GUI/CLI and the daemon.
//!
//! One JSON object per line over a local socket (a Unix socket on Linux and
//! macOS, a named pipe on Windows). Each request gets exactly one response
//! line: `{"ok": true, "data": ...}` or `{"ok": false, "error": "..."}`.
//! Refusals may also carry an `error_code` for clients.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{
    BlockConfig, COOLDOWN_CLAIM_WINDOW, CustomList, LockKind, PomodoroDetail, PomodoroOverride,
    Settings,
};
pub use crate::model::{ExitCooldownAction, PomodoroPhase, UnlockScope};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub config: BlockConfig,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub had_password: bool,
}

/// Versioned JSON backup of DeepWork blocks, settings, and optional statistics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportBundle {
    pub format_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deepwork_version: Option<String>,
    #[serde(default)]
    pub blocks: Vec<ExportBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_lists: Vec<CustomList>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Stats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
    #[serde(default)]
    pub custom_lists_added: usize,
    #[serde(default)]
    pub custom_lists_updated: usize,
    #[serde(default)]
    pub custom_lists_skipped: usize,
    pub settings_applied: bool,
    pub stats_days_merged: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub sessions_merged: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn default_session_limit() -> usize {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known_config_version: Option<u64>,
    },
    Events {
        since: u64,
    },
    Stats {
        #[serde(default)]
        days: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_date: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_date: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_id: Option<String>,
    },
    SessionHistory {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_date: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_date: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pomodoro: Option<PomodoroOverride>,
    },
    StartBlocks {
        ids: Vec<String>,
        minutes: u32,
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
    /// Read-only active website block snapshot for the companion browser extension.
    ExtensionState {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        browser: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// Read-only notification that the companion browser extension rendered an
    /// in-tab block page or redirect for `host` (used to suppress duplicate
    /// desktop notifications).
    ExtensionBlockRendered {
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        browser: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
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
    start(id: impl Into<String>, minutes: u32) => StartBlock { id: id.into(), minutes: minutes, pomodoro: None };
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
        Self {
            ok: true,
            error: None,
            error_code: None,
            data: serde_json::to_value(data).unwrap_or_default(),
        }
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

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

/// What a client gets to see about a block (never the password hash).
/// Fields missing from an older service's answer take their defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockStatus {
    pub id: String,
    pub config: BlockConfig,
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commitment_locked: bool,
    pub on_break: bool,
    pub paused: bool,
    pub session_until: f64,
    pub window_start: Option<f64>,
    pub window_end: Option<f64>,
    /// Effective schedule pause or skip deadline (`0.0` when inactive).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub schedule_paused_until: f64,
    /// Timestamp of the next upcoming scheduled window start after `now`,
    /// respecting any active schedule pause or skip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_sched_start: Option<f64>,
    /// Like `next_sched_start`, but only for the weekly schedule: the start that
    /// skipping or pausing the schedule is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_weekly_start: Option<f64>,
    /// Upcoming one-off scheduled sessions `[start_ts, end_ts]` (`start_ts > now`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upcoming_sessions: Vec<[f64; 2]>,
    pub pause_until: f64,
    /// Cooldown deadline before another break may start (0 = none).
    #[serde(default)]
    pub break_cooldown_until: f64,
    /// `(on_break, seconds_until_switch)` for pomodoro blocks.
    pub pomodoro: Option<(bool, f64)>,
    /// Detailed pomodoro phase, break duration, and cycle progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cooldown_can_extend: bool,
    /// End of the short undo grace window for a newly started Strict/Hardcore
    /// session (`0.0` = not in grace window).
    pub undo_grace_until: f64,
    /// Pending exit cooldown deadline for an active unlocked block (0 = none).
    pub exit_cooldown_until: f64,
    /// Action kind for the pending exit cooldown (`None` = no active exit cooldown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_cooldown_action: Option<ExitCooldownAction>,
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
    /// Resolve the current cooldown unlock phase at timestamp `now`.
    ///
    /// When a prior status poll reported a pending `cooldown_unlock_at` with
    /// `cooldown_claim_until == 0.0` and local time crosses `cooldown_unlock_at`
    /// before the next daemon poll arrives, this derives the claim window as
    /// `cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW` so clients transition
    /// smoothly from [`CooldownPhase::Pending`] to [`CooldownPhase::Claimable`]
    /// without flashing [`CooldownPhase::Idle`].
    pub fn cooldown_phase(&self, now: f64) -> CooldownPhase {
        if self.cooldown_claim_until > now {
            CooldownPhase::Claimable {
                claim_until: self.cooldown_claim_until,
            }
        } else if self.cooldown_unlock_at > now {
            CooldownPhase::Pending {
                unlock_at: self.cooldown_unlock_at,
            }
        } else if self.cooldown_unlock_at > 0.0 && self.cooldown_claim_until <= 0.0 {
            let claim_until = self.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW;
            if now < claim_until {
                CooldownPhase::Claimable { claim_until }
            } else {
                CooldownPhase::Idle
            }
        } else {
            CooldownPhase::Idle
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub now: f64,
    pub frozen_until: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub freeze_skip_until: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub freeze_exit_cooldown_until: f64,
    #[serde(default, skip_serializing_if = "FreezeGuardStatus::is_default")]
    pub freeze_guard: FreezeGuardStatus,
    pub blocks: Vec<BlockStatus>,
    #[serde(default)]
    pub custom_lists: Vec<CustomList>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub net: NetStatus,
    #[serde(default)]
    pub browser_policies: BrowserPolicyStatus,
    #[serde(default, skip_serializing_if = "ExtensionStatus::is_default")]
    pub extension: ExtensionStatus,
    #[serde(default)]
    pub hardcore: HardcoreStatus,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub config_version: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub configs_omitted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_recovery: Option<StateRecoveryStatus>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weaken_blocked_by: Option<FreezeBlockGuard>,
    /// Block preventing skipping the next scheduled freeze (`skip_next_freeze`,
    /// which also includes `session_locked` blocks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_blocked_by: Option<FreezeBlockGuard>,
    /// True when the next scheduled freeze starts within the daemon's imminent guard window
    /// and weakening or skipping requires the pre-freeze exit cooldown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub imminent_cooldown_required: bool,
}

impl FreezeGuardStatus {
    pub fn is_default(&self) -> bool {
        self.weaken_blocked_by.is_none()
            && self.skip_blocked_by.is_none()
            && !self.imminent_cooldown_required
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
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
    #[serde(default)]
    pub firefox_exceptions_suppressed: usize,
    /// Last browser policy write error from the enforcer, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Live connection status of the companion browser extension reported by the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionStatus {
    /// Whether any companion browser extension has recently checked in.
    pub connected: bool,
    /// Connected browsers (e.g. `"Chrome"`, `"Firefox"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browsers: Vec<String>,
    /// Extension version reported on the most recent heartbeat, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Unix timestamp (whole seconds) of the most recent heartbeat (`0` if never seen).
    #[serde(default)]
    pub last_seen_secs: u64,
}

impl ExtensionStatus {
    pub fn is_default(&self) -> bool {
        !self.connected
            && self.browsers.is_empty()
            && self.version.is_none()
            && self.last_seen_secs == 0
    }
}

/// Active block metadata exposed read-only to the companion browser extension.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtensionBlockMeta {
    pub block_id: String,
    pub block_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unblock_at: Option<f64>,
    pub break_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_url: Option<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_rules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_patterns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_pattern_exceptions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowlists: Vec<ExtensionAllowlist>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub domain_meta: BTreeMap<String, ExtensionBlockMeta>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rule_meta: BTreeMap<String, ExtensionBlockMeta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub ts: f64,
    /// "app_blocked", "block_started", "block_ended", "frozen", ...
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_name: Option<String>,
}

/// Per-block daily statistics breakdown stored inside [`DayStats::blocks`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockDayStats {
    pub focus_seconds: f64,
    pub blocked_apps: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub apps: BTreeMap<String, u32>,
    pub blocked_websites: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub websites: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DayStats {
    pub focus_seconds: f64,
    pub blocked_apps: u32,
    pub apps: BTreeMap<String, u32>,
    pub blocked_websites: u32,
    pub websites: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blocks: BTreeMap<String, BlockDayStats>,
}

impl DayStats {
    /// Project per-block statistics for `block_id` into a [`DayStats`] view.
    ///
    /// Returns [`DayStats::default`] if `block_id` is not present in
    /// [`DayStats::blocks`]. When `retain_block` is `true`, the returned
    /// [`DayStats::blocks`] contains a single entry for `block_id`; when
    /// `false`, `blocks` is left empty.
    pub fn project_block(&self, block_id: &str, retain_block: bool) -> Self {
        let Some(b) = self.blocks.get(block_id) else {
            return Self::default();
        };
        let mut blocks = BTreeMap::new();
        if retain_block {
            blocks.insert(block_id.to_string(), b.clone());
        }
        Self {
            focus_seconds: b.focus_seconds,
            blocked_apps: b.blocked_apps,
            apps: b.apps.clone(),
            blocked_websites: b.blocked_websites,
            websites: b.websites.clone(),
            blocks,
        }
    }
}

/// date (YYYY-MM-DD) -> stats
pub type Stats = BTreeMap<String, DayStats>;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ts: Option<f64>,
    pub focus_seconds: f64,
    pub blocked_count: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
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
mod tests {
    use super::*;

    #[test]
    fn day_stats_deserializes_legacy_json_without_website_fields() {
        let legacy = r#"{"focus_seconds": 1800.0, "blocked_apps": 3, "apps": {"steam": 3}}"#;
        let parsed: DayStats = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.focus_seconds, 1800.0);
        assert_eq!(parsed.blocked_apps, 3);
        assert_eq!(parsed.apps.get("steam"), Some(&3));
        assert_eq!(parsed.blocked_websites, 0);
        assert!(parsed.websites.is_empty());
    }

    #[test]
    fn day_stats_round_trips_website_fields() {
        let mut websites = BTreeMap::new();
        websites.insert("reddit.com".into(), 7);
        websites.insert("youtube.com".into(), 2);
        let original = DayStats {
            focus_seconds: 3600.0,
            blocked_apps: 1,
            apps: BTreeMap::from([("discord".into(), 1)]),
            blocked_websites: 9,
            websites,
            ..Default::default()
        };
        let json = serde_json::to_string(&original).unwrap();
        let parsed: DayStats = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn status_deserializes_legacy_json_without_browser_policies() {
        let legacy = r#"{
            "version": "0.3.0",
            "now": 1700000000.0,
            "frozen_until": 0.0,
            "blocks": [],
            "settings": {},
            "net": {},
            "hardcore": {},
            "capabilities": {"os": "Linux", "browser_policies": true}
        }"#;
        let parsed: Status = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.version, "0.3.0");
        assert!(parsed.capabilities.browser_policies);
        assert_eq!(parsed.browser_policies, BrowserPolicyStatus::default());
        assert!(parsed.browser_policies.browsers.is_empty());
        assert!(!parsed.browser_policies.firefox_skipped_non_admin);
        assert!(!parsed.browser_policies.firefox_restart_required);
        assert_eq!(parsed.browser_policies.chromium_blocked_truncated, 0);
        assert_eq!(parsed.browser_policies.chromium_allowed_truncated, 0);
        assert_eq!(parsed.browser_policies.firefox_blocked_truncated, 0);
        assert_eq!(parsed.browser_policies.firefox_allowed_truncated, 0);
        assert_eq!(parsed.browser_policies.firefox_exceptions_suppressed, 0);
        assert!(parsed.browser_policies.error.is_none());
    }

    #[test]
    fn status_round_trips_browser_policies() {
        let original = Status {
            version: "0.3.1".into(),
            now: 1700000000.0,
            browser_policies: BrowserPolicyStatus {
                browsers: vec![
                    BrowserEntry {
                        name: "Chrome".into(),
                        state: BrowserEnforcementState::Enforcing,
                    },
                    BrowserEntry {
                        name: "Firefox".into(),
                        state: BrowserEnforcementState::RestartRequired,
                    },
                ],
                firefox_skipped_non_admin: false,
                firefox_restart_required: true,
                firefox_restart_to_unblock: true,
                chromium_blocked_truncated: 25,
                chromium_allowed_truncated: 3,
                firefox_blocked_truncated: 24,
                firefox_allowed_truncated: 3,
                firefox_exceptions_suppressed: 2,
                error: Some("permission denied".into()),
            },
            ..Default::default()
        };
        let json = serde_json::to_string(&original).unwrap();
        let parsed: Status = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn status_omits_absent_state_recovery_and_round_trips_present_notice() {
        let clean = Status::default();
        let clean_json = serde_json::to_string(&clean).unwrap();
        assert!(
            !clean_json.contains("state_recovery"),
            "clean Status should omit state_recovery, got: {clean_json}"
        );
        let parsed_clean: Status = serde_json::from_str(&clean_json).unwrap();
        assert_eq!(parsed_clean.state_recovery, None);

        let recovered = Status {
            version: "0.3.1".into(),
            state_recovery: Some(StateRecoveryStatus {
                outcome: StateRecoveryOutcome::RestoredFromBackup,
                reason: "Saved state could not be read, so DeepWork restored the previous backup."
                    .into(),
                corrupt_path: Some("/var/lib/deepwork/state.json.corrupt".into()),
            }),
            ..Default::default()
        };
        let json = serde_json::to_string(&recovered).unwrap();
        assert!(json.contains("\"state_recovery\""));
        assert!(json.contains("\"restored_from_backup\""));
        assert!(json.contains("/var/lib/deepwork/state.json.corrupt"));
        let parsed: Status = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, recovered);

        // Without corrupt_path, the nested field is also omitted.
        let reset = Status {
            state_recovery: Some(StateRecoveryStatus {
                outcome: StateRecoveryOutcome::ResetToEmpty,
                reason: "Saved state was missing and its backup could not be read.".into(),
                corrupt_path: None,
            }),
            ..Default::default()
        };
        let reset_json = serde_json::to_string(&reset).unwrap();
        assert!(reset_json.contains("\"reset_to_empty\""));
        assert!(!reset_json.contains("corrupt_path"));
        let parsed_reset: Status = serde_json::from_str(&reset_json).unwrap();
        assert_eq!(parsed_reset, reset);
    }

    #[test]
    fn dismiss_state_recovery_request_serializes() {
        let json = serde_json::to_string(&Request::DismissStateRecovery).unwrap();
        assert_eq!(json, r#"{"cmd":"dismiss_state_recovery"}"#);
        let parsed: Request = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, Request::DismissStateRecovery));
    }

    #[test]
    fn event_block_fields_are_optional_and_backward_compatible() {
        let legacy =
            r#"{"seq":7,"ts":1700000000.0,"kind":"frozen","title":"Frozen","body":"Locked"}"#;
        let parsed_legacy: Event = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed_legacy.seq, 7);
        assert_eq!(parsed_legacy.kind, "frozen");
        assert_eq!(parsed_legacy.block_id, None);
        assert_eq!(parsed_legacy.block_name, None);

        let serialized_none = serde_json::to_string(&parsed_legacy).unwrap();
        assert!(!serialized_none.contains("block_id"));
        assert!(!serialized_none.contains("block_name"));

        let with_block = Event {
            seq: 8,
            ts: 1700000001.0,
            kind: "block_started".into(),
            title: "Focus is on".into(),
            body: "Time to focus.".into(),
            block_id: Some("b-123".into()),
            block_name: Some("Focus".into()),
        };
        let json = serde_json::to_string(&with_block).unwrap();
        assert!(json.contains("\"block_id\":\"b-123\""));
        assert!(json.contains("\"block_name\":\"Focus\""));
        let round_trip: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(round_trip, with_block);
    }

    #[test]
    fn legacy_day_stats_and_settings_deserialize_with_defaults() {
        let legacy_day = r#"{"focus_seconds": 900.0, "blocked_apps": 1, "apps": {"steam": 1}}"#;
        let day: DayStats = serde_json::from_str(legacy_day).unwrap();
        assert!(day.blocks.is_empty());

        let legacy_settings = r#"{"block_doh": true, "https_filter": false}"#;
        let settings: Settings = serde_json::from_str(legacy_settings).unwrap();
        assert_eq!(
            settings.streak_goal_minutes,
            crate::model::DEFAULT_STREAK_GOAL_MINUTES
        );
        // Default streak_goal_minutes is omitted on the wire to stay within Status wire budget.
        let serialized = serde_json::to_string(&Settings::default()).unwrap();
        assert!(!serialized.contains("streak_goal_minutes"));

        let custom = Settings {
            streak_goal_minutes: 30,
            ..Default::default()
        };
        let custom_json = serde_json::to_string(&custom).unwrap();
        assert!(custom_json.contains("\"streak_goal_minutes\":30"));
        let parsed: Settings = serde_json::from_str(&custom_json).unwrap();
        assert_eq!(parsed.streak_goal_minutes, 30);

        assert!(crate::model::validate_streak_goal_minutes(0).is_err());
        assert!(crate::model::validate_streak_goal_minutes(1).is_ok());
        assert!(crate::model::validate_streak_goal_minutes(1440).is_ok());
        assert!(crate::model::validate_streak_goal_minutes(1441).is_err());
    }

    #[test]
    fn legacy_stats_request_and_session_record_round_trip() {
        let legacy_req = r#"{"cmd":"stats","days":60}"#;
        let req: Request = serde_json::from_str(legacy_req).unwrap();
        assert!(matches!(
            req,
            Request::Stats {
                days: 60,
                start_date: None,
                end_date: None,
                block_id: None
            }
        ));

        let rec = SessionRecord {
            id: "sess-1".into(),
            block_id: "b1".into(),
            block_name: "Deep Work".into(),
            trigger: SessionTrigger::Manual,
            start_ts: 1_700_000_000.0,
            end_ts: Some(1_700_001_800.0),
            focus_seconds: 1800.0,
            blocked_count: 3,
            note: "Finished draft".into(),
        };
        let json = serde_json::to_string(&rec).unwrap();
        let parsed: SessionRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, rec);
    }

    #[test]
    fn block_status_cooldown_phase_handles_pending_claimable_and_expiry() {
        let unlock_at = 1_700_000_600.0;
        let expected_claim_until = unlock_at + COOLDOWN_CLAIM_WINDOW;

        // No cooldown timestamps -> Idle.
        let mut b = BlockStatus::default();
        assert_eq!(b.cooldown_phase(unlock_at - 10.0), CooldownPhase::Idle);

        // Prior poll before unlock_at: cooldown_claim_until is still 0.0.
        b.cooldown_unlock_at = unlock_at;
        b.cooldown_claim_until = 0.0;
        assert_eq!(
            b.cooldown_phase(unlock_at - 1.0),
            CooldownPhase::Pending { unlock_at }
        );

        // Crossing unlock_at before the next daemon poll -> Claimable with derived deadline.
        assert_eq!(
            b.cooldown_phase(unlock_at),
            CooldownPhase::Claimable {
                claim_until: expected_claim_until,
            }
        );
        assert_eq!(
            b.cooldown_phase(expected_claim_until - 0.5),
            CooldownPhase::Claimable {
                claim_until: expected_claim_until,
            }
        );

        // Once the derived claim window expires -> Idle.
        assert_eq!(b.cooldown_phase(expected_claim_until), CooldownPhase::Idle);
        assert_eq!(
            b.cooldown_phase(expected_claim_until + 10.0),
            CooldownPhase::Idle
        );

        // Explicit daemon-reported cooldown_claim_until (e.g. after extension) takes precedence.
        let extended_claim_until = expected_claim_until + COOLDOWN_CLAIM_WINDOW;
        b.cooldown_claim_until = extended_claim_until;
        assert_eq!(
            b.cooldown_phase(expected_claim_until + 10.0),
            CooldownPhase::Claimable {
                claim_until: extended_claim_until,
            }
        );
        assert_eq!(b.cooldown_phase(extended_claim_until), CooldownPhase::Idle);
    }

    #[test]
    fn day_stats_project_block_copies_fields_and_respects_retain_block() {
        let b1 = BlockDayStats {
            focus_seconds: 1200.0,
            blocked_apps: 3,
            apps: BTreeMap::from([("steam".into(), 2), ("discord".into(), 1)]),
            blocked_websites: 5,
            websites: BTreeMap::from([("reddit.com".into(), 5)]),
        };
        let b2 = BlockDayStats {
            focus_seconds: 600.0,
            blocked_apps: 1,
            apps: BTreeMap::from([("slack".into(), 1)]),
            blocked_websites: 2,
            websites: BTreeMap::from([("x.com".into(), 2)]),
        };
        let day = DayStats {
            focus_seconds: 1800.0,
            blocked_apps: 4,
            apps: BTreeMap::from([
                ("discord".into(), 1),
                ("slack".into(), 1),
                ("steam".into(), 2),
            ]),
            blocked_websites: 7,
            websites: BTreeMap::from([("reddit.com".into(), 5), ("x.com".into(), 2)]),
            blocks: BTreeMap::from([("b1".into(), b1.clone()), ("b2".into(), b2)]),
        };

        let retained = day.project_block("b1", true);
        assert_eq!(retained.focus_seconds, 1200.0);
        assert_eq!(retained.blocked_apps, 3);
        assert_eq!(retained.apps, b1.apps);
        assert_eq!(retained.blocked_websites, 5);
        assert_eq!(retained.websites, b1.websites);
        assert_eq!(retained.blocks, BTreeMap::from([("b1".into(), b1.clone())]));

        let stripped = day.project_block("b1", false);
        assert_eq!(stripped.focus_seconds, 1200.0);
        assert_eq!(stripped.blocked_apps, 3);
        assert_eq!(stripped.apps, b1.apps);
        assert_eq!(stripped.blocked_websites, 5);
        assert_eq!(stripped.websites, b1.websites);
        assert!(stripped.blocks.is_empty());

        assert_eq!(day.project_block("missing", true), DayStats::default());
        assert_eq!(day.project_block("missing", false), DayStats::default());
    }
}

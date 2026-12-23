//! Daemon state machine: request handling and per-tick bookkeeping.
//!
//! No I/O happens here; `tick` returns a [`Plan`] that the enforcer applies.

mod blocks;
mod breaks;
mod clock;
mod config_io;
mod custom_lists;
mod extension;
mod hardcore;
mod locks;
mod plan;
mod requests;
mod schedules;
mod sessions;
mod settings;
mod status;
mod tick;
mod warnings;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use deepwork_core::model::{
    Block, CompiledSchedule, CustomList, LockKind, MAX_FREEZE_MINUTES, MAX_SESSION_MINUTES,
    PomodoroOverride, Settings, TimeZone, UnlockScope, current_zone, fixed_zone, minute_of_week_in,
    today_key, utc_offset,
};
use deepwork_core::protocol::{
    BrowserPolicyStatus, Capabilities, DayStats, ErrorCode, Event, HardcoreStatus, NetStatus,
    Response, SessionRecord, StateRecoveryStatus, Stats,
};
use serde::{Deserialize, Serialize};

use crate::procs::{AppRules, MeterAppRules};
use crate::webfilter::{BlockMeta, WebRules};

pub(crate) use requests::{encode_ok_wire, take_non_empty_password};

use self::locks::{
    MAX_GUESS_WAIT, RANDOM_MIN_TYPING_FLOOR, RANDOM_SECONDS_PER_CHAR, RandomChallenge,
};
use self::warnings::WarningKey;

pub(crate) fn min_typing_seconds(char_count: usize) -> f64 {
    (char_count as f64 * RANDOM_SECONDS_PER_CHAR).max(RANDOM_MIN_TYPING_FLOOR)
}

const MAX_EVENTS: usize = 200;
/// More blocks than anyone needs; keeps the state file bounded.
const MAX_BLOCKS: usize = 500;
/// Upper limit on websites across all blocks combined; keeps the state file
/// and generated `/etc/hosts` bounded.
pub(crate) const MAX_TOTAL_WEBSITES: usize = 50_000;
/// Maximum distinct blocked domains recorded per day in `DayStats.websites`.
pub(crate) const MAX_STATS_WEBSITES_PER_DAY: usize = 100;
/// Version of the state file's format. Bump it only for changes older
/// releases can't read; every release must keep loading all earlier
/// formats (tested with the files in `tests/data`).
pub const STATE_FORMAT: u32 = 1;

/// Serializable representation of the system time zone for persistence across
/// daemon restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedZone {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iana: Option<String>,
    #[serde(default)]
    pub offset_secs: i32,
}

impl PersistedZone {
    pub fn from_zone(zone: &TimeZone, now: f64) -> Self {
        Self {
            iana: zone.iana_name().map(str::to_string),
            offset_secs: utc_offset(zone, now),
        }
    }

    pub fn to_zone(&self) -> TimeZone {
        self.iana
            .as_deref()
            .and_then(|name| TimeZone::get(name).ok())
            .unwrap_or_else(|| fixed_zone(self.offset_secs))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Persisted {
    /// [`STATE_FORMAT`] of the release that wrote it (0: written before
    /// formats were numbered, same as 1).
    pub format: u32,
    pub blocks: Vec<Block>,
    #[serde(default)]
    pub custom_lists: Vec<CustomList>,
    pub frozen_until: f64,
    /// End of a skipped upcoming scheduled freeze window (`0.0` = none).
    #[serde(default)]
    pub freeze_skip_until: f64,
    /// Pending pre-freeze exit cooldown deadline (`0.0` = none).
    #[serde(default)]
    pub freeze_exit_cooldown_until: f64,
    pub stats: Stats,
    pub settings: Settings,
    /// Start of the current stretch of hardcore mode: administrator rights
    /// kept away without a break of [`HARDCORE_BREAK`] or more (0: none).
    pub hardcore_since: f64,
    /// When administrator rights were last kept away.
    pub hardcore_last: f64,
    /// Websites of locked blocks, numbered in the order they were first
    /// locked (see [`Plan::priority`]).
    #[serde(with = "deepwork_core::model::arc_serde")]
    pub lock_order: Arc<BTreeMap<String, u64>>,
    pub next_lock_order: u64,
    /// Last synced wall-clock timestamp (Unix seconds) for cross-restart skew detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_wall: Option<f64>,
    /// Last synced boot-time monotonic seconds for same-boot cross-restart skew detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mono: Option<f64>,
    /// Boot id when `last_wall` / `last_mono` were recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_boot_id: Option<String>,
    /// Last observed system time zone for cross-restart zone-change detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_zone: Option<PersistedZone>,
    /// Block id -> wrong passwords in a row, and when the next guess may come.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub guesses: BTreeMap<String, (u32, f64)>,
}

/// An active website allowlist entry in [`Plan`], paired with its block
/// identifier and metadata for block pages, notifications, and throttling.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanAllowlist {
    pub block_id: String,
    pub domains: BTreeSet<String>,
    /// Exact allowed website rules (including paths/wildcards) for the browser extension.
    pub rules: BTreeSet<String>,
    pub meta: BlockMeta,
}

/// What the enforcer should do right now.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Plan {
    pub domains: BTreeSet<String>,
    /// Active block metadata per blocked domain (matched block name, unblock
    /// timestamp, and whether a break is currently available).
    pub domain_meta: BTreeMap<String, BlockMeta>,
    /// `domains`, most important first: websites of locked blocks in the
    /// order they were locked, then the rest. Where only some fit (subdomains
    /// in the hosts file) the first ones win, so adding websites to a locked
    /// block, which is allowed, can't push out ones it already blocked.
    pub priority: Vec<String>,
    /// All blocked website rules enforced by browser policies (bare domains,
    /// URL path/wildcard rules, and bare domains with active path exceptions),
    /// with user-defined rules prioritized ahead of bulk filter lists and
    /// respecting lock order within the 1000-entry browser cap.
    pub browser_priority: Vec<String>,
    /// Active block metadata for non-bare (URL path/wildcard) rules in
    /// [`Self::browser_priority`] for the companion browser extension.
    pub browser_rule_meta: BTreeMap<String, BlockMeta>,
    /// Active URL path/wildcard exceptions in [`WebsiteMode::Block`] enforced
    /// via Chromium `URLAllowlist` and Firefox `WebsiteFilter.Exceptions`.
    /// Never includes exceptions that conflict with another active block's
    /// unconditional block or with an active hardcore block's `HARDCORE_LIST`.
    pub browser_exceptions: Vec<String>,
    /// Active website allowlist entries (one per enforcing block with
    /// [`WebsiteMode::Allow`]). Non-empty means website allowlist mode is
    /// active: a site is allowed only when *every* entry permits it and
    /// `domains` does not deny it.
    pub allow_domains: Vec<PlanAllowlist>,
    /// Effective allowed domains across `allow_domains` (excluding any domain
    /// denied by `domains`), ordered by lock priority for browser policies.
    pub allowed_priority: Vec<String>,
    pub apps: AppRules,
    /// Usage-limited block app rules to observe without terminating.
    pub meter_apps: MeterAppRules,
    /// Whether app usage metering should restrict to foreground window PIDs
    /// when supported by the desktop session.
    pub foreground_app_metering: bool,
    /// Usage-limited block website rules to observe via the transparent proxy.
    pub meter_websites: HashMap<String, WebRules>,
    /// Active `(pattern, block_name)` window-title rules to enforce.
    pub window_titles: Vec<(String, String)>,
    pub frozen: bool,
    /// Block encrypted DNS servers (only while websites are blocked).
    pub block_doh: bool,
    /// Send web traffic through the HTTPS filter (only while websites are blocked).
    pub https_filter: bool,
    /// Refuse traffic through VPN tunnels (a hardcore block is active).
    pub block_tunnels: bool,
    /// Keep administrator rights away until this time (0 = not now).
    pub hardcore_until: f64,
    /// Companion Chromium extension is actively heartbeating: keep DoH off in
    /// Chromium enterprise policies but defer `URLBlocklist` so the extension
    /// can render in-tab block pages and redirects.
    pub defer_chromium_url_filter: bool,
    /// Companion Firefox extension is actively heartbeating: keep DoH off in
    /// Firefox `policies.json` but defer `WebsiteFilter` so the extension can
    /// render in-tab block pages and redirects.
    pub defer_firefox_url_filter: bool,
}

impl Plan {
    /// Browser policy priority list, falling back to [`Self::priority`] when
    /// `browser_priority` is empty (such as in hand-constructed unit test plans).
    pub(crate) fn effective_browser_priority(&self) -> &[String] {
        if self.browser_priority.is_empty() {
            &self.priority
        } else {
            &self.browser_priority
        }
    }
}

pub struct Daemon {
    pub p: Persisted,
    pub boot_id: String,
    pub config_dirty: bool,
    pub runtime_dirty: bool,
    pub stats_dirty: bool,
    pub sessions_dirty: bool,
    /// Monotonic counter incremented each time a config snapshot is taken.
    pub(crate) config_save_seq: u64,
    /// Monotonic counter incremented each time a runtime snapshot is taken.
    pub(crate) runtime_save_seq: u64,
    /// Monotonic counter incremented each time a sessions snapshot is taken.
    pub(crate) sessions_save_seq: u64,
    /// Bounded session history persisted separately in `sessions.json`.
    pub sessions: Vec<SessionRecord>,
    next_session_seq: u64,
    challenges: HashMap<String, RandomChallenge>,
    /// Block id -> failed random-text unlock attempts in a row, and when the next attempt may come.
    random_backoff: HashMap<String, (u32, f64)>,
    /// Block id -> recent `UnlockChallenge` timestamps for rate-limiting.
    challenge_requests: HashMap<String, VecDeque<f64>>,
    /// Block ids with a password verification currently running outside the lock.
    verifying: HashSet<String>,
    events: VecDeque<Event>,
    next_seq: u64,
    was_enforcing: HashSet<String>,
    was_active: HashSet<String>,
    was_on_break: HashSet<String>,
    was_locked: HashSet<String>,
    was_frozen: bool,
    was_hardcore: bool,
    /// Already-emitted advance warnings keyed by `(block_id, kind, target_sec, lead_minutes)`.
    sent_warnings: HashSet<WarningKey>,
    /// Already-emitted low-quota usage warnings keyed by `(block_id, today_key, lead_minutes)`.
    sent_usage_warnings: HashSet<(String, String, u32)>,
    /// Usage-limited blocks with active app or website usage observed on the latest tick.
    active_metered_blocks: HashSet<String>,
    /// Block id -> rounded `cooldown_unlock_at` timestamp already announced via `cooldown_ready`.
    announced_cooldowns: HashMap<String, i64>,
    cached_plan: Option<Arc<Plan>>,
    plan_dirty: bool,
    #[allow(dead_code)]
    plan_generation: u64,
    /// The time zone of the last tick; schedules follow the system's.
    zone: Option<TimeZone>,
    /// Last synced wall-clock timestamp (shared by ticks and IPC requests).
    last_wall: Option<f64>,
    /// Last synced monotonic clock timestamp (shared by ticks and IPC requests).
    last_mono: Option<f64>,
    /// Monotonic timestamp when clock baselines were last marked dirty (or loaded from disk).
    last_baseline_mark_mono: Option<f64>,
    /// Monotonic timestamp of the last `tick_clock` call (used for focus stats).
    last_tick_mono: Option<f64>,
    /// Accumulated `(wall_dt - mono_dt)` skew not yet compensated.
    skew_acc: f64,
    /// Whether a clock jump was compensated since the last `tick_clock` call.
    clock_jumped_since_tick: bool,
    /// Reported by the enforcer after each tick.
    pub net: NetStatus,
    pub browser_policies: BrowserPolicyStatus,
    pub hardcore: HardcoreStatus,
    /// Startup state recovery notice, cleared by `Request::DismissStateRecovery`.
    pub state_recovery: Option<StateRecoveryStatus>,
    /// What this OS supports; requests for anything else are refused.
    pub caps: Capabilities,
    /// Monotonic version bumped whenever block configs or settings change.
    pub config_version: u64,
    /// Precomputed `(effective_website_count, effective_app_count)` per block id.
    block_counts: HashMap<String, (usize, usize)>,
    /// Precomputed 3-week merged schedules per block id.
    compiled_schedules: HashMap<String, CompiledSchedule>,
    /// Precomputed 3-week merged recurring freeze schedule.
    compiled_freeze_schedule: CompiledSchedule,
    /// Reusable scratch buffer holding each block's active window during a tick.
    tick_windows: Vec<Option<(f64, f64)>>,
    /// Live heartbeat and recent block-render tracker for the companion browser extension.
    extension: Mutex<extension::ExtensionTracker>,
}

#[derive(Debug)]
struct RequestError {
    code: ErrorCode,
    message: String,
}

impl RequestError {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<String> for RequestError {
    fn from(message: String) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }
}

impl From<&str> for RequestError {
    fn from(message: &str) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }
}

type R<T> = Result<T, RequestError>;

/// Outcome of the first phase of [`Request::Unlock`].
pub enum UnlockStep {
    /// Request finished (unlocked, refused, or non-password lock).
    Done(Response),
    /// Password verification must run outside the lock, then complete via
    /// `Daemon::finish_password_unlock_synced`.
    VerifyPassword { hash: String },
}

fn wrap<T: Serialize>(r: R<T>) -> Response {
    match r {
        Ok(v) => Response::ok(v),
        Err(e) => Response::refusal(e.code, e.message),
    }
}

impl Daemon {
    #[cfg(test)]
    pub fn new(p: Persisted, boot_id: String, caps: Capabilities) -> Self {
        Self::new_at_with_sessions(p, Vec::new(), boot_id, caps, deepwork_core::now())
    }

    pub fn new_with_sessions(
        p: Persisted,
        sessions: Vec<SessionRecord>,
        boot_id: String,
        caps: Capabilities,
    ) -> Self {
        Self::new_at_with_sessions(p, sessions, boot_id, caps, deepwork_core::now())
    }

    pub(crate) fn new_at(p: Persisted, boot_id: String, caps: Capabilities, now: f64) -> Self {
        Self::new_at_with_sessions(p, Vec::new(), boot_id, caps, now)
    }

    pub(crate) fn new_at_with_sessions(
        mut p: Persisted,
        sessions: Vec<SessionRecord>,
        boot_id: String,
        caps: Capabilities,
        now: f64,
    ) -> Self {
        p.format = STATE_FORMAT;
        let block_ids: HashSet<&str> = p.blocks.iter().map(|b| b.id.as_str()).collect();
        p.guesses.retain(|id, _| block_ids.contains(id.as_str()));
        let max_deadline = now + MAX_GUESS_WAIT;
        for (_, next) in p.guesses.values_mut() {
            if !next.is_finite() || *next < 0.0 {
                *next = 0.0;
            } else if *next > max_deadline {
                *next = max_deadline;
            }
        }
        let block_counts = p
            .blocks
            .iter()
            .map(|b| {
                (
                    b.id.clone(),
                    (
                        b.config.effective_websites_with(&p.custom_lists).len(),
                        b.config.effective_apps().len(),
                    ),
                )
            })
            .collect();
        let compiled_schedules = p
            .blocks
            .iter()
            .map(|b| (b.id.clone(), CompiledSchedule::new(&b.config.schedule)))
            .collect();
        let compiled_freeze_schedule = CompiledSchedule::new(&p.settings.freeze_schedule);
        let tick_windows = Vec::with_capacity(p.blocks.len());
        let same_boot = !boot_id.is_empty() && p.last_boot_id.as_deref() == Some(boot_id.as_str());
        let last_wall = p.last_wall.filter(|t| t.is_finite() && *t > 0.0);
        let last_mono = if same_boot && crate::STEADY_IS_BOOT_TIME {
            p.last_mono.filter(|t| t.is_finite() && *t >= 0.0)
        } else {
            None
        };
        let zone = p.last_zone.as_ref().map(PersistedZone::to_zone);
        let mut daemon = Self {
            p,
            boot_id,
            config_dirty: false,
            runtime_dirty: false,
            stats_dirty: false,
            sessions_dirty: false,
            config_save_seq: 0,
            runtime_save_seq: 0,
            sessions_save_seq: 0,
            sessions,
            next_session_seq: 0,
            challenges: HashMap::new(),
            random_backoff: HashMap::new(),
            challenge_requests: HashMap::new(),
            verifying: HashSet::new(),
            events: VecDeque::new(),
            next_seq: 1,
            was_enforcing: HashSet::new(),
            was_active: HashSet::new(),
            was_on_break: HashSet::new(),
            was_locked: HashSet::new(),
            was_frozen: false,
            was_hardcore: false,
            sent_warnings: HashSet::new(),
            sent_usage_warnings: HashSet::new(),
            active_metered_blocks: HashSet::new(),
            announced_cooldowns: HashMap::new(),
            cached_plan: None,
            plan_dirty: true,
            plan_generation: 0,
            zone,
            last_wall,
            last_mono,
            last_baseline_mark_mono: last_mono,
            last_tick_mono: None,
            skew_acc: 0.0,
            clock_jumped_since_tick: false,
            net: NetStatus::default(),
            browser_policies: BrowserPolicyStatus::default(),
            hardcore: HardcoreStatus::default(),
            state_recovery: None,
            caps,
            config_version: 1,
            block_counts,
            compiled_schedules,
            compiled_freeze_schedule,
            tick_windows,
            extension: Mutex::new(extension::ExtensionTracker::default()),
        };
        if daemon.sessions.iter().any(|s| s.end_ts.is_none()) {
            let recovery_ts = last_wall.unwrap_or(now);
            daemon.finalize_open_sessions(recovery_ts);
        }
        daemon.backfill_freeze_block_stats(now);
        daemon
    }

    fn bump_config_version(&mut self) {
        self.config_version = self.config_version.wrapping_add(1).max(1);
    }

    fn block_counts_for(&self, b: &Block) -> (usize, usize) {
        self.block_counts.get(&b.id).copied().unwrap_or_else(|| {
            (
                b.config.effective_websites_with(&self.p.custom_lists).len(),
                b.config.effective_apps().len(),
            )
        })
    }

    pub(super) fn effective_zone(&self) -> TimeZone {
        self.zone.clone().unwrap_or_else(current_zone)
    }

    pub(super) fn block_window_at(&self, b: &Block, now: f64, mow: f64) -> Option<(f64, f64)> {
        if let Some(compiled) = self.compiled_schedules.get(&b.id) {
            b.window_at(now, compiled, mow)
        } else {
            b.window(now)
        }
    }

    pub(super) fn block_in_undo_grace_at(
        &self,
        b: &Block,
        now: f64,
        mow: f64,
        zone: &TimeZone,
    ) -> bool {
        if let Some(compiled) = self.compiled_schedules.get(&b.id) {
            b.in_undo_grace_at(now, compiled, mow, zone)
        } else {
            b.in_undo_grace_in(now, zone)
        }
    }

    pub(super) fn block_non_manual_window_active_at(
        &self,
        b: &Block,
        now: f64,
        mow: f64,
        zone: &TimeZone,
    ) -> bool {
        match self.compiled_schedules.get(&b.id) {
            Some(compiled) => b.non_manual_window_active_at(now, compiled, mow, zone),
            None => b.non_manual_window_active_in(now, zone),
        }
    }

    pub(super) fn block_effective_pomodoro_at(
        &self,
        b: &Block,
        now: f64,
        mow: f64,
        zone: &TimeZone,
    ) -> PomodoroOverride {
        b.effective_pomodoro_for_window(
            now,
            self.block_non_manual_window_active_at(b, now, mow, zone),
        )
    }

    pub(super) fn next_sched_start_for(
        &self,
        b: &Block,
        now: f64,
        mow: f64,
        zone: &TimeZone,
    ) -> Option<f64> {
        match self.compiled_schedules.get(&b.id) {
            Some(compiled) => b.next_sched_start_at(now, compiled, mow, zone),
            None => b.next_sched_start_in(now, zone),
        }
    }

    fn in_sched_window_for(&self, b: &Block, now: f64, mow: f64, zone: &TimeZone) -> bool {
        match self.compiled_schedules.get(&b.id) {
            Some(compiled) => b.sched_window_at(now, compiled, mow),
            None => b.sched_window_in(now, zone),
        }
        .is_some()
    }

    /// If `b` uses a non-`None` lock, is not yet in a scheduled or one-off
    /// window (nor actively locked outside undo grace), and its next scheduled
    /// or one-off window starts within the commitment horizon without an active
    /// settings unlock grant, returns `Some(next_start)`.
    pub(super) fn commitment_locked_at(
        &self,
        b: &Block,
        now: f64,
        mow: f64,
        zone: &TimeZone,
        in_window: bool,
        in_undo_grace: bool,
    ) -> Option<f64> {
        if b.config.lock == LockKind::None
            || b.rt.settings_unlocked_until > now
            || (in_window && !in_undo_grace)
            || self.in_sched_window_for(b, now, mow, zone)
            || b.one_off_window(now).is_some()
        {
            return None;
        }
        let next_start = self.next_sched_start_for(b, now, mow, zone)?;
        let remaining = next_start - now;
        let horizon = self.p.settings.commitment_horizon_seconds();
        (remaining > 0.0 && remaining <= horizon).then_some(next_start)
    }

    pub(super) fn commitment_locked(&self, b: &Block, now: f64) -> Option<f64> {
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let in_window = self.block_window_at(b, now, mow).is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
        self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
    }

    pub(super) fn block_settings_locked_at(
        &self,
        b: &Block,
        now: f64,
        mow: f64,
        zone: &TimeZone,
        in_window: bool,
        in_undo_grace: bool,
    ) -> bool {
        b.settings_locked_for_window(now, &self.boot_id, in_window, in_undo_grace)
            || self
                .commitment_locked_at(b, now, mow, zone, in_window, in_undo_grace)
                .is_some()
    }

    pub(super) fn block_locked_for(&self, b: &Block, scope: UnlockScope, now: f64) -> bool {
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let in_window = self.block_window_at(b, now, mow).is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
        match scope {
            UnlockScope::Session => {
                b.session_locked_for_window(now, &self.boot_id, in_window, in_undo_grace)
            }
            UnlockScope::Settings => {
                self.block_settings_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            }
        }
    }

    pub(super) fn block_locked(&self, b: &Block, now: f64) -> bool {
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let in_window = self.block_window_at(b, now, mow).is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
        b.session_locked_for_window(now, &self.boot_id, in_window, in_undo_grace)
            || self.block_settings_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
    }
    fn block_blocks_nothing(&self, b: &Block) -> bool {
        if b.config.allowed_websites().is_some()
            || b.config.allowed_apps().is_some()
            || !b.config.window_titles.is_empty()
        {
            return false;
        }
        match self.block_counts.get(&b.id) {
            Some(&(websites, apps)) => websites == 0 && apps == 0,
            None => b.config.blocks_nothing_with(&self.p.custom_lists),
        }
    }

    pub fn push_event(&mut self, now: f64, kind: &str, title: String, body: String) {
        self.push_block_event(now, kind, title, body, None, None);
    }

    pub(super) fn push_block_event(
        &mut self,
        now: f64,
        kind: &str,
        title: String,
        body: String,
        block_id: Option<String>,
        block_name: Option<String>,
    ) {
        self.events.push_back(Event {
            seq: self.next_seq,
            ts: now,
            kind: kind.into(),
            title,
            body,
            block_id,
            block_name,
        });
        self.next_seq += 1;
        while self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
    }

    fn day(&mut self, now: f64) -> &mut DayStats {
        self.p.stats.entry(today_key(now)).or_default()
    }

    fn block_mut(&mut self, id: &str) -> R<&mut Block> {
        self.p
            .blocks
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))
    }

    pub(super) fn scheduled_freeze_window_at(&self, now: f64, mow: f64) -> Option<(f64, f64)> {
        if !self.caps.freeze
            || !self.p.settings.freeze_schedule_enabled
            || self.compiled_freeze_schedule.is_empty()
            || now < self.p.freeze_skip_until
        {
            return None;
        }
        self.compiled_freeze_schedule.window_at_mow(now, mow)
    }

    pub(super) fn effective_frozen_until_at(&self, now: f64, mow: f64) -> f64 {
        let manual = if self.p.frozen_until > now {
            self.p.frozen_until
        } else {
            0.0
        };
        let scheduled = self
            .scheduled_freeze_window_at(now, mow)
            .map_or(0.0, |(_, end)| end);
        manual.max(scheduled)
    }

    pub(super) fn effective_frozen_until(&self, now: f64) -> f64 {
        let manual = if self.p.frozen_until > now {
            self.p.frozen_until
        } else {
            0.0
        };
        if !self.caps.freeze
            || !self.p.settings.freeze_schedule_enabled
            || self.compiled_freeze_schedule.is_empty()
            || now < self.p.freeze_skip_until
        {
            return manual;
        }
        let mow = minute_of_week_in(now, &current_zone());
        let scheduled = self
            .compiled_freeze_schedule
            .window_at_mow(now, mow)
            .map_or(0.0, |(_, end)| end);
        manual.max(scheduled)
    }

    pub(super) fn is_frozen(&self, now: f64) -> bool {
        self.effective_frozen_until(now) > now
    }

    pub(super) fn next_scheduled_freeze_window(
        &self,
        now: f64,
        zone: &TimeZone,
        mow: f64,
    ) -> Option<(f64, f64)> {
        if !self.caps.freeze
            || !self.p.settings.freeze_schedule_enabled
            || self.compiled_freeze_schedule.is_empty()
        {
            return None;
        }
        if self.p.freeze_skip_until > now {
            self.compiled_freeze_schedule
                .next_window_from_in(self.p.freeze_skip_until, true, zone)
        } else {
            self.compiled_freeze_schedule
                .next_window_at_mow(now, mow, false)
        }
    }

    fn check_not_frozen(&self, now: f64) -> R<()> {
        if self.is_frozen(now) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "Blocks can't be changed during a freeze",
            ));
        }
        Ok(())
    }
}

fn minutes_text(minutes: u32) -> String {
    if minutes == 1 {
        "1 minute".into()
    } else {
        format!("{minutes} minutes")
    }
}

/// "5 seconds", "1 minute", "5 minutes".
fn seconds_text(secs: f64) -> String {
    let secs = secs.ceil().max(1.0) as u64;
    match secs {
        1 => "1 second".into(),
        2..60 => format!("{secs} seconds"),
        _ => match secs.div_ceil(60) {
            1 => "1 minute".into(),
            m => format!("{m} minutes"),
        },
    }
}

fn join_human(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [a] => a.to_string(),
        [rest @ .., last] => format!("{} or {}", rest.join(", "), last),
    }
}

#[cfg(test)]
mod tests;

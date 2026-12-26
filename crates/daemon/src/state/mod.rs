//! Daemon state machine: request handling and per-tick bookkeeping.
//!
//! No I/O happens here; `tick` returns a [`Plan`] that the enforcer applies.

mod blocks;
mod breaks;
mod clock;
mod coach;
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
mod sync;
mod tick;
mod warnings;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use deepwork_core::model::{
    Block, CustomList, LockKind, MAX_FREEZE_MINUTES, MAX_SESSION_MINUTES, Settings, TimeZone,
    UnlockScope, ValidationError, Window, fixed_zone, next_schedule_window, pin_zone, random_text,
    schedule_window, today_key, utc_offset,
};
use deepwork_core::protocol::{
    BlockDayStats, BrowserPolicyStatus, Capabilities, DayStats, ErrorCode, Event,
    ExtensionAllowlist, HardcoreStatus, NetStatus, Response, SessionRecord, StateRecoveryStatus,
    Stats,
};
use serde::{Deserialize, Serialize};

use crate::browser::Rules;
use crate::procs::{AppRules, MeterAppRules};
use crate::webfilter::{BlockMeta, WebRules};

pub(crate) use requests::{encode_ok_wire, take_non_empty_password, wire};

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
    /// Tells this state from one that starts over with nothing. Empty until something
    /// asks for it to sync.
    pub store_id: String,
    pub blocks: Vec<Block>,
    pub custom_lists: Vec<CustomList>,
    pub frozen_until: f64,
    /// End of a skipped upcoming scheduled freeze window (`0.0` = none).
    pub freeze_skip_until: f64,
    /// Pending pre-freeze exit cooldown deadline (`0.0` = none).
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
    pub lock_order: Arc<BTreeMap<String, u64>>,
    pub next_lock_order: u64,
    /// Last synced wall-clock timestamp (Unix seconds) for cross-restart skew detection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_wall: Option<f64>,
    /// Last synced boot-time monotonic seconds for same-boot cross-restart skew detection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_mono: Option<f64>,
    /// Boot id when `last_wall` / `last_mono` were recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_boot_id: Option<String>,
    /// Last observed system time zone for cross-restart zone-change detection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_zone: Option<PersistedZone>,
    /// Block id -> wrong passwords in a row, and when the next guess may come.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub guesses: BTreeMap<String, (u32, f64)>,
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
    /// Active extension-only URL patterns (regex `/pattern/` and host-keyword
    /// wildcards such as `*gambling*`). Never written to `/etc/hosts`, SNI
    /// `WebRules`, Chromium `URLBlocklist`, or Firefox `WebsiteFilter`.
    pub extension_url_patterns: Vec<String>,
    /// Active extension-only URL pattern exceptions.
    pub extension_url_pattern_exceptions: Vec<String>,
    /// Active block metadata for [`Self::extension_url_patterns`].
    pub extension_pattern_meta: BTreeMap<String, BlockMeta>,
    /// Active website allowlist entries (one per enforcing block with
    /// [`WebsiteMode::Allow`]). Non-empty means website allowlist mode is
    /// active: a site is allowed only when *every* entry permits it and
    /// `domains` does not deny it.
    pub allow_domains: Vec<ExtensionAllowlist>,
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

    /// The rules for the browsers' own policies.
    pub(crate) fn browser_rules(&self) -> Rules<'_> {
        let allow = !self.allow_domains.is_empty();
        Rules {
            blocked: self.effective_browser_priority(),
            allowed: allow.then_some(&self.allowed_priority),
            exceptions: &self.browser_exceptions,
        }
    }
}

#[derive(Default)]
pub struct Daemon {
    pub p: Persisted,
    pub boot_id: String,
    pub config_dirty: bool,
    pub runtime_dirty: bool,
    pub stats_dirty: bool,
    pub sessions_dirty: bool,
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
    /// Another one each time the service starts, as `config_version` starts over.
    run_id: String,
    /// Monotonic version bumped whenever block configs or settings change.
    pub config_version: u64,
    /// Precomputed `(effective_website_count, effective_app_count)` per block id.
    block_counts: HashMap<String, (usize, usize)>,
    /// Live heartbeat and recent block-render tracker for the companion browser extension.
    extension: Mutex<extension::ExtensionTracker>,
    /// Local Adaptive Focus Coach runtime and SQLite store (`coach.db`).
    coach: Mutex<Option<crate::coach::CoachRuntime>>,
    /// Desktop PIDs queued to be minimized by the enforcement loop after Stage 2 "Park & minimize".
    pending_minimize_pids: Vec<u32>,
}

/// Why a request is refused.
#[derive(Debug)]
struct RequestError {
    code: ErrorCode,
    message: String,
}

impl From<String> for RequestError {
    fn from(message: String) -> Self {
        let code = ErrorCode::InvalidInput;
        Self { code, message }
    }
}

impl From<&str> for RequestError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl From<ValidationError> for RequestError {
    fn from(error: ValidationError) -> Self {
        error.0.into()
    }
}

type R<T> = Result<T, RequestError>;

fn refuse<T>(code: ErrorCode, message: impl Into<String>) -> R<T> {
    Err(RequestError {
        code,
        message: message.into(),
    })
}

/// Outcome of the first phase of [`Request::Unlock`].
///
/// [`Request::Unlock`]: deepwork_core::protocol::Request::Unlock
pub enum UnlockStep {
    /// Request finished (unlocked, refused, or non-password lock).
    Done(Response),
    /// Password verification must run outside the lock, then complete via
    /// `Daemon::finish_password_unlock`.
    VerifyPassword { hash: String },
}

fn wrap<T: Serialize>(r: R<T>) -> Response {
    match r {
        Ok(v) => Response::ok(v),
        Err(e) => Response::refusal(e.code, e.message),
    }
}

/// When a locked block that isn't on starts, if that is within the horizon in
/// which its lock already protects its settings (unless they were unlocked).
fn commitment(b: &Block, horizon: f64, now: f64) -> Option<f64> {
    let is_on = b.in_window(now) && !b.in_undo_grace(now);
    if b.config.lock == LockKind::None || b.rt.settings_unlocked_until > now || is_on {
        return None;
    }
    b.next_sched_start(now)
        .filter(|start| start - now <= horizon)
}

/// Whether a block without a lock is on, or some of its usage limit is used:
/// weakening it takes a wait.
fn unlocked_active(b: &Block, now: f64) -> bool {
    b.config.lock == LockKind::None && (b.in_window(now) || b.usage_metering_protected(now))
}

/// A time that is still to come, or 0.
fn upcoming(until: f64, now: f64) -> f64 {
    if until > now { until } else { 0.0 }
}

impl Daemon {
    #[cfg(test)]
    pub fn new(p: Persisted, boot_id: String, caps: Capabilities) -> Self {
        Self::new_at(p, boot_id, caps, deepwork_core::now())
    }

    pub(crate) fn new_at(p: Persisted, boot_id: String, caps: Capabilities, now: f64) -> Self {
        Self::with_sessions(p, Vec::new(), boot_id, caps, now)
    }

    pub(crate) fn with_sessions(
        mut p: Persisted,
        sessions: Vec<SessionRecord>,
        boot_id: String,
        caps: Capabilities,
        now: f64,
    ) -> Self {
        p.format = STATE_FORMAT;
        let blocks = &p.blocks;
        p.guesses.retain(|id, _| blocks.iter().any(|b| b.id == *id));
        for (_, next) in p.guesses.values_mut() {
            *next = if next.is_finite() {
                next.clamp(0.0, now + MAX_GUESS_WAIT)
            } else {
                0.0
            };
        }
        let same_boot = !boot_id.is_empty() && p.last_boot_id.as_deref() == Some(&boot_id);
        let last_wall = p.last_wall.filter(|t| t.is_finite() && *t > 0.0);
        let last_mono = p
            .last_mono
            .filter(|t| same_boot && crate::STEADY_IS_BOOT_TIME && t.is_finite() && *t >= 0.0);
        let mut daemon = Self {
            zone: p.last_zone.as_ref().map(PersistedZone::to_zone),
            p,
            boot_id,
            sessions,
            next_seq: 1,
            plan_dirty: true,
            last_wall,
            last_mono,
            last_baseline_mark_mono: last_mono,
            caps,
            run_id: random_text(8),
            config_version: 1,
            ..Self::default()
        };
        daemon.recount(|_| true);
        daemon.finalize_open_sessions(last_wall.unwrap_or(now));
        daemon.backfill_freeze_block_stats(now);
        daemon
    }

    /// Makes schedules in this thread go by the time zone of the last tick.
    fn pin(&self) {
        if let Some(zone) = &self.zone {
            pin_zone(zone.clone());
        }
    }

    /// Blocks or settings changed.
    fn config_changed(&mut self) {
        self.config_version = self.config_version.wrapping_add(1).max(1);
        self.config_dirty = true;
        self.plan_dirty = true;
    }

    /// What blocks are doing changed.
    fn runtime_changed(&mut self) {
        self.runtime_dirty = true;
        self.plan_dirty = true;
    }

    /// Counts what some of the blocks cover after a change.
    fn recount(&mut self, which: impl Fn(&Block) -> bool) {
        let lists = &self.p.custom_lists;
        for b in self.p.blocks.iter().filter(|b| which(b)) {
            self.block_counts
                .insert(b.id.clone(), b.config.counts(lists));
        }
    }

    fn commitment(&self, b: &Block, now: f64) -> Option<f64> {
        commitment(b, self.p.settings.commitment_horizon_seconds(), now)
    }

    fn settings_locked(&self, b: &Block, now: f64) -> bool {
        b.settings_locked(now, &self.boot_id) || self.commitment(b, now).is_some()
    }

    fn block_locked_for(&self, b: &Block, scope: UnlockScope, now: f64) -> bool {
        match scope {
            UnlockScope::Session => b.session_locked(now, &self.boot_id),
            UnlockScope::Settings => self.settings_locked(b, now),
        }
    }

    fn block_locked(&self, b: &Block, now: f64) -> bool {
        b.session_locked(now, &self.boot_id) || self.settings_locked(b, now)
    }

    fn blocks_nothing(&self, b: &Block) -> bool {
        let counts = self.block_counts.get(&b.id);
        counts.is_none_or(|c| *c == (0, 0)) && b.config.blocks_nothing_with(&self.p.custom_lists)
    }

    pub fn push_event(
        &mut self,
        now: f64,
        kind: &str,
        title: impl Into<String>,
        body: impl Into<String>,
    ) {
        self.push_block_event(now, kind, title, body, None);
    }

    /// The same about a block, given by its ID and name.
    fn push_block_event(
        &mut self,
        now: f64,
        kind: &str,
        title: impl Into<String>,
        body: impl Into<String>,
        block: Option<(&str, &str)>,
    ) {
        self.events.push_back(Event {
            seq: self.next_seq,
            ts: now,
            kind: kind.into(),
            title: title.into(),
            body: body.into(),
            block_id: block.map(|b| b.0.into()),
            block_name: block.map(|b| b.1.into()),
        });
        self.next_seq += 1;
        while self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
    }

    fn day(&mut self, now: f64) -> &mut DayStats {
        self.p.stats.entry(today_key(now)).or_default()
    }

    /// The part of today's numbers that is about one block.
    fn block_day(&mut self, id: &str, now: f64) -> &mut BlockDayStats {
        self.day(now).blocks.entry(id.into()).or_default()
    }

    fn find_block(&self, id: &str) -> R<&Block> {
        let found = self.p.blocks.iter().find(|b| b.id == id);
        found.map_or_else(|| refuse(ErrorCode::NotFound, "No such block"), Ok)
    }

    fn block_mut(&mut self, id: &str) -> R<&mut Block> {
        let found = self.p.blocks.iter_mut().find(|b| b.id == id);
        found.map_or_else(|| refuse(ErrorCode::NotFound, "No such block"), Ok)
    }

    /// The weekly schedule for freezes, if it's on (and possible).
    fn freeze_schedule(&self) -> Option<&[[u32; 2]]> {
        let settings = &self.p.settings;
        let on = self.caps.freeze && settings.freeze_schedule_enabled;
        Some(&settings.freeze_schedule[..]).filter(|schedule| on && !schedule.is_empty())
    }

    /// The scheduled freeze that `now` is in.
    fn scheduled_freeze(&self, now: f64) -> Option<Window> {
        let skipped = now < self.p.freeze_skip_until;
        schedule_window(self.freeze_schedule().filter(|_| !skipped)?, now)
    }

    /// The first scheduled freeze that starts after `now` and isn't skipped.
    fn next_scheduled_freeze(&self, now: f64) -> Option<Window> {
        let skip = self.p.freeze_skip_until;
        next_schedule_window(self.freeze_schedule()?, now.max(skip), skip > now)
    }

    fn effective_frozen_until(&self, now: f64) -> f64 {
        let scheduled = self.scheduled_freeze(now).map_or(0.0, |w| w.1);
        upcoming(self.p.frozen_until, now).max(scheduled)
    }

    fn is_frozen(&self, now: f64) -> bool {
        self.effective_frozen_until(now) > now
    }

    fn check_not_frozen(&self, now: f64) -> R<()> {
        if self.is_frozen(now) {
            return refuse(ErrorCode::Locked, "Blocks can't be changed during a freeze");
        }
        Ok(())
    }
}

fn minutes_text(minutes: u32) -> String {
    match minutes {
        1 => "1 minute".into(),
        _ => format!("{minutes} minutes"),
    }
}

/// "5 seconds", "1 minute", "5 minutes".
fn seconds_text(secs: f64) -> String {
    match secs.ceil().max(1.0) as u32 {
        1 => "1 second".into(),
        secs @ 2..60 => format!("{secs} seconds"),
        secs => minutes_text(secs.div_ceil(60)),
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

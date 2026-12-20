//! Daemon state machine: request handling and per-tick bookkeeping.
//!
//! No I/O happens here; `tick` returns a [`Plan`] that the enforcer applies.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use deepwork_core::model::{
    AppMode, Block, BlockConfig, COOLDOWN_CLAIM_WINDOW, CompiledSchedule, DAY, EXIT_COOLDOWN_GRACE,
    EXIT_COOLDOWN_SECONDS, ExitCooldownAction, HARDCORE_BREAK, HARDCORE_LIST, LockKind,
    MAX_HARDCORE_SECONDS, MAX_WARNING_MINUTES, STRICT_UNDO_GRACE, Settings, TimeZone, UnlockScope,
    WEEK_MINUTES, WebsiteMode, current_zone, domain_matches_set, fixed_zone, hash_password,
    minute_of_week, minute_of_week_in, pin_zone, random_text, schedule_minutes, settings_weakening,
    system_zone, today_key, today_key_in, utc_offset, validate_config_at, validate_settings,
    verify_password, weakening_reasons, zones_differ,
};
#[cfg(test)]
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::protocol::{
    Capabilities, DayStats, EXPORT_FORMAT_VERSION, ErrorCode, Event, ExportBlock, ExportBundle,
    HardcoreStatus, ImportMode, ImportReport, MAX_IPC_FRAME, NetStatus, Request, Response, Stats,
};
use deepwork_core::{format_duration, format_time};
use serde::{Deserialize, Serialize};

use crate::procs::AppRules;
use crate::webfilter::{BlockMeta, SiteBlockEvent};

const MAX_SESSION_MINUTES: u32 = 60 * 24 * 30;
const MAX_FREEZE_MINUTES: u32 = 60 * 12;
const MAX_EVENTS: usize = 200;
/// More blocks than anyone needs; keeps the state file bounded.
const MAX_BLOCKS: usize = 500;
/// Upper limit on websites across all blocks combined; keeps the state file
/// and generated `/etc/hosts` bounded.
pub(crate) const MAX_TOTAL_WEBSITES: usize = 50_000;
/// Maximum distinct blocked domains recorded per day in `DayStats.websites`.
pub(crate) const MAX_STATS_WEBSITES_PER_DAY: usize = 100;
/// How long a session unlock lasts before re-locking automatically.
const SESSION_UNLOCK_GRACE: f64 = 5.0 * 60.0;
/// How long a settings unlock lasts before re-locking automatically.
const UNLOCK_GRACE: f64 = 15.0 * 60.0;
/// Wrong passwords for a block in a row before the service makes everyone
/// wait between guesses, from [`FIRST_GUESS_WAIT`] doubling up to
/// [`MAX_GUESS_WAIT`] seconds. That leaves typos alone, but keeps someone
/// who may use DeepWork from trying passwords until one fits.
const FREE_GUESSES: u32 = 5;
const FIRST_GUESS_WAIT: f64 = 5.0;
const MAX_GUESS_WAIT: f64 = 300.0;
/// Cumulative or single-step wall-vs-monotonic skew (seconds) that triggers
/// timer compensation.
const CLOCK_SKEW_THRESHOLD: f64 = 3.0;
/// Maximum normal NTP slew rate (500 ppm) tolerated without accumulating skew.
const NTP_SLEW_RATE: f64 = 0.0005;
/// Upper bound (seconds) on per-step drift tolerance so long sleeps cannot hide
/// a deliberate multi-second clock jump.
const MAX_STEP_DRIFT_TOLERANCE: f64 = 1.5;

fn accumulate_skew(skew_acc: f64, wall_dt: f64, mono_dt: f64) -> f64 {
    let mono_dt = mono_dt.max(0.0);
    let step_skew = wall_dt - mono_dt;
    let tol = (mono_dt * NTP_SLEW_RATE).min(MAX_STEP_DRIFT_TOLERANCE);
    if step_skew.abs() <= tol {
        let bleed = tol.max(0.001);
        if skew_acc.abs() <= bleed {
            0.0
        } else {
            skew_acc - skew_acc.signum() * bleed
        }
    } else {
        skew_acc + step_skew
    }
}

/// Minimum human typing speed assumed for random-text unlocks (110 ms/char)
/// with a short floor so instant pastes or scripts are always rejected.
const RANDOM_SECONDS_PER_CHAR: f64 = 0.11;
const RANDOM_MIN_TYPING_FLOOR: f64 = 1.5;
/// Random-text unlock challenges expire after 15 minutes.
const RANDOM_CHALLENGE_TTL: f64 = 15.0 * 60.0;
/// Failed (wrong or too-fast) random-text attempts before exponential backoff starts.
const RANDOM_FREE_ATTEMPTS: u32 = 3;
/// Rate limit for repeated `UnlockChallenge` requests on the same block.
const CHALLENGE_RATE_WINDOW: f64 = 60.0;
const MAX_CHALLENGE_REQUESTS: usize = 5;
const CHALLENGE_MIN_INTERVAL: f64 = 5.0;

pub(crate) fn min_typing_seconds(char_count: usize) -> f64 {
    (char_count as f64 * RANDOM_SECONDS_PER_CHAR).max(RANDOM_MIN_TYPING_FLOOR)
}

#[derive(Debug, Clone)]
struct RandomChallenge {
    scope: UnlockScope,
    text: String,
    issued_at: f64,
    expires_at: f64,
    attempts: u32,
    /// `true` once returned to a client via `UnlockChallenge`.
    delivered: bool,
}

/// Minimum allowance debited per break (prevents 1-second peeks from
/// stretching a small allowance indefinitely).
const MIN_BREAK_CHARGE: f64 = 60.0;
/// Cooldown between consecutive breaks on Strict and Hardcore blocks.
const LOCKED_BREAK_COOLDOWN: f64 = 5.0 * 60.0;

fn has_break_cooldown(lock: LockKind) -> bool {
    matches!(lock, LockKind::Strict | LockKind::Hardcore)
}

fn effective_break_cooldown_until(b: &Block, now: f64) -> f64 {
    let mut until = b.rt.break_cooldown_until;
    if b.rt.pause_until != 0.0 && b.rt.pause_until <= now && has_break_cooldown(b.config.lock) {
        until = until.max(b.rt.pause_until + LOCKED_BREAK_COOLDOWN);
    }
    if until > now { until } else { 0.0 }
}

fn check_protection(cfg: &BlockConfig, now: f64) -> R<()> {
    if cfg.protect_until > now && cfg.lock == LockKind::None {
        return Err("Choose a lock type to protect the settings until a date".into());
    }
    Ok(())
}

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
    pub frozen_until: f64,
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

/// What the enforcer should do right now.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Plan {
    pub domains: BTreeSet<String>,
    /// Active block metadata per blocked domain (matched block name, unblock
    /// timestamp, and whether a break is currently available).
    pub domain_meta: BTreeMap<String, BlockMeta>,
    /// `domains`, most important first: websites of locked blocks in the
    /// order they were locked, then the rest. Where only some fit (subdomains
    /// in the hosts file, browser 1000-entry blocklists) the first ones
    /// win, so adding websites to a locked block, which is allowed, can't
    /// push out ones it already blocked.
    pub priority: Vec<String>,
    /// Active website allowlist sets (one per enforcing block with
    /// [`WebsiteMode::Allow`]). Non-empty means website allowlist mode is
    /// active: a site is allowed only when *every* set permits it and
    /// `domains` does not deny it.
    pub allow_domains: Vec<BTreeSet<String>>,
    /// Effective allowed domains across `allow_domains` (excluding any domain
    /// denied by `domains`), ordered by lock priority for browser policies.
    pub allowed_priority: Vec<String>,
    pub apps: AppRules,
    pub frozen: bool,
    /// Block encrypted DNS servers (only while websites are blocked).
    pub block_doh: bool,
    /// Send web traffic through the HTTPS filter (only while websites are blocked).
    pub https_filter: bool,
    /// Refuse traffic through VPN tunnels (a hardcore block is active).
    pub block_tunnels: bool,
    /// Keep administrator rights away until this time (0 = not now).
    pub hardcore_until: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum WarningKind {
    Schedule,
    BreakEnd,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WarningKey {
    block_id: String,
    kind: WarningKind,
    target_sec: i64,
    lead_minutes: u32,
}

pub struct Daemon {
    pub p: Persisted,
    pub boot_id: String,
    pub config_dirty: bool,
    pub runtime_dirty: bool,
    pub stats_dirty: bool,
    /// Monotonic counter incremented each time a config snapshot is taken.
    pub(crate) config_save_seq: u64,
    /// Monotonic counter incremented each time a runtime snapshot is taken.
    pub(crate) runtime_save_seq: u64,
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
    /// Monotonic timestamp of the last `tick_clock` call (used for focus stats).
    last_tick_mono: Option<f64>,
    /// Accumulated `(wall_dt - mono_dt)` skew not yet compensated.
    skew_acc: f64,
    /// Whether a clock jump was compensated since the last `tick_clock` call.
    clock_jumped_since_tick: bool,
    /// Reported by the enforcer after each tick.
    pub net: NetStatus,
    pub hardcore: HardcoreStatus,
    /// What this OS supports; requests for anything else are refused.
    pub caps: Capabilities,
    /// Monotonic version bumped whenever block configs or settings change.
    pub config_version: u64,
    /// Precomputed `(effective_website_count, effective_app_count)` per block id.
    block_counts: HashMap<String, (usize, usize)>,
    /// Precomputed 3-week merged schedules per block id.
    compiled_schedules: HashMap<String, CompiledSchedule>,
    /// Reusable scratch buffer holding each block's active window during a tick.
    tick_windows: Vec<Option<(f64, f64)>>,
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
    /// [`Daemon::finish_password_unlock`].
    VerifyPassword { hash: String },
}

fn wrap<T: Serialize>(r: R<T>) -> Response {
    match r {
        Ok(v) => Response::ok(v),
        Err(e) => Response::refusal(e.code, e.message),
    }
}

impl Daemon {
    pub fn new(p: Persisted, boot_id: String, caps: Capabilities) -> Self {
        Self::new_at(p, boot_id, caps, deepwork_core::now())
    }

    pub(crate) fn new_at(mut p: Persisted, boot_id: String, caps: Capabilities, now: f64) -> Self {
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
                        b.config.effective_websites().len(),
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
        let tick_windows = Vec::with_capacity(p.blocks.len());
        let same_boot = !boot_id.is_empty() && p.last_boot_id.as_deref() == Some(boot_id.as_str());
        let last_wall = p.last_wall.filter(|t| t.is_finite() && *t > 0.0);
        let last_mono = if same_boot && crate::STEADY_IS_BOOT_TIME {
            p.last_mono.filter(|t| t.is_finite() && *t >= 0.0)
        } else {
            None
        };
        let zone = p.last_zone.as_ref().map(PersistedZone::to_zone);
        Self {
            p,
            boot_id,
            config_dirty: false,
            runtime_dirty: false,
            stats_dirty: false,
            config_save_seq: 0,
            runtime_save_seq: 0,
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
            cached_plan: None,
            plan_dirty: true,
            plan_generation: 0,
            zone,
            last_wall,
            last_mono,
            last_tick_mono: None,
            skew_acc: 0.0,
            clock_jumped_since_tick: false,
            net: NetStatus::default(),
            hardcore: HardcoreStatus::default(),
            caps,
            config_version: 1,
            block_counts,
            compiled_schedules,
            tick_windows,
        }
    }

    fn bump_config_version(&mut self) {
        self.config_version = self.config_version.wrapping_add(1).max(1);
    }

    fn block_counts_for(&self, b: &Block) -> (usize, usize) {
        self.block_counts.get(&b.id).copied().unwrap_or_else(|| {
            (
                b.config.effective_websites().len(),
                b.config.effective_apps().len(),
            )
        })
    }

    fn block_window_at(&self, b: &Block, now: f64, mow: f64) -> Option<(f64, f64)> {
        if let Some(compiled) = self.compiled_schedules.get(&b.id) {
            b.window_at(now, compiled, mow)
        } else {
            b.window(now)
        }
    }

    fn block_blocks_nothing(&self, b: &Block) -> bool {
        if b.config.allowed_websites().is_some() || b.config.allowed_apps().is_some() {
            return false;
        }
        match self.block_counts.get(&b.id) {
            Some(&(websites, apps)) => websites == 0 && apps == 0,
            None => b.config.blocks_nothing(),
        }
    }

    pub fn push_event(&mut self, now: f64, kind: &str, title: String, body: String) {
        self.events.push_back(Event {
            seq: self.next_seq,
            ts: now,
            kind: kind.into(),
            title,
            body,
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

    // ------------------------------------------------------------------ tick

    /// Whether [`Self::sync_clock_and_zone`] would need to mutate clock state
    /// (initialize baselines, handle a counter reset/backward jump, or apply
    /// cumulative skew compensation).
    pub fn needs_clock_sync(&self, wall: f64, mono: f64) -> bool {
        match (self.last_wall, self.last_mono) {
            (Some(prev_wall), Some(prev_mono)) if mono >= prev_mono => {
                let next_skew = accumulate_skew(self.skew_acc, wall - prev_wall, mono - prev_mono);
                next_skew.abs() >= CLOCK_SKEW_THRESHOLD
            }
            _ => true,
        }
    }

    /// Synchronize wall/monotonic clock baselines and system time zone.
    /// Shared by startup reconciliation, the tick loop, and IPC requests.
    pub fn sync_clock_and_zone(&mut self, wall: f64, mono: f64, zone: TimeZone) {
        let prev_zone = self.zone.clone().unwrap_or_else(|| zone.clone());
        let jumped = match (self.last_wall, self.last_mono) {
            (Some(prev_wall), Some(prev_mono)) if mono >= prev_mono => {
                pin_zone(prev_zone);
                self.adjust_for_clock_jump(wall, wall - prev_wall, mono - prev_mono)
            }
            (Some(prev_wall), _) => {
                // Cross-restart without a usable monotonic delta (different boot,
                // counter reset, or platform without a boot-time counter). A
                // backward wall-clock jump is still unambiguously clock tampering.
                if wall < prev_wall - CLOCK_SKEW_THRESHOLD {
                    pin_zone(prev_zone);
                    self.skew_acc = 0.0;
                    self.adjust_for_clock_jump(wall, wall - prev_wall, 0.0)
                } else {
                    false
                }
            }
            (None, _) => false,
        };
        if jumped {
            self.clock_jumped_since_tick = true;
        }
        self.last_wall = Some(wall);
        self.last_mono = Some(mono);
        self.p.last_wall = Some(wall);
        self.p.last_mono = crate::STEADY_IS_BOOT_TIME.then_some(mono);
        self.p.last_boot_id = (!self.boot_id.is_empty()).then(|| self.boot_id.clone());
        self.follow_zone_with(zone, wall);
    }

    /// Advance bookkeeping using the daemon's shared wall/monotonic clock baselines.
    pub fn tick_clock(&mut self, wall: f64, mono: f64) -> Arc<Plan> {
        let stats_mono_dt = self
            .last_tick_mono
            .map(|prev| (mono - prev).max(0.0))
            .unwrap_or(0.0);
        self.last_tick_mono = Some(mono);
        self.sync_clock_and_zone(wall, mono, system_zone());
        let clock_jumped = std::mem::take(&mut self.clock_jumped_since_tick);
        self.finish_tick(wall, stats_mono_dt, clock_jumped)
    }

    /// Advance bookkeeping. `wall_dt`/`mono_dt` are the seconds elapsed since
    /// the last tick according to the wall clock and the monotonic clock.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn tick(&mut self, now: f64, wall_dt: f64, mono_dt: f64) -> Arc<Plan> {
        let clock_jumped = self.adjust_for_clock_jump(now, wall_dt, mono_dt);
        self.follow_zone(now);
        self.finish_tick(now, mono_dt, clock_jumped)
    }

    fn finish_tick(&mut self, now: f64, mono_dt: f64, clock_jumped: bool) -> Arc<Plan> {
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        let mut windows = std::mem::take(&mut self.tick_windows);
        windows.clear();
        windows.reserve(self.p.blocks.len());
        for b in &self.p.blocks {
            windows.push(self.block_window_at(b, now, mow));
        }
        self.advance_blocks(now, &windows);
        let plan = self.build_plan(now, &windows);
        self.emit_warnings(now, clock_jumped, &zone, mow, &windows);
        self.tick_windows = windows;
        self.update_stats(now, mono_dt, plan.frozen);
        plan
    }

    fn adjust_for_clock_jump(&mut self, now: f64, wall_dt: f64, mono_dt: f64) -> bool {
        // Clock tamper protection: accumulate wall-vs-monotonic skew across
        // ticks and shift every active timer once cumulative skew crosses the
        // threshold so remaining durations stay intact.
        self.skew_acc = accumulate_skew(self.skew_acc, wall_dt, mono_dt);
        if self.skew_acc.abs() >= CLOCK_SKEW_THRESHOLD {
            let skew = self.skew_acc;
            self.skew_acc = 0.0;
            let real_now = now - skew;
            let shift = |t: &mut f64| {
                if *t > real_now {
                    *t += skew;
                }
            };
            let mut config_changed = false;
            let real_now_mow = (skew > 0.0).then(|| minute_of_week(real_now));
            let compiled_schedules = &self.compiled_schedules;
            let old_key = today_key(real_now);
            let new_key = today_key(now);
            for b in &mut self.p.blocks {
                // Schedules follow the wall clock, so a jump forward could
                // skip the rest of a scheduled window. Keep it running for
                // the time it had left by turning it into a session.
                let window = if let Some(mow) = real_now_mow {
                    if let Some(compiled) = compiled_schedules.get(&b.id) {
                        b.sched_window_at(real_now, compiled, mow)
                    } else {
                        b.sched_window(real_now)
                    }
                } else {
                    None
                };
                shift(&mut b.rt.session_until);
                shift(&mut b.rt.session_start);
                shift(&mut b.rt.cycle_start);
                shift(&mut b.rt.pause_until);
                shift(&mut b.rt.break_cooldown_until);
                shift(&mut b.rt.session_unlocked_until);
                shift(&mut b.rt.settings_unlocked_until);
                shift(&mut b.rt.undo_grace_until);
                if b.rt.cooldown_unlock_at > 0.0
                    && b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW > now - skew
                {
                    b.rt.cooldown_unlock_at += skew;
                }
                for until in b.rt.exit_cooldowns.values_mut() {
                    if *until > 0.0 && *until + EXIT_COOLDOWN_GRACE > now - skew {
                        *until += skew;
                    }
                }
                if b.config.protect_until > now - skew {
                    Arc::make_mut(&mut b.config).protect_until += skew;
                    config_changed = true;
                }
                if let Some((start, end)) = window {
                    let remaining = end - real_now;
                    if remaining > 0.0 {
                        if !b.session_active(now) {
                            b.rt.session_start = now - (real_now - start);
                        }
                        b.rt.session_until = b.rt.session_until.max(now + remaining);
                    }
                }
                if old_key != new_key
                    && let Some(&old_used) = b.rt.allowance_used.get(&old_key)
                    && old_used > 0.0
                {
                    let entry = b.rt.allowance_used.entry(new_key.clone()).or_default();
                    if old_used > *entry {
                        *entry = old_used;
                    }
                }
            }
            for (_, next) in self.p.guesses.values_mut() {
                shift(next);
            }
            for (_, next) in self.random_backoff.values_mut() {
                shift(next);
            }
            for c in self.challenges.values_mut() {
                c.issued_at += skew;
                c.expires_at += skew;
            }
            for recent in self.challenge_requests.values_mut() {
                for ts in recent.iter_mut() {
                    *ts += skew;
                }
            }
            shift(&mut self.p.frozen_until);
            // How long hardcore mode has been on stays the same.
            for t in [&mut self.p.hardcore_since, &mut self.p.hardcore_last] {
                if *t != 0.0 {
                    *t += skew;
                }
            }
            // Break timers shifted by `skew`, so shift deduplication keys for
            // break-end warnings by the same amount to avoid duplicate alerts.
            let skew_sec = skew.round() as i64;
            let shifted = self
                .sent_warnings
                .drain()
                .map(|mut k| {
                    if k.kind == WarningKind::BreakEnd {
                        k.target_sec = k.target_sec.saturating_add(skew_sec);
                    }
                    k
                })
                .collect();
            self.sent_warnings = shifted;
            self.runtime_dirty = true;
            if config_changed {
                self.config_dirty = true;
                self.bump_config_version();
            }
            self.plan_dirty = true;
            self.push_event(
                now,
                "clock",
                "Clock change detected".into(),
                "Timers were adjusted so the clock change doesn't end any blocks early.".into(),
            );
            return true;
        }
        false
    }

    fn advance_blocks(&mut self, now: f64, windows: &[Option<(f64, f64)>]) {
        let boot = &self.boot_id;
        let cutoff = today_key(now - 8.0 * DAY);
        for (b, &window) in self.p.blocks.iter_mut().zip(windows) {
            let in_window = window.is_some();
            if let Some((start, _)) = window {
                if b.rt.lock_boot_id.is_empty() {
                    b.rt.lock_boot_id = boot.clone();
                    self.runtime_dirty = true;
                }
                if !(start..=now).contains(&b.rt.cycle_start) {
                    b.rt.cycle_start = start;
                    self.runtime_dirty = true;
                }
            } else {
                if !b.rt.lock_boot_id.is_empty()
                    || b.rt.session_until != 0.0
                    || b.rt.cycle_start != 0.0
                    || b.rt.undo_grace_until != 0.0
                    || !b.rt.exit_cooldowns.is_empty()
                {
                    b.rt.lock_boot_id.clear();
                    b.rt.session_until = 0.0;
                    b.rt.session_start = 0.0;
                    b.rt.cycle_start = 0.0;
                    b.rt.undo_grace_until = 0.0;
                    b.rt.exit_cooldowns.clear();
                    self.runtime_dirty = true;
                }
            }
            if b.rt.undo_grace_until != 0.0 && b.rt.undo_grace_until <= now {
                b.rt.undo_grace_until = 0.0;
                self.runtime_dirty = true;
            }
            if b.rt.cooldown_unlock_at != 0.0
                && (now >= b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW
                    || !b.locked_for_window(now, boot, in_window))
            {
                b.rt.cooldown_unlock_at = 0.0;
                self.runtime_dirty = true;
            }
            if b.rt.session_unlocked_until != 0.0
                && (b.rt.session_unlocked_until <= now || !in_window)
            {
                b.rt.session_unlocked_until = 0.0;
                self.runtime_dirty = true;
            }
            if b.rt.settings_unlocked_until != 0.0 && b.rt.settings_unlocked_until <= now {
                b.rt.settings_unlocked_until = 0.0;
                self.runtime_dirty = true;
            }
            if !b.rt.exit_cooldowns.is_empty() {
                let before = b.rt.exit_cooldowns.len();
                b.rt.exit_cooldowns
                    .retain(|_, until| *until > 0.0 && now <= *until + EXIT_COOLDOWN_GRACE);
                if b.rt.exit_cooldowns.len() != before {
                    self.runtime_dirty = true;
                }
            }
            if b.rt.pause_until != 0.0 && b.rt.pause_until <= now {
                if has_break_cooldown(b.config.lock) {
                    let until = b.rt.pause_until + LOCKED_BREAK_COOLDOWN;
                    if until > now {
                        b.rt.break_cooldown_until = b.rt.break_cooldown_until.max(until);
                    }
                }
                b.rt.pause_until = 0.0;
                b.rt.pause_grant = 0.0;
                b.rt.pause_key.clear();
                self.runtime_dirty = true;
            }
            if b.rt.break_cooldown_until != 0.0 && b.rt.break_cooldown_until <= now {
                b.rt.break_cooldown_until = 0.0;
                self.runtime_dirty = true;
                self.plan_dirty = true;
            }
            b.rt.allowance_used.retain(|k, _| *k > cutoff);
        }
    }

    fn build_plan(&mut self, now: f64, windows: &[Option<(f64, f64)>]) -> Arc<Plan> {
        enum Transition {
            BlockStarted(String),
            BlockEnded(String),
            BreakStarted(String, Option<f64>),
            BreakEnded(String),
        }
        let mut enforcing_now = HashSet::new();
        let mut active_now = HashSet::new();
        let mut on_break_now = HashSet::new();
        let mut locked_now = HashSet::new();
        let mut transitions = Vec::new();
        let mut hardcore_wanted: f64 = 0.0;
        let mut block_tunnels = false;
        for (b, &window) in self.p.blocks.iter().zip(windows) {
            if let Some(until) = b.hardcore_until_for_window(now, window) {
                hardcore_wanted = hardcore_wanted.max(until);
                block_tunnels = true;
            }
            if b.settings_locked_for_window(now, &self.boot_id, window.is_some()) {
                locked_now.insert(b.id.clone());
            }
            let in_window = window.is_some();
            let on_break = in_window && b.on_break_for_window(now, window);
            let was_active = self.was_active.contains(&b.id);
            let was_on_break = self.was_on_break.contains(&b.id);
            if in_window {
                active_now.insert(b.id.clone());
                if on_break {
                    on_break_now.insert(b.id.clone());
                    if !was_active || !was_on_break {
                        transitions.push(Transition::BreakStarted(
                            b.config.name.clone(),
                            break_resume_time(b, now, window),
                        ));
                    }
                } else {
                    enforcing_now.insert(b.id.clone());
                    if !was_active {
                        transitions.push(Transition::BlockStarted(b.config.name.clone()));
                    } else if was_on_break {
                        transitions.push(Transition::BreakEnded(b.config.name.clone()));
                    }
                }
            } else if was_active {
                transitions.push(Transition::BlockEnded(b.config.name.clone()));
            }
        }
        for t in transitions {
            match t {
                Transition::BlockStarted(name) => {
                    self.push_event(
                        now,
                        "block_started",
                        format!("{name} is on"),
                        "Time to focus.".into(),
                    );
                }
                Transition::BlockEnded(name) => {
                    self.push_event(
                        now,
                        "block_ended",
                        format!("{name} is off"),
                        "Distractions are unblocked.".into(),
                    );
                }
                Transition::BreakStarted(name, resume) => {
                    let body = match resume {
                        Some(until) => format!("Blocking resumes at {}.", format_time(until)),
                        None => "Blocking is paused for a break.".into(),
                    };
                    self.push_event(now, "break_started", format!("{name} is on a break"), body);
                }
                Transition::BreakEnded(name) => {
                    self.push_event(
                        now,
                        "break_ended",
                        format!("{name} resumed"),
                        "Break is over. Time to focus.".into(),
                    );
                }
            }
        }

        let hardcore_until = self.hardcore_cap(now, hardcore_wanted);
        let frozen = self.p.frozen_until > now;
        if self.was_frozen && !frozen {
            self.push_event(
                now,
                "thawed",
                "Freeze is over".into(),
                "Your computer is unlocked again.".into(),
            );
        }

        let needs_rebuild = self.plan_dirty
            || enforcing_now != self.was_enforcing
            || locked_now != self.was_locked
            || frozen != self.was_frozen
            || self.cached_plan.as_ref().is_none_or(|p| {
                p.hardcore_until != hardcore_until || p.block_tunnels != block_tunnels
            });

        self.was_enforcing = enforcing_now;
        self.was_active = active_now;
        self.was_on_break = on_break_now;
        self.was_locked = locked_now;
        self.was_frozen = frozen;

        if !needs_rebuild && let Some(cached) = &self.cached_plan {
            return Arc::clone(cached);
        }

        let mut plan = Plan {
            block_tunnels,
            ..Plan::default()
        };
        for (b, &window) in self.p.blocks.iter().zip(windows) {
            if !self.was_enforcing.contains(&b.id) {
                continue;
            }
            plan.apps.block.extend(
                b.config
                    .effective_apps()
                    .into_iter()
                    .map(|a| (a, b.config.name.clone())),
            );
            if let Some(allowed) = b.config.allowed_apps() {
                plan.apps
                    .allow_only
                    .push((allowed.to_vec(), b.config.name.clone()));
            }
            if let Some(allowed) = b.config.allowed_websites() {
                plan.allow_domains.push(allowed.iter().cloned().collect());
            }
            let meta = BlockMeta {
                block_name: b.config.name.clone(),
                unblock_at: window.map(|(_, end)| end),
                break_available: b.config.allowance_minutes > 0
                    && b.allowance_left(now) >= MIN_BREAK_CHARGE
                    && effective_break_cooldown_until(b, now) == 0.0,
            };
            visit_effective_websites(&b.config, |site| {
                if !plan.domains.contains(site) {
                    plan.domains.insert(site.to_string());
                }
                match plan.domain_meta.get_mut(site) {
                    Some(existing) => {
                        let replace_owner = match (existing.unblock_at, meta.unblock_at) {
                            (Some(a), Some(b)) => b > a,
                            (None, Some(_)) => true,
                            _ => false,
                        };
                        if replace_owner {
                            existing.block_name = meta.block_name.clone();
                            existing.unblock_at = meta.unblock_at;
                        }
                        existing.break_available &= meta.break_available;
                    }
                    None => {
                        plan.domain_meta.insert(site.to_string(), meta.clone());
                    }
                }
            });
        }
        let was_locked = &self.was_locked;
        order_locked_sites_inner(&mut self.p, &mut self.config_dirty, |b| {
            was_locked.contains(&b.id)
        });

        plan.priority = plan.domains.iter().cloned().collect();
        if !self.p.lock_order.is_empty() {
            // Stable: the rest stays in alphabetical order.
            plan.priority.sort_by_cached_key(|site| {
                self.p.lock_order.get(site).copied().unwrap_or(u64::MAX)
            });
        }
        if !plan.allow_domains.is_empty() {
            let candidates: BTreeSet<String> = plan
                .allow_domains
                .iter()
                .flat_map(|s| s.iter().cloned())
                .collect();
            plan.allowed_priority = candidates
                .into_iter()
                .filter(|site| {
                    !domain_matches_set(site, &plan.domains)
                        && plan
                            .allow_domains
                            .iter()
                            .all(|allow| domain_matches_set(site, allow))
                })
                .collect();
            if !self.p.lock_order.is_empty() {
                plan.allowed_priority.sort_by_cached_key(|site| {
                    self.p.lock_order.get(site).copied().unwrap_or(u64::MAX)
                });
            }
        }
        plan.hardcore_until = hardcore_until;
        plan.frozen = frozen;
        // Hardcore blocks and website allowlists always get the network protections.
        let allowlist_active = !plan.allow_domains.is_empty();
        let websites = !plan.domains.is_empty() || allowlist_active;
        plan.block_doh =
            (self.p.settings.block_doh || plan.block_tunnels || allowlist_active) && websites;
        plan.https_filter =
            (self.p.settings.https_filter || plan.block_tunnels || allowlist_active) && websites;

        let plan = Arc::new(plan);
        self.cached_plan = Some(Arc::clone(&plan));
        self.plan_dirty = false;
        self.plan_generation += 1;
        plan
    }

    fn emit_warnings(
        &mut self,
        now: f64,
        clock_jumped: bool,
        zone: &TimeZone,
        mow: f64,
        windows: &[Option<(f64, f64)>],
    ) {
        if self.p.settings.warning_minutes.is_empty() {
            self.sent_warnings.clear();
            return;
        }
        if !self.sent_warnings.is_empty() {
            let now_sec = now.round() as i64;
            let blocks = &self.p.blocks;
            let block_counts = &self.block_counts;
            self.sent_warnings.retain(|k| {
                (block_counts.contains_key(&k.block_id)
                    || blocks.iter().any(|b| b.id == k.block_id))
                    && k.target_sec > now_sec
                    && k.target_sec - now_sec <= k.lead_minutes as i64 * 60 + 60
            });
        }

        let mut pending: Vec<(String, WarningKind, u32)> = Vec::new();
        for (b, &window) in self.p.blocks.iter().zip(windows) {
            if self.was_enforcing.contains(&b.id) {
                continue;
            }
            let compiled = self.compiled_schedules.get(&b.id);
            let Some((kind, target)) = next_enforcement_start(
                b,
                compiled,
                now,
                zone,
                mow,
                window,
                self.block_blocks_nothing(b),
            ) else {
                continue;
            };
            let remaining = target - now;
            if remaining <= 0.0 {
                continue;
            }
            let target_sec = target.round() as i64;
            for &lead in &self.p.settings.warning_minutes {
                if lead == 0 || lead > MAX_WARNING_MINUTES {
                    continue;
                }
                let lead_secs = lead as f64 * 60.0;
                if remaining <= lead_secs && remaining > (lead_secs - 60.0).max(0.0) {
                    let key = WarningKey {
                        block_id: b.id.clone(),
                        kind,
                        target_sec,
                        lead_minutes: lead,
                    };
                    if self.sent_warnings.insert(key) && !clock_jumped {
                        pending.push((b.config.name.clone(), kind, lead));
                    }
                }
            }
        }
        for (name, kind, lead) in pending {
            let mins = minutes_text(lead);
            let (title, body) = match kind {
                WarningKind::Schedule => (
                    format!("{name} starts soon"),
                    format!("Starting in {mins}. Save your work."),
                ),
                WarningKind::BreakEnd => (
                    format!("{name} resumes soon"),
                    format!("Break ends in {mins}. Save your work."),
                ),
            };
            self.push_event(now, "block_warning", title, body);
        }
    }

    fn update_stats(&mut self, now: f64, mono_dt: f64, frozen: bool) {
        if !self.was_enforcing.is_empty() || frozen {
            let dt = mono_dt.clamp(0.0, 5.0);
            if dt > 0.0 {
                self.day(now).focus_seconds += dt;
                self.stats_dirty = true;
            }
        }
        if self.p.stats.len() > 400 {
            let cutoff = today_key(now - 400.0 * DAY);
            let before = self.p.stats.len();
            self.p.stats.retain(|k, _| *k > cutoff);
            if self.p.stats.len() != before {
                self.stats_dirty = true;
            }
        }
    }

    pub fn record_kills(&mut self, now: f64, kills: Vec<(String, String)>) {
        for (app, block) in kills {
            let day = self.day(now);
            day.blocked_apps += 1;
            *day.apps.entry(app.clone()).or_default() += 1;
            self.push_event(
                now,
                "app_blocked",
                format!("{app} is blocked"),
                format!("Blocked by “{block}”"),
            );
            self.runtime_dirty = true;
        }
    }

    pub fn record_site_blocks(&mut self, now: f64, blocks: Vec<SiteBlockEvent>) {
        for ev in blocks {
            let title = format!("{} is blocked", ev.host);
            let body = format_site_block_body(ev.meta.as_ref(), now);
            self.push_event(now, "site_blocked", title, body);
        }
    }

    pub fn record_website_blocks(&mut self, now: f64, blocks: BTreeMap<String, u32>) {
        let mut recorded = false;
        for (domain, count) in blocks {
            if count == 0 {
                continue;
            }
            let day = self.day(now);
            day.blocked_websites = day.blocked_websites.saturating_add(count);
            if let Some(existing) = day.websites.get_mut(&domain) {
                *existing = existing.saturating_add(count);
            } else if day.websites.len() < MAX_STATS_WEBSITES_PER_DAY {
                day.websites.insert(domain, count);
            }
            recorded = true;
        }
        if recorded {
            self.stats_dirty = true;
        }
    }

    /// Until when administrator rights stay away (0: give them back now),
    /// given that hardcore blocks want them away until `wanted`.
    ///
    /// All hardcore blocks together keep them away for at most
    /// [`MAX_HARDCORE_SECONDS`] in one stretch; a gap shorter than
    /// [`HARDCORE_BREAK`] doesn't end a stretch, and after a full one the
    /// rights come back for that long, however the blocks were chained.
    fn hardcore_cap(&mut self, now: f64, wanted: f64) -> f64 {
        let recent = self.hardcore_stretch(now).is_some();
        if wanted <= now {
            if self.p.hardcore_since != 0.0 && !recent {
                self.p.hardcore_since = 0.0;
                self.p.hardcore_last = 0.0;
                self.runtime_dirty = true;
            }
            self.was_hardcore = false;
            return 0.0;
        }
        if !recent {
            self.p.hardcore_since = now;
            self.runtime_dirty = true;
        }
        let end = self.p.hardcore_since + MAX_HARDCORE_SECONDS;
        if now >= end {
            // The rights came back at `end`, and stay back for a while.
            self.p.hardcore_last = self.p.hardcore_last.max(end);
            if self.was_hardcore {
                self.was_hardcore = false;
                self.push_event(
                    now,
                    "hardcore_break",
                    "Administrator rights are back for an hour".into(),
                    format!(
                        "Hardcore blocks kept them away for 7 days in a row. Blocking goes on; \
                         hardcore mode resumes after {}.",
                        format_time(self.p.hardcore_last + HARDCORE_BREAK)
                    ),
                );
            }
            return 0.0;
        }
        self.was_hardcore = true;
        self.p.hardcore_last = now;
        wanted.min(end)
    }

    /// Start of the running stretch of hardcore mode, or of one that ended
    /// less than [`HARDCORE_BREAK`] ago (a new hardcore block continues it).
    fn hardcore_stretch(&self, now: f64) -> Option<f64> {
        (self.p.hardcore_since != 0.0 && now - self.p.hardcore_last < HARDCORE_BREAK)
            .then_some(self.p.hardcore_since)
    }

    /// Refuse to keep administrator rights away from `start` to `end` for
    /// longer than [`MAX_HARDCORE_SECONDS`] (`start`: the beginning of the
    /// block's window, or of the stretch of hardcore mode it continues).
    fn check_hardcore_length(&self, name: &str, start: f64, end: f64, now: f64) -> R<()> {
        let start = start.min(self.hardcore_stretch(now).unwrap_or(start));
        let limit = start + MAX_HARDCORE_SECONDS;
        if end <= limit {
            return Ok(());
        }
        if limit <= now {
            return Err(format!(
                "Hardcore blocks have kept administrator rights away for 7 days in a row, so \
                 they are back for an hour. “{name}” can be hardcore again after {}.",
                format_time(self.p.hardcore_last.max(limit) + HARDCORE_BREAK)
            )
            .into());
        }
        Err(format!(
            "“{name}” is hardcore, so it can run for at most 7 days in one go (together with \
             hardcore blocks before it that ended less than an hour earlier), here until {}. \
             Administrator rights must come back now and then, e.g. for updates.",
            format_time(limit)
        )
        .into())
    }

    /// Numbers the websites of locked blocks in the order they were first
    /// locked, and forgets those no locked block has any more (see
    /// [`Plan::priority`]). A block protected until a date counts while it
    /// isn't running too: websites added to it then must still go behind
    /// the ones it had.
    fn order_locked_sites(&mut self, now: f64) {
        let mow = minute_of_week_in(now, &current_zone());
        let compiled_schedules = &self.compiled_schedules;
        let boot_id = &self.boot_id;
        order_locked_sites_inner(&mut self.p, &mut self.config_dirty, |b| {
            let in_window = compiled_schedules
                .get(&b.id)
                .map_or_else(|| b.window(now), |c| b.window_at(now, c, mow))
                .is_some();
            b.settings_locked_for_window(now, boot_id, in_window)
        });
    }

    /// Whether `follow_zone_with` would mutate state for `zone` at `now`.
    pub fn needs_zone_update(&self, zone: &TimeZone, now: f64) -> bool {
        match &self.zone {
            None => true,
            Some(old) => zones_differ(old, zone, now),
        }
    }

    /// Notice a change of the system's time zone. Requests do this too, before
    /// they look at any schedule: a lock check in the new zone must not come
    /// before the running windows of the old one are kept.
    /// Everything after it goes by the zone seen here, even if the system's
    /// changes in between.
    fn follow_zone(&mut self, now: f64) {
        self.follow_zone_with(system_zone(), now);
    }

    pub fn follow_zone_with(&mut self, zone: TimeZone, now: f64) {
        pin_zone(zone.clone());
        let persisted = PersistedZone::from_zone(&zone, now);
        if self.p.last_zone.as_ref() != Some(&persisted) {
            self.p.last_zone = Some(persisted);
        }
        if let Some(old) = self.zone.replace(zone.clone())
            && zones_differ(&old, &zone, now)
        {
            self.zone_changed(&old, now);
        }
    }

    /// The system's time zone changed, which Windows lets every user do.
    /// Scheduled windows that were running in the old zone keep running, as
    /// sessions, for the time they had left, so the change can't end a block
    /// early. Break allowance already used today carries over if the local
    /// date changes. Later windows follow the new zone.
    fn zone_changed(&mut self, old: &TimeZone, now: f64) {
        let mut kept = false;
        let mut carried = false;
        let old_key = today_key_in(now, old);
        let new_key = today_key(now);
        let old_mow = minute_of_week_in(now, old);
        let compiled_schedules = &self.compiled_schedules;
        for b in &mut self.p.blocks {
            let old_window = if let Some(compiled) = compiled_schedules.get(&b.id) {
                b.sched_window_at(now, compiled, old_mow)
            } else {
                b.sched_window_in(now, old)
            };
            if let Some((start, end)) = old_window
                && end > now
            {
                if !b.session_active(now) || start < b.rt.session_start {
                    b.rt.session_start = start;
                }
                b.rt.session_until = b.rt.session_until.max(end);
                kept = true;
            }
            if old_key != new_key
                && let Some(&old_used) = b.rt.allowance_used.get(&old_key)
                && old_used > 0.0
            {
                let entry = b.rt.allowance_used.entry(new_key.clone()).or_default();
                if old_used > *entry {
                    *entry = old_used;
                    carried = true;
                }
            }
        }
        if kept || carried {
            self.runtime_dirty = true;
        }
        self.sent_warnings
            .retain(|k| k.kind != WarningKind::Schedule);
        self.plan_dirty = true;
        if kept {
            self.push_event(
                now,
                "clock",
                "Time zone change detected".into(),
                "Scheduled blocks that were on keep running for the time they had left.".into(),
            );
        }
    }

    // ------------------------------------------------------------------ status

    fn block_status_wire<'a>(
        &'a self,
        b: &'a Block,
        now: f64,
        mow: f64,
        omit_config: bool,
    ) -> BlockStatusWire<'a> {
        let window = self.block_window_at(b, now, mow);
        let in_window = window.is_some();
        let session_locked = b.session_locked_for_window(now, &self.boot_id, in_window);
        let settings_locked = b.settings_locked_for_window(now, &self.boot_id, in_window);
        let locked = session_locked || settings_locked;
        let protected = b.protection_active(now, &self.boot_id);
        let paused = b.paused(now);
        let pomodoro = b.pomodoro_for_window(now, window);
        let on_break = paused || pomodoro.is_some_and(|p| p.0);
        let enforcing = in_window && !on_break;
        let (effective_website_count, effective_app_count) = self.block_counts_for(b);
        let exit_cooldown = active_exit_cooldown_for_window(b, now, in_window);
        BlockStatusWire {
            id: &b.id,
            config: (!omit_config).then_some(b.config.as_ref()),
            has_password: !b.password_hash.is_empty(),
            active: in_window,
            enforcing,
            locked,
            session_locked,
            settings_locked,
            on_break,
            paused,
            session_until: if b.session_active(now) {
                b.rt.session_until
            } else {
                0.0
            },
            window_start: window.map(|w| w.0),
            window_end: window.map(|w| w.1),
            pause_until: if paused { b.rt.pause_until } else { 0.0 },
            break_cooldown_until: effective_break_cooldown_until(b, now),
            pomodoro,
            allowance_left: b.allowance_left(now),
            lock_reason: locked.then_some(b.config.lock),
            protected,
            effective_website_count,
            effective_app_count,
            cooldown_unlock_at: if b.cooldown_pending(now) || b.cooldown_claim_until(now).is_some()
            {
                b.rt.cooldown_unlock_at
            } else {
                0.0
            },
            cooldown_claim_until: b.cooldown_claim_until(now).unwrap_or(0.0),
            undo_grace_until: if b.in_undo_grace(now) {
                b.rt.undo_grace_until
            } else {
                0.0
            },
            exit_cooldown_until: exit_cooldown.map_or(0.0, |(_, until)| until),
            exit_cooldown_action: exit_cooldown.map(|(action, _)| action),
        }
    }

    #[cfg(test)]
    pub fn block_status(&self, b: &Block, now: f64) -> BlockStatus {
        let mow = minute_of_week_in(now, &current_zone());
        BlockStatus::from(self.block_status_wire(b, now, mow, false))
    }

    #[cfg(test)]
    pub fn status(&self, now: f64) -> Status {
        Status::from(self.status_wire(now, None))
    }

    fn status_wire(&self, now: f64, known_config_version: Option<u64>) -> StatusWire<'_> {
        let omit_configs = known_config_version == Some(self.config_version);
        let mow = minute_of_week_in(now, &current_zone());
        StatusWire {
            version: deepwork_core::VERSION,
            now,
            frozen_until: if self.p.frozen_until > now {
                self.p.frozen_until
            } else {
                0.0
            },
            blocks: self
                .p
                .blocks
                .iter()
                .map(|b| self.block_status_wire(b, now, mow, omit_configs))
                .collect(),
            settings: &self.p.settings,
            net: &self.net,
            hardcore: &self.hardcore,
            capabilities: &self.caps,
            config_version: self.config_version,
            configs_omitted: omit_configs,
        }
    }

    /// Answer read-only requests under a shared read lock and serialize the
    /// response directly to newline-delimited JSON bytes without building an
    /// intermediate `serde_json::Value`. Caller must ensure the current time
    /// zone has been pinned and checked with [`Self::needs_zone_update`].
    pub fn handle_read_to_wire(&self, req: &Request, now: f64) -> Option<Vec<u8>> {
        match req {
            Request::Ping => Some(encode_ok_wire(deepwork_core::VERSION)),
            Request::Status {
                known_config_version,
            } => Some(encode_ok_wire(self.status_wire(now, *known_config_version))),
            Request::Events { since } => Some(encode_ok_wire(
                self.events
                    .iter()
                    .filter(|e| e.seq > *since)
                    .collect::<Vec<_>>(),
            )),
            Request::Stats { days } => {
                let cutoff = today_key(now - (*days).min(400) as f64 * DAY);
                Some(encode_ok_wire(
                    self.p
                        .stats
                        .iter()
                        .filter(|(k, _)| **k > cutoff)
                        .collect::<BTreeMap<_, _>>(),
                ))
            }
            Request::ExportConfig { include_stats } => {
                let (_, mut wire) = self.export_config_wire(*include_stats, now);
                wire.push(b'\n');
                Some(wire)
            }
            _ => None,
        }
    }

    // ------------------------------------------------------------------ requests

    /// Direct wire-level request handler for unit tests (hashes/verifies inline
    /// without holding an external lock). IPC connections must use
    /// [`Self::handle_read_to_wire`], [`Self::handle_prehashed_to_wire`], and
    /// [`Self::begin_unlock`] / [`Self::finish_password_unlock`] so PBKDF2 never
    /// runs under the lock.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn handle_to_wire(&mut self, req: Request, now: f64) -> Vec<u8> {
        match req {
            Request::Unlock {
                id,
                response,
                scope,
            } => {
                self.follow_zone(now);
                let resp = match self.begin_unlock(&id, &response, scope, now) {
                    UnlockStep::Done(resp) => resp,
                    UnlockStep::VerifyPassword { hash } => {
                        let matched = verify_password(&response, &hash);
                        self.finish_password_unlock(&id, &hash, matched, scope, now)
                    }
                };
                let mut wire = serde_json::to_vec(&resp).unwrap_or_default();
                wire.push(b'\n');
                wire
            }
            mut other => {
                let hash = take_non_empty_password(&mut other).map(|p| hash_password(&p));
                self.handle_prehashed_to_wire(other, hash, now)
            }
        }
    }

    /// Direct request handler for unit tests (delegates to [`Self::handle_to_wire`]).
    #[cfg(test)]
    pub fn handle(&mut self, req: Request, now: f64) -> Response {
        let wire = self.handle_to_wire(req, now);
        serde_json::from_slice(&wire).unwrap_or_else(|e| Response::err(e.to_string()))
    }

    /// Dispatch a request whose password (if any) was already hashed outside the
    /// daemon lock, serializing the response directly to newline-delimited JSON
    /// bytes without building an intermediate `serde_json::Value`. Never invokes PBKDF2.
    pub fn handle_prehashed_to_wire(
        &mut self,
        req: Request,
        password_hash: Option<String>,
        now: f64,
    ) -> Vec<u8> {
        self.follow_zone(now);
        self.handle_prehashed_to_wire_synced(req, password_hash, now)
    }

    /// Same as [`Self::handle_prehashed_to_wire`], assuming the caller already
    /// ran [`Self::sync_clock_and_zone`] for `now`.
    pub(crate) fn handle_prehashed_to_wire_synced(
        &mut self,
        req: Request,
        password_hash: Option<String>,
        now: f64,
    ) -> Vec<u8> {
        let (_ok, mut wire) = self.dispatch_prehashed_wire(req, password_hash, now);
        wire.push(b'\n');
        wire
    }

    fn dispatch_prehashed_wire(
        &mut self,
        req: Request,
        password_hash: Option<String>,
        now: f64,
    ) -> (bool, Vec<u8>) {
        fn encode_ok<T: Serialize>(v: T) -> (bool, Vec<u8>) {
            (
                true,
                serde_json::to_vec(&Response::typed_ok(v)).unwrap_or_default(),
            )
        }
        fn wrap<T: Serialize>(r: R<T>) -> (bool, Vec<u8>) {
            match r {
                Ok(v) => encode_ok(v),
                Err(e) => (
                    false,
                    serde_json::to_vec(&Response::refusal(e.code, e.message)).unwrap_or_default(),
                ),
            }
        }
        match req {
            Request::Ping => encode_ok(deepwork_core::VERSION),
            Request::Status {
                known_config_version,
            } => encode_ok(self.status_wire(now, known_config_version)),
            Request::Events { since } => encode_ok(
                self.events
                    .iter()
                    .filter(|e| e.seq > since)
                    .collect::<Vec<_>>(),
            ),
            Request::Stats { days } => {
                let cutoff = today_key(now - days.min(400) as f64 * DAY);
                encode_ok(
                    self.p
                        .stats
                        .iter()
                        .filter(|(k, _)| **k > cutoff)
                        .collect::<BTreeMap<_, _>>(),
                )
            }
            Request::CreateBlock { config, .. } => wrap(self.create(config, password_hash, now)),
            Request::UpdateBlock { id, config, .. } => {
                wrap(self.update(&id, config, password_hash, now))
            }
            Request::DeleteBlock { id } => wrap(self.delete(&id, now)),
            Request::StartBlock { id, minutes } => wrap(self.start(&id, minutes, now)),
            Request::StopBlock { id } => wrap(self.stop(&id, now)),
            Request::CancelExit { id } => wrap(self.cancel_exit(&id)),
            Request::ExtendExit { id } => wrap(self.extend_exit(&id, now)),
            Request::UnlockChallenge { id, scope } => wrap(self.challenge(&id, scope, now)),
            Request::Unlock {
                id,
                response,
                scope,
            } => match self.begin_unlock(&id, &response, scope, now) {
                UnlockStep::Done(resp) => (resp.ok, serde_json::to_vec(&resp).unwrap_or_default()),
                UnlockStep::VerifyPassword { .. } => {
                    self.verifying.remove(&id);
                    (
                        false,
                        serde_json::to_vec(&Response::err(
                            "Password unlock must be verified outside the daemon lock",
                        ))
                        .unwrap_or_default(),
                    )
                }
            },
            Request::RequestCooldownUnlock { id } => wrap(self.request_cooldown_unlock(&id, now)),
            Request::CancelCooldownUnlock { id } => wrap(self.cancel_cooldown_unlock(&id, now)),
            Request::TakeBreak { id, minutes } => wrap(self.take_break(&id, minutes, now)),
            Request::EndBreak { id } => wrap(self.end_break(&id, now)),
            Request::Freeze { minutes } => wrap(self.freeze(minutes, now)),
            Request::SetSettings { settings } => wrap(self.set_settings(settings, now)),
            Request::ExportConfig { include_stats } => self.export_config_wire(include_stats, now),
            Request::ImportConfig {
                bundle,
                mode,
                import_stats,
            } => wrap(self.import_config(bundle, mode, import_stats, now)),
        }
    }

    /// Refuse what this OS can't enforce. A block keeps a lock it already
    /// had (e.g. state copied from another machine).
    fn check_supported(
        &self,
        cfg: &BlockConfig,
        old_lock: Option<LockKind>,
        old_website_mode: Option<WebsiteMode>,
        old_app_mode: Option<AppMode>,
    ) -> R<()> {
        if !self.caps.supports_lock(cfg.lock) && old_lock != Some(cfg.lock) {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "The “{}” lock isn't available on {} yet",
                    cfg.lock.label(),
                    self.caps.os
                ),
            ));
        }
        if cfg.website_mode == WebsiteMode::Allow
            && !self.caps.website_allowlist
            && old_website_mode != Some(WebsiteMode::Allow)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking all websites except some isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        if cfg.app_mode == AppMode::Allow
            && !self.caps.app_allowlist
            && old_app_mode != Some(AppMode::Allow)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking all applications but some isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        if !cfg.apps.is_empty() && !self.caps.apps {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!(
                    "Blocking applications isn't available on {} yet",
                    self.caps.os
                ),
            ));
        }
        if (!cfg.websites.is_empty() || !cfg.website_exceptions.is_empty())
            && !self.caps.websites
            && !(cfg.website_mode == WebsiteMode::Allow && self.caps.website_allowlist)
        {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Blocking websites isn't available on {} yet", self.caps.os),
            ));
        }
        Ok(())
    }

    /// Hardcore blocks take administrator rights away while they run, so
    /// their schedules (together) must leave time free every week.
    fn check_hardcore(&self, id: Option<&str>, cfg: &BlockConfig) -> R<()> {
        if cfg.lock != LockKind::Hardcore || !cfg.schedule_enabled {
            return Ok(());
        }
        let mut minutes = schedule_minutes(&cfg.schedule);
        for b in &self.p.blocks {
            if Some(b.id.as_str()) != id
                && b.config.lock == LockKind::Hardcore
                && b.config.schedule_enabled
            {
                minutes.extend(schedule_minutes(&b.config.schedule));
            }
        }
        if minutes.len() >= WEEK_MINUTES as usize {
            return Err(
                "Hardcore schedules must leave some time free every week, so \
                        administrator rights come back now and then (e.g. for updates)"
                    .into(),
            );
        }
        Ok(())
    }

    fn check_total_websites(&self, id: Option<&str>, new_count: usize) -> R<()> {
        if let Some(id) = id {
            let Some(old) = self.p.blocks.iter().find(|b| b.id == id) else {
                return Ok(());
            };
            // Never block updates that keep or reduce a block's website count,
            // e.g. on an existing state file that already exceeds the cap.
            if new_count <= old.config.websites.len() + old.config.website_exceptions.len() {
                return Ok(());
            }
        } else if new_count == 0 {
            return Ok(());
        }
        let other: usize = self
            .p
            .blocks
            .iter()
            .filter(|b| Some(b.id.as_str()) != id)
            .map(|b| b.config.websites.len() + b.config.website_exceptions.len())
            .sum();
        let total = other.saturating_add(new_count);
        if total > MAX_TOTAL_WEBSITES {
            return Err(format!(
                "All blocks together can hold at most {MAX_TOTAL_WEBSITES} websites \
                 (this would bring the total to {total})"
            )
            .into());
        }
        Ok(())
    }

    fn create(
        &mut self,
        config: BlockConfig,
        password_hash: Option<String>,
        now: f64,
    ) -> R<String> {
        if self.p.blocks.len() >= MAX_BLOCKS {
            return Err(format!("There can be at most {MAX_BLOCKS} blocks").into());
        }
        let config = validate_config_at(config, now).map_err(|e| e.0)?;
        self.check_total_websites(
            None,
            config.websites.len() + config.website_exceptions.len(),
        )?;
        check_protection(&config, now)?;
        self.check_supported(&config, None, None, None)?;
        self.check_hardcore(None, &config)?;
        let mut b = Block::new(config);
        if let Some((start, end)) = b.hardcore_until(now).and_then(|_| b.window(now)) {
            self.check_hardcore_length(&b.config.name, start, end, now)?;
        }
        let has_protect_boot = b.config.protect_until > now;
        if has_protect_boot {
            b.rt.protect_boot_id = self.boot_id.clone();
        }
        match password_hash.filter(|h| !h.is_empty()) {
            Some(hash) => b.password_hash = hash,
            None if b.config.lock == LockKind::Password => {
                return Err("A password lock needs a password".into());
            }
            None => {}
        }
        let id = b.id.clone();
        let counts = (
            b.config.effective_websites().len(),
            b.config.effective_apps().len(),
        );
        let compiled = CompiledSchedule::new(&b.config.schedule);
        self.p.blocks.push(b);
        self.block_counts.insert(id.clone(), counts);
        self.compiled_schedules.insert(id.clone(), compiled);
        self.bump_config_version();
        self.config_dirty = true;
        if has_protect_boot {
            self.runtime_dirty = true;
        }
        self.plan_dirty = true;
        Ok(id)
    }

    fn check_not_frozen(&self, now: f64) -> R<()> {
        if self.p.frozen_until > now {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "Blocks can't be changed during a freeze",
            ));
        }
        Ok(())
    }

    fn update(
        &mut self,
        id: &str,
        config: BlockConfig,
        password_hash: Option<String>,
        now: f64,
    ) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let new = validate_config_at(config, now).map_err(|e| e.0)?;
        self.check_total_websites(Some(id), new.websites.len() + new.website_exceptions.len())?;
        check_protection(&new, now)?;
        // Websites this adds to a locked block go behind the ones it has,
        // even before the next tick.
        self.order_locked_sites(now);
        let old = self.p.blocks.iter().find(|b| b.id == id);
        let old_lock = old.map(|b| b.config.lock);
        let old_website_mode = old.map(|b| b.config.website_mode);
        let old_app_mode = old.map(|b| b.config.app_mode);
        self.check_supported(&new, old_lock, old_website_mode, old_app_mode)?;
        self.check_hardcore(Some(id), &new)?;
        // Turning a running block hardcore, or making its window longer,
        // must stay within the hardcore limit too.
        if new.lock == LockKind::Hardcore
            && let Some(old) = self.p.blocks.iter().find(|b| b.id == id)
        {
            let mut probe = old.clone();
            probe.config = Arc::new(new.clone());
            if let Some((start, end)) = probe.window(now)
                && end > old.hardcore_until(now).unwrap_or(0.0)
            {
                self.check_hardcore_length(&new.name, start, end, now)?;
            }
        }
        let b = self.block_mut(id)?;
        let password_hash = password_hash.filter(|h| !h.is_empty());
        let settings_locked = b.settings_locked(now, &boot);
        let unlocked_active = b.config.lock == LockKind::None && b.in_window(now);
        let reasons = if settings_locked || unlocked_active {
            weakening_reasons(&b.config, &new, password_hash.is_some())
        } else {
            Vec::new()
        };
        if settings_locked && !reasons.is_empty() {
            let allowed_edits = match (b.config.website_mode, b.config.app_mode) {
                (WebsiteMode::Block, AppMode::Block) => {
                    "You can still add websites, apps or schedule time."
                }
                (WebsiteMode::Block, AppMode::Allow) => {
                    "You can still add websites or schedule time, or remove allowed apps."
                }
                (WebsiteMode::Allow, AppMode::Block) => {
                    "You can still add apps or schedule time, or remove allowed websites."
                }
                (WebsiteMode::Allow, AppMode::Allow) => {
                    "You can still add schedule time, or remove allowed websites or apps."
                }
            };
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "“{}” is locked, so you can't {}. {allowed_edits}",
                    b.config.name,
                    join_human(&reasons)
                ),
            ));
        }
        if new.lock == LockKind::Password && password_hash.is_none() && b.password_hash.is_empty() {
            return Err("A password lock needs a password".into());
        }
        if unlocked_active && !reasons.is_empty() {
            self.require_exit_cooldown(id, ExitCooldownAction::Update, "Weakening", now)?;
        }
        let b = self.block_mut(id)?;
        let clear_guesses = password_hash.is_some() || new.lock != LockKind::Password;
        if let Some(hash) = password_hash {
            b.password_hash = hash;
        }
        if new.lock != LockKind::Password {
            b.password_hash.clear();
        }
        let mut runtime_changed = false;
        if new.lock != LockKind::None && !b.rt.exit_cooldowns.is_empty() {
            b.rt.exit_cooldowns.clear();
            runtime_changed = true;
        }
        // (Re)starting or extending a protection ties a restart lock to this boot.
        if new.protect_until > now && new.protect_until != b.config.protect_until {
            b.rt.protect_boot_id = boot;
            runtime_changed = true;
        }
        // Breaks keep the rhythm they had, even if the window now starts
        // earlier. A new rhythm starts now, with focus: picked up halfway, it
        // could land straight in a break.
        if let Some((start, _)) = b.window(now) {
            let same = (b.config.break_every, b.config.break_length)
                == (new.break_every, new.break_length);
            let next_cycle_start = if !same {
                now
            } else if (start..=now).contains(&b.rt.cycle_start) {
                b.rt.cycle_start
            } else {
                start
            };
            if b.rt.cycle_start != next_cycle_start {
                b.rt.cycle_start = next_cycle_start;
                runtime_changed = true;
            }
        }
        let counts = (new.effective_websites().len(), new.effective_apps().len());
        let compiled = CompiledSchedule::new(&new.schedule);
        let challenge_invalidated =
            new.lock != LockKind::Random || new.random_length != b.config.random_length;
        let left_random_lock = new.lock != LockKind::Random;
        b.config = Arc::new(new);
        if challenge_invalidated {
            self.challenges.remove(id);
        }
        if left_random_lock {
            self.random_backoff.remove(id);
            self.challenge_requests.remove(id);
        }
        if clear_guesses && self.p.guesses.remove(id).is_some() {
            runtime_changed = true;
        }
        self.block_counts.insert(id.to_string(), counts);
        self.compiled_schedules.insert(id.to_string(), compiled);
        self.bump_config_version();
        self.config_dirty = true;
        if runtime_changed {
            self.runtime_dirty = true;
        }
        self.plan_dirty = true;
        Ok(())
    }

    fn require_exit_cooldown(
        &mut self,
        id: &str,
        action: ExitCooldownAction,
        verb: &str,
        now: f64,
    ) -> R<()> {
        let b = self.block_mut(id)?;
        if b.config.lock != LockKind::None || !b.in_window(now) {
            return Ok(());
        }
        let until = b.rt.exit_cooldowns.get(&action).copied().unwrap_or(0.0);
        if until > 0.0 && now >= until && now <= until + EXIT_COOLDOWN_GRACE {
            b.rt.exit_cooldowns.remove(&action);
            self.runtime_dirty = true;
            return Ok(());
        }
        let name = b.config.name.clone();
        if until == 0.0 || now > until + EXIT_COOLDOWN_GRACE {
            b.rt.exit_cooldowns
                .insert(action, now + EXIT_COOLDOWN_SECONDS);
            self.runtime_dirty = true;
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!(
                    "{verb} “{name}” requires a {}-second cooldown. Try again in {}.",
                    EXIT_COOLDOWN_SECONDS as u64,
                    seconds_text(EXIT_COOLDOWN_SECONDS)
                ),
            ));
        }
        let remaining = until - now;
        Err(RequestError::new(
            ErrorCode::Cooldown,
            format!(
                "Cooldown active for “{name}”. Try again in {}.",
                seconds_text(remaining)
            ),
        ))
    }

    fn cancel_exit(&mut self, id: &str) -> R<()> {
        let b = self.block_mut(id)?;
        b.rt.exit_cooldowns.clear();
        self.runtime_dirty = true;
        Ok(())
    }

    fn extend_exit(&mut self, id: &str, now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        let name = b.config.name.clone();
        if b.config.lock == LockKind::None && b.in_window(now) {
            let mut extended = false;
            for until in b.rt.exit_cooldowns.values_mut() {
                if *until > 0.0 && now >= *until && now <= *until + EXIT_COOLDOWN_GRACE {
                    *until = now;
                    extended = true;
                }
            }
            if extended {
                self.runtime_dirty = true;
                return Ok(());
            }
        }
        if let Some(until) =
            b.rt.exit_cooldowns
                .values()
                .copied()
                .filter(|&until| until > now)
                .max_by(|a, b| a.total_cmp(b))
        {
            let remaining = until - now;
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!(
                    "Cooldown active for “{name}”. Try again in {}.",
                    seconds_text(remaining)
                ),
            ));
        }
        let before = b.rt.exit_cooldowns.len();
        b.rt.exit_cooldowns
            .retain(|_, until| *until > 0.0 && now <= *until + EXIT_COOLDOWN_GRACE);
        if b.rt.exit_cooldowns.len() != before {
            self.runtime_dirty = true;
        }
        Err(RequestError::new(
            ErrorCode::Cooldown,
            format!("No ready exit window to extend for “{name}”."),
        ))
    }

    fn delete(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let b = self.block_mut(id)?;
        if b.settings_locked(now, &boot) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "“{}” is locked and can't be deleted right now",
                    b.config.name
                ),
            ));
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Delete, "Deleting", now)?;
        self.p.blocks.retain(|b| b.id != id);
        self.block_counts.remove(id);
        self.compiled_schedules.remove(id);
        self.challenges.remove(id);
        self.p.guesses.remove(id);
        self.random_backoff.remove(id);
        self.challenge_requests.remove(id);
        self.verifying.remove(id);
        self.sent_warnings.retain(|k| k.block_id != id);
        self.bump_config_version();
        self.config_dirty = true;
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    fn start(&mut self, id: &str, minutes: u32, now: f64) -> R<()> {
        if minutes == 0 || minutes > MAX_SESSION_MINUTES {
            return Err("Pick a duration between 1 minute and 30 days".into());
        }
        let boot = self.boot_id.clone();
        let b = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if b.config.lock == LockKind::Hardcore {
            let start = b.window(now).map_or(now, |w| w.0);
            let end = now + minutes as f64 * 60.0;
            self.check_hardcore_length(&b.config.name, start, end, now)?;
        }
        if self.block_blocks_nothing(b) {
            return Err(format!(
                "“{}” has nothing to block yet. Add a website or an app first.",
                b.config.name
            )
            .into());
        }
        let b = self.block_mut(id)?;
        let was_in_window = b.in_window(now);
        if !was_in_window {
            b.rt.cycle_start = now;
        }
        if !b.session_active(now) {
            b.rt.session_start = now;
        }
        b.rt.session_until = b.rt.session_until.max(now + minutes as f64 * 60.0);
        if !was_in_window && b.config.lock.is_strict() {
            b.rt.undo_grace_until = (now + STRICT_UNDO_GRACE).min(b.rt.session_until);
        }
        b.rt.cooldown_unlock_at = 0.0;
        b.rt.session_unlocked_until = 0.0;
        b.rt.skip_until = 0.0;
        b.rt.exit_cooldowns.clear();
        b.rt.lock_boot_id = boot;
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    fn stop(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let b = self.block_mut(id)?;
        if b.session_locked(now, &boot) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!("“{}” is locked. Unlock it first.", b.config.name),
            ));
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Stop, "Stopping", now)?;
        let b = self.block_mut(id)?;
        if let Some((_, end)) = b.sched_window(now) {
            b.rt.skip_until = end.min(now + DAY);
        }
        b.rt.session_until = 0.0;
        b.rt.session_start = 0.0;
        b.rt.undo_grace_until = 0.0;
        b.rt.cooldown_unlock_at = 0.0;
        b.rt.session_unlocked_until = 0.0;
        b.rt.exit_cooldowns.clear();
        b.rt.pause_until = 0.0;
        b.rt.pause_grant = 0.0;
        b.rt.pause_key.clear();
        b.rt.break_cooldown_until = 0.0;
        self.sent_warnings.retain(|k| k.block_id != id);
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    fn rotate_random_challenge(
        &mut self,
        id: &str,
        scope: UnlockScope,
        random_length: u32,
        now: f64,
        attempts: u32,
    ) {
        let next_text = random_text(random_length.max(1) as usize);
        self.challenges.insert(
            id.to_string(),
            RandomChallenge {
                scope,
                text: next_text,
                issued_at: now,
                expires_at: now + RANDOM_CHALLENGE_TTL,
                attempts,
                delivered: false,
            },
        );
    }

    fn record_random_failure(
        &mut self,
        id: &str,
        scope: UnlockScope,
        random_length: u32,
        now: f64,
    ) -> f64 {
        let (wrong, _) = self.random_backoff.get(id).copied().unwrap_or_default();
        let wrong = wrong + 1;
        let wait = if wrong < RANDOM_FREE_ATTEMPTS {
            0.0
        } else {
            let doublings = (wrong - RANDOM_FREE_ATTEMPTS).min(16) as i32;
            (FIRST_GUESS_WAIT * 2f64.powi(doublings)).min(MAX_GUESS_WAIT)
        };
        self.random_backoff
            .insert(id.to_string(), (wrong, now + wait));
        let prev_attempts = self.challenges.get(id).map(|c| c.attempts).unwrap_or(0);
        self.rotate_random_challenge(id, scope, random_length, now, prev_attempts + 1);
        wait
    }

    fn challenge(&mut self, id: &str, scope: UnlockScope, now: f64) -> R<String> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let b = self.block_mut(id)?;
        if !b.locked_for(scope, now, &boot) {
            return Err("This block isn't locked".into());
        }
        let protected_only = scope == UnlockScope::Settings && !b.in_window(now);
        let until = deepwork_core::format_time(b.config.protect_until);
        let random_len = b.config.random_length.max(1) as usize;
        match b.config.lock {
            LockKind::Random => {
                // If a previous failed unlock rotated the challenge, deliver it once
                // without penalizing the client's automatic refresh.
                if let Some(existing) = self.challenges.get_mut(id)
                    && !existing.delivered
                    && existing.scope == scope
                    && now <= existing.expires_at
                    && existing.text.chars().count() == random_len
                {
                    existing.delivered = true;
                    existing.issued_at = now;
                    existing.expires_at = now + RANDOM_CHALLENGE_TTL;
                    return Ok(existing.text.clone());
                }

                let has_active_delivered = self
                    .challenges
                    .get(id)
                    .is_some_and(|c| c.delivered && c.scope == scope && now <= c.expires_at);
                let recent = self.challenge_requests.entry(id.to_string()).or_default();
                while recent
                    .front()
                    .is_some_and(|&ts| now - ts >= CHALLENGE_RATE_WINDOW)
                {
                    recent.pop_front();
                }
                if has_active_delivered
                    && let Some(&last) = recent.back()
                    && now - last < CHALLENGE_MIN_INTERVAL
                {
                    let wait = (CHALLENGE_MIN_INTERVAL - (now - last)).max(1.0);
                    return Err(format!(
                        "Please wait {} before requesting another challenge.",
                        seconds_text(wait)
                    )
                    .into());
                }
                if recent.len() >= MAX_CHALLENGE_REQUESTS {
                    let wait = (recent[0] + CHALLENGE_RATE_WINDOW - now).max(1.0);
                    return Err(format!(
                        "Too many challenge requests. Try again in {}.",
                        seconds_text(wait)
                    )
                    .into());
                }
                recent.push_back(now);

                let text = random_text(random_len);
                self.challenges.insert(
                    id.to_string(),
                    RandomChallenge {
                        scope,
                        text: text.clone(),
                        issued_at: now,
                        expires_at: now + RANDOM_CHALLENGE_TTL,
                        attempts: 0,
                        delivered: true,
                    },
                );
                Ok(text)
            }
            LockKind::Password => Ok(String::new()),
            LockKind::Cooldown => Err(RequestError::new(
                ErrorCode::Locked,
                "This block uses a cooldown lock. Request a cooldown unlock and confirm after the timer finishes.",
            )),
            LockKind::Restart => Err(RequestError::new(
                ErrorCode::Locked,
                "This block unlocks after you restart your computer",
            )),
            LockKind::Strict | LockKind::Hardcore if protected_only => Err(RequestError::new(
                ErrorCode::Locked,
                format!("This block is strict. Its settings stay protected until {until}."),
            )),
            LockKind::Strict | LockKind::Hardcore => Err(RequestError::new(
                ErrorCode::Locked,
                "This block is strict. It ends when the time is up.",
            )),
            // Only possible for protections set before a lock was required.
            LockKind::None => Err(RequestError::new(
                ErrorCode::Locked,
                format!("The settings are protected until {until}."),
            )),
        }
    }

    /// Phase 1 of [`Request::Unlock`]: validate block state and guess backoff.
    /// For password locks, records `id` as in-flight and returns the stored
    /// hash so PBKDF2 verification can run without holding the daemon lock.
    pub fn begin_unlock(
        &mut self,
        id: &str,
        response: &str,
        scope: UnlockScope,
        now: f64,
    ) -> UnlockStep {
        self.follow_zone(now);
        self.begin_unlock_synced(id, response, scope, now)
    }

    /// Same as [`Self::begin_unlock`], assuming the caller already ran
    /// [`Self::sync_clock_and_zone`] for `now`.
    pub(crate) fn begin_unlock_synced(
        &mut self,
        id: &str,
        response: &str,
        scope: UnlockScope,
        now: f64,
    ) -> UnlockStep {
        if let Err(e) = self.check_not_frozen(now) {
            return UnlockStep::Done(wrap::<()>(Err(e)));
        }
        let boot = self.boot_id.clone();
        let challenge = self.challenges.get(id).cloned();
        let b = match self.block_mut(id) {
            Ok(b) => b,
            Err(e) => return UnlockStep::Done(wrap::<()>(Err(e))),
        };
        if !b.locked_for(scope, now, &boot) {
            if !b.locked(now, &boot) {
                self.p.guesses.remove(id);
            }
            self.runtime_dirty = true;
            return UnlockStep::Done(Response::ok(()));
        }
        let lock = b.config.lock;
        let random_length = b.config.random_length;
        match lock {
            LockKind::Random => {
                let (_, next) = self.random_backoff.get(id).copied().unwrap_or_default();
                if now < next {
                    return UnlockStep::Done(wrap::<()>(Err(format!(
                        "Too many failed unlock attempts. Try again in {}.",
                        seconds_text(next - now)
                    )
                    .into())));
                }
                let Some(challenge) = challenge.filter(|c| !c.text.is_empty() && c.scope == scope)
                else {
                    return UnlockStep::Done(wrap::<()>(Err(
                        "No active unlock challenge. Request a new challenge first.".into(),
                    )));
                };
                if !challenge.delivered {
                    return UnlockStep::Done(wrap::<()>(Err(
                        "This challenge is no longer valid. Request a new challenge first.".into(),
                    )));
                }
                if now > challenge.expires_at {
                    self.rotate_random_challenge(
                        id,
                        scope,
                        random_length,
                        now,
                        challenge.attempts + 1,
                    );
                    return UnlockStep::Done(wrap::<()>(Err(
                        "This unlock challenge has expired. Request a new one and try again."
                            .into(),
                    )));
                }
                let min_secs = min_typing_seconds(challenge.text.chars().count());
                if now - challenge.issued_at < min_secs {
                    let wait = self.record_random_failure(id, scope, random_length, now);
                    let msg = if wait > 0.0 {
                        format!(
                            "Submitted too quickly. A new challenge is ready; try again in {}.",
                            seconds_text(wait)
                        )
                    } else {
                        "Submitted too quickly. Type the new challenge manually without pasting."
                            .into()
                    };
                    return UnlockStep::Done(wrap::<()>(Err(msg.into())));
                }
                if challenge.text != response {
                    let wait = self.record_random_failure(id, scope, random_length, now);
                    let msg = if wait > 0.0 {
                        format!(
                            "The text doesn't match. A new challenge is ready; try again in {}.",
                            seconds_text(wait)
                        )
                    } else {
                        "The text doesn't match. A new challenge has been generated.".into()
                    };
                    return UnlockStep::Done(wrap::<()>(Err(msg.into())));
                }
                let b = match self.block_mut(id) {
                    Ok(b) => b,
                    Err(e) => return UnlockStep::Done(wrap::<()>(Err(e))),
                };
                match scope {
                    UnlockScope::Session => {
                        b.rt.session_unlocked_until = now + SESSION_UNLOCK_GRACE;
                    }
                    UnlockScope::Settings => {
                        b.rt.settings_unlocked_until = now + UNLOCK_GRACE;
                    }
                }
                self.challenges.remove(id);
                self.random_backoff.remove(id);
                self.challenge_requests.remove(id);
                self.runtime_dirty = true;
                UnlockStep::Done(Response::ok(()))
            }
            LockKind::Password => {
                let hash = b.password_hash.clone();
                let mut next = self
                    .p
                    .guesses
                    .get(id)
                    .map(|(_, next)| *next)
                    .unwrap_or_default();
                if next > now + MAX_GUESS_WAIT {
                    next = now + MAX_GUESS_WAIT;
                    if let Some(entry) = self.p.guesses.get_mut(id) {
                        entry.1 = next;
                        self.runtime_dirty = true;
                    }
                }
                if now < next {
                    return UnlockStep::Done(wrap::<()>(Err(format!(
                        "Too many wrong passwords. Try again in {}.",
                        seconds_text(next - now)
                    )
                    .into())));
                }
                if !self.verifying.insert(id.to_string()) {
                    return UnlockStep::Done(wrap::<()>(Err(
                        "Another unlock attempt is already in progress. Try again in a moment."
                            .into(),
                    )));
                }
                UnlockStep::VerifyPassword { hash }
            }
            LockKind::Cooldown => {
                if b.rt.cooldown_unlock_at <= 0.0 {
                    return UnlockStep::Done(wrap::<()>(Err(RequestError::new(
                        ErrorCode::Locked,
                        "Request a cooldown unlock first and wait for the timer to finish.",
                    ))));
                }
                if now < b.rt.cooldown_unlock_at {
                    return UnlockStep::Done(wrap::<()>(Err(RequestError::new(
                        ErrorCode::Locked,
                        format!(
                            "Cooldown unlock is still counting down. Try again in {}.",
                            seconds_text(b.rt.cooldown_unlock_at - now)
                        ),
                    ))));
                }
                if now >= b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW {
                    b.rt.cooldown_unlock_at = 0.0;
                    self.runtime_dirty = true;
                    return UnlockStep::Done(wrap::<()>(Err(RequestError::new(
                        ErrorCode::Locked,
                        "The unlock claim window expired. Request a new cooldown to unlock.",
                    ))));
                }
                match scope {
                    UnlockScope::Session => {
                        b.rt.session_unlocked_until = now + SESSION_UNLOCK_GRACE;
                    }
                    UnlockScope::Settings => {
                        b.rt.settings_unlocked_until = now + UNLOCK_GRACE;
                    }
                }
                b.rt.cooldown_unlock_at = 0.0;
                self.runtime_dirty = true;
                self.plan_dirty = true;
                UnlockStep::Done(Response::ok(()))
            }
            _ => UnlockStep::Done(wrap::<()>(Err(RequestError::new(
                ErrorCode::Locked,
                "This block can't be unlocked",
            )))),
        }
    }

    fn request_cooldown_unlock(&mut self, id: &str, now: f64) -> R<f64> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let b = self.block_mut(id)?;
        if !b.locked(now, &boot) {
            return Err("This block isn't locked".into());
        }
        if b.config.lock != LockKind::Cooldown {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "This block doesn't use a cooldown lock",
            ));
        }
        // Keep an active countdown or claim window intact instead of resetting it.
        if b.rt.cooldown_unlock_at > 0.0 && now < b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW {
            return Ok(b.rt.cooldown_unlock_at);
        }
        let unlock_at = now + b.config.cooldown_minutes as f64 * 60.0;
        b.rt.cooldown_unlock_at = unlock_at;
        self.runtime_dirty = true;
        Ok(unlock_at)
    }

    fn cancel_cooldown_unlock(&mut self, id: &str, _now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        if b.config.lock != LockKind::Cooldown {
            return Err("This block doesn't use a cooldown lock".into());
        }
        b.rt.cooldown_unlock_at = 0.0;
        self.runtime_dirty = true;
        Ok(())
    }

    /// Phase 3 of [`Request::Unlock`]: re-check block state and `password_hash`
    /// after off-lock verification, then update backoff state or unlock.
    pub fn finish_password_unlock(
        &mut self,
        id: &str,
        expected_hash: &str,
        matched: bool,
        scope: UnlockScope,
        now: f64,
    ) -> Response {
        self.follow_zone(now);
        self.finish_password_unlock_synced(id, expected_hash, matched, scope, now)
    }

    /// Same as [`Self::finish_password_unlock`], assuming the caller already
    /// ran [`Self::sync_clock_and_zone`] for `now`.
    pub(crate) fn finish_password_unlock_synced(
        &mut self,
        id: &str,
        expected_hash: &str,
        matched: bool,
        scope: UnlockScope,
        now: f64,
    ) -> Response {
        self.verifying.remove(id);
        let res = self.apply_password_unlock(id, expected_hash, matched, scope, now);
        if res.is_ok() {
            self.runtime_dirty = true;
        }
        wrap(res)
    }

    /// Clean up the in-flight verification marker if verification aborts early.
    pub fn cancel_password_unlock(&mut self, id: &str) {
        self.verifying.remove(id);
    }

    fn apply_password_unlock(
        &mut self,
        id: &str,
        expected_hash: &str,
        matched: bool,
        scope: UnlockScope,
        now: f64,
    ) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let b = self.block_mut(id)?;
        if !b.locked_for(scope, now, &boot) {
            return Ok(());
        }
        if b.config.lock != LockKind::Password {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "This block can't be unlocked",
            ));
        }
        if b.password_hash != expected_hash {
            return Err("Wrong password".into());
        }
        if matched {
            self.p.guesses.remove(id);
            let b = self.block_mut(id)?;
            match scope {
                UnlockScope::Session => {
                    b.rt.session_unlocked_until = now + SESSION_UNLOCK_GRACE;
                }
                UnlockScope::Settings => {
                    b.rt.settings_unlocked_until = now + UNLOCK_GRACE;
                }
            }
            self.challenges.remove(id);
            self.runtime_dirty = true;
            return Ok(());
        }
        let (wrong, _) = self.p.guesses.get(id).copied().unwrap_or_default();
        let wrong = wrong + 1;
        let wait = if wrong < FREE_GUESSES {
            0.0
        } else {
            let doublings = (wrong - FREE_GUESSES).min(16) as i32;
            (FIRST_GUESS_WAIT * 2f64.powi(doublings)).min(MAX_GUESS_WAIT)
        };
        self.p.guesses.insert(id.to_string(), (wrong, now + wait));
        self.runtime_dirty = true;
        let message = if wait > 0.0 {
            format!("Wrong password. Try again in {}.", seconds_text(wait))
        } else {
            "Wrong password".into()
        };
        Err(message.into())
    }

    fn take_break(&mut self, id: &str, minutes: u32, now: f64) -> R<f64> {
        self.check_not_frozen(now)?;
        let b = self.block_mut(id)?;
        if b.config.allowance_minutes == 0 {
            return Err("This block has no break allowance".into());
        }
        if !b.in_window(now) {
            return Err("This block isn't running".into());
        }
        if b.paused(now) {
            return Err("You're already on a break".into());
        }
        let cooldown_until = effective_break_cooldown_until(b, now);
        if cooldown_until > now {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "Wait {} before taking another break.",
                    seconds_text(cooldown_until - now)
                ),
            ));
        }
        let left = b.allowance_left(now);
        if left < MIN_BREAK_CHARGE {
            return Err("You've used today's allowance".into());
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Break, "Taking a break from", now)?;
        let b = self.block_mut(id)?;
        let grant = (minutes.max(1) as f64 * 60.0).min(left);
        let key = today_key(now);
        b.rt.pause_until = now + grant;
        b.rt.pause_grant = grant;
        b.rt.pause_key = key.clone();
        *b.rt.allowance_used.entry(key).or_default() += grant;
        self.runtime_dirty = true;
        self.plan_dirty = true;
        self.sent_warnings
            .retain(|k| !(k.block_id == id && k.kind == WarningKind::BreakEnd));
        Ok(grant)
    }

    fn end_break(&mut self, id: &str, now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        if b.paused(now) {
            let remaining = (b.rt.pause_until - now).max(0.0);
            let refund = if b.rt.pause_grant > 0.0 {
                remaining.min((b.rt.pause_grant - MIN_BREAK_CHARGE).max(0.0))
            } else {
                remaining
            };
            let key = if b.rt.pause_key.is_empty() {
                today_key(now)
            } else {
                b.rt.pause_key.clone()
            };
            let used = b.rt.allowance_used.entry(key).or_default();
            *used = (*used - refund).max(0.0);
            b.rt.pause_until = 0.0;
            b.rt.pause_grant = 0.0;
            b.rt.pause_key.clear();
            if has_break_cooldown(b.config.lock) {
                b.rt.break_cooldown_until =
                    b.rt.break_cooldown_until.max(now + LOCKED_BREAK_COOLDOWN);
            }
            self.runtime_dirty = true;
            self.plan_dirty = true;
            self.sent_warnings
                .retain(|k| !(k.block_id == id && k.kind == WarningKind::BreakEnd));
        }
        Ok(())
    }

    fn check_settings_change(&self, settings: &Settings, now: f64) -> R<()> {
        let boot = &self.boot_id;
        let reasons = settings_weakening(&self.p.settings, settings);
        if !reasons.is_empty() {
            if let Some(b) = self.p.blocks.iter().find(|b| b.settings_locked(now, boot)) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked, so you can't {} right now.",
                        b.config.name,
                        join_human(&reasons)
                    ),
                ));
            }
            if let Some(b) = self.p.blocks.iter().find(|b| b.in_window(now)) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is currently active, so you can't {} right now.",
                        b.config.name,
                        join_human(&reasons)
                    ),
                ));
            }
            if self.p.frozen_until > now {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    "Settings can't be relaxed during a freeze",
                ));
            }
        }
        Ok(())
    }

    fn set_settings(&mut self, settings: Settings, now: f64) -> R<()> {
        let settings = validate_settings(settings).map_err(|e| e.0)?;
        self.check_settings_change(&settings, now)?;
        self.p.settings = settings;
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    fn export_bundle(&self, include_stats: bool, now: f64) -> ExportBundle {
        ExportBundle {
            format_version: EXPORT_FORMAT_VERSION,
            exported_at: Some(now),
            deepwork_version: Some(deepwork_core::VERSION.into()),
            blocks: self
                .p
                .blocks
                .iter()
                .map(|b| ExportBlock {
                    id: Some(b.id.clone()),
                    config: (*b.config).clone(),
                    had_password: !b.password_hash.is_empty(),
                })
                .collect(),
            settings: self.p.settings.clone(),
            stats: include_stats.then(|| self.p.stats.clone()),
        }
    }

    fn export_config_wire(&self, include_stats: bool, now: f64) -> (bool, Vec<u8>) {
        let bundle = self.export_bundle(include_stats, now);
        let wire = serde_json::to_vec(&Response::typed_ok(bundle)).unwrap_or_default();
        if wire.len() + 1 > MAX_IPC_FRAME {
            let err = Response::refusal(
                ErrorCode::InvalidInput,
                format!(
                    "Export exceeds the {} MiB transfer limit. Try exporting without statistics.",
                    MAX_IPC_FRAME >> 20
                ),
            );
            return (false, serde_json::to_vec(&err).unwrap_or_default());
        }
        (true, wire)
    }

    fn import_config(
        &mut self,
        bundle: ExportBundle,
        mode: ImportMode,
        import_stats: bool,
        now: f64,
    ) -> R<ImportReport> {
        if bundle.format_version > EXPORT_FORMAT_VERSION {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!(
                    "This backup was created by a newer version of DeepWork (format {}, this \
                     version reads up to {EXPORT_FORMAT_VERSION}). Update DeepWork before \
                     importing it.",
                    bundle.format_version
                ),
            ));
        }
        if bundle.format_version == 0 {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!("Unsupported backup format version 0 (expected {EXPORT_FORMAT_VERSION})."),
            ));
        }

        let boot = self.boot_id.clone();
        if mode == ImportMode::Replace {
            if let Some(b) = self.p.blocks.iter().find(|b| b.locked(now, &boot)) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!(
                        "“{}” is locked, so you can't replace all blocks right now.",
                        b.config.name
                    ),
                ));
            }
            if self.p.frozen_until > now {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    "Configuration can't be replaced during a freeze.",
                ));
            }
        }

        let settings = validate_settings(bundle.settings).map_err(|e| e.0)?;
        self.check_settings_change(&settings, now)?;

        let mut staged_blocks: Vec<Block> = match mode {
            ImportMode::Merge => self.p.blocks.clone(),
            ImportMode::Replace => Vec::new(),
        };
        let mut report = ImportReport::default();

        for entry in bundle.blocks {
            let match_idx = if mode == ImportMode::Merge {
                entry
                    .id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .and_then(|id| staged_blocks.iter().position(|b| b.id == id))
                    .or_else(|| {
                        staged_blocks
                            .iter()
                            .position(|b| b.config.name.eq_ignore_ascii_case(&entry.config.name))
                    })
            } else {
                None
            };

            let mut cfg = entry.config;
            let keep_existing_password = match_idx.is_some_and(|idx| {
                cfg.lock == LockKind::Password && !staged_blocks[idx].password_hash.is_empty()
            });

            if cfg.lock == LockKind::Password && !keep_existing_password {
                cfg.lock = LockKind::None;
                if cfg.protect_until > 0.0 {
                    cfg.protect_until = 0.0;
                }
                let display_name = if cfg.name.trim().is_empty() {
                    "Unnamed block"
                } else {
                    cfg.name.trim()
                };
                report.warnings.push(format!(
                    "“{display_name}” used a password lock, which is not included in backups. \
                     It was imported without a lock — set a new password in the block editor."
                ));
            } else if cfg.protect_until > 0.0 && cfg.protect_until <= now {
                cfg.protect_until = 0.0;
            }

            let new_cfg = validate_config_at(cfg, now).map_err(|e| e.0)?;
            check_protection(&new_cfg, now)?;

            if let Some(idx) = match_idx {
                let old_lock = staged_blocks[idx].config.lock;
                let old_website_mode = staged_blocks[idx].config.website_mode;
                let old_app_mode = staged_blocks[idx].config.app_mode;
                self.check_supported(
                    &new_cfg,
                    Some(old_lock),
                    Some(old_website_mode),
                    Some(old_app_mode),
                )?;

                if *staged_blocks[idx].config == new_cfg {
                    report.blocks_skipped += 1;
                    continue;
                }

                if staged_blocks[idx].settings_locked(now, &boot) {
                    let reasons = weakening_reasons(&staged_blocks[idx].config, &new_cfg, false);
                    if !reasons.is_empty() {
                        let allowed_edits = match (
                            staged_blocks[idx].config.website_mode,
                            staged_blocks[idx].config.app_mode,
                        ) {
                            (WebsiteMode::Block, AppMode::Block) => {
                                "You can still add websites, apps or schedule time."
                            }
                            (WebsiteMode::Block, AppMode::Allow) => {
                                "You can still add websites or schedule time, or remove allowed apps."
                            }
                            (WebsiteMode::Allow, AppMode::Block) => {
                                "You can still add apps or schedule time, or remove allowed websites."
                            }
                            (WebsiteMode::Allow, AppMode::Allow) => {
                                "You can still add schedule time, or remove allowed websites or apps."
                            }
                        };
                        return Err(RequestError::new(
                            ErrorCode::Locked,
                            format!(
                                "“{}” is locked, so you can't {}. {allowed_edits}",
                                staged_blocks[idx].config.name,
                                join_human(&reasons)
                            ),
                        ));
                    }
                }

                let b = &mut staged_blocks[idx];
                if new_cfg.lock != LockKind::Password {
                    b.password_hash.clear();
                }
                if new_cfg.protect_until > now && new_cfg.protect_until != b.config.protect_until {
                    b.rt.protect_boot_id = boot.clone();
                }
                if let Some((start, _)) = b.window(now) {
                    let same = (b.config.break_every, b.config.break_length)
                        == (new_cfg.break_every, new_cfg.break_length);
                    b.rt.cycle_start = if !same {
                        now
                    } else if (start..=now).contains(&b.rt.cycle_start) {
                        b.rt.cycle_start
                    } else {
                        start
                    };
                }
                b.config = Arc::new(new_cfg);
                report.blocks_updated += 1;
            } else {
                self.check_supported(&new_cfg, None, None, None)?;
                let mut b = Block::new(new_cfg);
                if b.config.protect_until > now {
                    b.rt.protect_boot_id = boot.clone();
                }
                staged_blocks.push(b);
                report.blocks_added += 1;
            }
        }

        if staged_blocks.len() > MAX_BLOCKS {
            return Err(format!(
                "There can be at most {MAX_BLOCKS} blocks (import would result in {})",
                staged_blocks.len()
            )
            .into());
        }

        let total_websites: usize = staged_blocks
            .iter()
            .map(|b| b.config.websites.len() + b.config.website_exceptions.len())
            .sum();
        if total_websites > MAX_TOTAL_WEBSITES {
            return Err(format!(
                "All blocks together can hold at most {MAX_TOTAL_WEBSITES} websites \
                 (import would bring the total to {total_websites})"
            )
            .into());
        }

        // Combined hardcore schedule check across the entire resulting block set.
        let mut hardcore_minutes = BTreeSet::new();
        for b in &staged_blocks {
            if b.config.lock == LockKind::Hardcore && b.config.schedule_enabled {
                hardcore_minutes.extend(schedule_minutes(&b.config.schedule));
            }
        }
        if hardcore_minutes.len() >= WEEK_MINUTES as usize {
            return Err(
                "Hardcore schedules must leave some time free every week, so \
                 administrator rights come back now and then (e.g. for updates)"
                    .into(),
            );
        }

        // Hardcore duration check for any resulting hardcore block active right now.
        for b in &staged_blocks {
            if b.config.lock == LockKind::Hardcore
                && let Some((start, end)) = b.hardcore_until(now).and_then(|_| b.window(now))
            {
                let prev_end = self
                    .p
                    .blocks
                    .iter()
                    .find(|old| old.id == b.id)
                    .and_then(|old| old.hardcore_until(now))
                    .unwrap_or(0.0);
                if end > prev_end {
                    self.check_hardcore_length(&b.config.name, start, end, now)?;
                }
            }
        }

        let staged_stats = if import_stats {
            if let Some(imported) = bundle.stats {
                for (date, day) in &imported {
                    if !day.focus_seconds.is_finite() || day.focus_seconds < 0.0 {
                        return Err(RequestError::new(
                            ErrorCode::InvalidInput,
                            format!("Invalid focus_seconds for stats date “{date}”"),
                        ));
                    }
                }
                match mode {
                    ImportMode::Replace => {
                        report.stats_days_merged = imported.len();
                        Some(imported)
                    }
                    ImportMode::Merge => {
                        let mut merged = self.p.stats.clone();
                        for (date, imp) in imported {
                            merged
                                .entry(date)
                                .and_modify(|cur| {
                                    cur.focus_seconds = cur.focus_seconds.max(imp.focus_seconds);
                                    cur.blocked_apps = cur.blocked_apps.max(imp.blocked_apps);
                                    for (app, count) in &imp.apps {
                                        let entry = cur.apps.entry(app.clone()).or_default();
                                        *entry = (*entry).max(*count);
                                    }
                                    cur.blocked_websites =
                                        cur.blocked_websites.max(imp.blocked_websites);
                                    for (site, count) in &imp.websites {
                                        let entry = cur.websites.entry(site.clone()).or_default();
                                        *entry = (*entry).max(*count);
                                    }
                                })
                                .or_insert(imp);
                            report.stats_days_merged += 1;
                        }
                        Some(merged)
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        // All validations succeeded — commit atomically.
        self.order_locked_sites(now);
        self.p.blocks = staged_blocks;
        self.p.settings = settings;
        report.settings_applied = true;
        if let Some(stats) = staged_stats {
            self.p.stats = stats;
        }
        self.block_counts = self
            .p
            .blocks
            .iter()
            .map(|b| {
                (
                    b.id.clone(),
                    (
                        b.config.effective_websites().len(),
                        b.config.effective_apps().len(),
                    ),
                )
            })
            .collect();
        self.compiled_schedules = self
            .p
            .blocks
            .iter()
            .map(|b| (b.id.clone(), CompiledSchedule::new(&b.config.schedule)))
            .collect();
        if mode == ImportMode::Replace {
            self.challenges.clear();
            self.p.guesses.clear();
            self.verifying.clear();
        } else {
            self.p.guesses.retain(|id, _| {
                self.p
                    .blocks
                    .iter()
                    .any(|b| b.id == *id && b.config.lock == LockKind::Password)
            });
        }
        self.order_locked_sites(now);
        self.bump_config_version();
        self.plan_dirty = true;
        self.config_dirty = true;
        self.runtime_dirty = true;
        Ok(report)
    }

    fn freeze(&mut self, minutes: u32, now: f64) -> R<()> {
        if !self.caps.freeze {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("Freeze isn't available on {} yet", self.caps.os),
            ));
        }
        if minutes == 0 || minutes > MAX_FREEZE_MINUTES {
            return Err("Freeze for between 1 minute and 12 hours".into());
        }
        self.p.frozen_until = self.p.frozen_until.max(now + minutes as f64 * 60.0);
        self.runtime_dirty = true;
        self.plan_dirty = true;
        self.push_event(
            now,
            "frozen",
            "Frozen".into(),
            "Your computer will stay locked until the timer ends.".into(),
        );
        Ok(())
    }
}

/// When a block currently on a manual or pomodoro break is scheduled to resume.
fn break_resume_time(b: &Block, now: f64, window: Option<(f64, f64)>) -> Option<f64> {
    let manual = b.paused(now).then_some(b.rt.pause_until);
    let pomodoro = b
        .pomodoro_for_window(now, window)
        .and_then(|(on_break, left)| on_break.then_some(now + left));
    match (manual, pomodoro) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// Iterate a block's effective denied websites without allocating an
/// intermediate `BTreeSet<String>`.
fn visit_effective_websites(cfg: &BlockConfig, mut f: impl FnMut(&str)) {
    let exceptions: Option<HashSet<&str>> = (cfg.website_mode == WebsiteMode::Block
        && !cfg.website_exceptions.is_empty())
    .then(|| cfg.website_exceptions.iter().map(String::as_str).collect());
    let excluded = |w: &str| {
        exceptions
            .as_ref()
            .is_some_and(|ex| domain_matches_set(w, ex))
    };
    if cfg.website_mode == WebsiteMode::Block {
        for w in &cfg.websites {
            if !excluded(w.as_str()) {
                f(w.as_str());
            }
        }
    }
    for l in cfg.effective_lists() {
        if cfg.lock == LockKind::Hardcore && l.id == HARDCORE_LIST {
            for &w in l.websites {
                f(w);
            }
        } else {
            for &w in l.websites {
                if !excluded(w) {
                    f(w);
                }
            }
        }
    }
}

fn next_enforcement_start(
    b: &Block,
    compiled: Option<&CompiledSchedule>,
    now: f64,
    zone: &TimeZone,
    mow: f64,
    window: Option<(f64, f64)>,
    blocks_nothing: bool,
) -> Option<(WarningKind, f64)> {
    if blocks_nothing {
        return None;
    }
    if let Some((_, window_end)) = window {
        let paused = b.paused(now);
        let pomo = b.pomodoro_for_window(now, window);
        let on_break = paused || pomo.is_some_and(|p| p.0);
        if !on_break {
            return None;
        }
        let pause_end = paused.then_some(b.rt.pause_until);
        let pomo_end = pomo.and_then(|(in_break, secs)| in_break.then_some(now + secs));
        let mut resume_at = match (pause_end, pomo_end) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return None,
        };
        if resume_at < window_end
            && let Some((true, secs)) = b.pomodoro_for_window(resume_at, window)
            && secs > 0.0
        {
            resume_at += secs;
        }
        if resume_at < window_end {
            return Some((WarningKind::BreakEnd, resume_at));
        }
        let next = match compiled {
            Some(c) => b.next_sched_start_compiled_in(window_end, c, zone)?,
            None => b.next_sched_start_in(window_end, zone)?,
        };
        if b.rt.pause_until > next {
            return None;
        }
        return Some((WarningKind::Schedule, next));
    }
    let next = match compiled {
        Some(c) => b.next_sched_start_at(now, c, mow, zone)?,
        None => b.next_sched_start_in(now, zone)?,
    };
    if b.rt.pause_until > next {
        return None;
    }
    Some((WarningKind::Schedule, next))
}

fn order_locked_sites_inner(
    p: &mut Persisted,
    config_dirty: &mut bool,
    mut is_locked: impl FnMut(&Block) -> bool,
) {
    let Persisted {
        blocks,
        lock_order,
        next_lock_order,
        ..
    } = p;
    let mut locked_sites: HashSet<String> = HashSet::new();
    let mut new_locked: Vec<String> = Vec::new();
    for b in blocks.iter() {
        if !is_locked(b) {
            continue;
        }
        new_locked.clear();
        visit_effective_websites(&b.config, |site| {
            if !lock_order.contains_key(site) {
                new_locked.push(site.to_string());
            }
            locked_sites.insert(site.to_string());
        });
        if let Some(allowed) = b.config.allowed_websites() {
            for site in allowed {
                if !lock_order.contains_key(site.as_str()) {
                    new_locked.push(site.clone());
                }
                locked_sites.insert(site.clone());
            }
        }
        if !new_locked.is_empty() {
            new_locked.sort_unstable();
            new_locked.dedup();
            let map = Arc::make_mut(lock_order);
            for site in &new_locked {
                map.insert(site.clone(), *next_lock_order);
                *next_lock_order += 1;
            }
            *config_dirty = true;
        }
    }
    if lock_order
        .keys()
        .any(|site| !locked_sites.contains(site.as_str()))
    {
        let map = Arc::make_mut(lock_order);
        map.retain(|site, _| locked_sites.contains(site.as_str()));
        if map.is_empty() {
            *next_lock_order = 0;
        }
        *config_dirty = true;
    } else if lock_order.is_empty() && *next_lock_order != 0 {
        *next_lock_order = 0;
        *config_dirty = true;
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

fn format_site_block_body(meta: Option<&BlockMeta>, now: f64) -> String {
    let Some(m) = meta else {
        return "Blocked by DeepWork.".into();
    };
    let mut parts = vec![format!("Blocked by “{}”", m.block_name)];
    if let Some(until) = m.unblock_at.filter(|&u| u > now) {
        let rem = format_duration(until - now);
        let at = format_time(until);
        if at.is_empty() {
            parts.push(format!("unblocks in {rem}"));
        } else {
            parts.push(format!("unblocks in {rem} ({at})"));
        }
    }
    if m.break_available {
        parts.push("break available".into());
    }
    parts.join(" · ")
}

fn active_exit_cooldown_for_window(
    b: &Block,
    now: f64,
    in_window: bool,
) -> Option<(ExitCooldownAction, f64)> {
    if !in_window {
        return None;
    }
    b.rt.exit_cooldowns
        .iter()
        .filter(|&(_, &until)| until > 0.0 && now <= until + EXIT_COOLDOWN_GRACE)
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(&action, &until)| (action, until))
}

/// Serialize an `ok` response payload directly to newline-delimited JSON wire bytes.
pub(crate) fn encode_ok_wire<T: Serialize>(v: T) -> Vec<u8> {
    let mut out = serde_json::to_vec(&Response::typed_ok(v)).unwrap_or_default();
    out.push(b'\n');
    out
}

/// Remove and return a non-empty password from requests that carry one,
/// clearing the field to `None` even when it was `Some("")`.
pub(crate) fn take_non_empty_password(req: &mut Request) -> Option<String> {
    match req {
        Request::CreateBlock { password, .. } | Request::UpdateBlock { password, .. } => {
            password.take().filter(|p| !p.is_empty())
        }
        _ => None,
    }
}

#[derive(Serialize)]
struct BlockStatusWire<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    config: Option<&'a BlockConfig>,
    has_password: bool,
    active: bool,
    enforcing: bool,
    locked: bool,
    session_locked: bool,
    settings_locked: bool,
    on_break: bool,
    paused: bool,
    session_until: f64,
    window_start: Option<f64>,
    window_end: Option<f64>,
    pause_until: f64,
    break_cooldown_until: f64,
    pomodoro: Option<(bool, f64)>,
    allowance_left: f64,
    lock_reason: Option<LockKind>,
    protected: bool,
    effective_website_count: usize,
    effective_app_count: usize,
    cooldown_unlock_at: f64,
    cooldown_claim_until: f64,
    undo_grace_until: f64,
    exit_cooldown_until: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_cooldown_action: Option<ExitCooldownAction>,
}

#[derive(Serialize)]
struct StatusWire<'a> {
    version: &'static str,
    now: f64,
    frozen_until: f64,
    blocks: Vec<BlockStatusWire<'a>>,
    settings: &'a Settings,
    net: &'a NetStatus,
    hardcore: &'a HardcoreStatus,
    capabilities: &'a Capabilities,
    config_version: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    configs_omitted: bool,
}

#[cfg(test)]
impl From<BlockStatusWire<'_>> for BlockStatus {
    fn from(wire: BlockStatusWire<'_>) -> Self {
        let BlockStatusWire {
            id,
            config,
            has_password,
            active,
            enforcing,
            locked,
            session_locked,
            settings_locked,
            on_break,
            paused,
            session_until,
            window_start,
            window_end,
            pause_until,
            break_cooldown_until,
            pomodoro,
            allowance_left,
            lock_reason,
            protected,
            effective_website_count,
            effective_app_count,
            cooldown_unlock_at,
            cooldown_claim_until,
            undo_grace_until,
            exit_cooldown_until,
            exit_cooldown_action,
        } = wire;
        Self {
            id: id.to_owned(),
            config: config.cloned().unwrap_or_default(),
            has_password,
            active,
            enforcing,
            locked,
            session_locked,
            settings_locked,
            on_break,
            paused,
            session_until,
            window_start,
            window_end,
            pause_until,
            break_cooldown_until,
            pomodoro,
            allowance_left,
            lock_reason,
            protected,
            effective_website_count,
            effective_app_count,
            cooldown_unlock_at,
            cooldown_claim_until,
            undo_grace_until,
            exit_cooldown_until,
            exit_cooldown_action,
        }
    }
}

#[cfg(test)]
impl From<StatusWire<'_>> for Status {
    fn from(wire: StatusWire<'_>) -> Self {
        let StatusWire {
            version,
            now,
            frozen_until,
            blocks,
            settings,
            net,
            hardcore,
            capabilities,
            config_version,
            configs_omitted,
        } = wire;
        Self {
            version: version.into(),
            now,
            frozen_until,
            blocks: blocks.into_iter().map(BlockStatus::from).collect(),
            settings: settings.clone(),
            net: net.clone(),
            hardcore: hardcore.clone(),
            capabilities: capabilities.clone(),
            config_version,
            configs_omitted,
        }
    }
}

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::custom_list::CustomList;
use super::lock::{
    COOLDOWN_CLAIM_MAX_EXTENSIONS, COOLDOWN_CLAIM_MAX_LIFETIME, COOLDOWN_CLAIM_WINDOW,
    DEFAULT_COOLDOWN_MINUTES, EXIT_COOLDOWN_GRACE, EXIT_COOLDOWN_MAX_EXTENSIONS,
    EXIT_COOLDOWN_MAX_LIFETIME, ExitCooldownAction, HARDCORE_LIST, LockKind, random_text,
};
use super::schedule::{
    Window, merged, next_schedule_window, schedule_window, today_key, usage_period,
};
use super::validation::{
    domain_matches_set, is_bare_domain_rule, is_path_or_wildcard_rule, pomodoro_weakened,
    website_rule_covered_by, website_rule_host,
};
use crate::is_default;
/// What a block's own website rules mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebsiteMode {
    /// Block the websites on the list (plus included filter lists, minus
    /// non-hardcore exceptions).
    #[default]
    Block,
    /// Block every website except those on the list. Websites of included
    /// filter lists stay blocked even if the list allows them.
    Allow,
}

/// What a block's own app rules mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppMode {
    /// Close the apps on the list.
    #[default]
    Block,
    /// Close every app except those on the list. Apps of included filter
    /// lists stay blocked even if the list allows them.
    Allow,
}

/// Upper limit for a block's own websites (imports can be large).
pub const MAX_WEBSITES: usize = 20_000;
/// Maximum number of extension-enforced URL patterns (or pattern exceptions) per block.
pub const MAX_URL_PATTERNS: usize = 250;
/// Maximum character length of a single extension-enforced URL pattern.
pub const MAX_URL_PATTERN_LEN: usize = 256;
pub const MAX_APPS: usize = 2_000;
pub const MAX_WINDOW_TITLES: usize = 500;
/// Default usage quota reset interval (1440 minutes = daily midnight reset).
pub const DEFAULT_USAGE_LIMIT_PERIOD_MINUTES: u32 = 24 * 60;
/// Minimum supported fixed usage quota reset interval (1 minute).
pub const MIN_USAGE_LIMIT_PERIOD_MINUTES: u32 = 1;
/// Maximum supported fixed usage quota reset interval (30 days in minutes).
pub const MAX_USAGE_LIMIT_PERIOD_MINUTES: u32 = 30 * 24 * 60;
/// Maximum number of pending one-off scheduled sessions stored per block.
pub const MAX_ONE_OFF_SESSIONS: usize = 64;
/// Maximum duration of a single manual block session (30 days).
pub const MAX_SESSION_MINUTES: u32 = 60 * 24 * 30;
/// Maximum duration of a screen freeze (12 hours).
pub const MAX_FREEZE_MINUTES: u32 = 60 * 12;
/// Maximum character length of a block name enforced by validation.
pub const MAX_BLOCK_NAME_CHARS: usize = 80;
/// Maximum character length of a custom block message or motivational quote.
pub const MAX_BLOCK_MESSAGE_CHARS: usize = 300;
/// Maximum character length of a redirect URL.
pub const MAX_REDIRECT_URL_CHARS: usize = 2048;
/// Maximum Pomodoro interval or break duration (24 hours in minutes).
pub const MAX_POMODORO_MINUTES: u32 = 24 * 60;
/// Maximum focus cycles before a long break.
pub const MAX_LONG_BREAK_EVERY: u32 = 100;

/// Current phase of a Pomodoro cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PomodoroPhase {
    Focus,
    ShortBreak,
    LongBreak,
}

impl PomodoroPhase {
    pub fn is_break(self) -> bool {
        !matches!(self, Self::Focus)
    }
}

/// Detailed live state of a Pomodoro schedule.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PomodoroDetail {
    pub phase: PomodoroPhase,
    pub seconds_until_switch: f64,
    /// Total duration in seconds of the active break (`0.0` during focus).
    pub break_total_seconds: f64,
    /// 1-based cycle index (`1..=cycles_per_long_break` when long breaks are
    /// enabled, or unbounded 1-based cycle count when long breaks are off).
    pub cycle: u32,
    /// Configured focus cycles before a long break (`0` when long breaks are off).
    pub cycles_per_long_break: u32,
}

/// Pomodoro rhythm parameters for a block or an ad-hoc manual session override.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PomodoroOverride {
    /// Focus minutes before a break (`0` = Pomodoro disabled).
    pub break_every: u32,
    /// Short break minutes (`0` = Pomodoro disabled).
    pub break_length: u32,
    /// Long break minutes after `long_break_every` focus cycles (`0` = long breaks off).
    pub long_break_length: u32,
    /// Focus cycles before a long break (`0` = long breaks off).
    pub long_break_every: u32,
}

impl PomodoroOverride {
    /// No automatic breaks.
    pub fn disabled() -> Self {
        Self::default()
    }

    pub fn is_enabled(self) -> bool {
        self.break_every > 0 && self.break_length > 0
    }

    pub fn has_long_breaks(self) -> bool {
        self.is_enabled() && self.long_break_length > 0 && self.long_break_every > 0
    }

    /// The same with every value within the limits of a block's settings.
    pub fn sanitized(self) -> Self {
        Self {
            break_every: self.break_every.min(MAX_POMODORO_MINUTES),
            break_length: self.break_length.min(MAX_POMODORO_MINUTES),
            long_break_length: self.long_break_length.min(MAX_POMODORO_MINUTES),
            long_break_every: self.long_break_every.min(MAX_LONG_BREAK_EVERY),
        }
    }
}

pub const COLORS: &[&str] = &[
    "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple",
];

/// The colour the fewest blocks use, so that new blocks are easy to tell apart.
pub fn least_used_color<'a>(used: impl IntoIterator<Item = &'a str>) -> &'static str {
    let used: Vec<&str> = used.into_iter().collect();
    let count = |color: &&&str| used.iter().filter(|c| c == color).count();
    COLORS.iter().min_by_key(count).copied().unwrap_or("blue")
}

/// User-editable settings of a block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockConfig {
    pub name: String,
    pub color: String,
    /// Websites to block, or with [`WebsiteMode::Allow`] the only ones allowed.
    pub websites: Vec<String>,
    pub website_mode: WebsiteMode,
    /// Domains excluded from this block's effective deny set in [`WebsiteMode::Block`].
    /// Never excludes domains from [`HARDCORE_LIST`] on hardcore blocks.
    pub website_exceptions: Vec<String>,
    /// Extension-enforced URL patterns (regex `/pattern/` or host-keyword wildcards
    /// such as `*gambling*`). Never written to `/etc/hosts`, SNI filters, or browser
    /// enterprise policies.
    #[serde(skip_serializing_if = "is_default")]
    pub url_patterns: Vec<String>,
    /// Extension-enforced URL pattern exceptions overriding [`Self::url_patterns`].
    #[serde(skip_serializing_if = "is_default")]
    pub url_pattern_exceptions: Vec<String>,
    /// Apps to block, or with [`AppMode::Allow`] the only ones allowed.
    pub apps: Vec<String>,
    pub app_mode: AppMode,
    /// Wildcard patterns (case-insensitive, `*` matches any characters) for
    /// visible top-level window titles to politely close.
    pub window_titles: Vec<String>,
    /// Ids of built-in filter lists (see [`crate::lists`]).
    pub lists: Vec<String>,
    /// `[start, end)` ranges in minutes of the week, Monday 00:00 = 0.
    pub schedule: Vec<[u32; 2]>,
    pub schedule_enabled: bool,
    /// Sorted, non-overlapping `[start_ts, end_ts]` Unix timestamp pairs for
    /// one-off scheduled sessions.
    #[serde(skip_serializing_if = "is_default")]
    pub one_off_sessions: Vec<[f64; 2]>,
    // Blocks without this field are older than locks.
    #[serde(default)]
    pub lock: LockKind,
    pub random_length: u32,
    /// Minutes to wait before a [`LockKind::Cooldown`] unlock can be confirmed.
    pub cooldown_minutes: u32,
    /// Minutes per day the block may be paused.
    pub allowance_minutes: u32,
    /// Whether automatic usage metering and enforcement is enabled.
    pub usage_limit_enabled: bool,
    /// Usage quota in minutes per reset period before the block enforces until
    /// the next period boundary (0 = off).
    pub usage_limit_minutes: u32,
    /// Fixed usage quota reset period in minutes (default 1440 = daily midnight reset).
    #[serde(skip_serializing_if = "is_daily")]
    pub usage_limit_period_minutes: u32,
    /// Pomodoro: focus minutes before a break (0 = off).
    pub break_every: u32,
    /// Pomodoro: break minutes.
    pub break_length: u32,
    /// Pomodoro: long break minutes after `long_break_every` focus cycles (0 = off).
    pub long_break_length: u32,
    /// Pomodoro: focus cycles before a long break (0 = off).
    pub long_break_every: u32,
    /// Settings cannot be weakened before this timestamp.
    pub protect_until: f64,
    /// Optional per-block custom message shown on HTTP block pages and HTTPS notifications.
    #[serde(skip_serializing_if = "is_default")]
    pub block_message: String,
    /// Optional per-block HTTP/HTTPS redirect URL for blocked plain HTTP requests.
    #[serde(skip_serializing_if = "is_default")]
    pub redirect_url: String,
}

impl Default for BlockConfig {
    fn default() -> Self {
        Self {
            name: "New block".into(),
            color: "blue".into(),
            websites: vec![],
            website_mode: WebsiteMode::Block,
            website_exceptions: vec![],
            url_patterns: vec![],
            url_pattern_exceptions: vec![],
            apps: vec![],
            app_mode: AppMode::Block,
            window_titles: vec![],
            lists: vec![],
            schedule: vec![],
            schedule_enabled: false,
            one_off_sessions: vec![],
            lock: LockKind::Random,
            random_length: 32,
            cooldown_minutes: DEFAULT_COOLDOWN_MINUTES,
            allowance_minutes: 0,
            usage_limit_enabled: false,
            usage_limit_minutes: 0,
            usage_limit_period_minutes: DEFAULT_USAGE_LIMIT_PERIOD_MINUTES,
            break_every: 0,
            break_length: 0,
            long_break_length: 0,
            long_break_every: 0,
            protect_until: 0.0,
            block_message: String::new(),
            redirect_url: String::new(),
        }
    }
}

impl BlockConfig {
    /// Pomodoro rhythm configured on this block.
    pub fn pomodoro_config(&self) -> PomodoroOverride {
        PomodoroOverride {
            break_every: self.break_every,
            break_length: self.break_length,
            long_break_length: self.long_break_length,
            long_break_every: self.long_break_every,
        }
    }

    /// How often the usage limit starts over: every day if nothing is set, and
    /// always within the supported range.
    pub fn effective_usage_limit_period_minutes(&self) -> u32 {
        match self.usage_limit_period_minutes {
            0 => DEFAULT_USAGE_LIMIT_PERIOD_MINUTES,
            minutes => minutes.clamp(
                MIN_USAGE_LIMIT_PERIOD_MINUTES,
                MAX_USAGE_LIMIT_PERIOD_MINUTES,
            ),
        }
    }

    /// [`Self::effective_websites_with`] without lists of the user's own.
    pub fn effective_websites(&self) -> BTreeSet<String> {
        self.effective_websites_with(&[])
    }

    /// Websites this block denies (see [`Self::denied_websites`]).
    pub fn effective_websites_with(&self, custom_lists: &[CustomList]) -> BTreeSet<String> {
        self.denied_websites(custom_lists)
            .map(|(site, _)| site.to_string())
            .collect()
    }

    /// Websites this block denies: its own in [`WebsiteMode::Block`], then
    /// those of the included built-in and custom lists, without the exceptions.
    /// Tells whether a website is one of the block's own.
    ///
    /// On hardcore blocks nothing is excepted from [`HARDCORE_LIST`].
    pub fn denied_websites<'a>(
        &'a self,
        custom_lists: &'a [CustomList],
    ) -> impl Iterator<Item = (&'a str, bool)> + 'a {
        let blocks = self.website_mode == WebsiteMode::Block;
        let exceptions = if blocks {
            &self.website_exceptions[..]
        } else {
            &[]
        };
        let domains: HashSet<&str> = exceptions
            .iter()
            .filter(|w| is_bare_domain_rule(w))
            .map(String::as_str)
            .collect();
        let excepted = move |site: &str| {
            !exceptions.is_empty()
                && (domain_matches_set(website_rule_host(site), &domains)
                    || is_path_or_wildcard_rule(site)
                        && exceptions.iter().any(|e| {
                            is_path_or_wildcard_rule(e) && website_rule_covered_by(site, e)
                        }))
        };
        let own = if blocks { &self.websites[..] } else { &[] };
        let built_in = self.effective_lists().into_iter().flat_map(|list| {
            let strict = self.lock == LockKind::Hardcore && list.id == HARDCORE_LIST;
            list.websites.iter().map(move |site| (*site, false, strict))
        });
        let custom = self
            .lists
            .iter()
            .filter_map(|id| custom_lists.iter().find(|c| c.id == *id));
        let custom =
            custom.flat_map(|c| c.websites.iter().map(|site| (site.as_str(), false, false)));
        let all = own
            .iter()
            .map(|site| (site.as_str(), true, false))
            .chain(built_in)
            .chain(custom);
        all.filter(move |&(site, _, strict)| strict || !excepted(site))
            .map(|(site, own, _)| (site, own))
    }

    /// With [`WebsiteMode::Allow`], the only websites that may be reached
    /// (those of [`Self::effective_websites`] stay blocked all the same).
    pub fn allowed_websites(&self) -> Option<&[String]> {
        (self.website_mode == WebsiteMode::Allow).then_some(&self.websites[..])
    }

    /// Rules of the apps this block closes by name: its own (unless they are
    /// the allowed ones) plus those of every included filter list
    /// (deduplicated, ignoring case).
    pub fn effective_apps(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let own = if self.app_mode == AppMode::Block {
            &self.apps[..]
        } else {
            &[]
        };
        let lists = self.effective_lists().into_iter();
        let listed = lists.flat_map(|l| l.apps.iter().map(|a| a.rule.to_string()));
        own.iter()
            .cloned()
            .chain(listed)
            .filter(|a| seen.insert(a.to_lowercase()))
            .collect()
    }

    /// The apps of [`BlockConfig::effective_apps`] as people count them: an
    /// app that needs several rules is one app, and apps of filter lists that
    /// don't exist on `os` are left out.
    pub fn counted_apps(&self, os: crate::lists::TargetOs) -> BTreeSet<String> {
        let lists = self.effective_lists();
        let mut counted: BTreeSet<String> = lists
            .iter()
            .flat_map(|l| l.counted_apps(os))
            .map(str::to_lowercase)
            .collect();
        if self.app_mode == AppMode::Block {
            let in_lists: BTreeSet<String> = lists
                .iter()
                .flat_map(|l| l.apps_for(os))
                .map(|a| a.rule.to_lowercase())
                .collect();
            let own = self.apps.iter().map(|a| a.to_lowercase());
            counted.extend(own.filter(|a| !in_lists.contains(a)));
        }
        counted
    }

    /// How many website rules the block has itself.
    pub fn website_rules(&self) -> usize {
        self.websites.len() + self.website_exceptions.len()
    }

    /// How many websites and apps this block covers on this computer.
    pub fn counts(&self, custom_lists: &[CustomList]) -> (usize, usize) {
        let apps = self.counted_apps(crate::lists::TargetOs::current());
        (self.effective_websites_with(custom_lists).len(), apps.len())
    }

    /// With [`AppMode::Allow`], the rules of the only apps that may run
    /// (apps of [`BlockConfig::effective_apps`] are closed all the same).
    pub fn allowed_apps(&self) -> Option<&[String]> {
        (self.app_mode == AppMode::Allow).then_some(&self.apps[..])
    }

    /// Included filter lists, plus the VPN list for hardcore blocks.
    pub fn effective_lists(&self) -> Vec<&'static crate::lists::FilterList> {
        let mut ids: Vec<&str> = self.lists.iter().map(String::as_str).collect();
        if self.lock == LockKind::Hardcore && !ids.contains(&HARDCORE_LIST) {
            ids.push(HARDCORE_LIST);
        }
        ids.into_iter().filter_map(crate::lists::get).collect()
    }

    pub fn blocks_nothing_with(&self, custom_lists: &[CustomList]) -> bool {
        self.allowed_websites().is_none()
            && self.allowed_apps().is_none()
            && self.window_titles.is_empty()
            && self.url_patterns.is_empty()
            && self.effective_apps().is_empty()
            && self.denied_websites(custom_lists).next().is_none()
    }

    /// A copy for a new block: with all rules, the weekly schedule and the lock,
    /// but without planned sessions and the "protect until" date.
    pub fn duplicate<'a>(&self, existing_names: impl IntoIterator<Item = &'a str>) -> Self {
        self.duplicate_with_name(unique_copy_name(&self.name, existing_names))
    }

    /// [`Self::duplicate`] with a name of the user's choice.
    pub fn duplicate_with_name(&self, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            one_off_sessions: vec![],
            protect_until: 0.0,
            ..self.clone()
        }
    }
}

/// Sorts planned sessions, joins those that touch or overlap, and drops invalid ones.
pub fn normalize_one_off_sessions(sessions: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let valid = |s: &[f64; 2]| s[0] > 0.0 && s[1] > s[0] && s[1].is_finite();
    merged(sessions.iter().copied().filter(valid).collect())
}

/// A name for a copy of `base` that isn't taken yet (ignoring case): with
/// ` (Copy)`, ` (Copy 2)` and so on after it. Long names are cut before that,
/// so that validation doesn't cut off what makes the copy's name different.
pub fn unique_copy_name<'a>(
    base: &str,
    existing_names: impl IntoIterator<Item = &'a str>,
) -> String {
    let existing: HashSet<String> = existing_names
        .into_iter()
        .map(|n| n.trim().to_lowercase())
        .collect();
    let base = if base.trim().is_empty() {
        "Untitled block"
    } else {
        base.trim()
    };
    let mut suffix = " (Copy)".to_string();
    for n in 2.. {
        let prefix: String = base
            .chars()
            .take(MAX_BLOCK_NAME_CHARS - suffix.len())
            .collect();
        let name = format!("{}{suffix}", prefix.trim_end());
        if !existing.contains(&name.to_lowercase()) {
            return name;
        }
        suffix = format!(" (Copy {n})");
    }
    unreachable!("there is always a free number")
}

/// Waiting time before an action on a running block without a lock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "StoredExitCooldown")]
pub struct ExitCooldown {
    /// When the wait is (or was last) over.
    pub until: f64,
    /// When the first wait was over: limits how long it can be extended.
    pub first_ready_at: f64,
    /// How often the time to act was extended.
    pub extensions: u32,
}

/// Old versions stored just the time at which the wait is over.
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredExitCooldown {
    Until(f64),
    Full {
        until: f64,
        #[serde(default)]
        first_ready_at: f64,
        #[serde(default)]
        extensions: u32,
    },
}

impl From<StoredExitCooldown> for ExitCooldown {
    fn from(stored: StoredExitCooldown) -> Self {
        match stored {
            StoredExitCooldown::Full {
                until,
                first_ready_at,
                extensions,
            } if first_ready_at > 0.0 => Self {
                until,
                first_ready_at,
                extensions,
            },
            StoredExitCooldown::Full {
                until, extensions, ..
            } => Self {
                extensions,
                ..Self::new(until)
            },
            StoredExitCooldown::Until(until) => Self::new(until),
        }
    }
}

impl ExitCooldown {
    /// A new wait until `until`.
    pub const fn new(until: f64) -> Self {
        Self {
            until,
            first_ready_at: until,
            extensions: 0,
        }
    }

    /// Whether it's still running or its time to act isn't over.
    pub fn is_valid(self, now: f64) -> bool {
        self.until > 0.0 && now <= self.until + EXIT_COOLDOWN_GRACE
    }

    /// Whether the wait is over and the action is possible.
    pub fn is_ready(self, now: f64) -> bool {
        self.is_valid(now) && now >= self.until
    }

    /// Whether the time to act may be extended (once more).
    pub fn can_extend(self, now: f64) -> bool {
        self.is_ready(now)
            && self.extensions < EXIT_COOLDOWN_MAX_EXTENSIONS
            && now < self.first_ready_at + EXIT_COOLDOWN_MAX_LIFETIME
    }
}

/// State that only the daemon writes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockRuntime {
    pub session_start: f64,
    pub session_until: f64,
    /// A scheduled window was stopped early; ignore the schedule until then.
    pub skip_until: f64,
    /// Schedule is temporarily paused or next occurrence skipped until this timestamp.
    pub schedule_paused_until: f64,
    /// Temporary unlock window for stopping an active session.
    pub session_unlocked_until: f64,
    /// Temporary unlock window for weakening or deleting protected settings.
    pub settings_unlocked_until: f64,
    /// Allowance break.
    pub pause_until: f64,
    /// Seconds granted for the active allowance break (caps early-end refunds).
    pub pause_grant: f64,
    /// Local date key (`YYYY-MM-DD`) where the active allowance break was debited.
    pub pause_key: String,
    /// Cooldown deadline before another break may start on locked blocks.
    pub break_cooldown_until: f64,
    /// Where the pomodoro rhythm of the current window started: its start,
    /// or when the rhythm last changed. Moving the window's start (more
    /// schedule time, a time zone change) doesn't move the rhythm, so it
    /// can't jump into a break. Ignored when it's before the window.
    pub cycle_start: f64,
    /// Ad-hoc Pomodoro rhythm override active only while the current manual
    /// session (`session_until > now`) is running.
    #[serde(skip_serializing_if = "is_default")]
    pub pomodoro_override: Option<PomodoroOverride>,
    /// Boot in which the current window was locked (restart lock).
    pub lock_boot_id: String,
    /// Boot in which the "protect until" date was set (restart lock).
    pub protect_boot_id: String,
    /// Timestamp when a pending [`LockKind::Cooldown`] unlock finishes counting
    /// down and enters its claim window (`0.0` = no pending request).
    pub cooldown_unlock_at: f64,
    /// Initial maturity timestamp when the current [`LockKind::Cooldown`] unlock
    /// request first became ready, used to bound total armed lifetime across
    /// claim-window extensions (`0.0` = unset / fallback to `cooldown_unlock_at`).
    pub cooldown_unlock_first_ready_at: f64,
    /// Number of times the current [`LockKind::Cooldown`] unlock claim window has
    /// been extended.
    pub cooldown_unlock_extensions: u32,
    /// End of the short undo grace window after starting a `Strict` or
    /// `Hardcore` session (`0.0` = not in grace window).
    pub undo_grace_until: f64,
    /// Per-action exit cooldown state for an active `LockKind::None` block.
    #[serde(skip_serializing_if = "is_default")]
    pub exit_cooldowns: BTreeMap<ExitCooldownAction, ExitCooldown>,
    /// date (YYYY-MM-DD) -> seconds of allowance used.
    pub allowance_used: BTreeMap<String, f64>,
    /// date (YYYY-MM-DD) -> seconds of active usage metered toward the daily usage limit.
    #[serde(skip_serializing_if = "is_default")]
    pub usage_used: BTreeMap<String, f64>,
}

impl BlockRuntime {
    /// Ends a break of the allowance.
    pub fn end_pause(&mut self) {
        (self.pause_until, self.pause_grant) = (0.0, 0.0);
        self.pause_key.clear();
    }

    /// Forgets a [`LockKind::Cooldown`] unlock that was requested. Tells
    /// whether there was one.
    pub fn clear_cooldown_unlock(&mut self) -> bool {
        let requested = std::mem::take(&mut self.cooldown_unlock_at) != 0.0;
        let was_ready = std::mem::take(&mut self.cooldown_unlock_first_ready_at) != 0.0;
        let extended = std::mem::take(&mut self.cooldown_unlock_extensions) != 0;
        requested || was_ready || extended
    }

    /// When the wait for a cooldown unlock was over for the first time (old
    /// versions didn't store it).
    pub fn cooldown_effective_first_ready_at(&self) -> f64 {
        match self.cooldown_unlock_first_ready_at {
            at if at > 0.0 => at,
            _ => self.cooldown_unlock_at,
        }
    }

    /// Whether a cooldown unlock can be confirmed now and the time for that may
    /// be extended (once more).
    pub fn can_extend_cooldown(&self, now: f64) -> bool {
        let ready_at = self.cooldown_unlock_at;
        ready_at > 0.0
            && (ready_at..ready_at + COOLDOWN_CLAIM_WINDOW).contains(&now)
            && self.cooldown_unlock_extensions < COOLDOWN_CLAIM_MAX_EXTENSIONS
            && now < self.cooldown_effective_first_ready_at() + COOLDOWN_CLAIM_MAX_LIFETIME
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Block {
    pub id: String,
    pub config: Arc<BlockConfig>,
    pub password_hash: String,
    #[serde(skip_serializing_if = "crate::is_default")]
    pub rt: BlockRuntime,
}

impl Block {
    pub fn new(config: BlockConfig) -> Self {
        let id: String = random_text(12).to_lowercase();
        Self {
            id,
            config: Arc::new(config),
            ..Default::default()
        }
    }

    pub fn session_active(&self, now: f64) -> bool {
        self.rt.session_until > now
    }

    /// Until when the weekly schedule is off: a window was stopped early, or
    /// the schedule is paused.
    pub fn schedule_suppressed_until(&self) -> f64 {
        let until = [self.rt.skip_until, self.rt.schedule_paused_until];
        until
            .into_iter()
            .filter(|t| t.is_finite())
            .fold(0.0, f64::max)
    }

    /// The window of the weekly schedule that `now` is in.
    pub fn sched_window(&self, now: f64) -> Option<Window> {
        let on = self.config.schedule_enabled && self.schedule_suppressed_until() <= now;
        if on {
            schedule_window(&self.config.schedule, now)
        } else {
            None
        }
    }

    /// The planned session that `now` is in.
    pub fn one_off_window(&self, now: f64) -> Option<Window> {
        let is_on = |[start, end]: &[f64; 2]| *start <= now && *end > now;
        self.one_off_sessions().find(is_on).map(Window::from)
    }

    fn one_off_sessions(&self) -> impl Iterator<Item = [f64; 2]> {
        let finite = |s: &[f64; 2]| s[0].is_finite() && s[1].is_finite();
        self.config.one_off_sessions.iter().copied().filter(finite)
    }

    /// The planned sessions that start after `now`.
    pub fn upcoming_one_off_sessions(&self, now: f64) -> Vec<[f64; 2]> {
        self.one_off_sessions()
            .filter(|&[start, end]| start > now && end > start)
            .collect()
    }

    /// Next start of the weekly schedule after `now` at which it isn't off.
    pub fn next_weekly_sched_start(&self, now: f64) -> Option<f64> {
        if !self.config.schedule_enabled {
            return None;
        }
        let next = |at, inclusive| next_schedule_window(&self.config.schedule, at, inclusive);
        let off_until = self.schedule_suppressed_until();
        let (start, _) = next(now, false)?;
        if off_until > start {
            next(off_until, true).map(|w| w.0)
        } else {
            Some(start)
        }
    }

    /// Next start of the weekly schedule or a planned session after `now`.
    pub fn next_sched_start(&self, now: f64) -> Option<f64> {
        let planned = self
            .upcoming_one_off_sessions(now)
            .into_iter()
            .map(|s| s[0]);
        planned
            .chain(self.next_weekly_sched_start(now))
            .min_by(f64::total_cmp)
    }

    /// The window `now` is in, from the first to the last of all that overlap:
    /// session, weekly schedule, planned session, usage limit.
    pub fn window(&self, now: f64) -> Option<Window> {
        let start = if self.rt.session_start > 0.0 {
            self.rt.session_start
        } else {
            now
        };
        let session = self
            .session_active(now)
            .then_some((start, self.rt.session_until));
        let windows = [
            session,
            self.sched_window(now),
            self.one_off_window(now),
            self.usage_window(now),
        ];
        windows
            .into_iter()
            .flatten()
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }

    pub fn in_window(&self, now: f64) -> bool {
        self.window(now).is_some()
    }

    /// Whether anything but a session started by hand is on: the schedule, a
    /// planned session or a used up limit.
    pub fn non_manual_window_active(&self, now: f64) -> bool {
        self.sched_window(now)
            .or_else(|| self.one_off_window(now))
            .or_else(|| self.usage_window(now))
            .is_some()
    }

    /// The Pomodoro rhythm at `now`. One chosen for the session applies instead
    /// of the block's own, but not a weaker one while the block would be on
    /// without the session as well.
    pub fn effective_pomodoro(&self, now: f64) -> PomodoroOverride {
        self.effective_pomodoro_with(self.config.pomodoro_config(), now)
    }

    /// [`Self::effective_pomodoro`] if the block's own rhythm were `own`.
    pub fn effective_pomodoro_with(&self, own: PomodoroOverride, now: f64) -> PomodoroOverride {
        let chosen = self
            .rt
            .pomodoro_override
            .filter(|_| self.session_active(now));
        let allowed = |c: &PomodoroOverride| {
            !pomodoro_weakened(own, *c) || !self.non_manual_window_active(now)
        };
        chosen.filter(allowed).unwrap_or(own)
    }

    /// Where in the Pomodoro rhythm the block is at `now`.
    pub fn pomodoro_detail(&self, now: f64) -> Option<PomodoroDetail> {
        self.pomodoro_detail_in(now, self.window(now)?)
    }

    /// [`Self::pomodoro_detail`] if `now` were in `window`.
    pub fn pomodoro_detail_in(&self, now: f64, window: Window) -> Option<PomodoroDetail> {
        let rhythm = self.effective_pomodoro(now);
        if !rhythm.is_enabled() {
            return None;
        }
        // A rhythm pinned earlier in this window wins over the window's start.
        let pinned = Some(self.rt.cycle_start).filter(|at| (window.0..=now).contains(at));
        let elapsed = now - pinned.unwrap_or(window.0);
        let seconds = |minutes: u32| minutes as f64 * 60.0;
        let (focus, short) = (seconds(rhythm.break_every), seconds(rhythm.break_length));
        let slot = focus + short;
        // How far it is in this cycle, and which one of how many it is.
        let (within, cycle, cycles) = if rhythm.has_long_breaks() {
            let cycles = rhythm.long_break_every;
            let round = (cycles - 1) as f64 * slot + focus + seconds(rhythm.long_break_length);
            let pos = elapsed.rem_euclid(round);
            let done = ((pos / slot).floor() as u32).min(cycles - 1);
            (pos - done as f64 * slot, done + 1, cycles)
        } else {
            (
                elapsed.rem_euclid(slot),
                (elapsed.max(0.0) / slot).floor() as u32 + 1,
                0,
            )
        };
        let (phase, length) = match cycle == cycles {
            _ if within < focus => (PomodoroPhase::Focus, 0.0),
            true => (PomodoroPhase::LongBreak, seconds(rhythm.long_break_length)),
            false => (PomodoroPhase::ShortBreak, short),
        };
        Some(PomodoroDetail {
            phase,
            seconds_until_switch: (focus + length - within).max(0.0),
            break_total_seconds: length,
            cycle,
            cycles_per_long_break: cycles,
        })
    }

    pub fn paused(&self, now: f64) -> bool {
        self.rt.pause_until > now
    }

    pub fn on_break(&self, now: f64) -> bool {
        self.paused(now)
            || self
                .pomodoro_detail(now)
                .is_some_and(|p| p.phase.is_break())
    }

    /// Whether the block blocks right now.
    pub fn enforcing(&self, now: f64) -> bool {
        self.in_window(now) && !self.on_break(now)
    }

    /// Whether the block's kind of lock holds: one that a restart opens only
    /// does in the boot in which it was closed.
    fn lock_holds(&self, closed_in: &str, boot_id: &str) -> bool {
        match self.config.lock {
            LockKind::None => false,
            LockKind::Restart => closed_in.is_empty() || closed_in == boot_id,
            _ => true,
        }
    }

    /// The "protect settings until" date is in force. It follows the lock
    /// type: a restart lock lifts it after a reboot; random text and password
    /// locks can lift it temporarily through [`Block::settings_locked`]'s
    /// unlock window.
    pub fn protection_active(&self, now: f64, boot_id: &str) -> bool {
        self.config.protect_until > now
            && (self.config.lock == LockKind::None
                || self.lock_holds(&self.rt.protect_boot_id, boot_id))
    }

    /// Whether a `Strict` or `Hardcore` session was started by hand a moment
    /// ago, so that it can still be undone. Not while the block would be on
    /// without the session as well.
    pub fn in_undo_grace(&self, now: f64) -> bool {
        self.config.lock.is_strict()
            && self.rt.undo_grace_until > now
            && self.session_active(now)
            && !self.non_manual_window_active(now)
    }

    /// Whether a cooldown unlock request is currently counting down.
    pub fn cooldown_pending(&self, now: f64) -> bool {
        self.config.lock == LockKind::Cooldown && self.rt.cooldown_unlock_at > now
    }

    /// Until when a cooldown unlock whose wait is over can be confirmed.
    pub fn cooldown_claim_until(&self, now: f64) -> Option<f64> {
        let ready_at = self.rt.cooldown_unlock_at;
        let until = ready_at + COOLDOWN_CLAIM_WINDOW;
        let ready = self.config.lock == LockKind::Cooldown && ready_at > 0.0;
        (ready && (ready_at..until).contains(&now)).then_some(until)
    }

    /// Whether the time to confirm a cooldown unlock may be extended.
    pub fn cooldown_can_extend(&self, now: f64) -> bool {
        self.config.lock == LockKind::Cooldown && self.rt.can_extend_cooldown(now)
    }

    fn running_locked(&self, now: f64, boot_id: &str) -> bool {
        self.lock_holds(&self.rt.lock_boot_id, boot_id)
            && self.in_window(now)
            && !self.in_undo_grace(now)
    }

    /// Whether the running session may NOT be stopped right now.
    pub fn session_locked(&self, now: f64, boot_id: &str) -> bool {
        self.rt.session_unlocked_until <= now && self.running_locked(now, boot_id)
    }

    /// Whether the block's settings may NOT be weakened or deleted right now.
    pub fn settings_locked(&self, now: f64, boot_id: &str) -> bool {
        self.rt.settings_unlocked_until <= now
            && (self.protection_active(now, boot_id)
                || self.running_locked(now, boot_id)
                || self.lock_holds(&self.rt.lock_boot_id, boot_id)
                    && self.usage_metering_protected(now))
    }

    /// Whether either the active session or settings protection is currently locked.
    pub fn locked(&self, now: f64, boot_id: &str) -> bool {
        self.session_locked(now, boot_id) || self.settings_locked(now, boot_id)
    }

    /// End of the current hardcore window: while it runs, nobody gets
    /// administrator rights. Breaks don't count as an end, and the initial
    /// undo grace window defers admin revocation until it expires.
    pub fn hardcore_until(&self, now: f64) -> Option<f64> {
        let hardcore = self.config.lock == LockKind::Hardcore && !self.in_undo_grace(now);
        self.window(now).filter(|_| hardcore).map(|w| w.1)
    }

    pub fn allowance_left(&self, now: f64) -> f64 {
        let used = self
            .rt
            .allowance_used
            .get(&today_key(now))
            .copied()
            .unwrap_or(0.0);
        match self.config.allowance_minutes {
            0 => 0.0,
            minutes => (minutes as f64 * 60.0 - used).max(0.0),
        }
    }

    /// Whether this block has a usage limit.
    pub fn usage_limit_active(&self) -> bool {
        self.config.usage_limit_enabled && self.config.usage_limit_minutes > 0
    }

    /// Key of the current period in [`BlockRuntime::usage_used`].
    pub fn usage_period_key(&self, now: f64) -> String {
        usage_period(now, self.config.effective_usage_limit_period_minutes()).0
    }

    fn usage_used(&self, now: f64) -> f64 {
        self.rt
            .usage_used
            .get(&self.usage_period_key(now))
            .copied()
            .unwrap_or(0.0)
            .max(0.0)
    }

    /// Seconds left of the usage limit in this period.
    pub fn usage_left(&self, now: f64) -> f64 {
        if !self.usage_limit_active() {
            return 0.0;
        }
        (self.config.usage_limit_minutes as f64 * 60.0 - self.usage_used(now)).max(0.0)
    }

    /// Whether some of this period's limit is used, which protects the block's
    /// settings (unless the block was stopped until a later time).
    pub fn usage_metering_protected(&self, now: f64) -> bool {
        self.usage_limit_active() && self.rt.skip_until <= now && self.usage_used(now) > 0.0
    }

    /// Whether this period's usage limit is used up.
    pub fn usage_exhausted(&self, now: f64) -> bool {
        self.usage_limit_active() && self.usage_left(now) == 0.0
    }

    /// The current period of the usage limit if it's used up (and the block
    /// wasn't stopped until a later time).
    pub fn usage_window(&self, now: f64) -> Option<Window> {
        if self.rt.skip_until > now || !self.usage_exhausted(now) {
            return None;
        }
        usage_period(now, self.config.effective_usage_limit_period_minutes()).1
    }
}

fn is_daily(minutes: &u32) -> bool {
    *minutes == DEFAULT_USAGE_LIMIT_PERIOD_MINUTES
}

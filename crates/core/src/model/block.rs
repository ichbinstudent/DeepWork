use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::custom_list::CustomList;
use super::lock::{
    COOLDOWN_CLAIM_MAX_EXTENSIONS, COOLDOWN_CLAIM_MAX_LIFETIME, COOLDOWN_CLAIM_WINDOW,
    DEFAULT_COOLDOWN_MINUTES, EXIT_COOLDOWN_GRACE, EXIT_COOLDOWN_MAX_EXTENSIONS,
    EXIT_COOLDOWN_MAX_LIFETIME, ExitCooldownAction, HARDCORE_LIST, LockKind, random_text,
};
use super::schedule::{
    CompiledSchedule, TimeZone, current_zone, next_schedule_start_from, next_schedule_start_in,
    schedule_window_in, today_key, usage_period_bounds_in, usage_period_key_in,
};
use super::validation::{
    domain_matches_set, is_bare_domain_rule, is_path_or_wildcard_rule, pomodoro_weakened,
    website_rule_covered_by, website_rule_host,
};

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
    /// Disabled Pomodoro rhythm (no automatic breaks).
    pub const fn disabled() -> Self {
        Self {
            break_every: 0,
            break_length: 0,
            long_break_length: 0,
            long_break_every: 0,
        }
    }

    pub fn is_enabled(self) -> bool {
        self.break_every > 0 && self.break_length > 0
    }

    pub fn has_long_breaks(self) -> bool {
        self.is_enabled() && self.long_break_length > 0 && self.long_break_every > 0
    }

    /// Clamp fields to the same safe bounds enforced by [`super::validate_config_with_lists_at`].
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
    let mut counts = [0usize; COLORS.len()];
    for color in used {
        if let Some(i) = COLORS.iter().position(|c| *c == color) {
            counts[i] += 1;
        }
    }
    let fewest = counts.iter().min().copied().unwrap_or(0);
    let i = counts.iter().position(|&n| n == fewest).unwrap_or(0);
    COLORS[i]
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_patterns: Vec<String>,
    /// Extension-enforced URL pattern exceptions overriding [`Self::url_patterns`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_pattern_exceptions: Vec<String>,
    /// Apps to block, or with [`AppMode::Allow`] the only ones allowed.
    pub apps: Vec<String>,
    pub app_mode: AppMode,
    /// Wildcard patterns (case-insensitive, `*` matches any characters) for
    /// visible top-level window titles to politely close.
    #[serde(default)]
    pub window_titles: Vec<String>,
    /// Ids of built-in filter lists (see [`crate::lists`]).
    pub lists: Vec<String>,
    /// `[start, end)` ranges in minutes of the week, Monday 00:00 = 0.
    pub schedule: Vec<[u32; 2]>,
    pub schedule_enabled: bool,
    /// Sorted, non-overlapping `[start_ts, end_ts]` Unix timestamp pairs for
    /// one-off scheduled sessions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub one_off_sessions: Vec<[f64; 2]>,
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
    #[serde(
        default = "default_usage_limit_period_minutes",
        skip_serializing_if = "is_default_usage_limit_period_minutes"
    )]
    pub usage_limit_period_minutes: u32,
    /// Pomodoro: focus minutes before a break (0 = off).
    pub break_every: u32,
    /// Pomodoro: break minutes.
    pub break_length: u32,
    /// Pomodoro: long break minutes after `long_break_every` focus cycles (0 = off).
    #[serde(default)]
    pub long_break_length: u32,
    /// Pomodoro: focus cycles before a long break (0 = off).
    #[serde(default)]
    pub long_break_every: u32,
    /// Settings cannot be weakened before this timestamp.
    pub protect_until: f64,
    /// Optional per-block custom message shown on HTTP block pages and HTTPS notifications.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub block_message: String,
    /// Optional per-block HTTP/HTTPS redirect URL for blocked plain HTTP requests.
    #[serde(default, skip_serializing_if = "String::is_empty")]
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

    /// Effective usage limit reset period in minutes, defaulting `0` to daily (`1440`)
    /// and clamping to the supported range.
    pub fn effective_usage_limit_period_minutes(&self) -> u32 {
        if self.usage_limit_period_minutes == 0 {
            DEFAULT_USAGE_LIMIT_PERIOD_MINUTES
        } else {
            self.usage_limit_period_minutes.clamp(
                MIN_USAGE_LIMIT_PERIOD_MINUTES,
                MAX_USAGE_LIMIT_PERIOD_MINUTES,
            )
        }
    }
    /// Websites this block denies: its own (unless [`WebsiteMode::Allow`]) plus
    /// those of every included built-in filter list, minus non-hardcore
    /// [`BlockConfig::website_exceptions`] in [`WebsiteMode::Block`].
    pub fn effective_websites(&self) -> BTreeSet<String> {
        self.effective_websites_with(&[])
    }

    /// Websites this block denies, resolving both built-in filter lists and
    /// reusable [`CustomList`] entries.
    pub fn effective_websites_with(&self, custom_lists: &[CustomList]) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        self.visit_effective_websites_tagged(custom_lists, |site, _| {
            out.insert(site.to_string());
        });
        out
    }

    /// Iterate this block's effective denied websites (own rules in
    /// [`WebsiteMode::Block`], built-in filter lists, and referenced
    /// [`CustomList`] entries) after applying bare-domain and path/wildcard
    /// exceptions, tagging whether each entry came from the block's own
    /// `websites` list (`true`) vs a filter list (`false`).
    ///
    /// Entries from [`HARDCORE_LIST`] are immune to [`BlockConfig::website_exceptions`]
    /// when `self.lock == LockKind::Hardcore`.
    ///
    /// Stops early if `f` returns [`ControlFlow::Break`].
    pub fn try_visit_effective_websites_tagged<'a, B>(
        &'a self,
        custom_lists: &'a [CustomList],
        mut f: impl FnMut(&'a str, bool) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let use_exceptions =
            self.website_mode == WebsiteMode::Block && !self.website_exceptions.is_empty();
        let bare_exceptions: HashSet<&str> = if use_exceptions {
            self.website_exceptions
                .iter()
                .filter(|w| is_bare_domain_rule(w))
                .map(String::as_str)
                .collect()
        } else {
            HashSet::new()
        };
        let path_exceptions: Vec<&str> = if use_exceptions {
            self.website_exceptions
                .iter()
                .filter(|w| is_path_or_wildcard_rule(w))
                .map(String::as_str)
                .collect()
        } else {
            Vec::new()
        };
        let excluded = |w: &str| {
            if !use_exceptions {
                return false;
            }
            if domain_matches_set(website_rule_host(w), &bare_exceptions) {
                return true;
            }
            is_path_or_wildcard_rule(w)
                && path_exceptions
                    .iter()
                    .any(|ex| website_rule_covered_by(w, ex))
        };

        if self.website_mode == WebsiteMode::Block {
            for w in &self.websites {
                if !excluded(w.as_str())
                    && let ControlFlow::Break(b) = f(w.as_str(), true)
                {
                    return ControlFlow::Break(b);
                }
            }
        }
        for l in self.effective_lists() {
            let apply_exc = !(self.lock == LockKind::Hardcore && l.id == HARDCORE_LIST);
            for &w in l.websites {
                if (!apply_exc || !excluded(w))
                    && let ControlFlow::Break(b) = f(w, false)
                {
                    return ControlFlow::Break(b);
                }
            }
        }
        if !custom_lists.is_empty() {
            for id in &self.lists {
                if let Some(cl) = custom_lists.iter().find(|c| c.id == *id) {
                    for w in &cl.websites {
                        if !excluded(w.as_str())
                            && let ControlFlow::Break(b) = f(w.as_str(), false)
                        {
                            return ControlFlow::Break(b);
                        }
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Non-short-circuiting wrapper around
    /// [`BlockConfig::try_visit_effective_websites_tagged`].
    pub fn visit_effective_websites_tagged<'a>(
        &'a self,
        custom_lists: &'a [CustomList],
        mut f: impl FnMut(&'a str, bool),
    ) {
        let _ = self.try_visit_effective_websites_tagged(custom_lists, |site, is_user| {
            f(site, is_user);
            ControlFlow::<()>::Continue(())
        });
    }

    /// With [`WebsiteMode::Allow`], the domains of the only websites that may
    /// be reached (websites of [`BlockConfig::effective_websites`] stay blocked
    /// all the same).
    pub fn allowed_websites(&self) -> Option<&[String]> {
        (self.website_mode == WebsiteMode::Allow).then_some(&self.websites[..])
    }

    /// Rules of the apps this block closes by name: its own (unless they are
    /// the allowed ones) plus those of every included filter list
    /// (deduplicated, ignoring case).
    pub fn effective_apps(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let own = match self.app_mode {
            AppMode::Block => &self.apps[..],
            AppMode::Allow => &[],
        };
        let lists = self.effective_lists().into_iter();
        own.iter()
            .cloned()
            .chain(lists.flat_map(|l| l.apps.iter().map(|a| a.rule.to_string())))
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

    /// How many websites and apps this block covers on this computer.
    pub fn counts(&self, custom_lists: &[CustomList]) -> (usize, usize) {
        (
            self.effective_websites_with(custom_lists).len(),
            self.counted_apps(crate::lists::TargetOs::current()).len(),
        )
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
        if self.allowed_websites().is_some() || self.allowed_apps().is_some() {
            return false;
        }
        if !self.apps.is_empty() || !self.window_titles.is_empty() || !self.url_patterns.is_empty()
        {
            return false;
        }
        if self.lock == LockKind::Hardcore
            && crate::lists::get(HARDCORE_LIST)
                .is_some_and(|hc| !hc.apps.is_empty() || !hc.websites.is_empty())
        {
            return false;
        }
        if self
            .lists
            .iter()
            .filter_map(|id| crate::lists::get(id))
            .any(|l| !l.apps.is_empty())
        {
            return false;
        }
        if self.website_exceptions.is_empty() {
            if !self.websites.is_empty() {
                return false;
            }
            if self
                .lists
                .iter()
                .filter_map(|id| crate::lists::get(id))
                .any(|l| !l.websites.is_empty())
            {
                return false;
            }
            return !self.lists.iter().any(|id| {
                custom_lists
                    .iter()
                    .find(|c| c.id == *id)
                    .is_some_and(|c| !c.websites.is_empty())
            });
        }
        let excluded = |d: &str| {
            self.website_exceptions
                .iter()
                .any(|ex| website_rule_covered_by(d, ex))
        };
        if self.websites.iter().any(|d| !excluded(d)) {
            return false;
        }
        for l in self.lists.iter().filter_map(|id| crate::lists::get(id)) {
            if l.websites.iter().any(|d| !excluded(d)) {
                return false;
            }
        }
        for id in &self.lists {
            if let Some(cl) = custom_lists.iter().find(|c| c.id == *id)
                && cl.websites.iter().any(|d| !excluded(d))
            {
                return false;
            }
        }
        true
    }

    /// Return a duplicated config ready for creating a new block:
    /// clones all curated rules, schedules, and lock settings, resets
    /// `protect_until` to `0.0`, and assigns a unique copy name.
    pub fn duplicate<'a>(&self, existing_names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut copy = self.clone();
        copy.name = unique_copy_name(&self.name, existing_names);
        copy.one_off_sessions.clear();
        copy.protect_until = 0.0;
        copy
    }

    /// Return a duplicated config with an explicit name, resetting
    /// `protect_until` to `0.0`.
    pub fn duplicate_with_name(&self, name: impl Into<String>) -> Self {
        let mut copy = self.clone();
        copy.name = name.into();
        copy.one_off_sessions.clear();
        copy.protect_until = 0.0;
        copy
    }
}

/// Normalize one-off scheduled `[start_ts, end_ts]` pairs: drop invalid or
/// non-positive intervals, sort ascending by start time, and merge overlapping
/// or touching ranges.
pub fn normalize_one_off_sessions(sessions: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut valid: Vec<[f64; 2]> = sessions
        .iter()
        .copied()
        .filter(|&[start, end]| start.is_finite() && end.is_finite() && start > 0.0 && end > start)
        .collect();
    valid.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    let mut merged: Vec<[f64; 2]> = Vec::with_capacity(valid.len());
    for pair in valid {
        if let Some(last) = merged.last_mut()
            && pair[0] <= last[1]
        {
            last[1] = last[1].max(pair[1]);
        } else {
            merged.push(pair);
        }
    }
    merged
}

/// Build a unique copy name derived from `base` that does not collide
/// (case-insensitively) with any name in `existing_names`, while staying
/// within [`MAX_BLOCK_NAME_CHARS`] characters.
///
/// Appends ` (Copy)` first, then ` (Copy 2)`, ` (Copy 3)`, ..., truncating
/// the base name before the suffix so collisions never reoccur after
/// 80-character validation trimming.
pub fn unique_copy_name<'a>(
    base: &str,
    existing_names: impl IntoIterator<Item = &'a str>,
) -> String {
    let existing: HashSet<String> = existing_names
        .into_iter()
        .map(|n| n.trim().to_lowercase())
        .collect();
    let trimmed = base.trim();
    let base_name = if trimmed.is_empty() {
        "Untitled block"
    } else {
        trimmed
    };

    let build_candidate = |suffix: &str| -> String {
        let suffix_chars = suffix.chars().count();
        let max_prefix = MAX_BLOCK_NAME_CHARS.saturating_sub(suffix_chars);
        let prefix: String = base_name.chars().take(max_prefix).collect();
        let prefix = prefix.trim_end();
        format!("{prefix}{suffix}")
    };

    let first = build_candidate(" (Copy)");
    if !existing.contains(&first.to_lowercase()) {
        return first;
    }
    for n in 2usize.. {
        let candidate = build_candidate(&format!(" (Copy {n})"));
        if !existing.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    unreachable!("unbounded copy counter always finds an unused name")
}

/// State for an armed per-action exit cooldown on an active `LockKind::None` block.
///
/// Deserializes backward-compatibly from legacy runtime files that stored only a
/// plain `f64` deadline per action.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct ExitCooldown {
    /// Timestamp when the cooldown becomes (or last became) ready.
    pub until: f64,
    /// Initial ready timestamp when the cooldown was first armed, used to bound
    /// total armed lifetime across extensions.
    pub first_ready_at: f64,
    /// Number of times this ready window has been extended.
    pub extensions: u32,
}

impl ExitCooldown {
    /// Creates a newly armed exit cooldown ready at `until`.
    pub const fn new(until: f64) -> Self {
        Self {
            until,
            first_ready_at: until,
            extensions: 0,
        }
    }

    /// Returns `true` if this cooldown has not yet expired past its grace window.
    pub fn is_valid(self, now: f64) -> bool {
        self.until > 0.0 && now <= self.until + EXIT_COOLDOWN_GRACE
    }

    /// Returns `true` if the countdown has finished and the grace window is open.
    pub fn is_ready(self, now: f64) -> bool {
        self.until > 0.0 && now >= self.until && now <= self.until + EXIT_COOLDOWN_GRACE
    }

    /// Returns `true` if this ready cooldown may still be extended within the
    /// extension count and total lifetime bounds.
    pub fn can_extend(self, now: f64) -> bool {
        self.is_ready(now)
            && self.extensions < EXIT_COOLDOWN_MAX_EXTENSIONS
            && now < self.first_ready_at + EXIT_COOLDOWN_MAX_LIFETIME
    }
}

impl<'de> Deserialize<'de> for ExitCooldown {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Legacy(f64),
            Full {
                until: f64,
                #[serde(default)]
                first_ready_at: f64,
                #[serde(default)]
                extensions: u32,
            },
        }

        match Repr::deserialize(deserializer)? {
            Repr::Legacy(until) => Ok(Self::new(until)),
            Repr::Full {
                until,
                first_ready_at,
                extensions,
            } => Ok(Self {
                until,
                first_ready_at: if first_ready_at > 0.0 {
                    first_ready_at
                } else {
                    until
                },
                extensions,
            }),
        }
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
    #[serde(default)]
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
    #[serde(default)]
    pub break_cooldown_until: f64,
    /// Where the pomodoro rhythm of the current window started: its start,
    /// or when the rhythm last changed. Moving the window's start (more
    /// schedule time, a time zone change) doesn't move the rhythm, so it
    /// can't jump into a break. Ignored when it's before the window.
    pub cycle_start: f64,
    /// Ad-hoc Pomodoro rhythm override active only while the current manual
    /// session (`session_until > now`) is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
    #[serde(default)]
    pub cooldown_unlock_first_ready_at: f64,
    /// Number of times the current [`LockKind::Cooldown`] unlock claim window has
    /// been extended.
    #[serde(default)]
    pub cooldown_unlock_extensions: u32,
    /// End of the short undo grace window after starting a `Strict` or
    /// `Hardcore` session (`0.0` = not in grace window).
    pub undo_grace_until: f64,
    /// Per-action exit cooldown state for an active `LockKind::None` block.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exit_cooldowns: BTreeMap<ExitCooldownAction, ExitCooldown>,
    /// date (YYYY-MM-DD) -> seconds of allowance used.
    pub allowance_used: BTreeMap<String, f64>,
    /// date (YYYY-MM-DD) -> seconds of active usage metered toward the daily usage limit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub usage_used: BTreeMap<String, f64>,
}

impl BlockRuntime {
    /// Returns `true` if any [`LockKind::Cooldown`] unlock state is currently set.
    pub fn has_cooldown_unlock(&self) -> bool {
        self.cooldown_unlock_at != 0.0
            || self.cooldown_unlock_first_ready_at != 0.0
            || self.cooldown_unlock_extensions != 0
    }

    /// Clears any pending or ready [`LockKind::Cooldown`] unlock state.
    /// Returns `true` if any cooldown unlock field was previously set.
    pub fn clear_cooldown_unlock(&mut self) -> bool {
        let had = self.has_cooldown_unlock();
        self.cooldown_unlock_at = 0.0;
        self.cooldown_unlock_first_ready_at = 0.0;
        self.cooldown_unlock_extensions = 0;
        had
    }

    /// Effective initial ready timestamp for an armed cooldown unlock, falling
    /// back to `cooldown_unlock_at` for legacy runtime files that predate
    /// `cooldown_unlock_first_ready_at`.
    pub fn cooldown_effective_first_ready_at(&self) -> f64 {
        if self.cooldown_unlock_first_ready_at > 0.0 {
            self.cooldown_unlock_first_ready_at
        } else {
            self.cooldown_unlock_at
        }
    }

    /// Returns `true` if the active cooldown unlock claim window is open and
    /// may still be extended within the extension count and total lifetime bounds.
    pub fn can_extend_cooldown(&self, now: f64) -> bool {
        self.cooldown_unlock_at > 0.0
            && now >= self.cooldown_unlock_at
            && now < self.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW
            && self.cooldown_unlock_extensions < COOLDOWN_CLAIM_MAX_EXTENSIONS
            && now < self.cooldown_effective_first_ready_at() + COOLDOWN_CLAIM_MAX_LIFETIME
    }
}

/// Transparent `serde` helper for `Arc<T>` without enabling `serde/rc`.
pub mod arc_serde {
    use std::sync::Arc;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S, T>(value: &Arc<T>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        T: Serialize,
    {
        value.as_ref().serialize(serializer)
    }

    pub fn deserialize<'de, D, T>(deserializer: D) -> Result<Arc<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        T::deserialize(deserializer).map(Arc::new)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Block {
    pub id: String,
    #[serde(with = "arc_serde")]
    pub config: Arc<BlockConfig>,
    pub password_hash: String,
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

    pub fn sched_window(&self, now: f64) -> Option<(f64, f64)> {
        self.sched_window_in(now, &current_zone())
    }

    /// Effective schedule suppression deadline (`max(skip_until, schedule_paused_until)`).
    pub fn schedule_suppressed_until(&self) -> f64 {
        let skip = if self.rt.skip_until.is_finite() {
            self.rt.skip_until
        } else {
            0.0
        };
        let paused = if self.rt.schedule_paused_until.is_finite() {
            self.rt.schedule_paused_until
        } else {
            0.0
        };
        skip.max(paused).max(0.0)
    }

    /// [`Block::sched_window`] as if the system were in another time zone.
    pub fn sched_window_in(&self, now: f64, zone: &TimeZone) -> Option<(f64, f64)> {
        if !self.config.schedule_enabled || self.schedule_suppressed_until() > now {
            return None;
        }
        schedule_window_in(&self.config.schedule, now, zone)
    }

    /// [`Block::sched_window`] using a precomputed [`CompiledSchedule`] and
    /// `mow = minute_of_week_in(now, zone)`.
    pub fn sched_window_at(
        &self,
        now: f64,
        compiled: &CompiledSchedule,
        mow: f64,
    ) -> Option<(f64, f64)> {
        if !self.config.schedule_enabled || self.schedule_suppressed_until() > now {
            return None;
        }
        compiled.window_at_mow(now, mow)
    }

    /// Active one-off scheduled window `(start_ts, end_ts)` covering `now`, if any.
    pub fn one_off_window(&self, now: f64) -> Option<(f64, f64)> {
        self.config
            .one_off_sessions
            .iter()
            .copied()
            .find(|&[start, end]| start.is_finite() && end.is_finite() && start <= now && end > now)
            .map(|[start, end]| (start, end))
    }

    /// Earliest upcoming one-off scheduled session start strictly after `now`.
    pub fn next_one_off_start(&self, now: f64) -> Option<f64> {
        self.config
            .one_off_sessions
            .iter()
            .copied()
            .filter(|&[start, end]| {
                start.is_finite() && end.is_finite() && start > now && end > start
            })
            .map(|[start, _]| start)
            .min_by(f64::total_cmp)
    }

    /// All upcoming one-off scheduled sessions `[start_ts, end_ts]` starting after `now`.
    pub fn upcoming_one_off_sessions(&self, now: f64) -> Vec<[f64; 2]> {
        self.config
            .one_off_sessions
            .iter()
            .copied()
            .filter(|&[start, end]| {
                start.is_finite() && end.is_finite() && start > now && end > start
            })
            .collect()
    }

    /// Timestamp of the next upcoming weekly recurring schedule start after `now`,
    /// ignoring starts covered by `skip_until` or `schedule_paused_until`.
    pub fn next_weekly_sched_start_in(&self, now: f64, zone: &TimeZone) -> Option<f64> {
        if !self.config.schedule_enabled {
            return None;
        }
        let start = next_schedule_start_in(&self.config.schedule, now, zone)?;
        let suppressed_until = self.schedule_suppressed_until();
        if suppressed_until > start {
            return next_schedule_start_from(&self.config.schedule, suppressed_until, true, zone);
        }
        Some(start)
    }

    /// [`Block::next_weekly_sched_start_in`] using a precomputed [`CompiledSchedule`]
    /// and `mow = minute_of_week_in(now, zone)`.
    pub fn next_weekly_sched_start_at(
        &self,
        now: f64,
        compiled: &CompiledSchedule,
        mow: f64,
        zone: &TimeZone,
    ) -> Option<f64> {
        if !self.config.schedule_enabled {
            return None;
        }
        let start = compiled.next_start_at_mow(now, mow, false)?;
        let suppressed_until = self.schedule_suppressed_until();
        if suppressed_until > start {
            return compiled.next_start_from_in(suppressed_until, true, zone);
        }
        Some(start)
    }

    /// Timestamp of the next upcoming scheduled window start after `now`
    /// (weekly schedule or one-off session) in the given time zone, ignoring
    /// weekly starts covered by `skip_until` or `schedule_paused_until`.
    pub fn next_sched_start_in(&self, now: f64, zone: &TimeZone) -> Option<f64> {
        let weekly = self.next_weekly_sched_start_in(now, zone);
        let one_off = self.next_one_off_start(now);
        match (weekly, one_off) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// [`Block::next_sched_start_in`] using a precomputed [`CompiledSchedule`]
    /// and `mow = minute_of_week_in(now, zone)`.
    pub fn next_sched_start_at(
        &self,
        now: f64,
        compiled: &CompiledSchedule,
        mow: f64,
        zone: &TimeZone,
    ) -> Option<f64> {
        let weekly = self.next_weekly_sched_start_at(now, compiled, mow, zone);
        let one_off = self.next_one_off_start(now);
        match (weekly, one_off) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// [`Block::next_sched_start_in`] using a precomputed [`CompiledSchedule`].
    pub fn next_sched_start_compiled_in(
        &self,
        now: f64,
        compiled: &CompiledSchedule,
        zone: &TimeZone,
    ) -> Option<f64> {
        let weekly = if self.config.schedule_enabled {
            compiled
                .next_start_from_in(now, false, zone)
                .and_then(|start| {
                    let suppressed_until = self.schedule_suppressed_until();
                    if suppressed_until > start {
                        compiled.next_start_from_in(suppressed_until, true, zone)
                    } else {
                        Some(start)
                    }
                })
        } else {
            None
        };
        let one_off = self.next_one_off_start(now);
        match (weekly, one_off) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The enforcement window `(start, end)` covering `now`, if any.
    pub fn window(&self, now: f64) -> Option<(f64, f64)> {
        self.combine_window(now, self.sched_window(now))
    }

    /// [`Block::window`] using a precomputed [`CompiledSchedule`] and
    /// `mow = minute_of_week_in(now, zone)`.
    pub fn window_at(&self, now: f64, compiled: &CompiledSchedule, mow: f64) -> Option<(f64, f64)> {
        self.combine_window(now, self.sched_window_at(now, compiled, mow))
    }

    fn combine_window(&self, now: f64, sched: Option<(f64, f64)>) -> Option<(f64, f64)> {
        let session = self.session_active(now).then_some((
            if self.rt.session_start > 0.0 {
                self.rt.session_start
            } else {
                now
            },
            self.rt.session_until,
        ));
        let one_off = self.one_off_window(now);
        let usage = self.usage_window(now);
        let merge = |a: Option<(f64, f64)>, b: Option<(f64, f64)>| match (a, b) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
            (a, b) => a.or(b),
        };
        merge(merge(merge(session, sched), one_off), usage)
    }

    pub fn in_window(&self, now: f64) -> bool {
        self.window(now).is_some()
    }

    /// Whether any non-manual enforcement window (weekly schedule, one-off
    /// session, or daily usage exhaustion) is active at `now`.
    pub fn non_manual_window_active(&self, now: f64) -> bool {
        self.non_manual_window_active_in(now, &current_zone())
    }

    /// [`Block::non_manual_window_active`] evaluated in `zone`.
    pub fn non_manual_window_active_in(&self, now: f64, zone: &TimeZone) -> bool {
        self.sched_window_in(now, zone).is_some()
            || self.one_off_window(now).is_some()
            || self.usage_window_in(now, zone).is_some()
    }

    /// [`Block::non_manual_window_active`] using a precomputed [`CompiledSchedule`],
    /// `mow = minute_of_week_in(now, zone)`, and `zone`.
    pub fn non_manual_window_active_at(
        &self,
        now: f64,
        compiled: &CompiledSchedule,
        mow: f64,
        zone: &TimeZone,
    ) -> bool {
        self.sched_window_at(now, compiled, mow).is_some()
            || self.one_off_window(now).is_some()
            || self.usage_window_in(now, zone).is_some()
    }

    /// Active Pomodoro rhythm at `now`, given whether a non-manual window
    /// (weekly schedule, one-off session, or daily usage exhaustion) is active.
    ///
    /// A weakening manual-session override applies only when no non-manual
    /// window is active; stricter overrides (such as disabling breaks) remain
    /// allowed during overlapping windows.
    pub fn effective_pomodoro_for_window(
        &self,
        now: f64,
        non_manual_active: bool,
    ) -> PomodoroOverride {
        let base = self.config.pomodoro_config();
        if self.session_active(now)
            && let Some(ov) = self.rt.pomodoro_override
            && (!non_manual_active || !pomodoro_weakened(base, ov))
        {
            ov
        } else {
            base
        }
    }

    /// Active Pomodoro rhythm at `now`: a weakening manual-session override
    /// applies only when no scheduled, one-off, or daily-usage-exhausted window
    /// is active; otherwise the saved [`BlockConfig`] rhythm applies.
    pub fn effective_pomodoro(&self, now: f64) -> PomodoroOverride {
        self.effective_pomodoro_for_window(now, self.non_manual_window_active(now))
    }

    /// [`Block::effective_pomodoro`] evaluated in `zone`.
    pub fn effective_pomodoro_in(&self, now: f64, zone: &TimeZone) -> PomodoroOverride {
        self.effective_pomodoro_for_window(now, self.non_manual_window_active_in(now, zone))
    }

    /// [`Block::effective_pomodoro`] using a precomputed [`CompiledSchedule`],
    /// `mow = minute_of_week_in(now, zone)`, and `zone`.
    pub fn effective_pomodoro_at(
        &self,
        now: f64,
        compiled: &CompiledSchedule,
        mow: f64,
        zone: &TimeZone,
    ) -> PomodoroOverride {
        self.effective_pomodoro_for_window(
            now,
            self.non_manual_window_active_at(now, compiled, mow, zone),
        )
    }

    /// Detailed Pomodoro state when Pomodoro breaks are active at `now`.
    pub fn pomodoro_detail(&self, now: f64) -> Option<PomodoroDetail> {
        let non_manual_active = self.non_manual_window_active(now);
        if !self
            .effective_pomodoro_for_window(now, non_manual_active)
            .is_enabled()
        {
            return None;
        }
        self.pomodoro_detail_for_window_scoped(now, self.window(now), non_manual_active)
    }

    /// [`Block::pomodoro_detail`] computed from an already-resolved active `window`.
    pub fn pomodoro_detail_for_window(
        &self,
        now: f64,
        window: Option<(f64, f64)>,
    ) -> Option<PomodoroDetail> {
        self.pomodoro_detail_for_window_scoped(now, window, self.non_manual_window_active(now))
    }

    /// [`Block::pomodoro_detail`] computed from an already-resolved active
    /// `window` and `non_manual_active` flag.
    pub fn pomodoro_detail_for_window_scoped(
        &self,
        now: f64,
        window: Option<(f64, f64)>,
        non_manual_active: bool,
    ) -> Option<PomodoroDetail> {
        let cfg = self.effective_pomodoro_for_window(now, non_manual_active);
        if !cfg.is_enabled() {
            return None;
        }
        let focus = cfg.break_every as f64 * 60.0;
        let short_break = cfg.break_length as f64 * 60.0;
        let (start, _) = window?;
        // A rhythm pinned earlier in this window wins over the window's start.
        let start = if (start..=now).contains(&self.rt.cycle_start) {
            self.rt.cycle_start
        } else {
            start
        };
        let elapsed = now - start;
        if cfg.has_long_breaks() {
            let n = cfg.long_break_every;
            let long_break = cfg.long_break_length as f64 * 60.0;
            let short_slot = focus + short_break;
            let short_slots_total = (n - 1) as f64 * short_slot;
            let super_cycle = short_slots_total + focus + long_break;
            let pos = elapsed.rem_euclid(super_cycle);
            if pos < short_slots_total {
                let idx = ((pos / short_slot).floor() as u32).min(n - 2);
                let within = pos - idx as f64 * short_slot;
                let cycle = idx + 1;
                if within < focus {
                    Some(PomodoroDetail {
                        phase: PomodoroPhase::Focus,
                        seconds_until_switch: focus - within,
                        break_total_seconds: 0.0,
                        cycle,
                        cycles_per_long_break: n,
                    })
                } else {
                    Some(PomodoroDetail {
                        phase: PomodoroPhase::ShortBreak,
                        seconds_until_switch: (short_slot - within).max(0.0),
                        break_total_seconds: short_break,
                        cycle,
                        cycles_per_long_break: n,
                    })
                }
            } else {
                let within = pos - short_slots_total;
                if within < focus {
                    Some(PomodoroDetail {
                        phase: PomodoroPhase::Focus,
                        seconds_until_switch: focus - within,
                        break_total_seconds: 0.0,
                        cycle: n,
                        cycles_per_long_break: n,
                    })
                } else {
                    Some(PomodoroDetail {
                        phase: PomodoroPhase::LongBreak,
                        seconds_until_switch: (focus + long_break - within).max(0.0),
                        break_total_seconds: long_break,
                        cycle: n,
                        cycles_per_long_break: n,
                    })
                }
            }
        } else {
            let slot = focus + short_break;
            let cycle = (elapsed.max(0.0) / slot).floor() as u32 + 1;
            let pos = elapsed.rem_euclid(slot);
            if pos < focus {
                Some(PomodoroDetail {
                    phase: PomodoroPhase::Focus,
                    seconds_until_switch: focus - pos,
                    break_total_seconds: 0.0,
                    cycle,
                    cycles_per_long_break: 0,
                })
            } else {
                Some(PomodoroDetail {
                    phase: PomodoroPhase::ShortBreak,
                    seconds_until_switch: (slot - pos).max(0.0),
                    break_total_seconds: short_break,
                    cycle,
                    cycles_per_long_break: 0,
                })
            }
        }
    }

    /// `(on_break, seconds_until_switch)` when pomodoro breaks are configured.
    pub fn pomodoro(&self, now: f64) -> Option<(bool, f64)> {
        self.pomodoro_detail(now)
            .map(|d| (d.phase.is_break(), d.seconds_until_switch))
    }

    /// [`Block::pomodoro`] computed from an already-resolved active `window`.
    pub fn pomodoro_for_window(&self, now: f64, window: Option<(f64, f64)>) -> Option<(bool, f64)> {
        self.pomodoro_detail_for_window(now, window)
            .map(|d| (d.phase.is_break(), d.seconds_until_switch))
    }

    /// [`Block::pomodoro`] computed from an already-resolved active `window`
    /// and `non_manual_active` flag.
    pub fn pomodoro_for_window_scoped(
        &self,
        now: f64,
        window: Option<(f64, f64)>,
        non_manual_active: bool,
    ) -> Option<(bool, f64)> {
        self.pomodoro_detail_for_window_scoped(now, window, non_manual_active)
            .map(|d| (d.phase.is_break(), d.seconds_until_switch))
    }

    pub fn paused(&self, now: f64) -> bool {
        self.rt.pause_until > now
    }

    pub fn on_break(&self, now: f64) -> bool {
        self.paused(now) || self.pomodoro(now).is_some_and(|p| p.0)
    }

    /// [`Block::on_break`] computed from an already-resolved active `window`.
    pub fn on_break_for_window(&self, now: f64, window: Option<(f64, f64)>) -> bool {
        self.paused(now) || self.pomodoro_for_window(now, window).is_some_and(|p| p.0)
    }

    /// [`Block::on_break`] computed from an already-resolved active `window`
    /// and `non_manual_active` flag.
    pub fn on_break_for_window_scoped(
        &self,
        now: f64,
        window: Option<(f64, f64)>,
        non_manual_active: bool,
    ) -> bool {
        self.paused(now)
            || self
                .pomodoro_for_window_scoped(now, window, non_manual_active)
                .is_some_and(|p| p.0)
    }

    /// Whether the block is actively enforcing for an already-resolved active `window`.
    pub fn enforcing_for_window(&self, now: f64, window: Option<(f64, f64)>) -> bool {
        window.is_some() && !self.on_break_for_window(now, window)
    }

    /// Whether the block is actively enforcing for an already-resolved active `window`
    /// and `non_manual_active` flag.
    pub fn enforcing_for_window_scoped(
        &self,
        now: f64,
        window: Option<(f64, f64)>,
        non_manual_active: bool,
    ) -> bool {
        window.is_some() && !self.on_break_for_window_scoped(now, window, non_manual_active)
    }

    /// The "protect settings until" date is in force. It follows the lock
    /// type: a restart lock lifts it after a reboot; random text and password
    /// locks can lift it temporarily through [`Block::settings_locked`]'s
    /// unlock window.
    pub fn protection_active(&self, now: f64, boot_id: &str) -> bool {
        if self.config.protect_until <= now {
            return false;
        }
        match self.config.lock {
            LockKind::Restart => {
                self.rt.protect_boot_id.is_empty() || self.rt.protect_boot_id == boot_id
            }
            _ => true,
        }
    }

    /// Whether a newly started `Strict` or `Hardcore` session is still within
    /// its short undo grace window.
    ///
    /// Undo grace applies only to standalone manual sessions and ends as soon
    /// as a scheduled, one-off, or daily usage window is active.
    pub fn in_undo_grace(&self, now: f64) -> bool {
        self.in_undo_grace_in(now, &current_zone())
    }

    /// [`Block::in_undo_grace`] evaluated in `zone`.
    pub fn in_undo_grace_in(&self, now: f64, zone: &TimeZone) -> bool {
        self.config.lock.is_strict()
            && self.rt.undo_grace_until > now
            && self.session_active(now)
            && !self.non_manual_window_active_in(now, zone)
    }

    /// [`Block::in_undo_grace`] using a precomputed [`CompiledSchedule`],
    /// `mow = minute_of_week_in(now, zone)`, and `zone`.
    pub fn in_undo_grace_at(
        &self,
        now: f64,
        compiled: &CompiledSchedule,
        mow: f64,
        zone: &TimeZone,
    ) -> bool {
        self.config.lock.is_strict()
            && self.rt.undo_grace_until > now
            && self.session_active(now)
            && !self.non_manual_window_active_at(now, compiled, mow, zone)
    }

    /// Whether a cooldown unlock request is currently counting down.
    pub fn cooldown_pending(&self, now: f64) -> bool {
        self.config.lock == LockKind::Cooldown && self.rt.cooldown_unlock_at > now
    }

    /// End of the active claim window if a cooldown countdown has finished and
    /// can currently be confirmed.
    pub fn cooldown_claim_until(&self, now: f64) -> Option<f64> {
        if self.config.lock != LockKind::Cooldown || self.rt.cooldown_unlock_at <= 0.0 {
            return None;
        }
        let claim_end = self.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW;
        (now >= self.rt.cooldown_unlock_at && now < claim_end).then_some(claim_end)
    }

    /// Clears all pending cooldown unlock state on this block's runtime.
    pub fn clear_cooldown_unlock(&mut self) -> bool {
        self.rt.clear_cooldown_unlock()
    }

    /// Whether the active cooldown unlock claim window may still be extended.
    pub fn cooldown_can_extend(&self, now: f64) -> bool {
        self.config.lock == LockKind::Cooldown && self.rt.can_extend_cooldown(now)
    }

    fn running_locked(&self, now: f64, boot_id: &str) -> bool {
        self.running_locked_for_window(now, boot_id, self.in_window(now), self.in_undo_grace(now))
    }

    fn running_locked_for_window(
        &self,
        _now: f64,
        boot_id: &str,
        in_window: bool,
        in_undo_grace: bool,
    ) -> bool {
        in_window
            && !in_undo_grace
            && match self.config.lock {
                LockKind::None => false,
                LockKind::Restart => {
                    self.rt.lock_boot_id.is_empty() || self.rt.lock_boot_id == boot_id
                }
                _ => true,
            }
    }

    /// Whether the running session may NOT be stopped right now.
    pub fn session_locked(&self, now: f64, boot_id: &str) -> bool {
        self.running_locked(now, boot_id) && self.rt.session_unlocked_until <= now
    }

    /// [`Block::session_locked`] computed from already-resolved `in_window` and
    /// `in_undo_grace` flags.
    pub fn session_locked_for_window(
        &self,
        now: f64,
        boot_id: &str,
        in_window: bool,
        in_undo_grace: bool,
    ) -> bool {
        self.running_locked_for_window(now, boot_id, in_window, in_undo_grace)
            && self.rt.session_unlocked_until <= now
    }

    /// Whether active daily usage metering locks the block's settings right now.
    fn metering_locked(&self, now: f64, boot_id: &str) -> bool {
        self.usage_metering_protected(now)
            && match self.config.lock {
                LockKind::None => false,
                LockKind::Restart => {
                    self.rt.lock_boot_id.is_empty() || self.rt.lock_boot_id == boot_id
                }
                _ => true,
            }
    }

    /// Whether the block's settings may NOT be weakened or deleted right now.
    pub fn settings_locked(&self, now: f64, boot_id: &str) -> bool {
        (self.running_locked(now, boot_id)
            || self.protection_active(now, boot_id)
            || self.metering_locked(now, boot_id))
            && self.rt.settings_unlocked_until <= now
    }

    /// [`Block::settings_locked`] computed from already-resolved `in_window`
    /// and `in_undo_grace` flags.
    pub fn settings_locked_for_window(
        &self,
        now: f64,
        boot_id: &str,
        in_window: bool,
        in_undo_grace: bool,
    ) -> bool {
        (self.running_locked_for_window(now, boot_id, in_window, in_undo_grace)
            || self.protection_active(now, boot_id)
            || self.metering_locked(now, boot_id))
            && self.rt.settings_unlocked_until <= now
    }

    /// Whether either the active session or settings protection is currently locked.
    pub fn locked(&self, now: f64, boot_id: &str) -> bool {
        self.session_locked(now, boot_id) || self.settings_locked(now, boot_id)
    }

    /// [`Block::locked`] computed from already-resolved `in_window` and
    /// `in_undo_grace` flags.
    pub fn locked_for_window(
        &self,
        now: f64,
        boot_id: &str,
        in_window: bool,
        in_undo_grace: bool,
    ) -> bool {
        self.session_locked_for_window(now, boot_id, in_window, in_undo_grace)
            || self.settings_locked_for_window(now, boot_id, in_window, in_undo_grace)
    }

    /// End of the current hardcore window: while it runs, nobody gets
    /// administrator rights. Breaks don't count as an end, and the initial
    /// undo grace window defers admin revocation until it expires.
    pub fn hardcore_until(&self, now: f64) -> Option<f64> {
        if self.config.lock != LockKind::Hardcore || self.in_undo_grace(now) {
            return None;
        }
        self.window(now).map(|w| w.1)
    }

    /// [`Block::hardcore_until`] computed from an already-resolved active
    /// `window` and `in_undo_grace` flag.
    pub fn hardcore_until_for_window(
        &self,
        _now: f64,
        window: Option<(f64, f64)>,
        in_undo_grace: bool,
    ) -> Option<f64> {
        if self.config.lock != LockKind::Hardcore || in_undo_grace {
            return None;
        }
        window.map(|w| w.1)
    }

    pub fn allowance_left(&self, now: f64) -> f64 {
        if self.config.allowance_minutes == 0 {
            return 0.0;
        }
        let used = self
            .rt
            .allowance_used
            .get(&today_key(now))
            .copied()
            .unwrap_or(0.0);
        (self.config.allowance_minutes as f64 * 60.0 - used).max(0.0)
    }

    /// Whether this block has an active periodic usage limit configured.
    pub fn usage_limit_active(&self) -> bool {
        self.config.usage_limit_enabled && self.config.usage_limit_minutes > 0
    }

    /// Bucket key in [`BlockRuntime::usage_used`] for `now` in `zone`.
    pub fn usage_period_key_in(&self, now: f64, zone: &TimeZone) -> String {
        usage_period_key_in(
            now,
            self.config.effective_usage_limit_period_minutes(),
            zone,
        )
    }

    /// Active usage seconds metered in the current period in `zone`.
    pub fn usage_used_today_in(&self, now: f64, zone: &TimeZone) -> f64 {
        let key = self.usage_period_key_in(now, zone);
        self.rt
            .usage_used
            .get(&key)
            .copied()
            .unwrap_or(0.0)
            .max(0.0)
    }

    /// Remaining daily usage seconds before automatic enforcement activates.
    pub fn usage_left(&self, now: f64) -> f64 {
        self.usage_left_in(now, &current_zone())
    }

    /// [`Block::usage_left`] in `zone`.
    pub fn usage_left_in(&self, now: f64, zone: &TimeZone) -> f64 {
        if !self.usage_limit_active() {
            return 0.0;
        }
        let limit = self.config.usage_limit_minutes as f64 * 60.0;
        (limit - self.usage_used_today_in(now, zone)).max(0.0)
    }

    /// Whether today's daily usage quota is actively metering and should
    /// protect block settings (unless skipped via `skip_until`).
    pub fn usage_metering_protected(&self, now: f64) -> bool {
        self.usage_metering_protected_in(now, &current_zone())
    }

    /// [`Block::usage_metering_protected`] in `zone`.
    pub fn usage_metering_protected_in(&self, now: f64, zone: &TimeZone) -> bool {
        self.usage_limit_active()
            && self.usage_used_today_in(now, zone) > 0.0
            && self.rt.skip_until <= now
    }

    /// Whether today's daily usage quota has been exhausted.
    pub fn usage_exhausted(&self, now: f64) -> bool {
        self.usage_exhausted_in(now, &current_zone())
    }

    /// [`Block::usage_exhausted`] in `zone`.
    pub fn usage_exhausted_in(&self, now: f64, zone: &TimeZone) -> bool {
        self.usage_limit_active()
            && self.usage_used_today_in(now, zone) >= self.config.usage_limit_minutes as f64 * 60.0
    }

    /// Enforcement window `(local_day_start, next_local_midnight)` when today's
    /// daily usage quota is exhausted (unless skipped early via `skip_until`).
    pub fn usage_window(&self, now: f64) -> Option<(f64, f64)> {
        self.usage_window_in(now, &current_zone())
    }

    /// [`Block::usage_window`] in `zone`.
    pub fn usage_window_in(&self, now: f64, zone: &TimeZone) -> Option<(f64, f64)> {
        if !self.usage_exhausted_in(now, zone) || self.rt.skip_until > now {
            return None;
        }
        usage_period_bounds_in(
            now,
            self.config.effective_usage_limit_period_minutes(),
            zone,
        )
    }
}

fn default_usage_limit_period_minutes() -> u32 {
    DEFAULT_USAGE_LIMIT_PERIOD_MINUTES
}

fn is_default_usage_limit_period_minutes(v: &u32) -> bool {
    *v == DEFAULT_USAGE_LIMIT_PERIOD_MINUTES
}

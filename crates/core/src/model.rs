//! Data model and pure blocking logic.
//!
//! Everything here is side-effect free and takes `now` (unix seconds)
//! explicitly so it can be unit-tested. The daemon owns the only mutable copy
//! of the state; the GUI only ever sees [`crate::protocol::BlockStatus`].

use std::borrow::{Borrow, Cow};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{BuildHasher, Hash};
use std::sync::Arc;

use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub const WEEK_MINUTES: u32 = 7 * 24 * 60;
pub const DAY: f64 = 86_400.0;

/// Process names that must never be killed, no matter what a user enters.
const PROTECTED: &[&str] = &["deepwork", "deepwork-daemon"];

/// Those of the desktop and its sessions, per system (lowercase, on Windows
/// without `.exe`).
#[cfg(not(any(windows, target_os = "macos")))]
const PROTECTED_HERE: &[&str] = &[
    "systemd",
    "init",
    "dbus-daemon",
    "dbus-broker",
    "gnome-shell",
    "gnome-session-binary",
    "kwin_wayland",
    "kwin_x11",
    "plasmashell",
    "xorg",
    "xwayland",
    "gdm",
    "sddm",
    "lightdm",
    "sshd",
    "login",
    "sudo",
    "su",
    "pkexec",
    "polkitd",
    "bash",
    "zsh",
    "fish",
    "sh",
    "dash",
    "pipewire",
    "wireplumber",
    "pulseaudio",
    "networkmanager",
    "mutter",
    "loginctl",
    "systemctl",
    "kworker",
    "xdg-desktop-portal",
];

#[cfg(windows)]
const PROTECTED_HERE: &[&str] = &[
    "applicationframehost",
    "atbroker",
    "audiodg",
    "cmd",
    "conhost",
    "consent",
    "credentialuibroker",
    "csrss",
    "ctfmon",
    "deepworkctl",
    "dllhost",
    "dwm",
    "explorer",
    "fontdrvhost",
    "livecaptions",
    "lockapp",
    "logonui",
    "lsaiso",
    "lsass",
    "magnify",
    "msiexec",
    "narrator",
    "openconsole",
    "osk",
    "powershell",
    "pwsh",
    "rundll32",
    "runtimebroker",
    "searchhost",
    "securityhealthsystray",
    "services",
    "shellexperiencehost",
    "shellhost",
    "sihost",
    "smss",
    "spoolsv",
    "startmenuexperiencehost",
    "svchost",
    "taskhostw",
    "textinputhost",
    "userinit",
    "utilman",
    "voiceaccess",
    "wininit",
    "winlogon",
    "wudfhost",
];

#[cfg(target_os = "macos")]
const PROTECTED_HERE: &[&str] = &[
    "deepworkctl",
    "bash",
    "cfprefsd",
    "controlcenter",
    "controlstrip",
    "coreauthd",
    "coreservicesuiagent",
    "distnoted",
    "dock",
    "finder",
    "kernel_task",
    "launchd",
    "launchservicesd",
    "login",
    "loginwindow",
    "lsd",
    "notificationcenter",
    "secd",
    "securityagent",
    "sh",
    "sshd",
    "su",
    "sudo",
    "systemuiserver",
    "tccd",
    "universalaccessd",
    "usereventagent",
    "windowmanager",
    "windowserver",
    "zsh",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError(pub String);

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValidationError {}

fn invalid<T>(msg: impl Into<String>) -> Result<T, ValidationError> {
    Err(ValidationError(msg.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LockKind {
    /// Can be stopped at any time.
    #[default]
    None,
    /// Type a string of random characters to unlock.
    Random,
    /// Somebody else's password unlocks it.
    Password,
    /// Wait out a persisted cooldown timer, then confirm unlock during a short claim window.
    Cooldown,
    /// Unlocks only after the computer restarts.
    Restart,
    /// Cannot be unlocked until the block ends.
    Strict,
    /// Strict, and while the block runs nobody gets administrator rights
    /// (sudo, su, pkexec, polkit), VPN tunnels are refused and the network
    /// protections are always on.
    Hardcore,
}

impl LockKind {
    pub const ALL: [LockKind; 7] = [
        LockKind::None,
        LockKind::Random,
        LockKind::Password,
        LockKind::Cooldown,
        LockKind::Restart,
        LockKind::Strict,
        LockKind::Hardcore,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LockKind::None => "No lock",
            LockKind::Random => "Random text",
            LockKind::Password => "Password",
            LockKind::Cooldown => "Cooldown",
            LockKind::Restart => "Until restart",
            LockKind::Strict => "Strict",
            LockKind::Hardcore => "Hardcore",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            LockKind::None => "Stop the block whenever you like",
            LockKind::Random => "Type a string of random characters to unlock",
            LockKind::Password => "Unlock with a password somebody else keeps",
            LockKind::Cooldown => "Wait out a cooldown delay before confirming unlock",
            LockKind::Restart => "Unlock only after restarting the computer",
            LockKind::Strict => "No way out until the time is up",
            LockKind::Hardcore => "Strict, and nobody gets admin rights until the time is up",
        }
    }

    /// Can only be waited out.
    pub fn is_strict(self) -> bool {
        matches!(self, LockKind::Strict | LockKind::Hardcore)
    }
}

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

/// Filter list every hardcore block includes, so tunnels can't get around it.
pub const HARDCORE_LIST: &str = "vpn";
/// Longest time hardcore blocks may keep administrator rights away in one
/// go, all hardcore blocks together.
pub const MAX_HARDCORE_SECONDS: f64 = 7.0 * DAY;
/// How long administrator rights must be back before hardcore blocks may
/// take them away again: shorter gaps between hardcore blocks count as one
/// stretch for [`MAX_HARDCORE_SECONDS`], and after that long a stretch the
/// rights come back for at least this long.
pub const HARDCORE_BREAK: f64 = 3600.0;
/// Minimum configurable delay for [`LockKind::Cooldown`] (in minutes).
pub const MIN_COOLDOWN_MINUTES: u32 = 5;
/// Maximum configurable delay for [`LockKind::Cooldown`] (in minutes).
pub const MAX_COOLDOWN_MINUTES: u32 = 120;
/// Default delay for [`LockKind::Cooldown`] (in minutes).
pub const DEFAULT_COOLDOWN_MINUTES: u32 = 15;
/// Short claim window (seconds) after a cooldown countdown finishes during
/// which the user must confirm unlock, or the block stays locked.
pub const COOLDOWN_CLAIM_WINDOW: f64 = 5.0 * 60.0;
/// Short undo grace window (seconds) after starting a `Strict` or `Hardcore`
/// session before irreversible lock state and Hardcore admin revocation arm.
pub const STRICT_UNDO_GRACE: f64 = 60.0;
/// Maximum horizon (days) for `protect_until` dates.
pub const MAX_PROTECT_DAYS: u32 = 90;
/// Maximum horizon (seconds) for `protect_until` dates.
pub const MAX_PROTECT_SECONDS: f64 = MAX_PROTECT_DAYS as f64 * DAY;
/// Daemon-enforced cooldown before stopping, deleting, weakening, or taking a
/// break from an active unlocked (`LockKind::None`) block.
pub const EXIT_COOLDOWN_SECONDS: f64 = 30.0;
/// How long a completed exit cooldown stays ready before a fresh cooldown is
/// required.
pub const EXIT_COOLDOWN_GRACE: f64 = 60.0;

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
    /// Apps to block, or with [`AppMode::Allow`] the only ones allowed.
    pub apps: Vec<String>,
    pub app_mode: AppMode,
    /// Ids of built-in filter lists (see [`crate::lists`]).
    pub lists: Vec<String>,
    /// `[start, end)` ranges in minutes of the week, Monday 00:00 = 0.
    pub schedule: Vec<[u32; 2]>,
    pub schedule_enabled: bool,
    #[serde(default)]
    pub lock: LockKind,
    pub random_length: u32,
    /// Minutes to wait before a [`LockKind::Cooldown`] unlock can be confirmed.
    pub cooldown_minutes: u32,
    /// Minutes per day the block may be paused.
    pub allowance_minutes: u32,
    /// Pomodoro: focus minutes before a break (0 = off).
    pub break_every: u32,
    /// Pomodoro: break minutes.
    pub break_length: u32,
    /// Settings cannot be weakened before this timestamp.
    pub protect_until: f64,
}

pub const MIN_RANDOM_LENGTH: u32 = 24;
pub const MAX_RANDOM_LENGTH: u32 = 500;

impl Default for BlockConfig {
    fn default() -> Self {
        Self {
            name: "New block".into(),
            color: "blue".into(),
            websites: vec![],
            website_mode: WebsiteMode::Block,
            website_exceptions: vec![],
            apps: vec![],
            app_mode: AppMode::Block,
            lists: vec![],
            schedule: vec![],
            schedule_enabled: false,
            lock: LockKind::Random,
            random_length: 32,
            cooldown_minutes: DEFAULT_COOLDOWN_MINUTES,
            allowance_minutes: 0,
            break_every: 0,
            break_length: 0,
            protect_until: 0.0,
        }
    }
}

impl BlockConfig {
    /// Websites this block denies: its own (unless [`WebsiteMode::Allow`]) plus
    /// those of every included filter list, minus non-hardcore
    /// [`BlockConfig::website_exceptions`] in [`WebsiteMode::Block`].
    pub fn effective_websites(&self) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = match self.website_mode {
            WebsiteMode::Block => self.websites.iter().cloned().collect(),
            WebsiteMode::Allow => BTreeSet::new(),
        };
        for l in self.effective_lists() {
            out.extend(l.websites.iter().map(|w| w.to_string()));
        }
        if self.website_mode == WebsiteMode::Block && !self.website_exceptions.is_empty() {
            let exceptions: HashSet<&str> =
                self.website_exceptions.iter().map(String::as_str).collect();
            out.retain(|d| !domain_matches_set(d, &exceptions));
            if self.lock == LockKind::Hardcore
                && let Some(hc) = crate::lists::get(HARDCORE_LIST)
            {
                out.extend(hc.websites.iter().map(|w| w.to_string()));
            }
        }
        out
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

    pub fn blocks_nothing(&self) -> bool {
        if self.allowed_websites().is_some() || self.allowed_apps().is_some() {
            return false;
        }
        if !self.apps.is_empty() {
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
            return !self
                .lists
                .iter()
                .filter_map(|id| crate::lists::get(id))
                .any(|l| !l.websites.is_empty());
        }
        let excluded = |d: &str| {
            self.website_exceptions
                .iter()
                .any(|ex| domain_matches(d, ex))
        };
        if self.websites.iter().any(|d| !excluded(d)) {
            return false;
        }
        for l in self.lists.iter().filter_map(|id| crate::lists::get(id)) {
            if l.websites.iter().any(|d| !excluded(d)) {
                return false;
            }
        }
        true
    }
}

/// Default advance warning lead times (in minutes) before a scheduled block
/// starts or a break ends.
pub const DEFAULT_WARNING_MINUTES: &[u32] = &[5, 1];
/// Maximum number of distinct advance warning lead times.
pub const MAX_WARNING_MINUTES_COUNT: usize = 5;
/// Maximum advance warning lead time in minutes.
pub const MAX_WARNING_MINUTES: u32 = 60;

/// Global switches that make website blocking harder to get around, plus
/// notification preferences.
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
    /// before a scheduled block starts or a break ends. Empty disables warnings.
    pub warning_minutes: Vec<u32>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            block_doh: true,
            https_filter: false,
            warning_minutes: DEFAULT_WARNING_MINUTES.to_vec(),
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

/// Validate and normalize [`Settings`] coming from a client.
pub fn validate_settings(mut settings: Settings) -> Result<Settings, ValidationError> {
    settings.warning_minutes = validate_warning_minutes(&settings.warning_minutes)?;
    Ok(settings)
}

/// Changes that make blocking easier to bypass (refused while locked).
pub fn settings_weakening(old: &Settings, new: &Settings) -> Vec<&'static str> {
    let mut r = vec![];
    if old.block_doh && !new.block_doh {
        r.push("turn off encrypted DNS blocking");
    }
    if old.https_filter && !new.https_filter {
        r.push("turn off HTTPS filtering");
    }
    r
}

/// Upper limit for a block's own websites (imports can be large).
pub const MAX_WEBSITES: usize = 20_000;
pub const MAX_APPS: usize = 2_000;

pub const COLORS: &[&str] = &[
    "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple",
];

/// Which lock scope an unlock challenge or unlock response applies to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnlockScope {
    /// Temporarily allow stopping an active session or scheduled window.
    #[default]
    Session,
    /// Temporarily allow weakening block settings, deleting the block, or relaxing app settings.
    Settings,
}

/// Which action on an active unlocked (`LockKind::None`) block an exit
/// cooldown applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitCooldownAction {
    Stop,
    Delete,
    Update,
    Break,
}

/// State that only the daemon writes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockRuntime {
    pub session_start: f64,
    pub session_until: f64,
    /// A scheduled window was stopped early; ignore the schedule until then.
    pub skip_until: f64,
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
    /// Boot in which the current window was locked (restart lock).
    pub lock_boot_id: String,
    /// Boot in which the "protect until" date was set (restart lock).
    pub protect_boot_id: String,
    /// Timestamp when a pending [`LockKind::Cooldown`] unlock finishes counting
    /// down and enters its claim window (`0.0` = no pending request).
    pub cooldown_unlock_at: f64,
    /// End of the short undo grace window after starting a `Strict` or
    /// `Hardcore` session (`0.0` = not in grace window).
    pub undo_grace_until: f64,
    /// Per-action exit cooldown deadlines for an active `LockKind::None` block.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exit_cooldowns: BTreeMap<ExitCooldownAction, f64>,
    /// date (YYYY-MM-DD) -> seconds of allowance used.
    pub allowance_used: BTreeMap<String, f64>,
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

// --------------------------------------------------------------------------- validation

/// Whether `domain` equals `rule` or is a subdomain of `rule` (both lowercase
/// bare hostnames).
pub fn domain_matches(domain: &str, rule: &str) -> bool {
    domain == rule
        || domain
            .strip_suffix(rule)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// Lookup set of domain rules used by [`domain_matches_set`].
pub trait DomainSet {
    fn contains_domain(&self, domain: &str) -> bool;
}

impl<T: Borrow<str> + Eq + Hash, S: BuildHasher> DomainSet for HashSet<T, S> {
    #[inline]
    fn contains_domain(&self, domain: &str) -> bool {
        self.contains(domain)
    }
}

impl<T: Borrow<str> + Ord> DomainSet for BTreeSet<T> {
    #[inline]
    fn contains_domain(&self, domain: &str) -> bool {
        self.contains(domain)
    }
}

/// Whether `set` contains `domain` or any dot-delimited parent suffix of
/// `domain`, matching the exact semantics of [`domain_matches`].
#[inline]
pub fn domain_matches_set<S: DomainSet + ?Sized>(domain: &str, set: &S) -> bool {
    let mut s = domain;
    loop {
        if set.contains_domain(s) {
            return true;
        }
        match s.find('.') {
            Some(i) => s = &s[i + 1..],
            None => return false,
        }
    }
}

/// Single-pass validator for already-normalized lowercase ASCII hostnames
/// without URL syntax, wildcards, leading/trailing dots, or `www.` prefix.
#[inline]
fn is_plain_lowercase_domain(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 4 || bytes.len() > 253 {
        return false;
    }
    if bytes.starts_with(b"www.") {
        return false;
    }
    let mut label_len = 0usize;
    let mut label_count = 0usize;
    let mut label_all_digits = true;
    let mut prev = b'.';
    for &b in bytes {
        if b == b'.' {
            if label_len == 0 || label_len > 63 || prev == b'-' {
                return false;
            }
            label_count += 1;
            label_len = 0;
            label_all_digits = true;
        } else if b.is_ascii_lowercase() {
            label_len += 1;
            label_all_digits = false;
        } else if b.is_ascii_digit() {
            label_len += 1;
        } else if b == b'-' {
            if label_len == 0 {
                return false;
            }
            label_len += 1;
            label_all_digits = false;
        } else {
            return false;
        }
        prev = b;
    }
    label_count >= 1 && (2..=63).contains(&label_len) && prev != b'-' && !label_all_digits
}

/// Normalize and validate a website domain, borrowing directly from `raw`
/// when the normalized hostname is already lowercase ASCII.
pub(crate) fn normalize_domain_cow(raw: &str) -> Result<Cow<'_, str>, ValidationError> {
    if is_plain_lowercase_domain(raw) {
        return Ok(Cow::Borrowed(raw));
    }
    let trimmed = raw.trim();
    if is_plain_lowercase_domain(trimmed) {
        return Ok(Cow::Borrowed(trimmed));
    }
    let mut s = trimmed;
    if let Some(i) = s.find("://") {
        s = &s[i + 3..];
    }
    if let Some(i) = s.find(['/', '?', '#']) {
        s = &s[..i];
    }
    if let Some(i) = s.rfind('@') {
        s = &s[i + 1..];
    }
    if let Some(i) = s.find(':') {
        s = &s[..i];
    }
    s = s.trim_matches('.');
    while let Some(rest) = s.strip_prefix("*.") {
        s = rest;
    }
    if s.as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"www."))
        && s.bytes().filter(|&b| b == b'.').count() >= 2
    {
        s = &s[4..];
    }

    if s.len() > 253 {
        return invalid(format!("“{}” is not a valid website", trimmed));
    }

    let mut label_count = 0usize;
    let mut last_label = "";
    let mut has_upper = false;
    for label in s.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 63
            || bytes[0] == b'-'
            || bytes[bytes.len() - 1] == b'-'
        {
            return invalid(format!("“{}” is not a valid website", trimmed));
        }
        for &b in bytes {
            if b.is_ascii_uppercase() {
                has_upper = true;
            } else if !(b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return invalid(format!("“{}” is not a valid website", trimmed));
            }
        }
        label_count += 1;
        last_label = label;
    }

    let tld_ok = last_label.len() >= 2 && !last_label.bytes().all(|b| b.is_ascii_digit());
    if label_count < 2 || !tld_ok {
        return invalid(format!("“{}” is not a valid website", trimmed));
    }

    if has_upper {
        Ok(Cow::Owned(s.to_ascii_lowercase()))
    } else {
        Ok(Cow::Borrowed(s))
    }
}

pub fn normalize_domain(raw: &str) -> Result<String, ValidationError> {
    normalize_domain_cow(raw).map(Cow::into_owned)
}

pub fn is_protected_process(name: &str) -> bool {
    let n = name.to_lowercase();
    let n = if cfg!(windows) {
        n.strip_suffix(".exe").unwrap_or(&n)
    } else {
        &n
    };
    PROTECTED.contains(&n) || PROTECTED_HERE.contains(&n) || (cfg!(windows) && is_shell_package(n))
}

/// Packages that are parts of Windows (Start menu, search, Settings): their
/// family names end in its publisher id.
pub(crate) fn is_shell_package(family: &str) -> bool {
    family.to_lowercase().ends_with("_cw5n1h2txyewy")
}

/// Prefix for rules that match a substring of a process's full command line,
/// e.g. `cmd:net.minecraft.client.main.Main` for a Java game.
pub const CMD_PREFIX: &str = "cmd:";

/// Whether `path` is a canonical absolute Unix path (starts with `/`, has no
/// empty segments, and has no `.` or `..` segments).
pub fn is_canonical_linux_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    !rest.is_empty()
        && !path.contains('\0')
        && !path.contains('\n')
        && rest
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

#[cfg(target_os = "linux")]
enum LinuxAllowPathMode {
    StrictCanonical,
    ResolveSymlinks,
}

#[cfg(target_os = "linux")]
fn validate_linux_allow_path(
    path: &str,
    mode: LinuxAllowPathMode,
) -> Result<String, ValidationError> {
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    let canonical = std::fs::canonicalize(path).map_err(|_| {
        ValidationError(format!(
            "“{path}” does not exist or cannot be resolved; allow-only rules on Linux require a canonical root-owned executable path"
        ))
    })?;
    let canonical_str = match mode {
        LinuxAllowPathMode::StrictCanonical => {
            if canonical != Path::new(path) {
                return invalid(format!(
                    "“{path}” is not a canonical path (resolves to “{}”); use the canonical path instead",
                    canonical.display()
                ));
            }
            path
        }
        LinuxAllowPathMode::ResolveSymlinks => canonical
            .to_str()
            .filter(|s| is_canonical_linux_path(s))
            .ok_or_else(|| {
                ValidationError(format!(
                    "“{path}” does not resolve to a valid UTF-8 canonical path"
                ))
            })?,
    };
    let meta = std::fs::metadata(&canonical).map_err(|_| {
        ValidationError(format!(
            "“{path}” cannot be inspected; allow-only rules on Linux require a canonical root-owned executable path"
        ))
    })?;
    if !meta.is_file() {
        return invalid(format!(
            "“{path}” is not a regular executable file; allow-only rules on Linux require a canonical root-owned executable path"
        ));
    }
    if meta.uid() != 0 {
        return invalid(format!(
            "“{path}” is not owned by root; allow-only rules on Linux require a canonical root-owned executable path"
        ));
    }
    Ok(canonical_str.to_string())
}

/// Verify that a Linux allow-only rule refers to an existing, canonical,
/// root-owned executable file on disk.
#[cfg(target_os = "linux")]
pub fn verify_linux_allow_path(path: &str) -> Result<(), ValidationError> {
    if !is_canonical_linux_path(path) {
        return invalid(format!(
            "“{path}”: allow-only rules on Linux must be canonical absolute executable paths (e.g. /usr/bin/firefox)"
        ));
    }
    validate_linux_allow_path(path, LinuxAllowPathMode::StrictCanonical).map(|_| ())
}

/// Resolve a user-entered Linux allow-only path (following symlinks via
/// [`std::fs::canonicalize`]), verify that the target is an existing
/// root-owned regular file, and return its canonical path string.
#[cfg(target_os = "linux")]
pub fn resolve_linux_allow_path(path: &str) -> Result<String, ValidationError> {
    let trimmed = path.trim();
    if !trimmed.starts_with('/') || trimmed.contains('\0') || trimmed.contains('\n') {
        return invalid(format!(
            "“{trimmed}”: allow-only rules on Linux must be absolute executable paths (e.g. /usr/bin/firefox)"
        ));
    }
    validate_linux_allow_path(trimmed, LinuxAllowPathMode::ResolveSymlinks)
}

/// A rule for an app to block. See [`normalize_app_rule`] for ones to allow.
pub fn normalize_app(raw: &str) -> Result<String, ValidationError> {
    normalize_app_rule(raw, AppMode::Block)
}

/// A rule for an app to block or, with [`AppMode::Allow`], to allow (system
/// processes may be allowed; they are never closed anyway).
pub fn normalize_app_rule(raw: &str, mode: AppMode) -> Result<String, ValidationError> {
    let s = raw.trim();
    #[cfg(target_os = "linux")]
    if mode == AppMode::Allow {
        if s.is_empty() || s.len() > 4096 || s.contains('\0') || s.contains('\n') {
            return invalid(format!("“{s}” is not a valid application"));
        }
        if !is_canonical_linux_path(s) {
            return invalid(format!(
                "“{s}”: allow-only rules on Linux must be canonical absolute executable paths (e.g. /usr/bin/firefox)"
            ));
        }
        return Ok(s.to_string());
    }
    if let Some(needle) = s.strip_prefix(CMD_PREFIX) {
        let needle = needle.trim();
        // Short substrings would match far too much.
        if needle.chars().count() < 6 || needle.contains('\0') || needle.contains('\n') {
            return invalid(format!(
                "“{s}”: a command-line rule needs at least 6 characters after “cmd:”"
            ));
        }
        return Ok(format!("{CMD_PREFIX}{needle}"));
    }
    if s.is_empty() || s.len() > 4096 || s.contains('\0') || s.contains('\n') {
        return invalid(format!("“{s}” is not a valid application"));
    }
    // C:/Games/x.exe is C:\Games\x.exe.
    let path = s.get(1..3).is_some_and(|p| p == ":\\" || p == ":/");
    let s = &if path {
        s.replace('/', "\\")
    } else {
        s.to_string()
    };
    if !s.starts_with('/') && s.contains('/') {
        return invalid(format!("“{s}” is not a valid application name"));
    }
    let base = s.rsplit(['/', '\\']).next().unwrap_or(s);
    if mode == AppMode::Block && is_protected_process(base) {
        return invalid(format!("“{s}” is a system process and cannot be blocked"));
    }
    Ok(s.to_string())
}

pub fn normalize_schedule(ranges: &[[u32; 2]]) -> Vec<[u32; 2]> {
    let mut clean: Vec<[u32; 2]> = ranges
        .iter()
        .map(|r| [r[0].min(WEEK_MINUTES), r[1].min(WEEK_MINUTES)])
        .filter(|r| r[1] > r[0])
        .collect();
    clean.sort();
    let mut merged: Vec<[u32; 2]> = Vec::new();
    for r in clean {
        match merged.last_mut() {
            Some(last) if r[0] <= last[1] => last[1] = last[1].max(r[1]),
            _ => merged.push(r),
        }
    }
    merged
}

pub fn schedule_minutes(ranges: &[[u32; 2]]) -> BTreeSet<u32> {
    ranges.iter().flat_map(|r| r[0]..r[1]).collect()
}

/// Validate and normalize a config coming from a client.
pub fn validate_config(c: BlockConfig) -> Result<BlockConfig, ValidationError> {
    validate_config_at(c, crate::now())
}

/// Validate and normalize a config relative to `now` (unix seconds).
pub fn validate_config_at(mut c: BlockConfig, now: f64) -> Result<BlockConfig, ValidationError> {
    c.name = c.name.trim().chars().take(80).collect();
    if c.name.is_empty() {
        c.name = "Untitled block".into();
    }
    if !COLORS.contains(&c.color.as_str()) {
        c.color = "blue".into();
    }
    let mut seen = BTreeSet::new();
    c.websites = c
        .websites
        .iter()
        .filter(|w| !w.trim().is_empty())
        .map(|w| normalize_domain(w))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|w| seen.insert(w.clone()))
        .collect();
    let mut seen = BTreeSet::new();
    c.website_exceptions = c
        .website_exceptions
        .iter()
        .filter(|w| !w.trim().is_empty())
        .map(|w| normalize_domain(w))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|w| seen.insert(w.clone()))
        .collect();
    let mut seen = BTreeSet::new();
    c.apps = c
        .apps
        .iter()
        .filter(|a| !a.trim().is_empty())
        .map(|a| normalize_app_rule(a, c.app_mode))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|a| seen.insert(a.to_lowercase()))
        .collect();
    if c.websites.len() > MAX_WEBSITES {
        return invalid(format!(
            "A block can hold at most {MAX_WEBSITES} websites (this one has {})",
            c.websites.len()
        ));
    }
    if c.website_exceptions.len() > MAX_WEBSITES {
        return invalid(format!(
            "A block can hold at most {MAX_WEBSITES} website exceptions (this one has {})",
            c.website_exceptions.len()
        ));
    }
    if c.apps.len() > MAX_APPS {
        return invalid(format!(
            "A block can hold at most {MAX_APPS} apps (this one has {})",
            c.apps.len()
        ));
    }
    let mut seen = BTreeSet::new();
    for id in &c.lists {
        if crate::lists::get(id).is_none() {
            return invalid(format!("Unknown filter list “{id}”"));
        }
    }
    c.lists.retain(|id| seen.insert(id.clone()));
    c.schedule = normalize_schedule(&c.schedule);
    c.random_length = c.random_length.clamp(MIN_RANDOM_LENGTH, MAX_RANDOM_LENGTH);
    c.cooldown_minutes = c
        .cooldown_minutes
        .clamp(MIN_COOLDOWN_MINUTES, MAX_COOLDOWN_MINUTES);
    c.allowance_minutes = c.allowance_minutes.min(24 * 60);
    c.break_every = c.break_every.min(24 * 60);
    c.break_length = c.break_length.min(24 * 60);
    if !c.protect_until.is_finite() || c.protect_until < 0.0 {
        c.protect_until = 0.0;
    }
    if c.protect_until > now + MAX_PROTECT_SECONDS {
        return invalid(format!(
            "Protection date can be at most {MAX_PROTECT_DAYS} days from now"
        ));
    }
    Ok(c)
}

/// Explain why replacing `old` with `new` would make a block less strict.
///
/// Adding websites/apps/schedule time, lengthening the random text or
/// extending the protection date are all allowed while a block is locked;
/// nothing else is. `new` must already be validated.
pub fn weakening_reasons(
    old: &BlockConfig,
    new: &BlockConfig,
    password_change: bool,
) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    // Compare what actually gets blocked, so moving a site from the block's
    // own list into a filter list (or the other way round) is fine.
    if !old
        .effective_websites()
        .is_subset(&new.effective_websites())
    {
        reasons.push("remove websites");
    }
    match (old.allowed_websites(), new.allowed_websites()) {
        (None, None) => {}
        (Some(old_allowed), Some(new_allowed)) => {
            let old_allowed: BTreeSet<&str> = old_allowed.iter().map(String::as_str).collect();
            if new_allowed
                .iter()
                .any(|w| !old_allowed.contains(w.as_str()))
            {
                reasons.push("allow more websites");
            }
        }
        _ => reasons.push("switch between blocking and allowing websites"),
    }
    let old_exceptions: BTreeSet<&str> =
        old.website_exceptions.iter().map(String::as_str).collect();
    if new
        .website_exceptions
        .iter()
        .any(|e| !old_exceptions.contains(e.as_str()))
    {
        reasons.push("add website exceptions");
    }
    let new_apps: BTreeSet<_> = new
        .effective_apps()
        .iter()
        .map(|a| a.to_lowercase())
        .collect();
    if old
        .effective_apps()
        .iter()
        .any(|a| !new_apps.contains(&a.to_lowercase()))
    {
        reasons.push("remove applications");
    }
    match (old.allowed_apps(), new.allowed_apps()) {
        (None, None) => {}
        (Some(old_allowed), Some(new_allowed)) => {
            let old_allowed: BTreeSet<_> = old_allowed.iter().map(|a| a.to_lowercase()).collect();
            if new_allowed
                .iter()
                .any(|a| !old_allowed.contains(&a.to_lowercase()))
            {
                reasons.push("allow more applications");
            }
        }
        _ => reasons.push("switch between blocking and allowing applications"),
    }
    if old.schedule_enabled {
        if !new.schedule_enabled {
            reasons.push("turn off the schedule");
        } else if !schedule_minutes(&old.schedule).is_subset(&schedule_minutes(&new.schedule)) {
            reasons.push("shrink the schedule");
        }
    }
    if new.lock != old.lock && old.lock != LockKind::None {
        reasons.push("change the lock type");
    }
    if old.lock == LockKind::Random && new.random_length < old.random_length {
        reasons.push("shorten the unlock text");
    }
    if old.lock == LockKind::Cooldown && new.cooldown_minutes < old.cooldown_minutes {
        reasons.push("shorten the cooldown delay");
    }
    if new.allowance_minutes > old.allowance_minutes {
        reasons.push("increase the allowance");
    }
    let old_breaks = old.break_every > 0 && old.break_length > 0;
    let new_breaks = new.break_every > 0 && new.break_length > 0;
    if new_breaks
        && (!old_breaks || new.break_every < old.break_every || new.break_length > old.break_length)
    {
        reasons.push("add or lengthen breaks");
    }
    if new.protect_until < old.protect_until {
        reasons.push("shorten the protection period");
    }
    if password_change && old.lock == LockKind::Password {
        reasons.push("change the password");
    }
    reasons
}

// --------------------------------------------------------------------------- time

pub use jiff::tz::TimeZone;

/// The system's time zone, as it is now.
pub fn system_zone() -> TimeZone {
    TimeZone::system()
}

thread_local! {
    static PINNED_ZONE: RefCell<Option<TimeZone>> = const { RefCell::new(None) };
    static SCHEDULE_COMPILATIONS: Cell<usize> = const { Cell::new(0) };
    static MINUTE_OF_WEEK_CALLS: Cell<usize> = const { Cell::new(0) };
}

/// Number of times [`merged_unrolled_schedule`] has run on the current thread.
#[doc(hidden)]
pub fn schedule_compile_count() -> usize {
    SCHEDULE_COMPILATIONS.get()
}

/// Number of times [`minute_of_week_in`] has run on the current thread.
#[doc(hidden)]
pub fn minute_of_week_call_count() -> usize {
    MINUTE_OF_WEEK_CALLS.get()
}

/// Make this thread use `zone` for schedules and dates from now on. The
/// system's zone can change between two looks at it, so the service looks
/// once and decides everything about a request in that zone.
pub fn pin_zone(zone: TimeZone) {
    PINNED_ZONE.set(Some(zone));
}

/// The time zone schedules follow: the one pinned on this thread, otherwise
/// the system's.
pub fn current_zone() -> TimeZone {
    PINNED_ZONE
        .with_borrow(Clone::clone)
        .unwrap_or_else(system_zone)
}

/// How many seconds `zone` is ahead of UTC at `ts`.
pub fn utc_offset(zone: &TimeZone, ts: f64) -> i32 {
    jiff::Timestamp::from_second(ts.floor() as i64).map_or(0, |t| zone.to_offset(t).seconds())
}

/// A time zone that is always `seconds` ahead of UTC (within ±25 hours).
pub fn fixed_zone(seconds: i32) -> TimeZone {
    jiff::tz::Offset::from_seconds(seconds).map_or(TimeZone::UTC, TimeZone::fixed)
}

/// Whether the clocks of two time zones show different times at `ts`
/// (daylight saving time doesn't make a zone differ from itself).
pub fn zones_differ(a: &TimeZone, b: &TimeZone, ts: f64) -> bool {
    utc_offset(a, ts) != utc_offset(b, ts)
}

/// A Unix timestamp in the time zone schedules follow.
pub fn local_time(ts: f64) -> Option<jiff::ZonedDateTime> {
    local_time_in(ts, &current_zone())
}

fn local_time_in(ts: f64, zone: &TimeZone) -> Option<jiff::ZonedDateTime> {
    let t = jiff::Timestamp::from_second(ts.floor() as i64).ok()?;
    Some(t.to_zoned_datetime(zone.clone()))
}

pub fn minute_of_week(ts: f64) -> f64 {
    minute_of_week_in(ts, &current_zone())
}

pub fn minute_of_week_in(ts: f64, zone: &TimeZone) -> f64 {
    MINUTE_OF_WEEK_CALLS.set(MINUTE_OF_WEEK_CALLS.get().wrapping_add(1));
    let d = local_time_in(ts, zone).unwrap_or_else(jiff::ZonedDateTime::now);
    d.weekday().to_monday_zero_offset() as f64 * 1440.0
        + d.hour() as f64 * 60.0
        + d.minute() as f64
        + (d.second() as f64 + ts.fract()) / 60.0
}

pub fn today_key(ts: f64) -> String {
    today_key_in(ts, &current_zone())
}

/// [`today_key`] in the given time zone.
pub fn today_key_in(ts: f64, zone: &TimeZone) -> String {
    local_time_in(ts, zone)
        .unwrap_or_else(jiff::ZonedDateTime::now)
        .strftime("%Y-%m-%d")
        .to_string()
}

fn merged_unrolled_schedule(ranges: &[[u32; 2]]) -> Vec<[f64; 2]> {
    SCHEDULE_COMPILATIONS.set(SCHEDULE_COMPILATIONS.get().wrapping_add(1));
    if ranges.is_empty() {
        return Vec::new();
    }
    let mut unrolled: Vec<[f64; 2]> = (0..3)
        .flat_map(|k| {
            ranges.iter().map(move |r| {
                let off = (k * WEEK_MINUTES) as f64;
                [r[0] as f64 + off, r[1] as f64 + off]
            })
        })
        .collect();
    unrolled.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut merged: Vec<[f64; 2]> = Vec::new();
    for r in unrolled {
        match merged.last_mut() {
            Some(last) if r[0] <= last[1] => last[1] = last[1].max(r[1]),
            _ => merged.push(r),
        }
    }
    merged
}

/// Precomputed 3-week unrolled, sorted, merged schedule ranges for
/// zero-allocation `O(log R)` window and upcoming-start lookups.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CompiledSchedule {
    merged: Vec<[f64; 2]>,
}

impl CompiledSchedule {
    /// Compile a weekly schedule (normalized or raw `[start, end]` minute ranges).
    pub fn new(ranges: &[[u32; 2]]) -> Self {
        Self {
            merged: merged_unrolled_schedule(ranges),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.merged.is_empty()
    }

    /// `(start, end)` timestamps of the scheduled window containing `now`,
    /// given `mow = minute_of_week_in(now, zone)`.
    ///
    /// Ranges that touch across the Sunday→Monday wrap count as one window. A
    /// schedule covering the whole week reports a rolling one-week horizon.
    pub fn window_at_mow(&self, now: f64, mow: f64) -> Option<(f64, f64)> {
        if self.merged.is_empty() || !mow.is_finite() {
            return None;
        }
        let pos = mow + WEEK_MINUTES as f64;
        let idx = self.merged.partition_point(|r| r[0] <= pos);
        let w = self.merged.get(idx.checked_sub(1)?)?;
        if pos >= w[1] {
            return None;
        }
        if w[1] - w[0] >= (3 * WEEK_MINUTES) as f64 {
            return Some((now - DAY, now + 7.0 * DAY));
        }
        Some((now - (pos - w[0]) * 60.0, now + (w[1] - pos) * 60.0))
    }

    /// [`Self::window_at_mow`] evaluated in `zone`.
    pub fn window_in(&self, now: f64, zone: &TimeZone) -> Option<(f64, f64)> {
        if self.merged.is_empty() {
            return None;
        }
        self.window_at_mow(now, minute_of_week_in(now, zone))
    }

    /// Timestamp of the next scheduled window start after (or at, if
    /// `inclusive`) `at`, given `mow = minute_of_week_in(at, zone)`.
    pub fn next_start_at_mow(&self, at: f64, mow: f64, inclusive: bool) -> Option<f64> {
        if self.merged.is_empty() || !mow.is_finite() {
            return None;
        }
        let pos = mow + WEEK_MINUTES as f64;
        let idx = if inclusive {
            self.merged.partition_point(|r| r[0] < pos)
        } else {
            self.merged.partition_point(|r| r[0] <= pos)
        };
        let w = self.merged.get(idx)?;
        Some(at + (w[0] - pos) * 60.0)
    }

    /// [`Self::next_start_at_mow`] evaluated in `zone`.
    pub fn next_start_from_in(&self, at: f64, inclusive: bool, zone: &TimeZone) -> Option<f64> {
        if self.merged.is_empty() {
            return None;
        }
        self.next_start_at_mow(at, minute_of_week_in(at, zone), inclusive)
    }
}

/// `(start, end)` timestamps of the scheduled window containing `now`.
///
/// Ranges that touch across the Sunday→Monday wrap count as one window. A
/// schedule covering the whole week reports a rolling one-week horizon.
pub fn schedule_window(ranges: &[[u32; 2]], now: f64) -> Option<(f64, f64)> {
    schedule_window_in(ranges, now, &current_zone())
}

/// [`schedule_window`] in the given time zone.
pub fn schedule_window_in(ranges: &[[u32; 2]], now: f64, zone: &TimeZone) -> Option<(f64, f64)> {
    CompiledSchedule::new(ranges).window_in(now, zone)
}

fn next_schedule_start_from(
    ranges: &[[u32; 2]],
    at: f64,
    inclusive: bool,
    zone: &TimeZone,
) -> Option<f64> {
    CompiledSchedule::new(ranges).next_start_from_in(at, inclusive, zone)
}

/// Timestamp of the next scheduled window start strictly after `now`.
///
/// Ranges that touch across the Sunday→Monday wrap count as one window, so a
/// continuous full-week schedule has no upcoming start (`None`).
pub fn next_schedule_start(ranges: &[[u32; 2]], now: f64) -> Option<f64> {
    next_schedule_start_in(ranges, now, &current_zone())
}

/// [`next_schedule_start`] in the given time zone.
pub fn next_schedule_start_in(ranges: &[[u32; 2]], now: f64, zone: &TimeZone) -> Option<f64> {
    next_schedule_start_from(ranges, now, false, zone)
}

// --------------------------------------------------------------------------- secrets

const PBKDF2_ROUNDS: u32 = 200_000;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn derive(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, PBKDF2_ROUNDS, &mut out);
    out
}

pub fn hash_password(password: &str) -> String {
    let salt: [u8; 16] = rand::rng().random();
    format!("pbkdf2${}${}", hex(&salt), hex(&derive(password, &salt)))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some("pbkdf2"), Some(salt), Some(digest), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (Some(salt), Some(digest)) = (unhex(salt), unhex(digest)) else {
        return false;
    };
    let got = derive(password, &salt);
    // constant-time comparison
    got.len() == digest.len()
        && got
            .iter()
            .zip(&digest)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

pub const RANDOM_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";

pub fn random_text(len: usize) -> String {
    let mut rng = rand::rng();
    (0..len)
        .map(|_| RANDOM_ALPHABET[rng.random_range(0..RANDOM_ALPHABET.len())] as char)
        .collect()
}

// --------------------------------------------------------------------------- block logic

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

    /// [`Block::sched_window`] as if the system were in another time zone.
    pub fn sched_window_in(&self, now: f64, zone: &TimeZone) -> Option<(f64, f64)> {
        if !self.config.schedule_enabled || self.rt.skip_until > now {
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
        if !self.config.schedule_enabled || self.rt.skip_until > now {
            return None;
        }
        compiled.window_at_mow(now, mow)
    }

    /// Timestamp of the next upcoming scheduled window start after `now`,
    /// ignoring starts covered by `skip_until`.
    pub fn next_sched_start(&self, now: f64) -> Option<f64> {
        self.next_sched_start_in(now, &current_zone())
    }

    /// [`Block::next_sched_start`] in the given time zone.
    pub fn next_sched_start_in(&self, now: f64, zone: &TimeZone) -> Option<f64> {
        if !self.config.schedule_enabled {
            return None;
        }
        let start = next_schedule_start_in(&self.config.schedule, now, zone)?;
        if self.rt.skip_until > start {
            return next_schedule_start_from(&self.config.schedule, self.rt.skip_until, true, zone);
        }
        Some(start)
    }

    /// [`Block::next_sched_start`] using a precomputed [`CompiledSchedule`]
    /// and `mow = minute_of_week_in(now, zone)`.
    pub fn next_sched_start_at(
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
        if self.rt.skip_until > start {
            return compiled.next_start_from_in(self.rt.skip_until, true, zone);
        }
        Some(start)
    }

    /// [`Block::next_sched_start_in`] using a precomputed [`CompiledSchedule`].
    pub fn next_sched_start_compiled_in(
        &self,
        now: f64,
        compiled: &CompiledSchedule,
        zone: &TimeZone,
    ) -> Option<f64> {
        if !self.config.schedule_enabled {
            return None;
        }
        let start = compiled.next_start_from_in(now, false, zone)?;
        if self.rt.skip_until > start {
            return compiled.next_start_from_in(self.rt.skip_until, true, zone);
        }
        Some(start)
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
        match (session, sched) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
            (a, b) => a.or(b),
        }
    }

    pub fn in_window(&self, now: f64) -> bool {
        self.window(now).is_some()
    }

    /// `(on_break, seconds_until_switch)` when pomodoro breaks are configured.
    pub fn pomodoro(&self, now: f64) -> Option<(bool, f64)> {
        if self.config.break_every == 0 || self.config.break_length == 0 {
            return None;
        }
        self.pomodoro_for_window(now, self.window(now))
    }

    /// [`Block::pomodoro`] computed from an already-resolved active `window`.
    pub fn pomodoro_for_window(&self, now: f64, window: Option<(f64, f64)>) -> Option<(bool, f64)> {
        let (every, length) = (
            self.config.break_every as f64 * 60.0,
            self.config.break_length as f64 * 60.0,
        );
        if every <= 0.0 || length <= 0.0 {
            return None;
        }
        let (start, _) = window?;
        // A rhythm pinned earlier in this window wins over the window's start.
        let start = if (start..=now).contains(&self.rt.cycle_start) {
            self.rt.cycle_start
        } else {
            start
        };
        let pos = (now - start).rem_euclid(every + length);
        Some(if pos < every {
            (false, every - pos)
        } else {
            (true, every + length - pos)
        })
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

    pub fn enforcing(&self, now: f64) -> bool {
        self.in_window(now) && !self.on_break(now)
    }

    /// [`Block::enforcing`] computed from an already-resolved active `window`.
    pub fn enforcing_for_window(&self, now: f64, window: Option<(f64, f64)>) -> bool {
        window.is_some() && !self.on_break_for_window(now, window)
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
    pub fn in_undo_grace(&self, now: f64) -> bool {
        self.config.lock.is_strict() && self.rt.undo_grace_until > now && self.session_active(now)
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

    fn running_locked(&self, now: f64, boot_id: &str) -> bool {
        self.running_locked_for_window(now, boot_id, self.in_window(now))
    }

    fn running_locked_for_window(&self, now: f64, boot_id: &str, in_window: bool) -> bool {
        in_window
            && !self.in_undo_grace(now)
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

    /// [`Block::session_locked`] computed from an already-resolved `in_window` flag.
    pub fn session_locked_for_window(&self, now: f64, boot_id: &str, in_window: bool) -> bool {
        self.running_locked_for_window(now, boot_id, in_window)
            && self.rt.session_unlocked_until <= now
    }

    /// Whether the block's settings may NOT be weakened or deleted right now.
    pub fn settings_locked(&self, now: f64, boot_id: &str) -> bool {
        (self.running_locked(now, boot_id) || self.protection_active(now, boot_id))
            && self.rt.settings_unlocked_until <= now
    }

    /// [`Block::settings_locked`] computed from an already-resolved `in_window` flag.
    pub fn settings_locked_for_window(&self, now: f64, boot_id: &str, in_window: bool) -> bool {
        (self.running_locked_for_window(now, boot_id, in_window)
            || self.protection_active(now, boot_id))
            && self.rt.settings_unlocked_until <= now
    }

    /// Whether the given unlock scope is currently locked.
    pub fn locked_for(&self, scope: UnlockScope, now: f64, boot_id: &str) -> bool {
        match scope {
            UnlockScope::Session => self.session_locked(now, boot_id),
            UnlockScope::Settings => self.settings_locked(now, boot_id),
        }
    }

    /// Whether either the active session or settings protection is currently locked.
    pub fn locked(&self, now: f64, boot_id: &str) -> bool {
        self.session_locked(now, boot_id) || self.settings_locked(now, boot_id)
    }

    /// [`Block::locked`] computed from an already-resolved `in_window` flag.
    pub fn locked_for_window(&self, now: f64, boot_id: &str, in_window: bool) -> bool {
        self.session_locked_for_window(now, boot_id, in_window)
            || self.settings_locked_for_window(now, boot_id, in_window)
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

    /// [`Block::hardcore_until`] computed from an already-resolved active `window`.
    pub fn hardcore_until_for_window(&self, now: f64, window: Option<(f64, f64)>) -> Option<f64> {
        if self.config.lock != LockKind::Hardcore || self.in_undo_grace(now) {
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
}

#[cfg(test)]
mod tests;

use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use super::DAY;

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
/// Maximum number of times a ready cooldown unlock claim window may be extended
/// before a fresh cooldown is required (preserves WCAG 2.2 Timing Adjustable).
pub const COOLDOWN_CLAIM_MAX_EXTENSIONS: u32 = 10;
/// Maximum total armed lifetime (seconds) of a ready cooldown unlock claim
/// window from its initial maturity timestamp.
pub const COOLDOWN_CLAIM_MAX_LIFETIME: f64 =
    (COOLDOWN_CLAIM_MAX_EXTENSIONS as f64 + 1.0) * COOLDOWN_CLAIM_WINDOW;
/// Short undo grace window (seconds) after starting a `Strict` or `Hardcore`
/// session before irreversible lock state and Hardcore admin revocation arm.
pub const STRICT_UNDO_GRACE: f64 = 60.0;
/// Maximum horizon (days) for `protect_until` dates.
pub const MAX_PROTECT_DAYS: u32 = 90;
/// Maximum horizon (seconds) for `protect_until` dates.
pub const MAX_PROTECT_SECONDS: f64 = MAX_PROTECT_DAYS as f64 * DAY;
/// Maximum horizon (days) for `schedule_paused_until` deadlines.
pub const MAX_SCHEDULE_PAUSE_DAYS: u32 = MAX_PROTECT_DAYS;
/// Maximum horizon (seconds) for `schedule_paused_until` deadlines.
pub const MAX_SCHEDULE_PAUSE_SECONDS: f64 = MAX_SCHEDULE_PAUSE_DAYS as f64 * DAY;
/// Daemon-enforced cooldown before stopping, deleting, weakening, or taking a
/// break from an active unlocked (`LockKind::None`) block.
pub const EXIT_COOLDOWN_SECONDS: f64 = 30.0;
/// How long a completed exit cooldown stays ready before a fresh cooldown is
/// required.
pub const EXIT_COOLDOWN_GRACE: f64 = 60.0;
/// Maximum number of times a ready exit cooldown window may be extended before
/// a fresh cooldown is required (preserves WCAG 2.2 Timing Adjustable).
pub const EXIT_COOLDOWN_MAX_EXTENSIONS: u32 = 10;
/// Maximum total armed lifetime (seconds) of a ready exit cooldown from its
/// initial ready timestamp.
pub const EXIT_COOLDOWN_MAX_LIFETIME: f64 =
    (EXIT_COOLDOWN_MAX_EXTENSIONS as f64 + 1.0) * EXIT_COOLDOWN_GRACE;

pub const MIN_RANDOM_LENGTH: u32 = 24;
pub const MAX_RANDOM_LENGTH: u32 = 500;

/// How long a session unlock lasts before re-locking automatically.
pub const SESSION_UNLOCK_GRACE: f64 = 5.0 * 60.0;
/// How long a settings unlock lasts before re-locking automatically.
pub const SETTINGS_UNLOCK_GRACE: f64 = 15.0 * 60.0;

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

impl UnlockScope {
    /// How long an unlock for this scope lasts (in seconds) before re-locking.
    pub const fn grace_seconds(self) -> f64 {
        match self {
            UnlockScope::Session => SESSION_UNLOCK_GRACE,
            UnlockScope::Settings => SETTINGS_UNLOCK_GRACE,
        }
    }

    /// How long an unlock for this scope lasts (in whole minutes).
    pub const fn grace_minutes(self) -> u32 {
        match self {
            UnlockScope::Session => 5,
            UnlockScope::Settings => 15,
        }
    }

    /// Plain-language grace duration (e.g. `"5 minutes"` or `"15 minutes"`).
    pub const fn grace_label(self) -> &'static str {
        match self {
            UnlockScope::Session => "5 minutes",
            UnlockScope::Settings => "15 minutes",
        }
    }

    /// Plain-language scope label (`"Session"` or `"Settings"`).
    pub const fn label(self) -> &'static str {
        match self {
            UnlockScope::Session => "Session",
            UnlockScope::Settings => "Settings",
        }
    }

    /// Plain-language dialog title (`"Unlock session"` or `"Unlock settings"`).
    pub const fn dialog_title(self) -> &'static str {
        match self {
            UnlockScope::Session => "Unlock session",
            UnlockScope::Settings => "Unlock settings",
        }
    }

    /// Plain-language cooldown dialog title.
    pub const fn cooldown_dialog_title(self) -> &'static str {
        match self {
            UnlockScope::Session => "Session cooldown unlock",
            UnlockScope::Settings => "Settings cooldown unlock",
        }
    }

    /// Primary submit button label (`"Unlock Session"` or `"Unlock Settings"`).
    pub const fn action_label(self) -> &'static str {
        match self {
            UnlockScope::Session => "Unlock Session",
            UnlockScope::Settings => "Unlock Settings",
        }
    }

    /// Cooldown confirmation button label.
    pub const fn confirm_action_label(self) -> &'static str {
        match self {
            UnlockScope::Session => "Confirm Session Unlock",
            UnlockScope::Settings => "Confirm Settings Unlock",
        }
    }

    /// Plain-language target description for unlock prompts and status copy.
    pub const fn target_phrase(self) -> &'static str {
        match self {
            UnlockScope::Session => "the running session",
            UnlockScope::Settings => "settings",
        }
    }

    /// CLI scope argument accepted by `deepworkctl unlock <block> <scope>`.
    pub const fn cli_arg(self) -> &'static str {
        match self {
            UnlockScope::Session => "session",
            UnlockScope::Settings => "settings",
        }
    }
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
    SchedulePause,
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

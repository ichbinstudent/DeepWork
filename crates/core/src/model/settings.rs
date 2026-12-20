use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::validation::{ValidationError, invalid};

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

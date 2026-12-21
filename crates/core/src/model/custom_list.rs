use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::block::MAX_WEBSITES;
use super::lock::random_text;
use super::validation::{ValidationError, normalize_website_rule};
use crate::lists::validate_remote_list_url;

/// Namespace prefix for all user-defined custom list IDs so they never collide
/// with the compiled-in filter list IDs in [`crate::lists::LISTS`].
pub const CUSTOM_LIST_PREFIX: &str = "custom:";
/// Maximum number of custom lists stored by the daemon.
pub const MAX_CUSTOM_LISTS: usize = 200;
/// Maximum character length of a custom list display name.
pub const MAX_CUSTOM_LIST_NAME_CHARS: usize = 80;
/// Maximum length of the identifier suffix after [`CUSTOM_LIST_PREFIX`].
const MAX_CUSTOM_LIST_ID_SUFFIX: usize = 64;

/// A reusable user-defined website blocklist that can be attached to multiple
/// blocks by ID (in [`super::BlockConfig::lists`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomList {
    pub id: String,
    pub name: String,
    pub websites: Vec<String>,
    /// Optional `https://` source URL for client-side on-demand refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Unix timestamp (seconds) of the last successful refresh or update from `source_url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refreshed: Option<f64>,
}

/// Generate a fresh unique custom list ID with the `custom:` namespace prefix.
pub fn new_custom_list_id() -> String {
    format!("{CUSTOM_LIST_PREFIX}{}", random_text(12).to_lowercase())
}

/// Returns `true` if `id` is a syntactically valid custom list identifier.
pub fn is_custom_list_id(id: &str) -> bool {
    let Some(suffix) = id.strip_prefix(CUSTOM_LIST_PREFIX) else {
        return false;
    };
    !suffix.is_empty()
        && suffix.len() <= MAX_CUSTOM_LIST_ID_SUFFIX
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Validate and normalize a [`CustomList`] from a client or backup bundle.
///
/// Leaves an empty `id` untouched so the daemon can assign one on creation; if
/// `id` is non-empty it must use the `custom:` namespace prefix.
pub fn validate_custom_list(mut list: CustomList) -> Result<CustomList, ValidationError> {
    list.id = list.id.trim().to_string();
    if !list.id.is_empty() && !is_custom_list_id(&list.id) {
        return Err(ValidationError(format!(
            "Custom list ID “{}” must start with “{CUSTOM_LIST_PREFIX}” and contain only letters, digits, '-' or '_'",
            list.id
        )));
    }

    list.name = list
        .name
        .trim()
        .chars()
        .take(MAX_CUSTOM_LIST_NAME_CHARS)
        .collect();
    if list.name.is_empty() {
        list.name = "Untitled list".into();
    }

    let mut seen = BTreeSet::new();
    let mut normalized = Vec::new();
    for raw in &list.websites {
        if raw.trim().is_empty() {
            continue;
        }
        let rule = normalize_website_rule(raw)?;
        if seen.insert(rule.clone()) {
            normalized.push(rule);
        }
    }
    if normalized.len() > MAX_WEBSITES {
        return Err(ValidationError(format!(
            "A custom list can hold at most {MAX_WEBSITES} websites (this one has {})",
            normalized.len()
        )));
    }
    list.websites = normalized;

    list.source_url = match list.source_url {
        Some(url) if !url.trim().is_empty() => {
            let parsed = validate_remote_list_url(&url).map_err(ValidationError)?;
            Some(parsed.normalized)
        }
        _ => None,
    };

    list.last_refreshed = list.last_refreshed.filter(|t| t.is_finite() && *t >= 0.0);

    Ok(list)
}

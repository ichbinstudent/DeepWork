use std::collections::BTreeSet;

use super::super::block::{
    BlockConfig, COLORS, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, MAX_APPS, MAX_BLOCK_NAME_CHARS,
    MAX_LONG_BREAK_EVERY, MAX_ONE_OFF_SESSIONS, MAX_POMODORO_MINUTES, MAX_URL_PATTERNS,
    MAX_USAGE_LIMIT_PERIOD_MINUTES, MAX_WEBSITES, MAX_WINDOW_TITLES,
    MIN_USAGE_LIMIT_PERIOD_MINUTES, normalize_one_off_sessions,
};
use super::super::custom_list::CustomList;
use super::super::lock::{
    MAX_COOLDOWN_MINUTES, MAX_PROTECT_DAYS, MAX_PROTECT_SECONDS, MAX_RANDOM_LENGTH,
    MIN_COOLDOWN_MINUTES, MIN_RANDOM_LENGTH,
};
use super::super::schedule::normalize_schedule;
use super::app_and_title::{normalize_app_rule, normalize_window_title};
use super::block_page::{validate_block_message, validate_redirect_url};
use super::url_pattern::normalize_url_pattern_rule;
use super::website::normalize_website_rule;
use super::{ValidationError, invalid};

/// Normalizes the rules of a list, without empty ones and those that are the
/// same for `key`.
fn normalize_rules(
    rules: &mut Vec<String>,
    normalize: impl Fn(&str) -> Result<String, ValidationError>,
    key: fn(&str) -> String,
    (max, label): (usize, &str),
) -> Result<(), ValidationError> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in rules.iter().filter(|raw| !raw.trim().is_empty()) {
        let rule = normalize(raw)?;
        if seen.insert(key(&rule)) {
            out.push(rule);
        }
    }
    *rules = out;
    check_count(rules.len(), max, label)
}

fn check_count(count: usize, max: usize, label: &str) -> Result<(), ValidationError> {
    if count > max {
        return invalid(format!(
            "A block can hold at most {max} {label} (this one has {count})"
        ));
    }
    Ok(())
}

/// Validate and normalize a config relative to `now` (unix seconds), accepting
/// both built-in filter list IDs and known [`CustomList`] IDs.
pub fn validate_config_with_lists_at(
    mut c: BlockConfig,
    custom_lists: &[CustomList],
    now: f64,
) -> Result<BlockConfig, ValidationError> {
    c.name = c.name.trim().chars().take(MAX_BLOCK_NAME_CHARS).collect();
    if c.name.is_empty() {
        c.name = "Untitled block".into();
    }
    if !COLORS.contains(&c.color.as_str()) {
        c.color = "blue".into();
    }
    for (rules, label) in [
        (&mut c.websites, "websites"),
        (&mut c.website_exceptions, "website exceptions"),
    ] {
        normalize_rules(
            rules,
            normalize_website_rule,
            str::to_owned,
            (MAX_WEBSITES, label),
        )?;
    }
    for (rules, label) in [
        (&mut c.url_patterns, "URL patterns"),
        (&mut c.url_pattern_exceptions, "URL pattern exceptions"),
    ] {
        let max = (MAX_URL_PATTERNS, label);
        normalize_rules(rules, normalize_url_pattern_rule, str::to_owned, max)?;
    }
    let app_rule = |rule: &str| normalize_app_rule(rule, c.app_mode);
    normalize_rules(&mut c.apps, app_rule, str::to_lowercase, (MAX_APPS, "apps"))?;
    let max = (MAX_WINDOW_TITLES, "window titles");
    normalize_rules(
        &mut c.window_titles,
        normalize_window_title,
        str::to_lowercase,
        max,
    )?;
    let mut seen = BTreeSet::new();
    let is_known =
        |id: &str| crate::lists::get(id).is_some() || custom_lists.iter().any(|l| l.id == id);
    if let Some(id) = c.lists.iter().find(|id| !is_known(id)) {
        return invalid(format!("Unknown filter list “{id}”"));
    }
    c.lists.retain(|id| seen.insert(id.clone()));
    c.schedule = normalize_schedule(&c.schedule);
    c.one_off_sessions = normalize_one_off_sessions(&c.one_off_sessions);
    check_count(
        c.one_off_sessions.len(),
        MAX_ONE_OFF_SESSIONS,
        "scheduled sessions",
    )?;
    c.random_length = c.random_length.clamp(MIN_RANDOM_LENGTH, MAX_RANDOM_LENGTH);
    c.cooldown_minutes = c
        .cooldown_minutes
        .clamp(MIN_COOLDOWN_MINUTES, MAX_COOLDOWN_MINUTES);
    c.allowance_minutes = c.allowance_minutes.min(24 * 60);
    c.usage_limit_period_minutes = if c.usage_limit_period_minutes == 0 {
        DEFAULT_USAGE_LIMIT_PERIOD_MINUTES
    } else {
        c.usage_limit_period_minutes.clamp(
            MIN_USAGE_LIMIT_PERIOD_MINUTES,
            MAX_USAGE_LIMIT_PERIOD_MINUTES,
        )
    };
    c.usage_limit_minutes = c.usage_limit_minutes.min(c.usage_limit_period_minutes);
    if c.usage_limit_minutes == 0 {
        c.usage_limit_enabled = false;
    }
    c.break_every = c.break_every.min(MAX_POMODORO_MINUTES);
    c.break_length = c.break_length.min(MAX_POMODORO_MINUTES);
    c.long_break_length = c.long_break_length.min(MAX_POMODORO_MINUTES);
    c.long_break_every = c.long_break_every.min(MAX_LONG_BREAK_EVERY);
    if !c.protect_until.is_finite() || c.protect_until < 0.0 {
        c.protect_until = 0.0;
    }
    if c.protect_until > now + MAX_PROTECT_SECONDS {
        return invalid(format!(
            "Protection date can be at most {MAX_PROTECT_DAYS} days from now"
        ));
    }
    c.block_message = validate_block_message(&c.block_message)?;
    c.redirect_url = validate_redirect_url(&c.redirect_url)?;
    Ok(c)
}

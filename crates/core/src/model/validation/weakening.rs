use std::collections::{BTreeSet, HashSet};

use super::super::block::{BlockConfig, PomodoroOverride};
use super::super::custom_list::CustomList;
use super::super::lock::LockKind;
use super::super::schedule::schedule_minutes;
use super::website::{
    domain_matches_set, is_bare_domain_rule, is_path_or_wildcard_rule, website_rule_covered_by,
    website_rule_host,
};

/// Returns `true` if replacing `old_effective` with `new_effective` drops any
/// previously blocked website rule without covering it via a broader rule.
pub fn effective_websites_weakened_sets(
    old_effective: &BTreeSet<String>,
    new_effective: &BTreeSet<String>,
) -> bool {
    // Compare what actually gets blocked, so moving a site from the block's
    // own list into a filter list (or widening a path rule to a bare domain)
    // is fine, while removing path rules or narrowing a bare domain to a path
    // rule is rejected.
    if old_effective.is_subset(new_effective) {
        return false;
    }
    let new_bare: HashSet<&str> = new_effective
        .iter()
        .filter(|w| is_bare_domain_rule(w))
        .map(String::as_str)
        .collect();
    let new_paths: Vec<&str> = new_effective
        .iter()
        .filter(|w| is_path_or_wildcard_rule(w))
        .map(String::as_str)
        .collect();
    old_effective.iter().any(|old_rule| {
        if new_effective.contains(old_rule) {
            return false;
        }
        if domain_matches_set(website_rule_host(old_rule), &new_bare) {
            return false;
        }
        if is_path_or_wildcard_rule(old_rule)
            && new_paths
                .iter()
                .any(|new_rule| website_rule_covered_by(old_rule, new_rule))
        {
            return false;
        }
        true
    })
}

/// Returns `true` if updating custom lists from `old_custom_lists` to
/// `new_custom_lists` weakens `cfg`'s effective denied website set.
pub fn custom_list_update_weakens_block(
    cfg: &BlockConfig,
    old_custom_lists: &[CustomList],
    new_custom_lists: &[CustomList],
) -> bool {
    let old_effective = cfg.effective_websites_with(old_custom_lists);
    let new_effective = cfg.effective_websites_with(new_custom_lists);
    effective_websites_weakened_sets(&old_effective, &new_effective)
}

fn check_website_weakening(
    old: &BlockConfig,
    new: &BlockConfig,
    old_custom_lists: &[CustomList],
    new_custom_lists: &[CustomList],
    reasons: &mut Vec<&'static str>,
) {
    let old_effective = old.effective_websites_with(old_custom_lists);
    let new_effective = new.effective_websites_with(new_custom_lists);
    if effective_websites_weakened_sets(&old_effective, &new_effective) {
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
    let new_patterns: BTreeSet<&str> = new.url_patterns.iter().map(String::as_str).collect();
    if old
        .url_patterns
        .iter()
        .any(|p| !new_patterns.contains(p.as_str()))
    {
        reasons.push("remove URL patterns");
    }
    let old_pattern_exceptions: BTreeSet<&str> = old
        .url_pattern_exceptions
        .iter()
        .map(String::as_str)
        .collect();
    if new
        .url_pattern_exceptions
        .iter()
        .any(|e| !old_pattern_exceptions.contains(e.as_str()))
    {
        reasons.push("add URL pattern exceptions");
    }
}

fn check_app_and_title_weakening(
    old: &BlockConfig,
    new: &BlockConfig,
    reasons: &mut Vec<&'static str>,
) {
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
    let new_titles: BTreeSet<_> = new.window_titles.iter().map(|t| t.to_lowercase()).collect();
    if old
        .window_titles
        .iter()
        .any(|t| !new_titles.contains(&t.to_lowercase()))
    {
        reasons.push("remove window titles");
    }
}

fn one_off_sessions_covered(old: &[[f64; 2]], new: &[[f64; 2]]) -> bool {
    old.iter()
        .all(|&[os, oe]| new.iter().any(|&[ns, ne]| ns <= os && ne >= oe))
}

fn check_schedule_and_lock_weakening(
    old: &BlockConfig,
    new: &BlockConfig,
    reasons: &mut Vec<&'static str>,
) {
    if old.schedule_enabled {
        if !new.schedule_enabled {
            reasons.push("turn off the schedule");
        } else if !schedule_minutes(&old.schedule).is_subset(&schedule_minutes(&new.schedule)) {
            reasons.push("shrink the schedule");
        }
    }
    if !one_off_sessions_covered(&old.one_off_sessions, &new.one_off_sessions) {
        reasons.push("remove scheduled sessions");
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
}

/// Whether replacing `old` Pomodoro settings with `new` adds or lengthens breaks
/// (including enabling long breaks, lengthening them, or triggering them more often).
pub fn pomodoro_weakened(old: PomodoroOverride, new: PomodoroOverride) -> bool {
    if !new.is_enabled() {
        return false;
    }
    if !old.is_enabled() || new.break_every < old.break_every || new.break_length > old.break_length
    {
        return true;
    }
    if new.has_long_breaks() {
        if !old.has_long_breaks() {
            return true;
        }
        if new.long_break_length > old.long_break_length
            || new.long_break_every < old.long_break_every
        {
            return true;
        }
    }
    false
}

fn check_limits_and_protection_weakening(
    old: &BlockConfig,
    new: &BlockConfig,
    password_change: bool,
    reasons: &mut Vec<&'static str>,
) {
    if new.allowance_minutes > old.allowance_minutes {
        reasons.push("increase the allowance");
    }
    let old_usage_limit = old.usage_limit_enabled && old.usage_limit_minutes > 0;
    let new_usage_limit = new.usage_limit_enabled && new.usage_limit_minutes > 0;
    if old_usage_limit {
        if !new_usage_limit {
            reasons.push("turn off the daily usage limit");
        } else {
            let old_period = old.effective_usage_limit_period_minutes();
            let new_period = new.effective_usage_limit_period_minutes();
            if new.usage_limit_minutes > old.usage_limit_minutes {
                reasons.push("increase the daily usage limit");
            }
            if new_period < old_period {
                reasons.push("shorten the usage limit reset period");
            }
        }
    }
    if pomodoro_weakened(old.pomodoro_config(), new.pomodoro_config()) {
        reasons.push("add or lengthen breaks");
    }
    if new.protect_until < old.protect_until {
        reasons.push("shorten the protection period");
    }
    if password_change && old.lock == LockKind::Password {
        reasons.push("change the password");
    }
}

/// Explain why replacing `old` with `new` would make a block less strict,
/// resolving reusable custom lists against `old_custom_lists` and
/// `new_custom_lists`.
///
/// Adding websites/apps/schedule time, lengthening the random text or
/// extending the protection date are all allowed while a block is locked;
/// nothing else is. `new` must already be validated.
pub fn weakening_reasons_with(
    old: &BlockConfig,
    new: &BlockConfig,
    old_custom_lists: &[CustomList],
    new_custom_lists: &[CustomList],
    password_change: bool,
) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    check_website_weakening(old, new, old_custom_lists, new_custom_lists, &mut reasons);
    check_app_and_title_weakening(old, new, &mut reasons);
    check_schedule_and_lock_weakening(old, new, &mut reasons);
    check_limits_and_protection_weakening(old, new, password_change, &mut reasons);
    reasons
}

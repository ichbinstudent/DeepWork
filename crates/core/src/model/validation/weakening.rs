use std::collections::HashSet;

use super::super::block::{BlockConfig, PomodoroOverride};
use super::super::custom_list::CustomList;
use super::super::lock::LockKind;
use super::super::schedule::schedule_minutes;
use super::website::{
    domain_matches_set, is_bare_domain_rule, website_rule_covered_by, website_rule_host,
};

/// Whether updating custom lists unblocks a website of `cfg`.
pub fn custom_list_update_weakens_block(
    cfg: &BlockConfig,
    old_lists: &[CustomList],
    new_lists: &[CustomList],
) -> bool {
    unblocks_websites((cfg, old_lists), (cfg, new_lists))
}

/// Whether a website that `old` blocks isn't blocked by `new`. A site may move
/// between the block and its lists, or to a broader rule.
fn unblocks_websites(
    old: (&BlockConfig, &[CustomList]),
    new: (&BlockConfig, &[CustomList]),
) -> bool {
    let [old, new] = [old, new].map(|(cfg, lists)| cfg.effective_websites_with(lists));
    let (domains, paths): (HashSet<&str>, HashSet<&str>) = new
        .iter()
        .map(String::as_str)
        .partition(|rule| is_bare_domain_rule(rule));
    old.difference(&new).any(|rule| {
        !domain_matches_set(website_rule_host(rule), &domains)
            && !paths.iter().any(|path| website_rule_covered_by(rule, path))
    })
}

/// Whether something in `old` is missing in `new`.
fn loses(old: &[String], new: &[String]) -> bool {
    let new: HashSet<&String> = new.iter().collect();
    old.iter().any(|entry| !new.contains(entry))
}

/// The same for names of apps and titles, whose case doesn't matter.
fn loses_name(old: &[String], new: &[String]) -> bool {
    let [old, new] =
        [old, new].map(|names| names.iter().map(|n| n.to_lowercase()).collect::<Vec<_>>());
    loses(&old, &new)
}

/// Whether replacing `old` Pomodoro settings with `new` adds or lengthens breaks
/// (including enabling long breaks, lengthening them, or triggering them more often).
pub fn pomodoro_weakened(old: PomodoroOverride, new: PomodoroOverride) -> bool {
    let more_breaks = !old.is_enabled()
        || new.break_every < old.break_every
        || new.break_length > old.break_length;
    let more_long_breaks = !old.has_long_breaks()
        || new.long_break_length > old.long_break_length
        || new.long_break_every < old.long_break_every;
    new.is_enabled() && (more_breaks || new.has_long_breaks() && more_long_breaks)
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
    let (sites, new_sites) = (old.allowed_websites(), new.allowed_websites());
    let (apps, new_apps) = (old.allowed_apps(), new.allowed_apps());
    let scheduled = old.schedule_enabled && new.schedule_enabled;
    let [minutes, new_minutes] = [old, new].map(|cfg| schedule_minutes(&cfg.schedule));
    let session_kept = |[start, end]: &[f64; 2]| {
        new.one_off_sessions
            .iter()
            .any(|[from, to]| from <= start && to >= end)
    };
    let [limited, new_limited] =
        [old, new].map(|cfg| cfg.usage_limit_enabled && cfg.usage_limit_minutes > 0);
    let still_limited = limited && new_limited;
    let [period, new_period] = [old, new].map(BlockConfig::effective_usage_limit_period_minutes);
    [
        unblocks_websites((old, old_custom_lists), (new, new_custom_lists))
            .then_some("remove websites"),
        sites
            .zip(new_sites)
            .is_some_and(|(old, new)| loses(new, old))
            .then_some("allow more websites"),
        (sites.is_some() != new_sites.is_some())
            .then_some("switch between blocking and allowing websites"),
        loses(&new.website_exceptions, &old.website_exceptions).then_some("add website exceptions"),
        loses(&old.url_patterns, &new.url_patterns).then_some("remove URL patterns"),
        loses(&new.url_pattern_exceptions, &old.url_pattern_exceptions)
            .then_some("add URL pattern exceptions"),
        loses_name(&old.effective_apps(), &new.effective_apps()).then_some("remove applications"),
        apps.zip(new_apps)
            .is_some_and(|(old, new)| loses_name(new, old))
            .then_some("allow more applications"),
        (apps.is_some() != new_apps.is_some())
            .then_some("switch between blocking and allowing applications"),
        loses_name(&old.window_titles, &new.window_titles).then_some("remove window titles"),
        (old.schedule_enabled && !new.schedule_enabled).then_some("turn off the schedule"),
        (scheduled && !minutes.is_subset(&new_minutes)).then_some("shrink the schedule"),
        (!old.one_off_sessions.iter().all(session_kept)).then_some("remove scheduled sessions"),
        (new.lock != old.lock && old.lock != LockKind::None).then_some("change the lock type"),
        (old.lock == LockKind::Random && new.random_length < old.random_length)
            .then_some("shorten the unlock text"),
        (old.lock == LockKind::Cooldown && new.cooldown_minutes < old.cooldown_minutes)
            .then_some("shorten the cooldown delay"),
        (new.allowance_minutes > old.allowance_minutes).then_some("increase the allowance"),
        (limited && !new_limited).then_some("turn off the usage limit"),
        (still_limited && new.usage_limit_minutes > old.usage_limit_minutes)
            .then_some("increase the usage limit"),
        (still_limited && new_period < period).then_some("shorten the usage limit reset period"),
        pomodoro_weakened(old.pomodoro_config(), new.pomodoro_config())
            .then_some("add or lengthen breaks"),
        (new.protect_until < old.protect_until).then_some("shorten the protection period"),
        (password_change && old.lock == LockKind::Password).then_some("change the password"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

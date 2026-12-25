//! The texts that commands print.

use deepwork_core::lists::{LISTS, TargetOs};
use deepwork_core::model::{CustomList, LockKind};
use deepwork_core::protocol::{
    BlockStatus, CooldownPhase, Event, StateRecoveryOutcome, StateRecoveryStatus, Status,
};
use deepwork_core::{format_duration, format_time};

use crate::args::LOCKS;

/// The item with the ID `key`, or else the only one of that name. A message
/// calls it `shown`.
pub(crate) fn find<'a, T>(
    items: &'a [T],
    kind: &str,
    key: &str,
    shown: &str,
    id_and_name: impl Fn(&T) -> (&str, &str),
) -> Result<&'a T, String> {
    if let Some(item) = items.iter().find(|item| id_and_name(item).0 == key) {
        return Ok(item);
    }
    let named = |item: &&T| id_and_name(item).1.eq_ignore_ascii_case(key);
    match items.iter().filter(named).collect::<Vec<_>>()[..] {
        [] => Err(format!("no such {kind} “{shown}”")),
        [item] => Ok(item),
        ref items => {
            let ids: Vec<_> = items.iter().map(|item| id_and_name(item).0).collect();
            let ids = ids.join(", ");
            Err(format!(
                "multiple {kind}s match “{shown}” (IDs: {ids}); specify an ID instead"
            ))
        }
    }
}

/// `arg` as it has to be typed in a shell.
pub(crate) fn shell_quote(arg: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "-_./:@+,=".contains(c);
    if !arg.is_empty() && arg.chars().all(plain) {
        arg.to_string()
    } else if cfg!(windows) || !arg.contains(['"', '$', '`', '\\', '!']) {
        format!("\"{}\"", arg.replace('"', "\\\""))
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// When a change can be confirmed that has to wait for `affected` blocks.
pub(crate) fn exit_ready(
    blocks: &[BlockStatus],
    affected: impl Fn(&BlockStatus) -> bool,
    retry: &str,
    now: f64,
) -> Option<String> {
    let affected = blocks.iter().filter(|b| affected(b));
    let ready = affected.map(|b| b.exit_cooldown_until).fold(0.0, f64::max);
    (ready > 0.0).then(|| {
        let (at, left) = (format_time(ready), format_duration((ready - now).max(0.0)));
        format!("Exit ready at {at} ({left} remaining). Run `{retry}` again then to confirm.")
    })
}

/// "1 app", "3 apps", or nothing for none.
fn count(n: usize, noun: &str) -> Option<String> {
    match n {
        0 => None,
        1 => Some(format!("1 {noun}")),
        n => Some(format!("{n} {noun}s")),
    }
}

fn joined(parts: impl IntoIterator<Item = Option<String>>) -> String {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    parts.join(", ")
}

pub(crate) fn websites(n: usize) -> String {
    count(n, "website").unwrap_or_else(|| "no websites".to_string())
}

fn width<'a>(texts: impl Iterator<Item = &'a String>) -> usize {
    texts.map(|text| text.chars().count()).max().unwrap_or(0)
}

/// What the block does, and what else there is to know.
fn state(b: &BlockStatus, now: f64) -> String {
    let left = |until: f64| format_duration(until - now);
    let paused = (b.schedule_paused_until > now).then(|| {
        format!(
            "schedule paused until {}",
            format_time(b.schedule_paused_until)
        )
    });
    let state = if b.on_break {
        let manual = Some(b.pause_until - now).filter(|&secs| secs > 0.0);
        let pomodoro = b.pomodoro.filter(|(on_break, _)| *on_break);
        let secs = manual
            .into_iter()
            .chain(pomodoro.map(|(_, secs)| secs.max(0.0)));
        match secs.reduce(f64::max) {
            Some(secs) => format!("on break, {} left", format_duration(secs)),
            None => "on break".to_string(),
        }
    } else if let Some(end) = b.window_end.filter(|_| b.active) {
        format!("active, {} left", left(end))
    } else if let Some(paused) = &paused {
        paused.clone()
    } else if b.commitment_locked {
        match b.next_sched_start.filter(|&start| start > now) {
            Some(start) => format!("starts in {} (committed)", left(start)),
            None => "committed".to_string(),
        }
    } else {
        "off".to_string()
    };
    let queued = b.upcoming_sessions.first().map(|&[start, end]| {
        let more = match b.upcoming_sessions.len() {
            1 => String::new(),
            n => format!(" (+{} more)", n - 1),
        };
        let duration = format_duration((end - start).max(0.0));
        format!("scheduled: {} for {duration}{more}", format_time(start))
    });
    let cooldown = if b.undo_grace_until > now {
        Some(format!(
            "undo grace: {}s",
            (b.undo_grace_until - now).ceil()
        ))
    } else {
        match b.cooldown_phase(now) {
            CooldownPhase::Claimable { claim_until } => {
                Some(format!("cooldown ready: {} to confirm", left(claim_until)))
            }
            CooldownPhase::Pending { unlock_at } => {
                Some(format!("cooldown: {} left", left(unlock_at)))
            }
            CooldownPhase::Idle => None,
        }
    };
    let breaks = (b.config.allowance_minutes > 0 && !b.paused).then(|| {
        if b.break_cooldown_until > now {
            format!("break cooldown: {} left", left(b.break_cooldown_until))
        } else if b.allowance_left >= 60.0 {
            format!("break: {} left", format_duration(b.allowance_left))
        } else {
            "break: none left".to_string()
        }
    });
    let limited = b.config.usage_limit_enabled && b.config.usage_limit_minutes > 0;
    let usage = limited.then(|| match b.usage_exhausted {
        true => "usage limit reached".to_string(),
        false => format!("usage limit: {} left", format_duration(b.usage_left)),
    });
    let notes = [paused.filter(|_| b.active), queued, cooldown, breaks, usage];
    let notes = notes.into_iter().flatten();
    notes.fold(state, |text, note| format!("{text} ({note})"))
}

fn targets(b: &BlockStatus) -> String {
    let config = &b.config;
    let all_but = |allowed: usize, what| match allowed {
        0 => Some(format!("all {what}")),
        n => Some(format!("all {what} but {n}")),
    };
    let targets = joined([
        match config.allowed_websites() {
            Some(allowed) => all_but(allowed.len(), "websites"),
            None => count(b.effective_website_count, "website"),
        },
        match config.allowed_apps() {
            Some(allowed) => all_but(allowed.len(), "apps"),
            None => count(config.counted_apps(TargetOs::current()).len(), "app"),
        },
        count(config.url_patterns.len(), "URL pattern"),
        count(config.window_titles.len(), "window title"),
    ]);
    if targets.is_empty() {
        "blocks nothing".to_string()
    } else {
        targets
    }
}

/// One line per block, with the names and states in columns.
fn block_lines(blocks: &[BlockStatus], now: f64) -> Vec<String> {
    let states: Vec<String> = blocks.iter().map(|b| state(b, now)).collect();
    let name_width = width(blocks.iter().map(|b| &b.config.name));
    let state_width = width(states.iter());
    let lines = blocks.iter().zip(&states).map(|(b, state)| {
        let lists = match b.config.lists.join(", ") {
            lists if lists.is_empty() => lists,
            lists => format!(" (lists: {lists})"),
        };
        let kind = b.lock_reason.filter(|&kind| kind != LockKind::None);
        let kind = kind.unwrap_or(b.config.lock);
        let (icon, lock) = match LOCKS.iter().find(|(_, lock)| *lock == kind) {
            _ if !b.locked => ("  ", String::new()),
            Some((name, _)) if kind != LockKind::None => ("🔒", format!("   (lock: {name})")),
            _ => ("🔒", "   (locked)".to_string()),
        };
        let (name, targets, id) = (&b.config.name, targets(b), &b.id);
        format!(
            "{icon} {name:<name_width$}  {state:<state_width$}  {targets}{lists}{lock}   [{id}]"
        )
    });
    lines.collect()
}

pub(crate) fn status_text(s: &Status, now: f64) -> String {
    let mut lines = vec![];
    lines.extend(s.state_recovery.as_ref().map(recovery_warning));
    lines.extend(runtime_warnings(s));
    if s.browser_policies.firefox_restart_to_unblock {
        lines.push("Restart Firefox to open the websites that were blocked.".into());
    }
    if s.frozen_until > now {
        let left = format_duration(s.frozen_until - now);
        lines.push(format!("❄  Frozen for {left}"));
    }
    if s.blocks.is_empty() {
        lines.push("No blocks yet. Open DeepWork or use “deepworkctl add” to create one.".into());
    }
    lines.extend(block_lines(&s.blocks, now));
    lines.join("\n")
}

/// The built-in and custom filter lists, one per line, in columns.
pub(crate) fn filter_lists_text(custom: &[CustomList]) -> String {
    let built_in = LISTS.iter().map(|list| {
        let contents = joined([
            count(list.websites.len(), "website"),
            count(list.counted_apps(TargetOs::current()).len(), "app"),
        ]);
        (list.id.to_string(), list.name.to_string(), contents)
    });
    let custom_rows = custom.iter().map(|list| {
        let mut contents = websites(list.websites.len());
        if let Some(url) = &list.source_url {
            contents += &format!("  [{url}]");
        }
        if let Some(at) = list.last_refreshed {
            contents += &format!("  (refreshed {})", format_time(at));
        }
        (list.id.clone(), list.name.clone(), contents)
    });
    let rows: Vec<_> = built_in.chain(custom_rows).collect();
    let id_width = width(rows.iter().map(|row| &row.0));
    let name_width = width(rows.iter().map(|row| &row.1));
    let lines = rows.iter().map(|(id, name, contents)| {
        format!("list:{id:<id_width$}  {name:<name_width$}  {contents}")
    });
    let mut lines: Vec<String> = lines.collect();
    if !custom.is_empty() {
        lines.insert(LISTS.len(), "\nCustom lists:".to_string());
    }
    lines.join("\n")
}

/// What starting `before` changed.
pub(crate) fn started_text(
    before: &BlockStatus,
    after: &BlockStatus,
    minutes: u32,
    now: f64,
) -> String {
    let name = &before.config.name;
    if !before.active {
        let duration = format_duration(minutes as f64 * 60.0);
        return format!("Started “{name}” for {duration}");
    }
    let end = |b: &BlockStatus| b.window_end.unwrap_or(b.session_until);
    let left = format_duration((end(after) - now).max(0.0));
    if end(after) > end(before) {
        format!("Extended “{name}” ({left} left)")
    } else {
        format!("“{name}” is already active ({left} left; unchanged)")
    }
}

fn recovery_warning(recovery: &StateRecoveryStatus) -> String {
    let summary = match (recovery.reason.trim(), recovery.outcome) {
        ("", StateRecoveryOutcome::RestoredFromBackup) => {
            "DeepWork restored the previous backup after a state file problem."
        }
        ("", StateRecoveryOutcome::ResetToEmpty) => {
            "DeepWork could not load saved state and started without saved blocks."
        }
        ("", StateRecoveryOutcome::Unknown) => {
            "DeepWork recovered from a state file problem on startup."
        }
        (reason, _) => reason,
    };
    let path = match recovery.corrupt_path.as_deref().unwrap_or_default().trim() {
        "" => String::new(),
        path => format!("\nUnreadable state file preserved at: {path}"),
    };
    format!("Warning: {summary}{path}\nRun “deepworkctl dismiss-recovery” to clear this warning.")
}

pub(crate) fn runtime_warnings(s: &Status) -> Vec<String> {
    let policies = &s.browser_policies;
    let mut warnings = vec![];
    let mut warn = |text: String| warnings.push(format!("Warning: {text}"));
    let error = |error: &Option<String>| {
        let error = error.as_deref().map(str::trim);
        error.filter(|e| !e.is_empty()).map(str::to_string)
    };
    if let Some(e) = error(&policies.error) {
        warn(format!("Browser policy update failed: {e}"));
    }
    if policies.firefox_skipped_non_admin {
        warn(
            "Firefox was skipped because its policy folder can be changed by non-administrators."
                .into(),
        );
    }
    if policies.firefox_restart_required {
        warn("Restart Firefox to apply the updated website block.".into());
    }
    for (browser, blocked, allowed) in [
        (
            "Chromium",
            policies.chromium_blocked_truncated,
            policies.chromium_allowed_truncated,
        ),
        (
            "Firefox",
            policies.firefox_blocked_truncated,
            policies.firefox_allowed_truncated,
        ),
    ] {
        let too_many = [
            count(blocked, "blocked domain"),
            count(allowed, "allowed domain"),
        ];
        let too_many: Vec<String> = too_many.into_iter().flatten().collect();
        if !too_many.is_empty() {
            let too_many = too_many.join(" and ");
            warn(format!(
                "{browser} domain limit reached ({too_many} exceed {browser}'s 1,000-entry policy \
                 limit)."
            ));
        }
    }
    let suppressed = match policies.firefox_exceptions_suppressed {
        1 => "1 exception was".to_string(),
        n => format!("{n} exceptions were"),
    };
    if policies.firefox_exceptions_suppressed > 0 {
        warn(format!(
            "Stricter Firefox rules active ({suppressed} suppressed due to conflicting blocks)."
        ));
    }
    if let Some(e) = error(&s.net.error) {
        warn(format!("Website protection error: {e}"));
    }
    warnings
}

pub(crate) fn event_text(event: &Event, json: bool) -> serde_json::Result<String> {
    if json {
        return serde_json::to_string(event);
    }
    let block = match (&event.block_name, &event.block_id) {
        (Some(name), Some(id)) => format!(" [{name} ({id})]"),
        (Some(one), None) | (None, Some(one)) => format!(" [{one}]"),
        (None, None) => String::new(),
    };
    let body = match event.body.as_str() {
        "" => String::new(),
        body => format!(" — {body}"),
    };
    let (seq, time) = (event.seq, format_time(event.ts));
    let (kind, title) = (&event.kind, &event.title);
    Ok(format!("#{seq} {time} {kind}{block}: {title}{body}"))
}

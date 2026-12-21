//! Status output and user-facing message formatting.

use std::io::{self, Write};

use deepwork_core::model::LockKind;
use deepwork_core::protocol::{
    BlockStatus, Event, ImportReport, StateRecoveryOutcome, StateRecoveryStatus, Status,
    UnlockScope,
};
use deepwork_core::{format_duration, format_time};

use crate::parse::CompetitorSummary;

fn plural_word(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {plural}")
    }
}

pub(crate) fn format_competitor_import_note(summary: &CompetitorSummary) -> String {
    let mut parts = vec![plural_word(summary.imported_domains, "domain", "domains")];
    if summary.imported_exceptions > 0 {
        parts.push(plural_word(
            summary.imported_exceptions,
            "exception",
            "exceptions",
        ));
    }
    if summary.skipped_rules > 0 {
        parts.push(format!(
            "{} skipped",
            plural_word(
                summary.skipped_rules,
                "unsupported rule",
                "unsupported rules"
            )
        ));
    }
    format!(
        "Converted from {}: {}",
        summary.format.label(),
        parts.join(", ")
    )
}

pub(crate) fn format_import_summary(report: &ImportReport) -> String {
    let mut parts = Vec::new();
    if report.blocks_added > 0 {
        parts.push(format!("{} added", report.blocks_added));
    }
    if report.blocks_updated > 0 {
        parts.push(format!("{} updated", report.blocks_updated));
    }
    if report.blocks_skipped > 0 {
        parts.push(format!("{} unchanged", report.blocks_skipped));
    }
    if report.settings_applied {
        parts.push("settings applied".into());
    }
    if report.stats_days_merged > 0 {
        parts.push(format!("{} stats days merged", report.stats_days_merged));
    }
    if parts.is_empty() {
        "Nothing to import.".into()
    } else {
        format!("Imported: {}.", parts.join(", "))
    }
}

fn break_remaining(b: &BlockStatus, now: f64) -> Option<f64> {
    let manual = (b.pause_until > now).then(|| (b.pause_until - now).max(0.0));
    let pomo = b
        .pomodoro
        .and_then(|(on_break, secs)| on_break.then(|| secs.max(0.0)));
    match (manual, pomo) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn lock_kind_label(lock: LockKind) -> Option<&'static str> {
    match lock {
        LockKind::None => None,
        LockKind::Random => Some("random"),
        LockKind::Password => Some("password"),
        LockKind::Cooldown => Some("cooldown"),
        LockKind::Restart => Some("restart"),
        LockKind::Strict => Some("strict"),
        LockKind::Hardcore => Some("hardcore"),
    }
}

fn format_primary_state(b: &BlockStatus, now: f64) -> String {
    if b.on_break {
        match break_remaining(b, now) {
            Some(rem) => format!("on break, {} left", format_duration(rem)),
            None => "on break".to_string(),
        }
    } else if let Some(end) = b.window_end.filter(|_| b.active) {
        format!("active, {} left", format_duration(end - now))
    } else if b.schedule_paused_until > now {
        format!(
            "schedule paused until {}",
            format_time(b.schedule_paused_until)
        )
    } else if b.commitment_locked {
        match b.next_sched_start {
            Some(start) if start > now => {
                format!("starts in {} (committed)", format_duration(start - now))
            }
            _ => "committed".to_string(),
        }
    } else {
        "off".to_string()
    }
}

fn format_schedule_pause_badge(b: &BlockStatus, now: f64) -> Option<String> {
    (b.active && b.schedule_paused_until > now).then(|| {
        format!(
            " (schedule paused until {})",
            format_time(b.schedule_paused_until)
        )
    })
}

fn format_grace_or_cooldown_badge(b: &BlockStatus, now: f64) -> Option<String> {
    if b.undo_grace_until > now {
        Some(format!(
            " (undo grace: {}s)",
            (b.undo_grace_until - now).ceil() as u64
        ))
    } else if b.cooldown_claim_until > now {
        Some(format!(
            " (cooldown ready: {} to confirm)",
            format_duration(b.cooldown_claim_until - now)
        ))
    } else if b.cooldown_unlock_at > now {
        Some(format!(
            " (cooldown: {} left)",
            format_duration(b.cooldown_unlock_at - now)
        ))
    } else {
        None
    }
}

fn format_break_allowance_badge(b: &BlockStatus, now: f64) -> Option<String> {
    if b.config.allowance_minutes == 0 || b.paused {
        return None;
    }
    if b.break_cooldown_until > now {
        Some(format!(
            " (break cooldown: {} left)",
            format_duration(b.break_cooldown_until - now)
        ))
    } else if b.allowance_left >= 60.0 {
        Some(format!(
            " (break: {} left)",
            format_duration(b.allowance_left)
        ))
    } else {
        Some(" (break: none left)".to_string())
    }
}

fn format_target_counts(b: &BlockStatus) -> (String, String) {
    let sites = match b.config.allowed_websites() {
        Some([]) => "all sites".to_string(),
        Some(allowed) => format!("all sites but {}", allowed.len()),
        None => {
            let count = if b.effective_website_count > 0 {
                b.effective_website_count
            } else {
                b.config.effective_websites().len()
            };
            format!("{count} sites")
        }
    };
    let apps = match b.config.allowed_apps() {
        Some([]) => "all apps".to_string(),
        Some(allowed) => format!("all apps but {}", allowed.len()),
        None => format!("{} apps", b.config.effective_apps().len()),
    };
    (sites, apps)
}

fn format_lists_badge(lists: &[String]) -> String {
    if lists.is_empty() {
        String::new()
    } else {
        format!(" (lists: {})", lists.join(", "))
    }
}

fn format_lock_label(b: &BlockStatus) -> String {
    if !b.locked {
        return String::new();
    }
    let kind = b
        .lock_reason
        .filter(|&k| k != LockKind::None)
        .unwrap_or(b.config.lock);
    match lock_kind_label(kind) {
        Some(label) => format!("   (lock: {label})"),
        None => "   (locked)".to_string(),
    }
}

fn format_upcoming_sessions_badge(b: &BlockStatus, now: f64) -> Option<String> {
    let upcoming: Vec<[f64; 2]> = if !b.upcoming_sessions.is_empty() {
        b.upcoming_sessions.clone()
    } else {
        b.config
            .one_off_sessions
            .iter()
            .copied()
            .filter(|&[s, e]| s > now && e > s)
            .collect()
    };
    let &[start, end] = upcoming.first()?;
    let extra = if upcoming.len() > 1 {
        format!(" (+{} more)", upcoming.len() - 1)
    } else {
        String::new()
    };
    Some(format!(
        " (scheduled: {} for {}{extra})",
        format_time(start),
        format_duration((end - start).max(0.0))
    ))
}

pub(crate) fn format_status_line(b: &BlockStatus, now: f64) -> String {
    let mut state = format_primary_state(b, now);
    for badge in [
        format_schedule_pause_badge(b, now),
        format_upcoming_sessions_badge(b, now),
        format_grace_or_cooldown_badge(b, now),
        format_break_allowance_badge(b, now),
    ]
    .into_iter()
    .flatten()
    {
        state.push_str(&badge);
    }
    let (sites, apps) = format_target_counts(b);
    let lists = format_lists_badge(&b.config.lists);
    let lock = format_lock_label(b);
    let icon = if b.locked { "🔒" } else { "  " };
    format!(
        "{icon} {:<24} {:<26} {sites}, {apps}{lists}{lock}   [{}]",
        b.config.name, state, b.id
    )
}

pub(crate) fn format_start_message(
    before: &BlockStatus,
    after: Option<&BlockStatus>,
    minutes: u32,
    now: f64,
) -> String {
    if !before.active {
        return format!(
            "Started “{}” for {}",
            before.config.name,
            format_duration(minutes as f64 * 60.0)
        );
    }
    let before_end = before.window_end.unwrap_or(before.session_until);
    let after_end = after
        .and_then(|a| a.window_end)
        .unwrap_or_else(|| after.map_or(before_end, |a| a.session_until));
    let remaining = format_duration((after_end - now).max(0.0));
    if after_end > before_end {
        format!("Extended “{}” ({remaining} left)", before.config.name)
    } else {
        format!(
            "“{}” is already active ({remaining} left; unchanged)",
            before.config.name
        )
    }
}

pub(crate) fn format_schedule_message(b: &BlockStatus, start_ts: f64, end_ts: f64) -> String {
    format!(
        "Scheduled “{}” for {} (from {} to {})",
        b.config.name,
        format_duration((end_ts - start_ts).max(0.0)),
        format_time(start_ts),
        format_time(end_ts),
    )
}

pub(crate) fn format_break_message(
    before: &BlockStatus,
    after: Option<&BlockStatus>,
    requested_minutes: u32,
    now: f64,
) -> String {
    let granted_secs = after
        .filter(|a| a.pause_until > now)
        .map(|a| (a.pause_until - now).max(0.0))
        .unwrap_or(requested_minutes as f64 * 60.0);
    let duration = format_duration(granted_secs);
    match after {
        Some(a) if a.config.allowance_minutes > 0 => {
            let left = format_duration(a.allowance_left.max(0.0));
            format!(
                "Taking a {duration} break from “{}” ({left} left today)",
                before.config.name
            )
        }
        _ => format!("Taking a {duration} break from “{}”", before.config.name),
    }
}

pub(crate) fn format_end_break_message(
    before: &BlockStatus,
    after: Option<&BlockStatus>,
) -> String {
    match after {
        Some(a) if a.config.allowance_minutes > 0 => format!(
            "Ended break for “{}” ({} left today)",
            before.config.name,
            format_duration(a.allowance_left.max(0.0))
        ),
        _ => format!("Ended break for “{}”", before.config.name),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnlockPrompt {
    Masked(String),
    Visible(String),
}

pub(crate) fn unlock_prompt(
    block: &BlockStatus,
    scope: UnlockScope,
    challenge: &str,
) -> UnlockPrompt {
    let lock = block
        .lock_reason
        .filter(|&k| k != LockKind::None)
        .unwrap_or(block.config.lock);
    if lock == LockKind::Password {
        UnlockPrompt::Masked(format!(
            "Password to unlock {} for “{}” ({}): ",
            scope.target_phrase(),
            block.config.name,
            scope.grace_label(),
        ))
    } else {
        UnlockPrompt::Visible(format!(
            "Type this text to unlock {} for “{}” ({}):\n\n{challenge}\n",
            scope.target_phrase(),
            block.config.name,
            scope.grace_label(),
        ))
    }
}

pub(crate) fn format_unlock_success(name: &str, scope: UnlockScope) -> String {
    format!(
        "Unlocked {} for “{name}” for {}",
        scope.target_phrase(),
        scope.grace_label(),
    )
}

pub(crate) fn format_cooldown_command(key: &str, scope: UnlockScope) -> String {
    format!("deepworkctl unlock {key} {}", scope.cli_arg())
}

pub(crate) fn format_cooldown_pending(
    b: &BlockStatus,
    key: &str,
    scope: UnlockScope,
    now: f64,
) -> String {
    let wait_note = if b.active {
        "Blocking stays active until you confirm during the claim window."
    } else {
        "Settings stay locked until you confirm during the claim window."
    };
    format!(
        "Cooldown unlock for {} of “{}” is counting down ({} left, ready at {}).\n\
         {wait_note}\n\
         Run “{}” during the 5-minute claim window to confirm, or “deepworkctl cancel-unlock {key}” to abort.",
        scope.target_phrase(),
        b.config.name,
        format_duration(b.cooldown_unlock_at - now),
        format_time(b.cooldown_unlock_at),
        format_cooldown_command(key, scope),
    )
}

pub(crate) fn format_cooldown_requested(
    b: &BlockStatus,
    key: &str,
    scope: UnlockScope,
    unlock_at: f64,
) -> String {
    let wait_note = if b.active {
        format!("Blocking stays active until {}.", format_time(unlock_at))
    } else {
        format!("Settings stay locked until {}.", format_time(unlock_at))
    };
    format!(
        "Cooldown unlock requested for {} of “{}” ({}).\n\
         {wait_note} Run “{}” during the \
         5-minute claim window to confirm, or “deepworkctl cancel-unlock {key}” to abort.",
        scope.target_phrase(),
        b.config.name,
        scope.grace_label(),
        format_cooldown_command(key, scope),
    )
}

pub(crate) fn format_state_recovery_warning(recovery: &StateRecoveryStatus) -> String {
    let summary = if recovery.reason.trim().is_empty() {
        match recovery.outcome {
            StateRecoveryOutcome::RestoredFromBackup => {
                "DeepWork restored the previous backup after a state file problem."
            }
            StateRecoveryOutcome::ResetToEmpty => {
                "DeepWork could not load saved state and started without saved blocks."
            }
            StateRecoveryOutcome::Unknown => {
                "DeepWork recovered from a state file problem on startup."
            }
        }
    } else {
        recovery.reason.trim()
    };
    let mut lines = vec![format!("Warning: {summary}")];
    if let Some(path) = recovery
        .corrupt_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        lines.push(format!("Unreadable state file preserved at: {path}"));
    }
    lines.push("Run “deepworkctl dismiss-recovery” to clear this warning.".to_string());
    lines.join("\n")
}

pub(crate) fn write_status(s: &Status, t: f64, out: &mut impl Write) -> io::Result<()> {
    if let Some(recovery) = s.state_recovery.as_ref() {
        writeln!(out, "{}", format_state_recovery_warning(recovery))?;
    }
    if s.frozen_until > t {
        writeln!(out, "❄  Frozen for {}", format_duration(s.frozen_until - t))?;
    }
    if s.blocks.is_empty() {
        writeln!(
            out,
            "No blocks yet. Open DeepWork or use “deepworkctl add” to create one."
        )?;
    }
    for b in &s.blocks {
        writeln!(out, "{}", format_status_line(b, t))?;
    }
    Ok(())
}

pub(crate) fn write_status_json(s: &Status, out: &mut impl Write) -> io::Result<()> {
    let json = serde_json::to_string_pretty(s).map_err(io::Error::other)?;
    writeln!(out, "{json}")
}

pub(crate) fn write_event(ev: &Event, json: bool, out: &mut impl Write) -> io::Result<()> {
    if json {
        let line = serde_json::to_string(ev).map_err(io::Error::other)?;
        writeln!(out, "{line}")?;
    } else {
        let block_suffix = match (&ev.block_name, &ev.block_id) {
            (Some(name), Some(id)) => format!(" [{name} ({id})]"),
            (Some(name), None) => format!(" [{name}]"),
            (None, Some(id)) => format!(" [{id}]"),
            (None, None) => String::new(),
        };
        let ts = format_time(ev.ts);
        if ev.body.is_empty() {
            writeln!(
                out,
                "#{} {ts} {}{block_suffix}: {}",
                ev.seq, ev.kind, ev.title
            )?;
        } else {
            writeln!(
                out,
                "#{} {ts} {}{block_suffix}: {} — {}",
                ev.seq, ev.kind, ev.title, ev.body
            )?;
        }
    }
    out.flush()
}

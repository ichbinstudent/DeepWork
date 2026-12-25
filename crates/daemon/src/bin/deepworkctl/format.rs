//! Status output and user-facing message formatting.

use std::io::{self, Write};

use deepwork_core::import::{CompetitorSummary, competitor_summary_clauses, import_report_clauses};
use deepwork_core::lists::TargetOs;
use deepwork_core::model::{CustomList, LockKind};
use deepwork_core::protocol::{
    BlockStatus, BrowserPolicyStatus, Event, ImportReport, NetStatus, StateRecoveryOutcome,
    StateRecoveryStatus, Status, UnlockScope,
};
use deepwork_core::{format_duration, format_time};

pub(crate) fn format_competitor_import_note(summary: &CompetitorSummary) -> String {
    let parts = competitor_summary_clauses(summary, "domain", "domains");
    format!(
        "Converted from {}: {}",
        summary.format.label(),
        parts.join(", ")
    )
}

pub(crate) fn format_import_summary(report: &ImportReport) -> String {
    let parts = import_report_clauses(report);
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
    } else {
        match b.cooldown_phase(now) {
            deepwork_core::protocol::CooldownPhase::Claimable { claim_until } => Some(format!(
                " (cooldown ready: {} to confirm)",
                format_duration(claim_until - now)
            )),
            deepwork_core::protocol::CooldownPhase::Pending { unlock_at } => Some(format!(
                " (cooldown: {} left)",
                format_duration(unlock_at - now)
            )),
            deepwork_core::protocol::CooldownPhase::Idle => None,
        }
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

fn format_usage_limit_badge(b: &BlockStatus) -> Option<String> {
    if !b.config.usage_limit_enabled || b.config.usage_limit_minutes == 0 {
        None
    } else if b.usage_exhausted {
        Some(" (usage limit reached)".to_string())
    } else {
        Some(format!(
            " (usage limit: {} left)",
            format_duration(b.usage_left)
        ))
    }
}

/// "1 app", "3 apps", or nothing for none.
fn count(n: usize, noun: &str) -> Option<String> {
    match n {
        0 => None,
        1 => Some(format!("1 {noun}")),
        n => Some(format!("{n} {noun}s")),
    }
}

pub(crate) fn websites_label(n: usize) -> String {
    count(n, "website").unwrap_or_else(|| "no websites".to_string())
}

fn format_targets(b: &BlockStatus) -> String {
    let sites = match b.config.allowed_websites() {
        Some([]) => Some("all websites".to_string()),
        Some(allowed) => Some(format!("all websites but {}", allowed.len())),
        None if b.effective_website_count > 0 => count(b.effective_website_count, "website"),
        None => count(b.config.effective_websites().len(), "website"),
    };
    let apps = match b.config.allowed_apps() {
        Some([]) => Some("all apps".to_string()),
        Some(allowed) => Some(format!("all apps but {}", allowed.len())),
        None => count(b.config.counted_apps(TargetOs::current()).len(), "app"),
    };
    let targets: Vec<String> = [
        sites,
        apps,
        count(b.config.url_patterns.len(), "URL pattern"),
        count(b.config.window_titles.len(), "window title"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if targets.is_empty() {
        "blocks nothing".to_string()
    } else {
        targets.join(", ")
    }
}

/// The built-in and custom filter lists, one per line, in columns.
pub(crate) fn format_filter_lists(custom: &[CustomList]) -> Vec<String> {
    let mut rows: Vec<(String, String, String)> = deepwork_core::lists::LISTS
        .iter()
        .map(|l| {
            let parts = [
                count(l.websites.len(), "website"),
                count(l.counted_apps(TargetOs::current()).len(), "app"),
            ];
            let contents: Vec<String> = parts.into_iter().flatten().collect();
            (l.id.to_string(), l.name.to_string(), contents.join(", "))
        })
        .collect();
    for l in custom {
        let mut contents = websites_label(l.websites.len());
        if let Some(url) = &l.source_url {
            contents.push_str(&format!("  [{url}]"));
        }
        if let Some(ts) = l.last_refreshed {
            contents.push_str(&format!("  (refreshed {})", format_time(ts)));
        }
        rows.push((l.id.clone(), l.name.clone(), contents));
    }
    let width = |text: fn(&(String, String, String)) -> &str| {
        rows.iter()
            .map(|r| text(r).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (id_width, name_width) = (width(|r| &r.0), width(|r| &r.1));
    let mut lines: Vec<String> = rows
        .iter()
        .map(|(id, name, contents)| {
            format!("list:{id:<id_width$}  {name:<name_width$}  {contents}")
        })
        .collect();
    if !custom.is_empty() {
        let built_in = deepwork_core::lists::LISTS.len();
        lines.splice(
            built_in..built_in,
            [String::new(), "Custom lists:".to_string()],
        );
    }
    lines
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

fn format_state(b: &BlockStatus, now: f64) -> String {
    let mut state = format_primary_state(b, now);
    for badge in [
        format_schedule_pause_badge(b, now),
        format_upcoming_sessions_badge(b, now),
        format_grace_or_cooldown_badge(b, now),
        format_break_allowance_badge(b, now),
        format_usage_limit_badge(b),
    ]
    .into_iter()
    .flatten()
    {
        state.push_str(&badge);
    }
    state
}

/// One line per block, with the names and states in columns.
pub(crate) fn format_status_lines(blocks: &[BlockStatus], now: f64) -> Vec<String> {
    let states: Vec<String> = blocks.iter().map(|b| format_state(b, now)).collect();
    let width = |texts: &mut dyn Iterator<Item = &str>| {
        texts.map(|text| text.chars().count()).max().unwrap_or(0)
    };
    let name_width = width(&mut blocks.iter().map(|b| b.config.name.as_str()));
    let state_width = width(&mut states.iter().map(String::as_str));
    blocks
        .iter()
        .zip(&states)
        .map(|(b, state)| {
            let icon = if b.locked { "🔒" } else { "  " };
            format!(
                "{icon} {:<name_width$}  {state:<state_width$}  {}{}{}   [{}]",
                b.config.name,
                format_targets(b),
                format_lists_badge(&b.config.lists),
                format_lock_label(b),
                b.id
            )
        })
        .collect()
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
    format!(
        "deepworkctl unlock {} {}",
        shell_quote(key),
        scope.cli_arg()
    )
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
         Run “{}” during the 5-minute claim window to confirm, or “deepworkctl cancel-unlock {}” to abort.",
        scope.target_phrase(),
        b.config.name,
        format_duration(b.cooldown_unlock_at - now),
        format_time(b.cooldown_unlock_at),
        format_cooldown_command(key, scope),
        shell_quote(key),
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
         5-minute claim window to confirm, or “deepworkctl cancel-unlock {}” to abort.",
        scope.target_phrase(),
        b.config.name,
        scope.grace_label(),
        format_cooldown_command(key, scope),
        shell_quote(key),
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

fn format_domain_truncation(blocked: usize, allowed: usize) -> String {
    let mut parts = Vec::new();
    if blocked > 0 {
        parts.push(format!(
            "{blocked} blocked {}",
            if blocked == 1 { "domain" } else { "domains" }
        ));
    }
    if allowed > 0 {
        parts.push(format!(
            "{allowed} allowed {}",
            if allowed == 1 { "domain" } else { "domains" }
        ));
    }
    parts.join(" and ")
}

pub(crate) fn format_browser_policy_warnings(bp: &BrowserPolicyStatus) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(err) = bp.error.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        lines.push(format!("Warning: Browser policy update failed: {err}"));
    }
    if bp.firefox_skipped_non_admin {
        lines.push(
            "Warning: Firefox was skipped because its policy folder can be changed by \
             non-administrators."
                .to_string(),
        );
    }
    if bp.firefox_restart_required {
        lines.push("Warning: Restart Firefox to apply the updated website block.".to_string());
    }
    if bp.chromium_blocked_truncated > 0 || bp.chromium_allowed_truncated > 0 {
        lines.push(format!(
            "Warning: Chromium domain limit reached ({} exceed Chromium's 1,000-entry policy limit).",
            format_domain_truncation(bp.chromium_blocked_truncated, bp.chromium_allowed_truncated),
        ));
    }
    if bp.firefox_blocked_truncated > 0 || bp.firefox_allowed_truncated > 0 {
        lines.push(format!(
            "Warning: Firefox domain limit reached ({} exceed Firefox's 1,000-entry policy limit).",
            format_domain_truncation(bp.firefox_blocked_truncated, bp.firefox_allowed_truncated),
        ));
    }
    if bp.firefox_exceptions_suppressed > 0 {
        let count = bp.firefox_exceptions_suppressed;
        let noun = if count == 1 {
            "exception was"
        } else {
            "exceptions were"
        };
        lines.push(format!(
            "Warning: Stricter Firefox rules active ({count} {noun} suppressed due to conflicting blocks)."
        ));
    }
    lines
}

pub(crate) fn format_net_error_warning(net: &NetStatus) -> Option<String> {
    let err = net
        .error
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())?;
    Some(format!("Warning: Website protection error: {err}"))
}

pub(crate) fn format_runtime_warnings(s: &Status) -> Vec<String> {
    let mut lines = format_browser_policy_warnings(&s.browser_policies);
    if let Some(net_warn) = format_net_error_warning(&s.net) {
        lines.push(net_warn);
    }
    lines
}

pub(crate) fn write_status(s: &Status, t: f64, out: &mut impl Write) -> io::Result<()> {
    if let Some(recovery) = s.state_recovery.as_ref() {
        writeln!(out, "{}", format_state_recovery_warning(recovery))?;
    }
    for warning in format_runtime_warnings(s) {
        writeln!(out, "{warning}")?;
    }
    if s.browser_policies.firefox_restart_to_unblock {
        writeln!(
            out,
            "Restart Firefox to open the websites that were blocked."
        )?;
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
    for line in format_status_lines(&s.blocks, t) {
        writeln!(out, "{line}")?;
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

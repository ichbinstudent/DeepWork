//! Plain-language formatting for client errors, durations, summaries, and status badges.

use deepwork_core::client::ClientError;
use deepwork_core::lists::{FilterList, TargetOs};
use deepwork_core::model::{BlockConfig, LockKind, PomodoroDetail, PomodoroPhase};
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{describe_schedule, format_clock, format_time};

/// Convert a [`ClientError`] into plain-language copy suitable for desktop GUI
/// surfaces (toasts, tray notifications, inline form errors).
///
/// Human-written daemon refusals (`ClientError::Refused`) are preserved as-is,
/// while transport/OS and protocol errors are translated into actionable
/// messages free of raw `std::io::Error` or `serde_json` details.
pub fn format_client_error(err: &ClientError) -> String {
    match err {
        ClientError::Refused { message, .. } => {
            if message.trim().is_empty() {
                "The DeepWork service couldn't complete that request.".to_string()
            } else {
                message.clone()
            }
        }
        ClientError::ServiceNotRunning => {
            "Couldn't reach the DeepWork service. Check that it's running and try again."
                .to_string()
        }
        ClientError::PermissionDenied => {
            "You don't have permission to connect to the DeepWork service.".to_string()
        }
        ClientError::SpoofedService => {
            "Another program is posing as the DeepWork service. Restart your computer, and if \
             that doesn't help, ask an administrator to look for it."
                .to_string()
        }
        ClientError::Unavailable(detail) => {
            let lower = detail.to_ascii_lowercase();
            if lower.contains("posing as") {
                "Another program is posing as the DeepWork service. Restart your computer, and if \
                 that doesn't help, ask an administrator to look for it."
                    .to_string()
            } else if lower.contains("aren't allowed")
                || lower.contains("not allowed")
                || lower.contains("permission")
            {
                "You don't have permission to connect to the DeepWork service.".to_string()
            } else {
                "Couldn't reach the DeepWork service. Check that it's running and try again."
                    .to_string()
            }
        }
        ClientError::Protocol(_) => {
            "Received an unexpected reply from the DeepWork service. Try restarting the app or \
             service."
                .to_string()
        }
    }
}

/// Log raw transport/protocol failure details to stderr for troubleshooting and
/// return the plain-language GUI message from [`format_client_error`].
pub fn log_and_format_client_error(err: &ClientError) -> String {
    if !matches!(err, ClientError::Refused { .. }) {
        eprintln!("deepwork: {err}");
    }
    format_client_error(err)
}

/// Log a local file read failure to stderr and return plain-language copy for GUI surfaces.
pub fn log_and_format_file_read_error(err: &impl std::fmt::Display) -> String {
    eprintln!("deepwork: failed to read file: {err}");
    "Couldn't read that file. Check that it exists and you have permission to read it, or choose \
     another file."
        .to_string()
}

/// Log a local file save failure to stderr and return plain-language copy for GUI surfaces.
pub fn log_and_format_file_save_error(err: &impl std::fmt::Display) -> String {
    eprintln!("deepwork: failed to save file: {err}");
    "Couldn't save the file. Check that you have permission to write to that folder and enough \
     disk space, then try again."
        .to_string()
}

/// Log an export file dialog failure to stderr and return plain-language copy for GUI surfaces.
pub fn log_and_format_export_dialog_error(err: &impl std::fmt::Display) -> String {
    eprintln!("deepwork: failed to open export dialog: {err}");
    "Couldn't open the export dialog. Try again.".to_string()
}

/// Log a JSON serialization failure to stderr and return plain-language copy for GUI surfaces.
pub fn log_and_format_json_serialize_error(err: &impl std::fmt::Display) -> String {
    eprintln!("deepwork: failed to serialize export JSON: {err}");
    "Couldn't prepare the export file. Try again.".to_string()
}

/// Compact duration for tiles and the ring: "0m", "45m", "2h", "2h 5m".
pub fn short_duration(secs: f64) -> String {
    if secs < 60.0 {
        return "0m".into();
    }
    deepwork_core::format_duration(secs)
        .replace(" min", "m")
        .replace(" h", "h")
        .replace(" d", "d")
}

/// Compact total of focus time, always in hours: "45m", "2h 5m", "28h 10m".
pub fn focus_total(secs: f64) -> String {
    let minutes = (secs.max(0.0) / 60.0) as u64;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// "22 websites · 2 apps" for a filter list on `os`, counting distinct
/// OS-relevant applications.
pub fn list_summary_for(l: &FilterList, os: TargetOs) -> String {
    let mut parts = vec![];
    if !l.websites.is_empty() {
        parts.push(plural(l.websites.len(), "website", "websites"));
    }
    let app_count = l
        .apps_for(os)
        .map(|a| a.label.unwrap_or(a.rule))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if app_count > 0 {
        parts.push(plural(app_count, "app", "apps"));
    }
    parts.join(" · ")
}

/// "22 websites · 2 apps" for a filter list on the current OS.
pub fn list_summary(l: &FilterList) -> String {
    list_summary_for(l, TargetOs::current())
}

/// "all apps but 2" for a block that allows only some apps.
pub fn all_websites_but(allowed: usize) -> String {
    match allowed {
        0 => "all websites".into(),
        n => format!("all websites but {n}"),
    }
}

pub fn all_apps_but(allowed: usize) -> String {
    match allowed {
        0 => "all apps".into(),
        n => format!("all apps but {n}"),
    }
}

/// "2 lists · 46 websites · 22 apps · Weekdays 09:00–17:00 · Lock: Strict"
pub fn block_summary(cfg: &BlockConfig) -> String {
    let mut parts = vec![];
    if !cfg.lists.is_empty() {
        parts.push(plural(cfg.lists.len(), "list", "lists"));
    }
    let (sites, apps) = (cfg.effective_websites().len(), cfg.effective_apps().len());
    match cfg.allowed_websites() {
        Some(allowed) => parts.push(all_websites_but(allowed.len())),
        None if sites > 0 => parts.push(plural(sites, "website", "websites")),
        None => {}
    }
    if !cfg.url_patterns.is_empty() {
        parts.push(plural(
            cfg.url_patterns.len(),
            "URL pattern",
            "URL patterns",
        ));
    }
    match cfg.allowed_apps() {
        Some(allowed) => parts.push(all_apps_but(allowed.len())),
        None if apps > 0 => parts.push(plural(apps, "app", "apps")),
        None => {}
    }
    if parts.is_empty() {
        parts.push("Empty".into());
    }
    if cfg.schedule_enabled && !cfg.schedule.is_empty() {
        parts.push(describe_schedule(&cfg.schedule));
    }
    if cfg.usage_limit_enabled && cfg.usage_limit_minutes > 0 {
        let period = cfg.effective_usage_limit_period_minutes();
        let period_label = if period == deepwork_core::model::DEFAULT_USAGE_LIMIT_PERIOD_MINUTES {
            "day".to_string()
        } else if period == 60 {
            "hr".to_string()
        } else if period == 10_080 {
            "wk".to_string()
        } else {
            short_duration(period as f64 * 60.0)
        };
        parts.push(format!(
            "{}/{period_label} limit",
            short_duration(cfg.usage_limit_minutes as f64 * 60.0)
        ));
    }
    if cfg.lock != LockKind::None {
        parts.push(format!("Lock: {}", cfg.lock.label()));
    }
    parts.join(" · ")
}

/// Pill text when a block's schedule is temporarily paused or skipped, e.g.
/// `"Paused until Mon 09:00"`.
pub fn schedule_paused_pill_text(b: &BlockStatus, now: f64) -> Option<String> {
    if b.config.schedule_enabled && b.schedule_paused_until > now {
        Some(format!(
            "Paused until {}",
            format_time(b.schedule_paused_until)
        ))
    } else {
        None
    }
}

/// Compact summary of queued one-off sessions for block row subtitles, e.g.
/// `"Scheduled: 14:00 (1h)"` or `"Scheduled: 14:00 (1h, +2 more)"`.
pub fn upcoming_sessions_summary(sessions: &[[f64; 2]]) -> Option<String> {
    let &[start, end] = sessions.first()?;
    let dur = short_duration((end - start).max(0.0));
    let extra = sessions.len().saturating_sub(1);
    if extra > 0 {
        Some(format!(
            "Scheduled: {} ({dur}, +{extra} more)",
            format_time(start),
        ))
    } else {
        Some(format!("Scheduled: {} ({dur})", format_time(start)))
    }
}

/// Subtitle for an idle block row, appending the next scheduled start time
/// when the schedule is paused or skipped, or any upcoming one-off session.
pub fn idle_block_summary(b: &BlockStatus, now: f64) -> String {
    let mut s = block_summary(&b.config);
    if let Some(queued) = upcoming_sessions_summary(&b.upcoming_sessions) {
        s.push_str(&format!(" · {queued}"));
    }
    if b.config.schedule_enabled
        && b.schedule_paused_until > now
        && let Some(next) = b.next_weekly_start
    {
        s.push_str(&format!(" · Next: {}", format_time(next)));
    } else if b.commitment_locked {
        match b.next_sched_start {
            Some(next) => s.push_str(&format!(" · Starts at {} (committed)", format_time(next))),
            None => s.push_str(" · Committed"),
        }
    }
    s
}

fn format_pomodoro_cycle(detail: PomodoroDetail) -> String {
    if detail.cycles_per_long_break > 0 {
        format!("Cycle {}/{}", detail.cycle, detail.cycles_per_long_break)
    } else {
        format!("Cycle {}", detail.cycle)
    }
}

/// One-line live state for an active block.
pub fn live_line(b: &BlockStatus, now: f64) -> String {
    let mut s = if b.paused {
        format!("On a break · back in {}", format_clock(b.pause_until - now))
    } else if let Some(detail) = b.pomodoro_detail
        && detail.phase.is_break()
    {
        let kind = match detail.phase {
            PomodoroPhase::LongBreak => "Long break",
            PomodoroPhase::ShortBreak => "Pomodoro break",
            PomodoroPhase::Focus => unreachable!(),
        };
        format!(
            "{kind} · {} · back in {}",
            format_pomodoro_cycle(detail),
            format_clock(detail.seconds_until_switch)
        )
    } else if let Some((true, left)) = b.pomodoro {
        format!("Pomodoro break · back in {}", format_clock(left))
    } else {
        let mut s = match b.window_end {
            Some(end) => format!(
                "{} left · until {}",
                format_clock(end - now),
                format_time(end)
            ),
            None => "Off".into(),
        };
        if let Some(detail) = b.pomodoro_detail
            && detail.phase == PomodoroPhase::Focus
        {
            s.push_str(&format!(
                " · {} · break in {}",
                format_pomodoro_cycle(detail),
                format_clock(detail.seconds_until_switch)
            ));
        } else if let Some((false, left)) = b.pomodoro {
            s.push_str(&format!(" · break in {}", format_clock(left)));
        }
        if b.undo_grace_until > now {
            s.push_str(&format!(
                " · undo for {}",
                format_clock(b.undo_grace_until - now)
            ));
        } else {
            match b.cooldown_phase(now) {
                deepwork_core::protocol::CooldownPhase::Claimable { claim_until } => {
                    s.push_str(&format!(
                        " · confirm unlock within {}",
                        format_clock(claim_until - now)
                    ));
                }
                deepwork_core::protocol::CooldownPhase::Pending { unlock_at } => {
                    s.push_str(&format!(" · cooldown {}", format_clock(unlock_at - now)));
                }
                deepwork_core::protocol::CooldownPhase::Idle => {}
            }
        }
        s
    };
    if let Some(queued) = upcoming_sessions_summary(&b.upcoming_sessions) {
        s.push_str(&format!(" · {queued}"));
    }
    s
}

/// Remaining daily usage label for a block list row, when a daily usage limit
/// is configured.
pub fn usage_quota_label(b: &BlockStatus) -> Option<String> {
    if !b.config.usage_limit_enabled || b.config.usage_limit_minutes == 0 {
        return None;
    }
    let period = b.config.effective_usage_limit_period_minutes();
    let is_daily = period == deepwork_core::model::DEFAULT_USAGE_LIMIT_PERIOD_MINUTES;
    if b.usage_exhausted {
        return Some(if is_daily {
            "Daily limit reached".into()
        } else {
            "Limit reached".into()
        });
    }
    let left = if b.usage_left > 0.0 && b.usage_left < 60.0 {
        "<1m".into()
    } else {
        short_duration(b.usage_left)
    };
    if is_daily {
        Some(format!("{left} left today"))
    } else if period == 60 {
        Some(format!("{left} left this hour"))
    } else if period == 10_080 {
        Some(format!("{left} left this week"))
    } else {
        Some(format!("{left} left this period"))
    }
}

/// Badge for a block: (text, css class).
pub fn badge(b: &BlockStatus) -> (&'static str, &'static str) {
    if b.on_break {
        ("Break", "break")
    } else if b.active
        && b.session_locked
        && b.config.lock == deepwork_core::model::LockKind::Hardcore
    {
        ("Hardcore", "locked")
    } else if b.active && b.session_locked {
        ("Locked", "locked")
    } else if b.active && b.usage_exhausted {
        ("Limit reached", "active")
    } else if b.active {
        ("Active", "active")
    } else if b.usage_metering {
        ("Tracking", "active")
    } else if b.protected && b.settings_locked {
        ("Protected", "locked")
    } else if b.config.schedule_enabled && !b.config.schedule.is_empty() {
        ("Scheduled", "")
    } else {
        ("Off", "")
    }
}

/// Escape plain text for GLib/Pango markup contexts (e.g. `adw::ActionRow` titles).
pub fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

#[cfg(test)]
mod tests;

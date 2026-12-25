//! CLI subcommand handlers and cooldown/unlock helpers.

use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use deepwork_core::client::{Client, ClientError};
use deepwork_core::diagnostics::{collect_recent_logs, format_diagnostic_report};
use deepwork_core::import::read_bounded_import;
#[cfg(target_os = "linux")]
use deepwork_core::model::AppMode;
use deepwork_core::model::{
    CompiledSchedule, LockKind, Settings, current_zone, freeze_restore_window_at,
    freeze_schedule_weakening, least_used_color,
};
use deepwork_core::protocol::{BlockStatus, Capabilities, ErrorCode, UnlockScope};
use deepwork_core::until::parse_until_spec_in;
use deepwork_core::{describe_schedule, format_duration, format_time, now};

use crate::format::{
    UnlockPrompt, format_break_message, format_competitor_import_note, format_cooldown_pending,
    format_cooldown_requested, format_end_break_message, format_filter_lists,
    format_import_summary, format_runtime_warnings, format_schedule_message, format_start_message,
    format_unlock_success, shell_quote, unlock_prompt, write_event, write_status,
    write_status_json,
};
use crate::parse::{
    DurationArg, EventsArgs, FreezeCmd, build_clone_config, confirm_cancel_scheduled,
    confirm_freeze, confirm_freeze_schedule_action, confirm_strict_schedule, confirm_strict_start,
    find, format_cancel_scheduled_retry_args, parse_add, parse_break, parse_cancel_scheduled,
    parse_clone, parse_events_args, parse_export_args, parse_freeze_cmd, parse_import_args,
    parse_pause_schedule, parse_start, parse_status_args, resolve_freeze_minutes,
    resolve_scheduled_window, resolve_start_minutes, usage_for,
};
use crate::tty::{read_password_tty, read_random_tty};
use crate::{CliExit, locked_exit_code};

pub(crate) fn cmd_status(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let args = parse_status_args(rest).map_err(CliExit::fail)?;
    if args.dismiss_recovery {
        client.dismiss_state_recovery().map_err(CliExit::fail)?;
        if !args.json {
            println!("Dismissed state recovery warning.");
        }
    }
    let s = client.status().map_err(CliExit::fail)?;
    let t = now();
    let mut stdout = io::stdout().lock();
    if args.json {
        write_status_json(&s, &mut stdout).map_err(CliExit::fail)
    } else {
        write_status(&s, t, &mut stdout).map_err(CliExit::fail)
    }
}

pub(crate) fn cmd_diagnostics(client: &Client) -> Result<(), CliExit> {
    let mut stdout = io::stdout().lock();
    write_diagnostics(client, collect_recent_logs, &mut stdout)
}

pub(crate) fn write_diagnostics(
    client: &Client,
    collect_logs: impl FnOnce() -> String,
    out: &mut impl Write,
) -> Result<(), CliExit> {
    let (status, caps, err) = match client.status() {
        Ok(s) => {
            let caps = s.capabilities.clone();
            (Some(s), caps, None)
        }
        Err(e) => (None, Capabilities::default(), Some(e)),
    };
    let logs = collect_logs();
    let report = format_diagnostic_report(
        status.as_ref(),
        &caps,
        err.as_ref(),
        deepwork_core::VERSION,
        Some(&logs),
    );
    if let Err(e) = writeln!(out, "{report}") {
        if e.kind() == io::ErrorKind::BrokenPipe {
            return Ok(());
        }
        return Err(CliExit::fail(e));
    }
    Ok(())
}

pub(crate) fn cmd_events(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let args = parse_events_args(rest).map_err(CliExit::fail)?;
    let mut stdout = io::stdout().lock();
    run_events(client, args, &mut stdout, Duration::from_millis(500), None)
}

pub(crate) fn run_events(
    client: &Client,
    args: EventsArgs,
    out: &mut impl Write,
    poll_interval: Duration,
    stop: Option<&AtomicBool>,
) -> Result<(), CliExit> {
    if !args.follow {
        let events = client
            .events(args.since.unwrap_or(0))
            .map_err(CliExit::fail)?;
        for ev in &events {
            if let Err(e) = write_event(ev, args.json, out) {
                if e.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(CliExit::fail(e));
            }
        }
        return Ok(());
    }

    let mut cursor: Option<u64> = args.since;

    loop {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return Ok(());
        }

        match client.events(0) {
            Ok(events) => {
                let latest_seq = events.last().map(|e| e.seq).unwrap_or(0);
                match cursor {
                    None => {
                        // Without --since, skip pre-existing events and start streaming from the tail.
                        cursor = Some(latest_seq);
                    }
                    Some(prev_cursor) => {
                        // `next_seq` is strictly monotonic within a daemon process, so a lower
                        // tail sequence means the daemon restarted.
                        let effective_since = if latest_seq < prev_cursor {
                            0
                        } else {
                            prev_cursor
                        };
                        let mut next_cursor = effective_since;
                        for ev in &events {
                            if ev.seq <= effective_since {
                                continue;
                            }
                            if let Err(e) = write_event(ev, args.json, out) {
                                if e.kind() == io::ErrorKind::BrokenPipe {
                                    return Ok(());
                                }
                                return Err(CliExit::fail(e));
                            }
                            next_cursor = ev.seq;
                        }
                        cursor = Some(next_cursor);
                    }
                }
            }
            Err(e) if e.is_connection_error() => {}
            Err(e) => return Err(CliExit::fail(e)),
        }

        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return Ok(());
        }
        std::thread::sleep(poll_interval);
    }
}

pub(crate) fn cmd_dismiss_recovery(client: &Client) -> Result<(), CliExit> {
    client.dismiss_state_recovery().map_err(CliExit::fail)?;
    println!("Dismissed state recovery warning.");
    Ok(())
}

fn require_strict_confirmation(
    block: &BlockStatus,
    yes: bool,
    prompt: impl FnOnce(&mut io::StdinLock<'_>, &mut io::Stdout) -> io::Result<bool>,
) -> Result<(), CliExit> {
    if !block.config.lock.is_strict() || yes {
        return Ok(());
    }
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    let confirmed = prompt(&mut reader, &mut stdout).map_err(CliExit::fail)?;
    if !confirmed {
        return Err(CliExit::raw(1, "Cancelled."));
    }
    Ok(())
}

pub(crate) fn cmd_start(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let mut stdout = io::stdout().lock();
    cmd_start_to(client, rest, &mut stdout)
}

pub(crate) fn cmd_start_to(
    client: &Client,
    rest: &[&str],
    out: &mut impl Write,
) -> Result<(), CliExit> {
    let args = parse_start(rest).map_err(CliExit::fail)?;
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, args.key).map_err(CliExit::fail)?;
    let now_ts = now();
    let zone = current_zone();
    if let Some(at_spec) = args.at {
        let (start_ts, end_ts) = resolve_scheduled_window(&at_spec, &args.target, now_ts, &zone)
            .map_err(CliExit::fail)?;
        require_strict_confirmation(b, args.yes, |reader, stdout| {
            confirm_strict_schedule(b, start_ts, end_ts, reader, stdout)
        })?;
        client
            .schedule_session(&b.id, start_ts, end_ts)
            .map_err(CliExit::fail)?;
        writeln!(out, "{}", format_schedule_message(b, start_ts, end_ts)).map_err(CliExit::fail)?;
        return Ok(());
    }
    let m = resolve_start_minutes(&args.target, b, now_ts, &zone).map_err(CliExit::fail)?;
    require_strict_confirmation(b, args.yes, |reader, stdout| {
        confirm_strict_start(b, m, now_ts, reader, stdout)
    })?;
    client.start_block(&b.id, m, None).map_err(CliExit::fail)?;
    let after_status = client.status().map_err(CliExit::fail)?;
    let after = after_status.blocks.iter().find(|x| x.id == b.id);
    let t = if after_status.now > 0.0 {
        after_status.now
    } else {
        now()
    };
    writeln!(out, "{}", format_start_message(b, after, m, t)).map_err(CliExit::fail)?;
    for warning in format_runtime_warnings(&after_status) {
        writeln!(out, "{warning}").map_err(CliExit::fail)?;
    }
    Ok(())
}

pub(crate) fn cmd_cancel_scheduled(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let args = parse_cancel_scheduled(rest).map_err(CliExit::fail)?;
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, args.key).map_err(CliExit::fail)?;
    let now_ts = if s.now > 0.0 { s.now } else { now() };
    let start_ts = match args.at.as_deref() {
        Some(spec) => parse_until_spec_in(spec, now_ts, &current_zone())
            .map(|(_, ts)| ts)
            .map_err(CliExit::fail)?,
        None => b
            .upcoming_sessions
            .first()
            .map(|pair| pair[0])
            .ok_or_else(|| {
                CliExit::fail(format!(
                    "“{}” has no upcoming scheduled sessions",
                    b.config.name
                ))
            })?,
    };
    if !confirm_freeze_prompt(|is_tty, reader, stderr| {
        confirm_cancel_scheduled(&b.config.name, start_ts, args.yes, is_tty, reader, stderr)
    })? {
        return Ok(());
    }
    match client.cancel_scheduled_session(&b.id, start_ts) {
        Ok(()) => {}
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            let retry_args =
                format_cancel_scheduled_retry_args(args.key, args.at.as_deref(), args.yes);
            report_cooldown(client, &b.id, &retry_args, "cancel-scheduled", &message);
            return Err(CliExit::silent(1));
        }
        Err(e) => return Err(CliExit::fail(e)),
    }
    println!(
        "Cancelled scheduled session for “{}” at {}",
        b.config.name,
        format_time(start_ts)
    );
    Ok(())
}

pub(crate) fn cmd_stop(client: &Client, key: &str) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    if !b.active {
        println!("“{}” isn't on", b.config.name);
        return Ok(());
    }
    run_cooldown_action(client, key, "stop", "Stopped", |id| client.stop_block(id))
}

pub(crate) fn cmd_break(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let (key, m) = parse_break(rest).map_err(CliExit::fail)?;
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    match client.take_break(&b.id, m) {
        Ok(()) => {}
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            let args = format!("{} {m}", shell_quote(key));
            report_cooldown(client, &b.id, &args, "break", &message);
            return Err(CliExit::silent(1));
        }
        Err(e) => return Err(CliExit::fail(e)),
    }
    let after_status = client.status().map_err(CliExit::fail)?;
    let after = after_status.blocks.iter().find(|x| x.id == b.id);
    let t = if after_status.now > 0.0 {
        after_status.now
    } else {
        now()
    };
    println!("{}", format_break_message(b, after, m, t));
    Ok(())
}

pub(crate) fn cmd_end_break(client: &Client, key: &str) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    if !b.paused {
        let msg = if b.on_break {
            format!(
                "“{}” is on a pomodoro break, not a manual break",
                b.config.name
            )
        } else {
            format!("“{}” is not on a manual break", b.config.name)
        };
        return Err(CliExit::fail(msg));
    }
    client.end_break(&b.id).map_err(CliExit::fail)?;
    let after_status = client.status().map_err(CliExit::fail)?;
    let after = after_status.blocks.iter().find(|x| x.id == b.id);
    println!("{}", format_end_break_message(b, after));
    Ok(())
}

pub(crate) fn cmd_pause_schedule(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let t = now();
    let (key, until, spec) = parse_pause_schedule(rest, t).map_err(CliExit::fail)?;
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    match client.pause_schedule(&b.id, until) {
        Ok(()) => {}
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            report_cooldown(
                client,
                &b.id,
                &format!("{} {spec}", shell_quote(key)),
                "pause-schedule",
                &message,
            );
            return Err(CliExit::silent(1));
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Locked),
            message,
        }) => {
            report_schedule_locked(b, key, &message);
            return Err(CliExit::silent(1));
        }
        Err(e) => return Err(CliExit::fail(e)),
    }
    println!(
        "Paused schedule for “{}” until {}",
        b.config.name,
        format_time(until)
    );
    Ok(())
}

pub(crate) fn cmd_skip_next(client: &Client, key: &str) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    match client.skip_next_schedule(&b.id) {
        Ok(()) => {}
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            report_cooldown(client, &b.id, &shell_quote(key), "skip-next", &message);
            return Err(CliExit::silent(1));
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Locked),
            message,
        }) => {
            report_schedule_locked(b, key, &message);
            return Err(CliExit::silent(1));
        }
        Err(e) => return Err(CliExit::fail(e)),
    }
    let after_status = client.status().map_err(CliExit::fail)?;
    let after = after_status.blocks.iter().find(|x| x.id == b.id);
    let t = if after_status.now > 0.0 {
        after_status.now
    } else {
        now()
    };
    if let Some(a) = after
        && a.schedule_paused_until > t
    {
        if let Some(next) = a.next_weekly_start {
            println!(
                "Skipped next scheduled window for “{}” (paused until {}, next at {})",
                b.config.name,
                format_time(a.schedule_paused_until),
                format_time(next)
            );
        } else {
            println!(
                "Skipped next scheduled window for “{}” (paused until {})",
                b.config.name,
                format_time(a.schedule_paused_until)
            );
        }
    } else {
        println!("Skipped next scheduled window for “{}”", b.config.name);
    }
    Ok(())
}

pub(crate) fn cmd_resume_schedule(client: &Client, key: &str) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    client.resume_schedule(&b.id).map_err(CliExit::fail)?;
    println!("Resumed schedule for “{}”", b.config.name);
    Ok(())
}

pub(crate) fn cmd_unlock(client: &Client, key: &str, scope: UnlockScope) -> Result<(), CliExit> {
    if !io::stdin().is_terminal() {
        return Err(CliExit::fail(
            "unlock requires an interactive terminal on stdin",
        ));
    }
    let s = client.status().map_err(CliExit::fail)?;
    let t = now();
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    if b.config.lock == LockKind::Cooldown {
        unlock_cooldown(client, b, key, scope, t)
    } else {
        unlock_with_challenge(client, b, scope)
    }
}

fn unlock_cooldown(
    client: &Client,
    b: &BlockStatus,
    key: &str,
    scope: UnlockScope,
    t: f64,
) -> Result<(), CliExit> {
    match b.cooldown_phase(t) {
        deepwork_core::protocol::CooldownPhase::Claimable { .. } => {
            client.unlock(&b.id, "", scope).map_err(CliExit::fail)?;
            println!("{}", format_unlock_success(&b.config.name, scope));
        }
        deepwork_core::protocol::CooldownPhase::Pending { .. } => {
            println!("{}", format_cooldown_pending(b, key, scope, t));
        }
        deepwork_core::protocol::CooldownPhase::Idle => {
            let unlock_at = client
                .request_cooldown_unlock(&b.id)
                .map_err(CliExit::fail)?;
            println!("{}", format_cooldown_requested(b, key, scope, unlock_at));
        }
    }
    Ok(())
}

fn unlock_with_challenge(
    client: &Client,
    b: &BlockStatus,
    scope: UnlockScope,
) -> Result<(), CliExit> {
    let text = client
        .unlock_challenge(&b.id, scope)
        .map_err(CliExit::fail)?;
    let answer = match unlock_prompt(b, scope, &text) {
        UnlockPrompt::Masked(prompt) => {
            eprint!("{prompt}");
            let _ = io::stderr().flush();
            read_password_tty().map_err(CliExit::fail)?
        }
        UnlockPrompt::Visible(prompt) => {
            println!("{prompt}");
            print!("> ");
            let _ = io::stdout().flush();
            read_random_tty().map_err(CliExit::fail)?
        }
    };
    client
        .unlock(&b.id, answer.trim_end_matches(['\r', '\n']), scope)
        .map_err(CliExit::fail)?;
    println!("{}", format_unlock_success(&b.config.name, scope));
    Ok(())
}

pub(crate) fn cmd_cancel_unlock(client: &Client, key: &str) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    client
        .cancel_cooldown_unlock(&b.id)
        .map_err(CliExit::fail)?;
    println!("Cancelled pending cooldown unlock for “{}”", b.config.name);
    Ok(())
}

pub(crate) fn cmd_lists(client: &Client) -> Result<(), CliExit> {
    // The built-in lists are known even while the service isn't running.
    let custom = client.status().map(|s| s.custom_lists).unwrap_or_default();
    for line in format_filter_lists(&custom) {
        println!("{line}");
    }
    Ok(())
}

pub(crate) fn cmd_add(client: &Client, name: &str, rest: &[&str]) -> Result<(), CliExit> {
    let mut cfg = parse_add(name, rest).map_err(CliExit::fail)?;
    #[cfg(target_os = "linux")]
    if cfg.app_mode == AppMode::Allow {
        for app in &cfg.apps {
            if let Err(e) = deepwork_core::model::verify_linux_allow_rule(app) {
                return Err(CliExit::fail(format!("only:{app}: {e}")));
            }
        }
    }
    let before = client.status().map_err(CliExit::fail)?;
    cfg.color = least_used_color(before.blocks.iter().map(|b| b.config.color.as_str())).into();
    let id = client.create_block(cfg, None).map_err(CliExit::fail)?;
    let after = client.status().map_err(CliExit::fail)?;
    let key = block_key(&after.blocks, name, &id);
    println!("Created “{name}” [{id}]. Start it with: deepworkctl start {key} <minutes>");
    Ok(())
}

/// How to name a block in a command: by its name if no other block has it.
pub(crate) fn block_key(blocks: &[BlockStatus], name: &str, id: &str) -> String {
    let same = blocks
        .iter()
        .filter(|b| b.config.name.eq_ignore_ascii_case(name))
        .count();
    shell_quote(if same == 1 { name } else { id })
}

pub(crate) fn cmd_clone(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let (key, new_name) = parse_clone(rest).map_err(CliExit::fail)?;
    let s = client.status().map_err(CliExit::fail)?;
    let source = find(&s.blocks, key).map_err(CliExit::fail)?;
    let source_name = source.config.name.clone();
    let cfg = build_clone_config(&source.config, &s.blocks, new_name);
    let password = if cfg.lock == LockKind::Password {
        if !io::stdin().is_terminal() {
            return Err(CliExit::fail(
                "cloning a password-locked block requires an interactive terminal on stdin",
            ));
        }
        eprint!("Password for “{}”: ", cfg.name);
        let _ = io::stderr().flush();
        let pw = read_password_tty().map_err(CliExit::fail)?;
        if pw.is_empty() {
            return Err(CliExit::fail("password cannot be empty"));
        }
        Some(pw)
    } else {
        None
    };
    let fallback_name = cfg.name.clone();
    let id = client.create_block(cfg, password).map_err(CliExit::fail)?;
    let after = client.status().map_err(CliExit::fail)?;
    let created_name = after
        .blocks
        .iter()
        .find(|b| b.id == id)
        .map(|b| b.config.name.as_str())
        .unwrap_or(&fallback_name);
    let start_key = block_key(&after.blocks, created_name, &id);
    println!(
        "Cloned “{source_name}” as “{created_name}” [{id}]. Start it with: deepworkctl start {start_key} <minutes>"
    );
    Ok(())
}

pub(crate) fn cmd_delete(client: &Client, key: &str) -> Result<(), CliExit> {
    run_cooldown_action(client, key, "delete", "Deleted", |id| {
        client.delete_block(id)
    })
}

fn update_settings<T>(
    client: &Client,
    mutate: impl FnOnce(&mut Settings) -> T,
) -> Result<T, CliExit> {
    let mut settings = client.status().map_err(CliExit::fail)?.settings;
    let out = mutate(&mut settings);
    client.set_settings(settings).map_err(CliExit::fail)?;
    Ok(out)
}

fn confirm_freeze_prompt(
    prompt: impl FnOnce(bool, &mut io::StdinLock<'_>, &mut io::Stderr) -> Result<bool, String>,
) -> Result<bool, CliExit> {
    let stdin = io::stdin();
    let is_tty = stdin.is_terminal();
    let mut reader = stdin.lock();
    let mut stderr = io::stderr();
    let confirmed = prompt(is_tty, &mut reader, &mut stderr).map_err(CliExit::fail)?;
    if !confirmed {
        println!("Cancelled.");
    }
    Ok(confirmed)
}

fn cmd_freeze_now(client: &Client, target: DurationArg, yes: bool) -> Result<(), CliExit> {
    let now_ts = now();
    let minutes =
        resolve_freeze_minutes(&target, now_ts, &current_zone()).map_err(CliExit::fail)?;
    if !confirm_freeze_prompt(|is_tty, reader, stderr| {
        confirm_freeze(minutes, yes, is_tty, reader, stderr)
    })? {
        return Ok(());
    }
    client.freeze(minutes).map_err(CliExit::fail)?;
    let until = format_time(now() + minutes as f64 * 60.0);
    println!(
        "Freezing for {} (until {until})",
        format_duration(minutes as f64 * 60.0)
    );
    Ok(())
}

fn cmd_freeze_show(client: &Client) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let t = if s.now > 0.0 { s.now } else { now() };
    if !s.capabilities.freeze {
        println!("Freeze isn't available on {} yet.", s.capabilities.os);
        return Ok(());
    }
    if s.frozen_until > t {
        println!(
            "Active freeze: until {} ({} remaining)",
            format_time(s.frozen_until),
            format_duration(s.frozen_until - t)
        );
    }
    let state = if s.settings.freeze_schedule_enabled {
        "enabled"
    } else {
        "disabled"
    };
    println!(
        "Freeze schedule: {state} ({})",
        describe_schedule(&s.settings.freeze_schedule)
    );
    if s.freeze_skip_until > t {
        println!(
            "Next occurrence skipped until {}.",
            format_time(s.freeze_skip_until)
        );
    }
    if s.settings.freeze_schedule_enabled && !s.settings.freeze_schedule.is_empty() {
        let compiled = CompiledSchedule::new(&s.settings.freeze_schedule);
        let zone = current_zone();
        let next = if s.freeze_skip_until > t {
            compiled.next_start_from_in(s.freeze_skip_until, true, &zone)
        } else {
            compiled.next_start_from_in(t, false, &zone)
        };
        if let Some(next_at) = next {
            println!(
                "Next scheduled freeze: {} (in {})",
                format_time(next_at),
                format_duration(next_at - t)
            );
        }
    }
    Ok(())
}

pub(crate) fn cmd_freeze(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    match parse_freeze_cmd(rest).map_err(CliExit::fail)? {
        FreezeCmd::Now { target, yes } => cmd_freeze_now(client, target, yes),
        FreezeCmd::Show => cmd_freeze_show(client),
        FreezeCmd::Enable => {
            let empty = update_settings(client, |settings| {
                settings.freeze_schedule_enabled = true;
                settings.freeze_schedule.is_empty()
            })?;
            if empty {
                println!(
                    "Freeze schedule enabled (no times configured yet — use `deepworkctl freeze set <days>:<HH:MM>-<HH:MM>`)."
                );
            } else {
                println!("Freeze schedule enabled.");
            }
            Ok(())
        }
        FreezeCmd::Disable { yes } => {
            if !confirm_freeze_prompt(|is_tty, reader, stderr| {
                confirm_freeze_schedule_action(
                    "Disable the recurring freeze schedule?",
                    "disable the freeze schedule",
                    yes,
                    is_tty,
                    reader,
                    stderr,
                )
            })? {
                return Ok(());
            }
            update_settings(client, |settings| {
                settings.freeze_schedule_enabled = false;
            })?;
            println!("Freeze schedule disabled.");
            Ok(())
        }
        FreezeCmd::Set {
            ranges,
            enable,
            yes,
        } => {
            let current = client.status().map_err(CliExit::fail)?.settings;
            let mut next = current.clone();
            next.freeze_schedule = ranges.clone();
            if enable {
                next.freeze_schedule_enabled = true;
            }
            if !freeze_schedule_weakening(&current, &next).is_empty()
                && !confirm_freeze_prompt(|is_tty, reader, stderr| {
                    confirm_freeze_schedule_action(
                        "Remove scheduled freeze time from the active freeze schedule?",
                        "shorten the freeze schedule",
                        yes,
                        is_tty,
                        reader,
                        stderr,
                    )
                })?
            {
                return Ok(());
            }
            let enabled = next.freeze_schedule_enabled;
            client.set_settings(next).map_err(CliExit::fail)?;
            println!(
                "Freeze schedule updated ({}; {}).",
                describe_schedule(&ranges),
                if enabled { "enabled" } else { "disabled" }
            );
            Ok(())
        }
        FreezeCmd::Clear { yes } => {
            if !confirm_freeze_prompt(|is_tty, reader, stderr| {
                confirm_freeze_schedule_action(
                    "Clear and disable the recurring freeze schedule?",
                    "clear the freeze schedule",
                    yes,
                    is_tty,
                    reader,
                    stderr,
                )
            })? {
                return Ok(());
            }
            update_settings(client, |settings| {
                settings.freeze_schedule.clear();
                settings.freeze_schedule_enabled = false;
            })?;
            println!("Freeze schedule cleared and disabled.");
            Ok(())
        }
        FreezeCmd::Skip { yes } => {
            if !confirm_freeze_prompt(|is_tty, reader, stderr| {
                confirm_freeze_schedule_action(
                    "Skip the next upcoming scheduled freeze?",
                    "skip the next freeze",
                    yes,
                    is_tty,
                    reader,
                    stderr,
                )
            })? {
                return Ok(());
            }
            let until = client.skip_next_freeze().map_err(CliExit::fail)?;
            println!(
                "Skipped the next scheduled freeze (until {}).",
                format_time(until)
            );
            Ok(())
        }
        FreezeCmd::Resume { yes } => {
            let s = client.status().map_err(CliExit::fail)?;
            let t = if s.now > 0.0 { s.now } else { now() };
            if !s.capabilities.freeze {
                return Err(CliExit::fail(format!(
                    "Freeze isn't available on {} yet.",
                    s.capabilities.os
                )));
            }
            if s.freeze_skip_until <= t {
                println!("No scheduled freeze is currently skipped.");
                return Ok(());
            }
            if let Some((_, end)) =
                freeze_restore_window_at(&s.settings, s.freeze_skip_until, t, &current_zone())
            {
                let prompt = format!(
                    "A skipped freeze window is active right now — restoring it will lock your \
                     computer immediately until {}. Continue?",
                    format_time(end)
                );
                if !confirm_freeze_prompt(|is_tty, reader, stderr| {
                    confirm_freeze_schedule_action(
                        &prompt,
                        "restore the active freeze window",
                        yes,
                        is_tty,
                        reader,
                        stderr,
                    )
                })? {
                    return Ok(());
                }
            }
            client.resume_freeze_schedule().map_err(CliExit::fail)?;
            println!("Scheduled freeze restored.");
            Ok(())
        }
    }
}

pub(crate) fn cmd_export(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let parsed = parse_export_args(rest).map_err(CliExit::fail)?;
    let bundle = client
        .export_config(parsed.include_stats)
        .map_err(CliExit::fail)?;
    let json = serde_json::to_string_pretty(&bundle)
        .map_err(|e| CliExit::fail(format!("cannot serialize backup: {e}")))?;
    match parsed.output.as_deref() {
        None | Some("-") => {
            let mut out = std::io::stdout().lock();
            writeln!(out, "{json}")
                .map_err(|e| CliExit::fail(format!("cannot write stdout: {e}")))?;
        }
        Some(path) => {
            std::fs::write(path, format!("{json}\n"))
                .map_err(|e| CliExit::fail(format!("cannot write {path}: {e}")))?;
            println!(
                "Exported {} blocks{} to {path}",
                bundle.blocks.len(),
                if bundle.stats.is_some() {
                    " and statistics"
                } else {
                    ""
                }
            );
        }
    }
    Ok(())
}

pub(crate) fn cmd_import(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let parsed = parse_import_args(rest).map_err(CliExit::fail)?;
    let loaded = if parsed.input == "-" {
        read_bounded_import(std::io::stdin().lock())
    } else {
        let file = std::fs::File::open(&parsed.input)
            .map_err(|e| CliExit::fail(format!("cannot open {}: {e}", parsed.input)))?;
        read_bounded_import(file)
    }
    .map_err(CliExit::fail)?;
    let report = client
        .import_config(loaded.bundle, parsed.mode, parsed.include_stats)
        .map_err(CliExit::fail)?;
    if let Some(summary) = &loaded.competitor {
        println!("{}", format_competitor_import_note(summary));
    }
    println!("{}", format_import_summary(&report));
    for w in &report.warnings {
        eprintln!("warning: {w}");
    }
    Ok(())
}

pub(crate) fn cmd_locked(client: &Client) -> Result<(), CliExit> {
    match locked_exit_code(client.status(), now()) {
        0 => Ok(()),
        code => Err(CliExit::silent(code)),
    }
}

pub(crate) fn cmd_usage(argv: &[&str]) -> Result<(), CliExit> {
    match usage_for(argv) {
        Ok(help) => {
            println!("{help}");
            Ok(())
        }
        Err(message) => Err(CliExit::raw(2, message)),
    }
}

fn run_cooldown_action(
    client: &Client,
    key: &str,
    cmd: &str,
    past_tense: &str,
    action: impl FnOnce(&str) -> deepwork_core::client::Result<()>,
) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    handle_cooldown_result(action(&b.id), past_tense, &b.config.name, |message| {
        report_cooldown(client, &b.id, &shell_quote(key), cmd, message);
    })
}

pub(crate) fn handle_cooldown_result(
    result: deepwork_core::client::Result<()>,
    past_tense: &str,
    block_name: &str,
    on_cooldown: impl FnOnce(&str),
) -> Result<(), CliExit> {
    match result {
        Ok(()) => {
            println!("{past_tense} “{block_name}”");
            Ok(())
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            on_cooldown(&message);
            Err(CliExit::silent(1))
        }
        Err(e) => Err(CliExit::fail(e)),
    }
}

fn report_schedule_locked(b: &BlockStatus, key: &str, message: &str) {
    eprintln!("deepworkctl: {message}");
    if matches!(
        b.config.lock,
        LockKind::Random | LockKind::Password | LockKind::Cooldown
    ) {
        eprintln!(
            "Run `deepworkctl unlock {} settings` first, then try again.",
            shell_quote(key)
        );
    }
}

/// `args` go into the command as they are, so quote the block's name in them.
fn report_cooldown(client: &Client, id: &str, args: &str, cmd: &str, message: &str) {
    eprintln!("deepworkctl: {message}");
    if let Ok(s) = client.status()
        && let Some(b) = s.blocks.iter().find(|b| b.id == id)
        && b.exit_cooldown_until > 0.0
    {
        let remaining = (b.exit_cooldown_until - now()).max(0.0);
        eprintln!(
            "Exit ready at {} ({} remaining). Run `deepworkctl {cmd} {args}` again then to confirm.",
            format_time(b.exit_cooldown_until),
            format_duration(remaining)
        );
    }
}

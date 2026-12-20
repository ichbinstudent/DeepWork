//! Command-line control for DeepWork.

use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::time::{Duration, Instant};

use deepwork_core::client::{Client, ClientError};
use deepwork_core::lists;
use deepwork_core::model::{
    AppMode, BlockConfig, CompiledSchedule, LockKind, MAX_COOLDOWN_MINUTES, MAX_FREEZE_MINUTES,
    MAX_SESSION_MINUTES, MIN_COOLDOWN_MINUTES, TimeZone, current_zone, normalize_app_rule,
    normalize_website_rule, parse_schedule_pause_until, validate_freeze_schedule,
};
use deepwork_core::protocol::{
    BlockStatus, ErrorCode, ExportBundle, ImportMode, ImportReport, MAX_IPC_FRAME,
    StateRecoveryOutcome, StateRecoveryStatus, Status, UnlockScope,
};
use deepwork_core::until::{parse_until_spec_in, target_to_minutes};
use deepwork_core::{describe_schedule, format_duration, format_time, now};

const USAGE: &str = "usage: deepworkctl <command>

  status [--dismiss-recovery]
                         show blocks and what's running
  dismiss-recovery       clear a startup state recovery warning
  start <block> <min> [--yes]
  start <block> --until <HH:MM|YYYY-MM-DDTHH:MM> [--yes]
                         start a block for <min> minutes or until a local time
                         (--yes skips Strict/Hardcore prompt)
  stop <block>           stop a block (unlocked active blocks require a cooldown;
                         Strict/Hardcore blocks can be undone within 60s)
  break <block> <min>    take a break from an active block for <min> minutes
  end-break <block>      end a manual break early and resume blocking
  pause-schedule <block> <duration|datetime>
                         pause a block's schedule until a duration (e.g. 2h, 3d, 1w)
                         or local date/time (e.g. 2026-12-28 09:00, 17:30)
  skip-next <block>      skip the next scheduled occurrence of a block
  resume-schedule <block>
                         resume a paused or skipped schedule immediately
  unlock <block> [session|settings]
                         unlock a block's session (default) or settings with a
                         random-text, password, or cooldown lock
  cancel-unlock <block>  cancel a pending cooldown unlock request
  freeze [--yes] <min>
  freeze [--yes] --until <HH:MM|YYYY-MM-DDTHH:MM>
                         lock the whole computer for <min> minutes or until a local time
  freeze show            show the recurring freeze schedule and next freeze time
  freeze enable|disable  enable or disable the recurring freeze schedule
  freeze set [--enable] <days>:<HH:MM>-<HH:MM>...
                         set recurring freeze windows (e.g. mon-fri:23:00-07:00)
  freeze clear           clear and disable the recurring freeze schedule
  freeze skip            skip the next upcoming scheduled freeze window
  locked                 exit 0 if locked/frozen, 1 if unlocked, 2 on error
  lists                  show the built-in filter lists
  add <name> [--lock none|random|cooldown|strict] [--cooldown <min>] <site|list:ID|app:NAME|only:RULE>...
                         create a block (defaults to --lock random), e.g. add Social list:social
                         reddit.com app:steam; only:RULE blocks every app except the ones named
                         so (on Linux, a canonical root-owned executable path such as
                         /usr/bin/firefox, flatpak:org.mozilla.firefox, or snap:obsidian_obsidian)
  delete <block>         delete a block (unlocked active blocks require a cooldown)
  clone <block> [new-name]
                         duplicate a block with a unique copy name (or <new-name>)
  export [--include-stats] [FILE|-]
                         export blocks, settings (and optionally stats) as JSON
  import [--mode merge|replace] [--include-stats] <FILE|->
                         import a JSON backup, Cold Turkey .ctb, or LeechBlock export (defaults to --mode merge)
  --help, -h, help       show this help
  --version              show the version

<block> is a block's name or id.";

/// Parse arguments for `clone <block> [new-name]`.
fn parse_clone<'a>(rest: &[&'a str]) -> Result<(&'a str, Option<&'a str>), String> {
    match rest {
        [key] => Ok((*key, None)),
        [key, new_name] => {
            if new_name.trim().is_empty() {
                return Err("new block name cannot be empty".into());
            }
            Ok((*key, Some(*new_name)))
        }
        _ => Err("usage: deepworkctl clone <block> [new-name]".into()),
    }
}

/// Build the duplicated [`BlockConfig`] for `clone`.
fn build_clone_config(
    source: &BlockConfig,
    existing: &[BlockStatus],
    new_name: Option<&str>,
) -> BlockConfig {
    match new_name {
        Some(name) => source.duplicate_with_name(name),
        None => source.duplicate(existing.iter().map(|b| b.config.name.as_str())),
    }
}

/// Build a block from `add` arguments.
fn parse_add(name: &str, rest: &[&str]) -> Result<BlockConfig, String> {
    let mut cfg = BlockConfig {
        name: name.to_string(),
        ..BlockConfig::default()
    };
    let mut args = rest.iter();
    while let Some(a) = args.next() {
        if *a == "--lock" {
            cfg.lock = match args.next().copied() {
                Some("none") => LockKind::None,
                Some("random") => LockKind::Random,
                Some("cooldown") => LockKind::Cooldown,
                Some("strict") => LockKind::Strict,
                _ => return Err("--lock takes none, random, cooldown or strict".into()),
            };
        } else if *a == "--cooldown" {
            let mins: u32 = args
                .next()
                .ok_or_else(|| {
                    format!("--cooldown requires minutes ({MIN_COOLDOWN_MINUTES}–{MAX_COOLDOWN_MINUTES})")
                })?
                .parse()
                .map_err(|_| "--cooldown minutes must be a number".to_string())?;
            if !(MIN_COOLDOWN_MINUTES..=MAX_COOLDOWN_MINUTES).contains(&mins) {
                return Err(format!(
                    "--cooldown must be between {MIN_COOLDOWN_MINUTES} and {MAX_COOLDOWN_MINUTES} minutes"
                ));
            }
            cfg.cooldown_minutes = mins;
        } else if let Some(id) = a.strip_prefix("list:").or_else(|| a.strip_prefix('@')) {
            if lists::get(id).is_none() {
                return Err(format!("no filter list “{id}” (see: deepworkctl lists)"));
            }
            cfg.lists.push(id.to_string());
        } else if let Some((mode, app)) = a
            .strip_prefix("app:")
            .map(|app| (AppMode::Block, app))
            .or_else(|| a.strip_prefix("only:").map(|app| (AppMode::Allow, app)))
        {
            if !cfg.apps.is_empty() && cfg.app_mode != mode {
                return Err("a block either blocks apps (app:) or allows only some (only:)".into());
            }
            cfg.app_mode = mode;
            cfg.apps
                .push(normalize_app_rule(app, mode).map_err(|e| format!("{a}: {e}"))?);
        } else {
            cfg.websites
                .push(normalize_website_rule(a).map_err(|e| format!("{a}: {e}"))?);
        }
    }
    if cfg.websites.is_empty() && cfg.lists.is_empty() && cfg.apps.is_empty() {
        return Err("name at least one website, list:ID, app:NAME or only:NAME".into());
    }
    Ok(cfg)
}

#[derive(Debug, PartialEq, Eq)]
struct ExportArgs {
    include_stats: bool,
    output: Option<String>,
}

fn parse_export_args(args: &[&str]) -> Result<ExportArgs, String> {
    let mut include_stats = false;
    let mut output: Option<String> = None;
    for &arg in args {
        if arg == "--include-stats" {
            include_stats = true;
        } else if arg != "-" && arg.starts_with('-') {
            return Err(format!("unknown export option “{arg}”"));
        } else if output.is_some() {
            return Err("export takes at most one output file".into());
        } else {
            output = Some(arg.to_string());
        }
    }
    Ok(ExportArgs {
        include_stats,
        output,
    })
}

#[derive(Debug, PartialEq, Eq)]
struct ImportArgs {
    mode: ImportMode,
    include_stats: bool,
    input: String,
}

fn parse_import_args(args: &[&str]) -> Result<ImportArgs, String> {
    let mut mode = ImportMode::Merge;
    let mut include_stats = false;
    let mut input: Option<String> = None;
    let mut iter = args.iter().copied();
    while let Some(arg) = iter.next() {
        match arg {
            "--include-stats" => include_stats = true,
            "--mode" => {
                mode = match iter.next() {
                    Some("merge") => ImportMode::Merge,
                    Some("replace") => ImportMode::Replace,
                    _ => return Err("--mode takes merge or replace".into()),
                };
            }
            a if a != "-" && a.starts_with('-') => {
                return Err(format!("unknown import option “{a}”"));
            }
            a => {
                if input.is_some() {
                    return Err("import takes exactly one input file".into());
                }
                input = Some(a.to_string());
            }
        }
    }
    let input = input.ok_or_else(|| "import requires a file path or “-” for stdin".to_string())?;
    Ok(ImportArgs {
        mode,
        include_stats,
        input,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompetitorSummary {
    format: lists::CompetitorFormat,
    imported_domains: usize,
    imported_exceptions: usize,
    skipped_rules: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct LoadedImport {
    bundle: ExportBundle,
    competitor: Option<CompetitorSummary>,
}

impl std::ops::Deref for LoadedImport {
    type Target = ExportBundle;

    fn deref(&self) -> &Self::Target {
        &self.bundle
    }
}

fn plural_word(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {plural}")
    }
}

fn format_competitor_import_note(summary: &CompetitorSummary) -> String {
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

fn read_bounded_bundle(mut reader: impl Read) -> Result<LoadedImport, String> {
    let mut buf = Vec::new();
    reader
        .by_ref()
        .take(MAX_IPC_FRAME as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("cannot read input: {e}"))?;
    if buf.len() > MAX_IPC_FRAME {
        return Err(format!(
            "backup file exceeds the {} MiB transfer limit",
            MAX_IPC_FRAME >> 20
        ));
    }
    match serde_json::from_slice::<ExportBundle>(&buf) {
        Ok(bundle) => Ok(LoadedImport {
            bundle,
            competitor: None,
        }),
        Err(json_err) => match lists::parse_competitor_import(&buf) {
            Ok(comp) => Ok(LoadedImport {
                bundle: comp.bundle,
                competitor: Some(CompetitorSummary {
                    format: comp.format,
                    imported_domains: comp.imported_domains,
                    imported_exceptions: comp.imported_exceptions,
                    skipped_rules: comp.skipped_rules,
                }),
            }),
            Err(comp_err) => {
                if std::str::from_utf8(&buf).is_ok_and(|s| s.contains("\"format_version\"")) {
                    Err(format!("invalid backup JSON: {json_err}"))
                } else {
                    Err(comp_err)
                }
            }
        },
    }
}

fn format_import_summary(report: &ImportReport) -> String {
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum DurationArg {
    Minutes(u32),
    Until(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FreezeCmd {
    Now { target: DurationArg, yes: bool },
    Show,
    Enable,
    Disable,
    Set { ranges: Vec<[u32; 2]>, enable: bool },
    Clear,
    Skip,
}

fn parse_day_name(token: &str) -> Result<u32, String> {
    match token.trim().to_ascii_lowercase().as_str() {
        "mon" | "monday" => Ok(0),
        "tue" | "tues" | "tuesday" => Ok(1),
        "wed" | "wednesday" => Ok(2),
        "thu" | "thur" | "thurs" | "thursday" => Ok(3),
        "fri" | "friday" => Ok(4),
        "sat" | "saturday" => Ok(5),
        "sun" | "sunday" => Ok(6),
        other => Err(format!(
            "unknown day “{other}” (use mon..sun, weekdays, weekends, or daily)"
        )),
    }
}

fn parse_days_spec(spec: &str) -> Result<Vec<u32>, String> {
    let lower = spec.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Err("missing day specification (e.g. mon-fri:23:00-07:00)".into());
    }
    match lower.as_str() {
        "daily" | "everyday" | "all" => return Ok((0..7).collect()),
        "weekdays" | "weekday" => return Ok((0..5).collect()),
        "weekends" | "weekend" => return Ok(vec![5, 6]),
        _ => {}
    }
    let mut days = Vec::new();
    for part in lower.split(',') {
        let part = part.trim();
        if let Some((a, b)) = part.split_once('-') {
            let start = parse_day_name(a)?;
            let end = parse_day_name(b)?;
            if start <= end {
                days.extend(start..=end);
            } else {
                days.extend(start..7);
                days.extend(0..=end);
            }
        } else {
            days.push(parse_day_name(part)?);
        }
    }
    days.sort_unstable();
    days.dedup();
    Ok(days)
}

fn parse_hhmm(token: &str, allow_24: bool) -> Result<u32, String> {
    let (h_str, m_str) = token
        .trim()
        .split_once(':')
        .ok_or_else(|| format!("invalid time “{token}” (expected HH:MM)"))?;
    let h: u32 = h_str
        .parse()
        .map_err(|_| format!("invalid hour in “{token}”"))?;
    let m: u32 = m_str
        .parse()
        .map_err(|_| format!("invalid minute in “{token}”"))?;
    if allow_24 && h == 24 && m == 0 {
        return Ok(24 * 60);
    }
    if h >= 24 || m >= 60 {
        return Err(format!(
            "time “{token}” out of range (expected 00:00–23:59)"
        ));
    }
    Ok(h * 60 + m)
}

/// Parse a schedule spec like `mon-fri:23:00-07:00` or `daily:12:00-13:00`.
fn parse_freeze_schedule_spec(spec: &str) -> Result<Vec<[u32; 2]>, String> {
    let (days_part, times_part) = spec
        .split_once(':')
        .or_else(|| spec.split_once('@'))
        .ok_or_else(|| {
            format!("invalid schedule “{spec}” (expected <days>:<HH:MM>-<HH:MM>, e.g. mon-fri:23:00-07:00)")
        })?;
    let (start_str, end_str) = times_part
        .split_once('-')
        .ok_or_else(|| format!("invalid time range “{times_part}” (expected HH:MM-HH:MM)"))?;
    let days = parse_days_spec(days_part)?;
    let start = parse_hhmm(start_str, false)?;
    let end = parse_hhmm(end_str, true)?;
    if start == end {
        return Err("start and end time must differ".into());
    }
    let mut ranges = Vec::new();
    for d in days {
        if end > start {
            ranges.push([d * 1440 + start, d * 1440 + end]);
        } else {
            // Overnight range wraps onto the following day.
            ranges.push([d * 1440 + start, (d + 1) * 1440]);
            if end > 0 {
                let next_d = (d + 1) % 7;
                ranges.push([next_d * 1440, next_d * 1440 + end]);
            }
        }
    }
    Ok(ranges)
}

/// Parse arguments for `freeze [--yes] <min>` or `freeze [--yes] --until <HH:MM|YYYY-MM-DDTHH:MM>`.
fn parse_freeze(args: &[&str]) -> Result<(DurationArg, bool), String> {
    const USAGE_MSG: &str =
        "usage: deepworkctl freeze [--yes] (<min> | --until <HH:MM|YYYY-MM-DDTHH:MM>)";
    let mut minutes: Option<u32> = None;
    let mut until: Option<String> = None;
    let mut yes = false;
    let mut iter = args.iter().copied();
    while let Some(a) = iter.next() {
        if a == "--yes" || a == "-y" {
            yes = true;
        } else if a == "--until" {
            if until.is_some() {
                return Err(USAGE_MSG.into());
            }
            let val = iter
                .next()
                .ok_or_else(|| "--until requires a time (HH:MM or YYYY-MM-DDTHH:MM)".to_string())?;
            until = Some(val.to_string());
        } else if let Some(val) = a.strip_prefix("--until=") {
            if until.is_some() {
                return Err(USAGE_MSG.into());
            }
            if val.is_empty() {
                return Err("--until requires a time (HH:MM or YYYY-MM-DDTHH:MM)".into());
            }
            until = Some(val.to_string());
        } else if a.starts_with('-') {
            return Err(format!("unknown flag “{a}” (expected --yes or --until)"));
        } else if minutes.is_some() {
            return Err(USAGE_MSG.into());
        } else {
            minutes = Some(
                a.parse()
                    .map_err(|_| "minutes must be a number".to_string())?,
            );
        }
    }
    match (minutes, until) {
        (Some(m), None) => Ok((DurationArg::Minutes(m), yes)),
        (None, Some(u)) => Ok((DurationArg::Until(u), yes)),
        (Some(_), Some(_)) => Err("specify either minutes or --until, not both".into()),
        (None, None) => Err(USAGE_MSG.into()),
    }
}

/// Resolve a freeze target argument into minutes from `now`.
fn resolve_freeze_minutes(target: &DurationArg, now: f64, zone: &TimeZone) -> Result<u32, String> {
    match target {
        DurationArg::Minutes(m) => Ok(*m),
        DurationArg::Until(spec) => {
            let (_, target_ts) = parse_until_spec_in(spec, now, zone)?;
            target_to_minutes(target_ts, now, MAX_FREEZE_MINUTES, None, "12 hours")
        }
    }
}

/// Parse arguments for `deepworkctl freeze ...`.
fn parse_freeze_cmd(args: &[&str]) -> Result<FreezeCmd, String> {
    match args {
        ["show"] => Ok(FreezeCmd::Show),
        ["enable"] => Ok(FreezeCmd::Enable),
        ["disable"] => Ok(FreezeCmd::Disable),
        ["clear"] => Ok(FreezeCmd::Clear),
        ["skip"] => Ok(FreezeCmd::Skip),
        ["set", rest @ ..] => {
            let mut enable = false;
            let mut ranges = Vec::new();
            let mut spec_count = 0usize;
            for &a in rest {
                if a == "--enable" {
                    enable = true;
                } else if a.starts_with('-') {
                    return Err(format!("unknown flag “{a}” (expected --enable)"));
                } else {
                    ranges.extend(parse_freeze_schedule_spec(a)?);
                    spec_count += 1;
                }
            }
            if spec_count == 0 {
                return Err(
                    "usage: deepworkctl freeze set [--enable] <days>:<HH:MM>-<HH:MM>...".into(),
                );
            }
            let validated = validate_freeze_schedule(&ranges).map_err(|e| e.0)?;
            Ok(FreezeCmd::Set {
                ranges: validated,
                enable,
            })
        }
        ["show" | "enable" | "disable" | "clear" | "skip", ..] => {
            Err(format!("usage: deepworkctl freeze {}", args[0]))
        }
        _ => {
            let (target, yes) = parse_freeze(args)?;
            Ok(FreezeCmd::Now { target, yes })
        }
    }
}

/// Prompt for confirmation before starting a freeze, unless `--yes` was passed.
fn confirm_freeze(
    minutes: u32,
    yes: bool,
    is_tty: bool,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> Result<bool, String> {
    if yes {
        return Ok(true);
    }
    if !is_tty {
        return Err("refusing to freeze without a terminal; pass --yes to confirm".into());
    }
    let duration = format_duration(minutes as f64 * 60.0);
    let until = format_time(now() + minutes as f64 * 60.0);
    write!(
        writer,
        "Freeze this computer for {duration} (until {until})? It will stay locked until the timer ends. [y/N] "
    )
    .map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    reader.read_line(&mut answer).map_err(|e| e.to_string())?;
    let trimmed = answer.trim();
    Ok(trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes"))
}

/// Parse `start` arguments: `<block> <min>` or `<block> --until <spec>`, plus optional `--yes` / `-y`.
fn parse_start<'a>(rest: &[&'a str]) -> Result<(&'a str, DurationArg, bool), String> {
    const USAGE_MSG: &str =
        "usage: deepworkctl start <block> (<min> | --until <HH:MM|YYYY-MM-DDTHH:MM>) [--yes]";
    let mut yes = false;
    let mut until: Option<String> = None;
    let mut positional = Vec::new();
    let mut iter = rest.iter().copied();
    while let Some(arg) = iter.next() {
        if arg == "--yes" || arg == "-y" {
            yes = true;
        } else if arg == "--until" {
            if until.is_some() {
                return Err(USAGE_MSG.into());
            }
            let val = iter
                .next()
                .ok_or_else(|| "--until requires a time (HH:MM or YYYY-MM-DDTHH:MM)".to_string())?;
            until = Some(val.to_string());
        } else if let Some(val) = arg.strip_prefix("--until=") {
            if until.is_some() {
                return Err(USAGE_MSG.into());
            }
            if val.is_empty() {
                return Err("--until requires a time (HH:MM or YYYY-MM-DDTHH:MM)".into());
            }
            until = Some(val.to_string());
        } else if arg.starts_with('-') {
            return Err(format!("unknown flag “{arg}” (expected --yes or --until)"));
        } else {
            positional.push(arg);
        }
    }
    if let Some(spec) = until {
        match positional.as_slice() {
            [key] => Ok((key, DurationArg::Until(spec), yes)),
            [_, _] => Err("specify either minutes or --until, not both".into()),
            _ => Err(USAGE_MSG.into()),
        }
    } else {
        let [key, mins] = positional.as_slice() else {
            return Err(USAGE_MSG.into());
        };
        let m: u32 = mins
            .parse()
            .map_err(|_| "minutes must be a number".to_string())?;
        Ok((key, DurationArg::Minutes(m), yes))
    }
}

/// Resolve a block start target argument into minutes from `now`, guarding active block extensions.
fn resolve_start_minutes(
    target: &DurationArg,
    block: &BlockStatus,
    now: f64,
    zone: &TimeZone,
) -> Result<u32, String> {
    match target {
        DurationArg::Minutes(m) => Ok(*m),
        DurationArg::Until(spec) => {
            let (_, target_ts) = parse_until_spec_in(spec, now, zone)?;
            let min_after = block
                .active
                .then(|| block.session_until.max(block.window_end.unwrap_or(0.0)))
                .filter(|&end| end > now);
            target_to_minutes(target_ts, now, MAX_SESSION_MINUTES, min_after, "30 days")
        }
    }
}

/// Parse `break` arguments: `<block> <min>`.
fn parse_break<'a>(rest: &[&'a str]) -> Result<(&'a str, u32), String> {
    let [key, mins] = rest else {
        return Err("usage: deepworkctl break <block> <min>".into());
    };
    let m: u32 = mins
        .parse()
        .map_err(|_| "minutes must be a positive number".to_string())?;
    if m == 0 {
        return Err("minutes must be a positive number".into());
    }
    Ok((key, m))
}

/// Parse `pause-schedule` arguments: `<block> <duration|datetime>`.
fn parse_pause_schedule<'a>(rest: &[&'a str], now: f64) -> Result<(&'a str, f64, String), String> {
    let (key, spec) = match rest {
        [key, spec] => (*key, (*spec).to_string()),
        [key, date, time] => (*key, format!("{date} {time}")),
        _ => {
            return Err("usage: deepworkctl pause-schedule <block> <duration|datetime>".into());
        }
    };
    let until = parse_schedule_pause_until(&spec, now)?;
    Ok((key, until, spec))
}

fn confirm_strict_start(
    block: &BlockStatus,
    minutes: u32,
    t: f64,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> std::io::Result<bool> {
    let end = (t + minutes as f64 * 60.0).max(block.window_end.unwrap_or(0.0));
    let _ = writeln!(
        writer,
        "Starting {} block “{}” for {} (unlocks at {}).",
        block.config.lock.label(),
        block.config.name,
        format_duration(minutes as f64 * 60.0),
        format_time(end),
    );
    let _ = writeln!(writer, "Lock rule: {}.", block.config.lock.description());
    if !block.active {
        let _ = writeln!(
            writer,
            "You will have a 60-second undo grace window to stop it before the lock arms."
        );
    }
    write!(writer, "Confirm start? [y/N]: ")?;
    writer.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

fn find<'a>(blocks: &'a [BlockStatus], key: &str) -> Result<&'a BlockStatus, String> {
    if let Some(b) = blocks.iter().find(|b| b.id == key) {
        return Ok(b);
    }
    let matches: Vec<&BlockStatus> = blocks
        .iter()
        .filter(|b| b.config.name.eq_ignore_ascii_case(key))
        .collect();
    match matches.as_slice() {
        [] => Err(format!("no such block “{key}”")),
        [one] => Ok(one),
        many => {
            let ids = many
                .iter()
                .map(|b| b.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "multiple blocks match “{key}” (IDs: {ids}); specify a block ID instead"
            ))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageOutput {
    Stdout,
    Stderr,
}

fn usage_exit(args: &[&str]) -> (i32, UsageOutput) {
    match args {
        ["--help"] | ["-h"] | ["help"] => (0, UsageOutput::Stdout),
        _ => (2, UsageOutput::Stderr),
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

fn format_status_line(b: &BlockStatus, now: f64) -> String {
    let mut state = if b.on_break {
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
    } else {
        "off".to_string()
    };
    if b.active && b.schedule_paused_until > now {
        state.push_str(&format!(
            " (schedule paused until {})",
            format_time(b.schedule_paused_until)
        ));
    }
    if b.undo_grace_until > now {
        state.push_str(&format!(
            " (undo grace: {}s)",
            (b.undo_grace_until - now).ceil() as u64
        ));
    } else if b.cooldown_claim_until > now {
        state.push_str(&format!(
            " (cooldown ready: {} to confirm)",
            format_duration(b.cooldown_claim_until - now)
        ));
    } else if b.cooldown_unlock_at > now {
        state.push_str(&format!(
            " (cooldown: {} left)",
            format_duration(b.cooldown_unlock_at - now)
        ));
    }
    if b.config.allowance_minutes > 0 && !b.paused {
        if b.break_cooldown_until > now {
            state.push_str(&format!(
                " (break cooldown: {} left)",
                format_duration(b.break_cooldown_until - now)
            ));
        } else if b.allowance_left >= 60.0 {
            state.push_str(&format!(
                " (break: {} left)",
                format_duration(b.allowance_left)
            ));
        } else {
            state.push_str(" (break: none left)");
        }
    }
    let sites = match b.config.allowed_websites() {
        Some([]) => "all sites".to_string(),
        Some(allowed) => format!("all sites but {}", allowed.len()),
        None => format!("{} sites", b.config.effective_websites().len()),
    };
    let apps = match b.config.allowed_apps() {
        Some([]) => "all apps".to_string(),
        Some(allowed) => format!("all apps but {}", allowed.len()),
        None => format!("{} apps", b.config.effective_apps().len()),
    };
    let lock = if b.locked {
        let kind = b
            .lock_reason
            .filter(|&k| k != LockKind::None)
            .unwrap_or(b.config.lock);
        match lock_kind_label(kind) {
            Some(label) => format!("   (lock: {label})"),
            None => "   (locked)".to_string(),
        }
    } else {
        String::new()
    };
    format!(
        "{} {:<24} {:<26} {sites}, {apps}{}{lock}   [{}]",
        if b.locked { "🔒" } else { "  " },
        b.config.name,
        state,
        if b.config.lists.is_empty() {
            String::new()
        } else {
            format!(" (lists: {})", b.config.lists.join(", "))
        },
        b.id
    )
}

fn format_start_message(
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

fn format_break_message(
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

fn format_end_break_message(before: &BlockStatus, after: Option<&BlockStatus>) -> String {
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
enum UnlockPrompt {
    Masked(String),
    Visible(String),
}

fn unlock_prompt(block: &BlockStatus, scope: UnlockScope, challenge: &str) -> UnlockPrompt {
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

fn format_unlock_success(name: &str, scope: UnlockScope) -> String {
    format!(
        "Unlocked {} for “{name}” for {}",
        scope.target_phrase(),
        scope.grace_label(),
    )
}

fn format_cooldown_command(key: &str, scope: UnlockScope) -> String {
    format!("deepworkctl unlock {key} {}", scope.cli_arg())
}

fn format_cooldown_pending(b: &BlockStatus, key: &str, scope: UnlockScope, now: f64) -> String {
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

fn format_cooldown_requested(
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

const PASTE_REJECTED_MSG: &str =
    "pasting is disabled; type the challenge manually one character at a time";
const PASTE_BURST_CHARS: usize = 4;
const PASTE_MAX_INTERVAL: Duration = Duration::from_millis(12);

/// Detects multi-character paste chunks and rapid pasted bursts during
/// interactive random-text entry.
#[derive(Default)]
struct PasteDetector {
    last_char_at: Option<Instant>,
    rapid_streak: usize,
}

impl PasteDetector {
    fn check_chunk(&mut self, chunk: &[u8], at: Instant) -> Result<(), &'static str> {
        if chunk.is_empty() {
            return Ok(());
        }
        // Bracketed paste start sequence (`ESC [ 2 0 0 ~`).
        if chunk.windows(6).any(|w| w == b"\x1b[200~") {
            return Err(PASTE_REJECTED_MSG);
        }
        // Ignore other terminal escape sequences (e.g. arrow keys).
        if chunk.starts_with(b"\x1b") {
            self.last_char_at = None;
            self.rapid_streak = 0;
            return Ok(());
        }
        let char_count = match std::str::from_utf8(chunk) {
            Ok(s) => s.chars().count(),
            Err(_) => chunk.len(),
        };
        // Normal interactive typing delivers one character per read; multiple
        // characters in a single read indicate a paste.
        if char_count > 1 {
            return Err(PASTE_REJECTED_MSG);
        }
        if let Ok(s) = std::str::from_utf8(chunk)
            && let Some(ch) = s.chars().next()
        {
            if ch.is_control() {
                self.last_char_at = None;
                self.rapid_streak = 0;
            } else {
                if let Some(prev) = self.last_char_at
                    && at.saturating_duration_since(prev) < PASTE_MAX_INTERVAL
                {
                    self.rapid_streak += 1;
                    if self.rapid_streak >= PASTE_BURST_CHARS {
                        return Err(PASTE_REJECTED_MSG);
                    }
                } else {
                    self.rapid_streak = 1;
                }
                self.last_char_at = Some(at);
            }
        }
        Ok(())
    }
}

/// Process one raw terminal read chunk for random-text entry.
/// Returns `Ok(true)` when Enter completes the line, `Ok(false)` to keep reading.
fn process_random_chunk(
    chunk: &[u8],
    at: Instant,
    detector: &mut PasteDetector,
    answer: &mut String,
    out: &mut impl Write,
) -> Result<bool, String> {
    detector.check_chunk(chunk, at).map_err(str::to_string)?;
    if chunk.is_empty() || chunk.starts_with(b"\x1b") {
        return Ok(false);
    }
    match chunk {
        [b'\r'] | [b'\n'] => {
            let _ = out.write_all(b"\r\n");
            let _ = out.flush();
            return Ok(true);
        }
        [0x03] | [0x04] => {
            let _ = out.write_all(b"\r\n");
            let _ = out.flush();
            return Err("cancelled".into());
        }
        [0x7f] | [0x08] => {
            if answer.pop().is_some() {
                let _ = out.write_all(b"\x08 \x08");
                let _ = out.flush();
            }
            return Ok(false);
        }
        _ => {}
    }
    if let Ok(s) = std::str::from_utf8(chunk) {
        for ch in s.chars() {
            if !ch.is_control() {
                answer.push(ch);
                let _ = write!(out, "{ch}");
                let _ = out.flush();
            }
        }
    }
    Ok(false)
}

#[cfg(unix)]
struct TermiosGuard {
    fd: libc::c_int,
    orig: libc::termios,
}

#[cfg(unix)]
impl TermiosGuard {
    fn new(fd: libc::c_int, modify: impl FnOnce(&mut libc::termios)) -> io::Result<Self> {
        let mut orig = std::mem::MaybeUninit::<libc::termios>::uninit();
        if unsafe { libc::tcgetattr(fd, orig.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let orig = unsafe { orig.assume_init() };
        let mut next = orig;
        modify(&mut next);
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &next) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, orig })
    }
}

#[cfg(unix)]
impl Drop for TermiosGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
        }
    }
}

#[cfg(unix)]
fn read_password_tty() -> Result<String, String> {
    let _guard = TermiosGuard::new(libc::STDIN_FILENO, |t| {
        t.c_lflag &= !libc::ECHO;
    })
    .map_err(|e| format!("failed to disable terminal echo: {e}"))?;
    let mut answer = String::new();
    let res = io::stdin().read_line(&mut answer);
    drop(_guard);
    eprintln!();
    res.map_err(|e| e.to_string())?;
    Ok(answer.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(unix)]
fn read_random_tty() -> Result<String, String> {
    let _guard = TermiosGuard::new(libc::STDIN_FILENO, |t| {
        t.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        t.c_cc[libc::VMIN] = 1;
        t.c_cc[libc::VTIME] = 0;
    })
    .map_err(|e| format!("failed to configure terminal input: {e}"))?;
    let mut detector = PasteDetector::default();
    let mut answer = String::new();
    let mut out = io::stdout();
    let mut buf = [0u8; 64];
    loop {
        let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.to_string());
        }
        if n == 0 {
            return Err("unexpected end of input".into());
        }
        let done = process_random_chunk(
            &buf[..n as usize],
            Instant::now(),
            &mut detector,
            &mut answer,
            &mut out,
        )?;
        if done {
            return Ok(answer);
        }
    }
}

#[cfg(windows)]
struct ConsoleModeGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
    orig: u32,
}

#[cfg(windows)]
impl ConsoleModeGuard {
    fn new(modify: impl FnOnce(&mut u32)) -> io::Result<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
        };
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut orig = 0u32;
        if unsafe { GetConsoleMode(handle, &mut orig) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut next = orig;
        modify(&mut next);
        if unsafe { SetConsoleMode(handle, next) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { handle, orig })
    }
}

#[cfg(windows)]
impl Drop for ConsoleModeGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleMode(self.handle, self.orig);
        }
    }
}

#[cfg(windows)]
fn read_password_tty() -> Result<String, String> {
    use windows_sys::Win32::System::Console::ENABLE_ECHO_INPUT;
    let _guard = ConsoleModeGuard::new(|m| *m &= !ENABLE_ECHO_INPUT)
        .map_err(|e| format!("failed to disable terminal echo: {e}"))?;
    let mut answer = String::new();
    let res = io::stdin().read_line(&mut answer);
    drop(_guard);
    eprintln!();
    res.map_err(|e| e.to_string())?;
    Ok(answer.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(windows)]
fn read_random_tty() -> Result<String, String> {
    use io::Read;
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
    };
    let _guard = ConsoleModeGuard::new(|m| {
        *m &= !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT)
    })
    .map_err(|e| format!("failed to configure console input: {e}"))?;
    let mut detector = PasteDetector::default();
    let mut answer = String::new();
    let mut out = io::stdout();
    let mut stdin = io::stdin();
    let mut buf = [0u8; 64];
    loop {
        let n = stdin.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("unexpected end of input".into());
        }
        let done = process_random_chunk(
            &buf[..n],
            Instant::now(),
            &mut detector,
            &mut answer,
            &mut out,
        )?;
        if done {
            return Ok(answer);
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn read_password_tty() -> Result<String, String> {
    Err("interactive terminal password entry is not supported on this platform".into())
}

#[cfg(not(any(unix, windows)))]
fn read_random_tty() -> Result<String, String> {
    Err("interactive terminal unlock is not supported on this platform".into())
}

fn locked_exit_code(
    status: deepwork_core::client::Result<deepwork_core::protocol::Status>,
    now: f64,
) -> i32 {
    match status {
        Ok(s) => {
            let locked = s.frozen_until > now || s.blocks.iter().any(|b| b.locked);
            if locked { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("deepworkctl: {e}");
            2
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CliExit {
    code: i32,
    message: Option<String>,
}

impl CliExit {
    fn fail(e: impl std::fmt::Display) -> Self {
        Self {
            code: 1,
            message: Some(format!("deepworkctl: {e}")),
        }
    }

    fn raw(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: Some(message.into()),
        }
    }

    fn silent(code: i32) -> Self {
        Self {
            code,
            message: None,
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let client = Client::default();
    if let Err(exit) = run(&client, &argv) {
        if let Some(msg) = exit.message {
            eprintln!("{msg}");
        }
        std::process::exit(exit.code);
    }
}

fn run(client: &Client, argv: &[&str]) -> Result<(), CliExit> {
    match argv {
        ["status"] | [] => cmd_status(client),
        ["status", "--dismiss-recovery"] => {
            cmd_dismiss_recovery(client)?;
            cmd_status(client)
        }
        ["dismiss-recovery"] => cmd_dismiss_recovery(client),
        ["start", rest @ ..] => cmd_start(client, rest),
        ["stop", key] => cmd_stop(client, key),
        ["break", rest @ ..] => cmd_break(client, rest),
        ["end-break", key] => cmd_end_break(client, key),
        ["pause-schedule", rest @ ..] => cmd_pause_schedule(client, rest),
        ["skip-next", key] => cmd_skip_next(client, key),
        ["resume-schedule", key] => cmd_resume_schedule(client, key),
        ["unlock", key] | ["unlock", key, "session"] => {
            cmd_unlock(client, key, UnlockScope::Session)
        }
        ["unlock", key, "settings"] => cmd_unlock(client, key, UnlockScope::Settings),
        ["cancel-unlock", key] => cmd_cancel_unlock(client, key),
        ["lists"] => cmd_lists(),
        ["add", name, rest @ ..] => cmd_add(client, name, rest),
        ["clone", rest @ ..] => cmd_clone(client, rest),
        ["delete", key] => cmd_delete(client, key),
        ["freeze", rest @ ..] => cmd_freeze(client, rest),
        ["export", rest @ ..] => cmd_export(client, rest),
        ["import", rest @ ..] => cmd_import(client, rest),
        ["--version"] | ["version"] => {
            println!("deepworkctl {}", deepwork_core::VERSION);
            Ok(())
        }
        ["locked"] => cmd_locked(client),
        _ => cmd_usage(argv),
    }
}

fn format_state_recovery_warning(recovery: &StateRecoveryStatus) -> String {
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

fn write_status(s: &Status, t: f64, out: &mut impl Write) -> io::Result<()> {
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

fn cmd_status(client: &Client) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let t = now();
    let mut stdout = io::stdout().lock();
    write_status(&s, t, &mut stdout).map_err(CliExit::fail)
}

fn cmd_dismiss_recovery(client: &Client) -> Result<(), CliExit> {
    client.dismiss_state_recovery().map_err(CliExit::fail)?;
    println!("Dismissed state recovery warning.");
    Ok(())
}

fn cmd_start(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let (key, target, yes) = parse_start(rest).map_err(CliExit::fail)?;
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    let now_ts = now();
    let m = resolve_start_minutes(&target, b, now_ts, &current_zone()).map_err(CliExit::fail)?;
    if b.config.lock.is_strict() && !yes {
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        let mut stdout = std::io::stdout();
        let confirmed =
            confirm_strict_start(b, m, now_ts, &mut reader, &mut stdout).map_err(CliExit::fail)?;
        if !confirmed {
            return Err(CliExit::raw(1, "Cancelled."));
        }
    }
    client.start_block(&b.id, m).map_err(CliExit::fail)?;
    let after_status = client.status().map_err(CliExit::fail)?;
    let after = after_status.blocks.iter().find(|x| x.id == b.id);
    let t = if after_status.now > 0.0 {
        after_status.now
    } else {
        now()
    };
    println!("{}", format_start_message(b, after, m, t));
    Ok(())
}

fn cmd_stop(client: &Client, key: &str) -> Result<(), CliExit> {
    run_cooldown_action(client, key, "stop", "Stopped", |id| client.stop_block(id))
}

fn cmd_break(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let (key, m) = parse_break(rest).map_err(CliExit::fail)?;
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    match client.take_break(&b.id, m) {
        Ok(()) => {}
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            report_cooldown(client, &b.id, &format!("{key} {m}"), "break", &message);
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

fn cmd_end_break(client: &Client, key: &str) -> Result<(), CliExit> {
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

fn cmd_pause_schedule(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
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
                &format!("{key} {spec}"),
                "pause-schedule",
                &message,
            );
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

fn cmd_skip_next(client: &Client, key: &str) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    match client.skip_next_schedule(&b.id) {
        Ok(()) => {}
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            report_cooldown(client, &b.id, key, "skip-next", &message);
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
        if let Some(next) = a.next_sched_start {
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

fn cmd_resume_schedule(client: &Client, key: &str) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    client.resume_schedule(&b.id).map_err(CliExit::fail)?;
    println!("Resumed schedule for “{}”", b.config.name);
    Ok(())
}

fn cmd_unlock(client: &Client, key: &str, scope: UnlockScope) -> Result<(), CliExit> {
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
    if b.cooldown_claim_until > t {
        client.unlock(&b.id, "", scope).map_err(CliExit::fail)?;
        println!("{}", format_unlock_success(&b.config.name, scope));
    } else if b.cooldown_unlock_at > t {
        println!("{}", format_cooldown_pending(b, key, scope, t));
    } else {
        let unlock_at = client
            .request_cooldown_unlock(&b.id)
            .map_err(CliExit::fail)?;
        println!("{}", format_cooldown_requested(b, key, scope, unlock_at));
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

fn cmd_cancel_unlock(client: &Client, key: &str) -> Result<(), CliExit> {
    let s = client.status().map_err(CliExit::fail)?;
    let b = find(&s.blocks, key).map_err(CliExit::fail)?;
    client
        .cancel_cooldown_unlock(&b.id)
        .map_err(CliExit::fail)?;
    println!("Cancelled pending cooldown unlock for “{}”", b.config.name);
    Ok(())
}

fn cmd_lists() -> Result<(), CliExit> {
    for l in lists::LISTS {
        println!(
            "list:{:<12} {:<26} {} sites, {} apps",
            l.id,
            l.name,
            l.websites.len(),
            l.apps.len()
        );
    }
    Ok(())
}

fn cmd_add(client: &Client, name: &str, rest: &[&str]) -> Result<(), CliExit> {
    let cfg = parse_add(name, rest).map_err(CliExit::fail)?;
    #[cfg(target_os = "linux")]
    if cfg.app_mode == AppMode::Allow {
        for app in &cfg.apps {
            if let Err(e) = deepwork_core::model::verify_linux_allow_rule(app) {
                return Err(CliExit::fail(format!("only:{app}: {e}")));
            }
        }
    }
    let id = client.create_block(cfg, None).map_err(CliExit::fail)?;
    // Refer to it by name when that is unambiguous and easy to type.
    let same = client
        .status()
        .map_err(CliExit::fail)?
        .blocks
        .iter()
        .filter(|b| b.config.name.eq_ignore_ascii_case(name))
        .count();
    let key = if same == 1 && !name.contains(char::is_whitespace) {
        name.to_string()
    } else {
        id.clone()
    };
    println!("Created “{name}” [{id}]. Start it with: deepworkctl start {key} <minutes>");
    Ok(())
}

fn cmd_clone(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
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
    let same = after
        .blocks
        .iter()
        .filter(|b| b.config.name.eq_ignore_ascii_case(created_name))
        .count();
    let start_key = if same == 1 && !created_name.contains(char::is_whitespace) {
        created_name.to_string()
    } else {
        id.clone()
    };
    println!(
        "Cloned “{source_name}” as “{created_name}” [{id}]. Start it with: deepworkctl start {start_key} <minutes>"
    );
    Ok(())
}

fn cmd_delete(client: &Client, key: &str) -> Result<(), CliExit> {
    run_cooldown_action(client, key, "delete", "Deleted", |id| {
        client.delete_block(id)
    })
}

fn cmd_freeze(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    match parse_freeze_cmd(rest).map_err(CliExit::fail)? {
        FreezeCmd::Now { target, yes } => {
            let now_ts = now();
            let minutes =
                resolve_freeze_minutes(&target, now_ts, &current_zone()).map_err(CliExit::fail)?;
            let confirmed = confirm_freeze(
                minutes,
                yes,
                std::io::stdin().is_terminal(),
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
            )
            .map_err(CliExit::fail)?;
            if !confirmed {
                println!("Cancelled.");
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
        FreezeCmd::Show => {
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
        FreezeCmd::Enable => {
            let s = client.status().map_err(CliExit::fail)?;
            let mut settings = s.settings;
            settings.freeze_schedule_enabled = true;
            let empty = settings.freeze_schedule.is_empty();
            client.set_settings(settings).map_err(CliExit::fail)?;
            if empty {
                println!(
                    "Freeze schedule enabled (no times configured yet — use `deepworkctl freeze set <days>:<HH:MM>-<HH:MM>`)."
                );
            } else {
                println!("Freeze schedule enabled.");
            }
            Ok(())
        }
        FreezeCmd::Disable => {
            let s = client.status().map_err(CliExit::fail)?;
            let mut settings = s.settings;
            settings.freeze_schedule_enabled = false;
            client.set_settings(settings).map_err(CliExit::fail)?;
            println!("Freeze schedule disabled.");
            Ok(())
        }
        FreezeCmd::Set { ranges, enable } => {
            let s = client.status().map_err(CliExit::fail)?;
            let mut settings = s.settings;
            settings.freeze_schedule = ranges.clone();
            if enable {
                settings.freeze_schedule_enabled = true;
            }
            let enabled = settings.freeze_schedule_enabled;
            client.set_settings(settings).map_err(CliExit::fail)?;
            println!(
                "Freeze schedule updated ({}; {}).",
                describe_schedule(&ranges),
                if enabled { "enabled" } else { "disabled" }
            );
            Ok(())
        }
        FreezeCmd::Clear => {
            let s = client.status().map_err(CliExit::fail)?;
            let mut settings = s.settings;
            settings.freeze_schedule.clear();
            settings.freeze_schedule_enabled = false;
            client.set_settings(settings).map_err(CliExit::fail)?;
            println!("Freeze schedule cleared and disabled.");
            Ok(())
        }
        FreezeCmd::Skip => {
            let until = client.skip_next_freeze().map_err(CliExit::fail)?;
            println!(
                "Skipped the next scheduled freeze (until {}).",
                format_time(until)
            );
            Ok(())
        }
    }
}

fn cmd_export(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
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

fn cmd_import(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    let parsed = parse_import_args(rest).map_err(CliExit::fail)?;
    let loaded = if parsed.input == "-" {
        read_bounded_bundle(std::io::stdin().lock())
    } else {
        let file = std::fs::File::open(&parsed.input)
            .map_err(|e| CliExit::fail(format!("cannot open {}: {e}", parsed.input)))?;
        read_bounded_bundle(file)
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

fn cmd_locked(client: &Client) -> Result<(), CliExit> {
    match locked_exit_code(client.status(), now()) {
        0 => Ok(()),
        code => Err(CliExit::silent(code)),
    }
}

fn cmd_usage(argv: &[&str]) -> Result<(), CliExit> {
    let (code, output) = usage_exit(argv);
    match output {
        UsageOutput::Stdout => println!("{USAGE}"),
        UsageOutput::Stderr => eprintln!("{USAGE}"),
    }
    if code == 0 {
        Ok(())
    } else {
        Err(CliExit::silent(code))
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
        report_cooldown(client, &b.id, key, cmd, message);
    })
}

fn handle_cooldown_result(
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

fn report_cooldown(client: &Client, id: &str, key: &str, cmd: &str, message: &str) {
    eprintln!("deepworkctl: {message}");
    if let Ok(s) = client.status()
        && let Some(b) = s.blocks.iter().find(|b| b.id == id)
        && b.exit_cooldown_until > 0.0
    {
        let remaining = (b.exit_cooldown_until - now()).max(0.0);
        eprintln!(
            "Exit ready at {} ({} remaining). Run `deepworkctl {cmd} {key}` again then to confirm.",
            format_time(b.exit_cooldown_until),
            format_duration(remaining)
        );
    }
}

#[cfg(test)]
mod tests;

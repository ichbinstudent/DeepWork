//! Argument parsing, schedule parsing, bundle loading, and confirmation prompts.

use std::io::{BufRead, Read, Write};

use deepwork_core::lists;
use deepwork_core::model::{
    AppMode, BlockConfig, LockKind, MAX_COOLDOWN_MINUTES, MAX_FREEZE_MINUTES, MAX_SESSION_MINUTES,
    MIN_COOLDOWN_MINUTES, TimeZone, is_custom_list_id, normalize_app_rule, normalize_website_rule,
    parse_schedule_pause_until, validate_freeze_schedule,
};
use deepwork_core::protocol::{BlockStatus, ExportBundle, ImportMode, MAX_IPC_FRAME};
use deepwork_core::until::{parse_until_spec_in, target_to_minutes};
use deepwork_core::{format_duration, format_time, now};

/// Parse arguments for `clone <block> [new-name]`.
pub(crate) fn parse_clone<'a>(rest: &[&'a str]) -> Result<(&'a str, Option<&'a str>), String> {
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
pub(crate) fn build_clone_config(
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
pub(crate) fn parse_add(name: &str, rest: &[&str]) -> Result<BlockConfig, String> {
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
                    format!(
                        "--cooldown requires minutes ({MIN_COOLDOWN_MINUTES}–{MAX_COOLDOWN_MINUTES})"
                    )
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
            if lists::get(id).is_none() && !is_custom_list_id(id) {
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
pub(crate) struct ExportArgs {
    pub(crate) include_stats: bool,
    pub(crate) output: Option<String>,
}

pub(crate) fn parse_export_args(args: &[&str]) -> Result<ExportArgs, String> {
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
pub(crate) struct ImportArgs {
    pub(crate) mode: ImportMode,
    pub(crate) include_stats: bool,
    pub(crate) input: String,
}

pub(crate) fn parse_import_args(args: &[&str]) -> Result<ImportArgs, String> {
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
pub(crate) struct CompetitorSummary {
    pub(crate) format: lists::CompetitorFormat,
    pub(crate) imported_domains: usize,
    pub(crate) imported_exceptions: usize,
    pub(crate) skipped_rules: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LoadedImport {
    pub(crate) bundle: ExportBundle,
    pub(crate) competitor: Option<CompetitorSummary>,
}

impl std::ops::Deref for LoadedImport {
    type Target = ExportBundle;

    fn deref(&self) -> &Self::Target {
        &self.bundle
    }
}

pub(crate) fn read_bounded_bundle(mut reader: impl Read) -> Result<LoadedImport, String> {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DurationArg {
    Minutes(u32),
    Until(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FreezeCmd {
    Now {
        target: DurationArg,
        yes: bool,
    },
    Show,
    Enable,
    Disable {
        yes: bool,
    },
    Set {
        ranges: Vec<[u32; 2]>,
        enable: bool,
        yes: bool,
    },
    Clear {
        yes: bool,
    },
    Skip {
        yes: bool,
    },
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
pub(crate) fn parse_freeze_schedule_spec(spec: &str) -> Result<Vec<[u32; 2]>, String> {
    let (days_part, times_part) = spec
        .split_once(':')
        .or_else(|| spec.split_once('@'))
        .ok_or_else(|| {
            format!(
                "invalid schedule “{spec}” (expected <days>:<HH:MM>-<HH:MM>, e.g. mon-fri:23:00-07:00)"
            )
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
pub(crate) fn parse_freeze(args: &[&str]) -> Result<(DurationArg, bool), String> {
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
pub(crate) fn resolve_freeze_minutes(
    target: &DurationArg,
    now: f64,
    zone: &TimeZone,
) -> Result<u32, String> {
    match target {
        DurationArg::Minutes(m) => Ok(*m),
        DurationArg::Until(spec) => {
            let (_, target_ts) = parse_until_spec_in(spec, now, zone)?;
            target_to_minutes(target_ts, now, MAX_FREEZE_MINUTES, None, "12 hours")
        }
    }
}

/// Parse optional `--yes` / `-y` flag for a zero-argument freeze subcommand.
fn parse_yes_only(subcmd: &str, rest: &[&str]) -> Result<bool, String> {
    let mut yes = false;
    for &a in rest {
        if a == "--yes" || a == "-y" {
            yes = true;
        } else {
            return Err(format!("usage: deepworkctl freeze {subcmd} [--yes]"));
        }
    }
    Ok(yes)
}

/// Parse arguments for `deepworkctl freeze ...`.
pub(crate) fn parse_freeze_cmd(args: &[&str]) -> Result<FreezeCmd, String> {
    match args {
        ["show"] => Ok(FreezeCmd::Show),
        ["enable"] => Ok(FreezeCmd::Enable),
        ["disable", rest @ ..] => Ok(FreezeCmd::Disable {
            yes: parse_yes_only("disable", rest)?,
        }),
        ["clear", rest @ ..] => Ok(FreezeCmd::Clear {
            yes: parse_yes_only("clear", rest)?,
        }),
        ["skip", rest @ ..] => Ok(FreezeCmd::Skip {
            yes: parse_yes_only("skip", rest)?,
        }),
        ["set", rest @ ..] => {
            let mut enable = false;
            let mut yes = false;
            let mut ranges = Vec::new();
            let mut spec_count = 0usize;
            for &a in rest {
                if a == "--enable" {
                    enable = true;
                } else if a == "--yes" || a == "-y" {
                    yes = true;
                } else if a.starts_with('-') {
                    return Err(format!("unknown flag “{a}” (expected --enable or --yes)"));
                } else {
                    ranges.extend(parse_freeze_schedule_spec(a)?);
                    spec_count += 1;
                }
            }
            if spec_count == 0 {
                return Err(
                    "usage: deepworkctl freeze set [--enable] [--yes] <days>:<HH:MM>-<HH:MM>..."
                        .into(),
                );
            }
            let validated = validate_freeze_schedule(&ranges).map_err(|e| e.0)?;
            Ok(FreezeCmd::Set {
                ranges: validated,
                enable,
                yes,
            })
        }
        ["show" | "enable", ..] => Err(format!("usage: deepworkctl freeze {}", args[0])),
        _ => {
            let (target, yes) = parse_freeze(args)?;
            Ok(FreezeCmd::Now { target, yes })
        }
    }
}

/// Prompt for confirmation before skipping or weakening a freeze schedule,
/// unless `--yes` was passed.
pub(crate) fn confirm_freeze_schedule_action(
    prompt: &str,
    action: &str,
    yes: bool,
    is_tty: bool,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> Result<bool, String> {
    if yes {
        return Ok(true);
    }
    if !is_tty {
        return Err(format!(
            "refusing to {action} without a terminal; pass --yes to confirm"
        ));
    }
    write!(writer, "{prompt} [y/N] ").map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    reader.read_line(&mut answer).map_err(|e| e.to_string())?;
    let trimmed = answer.trim();
    Ok(trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes"))
}

/// Prompt for confirmation before starting a freeze, unless `--yes` was passed.
pub(crate) fn confirm_freeze(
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

/// Parsed arguments for `deepworkctl start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StartArgs<'a> {
    pub(crate) key: &'a str,
    pub(crate) at: Option<String>,
    pub(crate) target: DurationArg,
    pub(crate) yes: bool,
}

/// Parse `start` arguments: `<block> [--at <spec>] (<min> | --until <spec>) [--yes]`.
pub(crate) fn parse_start<'a>(rest: &[&'a str]) -> Result<StartArgs<'a>, String> {
    const USAGE_MSG: &str = "usage: deepworkctl start <block> [--at <HH:MM|YYYY-MM-DDTHH:MM>] (<min> | --until <HH:MM|YYYY-MM-DDTHH:MM>) [--yes]";
    let mut yes = false;
    let mut at: Option<String> = None;
    let mut until: Option<String> = None;
    let mut positional = Vec::new();
    let mut iter = rest.iter().copied();
    while let Some(arg) = iter.next() {
        if arg == "--yes" || arg == "-y" {
            yes = true;
        } else if arg == "--at" {
            if at.is_some() {
                return Err(USAGE_MSG.into());
            }
            let val = iter
                .next()
                .ok_or_else(|| "--at requires a time (HH:MM or YYYY-MM-DDTHH:MM)".to_string())?;
            at = Some(val.to_string());
        } else if let Some(val) = arg.strip_prefix("--at=") {
            if at.is_some() {
                return Err(USAGE_MSG.into());
            }
            if val.is_empty() {
                return Err("--at requires a time (HH:MM or YYYY-MM-DDTHH:MM)".into());
            }
            at = Some(val.to_string());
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
            return Err(format!(
                "unknown flag “{arg}” (expected --yes, --at, or --until)"
            ));
        } else {
            positional.push(arg);
        }
    }
    let (key, target) = if let Some(spec) = until {
        match positional.as_slice() {
            [key] => (*key, DurationArg::Until(spec)),
            [_, _] => return Err("specify either minutes or --until, not both".into()),
            _ => return Err(USAGE_MSG.into()),
        }
    } else {
        let [key, mins] = positional.as_slice() else {
            return Err(USAGE_MSG.into());
        };
        let m: u32 = mins
            .parse()
            .map_err(|_| "minutes must be a number".to_string())?;
        (*key, DurationArg::Minutes(m))
    };
    Ok(StartArgs {
        key,
        at,
        target,
        yes,
    })
}

/// Resolve a scheduled one-off start (`--at`) and duration or end time (`--until`)
/// into `(start_ts, end_ts)`.
pub(crate) fn resolve_scheduled_window(
    at_spec: &str,
    target: &DurationArg,
    now: f64,
    zone: &TimeZone,
) -> Result<(f64, f64), String> {
    let (_, start_ts) = parse_until_spec_in(at_spec, now, zone)?;
    if !start_ts.is_finite() || start_ts <= now {
        return Err("Choose a start time in the future".into());
    }
    let end_ts = match target {
        DurationArg::Minutes(m) => {
            if *m == 0 || *m > MAX_SESSION_MINUTES {
                return Err("Pick a duration between 1 minute and 30 days".into());
            }
            start_ts + *m as f64 * 60.0
        }
        DurationArg::Until(spec) => {
            let (_, end_ts) = parse_until_spec_in(spec, start_ts, zone)?;
            target_to_minutes(end_ts, start_ts, MAX_SESSION_MINUTES, None, "30 days")?;
            end_ts
        }
    };
    Ok((start_ts, end_ts))
}

/// Parse `cancel-scheduled` arguments: `<block> [--at <HH:MM|YYYY-MM-DDTHH:MM>]`.
pub(crate) fn parse_cancel_scheduled<'a>(
    rest: &[&'a str],
) -> Result<(&'a str, Option<String>), String> {
    const USAGE_MSG: &str =
        "usage: deepworkctl cancel-scheduled <block> [--at <HH:MM|YYYY-MM-DDTHH:MM>]";
    let mut at: Option<String> = None;
    let mut positional = Vec::new();
    let mut iter = rest.iter().copied();
    while let Some(arg) = iter.next() {
        if arg == "--at" {
            if at.is_some() {
                return Err(USAGE_MSG.into());
            }
            let val = iter
                .next()
                .ok_or_else(|| "--at requires a time (HH:MM or YYYY-MM-DDTHH:MM)".to_string())?;
            at = Some(val.to_string());
        } else if let Some(val) = arg.strip_prefix("--at=") {
            if at.is_some() {
                return Err(USAGE_MSG.into());
            }
            if val.is_empty() {
                return Err("--at requires a time (HH:MM or YYYY-MM-DDTHH:MM)".into());
            }
            at = Some(val.to_string());
        } else if arg.starts_with('-') {
            return Err(format!("unknown flag “{arg}” (expected --at)"));
        } else {
            positional.push(arg);
        }
    }
    let [key] = positional.as_slice() else {
        return Err(USAGE_MSG.into());
    };
    Ok((*key, at))
}

/// Resolve a block start target argument into minutes from `now`, guarding active block extensions.
pub(crate) fn resolve_start_minutes(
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
pub(crate) fn parse_break<'a>(rest: &[&'a str]) -> Result<(&'a str, u32), String> {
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
pub(crate) fn parse_pause_schedule<'a>(
    rest: &[&'a str],
    now: f64,
) -> Result<(&'a str, f64, String), String> {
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

pub(crate) fn confirm_strict_start(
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

pub(crate) fn confirm_strict_schedule(
    block: &BlockStatus,
    start_ts: f64,
    end_ts: f64,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> std::io::Result<bool> {
    let _ = writeln!(
        writer,
        "Scheduling {} block “{}” for {} (from {} to {}).",
        block.config.lock.label(),
        block.config.name,
        format_duration((end_ts - start_ts).max(0.0)),
        format_time(start_ts),
        format_time(end_ts),
    );
    let _ = writeln!(writer, "Lock rule: {}.", block.config.lock.description());
    write!(writer, "Confirm schedule? [y/N]: ")?;
    writer.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

pub(crate) fn find<'a>(blocks: &'a [BlockStatus], key: &str) -> Result<&'a BlockStatus, String> {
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
pub(crate) struct StatusArgs {
    pub(crate) json: bool,
    pub(crate) dismiss_recovery: bool,
}

pub(crate) fn parse_status_args(rest: &[&str]) -> Result<StatusArgs, String> {
    let mut json = false;
    let mut dismiss_recovery = false;
    for &arg in rest {
        match arg {
            "--json" => json = true,
            "--dismiss-recovery" => dismiss_recovery = true,
            other => {
                return Err(format!(
                    "unknown status option “{other}” (usage: deepworkctl status [--json] [--dismiss-recovery])"
                ));
            }
        }
    }
    Ok(StatusArgs {
        json,
        dismiss_recovery,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EventsArgs {
    pub(crate) json: bool,
    pub(crate) since: Option<u64>,
    pub(crate) follow: bool,
}

pub(crate) fn parse_events_args(rest: &[&str]) -> Result<EventsArgs, String> {
    let mut json = false;
    let mut since: Option<u64> = None;
    let mut follow = false;
    let mut iter = rest.iter().copied();
    while let Some(arg) = iter.next() {
        match arg {
            "--json" => json = true,
            "--follow" | "-f" => follow = true,
            "--since" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--since requires a sequence number".to_string())?;
                let seq = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --since sequence “{raw}”"))?;
                since = Some(seq);
            }
            a if a.starts_with("--since=") => {
                let raw = &a["--since=".len()..];
                let seq = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --since sequence “{raw}”"))?;
                since = Some(seq);
            }
            other => {
                return Err(format!(
                    "unknown events option “{other}” (usage: deepworkctl events [--json] [--since <seq>] [--follow])"
                ));
            }
        }
    }
    Ok(EventsArgs {
        json,
        since,
        follow,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UsageOutput {
    Stdout,
    Stderr,
}

pub(crate) fn usage_exit(args: &[&str]) -> (i32, UsageOutput) {
    match args {
        ["--help"] | ["-h"] | ["help"] => (0, UsageOutput::Stdout),
        _ => (2, UsageOutput::Stderr),
    }
}

//! Taking arguments apart.

use deepwork_core::lists;
use deepwork_core::model::{
    AppMode, BlockConfig, LockKind, MAX_COOLDOWN_MINUTES, MAX_SESSION_MINUTES,
    MIN_COOLDOWN_MINUTES, TimeZone, is_custom_list_id, normalize_app_rule, normalize_website_rule,
    split_schedule_ranges,
};
use deepwork_core::until::{parse_until_spec_in, target_to_minutes};

use crate::USAGE;

/// The arguments of a command.
pub(crate) struct Args<'a> {
    command: &'a str,
    flags: Vec<(&'a str, &'a str)>,
    /// All that aren't flags.
    pub(crate) rest: Vec<&'a str>,
}

/// A flag, and what has to follow it.
type Flag = (&'static str, &'static str);

pub(crate) const YES: Flag = ("--yes", "");
pub(crate) const AT: Flag = ("--at", TIME);
pub(crate) const UNTIL: Flag = ("--until", TIME);
const TIME: &str = "a time (HH:MM or YYYY-MM-DDTHH:MM)";

impl<'a> Args<'a> {
    /// Takes apart the arguments of a command with these flags.
    pub(crate) fn new(command: &'a str, args: &[&'a str], flags: &[Flag]) -> Result<Self, String> {
        let mut found = Self {
            command,
            flags: vec![],
            rest: vec![],
        };
        let mut args = args.iter().copied();
        while let Some(arg) = args.next() {
            if arg == "-" || !arg.starts_with('-') {
                found.rest.push(arg);
                continue;
            }
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (arg, None),
            };
            let name = match name {
                "-y" => "--yes",
                "-f" => "--follow",
                name => name,
            };
            let known = flags.iter().find(|(flag, _)| *flag == name);
            let Some((_, needs)) = known.filter(|flag| inline.is_none() || !flag.1.is_empty())
            else {
                let usage = command_usage(command).unwrap_or_default();
                return Err(format!("unknown flag “{arg}”\n{usage}"));
            };
            let value = match *needs {
                "" => "",
                TIME if found.has(name) => return Err(wrong_arguments(command)),
                needs => inline
                    .or_else(|| args.next())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| format!("{name} requires {needs}"))?,
            };
            found.flags.push((name, value));
        }
        Ok(found)
    }

    pub(crate) fn has(&self, flag: &str) -> bool {
        self.value(flag).is_some()
    }

    pub(crate) fn value(&self, flag: &str) -> Option<&'a str> {
        self.values(flag).pop()
    }

    pub(crate) fn values(&self, flag: &str) -> Vec<&'a str> {
        let flags = self.flags.iter().filter(|(name, _)| *name == flag);
        flags.map(|(_, value)| *value).collect()
    }

    /// The arguments that aren't flags, of which there have to be `N`.
    pub(crate) fn exactly<const N: usize>(&self) -> Result<[&'a str; N], String> {
        let rest = self.rest.as_slice().try_into();
        rest.map_err(|_| wrong_arguments(self.command))
    }

    /// How long something takes: minutes, which `rest` has, or `--until` a time.
    pub(crate) fn length(&self, rest: &[&'a str]) -> Result<Length<'a>, String> {
        match (rest, self.value("--until")) {
            ([], Some(until)) => Ok(Length::Until(until)),
            ([_], Some(_)) => Err("specify either minutes or --until, not both".into()),
            ([minutes], None) => match minutes.parse() {
                Ok(minutes) => Ok(Length::Minutes(minutes)),
                Err(_) => Err("minutes must be a number".into()),
            },
            _ => Err(wrong_arguments(self.command)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Length<'a> {
    Minutes(u32),
    Until(&'a str),
}

impl Length<'_> {
    /// The minutes from `now`: at most `max`, and past `after` if it's a time.
    pub(crate) fn minutes(
        self,
        (now, zone): (f64, &TimeZone),
        (max, max_label): (u32, &str),
        after: Option<f64>,
    ) -> Result<u32, String> {
        match self {
            Length::Minutes(minutes) => Ok(minutes),
            Length::Until(time) => {
                let (_, until) = parse_until_spec_in(time, now, zone)?;
                target_to_minutes(until, now, max, after, max_label)
            }
        }
    }

    /// The start and end of a session that starts `at` a time.
    pub(crate) fn window(self, at: &str, now: f64, zone: &TimeZone) -> Result<(f64, f64), String> {
        let (_, start) = parse_until_spec_in(at, now, zone)?;
        if !start.is_finite() || start <= now {
            return Err("Choose a start time in the future".into());
        }
        let end = match self {
            Length::Minutes(1..=MAX_SESSION_MINUTES) => None,
            Length::Minutes(_) => {
                return Err("Pick a duration between 1 minute and 30 days".into());
            }
            Length::Until(time) => Some(parse_until_spec_in(time, start, zone)?.1),
        };
        let minutes = self.minutes((start, zone), (MAX_SESSION_MINUTES, "30 days"), None)?;
        Ok((start, end.unwrap_or(start + minutes as f64 * 60.0)))
    }
}

pub(crate) const LOCKS: [(&str, LockKind); 7] = [
    ("none", LockKind::None),
    ("random", LockKind::Random),
    ("cooldown", LockKind::Cooldown),
    ("strict", LockKind::Strict),
    // These aren't for `add`.
    ("password", LockKind::Password),
    ("restart", LockKind::Restart),
    ("hardcore", LockKind::Hardcore),
];

/// The block that the arguments of `add` describe.
pub(crate) fn new_block(name: &str, args: &[&str]) -> Result<BlockConfig, String> {
    let locks = "none, random, cooldown or strict";
    let args = Args::new(
        "add",
        args,
        &[("--lock", locks), ("--cooldown", "a number of minutes")],
    )?;
    let mut config = BlockConfig {
        name: name.to_string(),
        ..BlockConfig::default()
    };
    if let Some(lock) = args.value("--lock") {
        let known = LOCKS[..4].iter().find(|(name, _)| *name == lock);
        config.lock = known.ok_or_else(|| format!("--lock takes {locks}"))?.1;
    }
    if let Some(minutes) = args.value("--cooldown") {
        let minutes = minutes.parse().ok();
        let allowed = MIN_COOLDOWN_MINUTES..=MAX_COOLDOWN_MINUTES;
        config.cooldown_minutes = minutes.filter(|n| allowed.contains(n)).ok_or_else(|| {
            format!("--cooldown takes {MIN_COOLDOWN_MINUTES} to {MAX_COOLDOWN_MINUTES} minutes")
        })?;
    }
    for arg in args.rest {
        if let Some(id) = arg.strip_prefix("list:").or_else(|| arg.strip_prefix('@')) {
            if lists::get(id).is_none() && !is_custom_list_id(id) {
                return Err(format!("no filter list “{id}” (see: deepworkctl lists)"));
            }
            config.lists.push(id.to_string());
            continue;
        }
        let (app, mode) = match arg.split_once(':') {
            Some(("app", app)) => (app, AppMode::Block),
            Some(("only", app)) => (app, AppMode::Allow),
            _ => {
                config.websites.push(website_rule(arg)?);
                continue;
            }
        };
        if !config.apps.is_empty() && config.app_mode != mode {
            return Err("a block either blocks apps (app:) or allows only some (only:)".into());
        }
        config.app_mode = mode;
        let app = normalize_app_rule(app, mode).map_err(|e| format!("{arg}: {e}"))?;
        config.apps.push(app);
    }
    if config.websites.is_empty() && config.lists.is_empty() && config.apps.is_empty() {
        return Err("name at least one website, list:ID, app:NAME or only:NAME".into());
    }
    Ok(config)
}

pub(crate) fn website_rule(rule: &str) -> Result<String, String> {
    normalize_website_rule(rule).map_err(|e| format!("{rule}: {e}"))
}

fn day(name: &str) -> Result<usize, String> {
    let name = name.trim();
    let known = match name {
        "mon" | "monday" => 0,
        "tue" | "tues" | "tuesday" => 1,
        "wed" | "wednesday" => 2,
        "thu" | "thur" | "thurs" | "thursday" => 3,
        "fri" | "friday" => 4,
        "sat" | "saturday" => 5,
        "sun" | "sunday" => 6,
        _ => {
            return Err(format!(
                "unknown day “{name}” (use mon..sun, weekdays, weekends, or daily)"
            ));
        }
    };
    Ok(known)
}

fn days(names: &str) -> Result<Vec<usize>, String> {
    let names = names.trim().to_ascii_lowercase();
    match names.as_str() {
        "" => return Err("missing day specification (e.g. mon-fri:23:00-07:00)".into()),
        "daily" | "everyday" | "all" => return Ok((0..7).collect()),
        "weekdays" | "weekday" => return Ok((0..5).collect()),
        "weekends" | "weekend" => return Ok(vec![5, 6]),
        _ => {}
    }
    let mut days = vec![];
    for part in names.split(',') {
        let (from, to) = part.split_once('-').unwrap_or((part, part));
        let (from, to) = (day(from)?, day(to)?);
        // Such as sat-mon.
        let to = if to < from { to + 7 } else { to };
        days.extend((from..=to).map(|day| day % 7));
    }
    days.sort_unstable();
    days.dedup();
    Ok(days)
}

fn minute_of_day(time: &str) -> Result<u32, String> {
    let parts = time.trim().split_once(':');
    let parsed = parts.and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)));
    match parsed {
        Some((h @ 0..24, m @ 0..60)) => Ok(h * 60 + m),
        Some((24, 0)) => Ok(24 * 60),
        _ => Err(format!("invalid time “{time}” (expected 00:00 to 23:59)")),
    }
}

/// The parts of the week in a text such as `mon-fri:23:00-07:00` or
/// `daily:12:00-13:00`.
pub(crate) fn schedule(text: &str) -> Result<Vec<[u32; 2]>, String> {
    let parts = text
        .split_once(':')
        .and_then(|(days, times)| Some((days, times.split_once('-')?)));
    let Some((names, (start, end))) = parts else {
        return Err(format!(
            "invalid schedule “{text}” (expected <days>:<HH:MM>-<HH:MM>, e.g. mon-fri:23:00-07:00)"
        ));
    };
    let (days, from, to) = (days(names)?, minute_of_day(start)?, minute_of_day(end)?);
    if from == 24 * 60 {
        return Err(format!("invalid time “{start}” (expected 00:00 to 23:59)"));
    }
    if from == to {
        return Err("start and end time must differ".into());
    }
    split_schedule_ranges(&days, from, to)
}

pub(crate) fn is_help_flag(arg: &str) -> bool {
    matches!(arg, "--help" | "-h")
}

/// The part of [`USAGE`] about one command.
fn command_usage(command: &str) -> Option<String> {
    let command = match command {
        "doctor" => "diagnostics",
        other => other,
    };
    let mut usage = "usage:".to_string();
    let mut wanted = false;
    for line in USAGE.lines().skip(1) {
        let Some(entry) = line.strip_prefix("  ") else {
            wanted = false;
            continue;
        };
        if !entry.starts_with(' ') {
            wanted = entry.split_whitespace().next() == Some(command);
            if wanted {
                usage += &format!("\n  deepworkctl {entry}");
            }
        } else if wanted {
            usage += &format!("\n{:12}{line}", "");
        }
    }
    (usage != "usage:").then_some(usage)
}

pub(crate) fn wrong_arguments(command: &str) -> String {
    let usage = command_usage(command).unwrap_or_default();
    format!("wrong arguments for “{command}”\n{usage}")
}

/// The help that `args` ask for, or what is wrong with them.
pub(crate) fn usage_for(args: &[&str]) -> Result<String, String> {
    let (command, asked) = match args {
        [] | ["help"] => return Ok(USAGE.to_string()),
        [flag, ..] if is_help_flag(flag) => return Ok(USAGE.to_string()),
        ["help", command, ..] => (command, true),
        [command, rest @ ..] => (command, rest.iter().any(|arg| is_help_flag(arg))),
    };
    match command_usage(command) {
        None => Err(format!(
            "unknown command “{command}” (see: deepworkctl --help)"
        )),
        Some(usage) if asked => Ok(usage),
        Some(_) => Err(wrong_arguments(command)),
    }
}

//! Shared model, rules and protocol for DeepWork.

use std::sync::{LockResult, PoisonError};

#[macro_use]
pub mod make;

pub mod client;
pub mod coach;
pub mod diagnostics;
pub mod doh;
pub mod import;
pub mod lists;
pub mod model;
pub mod procinfo;
pub mod protocol;
pub mod sync;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod until;
#[cfg(windows)]
pub mod windows;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The numbers of a `MAJOR.MINOR.PATCH` version.
pub fn parse_semver(version: &str) -> Option<(u64, u64, u64)> {
    let digits = |part: &&str| part.bytes().all(|b| b.is_ascii_digit());
    let parts = version
        .trim()
        .split('.')
        .map(|part| Some(part).filter(digits)?.parse().ok());
    match parts.collect::<Option<Vec<u64>>>()?[..] {
        [major, minor, patch] => Some((major, minor, patch)),
        _ => None,
    }
}

/// Compare two `MAJOR.MINOR.PATCH` semantic version strings numerically.
/// Returns `None` if either version cannot be parsed.
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    Some(parse_semver(a)?.cmp(&parse_semver(b)?))
}

/// Takes a lock even after another thread panicked while it had it.
pub trait Held<T> {
    fn held(self) -> T;
}

impl<T> Held<T> for LockResult<T> {
    fn held(self) -> T {
        self.unwrap_or_else(PoisonError::into_inner)
    }
}

/// Keeps Windows from opening a console window for a program without one of its own.
pub fn without_console(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Current wall-clock time in unix seconds.
pub fn now() -> f64 {
    #[cfg(any(test, feature = "testing"))]
    if let Some(ts) = testing::stopped_clock() {
        return ts;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// For fields that are only written if they say something.
pub fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// "a, b, and c"
pub fn english_list(items: &[String]) -> String {
    match items {
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] if !rest.is_empty() => format!("{}, and {last}", rest.join(", ")),
        _ => items.concat(),
    }
}

/// "2 d 3 h", "1 h 5 min", "1 h", "12 min", "45 s"
pub fn format_duration(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let (d, h, m) = (s / 86_400, (s % 86_400) / 3600, (s % 3600) / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{s} s"),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} d"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

/// "1:05:09" or "05:09"
pub fn format_clock(secs: f64) -> String {
    let s = secs.max(0.0).ceil() as u64;
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    }
}

/// "17:30" today, "Tue 09:00" within a week, "24 Dec 09:00" otherwise.
pub fn format_time(ts: f64) -> String {
    let Some(t) = model::local_time(ts) else {
        return String::new();
    };
    let days_apart = (ts - now()).abs() / 86_400.0;
    if model::local_time(now()).is_some_and(|today| t.date() == today.date()) {
        t.strftime("%H:%M").to_string()
    } else if days_apart < 6.0 {
        t.strftime("%a %H:%M").to_string()
    } else {
        t.strftime("%-d %b %H:%M").to_string()
    }
}

pub const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// A minute of the day as "09:05"; the end of the day is "24:00".
pub fn format_hm(minutes: u32) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// Human summary of a weekly schedule, e.g. "Weekdays 09:00–17:00" or
/// "Weekdays 09:00–17:00, weekends 10:00–15:00".
pub fn describe_schedule(ranges: &[[u32; 2]]) -> String {
    if ranges.is_empty() {
        return "No times selected".into();
    }
    let days = ranges_by_start_day(ranges);
    // Days with the same times, in order of their first day.
    let mut groups: Vec<(&Vec<[u32; 2]>, Vec<usize>)> = Vec::new();
    for (day, times) in days.iter().enumerate().filter(|(_, t)| !t.is_empty()) {
        match groups.iter_mut().find(|(t, _)| *t == times) {
            Some((_, same)) => same.push(day),
            None => groups.push((times, vec![day])),
        }
    }
    if let [(times, days)] = groups.as_slice() {
        if days.len() == 7 && **times == [[0, 1440]] {
            return "All day, every day".into();
        }
        return format!("{} {}", day_names(days), day_times(times));
    }
    if groups.len() == 2 && groups.iter().all(|(times, _)| times.len() == 1) {
        let [first, second] = [&groups[0], &groups[1]];
        let second_days = match day_names(&second.1) {
            days if days.starts_with("Week") => days.to_lowercase(),
            days => days,
        };
        return format!(
            "{} {}, {second_days} {}",
            day_names(&first.1),
            day_times(first.0),
            day_times(second.0)
        );
    }
    let total: u32 = ranges.iter().map(|r| r[1] - r[0]).sum();
    if total < 60 {
        format!("{total} min per week")
    } else {
        format!("{} h per week", (f64::from(total) / 60.0).round())
    }
}

/// Split weekly `ranges` (sorted, not overlapping) into minutes of the day they
/// start on. A night stays in one piece and ends past 1440; anything of a day or
/// longer is split at midnight.
fn ranges_by_start_day(ranges: &[[u32; 2]]) -> [Vec<[u32; 2]>; 7] {
    const DAY: u32 = 1440;
    const WEEK: u32 = 7 * DAY;
    let mut ranges = ranges.to_vec();
    // Sunday night goes on into Monday.
    if let [[0, monday_end], .., [sunday_start, WEEK]] = ranges[..]
        && WEEK - sunday_start + monday_end < DAY
    {
        ranges.remove(0);
        if let Some(last) = ranges.last_mut() {
            last[1] = WEEK + monday_end;
        }
    }
    let mut days: [Vec<[u32; 2]>; 7] = Default::default();
    for [start, end] in ranges {
        let mut from = start;
        while from < end {
            let day = from / DAY;
            let to = if end - start < DAY {
                end
            } else {
                end.min((day + 1) * DAY)
            };
            days[day as usize].push([from - day * DAY, to - day * DAY]);
            from = to;
        }
    }
    days
}

/// "Every day", "Weekdays", "Weekends", "Mon–Thu", "Mon, Wed"
fn day_names(days: &[usize]) -> String {
    match days {
        [0, 1, 2, 3, 4, 5, 6] => "Every day".into(),
        [0, 1, 2, 3, 4] => "Weekdays".into(),
        [5, 6] => "Weekends".into(),
        [first, .., last] if days.len() > 2 && last - first == days.len() - 1 => {
            format!("{}–{}", DAY_NAMES[*first], DAY_NAMES[*last])
        }
        _ => days
            .iter()
            .map(|d| DAY_NAMES[*d])
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn day_times(times: &[[u32; 2]]) -> String {
    if times == [[0, 1440]] {
        return "all day".into();
    }
    times
        .iter()
        .map(|[start, end]| {
            let end = if *end > 1440 { end - 1440 } else { *end };
            format!("{}–{}", format_hm(*start), format_hm(end))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests;

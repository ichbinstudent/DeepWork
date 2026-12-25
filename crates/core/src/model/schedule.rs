use std::cell::RefCell;
use std::collections::BTreeSet;

use jiff::civil::{Date, DateTime, Time};
pub use jiff::tz::TimeZone;
use jiff::{ToSpan, ZonedDateTime};

pub const WEEK_MINUTES: u32 = 7 * 24 * 60;
pub const DAY: f64 = 86_400.0;

/// Start and end of a time during which a block is on.
pub type Window = (f64, f64);

/// Sorts ranges and joins those that touch or overlap.
pub(super) fn merged<T: Copy + PartialOrd>(mut ranges: Vec<[T; 2]>) -> Vec<[T; 2]> {
    ranges.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<[T; 2]> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range[0] <= last[1] => {
                if range[1] > last[1] {
                    last[1] = range[1];
                }
            }
            _ => merged.push(range),
        }
    }
    merged
}

pub fn normalize_schedule(ranges: &[[u32; 2]]) -> Vec<[u32; 2]> {
    let clamped = ranges.iter().map(|r| r.map(|m| m.min(WEEK_MINUTES)));
    merged(clamped.filter(|r| r[1] > r[0]).collect())
}

/// What of `ranges` is not in `remove`.
pub fn subtract_schedule(ranges: &[[u32; 2]], remove: &[[u32; 2]]) -> Vec<[u32; 2]> {
    let rest = remove.iter().fold(ranges.to_vec(), |rest, [from, to]| {
        let around = |[start, end]: [u32; 2]| [[start, end.min(*from)], [start.max(*to), end]];
        rest.into_iter()
            .flat_map(around)
            .filter(|[start, end]| start < end)
            .collect()
    });
    normalize_schedule(&rest)
}

pub fn schedule_minutes(ranges: &[[u32; 2]]) -> BTreeSet<u32> {
    ranges.iter().flat_map(|r| r[0]..r[1]).collect()
}

/// Weekly minute ranges for `days` (0: Monday). If the end is before the start,
/// each day's range goes on after midnight. Equal times are rejected.
pub fn split_schedule_ranges(
    days: &[usize],
    start: u32,
    end: u32,
) -> Result<Vec<[u32; 2]>, String> {
    if days.is_empty() {
        return Err("Select at least one day".into());
    }
    if start >= 1440 || end > 1440 {
        return Err("Choose valid start and end times".into());
    }
    if end == start {
        return Err("Start and end times must be different".into());
    }
    let mut out = Vec::new();
    for day in days.iter().map(|&d| d as u32).filter(|d| *d < 7) {
        let (base, next) = (day * 1440, (day + 1) % 7 * 1440);
        if end > start {
            out.push([base + start, base + end]);
        } else {
            out.push([base + start, base + 1440]);
            if end > 0 {
                out.push([next, next + end]);
            }
        }
    }
    Ok(out)
}

/// The system's time zone, as it is now.
pub fn system_zone() -> TimeZone {
    TimeZone::system()
}

thread_local! {
    pub(crate) static PINNED_ZONE: RefCell<Option<TimeZone>> = const { RefCell::new(None) };
}

/// Make this thread use `zone` for schedules and dates from now on. The
/// system's zone can change between two looks at it, so the service looks
/// once and decides everything about a request in that zone.
pub fn pin_zone(zone: TimeZone) {
    PINNED_ZONE.set(Some(zone));
}

/// The time zone schedules follow: the one pinned on this thread, otherwise
/// the system's.
pub fn current_zone() -> TimeZone {
    PINNED_ZONE
        .with_borrow(Clone::clone)
        .unwrap_or_else(system_zone)
}

/// How many seconds `zone` is ahead of UTC at `ts`.
pub fn utc_offset(zone: &TimeZone, ts: f64) -> i32 {
    jiff::Timestamp::from_second(ts.floor() as i64).map_or(0, |t| zone.to_offset(t).seconds())
}

/// A time zone that is always `seconds` ahead of UTC (within ±25 hours).
pub fn fixed_zone(seconds: i32) -> TimeZone {
    jiff::tz::Offset::from_seconds(seconds).map_or(TimeZone::UTC, TimeZone::fixed)
}

/// Whether the clocks of two time zones show different times at `ts`
/// (daylight saving time doesn't make a zone differ from itself).
pub fn zones_differ(a: &TimeZone, b: &TimeZone, ts: f64) -> bool {
    utc_offset(a, ts) != utc_offset(b, ts)
}

/// All dates (`"YYYY-MM-DD"`) from `start` through `end`, fewer than `max_days` + 1.
pub fn enumerate_date_range(
    start: &str,
    end: &str,
    max_days: i32,
) -> Result<Vec<String>, &'static str> {
    let parse = |date: &str| date.trim().parse::<Date>();
    let start = parse(start).map_err(|_| "Start date must use YYYY-MM-DD format")?;
    let end = parse(end).map_err(|_| "End date must use YYYY-MM-DD format")?;
    if start > end {
        return Err("Start date must be on or before end date");
    }
    if start
        .until(end)
        .map_err(|_| "Invalid date range")?
        .get_days()
        >= max_days
    {
        return Err("Date range cannot exceed 400 days");
    }
    let days = start.series(1.day()).take_while(|day| *day <= end);
    Ok(days.map(|day| day.to_string()).collect())
}

/// The dates (`"YYYY-MM-DD"`) of the last `count` days, up to that of `ts`.
pub fn last_days(count: i64, ts: f64) -> Vec<String> {
    let today = local_time(ts).unwrap_or_else(ZonedDateTime::now).date();
    let days = (0..count)
        .rev()
        .map(|n| today.saturating_sub(n.days()).to_string());
    days.collect()
}

/// A `"YYYY-MM-DD"` key written with `strftime`.
pub fn format_date_key(date_key: &str, fmt: &str) -> String {
    match date_key.parse::<Date>() {
        Ok(date) => date.strftime(fmt).to_string(),
        Err(_) => date_key.into(),
    }
}

/// Whether `date_key` is a calendar date written as `"YYYY-MM-DD"`.
pub fn is_valid_date_key(date_key: &str) -> bool {
    date_key.len() == 10
        && date_key.as_bytes()[0].is_ascii_digit()
        && date_key
            .parse::<Date>()
            .is_ok_and(|date| date.to_string() == date_key)
}

/// A Unix timestamp in the time zone schedules follow, written with `strftime`.
pub fn format_local_timestamp(ts: f64, fmt: &str) -> String {
    local_time(ts)
        .map(|t| t.strftime(fmt).to_string())
        .unwrap_or_default()
}

/// A Unix timestamp in the time zone schedules follow.
pub fn local_time(ts: f64) -> Option<ZonedDateTime> {
    let time = jiff::Timestamp::from_second(ts.floor() as i64).ok()?;
    Some(time.to_zoned_datetime(current_zone()))
}

pub fn minute_of_week(ts: f64) -> f64 {
    let t = local_time(ts).unwrap_or_else(ZonedDateTime::now);
    let day = t.weekday().to_monday_zero_offset() as f64;
    let seconds = t.second() as f64 + ts.fract();
    day * 1440.0 + t.hour() as f64 * 60.0 + t.minute() as f64 + seconds / 60.0
}

pub fn today_key(ts: f64) -> String {
    local_time(ts)
        .unwrap_or_else(ZonedDateTime::now)
        .date()
        .to_string()
}

/// Key and window of the usage limit period of `minutes` (0: a day) that `ts`
/// is in.
///
/// Days have `YYYY-MM-DD` as their key. Shorter periods start over at midnight,
/// periods of several days at midnight too (those of a week on Mondays). The key
/// changes with the length, so that a new length starts with a new count.
pub fn usage_period(ts: f64, minutes: u32) -> (String, Option<Window>) {
    let Some(now) = local_time(ts) else {
        return (today_key(ts), None);
    };
    let midnight = |date: Date| {
        let start = date
            .to_zoned_datetime(now.time_zone().clone())
            .ok()?
            .start_of_day()
            .ok()?;
        Some(start.timestamp().as_second() as f64)
    };
    let days_from = |date: Date, days: i64| {
        let end = date.checked_add(days.days()).ok()?;
        Some((midnight(date)?, midnight(end)?))
    };
    let (today, secs) = (now.date(), minutes as f64 * 60.0);
    let (key, window) = match minutes {
        0 | 1440 => (today.to_string(), days_from(today, 1)),
        1..1440 => {
            let day = days_from(today, 1);
            let bucket = day.map_or(0.0, |(start, _)| {
                ((ts.floor() - start).max(0.0) / secs).floor()
            });
            let window = day.map(|(start, end)| {
                let start = start + bucket * secs;
                (start, (start + secs).min(end))
            });
            (format!("{today}:p{minutes}:{:04}", bucket as u32), window)
        }
        _ if minutes.is_multiple_of(1440) => {
            let days = i64::from(minutes / 1440);
            // 1970-01-05 was a Monday.
            let anchor = jiff::civil::date(1970, 1, 5);
            let passed = anchor
                .until(today)
                .map_or(0, |span| i64::from(span.get_days()));
            let start = anchor
                .checked_add((passed.div_euclid(days) * days).days())
                .unwrap_or(today);
            (format!("{start}:p{minutes}"), days_from(start, days))
        }
        _ => {
            let offset = now.offset().seconds() as f64;
            let bucket = ((ts.floor() + offset) / secs).floor();
            let start = bucket * secs - offset;
            (
                format!("{}:p{minutes}:{bucket}", today_key(start)),
                Some((start, start + secs)),
            )
        }
    };
    (key, window.filter(|(start, end)| end > start))
}

/// The schedule four times in a row, in one piece where it goes on from Sunday
/// to Monday. The second and third are complete at both ends.
pub(super) fn four_weeks(ranges: &[[u32; 2]]) -> Vec<[u32; 2]> {
    let clamped = ranges.iter().map(|r| r.map(|m| m.min(WEEK_MINUTES)));
    let week = clamped.filter(|r| r[1] > r[0]);
    merged(
        (0..4)
            .flat_map(|n| week.clone().map(move |r| r.map(|m| m + n * WEEK_MINUTES)))
            .collect(),
    )
}

/// The scheduled window that `now` is in.
///
/// Ranges that touch across the Sunday→Monday wrap count as one window. A
/// schedule covering the whole week always ends a week from now.
pub fn schedule_window(ranges: &[[u32; 2]], now: f64) -> Option<Window> {
    if ranges.is_empty() {
        return None;
    }
    let pos = minute_of_week(now) + WEEK_MINUTES as f64;
    let mut weeks = four_weeks(ranges).into_iter();
    let [start, end] = weeks.find(|r| (r[0] as f64..r[1] as f64).contains(&pos))?;
    if end - start >= 4 * WEEK_MINUTES {
        return Some((now - DAY, now + 7.0 * DAY));
    }
    Some((
        now - (pos - start as f64) * 60.0,
        now + (end as f64 - pos) * 60.0,
    ))
}

/// The next scheduled window that starts after `at`, or with `inclusive` right
/// then. A schedule that covers the whole week has none.
pub fn next_schedule_window(ranges: &[[u32; 2]], at: f64, inclusive: bool) -> Option<Window> {
    if ranges.is_empty() {
        return None;
    }
    let pos = minute_of_week(at) + WEEK_MINUTES as f64;
    let next = |start: f64| start > pos || inclusive && start == pos;
    let range = four_weeks(ranges).into_iter().find(|r| next(r[0] as f64))?;
    let [start, end] = range.map(|m| at + (m as f64 - pos) * 60.0);
    Some((start, end))
}

/// Reads a duration (`30m`, `2h`, `3d`, `1w`, `2h30m`) or a date and time
/// (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM`, `YYYY-MM-DDTHH:MM`, `HH:MM` or RFC 3339)
/// as a Unix timestamp.
pub fn parse_schedule_pause_until(spec: &str, now: f64) -> Result<f64, String> {
    let s = spec.trim();
    if s.is_empty() {
        return Err(
            "expected a duration (e.g. 2h, 3d, 1w) or date/time (e.g. 2026-12-28 09:00)".into(),
        );
    }
    if let Some(secs) = parse_relative_duration_secs(s) {
        return if secs > 0.0 {
            Ok(now + secs)
        } else {
            Err("pause duration must be greater than zero".into())
        };
    }
    if let Ok(ts) = s.parse::<jiff::Timestamp>() {
        return Ok(ts.as_second() as f64);
    }
    let resolve = |kind: &str, at: DateTime| match at.to_zoned_datetime(current_zone()) {
        Ok(at) => Ok(at.timestamp().as_second() as f64),
        Err(e) => Err(format!("invalid local {kind} “{s}”: {e}")),
    };
    if let Ok(at) = s.parse::<DateTime>() {
        return resolve("date/time", at);
    }
    if let Ok(date) = s.parse::<Date>() {
        return resolve("date", date.at(0, 0, 0, 0));
    }
    if let Ok(time) = s.parse::<Time>() {
        let today = local_time(now)
            .ok_or("cannot resolve current local time")?
            .date();
        let at = resolve("time", today.to_datetime(time))?;
        let tomorrow = today
            .tomorrow()
            .map_err(|e| format!("invalid local time “{s}”: {e}"))?;
        return if at > now {
            Ok(at)
        } else {
            resolve("time", tomorrow.to_datetime(time))
        };
    }
    Err(format!(
        "cannot parse “{s}” as a duration (e.g. 30m, 2h, 3d, 1w) or date/time (e.g. 2026-12-28 09:00, 17:30)"
    ))
}

fn parse_relative_duration_secs(s: &str) -> Option<f64> {
    let mut rest = s.trim_start();
    let mut total = None;
    while !rest.is_empty() {
        let unit_at = rest.find(|c: char| !c.is_ascii_digit())?;
        let (number, tail) = rest.split_at(unit_at);
        let end = tail
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(tail.len());
        let (unit, tail) = tail.split_at(end);
        let secs = match unit.to_ascii_lowercase().as_str() {
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
            "d" | "day" | "days" => DAY,
            "w" | "wk" | "wks" | "week" | "weeks" => 7.0 * DAY,
            _ => return None,
        };
        *total.get_or_insert(0.0) += number.parse::<u64>().ok()? as f64 * secs;
        rest = tail.trim_ascii_start();
    }
    total
}

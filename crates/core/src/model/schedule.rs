use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

pub use jiff::tz::TimeZone;

pub const WEEK_MINUTES: u32 = 7 * 24 * 60;
pub const DAY: f64 = 86_400.0;

pub fn normalize_schedule(ranges: &[[u32; 2]]) -> Vec<[u32; 2]> {
    let mut clean: Vec<[u32; 2]> = ranges
        .iter()
        .map(|r| [r[0].min(WEEK_MINUTES), r[1].min(WEEK_MINUTES)])
        .filter(|r| r[1] > r[0])
        .collect();
    clean.sort();
    let mut merged: Vec<[u32; 2]> = Vec::new();
    for r in clean {
        match merged.last_mut() {
            Some(last) if r[0] <= last[1] => last[1] = last[1].max(r[1]),
            _ => merged.push(r),
        }
    }
    merged
}

pub fn schedule_minutes(ranges: &[[u32; 2]]) -> BTreeSet<u32> {
    ranges.iter().flat_map(|r| r[0]..r[1]).collect()
}

/// The system's time zone, as it is now.
pub fn system_zone() -> TimeZone {
    TimeZone::system()
}

thread_local! {
    static PINNED_ZONE: RefCell<Option<TimeZone>> = const { RefCell::new(None) };
    static SCHEDULE_COMPILATIONS: Cell<usize> = const { Cell::new(0) };
    static MINUTE_OF_WEEK_CALLS: Cell<usize> = const { Cell::new(0) };
}

/// Number of times [`merged_unrolled_schedule`] has run on the current thread.
#[doc(hidden)]
pub fn schedule_compile_count() -> usize {
    SCHEDULE_COMPILATIONS.get()
}

/// Number of times [`minute_of_week_in`] has run on the current thread.
#[doc(hidden)]
pub fn minute_of_week_call_count() -> usize {
    MINUTE_OF_WEEK_CALLS.get()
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

/// A Unix timestamp in the time zone schedules follow.
pub fn local_time(ts: f64) -> Option<jiff::ZonedDateTime> {
    local_time_in(ts, &current_zone())
}

fn local_time_in(ts: f64, zone: &TimeZone) -> Option<jiff::ZonedDateTime> {
    let t = jiff::Timestamp::from_second(ts.floor() as i64).ok()?;
    Some(t.to_zoned_datetime(zone.clone()))
}

pub fn minute_of_week(ts: f64) -> f64 {
    minute_of_week_in(ts, &current_zone())
}

pub fn minute_of_week_in(ts: f64, zone: &TimeZone) -> f64 {
    MINUTE_OF_WEEK_CALLS.set(MINUTE_OF_WEEK_CALLS.get().wrapping_add(1));
    let d = local_time_in(ts, zone).unwrap_or_else(jiff::ZonedDateTime::now);
    d.weekday().to_monday_zero_offset() as f64 * 1440.0
        + d.hour() as f64 * 60.0
        + d.minute() as f64
        + (d.second() as f64 + ts.fract()) / 60.0
}

pub fn today_key(ts: f64) -> String {
    today_key_in(ts, &current_zone())
}

/// [`today_key`] in the given time zone.
pub fn today_key_in(ts: f64, zone: &TimeZone) -> String {
    local_time_in(ts, zone)
        .unwrap_or_else(jiff::ZonedDateTime::now)
        .strftime("%Y-%m-%d")
        .to_string()
}

fn merged_unrolled_schedule(ranges: &[[u32; 2]]) -> Vec<[f64; 2]> {
    SCHEDULE_COMPILATIONS.set(SCHEDULE_COMPILATIONS.get().wrapping_add(1));
    if ranges.is_empty() {
        return Vec::new();
    }
    let mut unrolled: Vec<[f64; 2]> = (0..3)
        .flat_map(|k| {
            ranges.iter().map(move |r| {
                let off = (k * WEEK_MINUTES) as f64;
                [r[0] as f64 + off, r[1] as f64 + off]
            })
        })
        .collect();
    unrolled.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut merged: Vec<[f64; 2]> = Vec::new();
    for r in unrolled {
        match merged.last_mut() {
            Some(last) if r[0] <= last[1] => last[1] = last[1].max(r[1]),
            _ => merged.push(r),
        }
    }
    merged
}

/// Precomputed 3-week unrolled, sorted, merged schedule ranges for
/// zero-allocation `O(log R)` window and upcoming-start lookups.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CompiledSchedule {
    merged: Vec<[f64; 2]>,
}

impl CompiledSchedule {
    /// Compile a weekly schedule (normalized or raw `[start, end]` minute ranges).
    pub fn new(ranges: &[[u32; 2]]) -> Self {
        Self {
            merged: merged_unrolled_schedule(ranges),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.merged.is_empty()
    }

    /// `(start, end)` timestamps of the scheduled window containing `now`,
    /// given `mow = minute_of_week_in(now, zone)`.
    ///
    /// Ranges that touch across the Sunday→Monday wrap count as one window. A
    /// schedule covering the whole week reports a rolling one-week horizon.
    pub fn window_at_mow(&self, now: f64, mow: f64) -> Option<(f64, f64)> {
        if self.merged.is_empty() || !mow.is_finite() {
            return None;
        }
        let pos = mow + WEEK_MINUTES as f64;
        let idx = self.merged.partition_point(|r| r[0] <= pos);
        let w = self.merged.get(idx.checked_sub(1)?)?;
        if pos >= w[1] {
            return None;
        }
        if w[1] - w[0] >= (3 * WEEK_MINUTES) as f64 {
            return Some((now - DAY, now + 7.0 * DAY));
        }
        Some((now - (pos - w[0]) * 60.0, now + (w[1] - pos) * 60.0))
    }

    /// [`Self::window_at_mow`] evaluated in `zone`.
    pub fn window_in(&self, now: f64, zone: &TimeZone) -> Option<(f64, f64)> {
        if self.merged.is_empty() {
            return None;
        }
        self.window_at_mow(now, minute_of_week_in(now, zone))
    }

    /// Timestamp of the next scheduled window start after (or at, if
    /// `inclusive`) `at`, given `mow = minute_of_week_in(at, zone)`.
    pub fn next_start_at_mow(&self, at: f64, mow: f64, inclusive: bool) -> Option<f64> {
        if self.merged.is_empty() || !mow.is_finite() {
            return None;
        }
        let pos = mow + WEEK_MINUTES as f64;
        let idx = if inclusive {
            self.merged.partition_point(|r| r[0] < pos)
        } else {
            self.merged.partition_point(|r| r[0] <= pos)
        };
        let w = self.merged.get(idx)?;
        Some(at + (w[0] - pos) * 60.0)
    }

    /// [`Self::next_start_at_mow`] evaluated in `zone`.
    pub fn next_start_from_in(&self, at: f64, inclusive: bool, zone: &TimeZone) -> Option<f64> {
        if self.merged.is_empty() {
            return None;
        }
        self.next_start_at_mow(at, minute_of_week_in(at, zone), inclusive)
    }
}

/// `(start, end)` timestamps of the scheduled window containing `now`.
///
/// Ranges that touch across the Sunday→Monday wrap count as one window. A
/// schedule covering the whole week reports a rolling one-week horizon.
pub fn schedule_window(ranges: &[[u32; 2]], now: f64) -> Option<(f64, f64)> {
    schedule_window_in(ranges, now, &current_zone())
}

/// [`schedule_window`] in the given time zone.
pub fn schedule_window_in(ranges: &[[u32; 2]], now: f64, zone: &TimeZone) -> Option<(f64, f64)> {
    CompiledSchedule::new(ranges).window_in(now, zone)
}

pub(super) fn next_schedule_start_from(
    ranges: &[[u32; 2]],
    at: f64,
    inclusive: bool,
    zone: &TimeZone,
) -> Option<f64> {
    CompiledSchedule::new(ranges).next_start_from_in(at, inclusive, zone)
}

/// Timestamp of the next scheduled window start strictly after `now`.
///
/// Ranges that touch across the Sunday→Monday wrap count as one window, so a
/// continuous full-week schedule has no upcoming start (`None`).
pub fn next_schedule_start(ranges: &[[u32; 2]], now: f64) -> Option<f64> {
    next_schedule_start_in(ranges, now, &current_zone())
}

/// [`next_schedule_start`] in the given time zone.
pub fn next_schedule_start_in(ranges: &[[u32; 2]], now: f64, zone: &TimeZone) -> Option<f64> {
    next_schedule_start_from(ranges, now, false, zone)
}

/// Parse a relative duration (`30m`, `2h`, `3d`, `1w`, `1d12h`, `2h30m`) or
/// local/ISO date-time (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM`, `YYYY-MM-DDTHH:MM`,
/// `HH:MM`, or RFC 3339 timestamp) into a Unix timestamp in seconds.
pub fn parse_schedule_pause_until(spec: &str, now: f64) -> Result<f64, String> {
    parse_schedule_pause_until_in(spec, now, &current_zone())
}

/// [`parse_schedule_pause_until`] evaluated in `zone`.
pub fn parse_schedule_pause_until_in(spec: &str, now: f64, zone: &TimeZone) -> Result<f64, String> {
    let s = spec.trim();
    if s.is_empty() {
        return Err(
            "expected a duration (e.g. 2h, 3d, 1w) or date/time (e.g. 2026-12-28 09:00)".into(),
        );
    }
    if let Some(secs) = parse_relative_duration_secs(s) {
        if secs <= 0.0 {
            return Err("pause duration must be greater than zero".into());
        }
        return Ok(now + secs);
    }
    if let Ok(ts) = s.parse::<jiff::Timestamp>() {
        return Ok(ts.as_second() as f64);
    }
    if let Ok(dt) = s.parse::<jiff::civil::DateTime>() {
        let zdt = dt
            .to_zoned_datetime(zone.clone())
            .map_err(|e| format!("invalid local date/time “{s}”: {e}"))?;
        return Ok(zdt.timestamp().as_second() as f64);
    }
    if let Ok(date) = s.parse::<jiff::civil::Date>() {
        let zdt = date
            .at(0, 0, 0, 0)
            .to_zoned_datetime(zone.clone())
            .map_err(|e| format!("invalid local date “{s}”: {e}"))?;
        return Ok(zdt.timestamp().as_second() as f64);
    }
    if let Ok(time) = s.parse::<jiff::civil::Time>() {
        let now_zdt = local_time_in(now, zone)
            .ok_or_else(|| "cannot resolve current local time".to_string())?;
        let today = now_zdt
            .date()
            .to_datetime(time)
            .to_zoned_datetime(zone.clone())
            .map_err(|e| format!("invalid local time “{s}”: {e}"))?;
        let ts = today.timestamp().as_second() as f64;
        if ts > now {
            return Ok(ts);
        }
        let tomorrow = now_zdt
            .date()
            .tomorrow()
            .map_err(|e| format!("invalid local time “{s}”: {e}"))?
            .to_datetime(time)
            .to_zoned_datetime(zone.clone())
            .map_err(|e| format!("invalid local time “{s}”: {e}"))?;
        return Ok(tomorrow.timestamp().as_second() as f64);
    }
    Err(format!(
        "cannot parse “{s}” as a duration (e.g. 30m, 2h, 3d, 1w) or date/time (e.g. 2026-12-28 09:00, 17:30)"
    ))
}

fn parse_relative_duration_secs(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut total_secs: f64 = 0.0;
    let mut saw_part = false;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let val: u64 = s[num_start..i].parse().ok()?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        if i == unit_start {
            return None;
        }
        let mult: f64 = match s[unit_start..i].to_ascii_lowercase().as_str() {
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
            "d" | "day" | "days" => DAY,
            "w" | "wk" | "wks" | "week" | "weeks" => 7.0 * DAY,
            _ => return None,
        };
        total_secs += val as f64 * mult;
        saw_part = true;
    }
    saw_part.then_some(total_secs)
}

//! Client-side local clock/date target resolution for "Until" mode.
//!
//! Converts user-selected local clock times (`HH:MM`) or date-times
//! (`YYYY-MM-DDTHH:MM`) into rounded minute durations relative to `now` so
//! existing `Request::StartBlock` and `Request::Freeze` payloads stay
//! wire-compatible.

use jiff::tz::TimeZone;

use crate::model::{current_zone, local_time};

/// A user-chosen local calendar date and wall-clock hour/minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateTimeTarget {
    pub year: i16,
    pub month: i8,
    pub day: i8,
    pub hour: u8,
    pub minute: u8,
}

impl LocalDateTimeTarget {
    /// Resolve this local date and time in `zone` to Unix seconds.
    pub fn resolve_in(self, zone: &TimeZone) -> Result<f64, String> {
        if self.hour > 23 || self.minute > 59 {
            return Err("Choose a valid time (00:00–23:59)".into());
        }
        let date = jiff::civil::Date::new(self.year, self.month, self.day)
            .map_err(|_| "Choose a valid date".to_string())?;
        let dt = date.at(self.hour as i8, self.minute as i8, 0, 0);
        let zoned = dt
            .to_zoned_datetime(zone.clone())
            .map_err(|_| "Choose a valid local date and time".to_string())?;
        Ok(zoned.timestamp().as_second() as f64)
    }

    /// Resolve this local date and time in the current time zone.
    pub fn resolve(self) -> Result<f64, String> {
        self.resolve_in(&current_zone())
    }

    /// Human-friendly date label relative to `now` in `zone`:
    /// `"Today"`, `"Tomorrow"`, or `"Mon, 22 Dec"`.
    pub fn format_date_label_in(self, now: f64, zone: &TimeZone) -> String {
        let Ok(date) = jiff::civil::Date::new(self.year, self.month, self.day) else {
            return format!("{:04}-{:02}-{:02}", self.year, self.month, self.day);
        };
        if let Some(today) = local_zoned(now, zone).map(|z| z.date()) {
            if date == today {
                return "Today".into();
            }
            if today.tomorrow().ok() == Some(date) {
                return "Tomorrow".into();
            }
        }
        date.strftime("%a, %-d %b").to_string()
    }

    /// [`Self::format_date_label_in`] in the current time zone.
    pub fn format_date_label(self, now: f64) -> String {
        self.format_date_label_in(now, &current_zone())
    }
}

fn local_zoned(ts: f64, zone: &TimeZone) -> Option<jiff::ZonedDateTime> {
    let sec = ts.floor() as i64;
    let t = jiff::Timestamp::from_second(sec).ok()?;
    Some(t.to_zoned_datetime(zone.clone()))
}

fn target_from_zoned(z: &jiff::ZonedDateTime) -> LocalDateTimeTarget {
    LocalDateTimeTarget {
        year: z.year(),
        month: z.month(),
        day: z.day(),
        hour: z.hour() as u8,
        minute: z.minute() as u8,
    }
}

/// Default local date/time target for initializing an "Until" picker:
/// `max(now, min_after) + default_offset_minutes`, rounded up to the next
/// whole minute when seconds are non-zero.
pub fn default_until_target_in(
    now: f64,
    default_offset_minutes: u32,
    min_after: Option<f64>,
    zone: &TimeZone,
) -> LocalDateTimeTarget {
    let base = min_after.unwrap_or(now).max(now);
    let raw = base + default_offset_minutes.max(1) as f64 * 60.0;
    let rounded = (raw / 60.0).ceil() * 60.0;
    let zoned = local_zoned(rounded, zone).unwrap_or_else(jiff::ZonedDateTime::now);
    target_from_zoned(&zoned)
}

/// [`default_until_target_in`] in the current time zone.
pub fn default_until_target(
    now: f64,
    default_offset_minutes: u32,
    min_after: Option<f64>,
) -> LocalDateTimeTarget {
    default_until_target_in(now, default_offset_minutes, min_after, &current_zone())
}

/// Resolve a wall-clock `hour:minute` to its next valid local occurrence
/// strictly after `now` in `zone` (today if still in the future, otherwise
/// tomorrow).
pub fn next_local_occurrence_in(
    now: f64,
    hour: u8,
    minute: u8,
    zone: &TimeZone,
) -> Result<(LocalDateTimeTarget, f64), String> {
    if hour > 23 || minute > 59 {
        return Err("Choose a valid time (00:00–23:59)".into());
    }
    let now_zoned =
        local_zoned(now, zone).ok_or_else(|| "Current time is out of range".to_string())?;
    let mut date = now_zoned.date();
    for _ in 0..3 {
        let candidate = LocalDateTimeTarget {
            year: date.year(),
            month: date.month(),
            day: date.day(),
            hour,
            minute,
        };
        if let Ok(ts) = candidate.resolve_in(zone)
            && ts > now
        {
            return Ok((candidate, ts));
        }
        date = date
            .tomorrow()
            .map_err(|_| "Target date is out of range".to_string())?;
    }
    Err("Could not find a valid future local time".into())
}

/// [`next_local_occurrence_in`] in the current time zone.
pub fn next_local_occurrence(
    now: f64,
    hour: u8,
    minute: u8,
) -> Result<(LocalDateTimeTarget, f64), String> {
    next_local_occurrence_in(now, hour, minute, &current_zone())
}

fn parse_hm(s: &str) -> Result<(u8, u8), String> {
    let (h_str, m_str) = s
        .split_once(':')
        .ok_or_else(|| format!("invalid time “{s}” (expected HH:MM or YYYY-MM-DDTHH:MM)"))?;
    if h_str.len() != 2
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!(
            "invalid time “{s}” (expected HH:MM or YYYY-MM-DDTHH:MM)"
        ));
    }
    let hour: u8 = h_str
        .parse()
        .map_err(|_| format!("invalid hour in “{s}”"))?;
    let minute: u8 = m_str
        .parse()
        .map_err(|_| format!("invalid minute in “{s}”"))?;
    if hour > 23 || minute > 59 {
        return Err(format!("time “{s}” must be between 00:00 and 23:59"));
    }
    Ok((hour, minute))
}

fn parse_ymd(s: &str) -> Result<(i16, i8, i8), String> {
    let mut parts = s.split('-');
    let (Some(y_str), Some(m_str), Some(d_str), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("invalid date “{s}” (expected YYYY-MM-DDTHH:MM)"));
    };
    if y_str.len() != 4
        || m_str.len() != 2
        || d_str.len() != 2
        || !y_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
        || !d_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("invalid date “{s}” (expected YYYY-MM-DDTHH:MM)"));
    }
    let year: i16 = y_str
        .parse()
        .map_err(|_| format!("invalid year in “{s}”"))?;
    let month: i8 = m_str
        .parse()
        .map_err(|_| format!("invalid month in “{s}”"))?;
    let day: i8 = d_str.parse().map_err(|_| format!("invalid day in “{s}”"))?;
    jiff::civil::Date::new(year, month, day).map_err(|_| format!("invalid calendar date “{s}”"))?;
    Ok((year, month, day))
}

/// Parse an `--until` specification (`HH:MM` or `YYYY-MM-DDTHH:MM`) in `zone`.
///
/// `HH:MM` resolves to today if strictly after `now`, otherwise tomorrow.
/// `YYYY-MM-DDTHH:MM` resolves to that exact local date and time.
pub fn parse_until_spec_in(
    spec: &str,
    now: f64,
    zone: &TimeZone,
) -> Result<(LocalDateTimeTarget, f64), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("expected a time in HH:MM or YYYY-MM-DDTHH:MM format".into());
    }
    if let Some((date_part, time_part)) =
        trimmed.split_once('T').or_else(|| trimmed.split_once('t'))
    {
        let (year, month, day) = parse_ymd(date_part)?;
        let (hour, minute) = parse_hm(time_part)?;
        let target = LocalDateTimeTarget {
            year,
            month,
            day,
            hour,
            minute,
        };
        let ts = target.resolve_in(zone)?;
        Ok((target, ts))
    } else {
        let (hour, minute) = parse_hm(trimmed)?;
        next_local_occurrence_in(now, hour, minute, zone)
    }
}

/// [`parse_until_spec_in`] in the current time zone.
pub fn parse_until_spec(spec: &str, now: f64) -> Result<(LocalDateTimeTarget, f64), String> {
    parse_until_spec_in(spec, now, &current_zone())
}

/// Convert a target Unix timestamp into whole minutes from `now`, enforcing:
/// - `target_ts > now`
/// - `target_ts > min_after` when extending an active session/window
/// - `1 <= minutes <= max_minutes`
pub fn target_to_minutes(
    target_ts: f64,
    now: f64,
    max_minutes: u32,
    min_after: Option<f64>,
    max_label: &str,
) -> Result<u32, String> {
    if !target_ts.is_finite() || target_ts <= now {
        return Err("Choose a time in the future".into());
    }
    if let Some(after) = min_after
        && after > now
        && target_ts <= after
    {
        let until_str = format_time_fallback(after);
        return Err(format!("Choose a time after {until_str}"));
    }
    let minutes = ((target_ts - now) / 60.0).ceil();
    if !minutes.is_finite() || minutes < 1.0 {
        return Err("Choose a time in the future".into());
    }
    if minutes > max_minutes as f64 {
        return Err(format!("Choose a time within {max_label}"));
    }
    Ok(minutes as u32)
}

fn format_time_fallback(ts: f64) -> String {
    let formatted = crate::format_time(ts);
    if !formatted.is_empty() {
        return formatted;
    }
    local_time(ts)
        .map(|t| t.strftime("%H:%M").to_string())
        .unwrap_or_else(|| "the current end time".into())
}

#[cfg(test)]
mod tests;

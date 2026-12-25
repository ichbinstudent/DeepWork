//! Turns the times people choose (`HH:MM` or `YYYY-MM-DDTHH:MM`, in the time
//! zone schedules follow) into minutes from now, which is what
//! `Request::StartBlock` and `Request::Freeze` take.

use jiff::civil::Date;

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
    fn new(date: Date, hour: u8, minute: u8) -> Self {
        Self {
            year: date.year(),
            month: date.month(),
            day: date.day(),
            hour,
            minute,
        }
    }

    /// This date and time in Unix seconds.
    pub fn resolve(self) -> Result<f64, String> {
        if self.hour > 23 || self.minute > 59 {
            return Err("Choose a valid time (00:00–23:59)".into());
        }
        let date = Date::new(self.year, self.month, self.day).map_err(|_| "Choose a valid date")?;
        let time = date
            .at(self.hour as i8, self.minute as i8, 0, 0)
            .to_zoned_datetime(current_zone());
        Ok(time
            .map_err(|_| "Choose a valid local date and time")?
            .timestamp()
            .as_second() as f64)
    }

    /// The date as seen from `now`: `"Today"`, `"Tomorrow"`, or `"Mon, 22 Dec"`.
    pub fn format_date_label(self, now: f64) -> String {
        let Ok(date) = Date::new(self.year, self.month, self.day) else {
            return format!("{:04}-{:02}-{:02}", self.year, self.month, self.day);
        };
        let today = local_time(now).map(|now| now.date());
        if today == Some(date) {
            "Today".into()
        } else if today.and_then(|today| today.tomorrow().ok()) == Some(date) {
            "Tomorrow".into()
        } else {
            date.strftime("%a, %-d %b").to_string()
        }
    }
}

/// What to choose at first: `default_offset_minutes` after `now` (or after
/// `min_after`, if that's later), rounded up to whole minutes.
pub fn default_until_target(
    now: f64,
    default_offset_minutes: u32,
    min_after: Option<f64>,
) -> LocalDateTimeTarget {
    let base = min_after.unwrap_or(now).max(now);
    let rounded = ((base + default_offset_minutes.max(1) as f64 * 60.0) / 60.0).ceil() * 60.0;
    let at = local_time(rounded).unwrap_or_else(jiff::ZonedDateTime::now);
    LocalDateTimeTarget::new(at.date(), at.hour() as u8, at.minute() as u8)
}

/// The next time after `now` at which it's `hour:minute`: today or tomorrow.
pub fn next_local_occurrence(
    now: f64,
    hour: u8,
    minute: u8,
) -> Result<(LocalDateTimeTarget, f64), String> {
    let mut date = local_time(now)
        .ok_or("Current time is out of range")?
        .date();
    for _ in 0..3 {
        let target = LocalDateTimeTarget::new(date, hour, minute);
        let at = target.resolve()?;
        if at > now {
            return Ok((target, at));
        }
        date = date.tomorrow().map_err(|_| "Target date is out of range")?;
    }
    Err("Could not find a valid future local time".into())
}

/// A number written with exactly `len` digits.
fn digits<T: std::str::FromStr>(s: &str, len: usize) -> Option<T> {
    let all = s.len() == len && s.bytes().all(|b| b.is_ascii_digit());
    all.then(|| s.parse().ok()).flatten()
}

fn parse_hm(s: &str) -> Result<(u8, u8), String> {
    let parts = s
        .split_once(':')
        .and_then(|(h, m)| Some((digits(h, 2)?, digits(m, 2)?)));
    match parts {
        Some((hour, minute)) if hour <= 23 && minute <= 59 => Ok((hour, minute)),
        Some(_) => Err(format!("time “{s}” must be between 00:00 and 23:59")),
        None => Err(format!(
            "invalid time “{s}” (expected HH:MM or YYYY-MM-DDTHH:MM)"
        )),
    }
}

fn parse_ymd(s: &str) -> Result<Date, String> {
    let parts: Vec<&str> = s.split('-').collect();
    let numbers = match parts[..] {
        [y, m, d] => digits(y, 4).zip(digits(m, 2)).zip(digits(d, 2)),
        _ => None,
    };
    let ((year, month), day) =
        numbers.ok_or_else(|| format!("invalid date “{s}” (expected YYYY-MM-DDTHH:MM)"))?;
    Date::new(year, month, day).map_err(|_| format!("invalid calendar date “{s}”"))
}

/// Reads what `--until` takes: `HH:MM` (today, or tomorrow if that's over) or
/// `YYYY-MM-DDTHH:MM`.
pub fn parse_until_spec(spec: &str, now: f64) -> Result<(LocalDateTimeTarget, f64), String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("expected a time in HH:MM or YYYY-MM-DDTHH:MM format".into());
    }
    let Some((date, time)) = spec.split_once(['T', 't']) else {
        let (hour, minute) = parse_hm(spec)?;
        return next_local_occurrence(now, hour, minute);
    };
    let (date, (hour, minute)) = (parse_ymd(date)?, parse_hm(time)?);
    let target = LocalDateTimeTarget::new(date, hour, minute);
    Ok((target, target.resolve()?))
}

/// Whole minutes from `now` to `target_ts`, which must be in the future, at most
/// `max_minutes` away, and after `min_after` (where a running session ends).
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
    if let Some(after) = min_after.filter(|after| *after > now && target_ts <= *after) {
        return Err(match crate::format_time(after).as_str() {
            "" => "Choose a time after the current end time".into(),
            time => format!("Choose a time after {time}"),
        });
    }
    let minutes = ((target_ts - now) / 60.0).ceil();
    if minutes > max_minutes as f64 {
        return Err(format!("Choose a time within {max_label}"));
    }
    Ok(minutes as u32)
}

#[cfg(test)]
mod tests;

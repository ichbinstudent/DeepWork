use super::*;
use crate::model::{MAX_FREEZE_MINUTES, MAX_SESSION_MINUTES, fixed_zone};

fn ts(zone: &TimeZone, y: i16, m: i8, d: i8, h: i8, min: i8, s: i8) -> f64 {
    jiff::civil::Date::new(y, m, d)
        .unwrap()
        .at(h, min, s, 0)
        .to_zoned_datetime(zone.clone())
        .unwrap()
        .timestamp()
        .as_second() as f64
}

#[test]
fn parse_until_hm_resolves_today_when_future_and_tomorrow_when_past() {
    let zone = fixed_zone(3600); // UTC+1
    let now = ts(&zone, 2026, 6, 15, 14, 30, 15);

    // Future time today (17:00) stays on June 15.
    let (target, target_ts) = parse_until_spec_in("17:00", now, &zone).unwrap();
    assert_eq!(
        target,
        LocalDateTimeTarget {
            year: 2026,
            month: 6,
            day: 15,
            hour: 17,
            minute: 0,
        }
    );
    assert_eq!(target_ts, ts(&zone, 2026, 6, 15, 17, 0, 0));

    // Past time today (09:00) rolls over to tomorrow (June 16).
    let (target, target_ts) = parse_until_spec_in("09:00", now, &zone).unwrap();
    assert_eq!(
        target,
        LocalDateTimeTarget {
            year: 2026,
            month: 6,
            day: 16,
            hour: 9,
            minute: 0,
        }
    );
    assert_eq!(target_ts, ts(&zone, 2026, 6, 16, 9, 0, 0));

    // Current minute (14:30 when now is 14:30:15) is already past, so rolls to tomorrow.
    let (target, _) = parse_until_spec_in("14:30", now, &zone).unwrap();
    assert_eq!(target.day, 16);
}

#[test]
fn parse_until_iso_datetime_and_rejects_malformed_specs() {
    let zone = fixed_zone(-5 * 3600); // UTC-5
    let now = ts(&zone, 2026, 6, 15, 14, 30, 0);

    let (target, target_ts) = parse_until_spec_in("2026-06-18T08:15", now, &zone).unwrap();
    assert_eq!(
        target,
        LocalDateTimeTarget {
            year: 2026,
            month: 6,
            day: 18,
            hour: 8,
            minute: 15,
        }
    );
    assert_eq!(target_ts, ts(&zone, 2026, 6, 18, 8, 15, 0));

    // Lowercase 't' is also accepted.
    assert!(parse_until_spec_in("2026-06-18t08:15", now, &zone).is_ok());

    // Invalid formats and out-of-range values are rejected.
    for bad in [
        "",
        "9:00",
        "24:00",
        "12:60",
        "12:5",
        "2026-02-30T10:00",
        "2026-6-15T10:00",
        "tomorrow",
    ] {
        assert!(
            parse_until_spec_in(bad, now, &zone).is_err(),
            "expected error for {bad:?}"
        );
    }
}

#[test]
fn target_to_minutes_rounds_up_and_enforces_bounds_and_active_end() {
    let zone = fixed_zone(0);
    let now = ts(&zone, 2026, 6, 15, 10, 0, 20);

    // 10:30:00 is 29m 40s away -> rounds up to 30 minutes so unlock is at 10:30:20 (displays 10:30).
    let target = ts(&zone, 2026, 6, 15, 10, 30, 0);
    assert_eq!(
        target_to_minutes(target, now, MAX_SESSION_MINUTES, None, "30 days").unwrap(),
        30
    );

    // Past or equal timestamp is rejected.
    assert!(target_to_minutes(now, now, MAX_SESSION_MINUTES, None, "30 days").is_err());
    assert!(target_to_minutes(now - 60.0, now, MAX_SESSION_MINUTES, None, "30 days").is_err());

    // Extending an active block rejects times at or before current end time.
    let active_end = ts(&zone, 2026, 6, 15, 11, 0, 0);
    assert!(
        target_to_minutes(
            target,
            now,
            MAX_SESSION_MINUTES,
            Some(active_end),
            "30 days"
        )
        .is_err()
    );
    assert!(
        target_to_minutes(
            active_end,
            now,
            MAX_SESSION_MINUTES,
            Some(active_end),
            "30 days"
        )
        .is_err()
    );
    let later = ts(&zone, 2026, 6, 15, 11, 15, 0);
    assert_eq!(
        target_to_minutes(later, now, MAX_SESSION_MINUTES, Some(active_end), "30 days").unwrap(),
        75
    );

    // Freeze 12-hour limit (720 min) accepts exactly 12h and rejects 12h 1m.
    let exact_12h = now + MAX_FREEZE_MINUTES as f64 * 60.0;
    assert_eq!(
        target_to_minutes(exact_12h, now, MAX_FREEZE_MINUTES, None, "12 hours").unwrap(),
        MAX_FREEZE_MINUTES
    );
    let over_12h = now + (MAX_FREEZE_MINUTES as f64 + 1.0) * 60.0;
    let err = target_to_minutes(over_12h, now, MAX_FREEZE_MINUTES, None, "12 hours").unwrap_err();
    assert!(err.contains("12 hours"), "unexpected error: {err}");

    // Session 30-day limit rejects > 30 days.
    let over_30d = now + (MAX_SESSION_MINUTES as f64 + 1.0) * 60.0;
    assert!(target_to_minutes(over_30d, now, MAX_SESSION_MINUTES, None, "30 days").is_err());
}

#[test]
fn default_until_target_and_date_labels() {
    let zone = fixed_zone(0);
    let now = ts(&zone, 2026, 6, 15, 23, 45, 10);

    // Default +30m from 23:45:10 rolls into 00:16 tomorrow.
    let def = default_until_target_in(now, 30, None, &zone);
    assert_eq!(
        def,
        LocalDateTimeTarget {
            year: 2026,
            month: 6,
            day: 16,
            hour: 0,
            minute: 16,
        }
    );
    assert_eq!(def.format_date_label_in(now, &zone), "Tomorrow");

    let today = LocalDateTimeTarget {
        year: 2026,
        month: 6,
        day: 15,
        hour: 23,
        minute: 55,
    };
    assert_eq!(today.format_date_label_in(now, &zone), "Today");

    let later = LocalDateTimeTarget {
        year: 2026,
        month: 6,
        day: 20,
        hour: 9,
        minute: 0,
    };
    assert_eq!(later.format_date_label_in(now, &zone), "Sat, 20 Jun");
}

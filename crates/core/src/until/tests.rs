use super::*;
use crate::model::{MAX_FREEZE_MINUTES, MAX_SESSION_MINUTES, fixed_zone, pin_zone};
use crate::testing::rows;

/// `"15 14:30"`: a time in June 2026, in the pinned time zone.
fn at(time: &str) -> f64 {
    let time: jiff::civil::DateTime = format!("2026-06-{time}").parse().unwrap();
    time.to_zoned_datetime(current_zone())
        .unwrap()
        .timestamp()
        .as_second() as f64
}

#[test]
fn what_until_means() {
    let table = "
        # Today, or tomorrow if that's over or right now
        17:00            | 15 17:00
        09:00            | 16 09:00
        14:30            | 16 14:30
        2026-06-18T08:15 | 18 08:15
        2026-06-18t08:15 | 18 08:15
                         |
        9:00             |
        24:00            |
        12:60            |
        12:5             |
        2026-02-30T10:00 |
        2026-6-15T10:00  |
        tomorrow         |
    ";
    for offset in [3600, -5 * 3600] {
        pin_zone(fixed_zone(offset));
        for [spec, expected] in rows(table) {
            let found = parse_until_spec(spec, at("15 14:30:15"));
            assert_eq!(found.is_ok(), !expected.is_empty(), "{spec}");
            if let Ok((target, until)) = found {
                assert_eq!(
                    (until, target.resolve().unwrap()),
                    (at(expected), at(expected))
                );
                assert_eq!(
                    format!("{:02} {:02}:{:02}", target.day, target.hour, target.minute),
                    expected
                );
            }
        }
    }
}

#[test]
fn minutes_until_a_time() {
    pin_zone(fixed_zone(0));
    let now = at("15 10:00:20");
    let session =
        |until, after| target_to_minutes(until, now, MAX_SESSION_MINUTES, after, "30 days");
    // 29:40 is rounded up, so that the end shows as 10:30.
    assert_eq!(session(at("15 10:30"), None), Ok(30));
    assert!(session(now, None).is_err() && session(now - 60.0, None).is_err());
    // A running session can only get longer.
    let end = at("15 11:00");
    assert!(session(at("15 10:30"), Some(end)).is_err() && session(end, Some(end)).is_err());
    assert_eq!(session(at("15 11:15"), Some(end)), Ok(75));

    assert!(session(now + (MAX_SESSION_MINUTES + 1) as f64 * 60.0, None).is_err());
    let freeze = |minutes: u32| {
        let until = now + minutes as f64 * 60.0;
        target_to_minutes(until, now, MAX_FREEZE_MINUTES, None, "12 hours")
    };
    assert_eq!(freeze(MAX_FREEZE_MINUTES), Ok(MAX_FREEZE_MINUTES));
    assert_eq!(
        freeze(MAX_FREEZE_MINUTES + 1),
        Err("Choose a time within 12 hours".into())
    );
}

#[test]
fn suggested_time_and_names_of_days() {
    pin_zone(fixed_zone(0));
    let now = at("15 23:45:10");
    // Half an hour from now, rounded up to a minute, is tomorrow.
    let suggested = default_until_target(now, 30, None);
    let target = |day, hour, minute| LocalDateTimeTarget {
        year: 2026,
        month: 6,
        day,
        hour,
        minute,
    };
    assert_eq!(suggested, target(16, 0, 16));
    for (target, label) in [
        (suggested, "Tomorrow"),
        (target(15, 23, 55), "Today"),
        (target(20, 9, 0), "Sat, 20 Jun"),
    ] {
        assert_eq!(target.format_date_label(now), label);
    }
}

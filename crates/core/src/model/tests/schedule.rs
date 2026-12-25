use super::*;

#[test]
fn schedule_is_merged() {
    assert_eq!(
        normalize_schedule(&[[60, 120], [0, 60], [100, 200], [300, 300]]),
        [[0, 200]]
    );
    assert_eq!(
        normalize_schedule(&[[10_000, 99_999]]),
        [[10_000, WEEK_MINUTES]]
    );
}

/// Windows and next starts of schedules (in hours of the week) at some times.
#[test]
fn windows_and_next_starts() {
    let table = r#"
        # Monday 9 to 17, Tuesday 10 to 12
        [[9,17],[34,36]] | 16 08:55 |                     | 16 09:00
        [[9,17],[34,36]] | 16 09:00 | 16 09:00 - 16 17:00 | 17 10:00
        [[9,17],[34,36]] | 16 12:00 | 16 09:00 - 16 17:00 | 17 10:00
        [[9,17],[34,36]] | 16 17:00 |                     | 17 10:00
        [[9,17],[34,36]] | 17 12:00 |                     | 23 09:00
        # Ranges that touch are one window
        [[9,10],[10,12]] | 16 09:30 | 16 09:00 - 16 12:00 | 23 09:00
        # Monday 0 to 2
        [[0,2]]          | 15 23:55 |                     | 16 00:00
        # Sunday 22 to Monday 2
        [[166,168],[0,2]] | 15 21:55 |                     | 15 22:00
        [[166,168],[0,2]] | 15 22:00 | 15 22:00 - 16 02:00 | 22 22:00
        [[166,168],[0,2]] | 15 23:55 | 15 22:00 - 16 02:00 | 22 22:00
        [[166,168],[0,2]] | 16 01:00 | 15 22:00 - 16 02:00 | 22 22:00
        [[166,168],[0,2]] | 16 02:00 |                     | 22 22:00
        [[166,168],[0,2]] | 18 08:30 |                     | 22 22:00
        # The whole week always ends in a week, and never starts
        [[0,168]]        | 16 01:00 | 15 01:00 - 23 01:00 |
        []               | 16 01:00 |                     |
    "#;
    for [schedule, now, window, next] in rows(table) {
        let schedule = hours(&serde_json::from_str::<Vec<_>>(schedule).unwrap());
        let window = window
            .split_once(" - ")
            .map(|(start, end)| (at(start), at(end)));
        assert_eq!(
            schedule_window(&schedule, at(now)),
            window,
            "{schedule:?} {now}"
        );
        let next = Some(next).filter(|n| !n.is_empty()).map(at);
        let found = |inclusive| next_schedule_window(&schedule, at(now), inclusive).map(|w| w.0);
        assert_eq!(found(false), next, "{schedule:?} {now}");
        let starts_now = window.is_some_and(|w| w.0 == at(now));
        assert_eq!(
            found(true),
            if starts_now { Some(at(now)) } else { next },
            "{schedule:?} {now}"
        );
    }
    // The next window ends on Monday as well.
    let night = hours(&[[166, 168], [0, 2]]);
    assert_eq!(
        next_schedule_window(&night, at("16 03:00"), false),
        Some((at("22 22:00"), at("23 02:00")))
    );
}

/// Once pinned, a thread keeps to one zone, whatever the system's is.
#[test]
fn schedules_and_dates_follow_the_pinned_zone() {
    let now = at("16 10:00");
    let monday = hours(&[[9, 17]]);
    assert_eq!(
        schedule_window(&monday, now),
        Some((now - 3600.0, now + 7.0 * 3600.0))
    );
    assert!(!zones_differ(&TimeZone::UTC, &fixed_zone(0), now));
    // Eight hours further east it's 18:00 there: the window is over.
    let east = fixed_zone(8 * 3600);
    assert!(zones_differ(&TimeZone::UTC, &east, now));
    pin_zone(east);
    assert_eq!(schedule_window(&monday, now), None);
    assert_eq!(minute_of_week(now), 18.0 * 60.0);

    // 6:55 in UTC is five minutes before 9:00 two hours further east.
    pin_zone(fixed_zone(2 * 3600));
    let next = next_schedule_window(&monday, now - 3.0 * 3600.0 - 300.0, false).unwrap();
    assert_eq!(next.0, now - 3.0 * 3600.0);

    // 1970-01-01T11:00:00Z is three dates.
    for (hours, date) in [(-12, "1969-12-31"), (0, "1970-01-01"), (14, "1970-01-02")] {
        pin_zone(fixed_zone(hours * 3600));
        assert_eq!(today_key(11.0 * 3600.0), date);
    }

    // Sunday 1 to 4 when clocks change in New York.
    pin_zone(TimeZone::get("America/New_York").unwrap());
    for (now, date) in [
        (1_772_947_800.0, "2026-03-08"),
        (1_793_507_400.0, "2026-11-01"),
    ] {
        let window = |after: f64| schedule_window(&hours(&[[145, 148]]), now + after);
        assert_eq!(today_key(now), date);
        assert_eq!((window(0.0), window(1799.0)), (None, None));
        assert!(window(1800.0).is_some());
        // As long as a clock on the wall shows a time between 1 and 4.
        let hours = if date == "2026-03-08" { 2.0 } else { 4.0 };
        assert!(window(1800.0 + hours * 3600.0 - 1.0).is_some());
        assert_eq!(window(1800.0 + hours * 3600.0), None);
    }
}

/// `skip_until` and `schedule_paused_until` turn the weekly schedule off.
#[test]
fn skipped_and_paused_schedules() {
    let [before, nine, during, ten, eleven] =
        ["08:55", "09:00", "09:30", "10:00", "11:00"].map(|time| at(&format!("16 {time}")));
    let b = weekly(&[[9, 10], [11, 12]]);
    assert_eq!(
        with(&b, r#""schedule_enabled": false"#, "").next_sched_start(before),
        None
    );
    // A time that a skip ends at isn't skipped.
    for (off_until, next) in [
        (0.0, nine),
        (before, nine),
        (nine, nine),
        (ten, eleven),
        (eleven, eleven),
    ] {
        for field in ["skip_until", "schedule_paused_until"] {
            let b = with(&b, "", &format!(r#""{field}": {off_until}"#));
            assert_eq!(
                b.next_sched_start(before),
                Some(next),
                "{field} {off_until}"
            );
            assert_eq!(b.sched_window(during).is_none(), off_until > during);
            assert_eq!(b.enforcing(during), off_until <= during);
        }
    }
    // The later one counts, and an allowance break does neither.
    let later = eleven + 60.0;
    let b = with(
        &b,
        "",
        &format!(r#""skip_until": {later}, "schedule_paused_until": {ten}"#),
    );
    assert_eq!(b.schedule_suppressed_until(), later);
    assert_eq!(
        (b.sched_window(later - 30.0), b.sched_window(later)),
        (None, Some((eleven, eleven + 3600.0)))
    );
    let paused = with(&weekly(&[[9, 10]]), "", &format!(r#""pause_until": {ten}"#));
    assert!(paused.in_window(during) && !paused.enforcing(during));
}

#[test]
fn how_long_to_pause_a_schedule() {
    let now = at("16 10:00");
    let table = r#"
        30m              | 16 10:30
        2h               | 16 12:00
        3d               | 19 10:00
        1w               | 23 10:00
        1d12h            | 17 22:00
        2026-11-10 09:00 | 10 09:00
        2026-11-10T09:00 | 10 09:00
        2026-11-10       | 10 00:00
        17:30            | 16 17:30
        08:00            | 17 08:00
                         |
        0m               |
        not-a-date       |
    "#;
    for [text, until] in rows(table) {
        let until = Some(until).filter(|u| !u.is_empty()).map(at);
        assert_eq!(parse_schedule_pause_until(text, now).ok(), until, "{text}");
    }
}

#[test]
fn times_for_several_days() {
    const DAY: u32 = 1440;
    for (days, start, end) in [
        (&[][..], 540, 1020),
        (&[0], 1020, 1020),
        (&[0], DAY, DAY),
        (&[0], 540, 1500),
    ] {
        assert!(
            split_schedule_ranges(days, start, end).is_err(),
            "{days:?} {start} {end}"
        );
    }
    let split = |days: &[usize], start, end| {
        normalize_schedule(&split_schedule_ranges(days, start, end).unwrap())
    };
    assert_eq!(
        split(&[0, 1], 540, 1020),
        [[540, 1020], [DAY + 540, DAY + 1020]]
    );
    // Nights go on into the next day, and Sunday's into Monday.
    let nights: Vec<_> = (0..5)
        .map(|d| [d * DAY + 1320, (d + 1) * DAY + 420])
        .collect();
    assert_eq!(split(&[0, 1, 2, 3, 4], 1320, 420), nights);
    let sunday = split(&[6], 1320, 420);
    assert_eq!(sunday, [[0, 420], [6 * DAY + 1320, 7 * DAY]]);
    assert_eq!(
        schedule_window(&sunday, at("15 23:00")),
        Some((at("15 22:00"), at("16 07:00")))
    );
}

#[test]
fn date_keys() {
    for good in ["2026-01-01", "2024-02-29", "1999-12-31"] {
        assert!(is_valid_date_key(good), "{good}");
    }
    let bad = "|=1+1|+1+1|-0001-01-01|+002026-01-01|2026-2-01|2026-02-1| 2026-01-01|2026-01-01 |\
               2026-02-29|2026-13-01|2026-01-01T00:00:00";
    for bad in bad.split('|') {
        assert!(!is_valid_date_key(bad), "{bad:?}");
    }
}

#[test]
fn usage_limit_periods() {
    let table = r#"
        # Days have the key they always had
        1440  | 16 10:15 | 2026-11-16              | 16 00:00 | 17 00:00
        0     | 16 10:15 | 2026-11-16              | 16 00:00 | 17 00:00
        60    | 16 10:15 | 2026-11-16:p60:0010     | 16 10:00 | 16 11:00
        60    | 16 10:59 | 2026-11-16:p60:0010     | 16 10:00 | 16 11:00
        60    | 16 11:00 | 2026-11-16:p60:0011     | 16 11:00 | 16 12:00
        # The last one of a day ends at midnight
        1000  | 16 20:00 | 2026-11-16:p1000:0001   | 16 16:40 | 17 00:00
        # Weeks start on Mondays
        10080 | 16 10:15 | 2026-11-16:p10080       | 16 00:00 | 23 00:00
        10080 | 22 23:30 | 2026-11-16:p10080       | 16 00:00 | 23 00:00
        10080 | 23 00:05 | 2026-11-23:p10080       | 23 00:00 | 30 00:00
        1500  | 16 10:15 | 2026-11-15:p1500:19942  | 15 22:00 | 16 23:00
    "#;
    for [minutes, now, key, start, end] in rows(table) {
        let period = usage_period(at(now), minutes.parse().unwrap());
        assert_eq!(
            period,
            (key.to_string(), Some((at(start), at(end)))),
            "{minutes} {now}"
        );
    }
}

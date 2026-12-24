use super::super::schedule::next_schedule_start_from;
use super::super::*;
use super::{MON, block, ts, ts_in};

#[test]
fn schedule_is_merged() {
    assert_eq!(
        normalize_schedule(&[[60, 120], [0, 60], [100, 200], [300, 300]]),
        vec![[0, 200]]
    );
    assert_eq!(
        normalize_schedule(&[[10_000, 99_999]]),
        vec![[10_000, WEEK_MINUTES]]
    );
}

#[test]
fn schedule_window_simple() {
    // Monday 09:00-17:00
    let sched = [[9 * 60, 17 * 60]];
    let now = ts(2026, 11, MON, 10, 0);
    let (s, e) = schedule_window(&sched, now).unwrap();
    assert_eq!(s, ts(2026, 11, MON, 9, 0));
    assert_eq!(e, ts(2026, 11, MON, 17, 0));
    assert!(schedule_window(&sched, ts(2026, 11, MON, 17, 0)).is_none());
    assert!(schedule_window(&sched, ts(2026, 11, MON + 1, 10, 0)).is_none());
}

#[test]
fn schedule_window_wraps_week() {
    // Sunday 22:00 → Monday 02:00
    let sched = [[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]];
    let now = ts(2026, 11, MON, 1, 0);
    let (s, e) = schedule_window(&sched, now).unwrap();
    assert_eq!(s, ts(2026, 11, MON - 1, 22, 0));
    assert_eq!(e, ts(2026, 11, MON, 2, 0));
}

#[test]
fn full_week_schedule_has_finite_end() {
    let now = ts(2026, 11, MON, 1, 0);
    let (_, e) = schedule_window(&[[0, WEEK_MINUTES]], now).unwrap();
    assert!(e.is_finite() && e > now);
}

#[test]
fn today_key_in_uses_given_zone() {
    // 1970-01-01T11:00:00Z spans three calendar dates across UTC-12, UTC, UTC+14.
    let ts = 11.0 * 3600.0;
    assert_eq!(today_key_in(ts, &fixed_zone(-12 * 3600)), "1969-12-31");
    assert_eq!(today_key_in(ts, &fixed_zone(0)), "1970-01-01");
    assert_eq!(today_key_in(ts, &fixed_zone(14 * 3600)), "1970-01-02");
}

#[test]
fn schedules_in_other_time_zones() {
    let sched = vec![[9 * 60, 17 * 60]]; // Monday 9:00 to 17:00
    let now = ts(2026, 11, MON, 10, 0);
    let here = system_zone();
    assert_eq!(
        schedule_window_in(&sched, now, &here),
        schedule_window(&sched, now)
    );
    // Eight hours further east it's 18:00 there: the window is over.
    let east = fixed_zone(utc_offset(&here, now) + 8 * 3600);
    assert!(zones_differ(&here, &east, now));
    assert!(!zones_differ(&here, &here.clone(), now));
    assert!(schedule_window_in(&sched, now, &east).is_none());
    assert_eq!(minute_of_week_in(now, &east), 18.0 * 60.0);
}

/// Once pinned, a thread keeps to one zone, whatever the system's is.
#[test]
fn a_pinned_zone_is_used_for_schedules() {
    let now = 1_750_000_000.0;
    let other = fixed_zone(utc_offset(&system_zone(), now) + 8 * 3600);
    let m = minute_of_week_in(now, &other) as u32;
    let there = Block::new(BlockConfig {
        schedule: vec![[m.saturating_sub(30), m + 30]],
        schedule_enabled: true,
        ..Default::default()
    });
    std::thread::spawn(move || {
        assert!(!there.in_window(now));
        pin_zone(other);
        assert!(there.in_window(now));
        assert_eq!(minute_of_week(now) as u32, m);
    })
    .join()
    .unwrap();
}

#[test]
fn next_schedule_start_normal_intervals() {
    let utc = TimeZone::UTC;
    // Monday 09:00-17:00, Tuesday 10:00-12:00
    let sched = [[9 * 60, 17 * 60], [1440 + 10 * 60, 1440 + 12 * 60]];

    // Before Monday's window
    let now = ts_in(2026, 11, MON, 8, 55, &utc);
    let next = next_schedule_start_in(&sched, now, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON, 9, 0, &utc)).abs() < 1e-6);

    // Exactly at Monday 09:00 -> next start is Tuesday 10:00 (strictly after now)
    let at_start = ts_in(2026, 11, MON, 9, 0, &utc);
    let next = next_schedule_start_in(&sched, at_start, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON + 1, 10, 0, &utc)).abs() < 1e-6);

    // Inside Monday's window -> next start is Tuesday 10:00
    let inside = ts_in(2026, 11, MON, 12, 0, &utc);
    let next = next_schedule_start_in(&sched, inside, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON + 1, 10, 0, &utc)).abs() < 1e-6);

    // Empty and full-week schedules have no upcoming start
    assert!(next_schedule_start_in(&[], now, &utc).is_none());
    assert!(next_schedule_start_in(&[[0, WEEK_MINUTES]], now, &utc).is_none());
}

#[test]
fn next_schedule_start_sunday_to_monday_wraparound() {
    let utc = TimeZone::UTC;

    // Schedule starting at Monday 00:00: on Sunday 23:55, next start is 5 minutes away.
    let mon_midnight = [[0, 120]];
    let sun_2355 = ts_in(2026, 11, MON - 1, 23, 55, &utc);
    let next = next_schedule_start_in(&mon_midnight, sun_2355, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON, 0, 0, &utc)).abs() < 1e-6);

    // Merged wraparound window: Sunday 22:00 -> Monday 02:00.
    // On Sunday 21:55, next start is Sunday 22:00.
    let wrapped = [[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]];
    let sun_2155 = ts_in(2026, 11, MON - 1, 21, 55, &utc);
    let next = next_schedule_start_in(&wrapped, sun_2155, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON - 1, 22, 0, &utc)).abs() < 1e-6);

    // On Sunday 23:55 (already inside the merged window), Monday 00:00 is NOT a new start;
    // the next start is next Sunday 22:00.
    let next = next_schedule_start_in(&wrapped, sun_2355, &utc).unwrap();
    assert!((next - ts_in(2026, 11, MON + 6, 22, 0, &utc)).abs() < 1e-6);
}

#[test]
fn next_sched_start_respects_skip_until_and_enabled() {
    let utc = TimeZone::UTC;
    let mut b = block(BlockConfig {
        schedule: vec![[9 * 60, 10 * 60], [11 * 60, 12 * 60]],
        schedule_enabled: false,
        ..Default::default()
    });
    let mon_0855 = ts_in(2026, 11, MON, 8, 55, &utc);
    assert!(b.next_sched_start_in(mon_0855, &utc).is_none());

    std::sync::Arc::make_mut(&mut b.config).schedule_enabled = true;
    let mon_0900 = ts_in(2026, 11, MON, 9, 0, &utc);
    let mon_1000 = ts_in(2026, 11, MON, 10, 0, &utc);
    let mon_1100 = ts_in(2026, 11, MON, 11, 0, &utc);

    assert!((b.next_sched_start_in(mon_0855, &utc).unwrap() - mon_0900).abs() < 1e-6);

    // skip_until ending exactly at 09:00 does NOT cover 09:00.
    b.rt.skip_until = mon_0900;
    assert!((b.next_sched_start_in(mon_0855, &utc).unwrap() - mon_0900).abs() < 1e-6);

    // skip_until covering 09:00 (e.g. until 10:00) skips to 11:00.
    b.rt.skip_until = mon_1000;
    assert!((b.next_sched_start_in(mon_0855, &utc).unwrap() - mon_1100).abs() < 1e-6);

    // skip_until ending exactly at 11:00 still returns 11:00.
    b.rt.skip_until = mon_1100;
    assert!((b.next_sched_start_in(mon_0855, &utc).unwrap() - mon_1100).abs() < 1e-6);
}

#[test]
fn next_schedule_start_respects_timezone_boundaries() {
    let utc = TimeZone::UTC;
    let plus2 = fixed_zone(2 * 3600);
    // Monday 09:00-10:00 in local time.
    let sched = [[9 * 60, 10 * 60]];
    // Instant is Monday 06:55 UTC = Monday 08:55 UTC+2.
    let now = ts_in(2026, 11, MON, 6, 55, &utc);

    let next_utc = next_schedule_start_in(&sched, now, &utc).unwrap();
    let next_plus2 = next_schedule_start_in(&sched, now, &plus2).unwrap();

    // In UTC, 09:00 is 2h05m away; in UTC+2, 09:00 is 5m away.
    assert!(((next_utc - now) - (2.0 * 3600.0 + 300.0)).abs() < 1e-6);
    assert!(((next_plus2 - now) - 300.0).abs() < 1e-6);
}

#[test]
fn compiled_schedule_matches_uncompiled_across_edge_cases() {
    let utc = TimeZone::UTC;
    let schedules: &[Vec<[u32; 2]>] = &[
        vec![],
        vec![[9 * 60, 17 * 60]],
        // Multi-range with touching ranges that merge.
        vec![
            [9 * 60, 10 * 60],
            [10 * 60, 12 * 60],
            [14 * 60, 16 * 60],
            [2 * 1440 + 8 * 60, 2 * 1440 + 9 * 60],
        ],
        // Sunday 22:00 -> Monday 02:00 wrap.
        vec![[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]],
        // Full-week rolling horizon.
        vec![[0, WEEK_MINUTES]],
    ];

    let sample_times = [
        ts_in(2026, 11, MON - 1, 21, 59, &utc),
        ts_in(2026, 11, MON - 1, 22, 0, &utc),
        ts_in(2026, 11, MON - 1, 23, 59, &utc),
        ts_in(2026, 11, MON, 0, 0, &utc),
        ts_in(2026, 11, MON, 1, 0, &utc),
        ts_in(2026, 11, MON, 2, 0, &utc),
        ts_in(2026, 11, MON, 8, 59, &utc),
        ts_in(2026, 11, MON, 9, 0, &utc),
        ts_in(2026, 11, MON, 10, 0, &utc),
        ts_in(2026, 11, MON, 12, 0, &utc),
        ts_in(2026, 11, MON, 14, 0, &utc),
        ts_in(2026, 11, MON, 16, 0, &utc),
        ts_in(2026, 11, MON, 17, 0, &utc),
        ts_in(2026, 11, MON + 2, 8, 30, &utc),
    ];

    for sched in schedules {
        let before_compile = schedule_compile_count();
        let compiled = CompiledSchedule::new(sched);
        assert_eq!(schedule_compile_count(), before_compile + 1);
        assert_eq!(compiled.is_empty(), sched.is_empty());

        for &t in &sample_times {
            let mow = minute_of_week_in(t, &utc);

            // Queries on CompiledSchedule must never trigger recompilation.
            let c0 = schedule_compile_count();
            let got_w_mow = compiled.window_at_mow(t, mow);
            let got_w_in = compiled.window_in(t, &utc);
            let got_next_excl = compiled.next_start_at_mow(t, mow, false);
            let got_next_incl = compiled.next_start_at_mow(t, mow, true);
            let got_next_excl_in = compiled.next_start_from_in(t, false, &utc);
            let got_next_incl_in = compiled.next_start_from_in(t, true, &utc);
            assert_eq!(schedule_compile_count(), c0);

            assert_eq!(got_w_mow, got_w_in);
            assert_eq!(got_w_mow, schedule_window_in(sched, t, &utc));
            assert_eq!(got_next_excl, got_next_excl_in);
            assert_eq!(got_next_incl, got_next_incl_in);
            assert_eq!(
                got_next_excl,
                next_schedule_start_from(sched, t, false, &utc)
            );
            assert_eq!(
                got_next_incl,
                next_schedule_start_from(sched, t, true, &utc)
            );
        }
    }
}

#[test]
fn compiled_schedule_handles_skip_until_and_dst_transitions() {
    let utc = TimeZone::UTC;
    let mut b = block(BlockConfig {
        schedule: vec![[9 * 60, 10 * 60], [11 * 60, 12 * 60]],
        schedule_enabled: true,
        ..Default::default()
    });
    let compiled = CompiledSchedule::new(&b.config.schedule);
    let mon_0855 = ts_in(2026, 11, MON, 8, 55, &utc);
    let mon_0900 = ts_in(2026, 11, MON, 9, 0, &utc);
    let mon_1000 = ts_in(2026, 11, MON, 10, 0, &utc);
    let mon_1100 = ts_in(2026, 11, MON, 11, 0, &utc);
    let mow_0855 = minute_of_week_in(mon_0855, &utc);

    for skip in [0.0, mon_0855, mon_0900, mon_1000, mon_1100] {
        b.rt.skip_until = skip;
        let expected = b.next_sched_start_in(mon_0855, &utc);
        let c0 = schedule_compile_count();
        assert_eq!(
            b.next_sched_start_at(mon_0855, &compiled, mow_0855, &utc),
            expected
        );
        assert_eq!(
            b.next_sched_start_compiled_in(mon_0855, &compiled, &utc),
            expected
        );
        assert_eq!(schedule_compile_count(), c0);
    }

    // DST spring-forward (2026-03-08) and fall-back (2026-11-01) in America/New_York.
    let ny = TimeZone::get("America/New_York").unwrap();
    // Sunday 01:00-04:00 local time.
    let dst_sched = [[6 * 1440 + 60, 6 * 1440 + 4 * 60]];
    let compiled_dst = CompiledSchedule::new(&dst_sched);
    let spring_base = jiff::civil::date(2026, 3, 8)
        .at(0, 30, 0, 0)
        .to_zoned_datetime(ny.clone())
        .unwrap()
        .timestamp()
        .as_second() as f64;
    let fall_base = jiff::civil::date(2026, 11, 1)
        .at(0, 30, 0, 0)
        .to_zoned_datetime(ny.clone())
        .unwrap()
        .timestamp()
        .as_second() as f64;

    for base in [spring_base, fall_base] {
        for half_hour in 0..=8 {
            let t = base + half_hour as f64 * 1800.0;
            let mow = minute_of_week_in(t, &ny);
            assert_eq!(
                compiled_dst.window_at_mow(t, mow),
                schedule_window_in(&dst_sched, t, &ny)
            );
            assert_eq!(
                compiled_dst.next_start_at_mow(t, mow, false),
                next_schedule_start_in(&dst_sched, t, &ny)
            );
        }
    }
}

#[test]
fn schedule_paused_until_suppresses_windows_and_next_start() {
    let utc = TimeZone::UTC;
    let mut b = block(BlockConfig {
        schedule: vec![[9 * 60, 10 * 60], [11 * 60, 12 * 60]],
        schedule_enabled: true,
        ..Default::default()
    });
    let compiled = CompiledSchedule::new(&b.config.schedule);
    let mon_0855 = ts_in(2026, 11, MON, 8, 55, &utc);
    let mon_0930 = ts_in(2026, 11, MON, 9, 30, &utc);
    let mon_1000 = ts_in(2026, 11, MON, 10, 0, &utc);
    let mon_1100 = ts_in(2026, 11, MON, 11, 0, &utc);

    // Pause until 10:00 suppresses the 09:00-10:00 window and advances next start to 11:00.
    b.rt.schedule_paused_until = mon_1000;
    assert!(b.sched_window_in(mon_0930, &utc).is_none());
    assert!(
        b.sched_window_at(mon_0930, &compiled, minute_of_week_in(mon_0930, &utc))
            .is_none()
    );
    assert_eq!(b.next_sched_start_in(mon_0855, &utc), Some(mon_1100));
    assert_eq!(
        b.next_sched_start_at(mon_0855, &compiled, minute_of_week_in(mon_0855, &utc), &utc),
        Some(mon_1100)
    );
    assert_eq!(
        b.next_sched_start_compiled_in(mon_0855, &compiled, &utc),
        Some(mon_1100)
    );

    // Effective suppression is max(skip_until, schedule_paused_until).
    b.rt.skip_until = mon_1100 + 60.0;
    assert_eq!(b.schedule_suppressed_until(), mon_1100 + 60.0);
    assert!(b.sched_window_in(mon_1100 + 30.0, &utc).is_none());

    // Allowance pause_until does not affect schedule suppression.
    b.rt.skip_until = 0.0;
    b.rt.schedule_paused_until = 0.0;
    b.rt.pause_until = mon_1000;
    assert!(b.sched_window_in(mon_0930, &utc).is_some());
}

#[test]
fn parse_schedule_pause_until_supports_durations_and_datetimes() {
    let utc = TimeZone::UTC;
    let now = ts_in(2026, 11, MON, 10, 0, &utc);

    assert_eq!(
        parse_schedule_pause_until_in("30m", now, &utc).unwrap(),
        now + 1800.0
    );
    assert_eq!(
        parse_schedule_pause_until_in("2h", now, &utc).unwrap(),
        now + 7200.0
    );
    assert_eq!(
        parse_schedule_pause_until_in("3d", now, &utc).unwrap(),
        now + 3.0 * DAY
    );
    assert_eq!(
        parse_schedule_pause_until_in("1w", now, &utc).unwrap(),
        now + 7.0 * DAY
    );
    assert_eq!(
        parse_schedule_pause_until_in("1d12h", now, &utc).unwrap(),
        now + DAY + 12.0 * 3600.0
    );
    assert_eq!(
        parse_schedule_pause_until_in("2026-11-10 09:00", now, &utc).unwrap(),
        ts_in(2026, 11, 10, 9, 0, &utc)
    );
    assert_eq!(
        parse_schedule_pause_until_in("2026-11-10T09:00", now, &utc).unwrap(),
        ts_in(2026, 11, 10, 9, 0, &utc)
    );
    assert_eq!(
        parse_schedule_pause_until_in("2026-11-10", now, &utc).unwrap(),
        ts_in(2026, 11, 10, 0, 0, &utc)
    );
    // HH:MM later today stays today; earlier HH:MM rolls to tomorrow.
    assert_eq!(
        parse_schedule_pause_until_in("17:30", now, &utc).unwrap(),
        ts_in(2026, 11, MON, 17, 30, &utc)
    );
    assert_eq!(
        parse_schedule_pause_until_in("08:00", now, &utc).unwrap(),
        ts_in(2026, 11, MON + 1, 8, 0, &utc)
    );
    assert!(parse_schedule_pause_until_in("", now, &utc).is_err());
    assert!(parse_schedule_pause_until_in("0m", now, &utc).is_err());
    assert!(parse_schedule_pause_until_in("not-a-date", now, &utc).is_err());
}

#[test]
fn split_schedule_ranges_handles_overnight_wraparound_and_validation() {
    assert!(split_schedule_ranges(&[], 540, 1020).is_err());
    assert!(split_schedule_ranges(&[0], 1020, 1020).is_err());
    assert!(split_schedule_ranges(&[0], 1440, 1440).is_err());
    assert!(split_schedule_ranges(&[0], 540, 1500).is_err());

    // Same-day range.
    assert_eq!(
        split_schedule_ranges(&[0, 1], 540, 1020).unwrap(),
        vec![[540, 1020], [1440 + 540, 1440 + 1020]]
    );

    // Mon-Fri 22:00 to 07:00 splits across adjacent days and normalizes into contiguous overnight spans.
    let weekday_overnight =
        normalize_schedule(&split_schedule_ranges(&[0, 1, 2, 3, 4], 1320, 420).unwrap());
    assert_eq!(
        weekday_overnight,
        vec![
            [1320, 1440 + 420],
            [1440 + 1320, 2 * 1440 + 420],
            [2 * 1440 + 1320, 3 * 1440 + 420],
            [3 * 1440 + 1320, 4 * 1440 + 420],
            [4 * 1440 + 1320, 5 * 1440 + 420],
        ]
    );

    // Sunday 22:00 to Monday 07:00 wraps Sunday -> Monday and merges in CompiledSchedule.
    let sun_overnight = normalize_schedule(&split_schedule_ranges(&[6], 1320, 420).unwrap());
    assert_eq!(sun_overnight, vec![[0, 420], [6 * 1440 + 1320, 7 * 1440]]);

    let utc = TimeZone::UTC;
    let sun_2300 = ts_in(2026, 11, MON - 1, 23, 0, &utc);
    let sun_2200 = ts_in(2026, 11, MON - 1, 22, 0, &utc);
    let mon_0700 = ts_in(2026, 11, MON, 7, 0, &utc);
    let (w_start, w_end) = schedule_window_in(&sun_overnight, sun_2300, &utc).unwrap();
    assert!((w_start - sun_2200).abs() < 1e-6);
    assert!((w_end - mon_0700).abs() < 1e-6);
}

#[test]
fn is_valid_date_key_enforces_canonical_yyyy_mm_dd() {
    assert!(is_valid_date_key("2026-01-01"));
    assert!(is_valid_date_key("2024-02-29")); // leap year
    assert!(is_valid_date_key("1999-12-31"));

    assert!(!is_valid_date_key(""));
    assert!(!is_valid_date_key("=1+1"));
    assert!(!is_valid_date_key("+1+1"));
    assert!(!is_valid_date_key("-0001-01-01"));
    assert!(!is_valid_date_key("+002026-01-01"));
    assert!(!is_valid_date_key("2026-2-01"));
    assert!(!is_valid_date_key("2026-02-1"));
    assert!(!is_valid_date_key(" 2026-01-01"));
    assert!(!is_valid_date_key("2026-01-01 "));
    assert!(!is_valid_date_key("2026-02-29")); // non-leap year
    assert!(!is_valid_date_key("2026-13-01"));
    assert!(!is_valid_date_key("2026-01-01T00:00:00"));
}

#[test]
fn usage_period_key_and_bounds_cover_daily_hourly_subdaily_and_weekly() {
    let utc = TimeZone::UTC;
    // Monday 2026-11-02 10:15 UTC
    let t1 = ts_in(2026, 11, MON, 10, 15, &utc);
    let t2 = ts_in(2026, 11, MON, 10, 59, &utc);
    let t3 = ts_in(2026, 11, MON, 11, 0, &utc);

    // Daily (1440m) preserves legacy YYYY-MM-DD key.
    assert_eq!(usage_period_key_in(t1, 1440, &utc), today_key_in(t1, &utc));
    assert_eq!(usage_period_key_in(t1, 0, &utc), today_key_in(t1, &utc));
    let (d_start, d_end) = usage_period_bounds_in(t1, 1440, &utc).unwrap();
    assert_eq!((d_start, d_end), local_day_bounds_in(t1, &utc).unwrap());

    // Hourly (60m): 10:15 and 10:59 share bucket 0010; 11:00 rolls over to bucket 0011.
    let k1 = usage_period_key_in(t1, 60, &utc);
    let k2 = usage_period_key_in(t2, 60, &utc);
    let k3 = usage_period_key_in(t3, 60, &utc);
    assert_eq!(k1, k2);
    assert_ne!(k1, k3);
    assert!(k1.ends_with(":p60:0010"), "unexpected key {k1}");
    assert!(k3.ends_with(":p60:0011"), "unexpected key {k3}");

    let (h_start, h_end) = usage_period_bounds_in(t1, 60, &utc).unwrap();
    assert!((h_start - ts_in(2026, 11, MON, 10, 0, &utc)).abs() < 1e-6);
    assert!((h_end - ts_in(2026, 11, MON, 11, 0, &utc)).abs() < 1e-6);

    // Multi-day weekly (10080m): Monday and Sunday of the same week share the same Monday-aligned key.
    let sun = ts_in(2026, 11, MON + 6, 23, 30, &utc);
    let next_mon = ts_in(2026, 11, MON + 7, 0, 5, &utc);
    let wk1 = usage_period_key_in(t1, 10_080, &utc);
    let wk2 = usage_period_key_in(sun, 10_080, &utc);
    let wk3 = usage_period_key_in(next_mon, 10_080, &utc);
    assert_eq!(wk1, wk2);
    assert_ne!(wk1, wk3);
    let (w_start, w_end) = usage_period_bounds_in(t1, 10_080, &utc).unwrap();
    assert!((w_start - ts_in(2026, 11, MON, 0, 0, &utc)).abs() < 1e-6);
    assert!((w_end - ts_in(2026, 11, MON + 7, 0, 0, &utc)).abs() < 1e-6);
}

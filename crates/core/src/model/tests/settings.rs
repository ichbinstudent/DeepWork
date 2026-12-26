use super::*;

fn settings(json: &str) -> Settings {
    serde_json::from_str(&format!("{{{json}}}")).unwrap()
}

#[test]
fn older_files_have_defaults() {
    let expected = Settings {
        block_doh: false,
        https_filter: true,
        warning_minutes: vec![5, 1],
        freeze_schedule: vec![],
        freeze_schedule_enabled: false,
        block_message: String::new(),
        block_quotes: vec![],
        redirect_url: String::new(),
        idle_timeout_minutes: 3,
        foreground_app_metering: true,
        streak_goal_minutes: 10,
        coach_strictness: crate::coach::CoachStrictness::Normal,
    };
    assert_eq!(
        settings(r#""block_doh": false, "https_filter": true"#),
        expected
    );
    assert_eq!(settings(r#""warning_minutes": []"#).warning_minutes, [0; 0]);
    // What is usual isn't written, so that the status stays small.
    let write = |s: &Settings| serde_json::to_string(s).unwrap();
    for (field, other) in [
        ("streak_goal_minutes", "30"),
        ("coach_strictness", r#""strict""#),
    ] {
        assert!(!write(&expected).contains(field), "{field}");
        let changed = format!(r#""{field}":{other}"#);
        assert!(write(&settings(&changed)).contains(&changed), "{field}");
    }
}

#[test]
fn warning_minutes() {
    assert_eq!(
        validate_warning_minutes(&[1, 5, 5, 10]).unwrap(),
        [10, 5, 1]
    );
    assert_eq!(parse_warning_minutes(" 1 , 15, 5, 5 ").unwrap(), [15, 5, 1]);
    assert_eq!(parse_warning_minutes("   ").unwrap(), [0; 0]);
    assert_eq!(format_warning_minutes(&[15, 5, 1]), "15, 5, 1");
    assert_eq!(format_warning_minutes(&[]), "");
    for bad in [
        "0",
        "61",
        "1, 2, 3, 4, 5, 6",
        "abc",
        "-5",
        "5,,1",
        "5,",
        "0, 5",
        "65",
    ] {
        assert!(parse_warning_minutes(bad).is_err(), "{bad}");
    }
}

#[test]
fn numbers_have_limits() {
    for (field, min, max) in [
        ("idle_timeout_minutes", 0, MAX_IDLE_TIMEOUT_MINUTES),
        ("streak_goal_minutes", 1, 1440),
    ] {
        let valid = |n: u32| validate_settings(settings(&format!(r#""{field}": {n}"#))).is_ok();
        assert!(valid(min) && valid(max) && !valid(max + 1), "{field}");
        assert!(min == 0 || !valid(min - 1), "{field}");
    }
}

/// At most 12 hours at a time, with at least half an hour in between.
#[test]
fn freeze_schedules_have_limits() {
    const END: u32 = WEEK_MINUTES;
    let nights: Vec<_> = (0..7)
        .flat_map(|d| [[d * 24, d * 24 + 7], [d * 24 + 23, (d + 1) * 24]])
        .collect();
    assert_eq!(validate_freeze_schedule(&hours(&nights)).unwrap().len(), 8);
    for (ranges, ok) in [
        (&[][..], true),
        (&[[0, 720], [750, 1470]], true),
        (&[[0, 721]], false),
        // From Sunday to Monday: 13 hours, 12 hours, and a gap of 20 minutes
        (&[[0, 420], [END - 360, END]], false),
        (&[[0, 360], [END - 360, END]], true),
        (&[[10, 120], [END - 120, END - 10]], false),
        (&[[0, END]], false),
        (&[[60, 120], [140, 200]], false),
    ] {
        assert_eq!(validate_freeze_schedule(ranges).is_ok(), ok, "{ranges:?}");
    }
}

/// What makes blocking weaker when it changes from the first to the second.
#[test]
fn weaker_settings() {
    let table = r#"
        "block_doh": true                | "block_doh": false                | turn off encrypted DNS blocking
        "https_filter": true             | "https_filter": false             | turn off HTTPS filtering
        "idle_timeout_minutes": 0        | "idle_timeout_minutes": 5         | enable the idle timeout
        "idle_timeout_minutes": 3        | "idle_timeout_minutes": 1         | shorten the idle timeout
        "idle_timeout_minutes": 3        | "idle_timeout_minutes": 10        |
        "idle_timeout_minutes": 3        | "idle_timeout_minutes": 0         |
        "foreground_app_metering": false | "foreground_app_metering": true   | turn on foreground-only app metering
        "foreground_app_metering": true  | "foreground_app_metering": false  |
        "block_message": "a"             | "block_message": "b"              | change the block message
        "block_quotes": ["a"]            | "block_quotes": []                | change the block quotes
        "redirect_url": ""               | "redirect_url": "https://a.org"   | change the redirect URL
        "warning_minutes": [5]           | "warning_minutes": []             |
        "coach_strictness": "strict"     | "coach_strictness": "lenient"     |
    "#;
    for [old, new, weaker] in rows(table) {
        assert_eq!(
            settings_weakening(&settings(old), &settings(new)).join(", "),
            weaker,
            "{old} {new}"
        );
    }
}

#[test]
fn weaker_freeze_schedules() {
    let schedule = |on: bool, ranges: &[[u32; 2]]| make!(Settings, freeze_schedule_enabled: on, freeze_schedule: ranges.to_vec());
    let old = schedule(true, &[[60, 120]]);
    for (new, weaker) in [
        (
            schedule(false, &[[60, 120]]),
            &["turn off the freeze schedule"][..],
        ),
        (
            schedule(true, &[[60, 90]]),
            &["remove scheduled freeze time"],
        ),
        (schedule(true, &[[60, 180]]), &[]),
    ] {
        assert_eq!(freeze_schedule_weakening(&old, &new), weaker);
    }
    let off = schedule(false, &[[60, 120]]);
    assert!(freeze_schedule_weakening(&off, &schedule(false, &[])).is_empty());
}

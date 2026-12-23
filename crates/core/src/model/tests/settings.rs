use super::super::*;

#[test]
fn warning_minutes_validation_parsing_and_serde() {
    assert_eq!(Settings::default().warning_minutes, vec![5, 1]);

    // Backward compatibility: older JSON without warning_minutes uses default [5, 1].
    let legacy: Settings =
        serde_json::from_str(r#"{"block_doh":false,"https_filter":true}"#).unwrap();
    assert!(!legacy.block_doh);
    assert!(legacy.https_filter);
    assert_eq!(legacy.warning_minutes, vec![5, 1]);

    // Explicit empty array disables warnings.
    let disabled: Settings =
        serde_json::from_str(r#"{"block_doh":true,"https_filter":false,"warning_minutes":[]}"#)
            .unwrap();
    assert!(disabled.warning_minutes.is_empty());

    // Normalization: deduplicated and sorted descending.
    assert_eq!(
        validate_warning_minutes(&[1, 5, 5, 10]).unwrap(),
        vec![10, 5, 1]
    );
    assert_eq!(validate_warning_minutes(&[]).unwrap(), Vec::<u32>::new());
    assert_eq!(
        parse_warning_minutes(" 1 , 15, 5, 5 ").unwrap(),
        vec![15, 5, 1]
    );
    assert_eq!(parse_warning_minutes("   ").unwrap(), Vec::<u32>::new());
    assert_eq!(format_warning_minutes(&[15, 5, 1]), "15, 5, 1");
    assert_eq!(format_warning_minutes(&[]), "");

    // Invalid inputs rejected.
    assert!(validate_warning_minutes(&[0]).is_err());
    assert!(validate_warning_minutes(&[61]).is_err());
    assert!(validate_warning_minutes(&[1, 2, 3, 4, 5, 6]).is_err());
    assert!(parse_warning_minutes("abc").is_err());
    assert!(parse_warning_minutes("-5").is_err());
    assert!(parse_warning_minutes("5,,1").is_err());
    assert!(parse_warning_minutes("5,").is_err());
    assert!(parse_warning_minutes("0, 5").is_err());
    assert!(parse_warning_minutes("65").is_err());
    assert!(parse_warning_minutes("1, 2, 3, 4, 5, 6").is_err());

    // Changing warning_minutes is never considered weakening.
    let old = Settings::default();
    let new = Settings {
        warning_minutes: vec![],
        ..old.clone()
    };
    assert!(settings_weakening(&old, &new).is_empty());
}

#[test]
fn freeze_schedule_serde_defaults_and_validation() {
    // Legacy JSON without freeze schedule fields defaults to empty + disabled.
    let legacy: Settings = serde_json::from_str(r#"{"block_doh":true}"#).unwrap();
    assert!(legacy.freeze_schedule.is_empty());
    assert!(!legacy.freeze_schedule_enabled);

    // Valid overnight bedtime schedule (23:00-07:00 every night, 8h windows, 16h gaps).
    let mut bedtime = Vec::new();
    for d in 0..7 {
        bedtime.push([d * 1440 + 23 * 60, (d + 1) * 1440]);
        bedtime.push([d * 1440, d * 1440 + 7 * 60]);
    }
    let normalized = validate_freeze_schedule(&bedtime).unwrap();
    assert!(!normalized.is_empty());

    // Exact 12-hour window with 30-minute gap is valid.
    assert!(validate_freeze_schedule(&[[0, 720], [750, 1470]]).is_ok());

    // Continuous window > 12 hours is rejected.
    assert!(validate_freeze_schedule(&[[0, 721]]).is_err());

    // Wrap-around continuous window > 12 hours (Sun 18:00 -> Mon 07:00 = 13h) is rejected.
    assert!(validate_freeze_schedule(&[[0, 420], [WEEK_MINUTES - 360, WEEK_MINUTES]]).is_err());

    // Wrap-around continuous window == 12 hours (Sun 18:00 -> Mon 06:00) is allowed.
    assert!(validate_freeze_schedule(&[[0, 360], [WEEK_MINUTES - 360, WEEK_MINUTES]]).is_ok());

    // Full-week lockout is rejected.
    assert!(validate_freeze_schedule(&[[0, WEEK_MINUTES]]).is_err());

    // Gap < 30 minutes between consecutive windows is rejected.
    assert!(validate_freeze_schedule(&[[60, 120], [140, 200]]).is_err());

    // Wrap-around gap < 30 minutes is rejected.
    assert!(
        validate_freeze_schedule(&[[10, 120], [WEEK_MINUTES - 120, WEEK_MINUTES - 10]]).is_err()
    );
}

#[test]
fn freeze_schedule_weakening_rules() {
    let old = Settings {
        freeze_schedule_enabled: true,
        freeze_schedule: vec![[60, 120]],
        ..Settings::default()
    };
    // Disabling an enabled freeze schedule is weakening.
    let disabled = Settings {
        freeze_schedule_enabled: false,
        ..old.clone()
    };
    assert!(!freeze_schedule_weakening(&old, &disabled).is_empty());

    // Shrinking or clearing an enabled freeze schedule is weakening.
    let shrunk = Settings {
        freeze_schedule: vec![[60, 90]],
        ..old.clone()
    };
    assert!(!freeze_schedule_weakening(&old, &shrunk).is_empty());

    // Expanding an enabled freeze schedule is NOT weakening.
    let expanded = Settings {
        freeze_schedule: vec![[60, 180]],
        ..old.clone()
    };
    assert!(freeze_schedule_weakening(&old, &expanded).is_empty());

    // When disabled, changing the schedule is NOT weakening.
    let old_off = Settings {
        freeze_schedule_enabled: false,
        freeze_schedule: vec![[60, 120]],
        ..Settings::default()
    };
    let cleared = Settings {
        freeze_schedule_enabled: false,
        freeze_schedule: vec![],
        ..old_off.clone()
    };
    assert!(freeze_schedule_weakening(&old_off, &cleared).is_empty());
}

#[test]
fn idle_timeout_and_foreground_metering_defaults_serde_and_validation() {
    let defaults = Settings::default();
    assert_eq!(defaults.idle_timeout_minutes, DEFAULT_IDLE_TIMEOUT_MINUTES);
    assert_eq!(defaults.idle_timeout_minutes, 3);
    assert!(defaults.foreground_app_metering);

    // Backward compatibility: legacy JSON without new fields preserves defaults.
    let legacy: Settings = serde_json::from_str(r#"{"block_doh":true}"#).unwrap();
    assert_eq!(legacy.idle_timeout_minutes, 3);
    assert!(legacy.foreground_app_metering);

    // Explicit 0 disables idle pause; max is accepted; above max is rejected.
    assert!(
        validate_settings(Settings {
            idle_timeout_minutes: 0,
            ..Settings::default()
        })
        .is_ok()
    );
    assert!(
        validate_settings(Settings {
            idle_timeout_minutes: MAX_IDLE_TIMEOUT_MINUTES,
            ..Settings::default()
        })
        .is_ok()
    );
    assert!(
        validate_settings(Settings {
            idle_timeout_minutes: MAX_IDLE_TIMEOUT_MINUTES + 1,
            ..Settings::default()
        })
        .is_err()
    );

    // Strengthening activity gating settings (disabling idle pause, lengthening
    // idle timeout, turning off foreground-only app metering) is NOT weakening.
    let stricter = Settings {
        idle_timeout_minutes: 0,
        foreground_app_metering: false,
        ..defaults.clone()
    };
    assert!(settings_weakening(&defaults, &stricter).is_empty());
    let longer_idle = Settings {
        idle_timeout_minutes: 10,
        ..defaults.clone()
    };
    assert!(settings_weakening(&defaults, &longer_idle).is_empty());

    // Enabling idle timeout from 0, shortening a positive idle timeout, or
    // enabling foreground-only app metering ARE weakening.
    let enabled_idle = Settings {
        idle_timeout_minutes: 5,
        ..stricter.clone()
    };
    assert_eq!(
        settings_weakening(&stricter, &enabled_idle),
        vec!["enable the idle timeout"]
    );
    let shorter_idle = Settings {
        idle_timeout_minutes: 1,
        ..defaults.clone()
    };
    assert_eq!(
        settings_weakening(&defaults, &shorter_idle),
        vec!["shorten the idle timeout"]
    );
    let enabled_foreground = Settings {
        foreground_app_metering: true,
        ..stricter.clone()
    };
    assert_eq!(
        settings_weakening(&stricter, &enabled_foreground),
        vec!["turn on foreground-only app metering"]
    );
}

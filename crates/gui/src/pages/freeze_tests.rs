use super::*;
use deepwork_core::model::{WEEK_MINUTES, minute_of_week_in, system_zone};

#[test]
fn freeze_presets_pass_validation() {
    assert!(validate_freeze_schedule(&bedtime_daily_ranges()).is_ok());
    assert!(validate_freeze_schedule(&weeknights_ranges()).is_ok());
    assert!(validate_freeze_schedule(&lunch_weekdays_ranges()).is_ok());
}

#[test]
fn next_freeze_display_handles_disabled_imminent_and_skipped_states() {
    let now = (1_800_000_000.0_f64 / 60.0).floor() * 60.0;
    let m = minute_of_week_in(now, &system_zone()).floor() as u32;
    assert!(m + 240 <= WEEK_MINUTES);

    let settings = Settings {
        freeze_schedule: vec![[m + 15, m + 75], [m + 180, m + 240]],
        freeze_schedule_enabled: true,
        ..Settings::default()
    };

    // Disabled / unsupported / already frozen -> None.
    assert!(next_freeze_display(&settings, 0.0, now, true, true).is_none());
    assert!(next_freeze_display(&settings, 0.0, now, false, false).is_none());
    let mut off = settings.clone();
    off.freeze_schedule_enabled = false;
    assert!(next_freeze_display(&off, 0.0, now, false, true).is_none());

    // Imminent upcoming window (15 min away <= 60 min): can_skip + imminent.
    let imminent = next_freeze_display(&settings, 0.0, now, false, true).unwrap();
    assert_eq!(imminent.title, "Scheduled freeze starting soon");
    assert!(imminent.can_skip);
    assert!(imminent.imminent);

    // Skipped upcoming window: can_skip = false, shows skipped state.
    let skip_until = now + 75.0 * 60.0;
    let skipped = next_freeze_display(&settings, skip_until, now, false, true).unwrap();
    assert_eq!(skipped.title, "Next freeze skipped");
    assert!(!skipped.can_skip);
    assert!(!skipped.imminent);
    assert!(skipped.subtitle.contains("Skipped until"));
}

use super::state::{
    RemoteSync, SaveStart, ScheduleDraftState, bedtime_daily_ranges, lunch_weekdays_ranges,
    next_freeze_display, weeknights_ranges,
};
use deepwork_core::model::{
    Settings, WEEK_MINUTES, minute_of_week_in, system_zone, validate_freeze_schedule,
};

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

#[test]
fn schedule_draft_tracks_preset_grid_and_switch_dirty_state() {
    let mut state = ScheduleDraftState::new();
    assert!(!state.is_dirty());
    assert!(!state.can_save_or_reset());

    // Loading a preset normalizes ranges and marks the draft dirty.
    let preset = lunch_weekdays_ranges();
    let applied = state.apply_preset(&preset);
    assert_eq!(applied, preset);
    assert!(state.is_dirty());
    assert!(state.can_save_or_reset());

    // Clearing back to the saved empty schedule clears dirty.
    let cleared = state.apply_preset(&[]);
    assert!(cleared.is_empty());
    assert!(!state.is_dirty());
    assert!(!state.can_save_or_reset());

    // Unnormalized grid input triggers re-sync and marks dirty.
    let resync = state.apply_grid_change(&[[60, 120], [90, 150]]);
    assert_eq!(resync, Some(vec![[60, 150]]));
    assert_eq!(state.draft_ranges(), &[[60, 150]]);
    assert!(state.is_dirty());

    // Already-normalized grid input does not request a redundant grid write.
    assert_eq!(state.apply_grid_change(&[[60, 150]]), None);

    // Switch changes are suppressed while syncing, applied otherwise.
    state.set_syncing(true);
    assert!(!state.set_draft_enabled(true));
    assert!(!state.draft_enabled());
    state.set_syncing(false);
    assert!(state.set_draft_enabled(true));
    assert!(state.draft_enabled());
    assert!(state.is_dirty());
}

#[test]
fn schedule_draft_reset_restores_saved_state() {
    let mut state = ScheduleDraftState::new();
    let saved = lunch_weekdays_ranges();
    assert_eq!(
        state.reconcile_remote(&saved, true),
        RemoteSync::UpdatedClean
    );
    assert!(!state.is_dirty());

    state.apply_preset(&weeknights_ranges());
    assert!(state.set_draft_enabled(false));
    assert!(state.is_dirty());

    let (restored_ranges, restored_enabled) = state.reset();
    assert_eq!(restored_ranges, saved);
    assert!(restored_enabled);
    assert_eq!(state.draft_ranges(), saved.as_slice());
    assert!(state.draft_enabled());
    assert!(!state.is_dirty());
    assert!(!state.can_save_or_reset());
}

#[test]
fn schedule_draft_save_validates_commits_and_recovers_on_error() {
    let mut state = ScheduleDraftState::new();

    // Window longer than 12 hours fails validation without entering saving mode.
    state.apply_grid_change(&[[0, 13 * 60]]);
    assert!(matches!(state.begin_save(), SaveStart::Invalid(_)));
    assert!(!state.is_saving());
    assert!(state.can_save_or_reset());

    // Valid schedule enters saving mode and blocks re-entrant saves.
    let lunch = lunch_weekdays_ranges();
    state.apply_preset(&lunch);
    assert!(state.set_draft_enabled(true));
    assert_eq!(
        state.begin_save(),
        SaveStart::Started {
            ranges: lunch.clone(),
            enabled: true,
        }
    );
    assert!(state.is_saving());
    assert!(!state.can_save_or_reset());
    assert_eq!(state.begin_save(), SaveStart::AlreadySaving);

    // Failed save clears saving but preserves local dirty edits.
    state.finish_save(None);
    assert!(!state.is_saving());
    assert!(state.is_dirty());
    assert!(state.can_save_or_reset());
    assert_eq!(state.draft_ranges(), lunch.as_slice());
    assert!(state.draft_enabled());
    assert!(state.saved_ranges().is_empty());

    // Successful save commits daemon state to both saved and draft.
    assert_eq!(
        state.begin_save(),
        SaveStart::Started {
            ranges: lunch.clone(),
            enabled: true,
        }
    );
    state.finish_save(Some((&lunch, true)));
    assert!(!state.is_saving());
    assert!(!state.is_dirty());
    assert!(!state.can_save_or_reset());
    assert_eq!(state.saved_ranges(), lunch.as_slice());
    assert!(state.saved_enabled());
    assert_eq!(state.draft_ranges(), lunch.as_slice());
    assert!(state.draft_enabled());
}

#[test]
fn schedule_draft_reconciles_remote_updates_when_clean_and_when_dirty() {
    let mut state = ScheduleDraftState::new();
    let lunch = lunch_weekdays_ranges();
    let weeknights = weeknights_ranges();

    // Identical initial remote state is a no-op.
    assert_eq!(state.reconcile_remote(&[], false), RemoteSync::Unchanged);

    // Remote update while clean updates both saved and draft and syncs widgets.
    assert_eq!(
        state.reconcile_remote(&lunch, true),
        RemoteSync::UpdatedClean
    );
    assert_eq!(state.saved_ranges(), lunch.as_slice());
    assert!(state.saved_enabled());
    assert_eq!(state.draft_ranges(), lunch.as_slice());
    assert!(state.draft_enabled());
    assert!(!state.is_dirty());

    // Local edits make the draft dirty.
    state.apply_preset(&weeknights);
    assert!(state.is_dirty());

    // Remote update while dirty updates saved state without clobbering local draft.
    let bedtime = bedtime_daily_ranges();
    assert_eq!(
        state.reconcile_remote(&bedtime, false),
        RemoteSync::UpdatedWhileDirty
    );
    assert_eq!(state.saved_ranges(), bedtime.as_slice());
    assert!(!state.saved_enabled());
    assert_eq!(state.draft_ranges(), weeknights.as_slice());
    assert!(state.draft_enabled());
    assert!(state.is_dirty());

    // If a subsequent remote update matches the local draft, dirty clears automatically.
    assert_eq!(
        state.reconcile_remote(&weeknights, true),
        RemoteSync::UpdatedWhileDirty
    );
    assert_eq!(state.saved_ranges(), weeknights.as_slice());
    assert!(state.saved_enabled());
    assert!(!state.is_dirty());
}

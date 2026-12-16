use super::*;

#[test]
fn app_modes_keep_separate_drafts() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            apps: vec!["steam".into()],
            ..Default::default()
        },
        false,
    );
    assert!(draft.set_app_mode(AppMode::Allow));
    assert!(draft.config.apps.is_empty());
    draft.add_apps(&["Heptabase".into()]).unwrap();
    draft.add_apps(&["heptabase".into()]).unwrap();
    assert!(draft.set_app_mode(AppMode::Block));
    assert_eq!(draft.config.apps, ["steam"]);
    assert!(draft.set_app_mode(AppMode::Allow));
    assert_eq!(draft.config.apps, ["Heptabase"]);
}

#[test]
fn locked_app_drafts_allow_only_edits_that_keep_the_lock() {
    for mode in [AppMode::Block, AppMode::Allow] {
        let mut draft = BlockDraft::new(
            BlockConfig {
                apps: vec!["steam".into()],
                app_mode: mode,
                ..Default::default()
            },
            true,
        );
        let other_mode = if mode == AppMode::Allow {
            AppMode::Block
        } else {
            AppMode::Allow
        };
        assert!(!draft.set_app_mode(other_mode));
        assert_eq!(draft.config.app_mode, mode);
        if mode == AppMode::Allow {
            assert!(draft.add_apps(&["heptabase".into()]).is_err());
            draft.remove_app("steam");
            assert!(draft.config.apps.is_empty());
        } else {
            draft.remove_app("steam");
            assert_eq!(draft.config.apps, ["steam"]);
            draft.add_apps(&["heptabase".into()]).unwrap();
            draft.remove_app("heptabase");
            assert_eq!(draft.config.apps, ["steam"]);
        }
    }
}

#[test]
fn locked_website_drafts_keep_original_sites_and_reject_invalid_batches() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec!["example.com".into()],
            ..Default::default()
        },
        true,
    );
    draft.remove_site("example.com");
    draft.clear_sites();
    assert_eq!(draft.config.websites, ["example.com"]);
    assert!(draft.add_sites("example.org !!!!").is_err());
    assert_eq!(draft.config.websites, ["example.com"]);
    assert_eq!(
        draft.import_sites(vec![
            "example.org".into(),
            "example.org".into(),
            "example.com".into()
        ]),
        (1, 0)
    );
    draft.remove_site("example.org");
    assert_eq!(draft.config.websites, ["example.com"]);
}

#[test]
fn schedule_range_editor_validates_and_normalizes_ranges() {
    let mut draft = BlockDraft::new(BlockConfig::default(), false);
    assert!(draft.add_schedule_ranges(&[], 540, 1020).is_err());
    assert!(draft.add_schedule_ranges(&[0], 1020, 1020).is_err());
    assert!(draft.add_schedule_ranges(&[0], 1080, 1020).is_err());

    let merged = draft.add_schedule_ranges(&[0, 1], 540, 720).unwrap();
    assert_eq!(merged, vec![[540, 720], [1440 + 540, 1440 + 720]]);
    // Overlapping range merges cleanly.
    let merged = draft.add_schedule_ranges(&[0], 660, 1020).unwrap();
    assert_eq!(merged, vec![[540, 1020], [1440 + 540, 1440 + 720]]);

    let reduced = draft.remove_schedule_range([540, 1020]);
    assert_eq!(reduced, vec![[1440 + 540, 1440 + 720]]);
}

#[test]
fn locked_schedule_preserves_original_ranges_on_removal() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            schedule_enabled: true,
            schedule: vec![[540, 720]], // Mon 09:00–12:00
            ..Default::default()
        },
        true,
    );
    assert_eq!(draft.range_lock_state([540, 720]), RangeLockState::Locked);
    assert_eq!(
        draft.range_lock_state([720, 1020]),
        RangeLockState::Unlocked
    );

    // Extending Mon 09:00–12:00 to 09:00–17:00 makes the combined range partially locked.
    let merged = draft.add_schedule_ranges(&[0], 720, 1020).unwrap();
    assert_eq!(merged, vec![[540, 1020]]);
    assert_eq!(
        draft.range_lock_state([540, 1020]),
        RangeLockState::PartiallyLocked
    );

    // Removing the combined range trims back to the locked original range.
    let reduced = draft.remove_schedule_range([540, 1020]);
    assert_eq!(reduced, vec![[540, 720]]);

    // Clearing via set_schedule still preserves locked original range.
    assert_eq!(draft.set_schedule(vec![]), vec![[540, 720]]);
}

#[test]
fn per_day_schedule_ranges_splits_midnight_spanning_ranges() {
    let split = per_day_schedule_ranges(&[[1200, 1440 + 120]]);
    assert_eq!(split, vec![(0, 1200, 1440), (1, 0, 120)]);
}

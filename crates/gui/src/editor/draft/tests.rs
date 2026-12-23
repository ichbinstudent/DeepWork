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
    let mut pending_app = String::new();
    assert!(draft.set_app_mode(AppMode::Allow, &mut pending_app));
    assert!(draft.config.apps.is_empty());
    const ALLOW_UPPER: &str = if cfg!(target_os = "linux") {
        "/usr/bin/Heptabase"
    } else {
        "Heptabase"
    };
    const ALLOW_LOWER: &str = if cfg!(target_os = "linux") {
        "/usr/bin/heptabase"
    } else {
        "heptabase"
    };
    draft.add_apps(&[ALLOW_UPPER.into()]).unwrap();
    draft.add_apps(&[ALLOW_LOWER.into()]).unwrap();
    assert!(draft.set_app_mode(AppMode::Block, &mut pending_app));
    assert_eq!(draft.config.apps, ["steam"]);
    assert!(draft.set_app_mode(AppMode::Allow, &mut pending_app));
    assert_eq!(draft.config.apps, [ALLOW_UPPER]);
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
        let mut pending_app = "pending-app".to_string();
        assert!(!draft.set_app_mode(other_mode, &mut pending_app));
        assert_eq!(pending_app, "pending-app");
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
fn website_modes_and_exceptions_enforce_lock_rules() {
    // Unlocked mode switching preserves separate drafts.
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        false,
    );
    let mut pending_site = String::new();
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending_site));
    assert!(draft.config.websites.is_empty());
    draft.add_sites("docs.rs").unwrap();
    assert!(draft.set_website_mode(WebsiteMode::Block, &mut pending_site));
    assert_eq!(draft.config.websites, ["reddit.com"]);
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending_site));
    assert_eq!(draft.config.websites, ["docs.rs"]);

    // Locked Allow mode: cannot switch mode or add allowed websites, can remove them.
    let mut locked_allow = BlockDraft::new(
        BlockConfig {
            website_mode: WebsiteMode::Allow,
            websites: vec!["docs.rs".into(), "rust-lang.org".into()],
            ..Default::default()
        },
        true,
    );
    let mut locked_allow_pending = "example.org".to_string();
    assert!(!locked_allow.set_website_mode(WebsiteMode::Block, &mut locked_allow_pending));
    assert_eq!(locked_allow_pending, "example.org");
    assert!(!locked_allow.can_add_sites());
    assert!(locked_allow.add_sites("example.org").is_err());
    assert_eq!(
        locked_allow.import_sites(vec!["example.org".into()]),
        (0, 0)
    );
    locked_allow.remove_site("docs.rs");
    assert_eq!(locked_allow.config.websites, ["rust-lang.org"]);

    // Locked Block mode: cannot switch mode or add exceptions, can remove exceptions.
    let mut locked_block = BlockDraft::new(
        BlockConfig {
            website_mode: WebsiteMode::Block,
            website_exceptions: vec!["linkedin.com".into()],
            ..Default::default()
        },
        true,
    );
    let mut locked_block_pending = "reddit.com".to_string();
    assert!(!locked_block.set_website_mode(WebsiteMode::Allow, &mut locked_block_pending));
    assert_eq!(locked_block_pending, "reddit.com");
    assert!(!locked_block.can_add_exceptions());
    assert!(locked_block.add_exceptions("youtube.com").is_err());
    assert_eq!(
        locked_block.import_unique_exceptions(vec!["youtube.com".into(), "docs.reddit.com".into()]),
        (0, 0)
    );
    assert_eq!(locked_block.config.website_exceptions, ["linkedin.com"]);
    locked_block.remove_exception("linkedin.com");
    assert!(locked_block.config.website_exceptions.is_empty());
}

#[test]
fn import_unique_exceptions_deduplicates_and_enforces_limit() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            website_exceptions: vec!["existing.example.com".into()],
            ..Default::default()
        },
        false,
    );
    assert_eq!(
        draft.import_unique_exceptions(vec![
            "existing.example.com".into(),
            "alpha.example.com".into(),
            "beta.example.com".into(),
        ]),
        (2, 0)
    );
    assert_eq!(
        draft.config.website_exceptions,
        [
            "existing.example.com",
            "alpha.example.com",
            "beta.example.com"
        ]
    );

    // Enforce MAX_WEBSITES cap on empty exception list.
    let mut empty = BlockDraft::new(BlockConfig::default(), false);
    let oversized: Vec<String> = (0..MAX_WEBSITES + 5)
        .map(|i| format!("exc-{i}.example.com"))
        .collect();
    assert_eq!(empty.import_unique_exceptions(oversized), (MAX_WEBSITES, 5));
    assert_eq!(empty.config.website_exceptions.len(), MAX_WEBSITES);
}

#[test]
fn schedule_range_editor_validates_and_normalizes_ranges() {
    let mut draft = BlockDraft::new(BlockConfig::default(), false);
    assert!(draft.add_schedule_ranges(&[], 540, 1020).is_err());
    assert!(draft.add_schedule_ranges(&[0], 1020, 1020).is_err());
    assert!(draft.add_schedule_ranges(&[0], 540, 1500).is_err());

    let merged = draft.add_schedule_ranges(&[0, 1], 540, 720).unwrap();
    assert_eq!(merged, vec![[540, 720], [1440 + 540, 1440 + 720]]);
    // Overlapping range merges cleanly.
    let merged = draft.add_schedule_ranges(&[0], 660, 1020).unwrap();
    assert_eq!(merged, vec![[540, 1020], [1440 + 540, 1440 + 720]]);

    let reduced = draft.remove_schedule_range([540, 1020]);
    assert_eq!(reduced, vec![[1440 + 540, 1440 + 720]]);
}

#[test]
fn schedule_range_editor_splits_overnight_ranges_and_wraps_sunday_to_monday() {
    let mut draft = BlockDraft::new(BlockConfig::default(), false);
    // Mon–Fri 22:00 to 07:00 splits across adjacent days into contiguous overnight spans.
    let merged = draft
        .add_schedule_ranges(&[0, 1, 2, 3, 4], 1320, 420)
        .unwrap();
    assert_eq!(
        merged,
        vec![
            [1320, 1440 + 420],
            [1440 + 1320, 2 * 1440 + 420],
            [2 * 1440 + 1320, 3 * 1440 + 420],
            [3 * 1440 + 1320, 4 * 1440 + 420],
            [4 * 1440 + 1320, 5 * 1440 + 420],
        ]
    );

    // Sunday 22:00 to Monday 07:00 wraps Sunday to Monday.
    let mut sun_draft = BlockDraft::new(BlockConfig::default(), false);
    let wrapped = sun_draft.add_schedule_ranges(&[6], 1320, 420).unwrap();
    assert_eq!(wrapped, vec![[0, 420], [6 * 1440 + 1320, 7 * 1440]]);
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

#[test]
fn add_sites_deduplicates_preserves_order_and_rejects_invalid_atomically() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec!["existing.com".into()],
            ..Default::default()
        },
        false,
    );

    draft
        .add_sites("alpha.com, existing.com; ALPHA.COM beta.com")
        .unwrap();
    assert_eq!(
        draft.config.websites,
        ["existing.com", "alpha.com", "beta.com"]
    );

    // Invalid entry in batch must not mutate config.websites or site_set.
    assert!(draft.add_sites("gamma.com !!!!").is_err());
    assert_eq!(
        draft.config.websites,
        ["existing.com", "alpha.com", "beta.com"]
    );
    // Because gamma.com did not enter site_set, it can be added in a subsequent valid call.
    draft.add_sites("gamma.com").unwrap();
    assert_eq!(
        draft.config.websites,
        ["existing.com", "alpha.com", "beta.com", "gamma.com"]
    );
}

#[test]
fn remove_site_and_clear_sites_keep_index_in_sync_for_readd() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec!["one.com".into(), "two.com".into()],
            ..Default::default()
        },
        false,
    );
    assert!(draft.original_site_set.is_empty());

    draft.remove_site("missing.com");
    assert_eq!(draft.config.websites, ["one.com", "two.com"]);

    draft.remove_site("one.com");
    assert_eq!(draft.config.websites, ["two.com"]);

    draft.add_sites("one.com").unwrap();
    assert_eq!(draft.config.websites, ["two.com", "one.com"]);

    draft.clear_sites();
    assert!(draft.config.websites.is_empty());

    draft.add_sites("one.com two.com").unwrap();
    assert_eq!(draft.config.websites, ["one.com", "two.com"]);
}

#[test]
fn locked_removable_site_protects_only_original_sites() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec!["locked.com".into()],
            ..Default::default()
        },
        true,
    );
    assert!(!draft.removable_site("locked.com"));
    assert!(draft.removable_site("new.com"));

    draft.add_sites("new.com").unwrap();
    assert!(!draft.removable_site("locked.com"));
    assert!(draft.removable_site("new.com"));

    draft.remove_site("locked.com");
    assert_eq!(draft.config.websites, ["locked.com", "new.com"]);

    draft.remove_site("new.com");
    assert_eq!(draft.config.websites, ["locked.com"]);

    // Removed non-original site can be re-added on a locked draft.
    draft.add_sites("new.com").unwrap();
    assert_eq!(draft.config.websites, ["locked.com", "new.com"]);
}

#[test]
fn import_sites_handles_max_websites_overflow_and_duplicates() {
    let initial: Vec<String> = (0..MAX_WEBSITES - 2)
        .map(|i| format!("site-{i}.example.com"))
        .collect();
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: initial,
            ..Default::default()
        },
        false,
    );

    let (added, dropped) = draft.import_sites(vec![
        "site-0.example.com".into(), // already present
        "fit-1.example.com".into(),  // fits (1)
        "fit-1.example.com".into(),  // duplicate of newly added
        "fit-2.example.com".into(),  // fits (2) -> now at MAX_WEBSITES
        "fit-2.example.com".into(),  // duplicate after reaching MAX_WEBSITES
        "over-1.example.com".into(), // overflow (1)
        "over-1.example.com".into(), // duplicate overflow -> still counts once
        "over-2.example.com".into(), // overflow (2)
        "site-1.example.com".into(), // already present -> not dropped
    ]);
    assert_eq!((added, dropped), (2, 2));
    assert_eq!(draft.config.websites.len(), MAX_WEBSITES);
    assert_eq!(
        &draft.config.websites[MAX_WEBSITES - 2..],
        ["fit-1.example.com", "fit-2.example.com"]
    );

    // Overflow entries must not have entered site_set: freeing one slot allows importing them.
    draft.remove_site("fit-2.example.com");
    assert_eq!(
        draft.import_sites(vec![
            "over-1.example.com".into(),
            "over-2.example.com".into(),
        ]),
        (1, 1)
    );
    assert_eq!(
        draft.config.websites.last().map(String::as_str),
        Some("over-1.example.com")
    );
}

#[test]
fn import_unique_sites_matches_import_sites_for_empty_partial_and_overflow_lists() {
    // Empty draft fast path: adds up to MAX_WEBSITES and counts remaining as dropped.
    let mut empty = BlockDraft::new(BlockConfig::default(), false);
    let large: Vec<String> = (0..MAX_WEBSITES + 250)
        .map(|i| format!("site-{i}.example.com"))
        .collect();
    assert_eq!(empty.import_unique_sites(large), (MAX_WEBSITES, 250));
    assert_eq!(empty.config.websites.len(), MAX_WEBSITES);
    assert_eq!(empty.config.websites[0], "site-0.example.com");
    assert_eq!(
        empty.config.websites[MAX_WEBSITES - 1],
        format!("site-{}.example.com", MAX_WEBSITES - 1)
    );

    // Partially populated draft: skips existing, fills remaining slots, counts unique overflow.
    let initial: Vec<String> = (0..MAX_WEBSITES - 2)
        .map(|i| format!("site-{i}.example.com"))
        .collect();
    let mut partial = BlockDraft::new(
        BlockConfig {
            websites: initial,
            ..Default::default()
        },
        false,
    );
    let (added, dropped) = partial.import_unique_sites(vec![
        "site-0.example.com".into(),
        "fit-1.example.com".into(),
        "fit-2.example.com".into(),
        "over-1.example.com".into(),
        "over-2.example.com".into(),
        "site-1.example.com".into(),
    ]);
    assert_eq!((added, dropped), (2, 2));
    assert_eq!(partial.config.websites.len(), MAX_WEBSITES);
    assert_eq!(
        &partial.config.websites[MAX_WEBSITES - 2..],
        ["fit-1.example.com", "fit-2.example.com"]
    );

    // Locked Allow mode: rejects import cleanly.
    let mut locked_allow = BlockDraft::new(
        BlockConfig {
            website_mode: WebsiteMode::Allow,
            websites: vec!["docs.rs".into()],
            ..Default::default()
        },
        true,
    );
    assert_eq!(
        locked_allow.import_unique_sites(vec!["example.org".into()]),
        (0, 0)
    );
    assert_eq!(locked_allow.config.websites, ["docs.rs"]);
}

#[test]
fn dirty_state_tracks_config_fields_and_pending_inputs() {
    let mut draft = BlockDraft::new(BlockConfig::default(), false);
    assert!(!draft.is_config_dirty());
    assert!(!draft.is_dirty("", "", "", "", ""));

    // Whitespace-only pending site/exception/app/window-title text is clean, while any password text is dirty.
    assert!(!draft.is_dirty("   ", " \t ", "\t\n", "  ", ""));
    assert!(draft.is_dirty("reddit.com", "", "", "", ""));
    assert!(draft.is_dirty("", "linkedin.com", "", "", ""));
    assert!(draft.is_dirty("", "", "steam", "", ""));
    assert!(draft.is_dirty("", "", "", "*sports*", ""));
    assert!(draft.is_dirty("", "", "", "", "secret"));
    assert!(draft.is_dirty("", "", "", "", " "));

    // Editing and reverting a scalar config field toggles dirty state accurately.
    let orig_name = draft.original.name.clone();
    draft.config.name = "Deep Focus".into();
    assert!(draft.is_config_dirty());
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.config.name = orig_name;
    assert!(!draft.is_dirty("", "", "", "", ""));

    draft.config.color = "purple".into();
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.config.color = draft.original.color.clone();
    assert!(!draft.is_dirty("", "", "", "", ""));

    draft.config.schedule_enabled = true;
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.config.schedule_enabled = false;
    assert!(!draft.is_dirty("", "", "", "", ""));

    draft.config.lists.push("social".into());
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.config.lists.clear();
    assert!(!draft.is_dirty("", "", "", "", ""));
}

#[test]
fn dirty_state_tracks_website_app_and_schedule_mutations() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec!["example.com".into()],
            apps: vec!["steam".into()],
            schedule: vec![[540, 720]],
            ..Default::default()
        },
        false,
    );
    assert!(!draft.is_dirty("", "", "", "", ""));

    // Website add & remove back to original.
    draft.add_sites("reddit.com").unwrap();
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.remove_site("reddit.com");
    assert!(!draft.is_dirty("", "", "", "", ""));

    // Website clear.
    draft.clear_sites();
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.add_sites("example.com").unwrap();
    assert!(!draft.is_dirty("", "", "", "", ""));

    // Website mode switch & switch back restores original sites.
    let mut pending_site = String::new();
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending_site));
    assert!(draft.is_dirty("", "", "", "", ""));
    assert!(draft.set_website_mode(WebsiteMode::Block, &mut pending_site));
    assert!(!draft.is_dirty("", "", "", "", ""));

    // Website exception add & remove back to original.
    draft.add_exceptions("linkedin.com").unwrap();
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.remove_exception("linkedin.com");
    assert!(!draft.is_dirty("", "", "", "", ""));

    // App add & remove back to original.
    draft.add_apps(&["discord".into()]).unwrap();
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.remove_app("discord");
    assert!(!draft.is_dirty("", "", "", "", ""));

    // App mode switch & switch back restores original apps.
    let mut pending_app = String::new();
    assert!(draft.set_app_mode(AppMode::Allow, &mut pending_app));
    assert!(draft.is_dirty("", "", "", "", ""));
    assert!(draft.set_app_mode(AppMode::Block, &mut pending_app));
    assert!(!draft.is_dirty("", "", "", "", ""));

    // Schedule add & remove back to original.
    draft.add_schedule_ranges(&[1], 540, 720).unwrap();
    assert!(draft.is_dirty("", "", "", "", ""));
    draft.remove_schedule_range([1440 + 540, 1440 + 720]);
    assert!(!draft.is_dirty("", "", "", "", ""));
}

#[test]
fn from_baseline_preserves_unsaved_edits_after_unlock() {
    let original = BlockConfig {
        name: "Work".into(),
        websites: vec!["locked.com".into()],
        schedule_enabled: true,
        schedule: vec![[540, 720]],
        ..Default::default()
    };
    let mut edited = original.clone();
    edited.websites.push("added.com".into());
    edited.schedule.push([1440 + 540, 1440 + 720]);

    let mut unlocked = BlockDraft::from_baseline(original.clone(), edited, false);
    assert!(unlocked.is_dirty("", "", "", "", ""));
    assert!(!unlocked.locked);
    assert!(unlocked.removable_site("locked.com"));
    assert!(unlocked.removable_site("added.com"));

    // Unlocked draft can now remove previously locked items.
    unlocked.remove_site("locked.com");
    assert_eq!(unlocked.config.websites, ["added.com"]);
    assert!(unlocked.is_dirty("", "", "", "", ""));

    // Clean baseline with no edits stays clean.
    let clean = BlockDraft::from_baseline(original.clone(), original, false);
    assert!(!clean.is_dirty("", "", "", "", ""));
    assert!(clean.is_dirty("pending.com", "", "", "", ""));
    assert!(clean.is_dirty("", "pending-exc.com", "", "", ""));
}

#[test]
fn has_removable_schedule_ranges_respects_empty_and_locked_schedules() {
    let mut unlocked = BlockDraft::new(BlockConfig::default(), false);
    assert!(!unlocked.has_removable_schedule_ranges());
    unlocked.add_schedule_ranges(&[0], 540, 720).unwrap();
    assert!(unlocked.has_removable_schedule_ranges());

    let mut locked = BlockDraft::new(
        BlockConfig {
            schedule_enabled: true,
            schedule: vec![[540, 720]],
            ..Default::default()
        },
        true,
    );
    // Only locked original ranges exist, so Clear would remove nothing.
    assert!(!locked.has_removable_schedule_ranges());
    // Adding an extra range creates removable schedule time.
    locked.add_schedule_ranges(&[0], 720, 1020).unwrap();
    assert!(locked.has_removable_schedule_ranges());
    // Clearing trims back to locked original range, leaving nothing removable.
    assert_eq!(locked.set_schedule(vec![]), vec![[540, 720]]);
    assert!(!locked.has_removable_schedule_ranges());
}

#[test]
fn add_sites_and_exceptions_preserve_paths_wildcards_and_flag_browser_scope() {
    let mut draft = BlockDraft::new(BlockConfig::default(), false);
    draft
        .add_sites("https://www.YouTube.com/shorts, reddit.com/r/*/top; youtube.com example.com")
        .unwrap();
    assert_eq!(
        draft.config.websites,
        [
            "youtube.com/shorts",
            "reddit.com/r/*/top",
            "youtube.com",
            "example.com",
        ]
    );
    assert!(
        draft
            .browser_scoped_site_reason("youtube.com/shorts")
            .unwrap()
            .contains("URL path rule")
    );
    assert!(
        draft
            .browser_scoped_site_reason("reddit.com/r/*/top")
            .unwrap()
            .contains("Wildcard URL rule")
    );
    assert!(draft.browser_scoped_site_reason("youtube.com").is_none());
    assert!(draft.browser_scoped_site_reason("example.com").is_none());
    assert!(draft.has_browser_scoped_rules());

    // Unsupported wildcard syntax is rejected atomically without mutating the draft.
    assert!(draft.add_sites("news.com foo*bar.com").is_err());
    assert!(draft.add_sites("reddit.com/r/[a-z]").is_err());
    assert!(draft.add_sites("reddit.com/r/all#top").is_err());
    assert_eq!(draft.config.websites.len(), 4);

    // Adding a path exception flags the parent bare domain as browser-only.
    draft.add_exceptions("https://youtube.com/@mitocw").unwrap();
    assert_eq!(draft.config.website_exceptions, ["youtube.com/@mitocw"]);
    assert!(
        draft
            .browser_scoped_site_reason("youtube.com")
            .unwrap()
            .contains("path exception")
    );
    assert!(draft.browser_scoped_site_reason("example.com").is_none());

    // Removing the path exception clears the browser-only reason on the parent domain.
    draft.remove_exception("youtube.com/@mitocw");
    assert!(draft.browser_scoped_site_reason("youtube.com").is_none());
}

#[test]
fn duplicating_locked_protected_block_yields_unlocked_clean_draft() {
    let source = BlockConfig {
        name: "Focus".into(),
        websites: vec!["reddit.com".into(), "x.com".into()],
        apps: vec!["steam".into()],
        lists: vec!["social".into()],
        schedule: vec![[540, 1020]],
        schedule_enabled: true,
        lock: deepwork_core::model::LockKind::Strict,
        protect_until: 2_000_000_000.0,
        ..Default::default()
    };

    let duplicated = source.duplicate(["Focus"]);
    assert_eq!(duplicated.name, "Focus (Copy)");
    assert_eq!(duplicated.protect_until, 0.0);

    let mut draft = BlockDraft::new(duplicated, false);
    assert!(!draft.locked);
    assert!(!draft.is_dirty("", "", "", "", ""));
    assert!(draft.removable_site("reddit.com"));
    assert!(draft.removable_app("steam"));
    assert!(draft.has_removable_schedule_ranges());

    // Rules can be freely modified in the duplicated draft.
    draft.remove_site("reddit.com");
    draft.remove_app("steam");
    assert_eq!(draft.config.websites, ["x.com"]);
    assert!(draft.config.apps.is_empty());
    assert!(draft.is_dirty("", "", "", "", ""));
}

#[test]
fn window_title_draft_validation_dedup_and_lock_rules() {
    let mut locked = BlockDraft::new(
        BlockConfig {
            window_titles: vec!["*sports*".into()],
            ..Default::default()
        },
        true,
    );
    // Existing rule cannot be removed while locked.
    assert!(!locked.removable_window_title("*sports*"));
    locked.remove_window_title("*sports*");
    assert_eq!(locked.config.window_titles, ["*sports*"]);

    // Invalid patterns are rejected.
    assert!(locked.add_window_title("*").is_err());
    assert!(locked.add_window_title("*ab*").is_err());

    // Case-insensitive duplicates are ignored.
    locked.add_window_title("  *SPORTS*  ").unwrap();
    assert_eq!(locked.config.window_titles, ["*sports*"]);

    // Newly added rules on a locked block can be added and removed before saving.
    locked.add_window_title("*YouTube*").unwrap();
    assert!(locked.removable_window_title("*YouTube*"));
    assert!(locked.is_dirty("", "", "", "", ""));
    locked.remove_window_title("*YouTube*");
    assert_eq!(locked.config.window_titles, ["*sports*"]);
    assert!(!locked.is_dirty("", "", "", "", ""));
}

#[test]
fn website_mode_switch_stashes_and_restores_pending_input() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec!["x.com".into()],
            ..Default::default()
        },
        false,
    );
    let mut pending = "reddit.com".to_string();

    // Toggling to Allow stashes Block-mode pending text and clears active buffer.
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending));
    assert_eq!(pending, "");
    assert!(draft.config.websites.is_empty());

    // No-op switch to same mode leaves pending untouched.
    pending = "docs.rs".to_string();
    assert!(!draft.set_website_mode(WebsiteMode::Allow, &mut pending));
    assert_eq!(pending, "docs.rs");

    // Switching back to Block restores the stashed Block-mode text and stashes Allow-mode text.
    assert!(draft.set_website_mode(WebsiteMode::Block, &mut pending));
    assert_eq!(pending, "reddit.com");
    assert_eq!(draft.config.websites, ["x.com"]);

    // Switching back to Allow restores the Allow-mode pending text.
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending));
    assert_eq!(pending, "docs.rs");
}

#[test]
fn app_mode_switch_stashes_and_restores_pending_input() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            apps: vec!["discord".into()],
            ..Default::default()
        },
        false,
    );
    let mut pending = "steam".to_string();

    // Toggling to Allow stashes Block-mode pending text and clears active buffer.
    assert!(draft.set_app_mode(AppMode::Allow, &mut pending));
    assert_eq!(pending, "");
    assert!(draft.config.apps.is_empty());

    // No-op switch to same mode leaves pending untouched.
    pending = "firefox".to_string();
    assert!(!draft.set_app_mode(AppMode::Allow, &mut pending));
    assert_eq!(pending, "firefox");

    // Switching back to Block restores Block-mode pending text and stashes Allow-mode text.
    assert!(draft.set_app_mode(AppMode::Block, &mut pending));
    assert_eq!(pending, "steam");
    assert_eq!(draft.config.apps, ["discord"]);

    // Switching back to Allow restores Allow-mode pending text.
    assert!(draft.set_app_mode(AppMode::Allow, &mut pending));
    assert_eq!(pending, "firefox");
}

#[test]
fn is_dirty_ignores_stashed_inactive_pending_input() {
    let mut draft = BlockDraft::new(BlockConfig::default(), false);
    let mut pending_site = String::new();
    let mut pending_app = String::new();

    // Switch to Allow, type pending site and app, then switch back to original Block mode.
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending_site));
    pending_site = "docs.rs".to_string();
    assert!(draft.set_website_mode(WebsiteMode::Block, &mut pending_site));
    assert_eq!(pending_site, "");

    assert!(draft.set_app_mode(AppMode::Allow, &mut pending_app));
    pending_app = "firefox".to_string();
    assert!(draft.set_app_mode(AppMode::Block, &mut pending_app));
    assert_eq!(pending_app, "");

    // Config matches original and active pending fields are empty: stashed text is not dirty.
    assert!(!draft.is_config_dirty());
    assert!(!draft.is_dirty(&pending_site, "", &pending_app, "", ""));

    // Typing in the active field still marks the draft dirty.
    assert!(draft.is_dirty("reddit.com", "", "", "", ""));
    assert!(draft.is_dirty("", "", "steam", "", ""));
}

#[test]
fn locked_draft_rejects_mode_switch_without_mutating_pending_buffers() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            website_mode: WebsiteMode::Block,
            app_mode: AppMode::Block,
            ..Default::default()
        },
        true,
    );
    let mut pending_site = "reddit.com".to_string();
    let mut pending_app = "steam".to_string();

    assert!(!draft.set_website_mode(WebsiteMode::Allow, &mut pending_site));
    assert_eq!(pending_site, "reddit.com");
    assert_eq!(draft.config.website_mode, WebsiteMode::Block);

    assert!(!draft.set_app_mode(AppMode::Allow, &mut pending_app));
    assert_eq!(pending_app, "steam");
    assert_eq!(draft.config.app_mode, AppMode::Block);
}

#[test]
fn should_show_exceptions_gates_on_block_mode_website_lists_or_saved_exceptions() {
    // Manual-only block with no lists and no exceptions hides exceptions.
    let mut draft = BlockDraft::new(BlockConfig::default(), false);
    assert!(!draft.should_show_exceptions());

    // App-only filter list ("browsers") has no websites, so exceptions remain hidden.
    draft.config.lists = vec!["browsers".into()];
    assert!(!draft.should_show_exceptions());

    // Unknown filter list id does not reveal exceptions.
    draft.config.lists = vec!["nonexistent-list".into()];
    assert!(!draft.should_show_exceptions());

    // Filter list with websites ("social") reveals exceptions in Block mode.
    draft.config.lists = vec!["social".into()];
    assert!(draft.should_show_exceptions());

    // Allow-only mode hides exceptions even with a website filter list and saved exceptions.
    draft.add_exceptions("linkedin.com").unwrap();
    let mut pending_site = String::new();
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending_site));
    assert!(!draft.should_show_exceptions());

    // Switching back to Block mode reveals exceptions again.
    assert!(draft.set_website_mode(WebsiteMode::Block, &mut pending_site));
    assert!(draft.should_show_exceptions());

    // Removing all filter lists keeps exceptions visible while saved exceptions remain.
    draft.config.lists.clear();
    assert!(draft.should_show_exceptions());

    // Removing the last saved exception hides exceptions again.
    draft.remove_exception("linkedin.com");
    assert!(!draft.should_show_exceptions());
}

#[test]
fn remove_apps_is_case_insensitive_and_preserves_locked_apps() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            app_mode: AppMode::Block,
            apps: vec!["Steam".into(), "org.mozilla.firefox".into()],
            ..Default::default()
        },
        true,
    );
    // Add a new unlocked app while locked.
    draft
        .add_apps(&["discord".into(), "DiscordCanary".into()])
        .unwrap();
    assert_eq!(
        draft.config.apps,
        ["Steam", "org.mozilla.firefox", "discord", "DiscordCanary"]
    );

    // Removing a mix of locked and unlocked rules only removes unlocked ones.
    draft.remove_apps(&["steam".into(), "DISCORD".into(), "discordcanary".into()]);
    assert_eq!(draft.config.apps, ["Steam", "org.mozilla.firefox"]);
}

fn reference_browser_scoped_site_reason(config: &BlockConfig, site: &str) -> Option<&'static str> {
    use deepwork_core::model::website_rule_covered_by;

    if is_path_or_wildcard_rule(site) {
        return Some(if website_rule_has_wildcard(site) {
            "Wildcard URL rule — enforced in supported browsers only"
        } else {
            "URL path rule — enforced in supported browsers only"
        });
    }
    if config.website_mode == WebsiteMode::Block
        && config
            .website_exceptions
            .iter()
            .any(|exc| is_path_or_wildcard_rule(exc) && website_rule_covered_by(exc, site))
    {
        return Some("Has a path exception — enforced in supported browsers only");
    }
    None
}

fn reference_has_browser_scoped_rules(config: &BlockConfig) -> bool {
    config
        .websites
        .iter()
        .any(|site| reference_browser_scoped_site_reason(config, site).is_some())
        || (config.website_mode == WebsiteMode::Block
            && config
                .website_exceptions
                .iter()
                .any(|exc| is_path_or_wildcard_rule(exc)))
}

fn assert_browser_scope_parity(draft: &BlockDraft, probes: &[&str]) {
    assert_eq!(
        draft.has_browser_scoped_rules(),
        reference_has_browser_scoped_rules(&draft.config),
        "has_browser_scoped_rules mismatch for mode={:?}, websites={:?}, exceptions={:?}",
        draft.config.website_mode,
        draft.config.websites,
        draft.config.website_exceptions,
    );
    for site in draft.config.websites.iter().map(String::as_str) {
        assert_eq!(
            draft.browser_scoped_site_reason(site),
            reference_browser_scoped_site_reason(&draft.config, site),
            "browser_scoped_site_reason mismatch for configured site {site:?}",
        );
    }
    for &site in probes {
        assert_eq!(
            draft.browser_scoped_site_reason(site),
            reference_browser_scoped_site_reason(&draft.config, site),
            "browser_scoped_site_reason mismatch for probe site {site:?}",
        );
    }
}

#[test]
fn browser_scope_subdomain_and_overlapping_path_exceptions_match_oracle() {
    let probes = [
        "youtube.com",
        "m.youtube.com",
        "music.m.youtube.com",
        "other.youtube.com",
        "myyoutube.com",
        "youtube.co.uk",
        "reddit.com",
        "reddit.com/r/*/top",
        "youtube.com/shorts",
    ];
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec![
                "youtube.com".into(),
                "m.youtube.com".into(),
                "other.youtube.com".into(),
                "myyoutube.com".into(),
                "reddit.com".into(),
            ],
            ..Default::default()
        },
        false,
    );
    assert_browser_scope_parity(&draft, &probes);
    assert!(draft.path_exception_hosts.is_empty());

    // Bare-domain exceptions must not allocate entries in path_exception_hosts.
    draft.add_exceptions("reddit.com m.youtube.com").unwrap();
    assert!(draft.path_exception_hosts.is_empty());
    assert_browser_scope_parity(&draft, &probes);

    // Subdomain path exception covers both exact host and parent domain, not sibling/unrelated hosts.
    draft.add_exceptions("m.youtube.com/@mitocw").unwrap();
    assert_eq!(
        draft.browser_scoped_site_reason("youtube.com"),
        Some("Has a path exception — enforced in supported browsers only")
    );
    assert_eq!(
        draft.browser_scoped_site_reason("m.youtube.com"),
        Some("Has a path exception — enforced in supported browsers only")
    );
    assert_eq!(draft.browser_scoped_site_reason("other.youtube.com"), None);
    assert_eq!(draft.browser_scoped_site_reason("myyoutube.com"), None);
    assert_browser_scope_parity(&draft, &probes);

    // Overlapping path exceptions on the same host and parent/child hosts keep suffix refcounts accurate.
    draft
        .add_exceptions("m.youtube.com/shorts youtube.com/@3blue1brown music.m.youtube.com/watch?*")
        .unwrap();
    // Duplicate exception additions must not double-increment refcounts.
    draft
        .add_exceptions("m.youtube.com/@mitocw youtube.com/@3blue1brown")
        .unwrap();
    assert_browser_scope_parity(&draft, &probes);

    // Removing exceptions one by one decrements refcounts cleanly until cleared.
    draft.remove_exception("music.m.youtube.com/watch?*");
    assert_browser_scope_parity(&draft, &probes);
    draft.remove_exception("m.youtube.com/@mitocw");
    assert_browser_scope_parity(&draft, &probes);
    draft.remove_exception("m.youtube.com/shorts");
    assert_eq!(draft.browser_scoped_site_reason("m.youtube.com"), None);
    assert_eq!(
        draft.browser_scoped_site_reason("youtube.com"),
        Some("Has a path exception — enforced in supported browsers only")
    );
    assert_browser_scope_parity(&draft, &probes);

    // Removing a missing or already-removed exception is a no-op.
    draft.remove_exception("m.youtube.com/shorts");
    draft.remove_exception("nonexistent.com/path");
    assert_browser_scope_parity(&draft, &probes);

    // Removing the last path exception clears the map completely.
    draft.remove_exception("youtube.com/@3blue1brown");
    assert!(draft.path_exception_hosts.is_empty());
    assert!(!draft.has_browser_scoped_rules());
    assert_browser_scope_parity(&draft, &probes);
}

#[test]
fn browser_scope_indexes_stay_consistent_across_all_draft_lifecycle_and_mutation_paths() {
    let probes = [
        "youtube.com",
        "m.youtube.com",
        "reddit.com",
        "reddit.com/r/*/top",
        "youtube.com/shorts",
        "docs.rs",
        "docs.rs/gtk4",
        "example.com",
        "news.example.com",
    ];

    // 1. from_baseline (including duplicate entries in raw config).
    let baseline = BlockConfig {
        websites: vec![
            "youtube.com".into(),
            "youtube.com/shorts".into(),
            "youtube.com/shorts".into(),
        ],
        website_exceptions: vec![
            "reddit.com".into(),
            "m.youtube.com/@mitocw".into(),
            "m.youtube.com/@mitocw".into(),
        ],
        ..Default::default()
    };
    let mut draft = BlockDraft::from_baseline(baseline.clone(), baseline, false);
    assert_browser_scope_parity(&draft, &probes);

    // 2. add_sites (path, wildcard, duplicate, and invalid atomic rejection).
    draft.add_sites("reddit.com/r/*/top example.com").unwrap();
    assert_eq!(
        draft.browser_scoped_site_reason("reddit.com/r/*/top"),
        Some("Wildcard URL rule — enforced in supported browsers only")
    );
    assert_eq!(
        draft.browser_scoped_site_reason("youtube.com/shorts"),
        Some("URL path rule — enforced in supported browsers only")
    );
    assert!(draft.add_sites("news.example.com/a !!!!").is_err());
    assert_browser_scope_parity(&draft, &probes);

    // 3. remove_site.
    draft.remove_site("youtube.com/shorts");
    draft.remove_site("reddit.com/r/*/top");
    assert_browser_scope_parity(&draft, &probes);

    // 4. set_website_mode (Block <-> Allow swaps separate site_path_count and gates exceptions).
    let mut pending = String::new();
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending));
    // Allow mode has no sites yet and ignores Block-mode path exceptions.
    assert!(!draft.has_browser_scoped_rules());
    assert_eq!(draft.browser_scoped_site_reason("youtube.com"), None);
    assert_browser_scope_parity(&draft, &probes);

    // 5. import_unique_sites (empty-set fast path, then partial-set slow path).
    assert_eq!(
        draft.import_unique_sites(vec!["docs.rs".into(), "docs.rs/gtk4".into()]),
        (2, 0)
    );
    assert!(draft.has_browser_scoped_rules());
    assert_browser_scope_parity(&draft, &probes);
    assert_eq!(
        draft.import_unique_sites(vec!["docs.rs/gtk4".into(), "docs.rs/libadwaita/*".into(),]),
        (1, 0)
    );
    assert_browser_scope_parity(&draft, &probes);

    // Switching back to Block restores Block-mode sites and path exception coverage.
    assert!(draft.set_website_mode(WebsiteMode::Block, &mut pending));
    assert_browser_scope_parity(&draft, &probes);

    // Switching back to Allow restores Allow-mode path rules.
    assert!(draft.set_website_mode(WebsiteMode::Allow, &mut pending));
    assert!(draft.has_browser_scoped_rules());
    assert_browser_scope_parity(&draft, &probes);

    // 6. clear_sites resets site_path_count without affecting other_sites or exceptions.
    draft.clear_sites();
    assert!(!draft.has_browser_scoped_rules());
    assert_browser_scope_parity(&draft, &probes);

    // Switch back to Block and test import_sites + import_unique_exceptions + remove_exception.
    assert!(draft.set_website_mode(WebsiteMode::Block, &mut pending));
    assert_eq!(
        draft.import_sites(vec![
            "example.com".into(),
            "example.com/news".into(),
            "example.com/news".into(),
        ]),
        (1, 0)
    );
    assert_browser_scope_parity(&draft, &probes);

    // 7. import_unique_exceptions on non-empty exception set, then empty-set fast path.
    assert_eq!(
        draft.import_unique_exceptions(vec![
            "m.youtube.com/@mitocw".into(),
            "news.example.com/live".into(),
            "plain.example.org".into(),
        ]),
        (2, 0)
    );
    assert_browser_scope_parity(&draft, &probes);

    let mut fresh = BlockDraft::new(BlockConfig::default(), false);
    assert_eq!(
        fresh.import_unique_exceptions(vec![
            "plain.example.org".into(),
            "m.youtube.com/@mitocw".into(),
        ]),
        (2, 0)
    );
    assert_browser_scope_parity(&fresh, &probes);
    fresh.remove_exception("m.youtube.com/@mitocw");
    assert!(fresh.path_exception_hosts.is_empty());
    assert_browser_scope_parity(&fresh, &probes);

    // Locked Block draft rejects clear_sites and original remove_site without corrupting counts.
    let mut locked = BlockDraft::new(
        BlockConfig {
            websites: vec!["youtube.com/shorts".into()],
            website_exceptions: vec!["m.youtube.com/@mitocw".into()],
            ..Default::default()
        },
        true,
    );
    locked.remove_site("youtube.com/shorts");
    locked.clear_sites();
    assert!(locked.add_exceptions("example.com/a").is_err());
    assert_eq!(
        locked.import_unique_exceptions(vec!["example.com/a".into()]),
        (0, 0)
    );
    assert_browser_scope_parity(&locked, &probes);
}

#[test]
fn browser_scope_queries_stay_constant_time_at_max_websites_and_exceptions() {
    use std::time::{Duration, Instant};

    let websites: Vec<String> = (0..MAX_WEBSITES)
        .map(|i| format!("site-{i}.example.com"))
        .collect();
    let exceptions: Vec<String> = (0..MAX_WEBSITES)
        .map(|i| format!("exc-{i}.example.org"))
        .collect();
    let draft = BlockDraft::new(
        BlockConfig {
            websites,
            website_exceptions: exceptions,
            ..Default::default()
        },
        false,
    );
    assert!(draft.path_exception_hosts.is_empty());

    let start = Instant::now();
    let has_scoped = draft.has_browser_scoped_rules();
    let mut scoped_rows = 0usize;
    for site in draft.config.websites.iter().take(100) {
        if draft.browser_scoped_site_reason(site).is_some() {
            scoped_rows += 1;
        }
    }
    let elapsed = start.elapsed();

    assert!(!has_scoped);
    assert_eq!(scoped_rows, 0);
    assert!(
        elapsed < Duration::from_millis(250),
        "browser-scope queries took {elapsed:?} for {MAX_WEBSITES} websites and {MAX_WEBSITES} exceptions; expected O(1) lookup"
    );
}

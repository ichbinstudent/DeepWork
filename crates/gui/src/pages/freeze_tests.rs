use super::state::{
    RemoteSync, SaveStart, ScheduleDraftState, bedtime_daily_ranges, freeze_cooldown_display,
    freeze_guard_notice, lunch_weekdays_ranges, next_freeze_display, restore_confirmation_copy,
    weakening_confirmation_copy, weeknights_ranges,
};
use deepwork_core::model::{
    EXIT_COOLDOWN_GRACE, Settings, WEEK_MINUTES, minute_of_week_in, system_zone,
    validate_freeze_schedule,
};
use deepwork_core::protocol::{FreezeBlockGuard, FreezeBlockGuardReason, FreezeGuardStatus};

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

    // Skipped upcoming window (before window starts): can_restore = true, does not lock immediately.
    let skip_until = now + 75.0 * 60.0;
    let skipped = next_freeze_display(&settings, skip_until, now, false, true).unwrap();
    assert_eq!(skipped.title, "Next freeze skipped");
    assert!(!skipped.can_skip);
    assert!(skipped.can_restore);
    assert_eq!(skipped.restore_locks_until, None);
    assert!(!skipped.imminent);
    assert!(skipped.subtitle.contains("Skipped until"));

    // Skipped while now is INSIDE the skipped window: restore_locks_until is Some.
    let inside = now + 30.0 * 60.0;
    let skipped_inside = next_freeze_display(&settings, skip_until, inside, false, true).unwrap();
    assert!(!skipped_inside.can_skip);
    assert!(skipped_inside.can_restore);
    assert!(skipped_inside.restore_locks_until.is_some());
}

#[test]
fn freeze_guard_notice_formats_locks_and_imminent_cooldown_and_restore_copy() {
    let empty = FreezeGuardStatus::default();
    assert!(freeze_guard_notice(&empty, false, true, false).is_none());

    // Imminent cooldown notice shown upfront when no active countdown yet.
    let imminent = FreezeGuardStatus {
        imminent_cooldown_required: true,
        ..Default::default()
    };
    let notice = freeze_guard_notice(&imminent, false, true, false).unwrap();
    assert_eq!(notice.icon_name, "alarm-symbolic");
    assert!(notice.message.contains("cooldown"));
    // Hidden while live countdown is already shown or when frozen/unsupported.
    assert!(freeze_guard_notice(&imminent, true, true, false).is_none());
    assert!(freeze_guard_notice(&imminent, false, true, true).is_none());
    assert!(freeze_guard_notice(&imminent, false, false, false).is_none());

    // Same block locking both weaken (Active) and skip (Locked) names the block once.
    let same_block = FreezeGuardStatus {
        weaken_blocked_by: Some(FreezeBlockGuard {
            block_name: "Deep Work".into(),
            reason: FreezeBlockGuardReason::Active,
        }),
        skip_blocked_by: Some(FreezeBlockGuard {
            block_name: "Deep Work".into(),
            reason: FreezeBlockGuardReason::Locked,
        }),
        imminent_cooldown_required: true,
    };
    let same_notice = freeze_guard_notice(&same_block, false, true, false).unwrap();
    assert_eq!(same_notice.icon_name, "dialog-warning-symbolic");
    assert!(same_notice.message.contains("Deep Work"));
    assert!(same_notice.message.contains("Strengthening edits"));

    // Distinct blocks for weaken vs skip mention both blocks.
    let distinct = FreezeGuardStatus {
        weaken_blocked_by: Some(FreezeBlockGuard {
            block_name: "Work".into(),
            reason: FreezeBlockGuardReason::Active,
        }),
        skip_blocked_by: Some(FreezeBlockGuard {
            block_name: "Social".into(),
            reason: FreezeBlockGuardReason::Locked,
        }),
        imminent_cooldown_required: false,
    };
    let distinct_notice = freeze_guard_notice(&distinct, false, true, false).unwrap();
    assert!(distinct_notice.message.contains("Work"));
    assert!(distinct_notice.message.contains("Social"));

    // In-window restore confirmation warns about immediate lock.
    let prompt = restore_confirmation_copy(1_800_003_600.0);
    assert!(prompt.heading.contains("Restore"));
    assert!(prompt.body.contains("lock your computer immediately"));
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

#[test]
fn weakening_confirmation_prompts_only_for_disabling_or_shrinking_enabled_schedule() {
    let base = Settings {
        freeze_schedule: vec![[60, 180]],
        freeze_schedule_enabled: true,
        ..Settings::default()
    };

    // Disabling an enabled schedule prompts with Disable copy.
    let disabled = Settings {
        freeze_schedule_enabled: false,
        ..base.clone()
    };
    let disable_prompt = weakening_confirmation_copy(&base, &disabled).unwrap();
    assert!(disable_prompt.heading.contains("Disable"));

    // Shrinking an enabled schedule prompts with Shorten copy.
    let shrunk = Settings {
        freeze_schedule: vec![[60, 120]],
        ..base.clone()
    };
    let shrink_prompt = weakening_confirmation_copy(&base, &shrunk).unwrap();
    assert!(shrink_prompt.heading.contains("Shorten"));

    // Expanding/strengthening an enabled schedule does NOT prompt.
    let expanded = Settings {
        freeze_schedule: vec![[60, 180], [300, 360]],
        ..base.clone()
    };
    assert!(weakening_confirmation_copy(&base, &expanded).is_none());

    // Editing or enabling a disabled schedule does NOT prompt.
    let off = Settings {
        freeze_schedule_enabled: false,
        ..base
    };
    let enabled = Settings {
        freeze_schedule_enabled: true,
        ..off.clone()
    };
    assert!(weakening_confirmation_copy(&off, &enabled).is_none());
    let cleared_while_off = Settings {
        freeze_schedule: vec![],
        ..off.clone()
    };
    assert!(weakening_confirmation_copy(&off, &cleared_while_off).is_none());
}

#[test]
fn freeze_cooldown_display_tracks_countdown_ready_grace_and_expiry() {
    let now = 1_800_000_000.0;
    assert!(freeze_cooldown_display(0.0, now).is_none());

    // Active countdown.
    let counting = freeze_cooldown_display(now + 12.2, now).unwrap();
    assert!(!counting.ready);
    assert!(counting.message.contains("13 seconds"));

    // Ready within grace window.
    let ready = freeze_cooldown_display(now - 5.0, now).unwrap();
    assert!(ready.ready);
    assert!(ready.message.contains("complete"));
    assert!(ready.message.contains("55 seconds"));

    // Expired after grace window.
    assert!(freeze_cooldown_display(now - EXIT_COOLDOWN_GRACE - 1.0, now).is_none());
}

#[test]
fn hero_section_marks_icon_decorative_and_exposes_level_one_heading() {
    use adw::prelude::*;

    crate::util::tests::run_on_gtk_thread(|| {
        let hero = super::hero::HeroSection::new();
        let icon = hero
            .root
            .first_child()
            .and_downcast::<gtk::Image>()
            .expect("hero icon child");
        assert_eq!(icon.icon_name().as_deref(), Some("weather-snow-symbolic"));
        assert_eq!(icon.pixel_size(), 64);
        assert_eq!(icon.halign(), gtk::Align::Center);
        assert_eq!(icon.accessible_role(), gtk::AccessibleRole::Presentation);

        let title = icon
            .next_sibling()
            .and_downcast::<gtk::Label>()
            .expect("hero title child");
        assert_eq!(title.label().as_str(), "Freeze");
        assert!(title.has_css_class("title-1"));
        assert_eq!(title.halign(), gtk::Align::Center);
        assert_eq!(title.accessible_role(), gtk::AccessibleRole::Heading);
        crate::util::tests::assert_accessible_level(&title, 1);
    });
}

#[test]
fn schedule_cooldown_banner_exposes_status_role_and_deduplicates_announcements() {
    use adw::prelude::*;
    use deepwork_core::client::ClientError;
    use deepwork_core::protocol::ErrorCode;

    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![]);
        let section = super::schedule::ScheduleSection::new(&ctx);
        assert_eq!(
            section.cooldown_box.accessible_role(),
            gtk::AccessibleRole::Status
        );

        let page = adw::PreferencesPage::new();
        page.add(&section.root);
        ctx.window.set_content(Some(&page));
        ctx.window.present();
        crate::util::tests::pump_events();

        let now = deepwork_core::now();
        // Initial inactive refresh emits no announcement.
        let initial = crate::announce::capture_announcements(|| {
            section.set_cooldown_until(0.0, now);
        });
        assert!(!section.cooldown_box.is_visible());
        assert!(initial.is_empty());

        // Transitioning to active cooldown announces once politely.
        let shown = crate::announce::capture_announcements(|| {
            section.set_cooldown_until(now + 30.0, now);
        });
        assert!(section.cooldown_box.is_visible());
        assert_eq!(shown.len(), 1);
        assert_eq!(
            shown[0].widget,
            section.cooldown_box.clone().upcast::<gtk::Widget>()
        );
        assert_eq!(
            shown[0].priority,
            gtk::AccessibleAnnouncementPriority::Medium
        );

        // Subsequent 1-second tick does not re-announce while still active.
        let tick = crate::announce::capture_announcements(|| {
            section.set_cooldown_until(now + 30.0, now + 1.0);
        });
        assert!(tick.is_empty());

        // Expiring the cooldown emits one polite expiration announcement.
        let expired = crate::announce::capture_announcements(|| {
            section.set_cooldown_until(0.0, now + 120.0);
        });
        assert!(!section.cooldown_box.is_visible());
        assert_eq!(expired.len(), 1);
        assert_eq!(
            expired[0].priority,
            gtk::AccessibleAnnouncementPriority::Medium
        );
        assert!(expired[0].message.contains("cooldown ended"));

        // Direct cooldown refusal message via show_cooldown_or_error also announces once.
        let refused = ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message: "Wait 30 seconds before changing the freeze schedule.".into(),
        };
        let via_err = crate::announce::capture_announcements(|| {
            section.show_cooldown_or_error(&ctx, &refused);
        });
        assert!(section.cooldown_box.is_visible());
        assert_eq!(via_err.len(), 1);
        assert_eq!(
            via_err[0].message,
            "Wait 30 seconds before changing the freeze schedule."
        );
        assert_eq!(
            via_err[0].priority,
            gtk::AccessibleAnnouncementPriority::Medium
        );

        ctx.window.close();
        crate::util::tests::pump_events();
    });
}

#[test]
fn schedule_section_surfaces_guard_notice_disables_skip_and_shows_restore() {
    use adw::prelude::*;
    use deepwork_core::protocol::Status;

    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![]);
        let section = super::schedule::ScheduleSection::new(&ctx);
        assert_eq!(
            section.guard_box.accessible_role(),
            gtk::AccessibleRole::Status
        );

        let now = (deepwork_core::now() / 60.0).floor() * 60.0;
        let m = minute_of_week_in(now, &system_zone()).floor() as u32;
        let ranges = if m + 120 <= WEEK_MINUTES {
            vec![[m + 30, m + 90]]
        } else {
            vec![[60, 120]]
        };

        let mut status = Status {
            now,
            settings: Settings {
                freeze_schedule: ranges,
                freeze_schedule_enabled: true,
                ..Settings::default()
            },
            freeze_guard: FreezeGuardStatus {
                weaken_blocked_by: Some(FreezeBlockGuard {
                    block_name: "Deep Focus".into(),
                    reason: FreezeBlockGuardReason::Locked,
                }),
                skip_blocked_by: Some(FreezeBlockGuard {
                    block_name: "Deep Focus".into(),
                    reason: FreezeBlockGuardReason::Locked,
                }),
                imminent_cooldown_required: false,
            },
            ..Status::default()
        };

        section.update(&status, true, false, now);
        assert!(section.root.is_sensitive());
        assert!(section.guard_box.get_visible());
        assert!(section.guard_label.label().contains("Deep Focus"));
        assert!(section.skip_btn.get_visible());
        assert!(!section.skip_btn.is_sensitive());
        assert!(!section.restore_btn.get_visible());

        // When skipped, restore_btn becomes visible and sensitive even while locked.
        status.freeze_skip_until = now + 3600.0;
        section.update(&status, true, false, now);
        assert!(!section.skip_btn.get_visible());
        assert!(section.restore_btn.get_visible());
        assert!(section.restore_btn.is_sensitive());
    });
}

use adw::prelude::*;
use deepwork_core::lists::{LISTS, RemoteListFetch};
use deepwork_core::model::{BlockConfig, CustomList, LockKind, MAX_WEBSITES, PomodoroOverride};
use deepwork_core::protocol::{BlockStatus, UnlockScope};

use super::apps::format_apps_loaded_announcement;
use super::confirm::DialogPhase;
use super::lists::{
    CustomListFormField, FetchedPreview, TruncatedDomains, build_website_editor,
    count_referencing_blocks, delete_custom_list_confirmation, format_fetch_preview_summary,
    format_refresh_toast, format_save_custom_list_toast, prepare_fetched_preview,
    toggle_selected_list, truncate_fetched_domains, validate_custom_list_form,
};
use super::start::{
    DEFAULT_SESSION_POMODORO, build_strict_start_confirmation, format_pomodoro_rhythm,
    pomodoro_rounds_minutes, pomodoro_switch_lock_reason, start_pomodoro_override,
};
use super::undo_grace::{UndoGracePhase, describe_undo_grace};
use super::unlock::{
    ChallengeInputOutcome, evaluate_challenge_input, format_after_unlock_toast,
    non_interactive_unlock_explanation,
};
use crate::window::CustomListRefreshGuard;

#[test]
fn undo_grace_transitions_from_active_to_warning_to_expired() {
    let until = 1_800_000_060.0;

    let active = describe_undo_grace(until, until - 42.3, LockKind::Strict);
    assert_eq!(active.phase, UndoGracePhase::Active);
    assert_eq!(active.countdown, "43s");
    assert!(active.can_undo);
    assert!(active.detail.contains("43 seconds"));
    assert!(active.detail.contains("strict lock"));
    assert_eq!(active.priority, gtk::AccessibleAnnouncementPriority::Medium);

    let active_above_threshold = describe_undo_grace(until, until - 20.1, LockKind::Strict);
    assert_eq!(active_above_threshold.phase, UndoGracePhase::Active);
    assert_eq!(
        active_above_threshold.priority,
        gtk::AccessibleAnnouncementPriority::Medium
    );

    let warning_at_threshold = describe_undo_grace(until, until - 20.0, LockKind::Strict);
    assert_eq!(warning_at_threshold.phase, UndoGracePhase::Warning);
    assert_eq!(
        warning_at_threshold.priority,
        gtk::AccessibleAnnouncementPriority::High
    );

    let warning = describe_undo_grace(until, until - 10.2, LockKind::Hardcore);
    assert_eq!(warning.phase, UndoGracePhase::Warning);
    assert_eq!(warning.countdown, "11s");
    assert!(warning.can_undo);
    assert!(warning.detail.contains("11 seconds"));
    assert!(warning.detail.contains("hardcore lock"));
    assert_eq!(warning.priority, gtk::AccessibleAnnouncementPriority::High);

    let last_second = describe_undo_grace(until, until - 0.2, LockKind::Strict);
    assert_eq!(last_second.phase, UndoGracePhase::Warning);
    assert_eq!(last_second.countdown, "1s");
    assert!(last_second.can_undo);
    assert!(last_second.detail.contains("1 second left"));

    let expired_at_boundary = describe_undo_grace(until, until, LockKind::Strict);
    assert_eq!(expired_at_boundary.phase, UndoGracePhase::Expired);
    assert_eq!(expired_at_boundary.countdown, "Locked");
    assert!(!expired_at_boundary.can_undo);
    assert!(expired_at_boundary.detail.contains("now locked"));
    assert_eq!(
        expired_at_boundary.priority,
        gtk::AccessibleAnnouncementPriority::High
    );

    let cleared = describe_undo_grace(0.0, until + 5.0, LockKind::Hardcore);
    assert_eq!(cleared.phase, UndoGracePhase::Expired);
    assert!(!cleared.can_undo);
    assert_eq!(cleared.countdown, "Locked");
}

#[test]
fn dialog_phase_blocks_concurrent_confirm_and_extend() {
    let mut phase = DialogPhase::Idle;
    assert!(!phase.is_busy());
    assert!(phase.should_cancel_on_close());

    assert!(phase.begin_confirm());
    assert_eq!(phase, DialogPhase::ConfirmInFlight);
    assert!(phase.is_busy());
    assert!(phase.should_cancel_on_close());
    assert!(!phase.begin_confirm());
    assert!(!phase.begin_extend());
    assert_eq!(phase, DialogPhase::ConfirmInFlight);

    phase.finish_idle();
    assert_eq!(phase, DialogPhase::Idle);
    assert!(!phase.is_busy());

    assert!(phase.begin_extend());
    assert_eq!(phase, DialogPhase::ExtendInFlight);
    assert!(phase.is_busy());
    assert!(phase.should_cancel_on_close());
    assert!(!phase.begin_extend());
    assert!(!phase.begin_confirm());
    assert_eq!(phase, DialogPhase::ExtendInFlight);

    phase.finish_idle();
    assert_eq!(phase, DialogPhase::Idle);
    assert!(!phase.is_busy());
}

#[test]
fn dialog_phase_cancel_on_close_only_before_completion_or_cancel() {
    let mut completed = DialogPhase::Idle;
    assert!(completed.begin_confirm());
    completed.finish_success();
    assert_eq!(completed, DialogPhase::Completed);
    assert!(!completed.is_busy());
    assert!(!completed.should_cancel_on_close());
    assert!(!completed.begin_confirm());
    assert!(!completed.begin_extend());
    completed.finish_idle();
    assert_eq!(completed, DialogPhase::Completed);
    completed.mark_canceled();
    assert_eq!(completed, DialogPhase::Completed);

    for start in [
        DialogPhase::Idle,
        DialogPhase::ConfirmInFlight,
        DialogPhase::ExtendInFlight,
    ] {
        let mut phase = start;
        assert!(phase.should_cancel_on_close());
        phase.mark_canceled();
        assert_eq!(phase, DialogPhase::Canceled);
        assert!(!phase.is_busy());
        assert!(!phase.should_cancel_on_close());
        assert!(!phase.begin_confirm());
        assert!(!phase.begin_extend());
        phase.finish_idle();
        assert_eq!(phase, DialogPhase::Canceled);
    }
}

#[test]
fn build_strict_start_confirmation_handles_single_and_multi_block_selections() {
    let make = |id: &str, name: &str, lock: LockKind| BlockStatus {
        id: id.into(),
        config: BlockConfig {
            name: name.into(),
            lock,
            ..Default::default()
        },
        ..Default::default()
    };
    let unlocked = make("u1", "Social Media", LockKind::None);
    let random = make("r1", "News", LockKind::Random);
    let strict = make("s1", "Video Sites", LockKind::Strict);
    let hardcore = make("h1", "Games", LockKind::Hardcore);
    let now = 1_800_000_000.0;

    // No strict/hardcore blocks -> None.
    assert!(build_strict_start_confirmation(&[&unlocked, &random], 60, false, now).is_none());

    // Single strict block -> single-block copy preserved.
    let single = build_strict_start_confirmation(&[&strict], 60, false, now).unwrap();
    assert_eq!(single.heading, "Start strict block?");
    assert_eq!(single.confirm_label, "Start Block");
    assert!(single.body.contains("Video Sites"));
    assert!(single.body.contains("60 seconds"));

    // Single hardcore extend -> extend copy preserved.
    let extend = build_strict_start_confirmation(&[&hardcore], 30, true, now).unwrap();
    assert_eq!(extend.heading, "Extend hardcore block?");
    assert_eq!(extend.confirm_label, "Add Time");
    assert!(extend.body.contains("Games"));

    // Multi-block selection with 2 unlocked + 1 hardcore -> consolidated alert naming hardcore block.
    let multi_one =
        build_strict_start_confirmation(&[&unlocked, &random, &hardcore], 90, false, now).unwrap();
    assert_eq!(multi_one.heading, "Start session with hardcore block?");
    assert_eq!(multi_one.confirm_label, "Start Session");
    assert!(multi_one.body.contains("• “Games” (Hardcore)"));
    assert!(!multi_one.body.contains("Social Media"));
    assert!(
        multi_one
            .body
            .contains(&deepwork_core::format_duration(90.0 * 60.0))
    );

    // Multi-block selection with both strict and hardcore -> consolidated alert naming both.
    let multi_both =
        build_strict_start_confirmation(&[&unlocked, &strict, &hardcore], 120, false, now).unwrap();
    assert_eq!(multi_both.heading, "Start session with hardcore blocks?");
    assert_eq!(multi_both.confirm_label, "Start Session");
    assert!(multi_both.body.contains("• “Video Sites” (Strict)"));
    assert!(multi_both.body.contains("• “Games” (Hardcore)"));
    assert!(multi_both.body.contains("2 locked blocks"));
}

#[test]
fn start_dialog_pomodoro_rounds_and_override_logic() {
    let pomo = DEFAULT_SESSION_POMODORO; // 25m focus, 5m short, 15m long every 4
    assert_eq!(pomodoro_rounds_minutes(pomo, 0), 0);
    // 1 round = 25m focus
    assert_eq!(pomodoro_rounds_minutes(pomo, 1), 25);
    // 4 rounds = 4 * 25 + 3 * 5 = 115m
    assert_eq!(pomodoro_rounds_minutes(pomo, 4), 115);
    // 5 rounds = 5 * 25 + 3 * 5 + 1 * 15 = 155m (long break after 4th focus)
    assert_eq!(pomodoro_rounds_minutes(pomo, 5), 155);
    // 8 rounds = 8 * 25 + 6 * 5 + 1 * 15 = 245m
    assert_eq!(pomodoro_rounds_minutes(pomo, 8), 245);
    // 9 rounds = 9 * 25 + 6 * 5 + 2 * 15 = 285m (long breaks after 4th and 8th focus)
    assert_eq!(pomodoro_rounds_minutes(pomo, 9), 285);

    // Without long breaks: 5 rounds = 5 * 25 + 4 * 5 = 145m
    let short_only = PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 0,
        long_break_every: 0,
    };
    assert_eq!(pomodoro_rounds_minutes(short_only, 5), 145);
    assert_eq!(format_pomodoro_rhythm(short_only), "25m focus · 5m break");
    assert_eq!(
        format_pomodoro_rhythm(pomo),
        "25m focus · 5m break · 15m long every 4"
    );

    // Override selection: non-Pomodoro block toggled ON sends Some(session_pomo); OFF sends None.
    let no_pomo = BlockStatus::default();
    assert_eq!(start_pomodoro_override(&no_pomo, false, pomo), None);
    assert_eq!(start_pomodoro_override(&no_pomo, true, pomo), Some(pomo));

    // Pomodoro-configured block toggled OFF sends Some(disabled()); ON sends None.
    let with_pomo = BlockStatus {
        config: BlockConfig {
            break_every: 25,
            break_length: 5,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(start_pomodoro_override(&with_pomo, true, pomo), None);
    assert_eq!(
        start_pomodoro_override(&with_pomo, false, pomo),
        Some(PomodoroOverride::disabled())
    );
}

#[test]
fn start_dialog_pomodoro_switch_lock_reason_guards_locked_blocks() {
    let unlocked = BlockStatus::default();
    assert_eq!(pomodoro_switch_lock_reason(&unlocked, false, false), None);
    assert_eq!(pomodoro_switch_lock_reason(&unlocked, true, false), None);

    // Idle settings-locked block without saved Pomodoro breaks disables enabling breaks.
    let settings_locked = BlockStatus {
        settings_locked: true,
        ..Default::default()
    };
    let reason = pomodoro_switch_lock_reason(&settings_locked, false, false)
        .expect("settings-locked idle block should disable enabling Pomodoro");
    assert!(reason.contains("settings are protected"));
    // When breaks are already on, disabling them remains allowed.
    assert_eq!(
        pomodoro_switch_lock_reason(&settings_locked, false, true),
        None
    );

    // Idle commitment-locked block disables enabling breaks.
    let commitment_locked = BlockStatus {
        commitment_locked: true,
        settings_locked: true,
        ..Default::default()
    };
    let reason = pomodoro_switch_lock_reason(&commitment_locked, false, false)
        .expect("commitment-locked idle block should disable enabling Pomodoro");
    assert!(reason.contains("committed schedule"));

    // Extending an active locked block disables enabling breaks.
    let active_locked = BlockStatus {
        active: true,
        locked: true,
        ..Default::default()
    };
    let reason = pomodoro_switch_lock_reason(&active_locked, true, false)
        .expect("active locked block should disable enabling Pomodoro");
    assert!(reason.contains("while running"));
    // Extending an active locked block with breaks already on still allows turning them off.
    assert_eq!(
        pomodoro_switch_lock_reason(&active_locked, true, true),
        None
    );
}

#[test]
fn custom_list_website_editor_disables_tab_capture_and_links_heading() {
    crate::util::tests::run_on_gtk_thread(|| {
        let initial = "example.com\n0.0.0.0\tads.example.com";
        let (sites_heading, text_view, text_scroller) = build_website_editor(initial);

        assert!(!text_view.accepts_tab());
        assert_eq!(
            sites_heading.accessible_role(),
            gtk::AccessibleRole::Heading
        );
        assert_eq!(
            sites_heading.label().as_str(),
            "Websites (one per line, or paste hosts / adblock rules)"
        );
        assert!(sites_heading.has_css_class("heading"));
        assert_eq!(sites_heading.xalign(), 0.0);

        let text_view_a11y = text_view
            .upcast_ref::<gtk::Widget>()
            .upcast_ref::<gtk::Accessible>();
        assert!(
            gtk::test_accessible_has_relation(text_view_a11y, gtk::AccessibleRelation::LabelledBy),
            "expected text_view to have AccessibleRelation::LabelledBy"
        );
        assert!(
            gtk::test_accessible_has_property(
                sites_heading
                    .upcast_ref::<gtk::Widget>()
                    .upcast_ref::<gtk::Accessible>(),
                gtk::AccessibleProperty::Level,
            ),
            "expected sites_heading to expose AccessibleProperty::Level"
        );

        assert_eq!(
            text_scroller.child().as_ref(),
            Some(text_view.upcast_ref::<gtk::Widget>())
        );
        let buffer = text_view.buffer();
        let (start, end) = buffer.bounds();
        assert_eq!(buffer.text(&start, &end, false).as_str(), initial);

        // Pasting tab-delimited hosts/adblock text into the buffer still preserves tabs.
        buffer.set_text("127.0.0.1\ttracker.example.com");
        let (start, end) = buffer.bounds();
        assert_eq!(
            buffer.text(&start, &end, false).as_str(),
            "127.0.0.1\ttracker.example.com"
        );
    });
}

#[test]
fn format_apps_loaded_announcement_handles_zero_one_and_many() {
    assert_eq!(
        format_apps_loaded_announcement(0, "installed"),
        "No installed apps found"
    );
    assert_eq!(
        format_apps_loaded_announcement(1, "running"),
        "Loaded 1 running app"
    );
    assert_eq!(
        format_apps_loaded_announcement(12, "installed"),
        "Loaded 12 installed apps"
    );
}

#[test]
fn format_after_unlock_toast_includes_scope_block_name_and_grace() {
    let session = format_after_unlock_toast(UnlockScope::Session, "Deep Focus");
    assert_eq!(session, "Session unlocked for “Deep Focus” (5 minutes)");
    assert!(session.contains(UnlockScope::Session.label()));
    assert!(session.contains(UnlockScope::Session.grace_label()));
    assert!(session.contains("Deep Focus"));

    let settings = format_after_unlock_toast(UnlockScope::Settings, "Deep Focus");
    assert_eq!(settings, "Settings unlocked for “Deep Focus” (15 minutes)");
    assert!(settings.contains(UnlockScope::Settings.label()));
    assert!(settings.contains(UnlockScope::Settings.grace_label()));
    assert!(settings.contains("Deep Focus"));
}

#[test]
fn truncate_fetched_domains_caps_at_max_websites() {
    let small: Vec<String> = (0..3).map(|i| format!("site{i}.example")).collect();
    let TruncatedDomains { domains, truncated } = truncate_fetched_domains(small.clone());
    assert_eq!(domains, small);
    assert_eq!(truncated, 0);

    let exact: Vec<String> = (0..MAX_WEBSITES).map(|i| format!("s{i}.example")).collect();
    let TruncatedDomains { domains, truncated } = truncate_fetched_domains(exact);
    assert_eq!(domains.len(), MAX_WEBSITES);
    assert_eq!(truncated, 0);

    let oversized: Vec<String> = (0..MAX_WEBSITES + 7)
        .map(|i| format!("s{i}.example"))
        .collect();
    let TruncatedDomains { domains, truncated } = truncate_fetched_domains(oversized);
    assert_eq!(domains.len(), MAX_WEBSITES);
    assert_eq!(domains[0], "s0.example");
    assert_eq!(
        domains[MAX_WEBSITES - 1],
        format!("s{}.example", MAX_WEBSITES - 1)
    );
    assert_eq!(truncated, 7);
}

#[test]
fn format_refresh_toast_includes_truncation_and_skipped_counts() {
    assert_eq!(
        format_refresh_toast("Ads", 1, 0, 0),
        "Refreshed “Ads” (1 website)"
    );
    assert_eq!(
        format_refresh_toast("Ads", 42, 0, 0),
        "Refreshed “Ads” (42 websites)"
    );
    assert_eq!(
        format_refresh_toast("Ads", MAX_WEBSITES, 15, 0),
        format!("Refreshed “Ads” ({MAX_WEBSITES} websites, 15 over limit of {MAX_WEBSITES})")
    );
    assert_eq!(
        format_refresh_toast("Ads", 10, 0, 1),
        "Refreshed “Ads” (10 websites, 1 line skipped)"
    );
    assert_eq!(
        format_refresh_toast("Ads", MAX_WEBSITES, 5, 3),
        format!(
            "Refreshed “Ads” ({MAX_WEBSITES} websites, 5 over limit of {MAX_WEBSITES}, 3 lines skipped)"
        )
    );
}

#[test]
fn delete_custom_list_confirmation_reflects_affected_block_count() {
    let make_block = |id: &str, lists: &[&str]| BlockStatus {
        id: id.into(),
        config: BlockConfig {
            lists: lists.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        },
        ..Default::default()
    };
    let blocks = vec![
        make_block("b1", &["social", "custom-1"]),
        make_block("b2", &["custom-2"]),
        make_block("b3", &["custom-1", "custom-2"]),
    ];
    assert_eq!(count_referencing_blocks(&blocks, "custom-0"), 0);
    assert_eq!(count_referencing_blocks(&blocks, "custom-1"), 2);
    assert_eq!(count_referencing_blocks(&blocks, "custom-2"), 2);

    let (heading0, body0) = delete_custom_list_confirmation("My List", 0);
    assert_eq!(heading0, "Delete “My List”?");
    assert!(body0.contains("permanently deletes"));
    assert!(!body0.contains("removes it from"));

    let (heading1, body1) = delete_custom_list_confirmation("My List", 1);
    assert_eq!(heading1, "Delete “My List”?");
    assert!(body1.contains("removes it from 1 block."));

    let (heading3, body3) = delete_custom_list_confirmation("My List", 3);
    assert_eq!(heading3, "Delete “My List”?");
    assert!(body3.contains("removes it from 3 blocks."));
}

#[test]
fn format_save_custom_list_toast_reports_skipped_lines_when_nonzero() {
    assert_eq!(
        format_save_custom_list_toast(false, "News", 0),
        "Saved “News”"
    );
    assert_eq!(
        format_save_custom_list_toast(false, "News", 1),
        "Saved “News” (1 line skipped)"
    );
    assert_eq!(
        format_save_custom_list_toast(false, "News", 4),
        "Saved “News” (4 lines skipped)"
    );
    assert_eq!(
        format_save_custom_list_toast(true, "News", 0),
        "Created “News”"
    );
    assert_eq!(
        format_save_custom_list_toast(true, "News", 2),
        "Created “News” (2 lines skipped)"
    );
}

#[test]
fn custom_list_refresh_guard_tracks_per_list_transitions() {
    let guard = CustomListRefreshGuard::default();
    assert!(!guard.is_refreshing("list-a"));
    assert!(!guard.is_refreshing("list-b"));

    // First begin succeeds; duplicate begin for the same list is rejected.
    assert!(guard.begin("list-a"));
    assert!(guard.is_refreshing("list-a"));
    assert!(!guard.begin("list-a"));

    // A different list can refresh independently at the same time.
    assert!(guard.begin("list-b"));
    assert!(guard.is_refreshing("list-b"));

    // Finishing list-a clears only list-a and allows it to start again.
    assert!(guard.finish("list-a"));
    assert!(!guard.is_refreshing("list-a"));
    assert!(guard.is_refreshing("list-b"));
    assert!(!guard.finish("list-a"));
    assert!(guard.begin("list-a"));

    // Finishing both leaves guard empty.
    assert!(guard.finish("list-a"));
    assert!(guard.finish("list-b"));
    assert!(!guard.is_refreshing("list-a"));
    assert!(!guard.is_refreshing("list-b"));
}

#[test]
fn non_interactive_unlock_explanation_covers_lock_kinds_and_contexts() {
    let protect_until = 1_800_003_600.0;
    let sched_start = 1_800_001_800.0;
    let expected_until = deepwork_core::format_time(protect_until);
    let expected_start = deepwork_core::format_time(sched_start);

    let make = |lock: LockKind| BlockStatus {
        id: "b1".into(),
        config: BlockConfig {
            name: "Deep Focus".into(),
            lock,
            protect_until,
            ..Default::default()
        },
        active: true,
        ..Default::default()
    };

    // Strict active session.
    let (h, b) =
        non_interactive_unlock_explanation(&make(LockKind::Strict), UnlockScope::Session).unwrap();
    assert_eq!(h, "Strict lock");
    assert_eq!(
        b,
        "“Deep Focus” can't be unlocked. It ends on its own when the time is up."
    );

    // Hardcore active session.
    let (h, b) =
        non_interactive_unlock_explanation(&make(LockKind::Hardcore), UnlockScope::Session)
            .unwrap();
    assert_eq!(h, "Hardcore lock");
    assert_eq!(
        b,
        "“Deep Focus” can't be unlocked. It ends on its own when the time is up."
    );

    // Strict protected_only settings unlock.
    let mut strict_prot = make(LockKind::Strict);
    strict_prot.active = false;
    strict_prot.protected = true;
    let (h, b) = non_interactive_unlock_explanation(&strict_prot, UnlockScope::Settings).unwrap();
    assert_eq!(h, "Strict lock");
    assert_eq!(
        b,
        format!("“Deep Focus” is strict, so its settings stay protected until {expected_until}.")
    );

    // Hardcore commitment_only with and without next_sched_start.
    let mut hardcore_commit = make(LockKind::Hardcore);
    hardcore_commit.active = false;
    hardcore_commit.commitment_locked = true;
    hardcore_commit.next_sched_start = Some(sched_start);
    let (h, b) =
        non_interactive_unlock_explanation(&hardcore_commit, UnlockScope::Settings).unwrap();
    assert_eq!(h, "Scheduled window committed");
    assert_eq!(
        b,
        format!(
            "“Deep Focus” starts soon ({expected_start}) and is locked in. Hardcore blocks can't be skipped, paused, or weakened once committed."
        )
    );

    hardcore_commit.next_sched_start = None;
    let (h, b) =
        non_interactive_unlock_explanation(&hardcore_commit, UnlockScope::Settings).unwrap();
    assert_eq!(h, "Scheduled window committed");
    assert_eq!(
        b,
        "“Deep Focus” starts soon and is locked in. Hardcore blocks can't be skipped, paused, or weakened once committed."
    );

    // Strict commitment_only without next_sched_start uses "Strict" wording.
    let mut strict_commit = make(LockKind::Strict);
    strict_commit.active = false;
    strict_commit.commitment_locked = true;
    let (h, b) = non_interactive_unlock_explanation(&strict_commit, UnlockScope::Settings).unwrap();
    assert_eq!(h, "Scheduled window committed");
    assert!(b.contains("Strict blocks can't be skipped"));

    // Restart: active, protected_only, commitment_only (with & without next_sched_start).
    let (h, b) =
        non_interactive_unlock_explanation(&make(LockKind::Restart), UnlockScope::Session).unwrap();
    assert_eq!(h, "Unlocks after a restart");
    assert_eq!(
        b,
        "“Deep Focus” unlocks after you restart your computer. Blocking stays on until then."
    );

    let mut restart_prot = make(LockKind::Restart);
    restart_prot.active = false;
    restart_prot.protected = true;
    let (h, b) = non_interactive_unlock_explanation(&restart_prot, UnlockScope::Settings).unwrap();
    assert_eq!(h, "Unlocks after a restart");
    assert_eq!(
        b,
        format!(
            "“Deep Focus” stays protected until you restart your computer (or until {expected_until})."
        )
    );

    let mut restart_commit = make(LockKind::Restart);
    restart_commit.active = false;
    restart_commit.commitment_locked = true;
    restart_commit.next_sched_start = Some(sched_start);
    let (h, b) =
        non_interactive_unlock_explanation(&restart_commit, UnlockScope::Settings).unwrap();
    assert_eq!(h, "Unlocks after a restart");
    assert_eq!(
        b,
        format!(
            "“Deep Focus” starts soon ({expected_start}) and is committed until you restart your computer."
        )
    );

    restart_commit.next_sched_start = None;
    let (h, b) =
        non_interactive_unlock_explanation(&restart_commit, UnlockScope::Settings).unwrap();
    assert_eq!(h, "Unlocks after a restart");
    assert_eq!(
        b,
        "“Deep Focus” starts soon and is committed until you restart your computer."
    );

    // LockKind::None when protected vs unprotected.
    let mut none_prot = make(LockKind::None);
    none_prot.protected = true;
    let (h, b) = non_interactive_unlock_explanation(&none_prot, UnlockScope::Settings).unwrap();
    assert_eq!(h, "Settings are protected");
    assert_eq!(
        b,
        format!("“Deep Focus” is protected until {expected_until}.")
    );

    assert!(
        non_interactive_unlock_explanation(&make(LockKind::None), UnlockScope::Session).is_none()
    );

    // Interactive locks return None so unlock_then opens their respective dialogs.
    for lock in [LockKind::Random, LockKind::Password, LockKind::Cooldown] {
        assert!(
            non_interactive_unlock_explanation(&make(lock), UnlockScope::Session).is_none(),
            "expected {lock:?} to be interactive"
        );
    }
}

#[test]
fn evaluate_challenge_input_handles_paste_prefix_mismatch_and_completion() {
    let challenge = "Ab3!z";

    // Pasting multiple characters at once is rejected.
    assert!(matches!(
        evaluate_challenge_input("", "Ab", challenge),
        ChallengeInputOutcome::PasteRejected { .. }
    ));
    assert!(matches!(
        evaluate_challenge_input("A", "Ab3", challenge),
        ChallengeInputOutcome::PasteRejected { .. }
    ));

    // Single matching character advances prefix without mismatch or readiness.
    assert_eq!(
        evaluate_challenge_input("", "A", challenge),
        ChallengeInputOutcome::Evaluated {
            correct: 1,
            total: 5,
            mismatch: None,
            ready_to_submit: false,
        }
    );

    // Mismatch reports 1-indexed first wrong character.
    assert_eq!(
        evaluate_challenge_input("Ab", "Abx", challenge),
        ChallengeInputOutcome::Evaluated {
            correct: 2,
            total: 5,
            mismatch: Some("Character 3 doesn't match the challenge text.".into()),
            ready_to_submit: false,
        }
    );

    // Deleting back to a valid prefix clears mismatch.
    assert_eq!(
        evaluate_challenge_input("Abx", "Ab", challenge),
        ChallengeInputOutcome::Evaluated {
            correct: 2,
            total: 5,
            mismatch: None,
            ready_to_submit: false,
        }
    );

    // Exact match enables submission.
    assert_eq!(
        evaluate_challenge_input("Ab3!", "Ab3!z", challenge),
        ChallengeInputOutcome::Evaluated {
            correct: 5,
            total: 5,
            mismatch: None,
            ready_to_submit: true,
        }
    );

    // Extra trailing character after full match disables submission and flags mismatch.
    assert_eq!(
        evaluate_challenge_input("Ab3!z", "Ab3!z?", challenge),
        ChallengeInputOutcome::Evaluated {
            correct: 5,
            total: 5,
            mismatch: Some("Character 6 doesn't match the challenge text.".into()),
            ready_to_submit: false,
        }
    );
}

#[test]
fn validate_custom_list_form_checks_name_url_and_website_limit() {
    // Empty or whitespace-only name fails on Name field.
    let err = validate_custom_list_form(None, "   ", "", "example.com", None).unwrap_err();
    assert_eq!(err.field, CustomListFormField::Name);
    assert_eq!(err.message, "Enter a name for the custom list");

    // Non-HTTPS or otherwise invalid URL fails on Url field.
    let err = validate_custom_list_form(
        None,
        "News",
        "http://example.com/list.txt",
        "example.com",
        None,
    )
    .unwrap_err();
    assert_eq!(err.field, CustomListFormField::Url);
    assert!(err.message.contains("https://"));

    // Valid edit trims name and URL, parses domains with skipped lines, and preserves metadata.
    let validated = validate_custom_list_form(
        Some("custom-1"),
        "  Ads & Trackers  ",
        "  https://example.com/hosts.txt  ",
        "# comment\n0.0.0.0 ads.example.com\nnot a domain!!!\ntracker.example.org\n",
        Some(1_800_000_000.0),
    )
    .unwrap();
    assert_eq!(validated.list.id, "custom-1");
    assert_eq!(validated.list.name, "Ads & Trackers");
    assert_eq!(
        validated.list.source_url.as_deref(),
        Some("https://example.com/hosts.txt")
    );
    assert_eq!(validated.list.last_refreshed, Some(1_800_000_000.0));
    assert_eq!(
        validated.list.websites,
        vec![
            "ads.example.com".to_string(),
            "tracker.example.org".to_string(),
        ]
    );
    assert_eq!(validated.skipped, 1);

    // Blank URL yields source_url: None and empty id for a new list.
    let created = validate_custom_list_form(None, "Manual", "   ", "example.com", None).unwrap();
    assert_eq!(created.list.id, "");
    assert_eq!(created.list.source_url, None);
    assert_eq!(created.list.websites, vec!["example.com".to_string()]);
    assert_eq!(created.skipped, 0);

    // Exceeding MAX_WEBSITES fails on Websites field.
    let too_many: String = (0..=MAX_WEBSITES)
        .map(|i| format!("site{i}.example.com"))
        .collect::<Vec<_>>()
        .join("\n");
    let err = validate_custom_list_form(None, "Huge", "", &too_many, None).unwrap_err();
    assert_eq!(err.field, CustomListFormField::Websites);
    assert_eq!(
        err.message,
        format!(
            "A custom list can hold at most {MAX_WEBSITES} websites (currently {})",
            MAX_WEBSITES + 1
        )
    );
}

#[test]
fn prepare_fetched_preview_truncates_and_formats_summary() {
    assert_eq!(
        format_fetch_preview_summary(1, 128, 0, 0),
        "Fetched 1 website (128 bytes)"
    );
    assert_eq!(
        format_fetch_preview_summary(12, 2048, 0, 3),
        "Fetched 12 websites (2048 bytes), 3 lines skipped"
    );

    let FetchedPreview { domains, summary } = prepare_fetched_preview(RemoteListFetch {
        domains: (0..MAX_WEBSITES + 4)
            .map(|i| format!("s{i}.example"))
            .collect(),
        skipped: 2,
        bytes_read: 65_536,
    });
    assert_eq!(domains.len(), MAX_WEBSITES);
    assert_eq!(domains[0], "s0.example");
    assert_eq!(
        domains[MAX_WEBSITES - 1],
        format!("s{}.example", MAX_WEBSITES - 1)
    );
    assert_eq!(
        summary,
        format!(
            "Fetched {MAX_WEBSITES} websites (65536 bytes), 4 over limit of {MAX_WEBSITES}, 2 lines skipped"
        )
    );
}

#[test]
fn toggle_selected_list_preserves_canonical_order_across_builtins_and_customs() {
    let builtin_first = LISTS[0].id;
    let builtin_second = LISTS[1].id;
    let custom_lists = vec![
        CustomList {
            id: "custom-a".into(),
            name: "Alpha".into(),
            websites: vec!["a.example".into()],
            source_url: None,
            last_refreshed: None,
        },
        CustomList {
            id: "custom-b".into(),
            name: "Beta".into(),
            websites: vec!["b.example".into()],
            source_url: None,
            last_refreshed: None,
        },
    ];

    // Adding out of order produces canonical order: built-ins in LISTS order, then custom lists.
    let selected = toggle_selected_list(&[], "custom-b", true, &custom_lists);
    assert_eq!(selected, vec!["custom-b"]);

    let selected = toggle_selected_list(&selected, builtin_second, true, &custom_lists);
    assert_eq!(selected, vec![builtin_second, "custom-b"]);

    let selected = toggle_selected_list(&selected, "custom-a", true, &custom_lists);
    assert_eq!(selected, vec![builtin_second, "custom-a", "custom-b"]);

    let selected = toggle_selected_list(&selected, builtin_first, true, &custom_lists);
    assert_eq!(
        selected,
        vec![builtin_first, builtin_second, "custom-a", "custom-b"]
    );

    // Toggling an already-selected list on again does not duplicate it.
    let selected = toggle_selected_list(&selected, "custom-a", true, &custom_lists);
    assert_eq!(
        selected,
        vec![builtin_first, builtin_second, "custom-a", "custom-b"]
    );

    // Toggling off removes only the targeted list and keeps remaining order.
    let selected = toggle_selected_list(&selected, builtin_first, false, &custom_lists);
    assert_eq!(selected, vec![builtin_second, "custom-a", "custom-b"]);

    // Stale/deleted IDs are pruned during canonical ordering.
    let with_stale = vec!["deleted-custom".to_string(), builtin_second.to_string()];
    let cleaned = toggle_selected_list(&with_stale, "custom-a", true, &custom_lists);
    assert_eq!(cleaned, vec![builtin_second, "custom-a"]);
}

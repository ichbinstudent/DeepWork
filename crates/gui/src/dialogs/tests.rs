use adw::prelude::*;
use deepwork_core::model::{BlockConfig, LockKind, PomodoroOverride};
use deepwork_core::protocol::BlockStatus;

use super::confirm::DialogPhase;
use super::lists::build_website_editor;
use super::start::{
    DEFAULT_SESSION_POMODORO, build_strict_start_confirmation, format_pomodoro_rhythm,
    pomodoro_rounds_minutes, start_pomodoro_override,
};
use super::undo_grace::{UndoGracePhase, describe_undo_grace};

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

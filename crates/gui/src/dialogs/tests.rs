use deepwork_core::model::{BlockConfig, LockKind, PomodoroOverride};
use deepwork_core::protocol::BlockStatus;

use super::confirm::DialogPhase;
use super::start::{
    DEFAULT_SESSION_POMODORO, format_pomodoro_rhythm, pomodoro_rounds_minutes,
    start_pomodoro_override,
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

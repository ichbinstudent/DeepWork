use deepwork_core::model::LockKind;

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

use deepwork_core::protocol::{BlockStatus, Status};

use super::*;
use crate::prefs::DndPrefs;

fn block(active: bool, enforcing: bool, on_break: bool, paused: bool) -> BlockStatus {
    BlockStatus {
        id: "b1".into(),
        active,
        enforcing,
        on_break,
        paused,
        ..Default::default()
    }
}

fn status_with_blocks(blocks: Vec<BlockStatus>) -> Status {
    Status {
        blocks,
        ..Default::default()
    }
}

#[test]
fn desired_dnd_respects_enabled_flag_and_offline_status() {
    let enforcing_status = status_with_blocks(vec![block(true, true, false, false)]);
    let disabled = DndPrefs {
        enabled: false,
        pause_during_breaks: false,
    };
    let enabled = DndPrefs {
        enabled: true,
        pause_during_breaks: false,
    };

    assert!(!desired_dnd(Some(&enforcing_status), &disabled));
    assert!(!desired_dnd(None, &enabled));
    assert!(desired_dnd(Some(&enforcing_status), &enabled));
}

#[test]
fn desired_dnd_handles_overlapping_blocks_and_breaks() {
    let keep_on_break = DndPrefs {
        enabled: true,
        pause_during_breaks: false,
    };
    let pause_on_break = DndPrefs {
        enabled: true,
        pause_during_breaks: true,
    };

    // Single block on manual break (active=true, enforcing=false, on_break=true, paused=true).
    let manual_break = status_with_blocks(vec![block(true, false, true, true)]);
    assert!(desired_dnd(Some(&manual_break), &keep_on_break));
    assert!(!desired_dnd(Some(&manual_break), &pause_on_break));

    // Single block on pomodoro break (active=true, enforcing=false, on_break=true, paused=false).
    let pomodoro_break = status_with_blocks(vec![block(true, false, true, false)]);
    assert!(desired_dnd(Some(&pomodoro_break), &keep_on_break));
    assert!(!desired_dnd(Some(&pomodoro_break), &pause_on_break));

    // Overlapping blocks: first on break, second still enforcing -> DND stays active either way.
    let overlapping = status_with_blocks(vec![
        block(true, false, true, true),
        block(true, true, false, false),
    ]);
    assert!(desired_dnd(Some(&overlapping), &keep_on_break));
    assert!(desired_dnd(Some(&overlapping), &pause_on_break));

    // First block ends, second still enforcing -> DND stays active.
    let second_only = status_with_blocks(vec![
        block(false, false, false, false),
        block(true, true, false, false),
    ]);
    assert!(desired_dnd(Some(&second_only), &pause_on_break));

    // All blocks inactive -> DND turns off.
    let none_active = status_with_blocks(vec![
        block(false, false, false, false),
        block(false, false, false, false),
    ]);
    assert!(!desired_dnd(Some(&none_active), &keep_on_break));
    assert!(!desired_dnd(Some(&none_active), &pause_on_break));

    // Active block that is paused without being on a break does not qualify.
    let paused_non_break = status_with_blocks(vec![block(true, false, false, true)]);
    assert!(!desired_dnd(Some(&paused_non_break), &keep_on_break));
    assert!(!desired_dnd(Some(&paused_non_break), &pause_on_break));
}

fn started() -> DndStateMachine {
    let mut sm = DndStateMachine::new();
    assert_eq!(sm.start(false), DndAction::NoOp);
    sm
}

#[test]
fn state_machine_waits_for_the_backend() {
    let mut sm = DndStateMachine::new();
    // A block already runs while the desktop is still being probed.
    assert_eq!(sm.set_desired(true), DndAction::NoOp);
    assert_eq!(sm.set_desired(true), DndAction::NoOp);
    assert_eq!(sm.start(false), DndAction::Acquire);
    assert_eq!(sm.on_acquire_complete(Ok(false)), DndAction::NoOp);
    assert!(sm.is_active());
    assert_eq!(sm.set_desired(false), DndAction::Restore(false));
}

#[test]
fn state_machine_undoes_what_a_killed_run_left_behind() {
    // No block runs anymore: notifications come back.
    let mut sm = DndStateMachine::new();
    assert_eq!(sm.start(true), DndAction::Restore(false));
    assert_eq!(sm.set_desired(false), DndAction::NoOp);
    assert_eq!(sm.on_restore_complete(Ok(())), DndAction::NoOp);
    assert_eq!(sm.set_desired(false), DndAction::NoOp);
    assert_eq!(sm.shutdown_restore_target(), None);

    // The block still runs: they are DeepWork's to turn back on at its end.
    let mut sm = DndStateMachine::new();
    assert_eq!(sm.set_desired(true), DndAction::NoOp);
    assert_eq!(sm.start(true), DndAction::Restore(false));
    assert_eq!(sm.on_restore_complete(Ok(())), DndAction::Acquire);
    assert_eq!(sm.on_acquire_complete(Ok(false)), DndAction::NoOp);
    assert_eq!(sm.set_desired(false), DndAction::Restore(false));
}

#[test]
fn state_machine_acquires_and_restores_when_os_dnd_was_off() {
    let mut sm = started();
    assert!(!sm.is_active());

    // Block starts -> acquire.
    assert_eq!(sm.set_desired(true), DndAction::Acquire);
    // Repeated poll while in flight is a no-op.
    assert_eq!(sm.set_desired(true), DndAction::NoOp);
    // OS reported DND was previously OFF (false), so DeepWork enabled it.
    assert_eq!(sm.on_acquire_complete(Ok(false)), DndAction::NoOp);
    assert!(sm.is_active());

    // Repeated polls while active are no-ops.
    assert_eq!(sm.set_desired(true), DndAction::NoOp);

    // Block ends -> restore OS DND to false.
    assert_eq!(sm.set_desired(false), DndAction::Restore(false));
    assert_eq!(sm.on_restore_complete(Ok(())), DndAction::NoOp);
    assert!(!sm.is_active());
    assert_eq!(sm.shutdown_restore_target(), None);
}

#[test]
fn state_machine_preserves_manually_enabled_os_dnd() {
    let mut sm = started();

    // Block starts -> acquire.
    assert_eq!(sm.set_desired(true), DndAction::Acquire);
    // OS reported DND was ALREADY ON (true).
    assert_eq!(sm.on_acquire_complete(Ok(true)), DndAction::NoOp);
    // DeepWork did not mutate OS state, so it does not claim ownership.
    assert!(!sm.is_active());

    // Subsequent polls while enforcing do not re-acquire.
    assert_eq!(sm.set_desired(true), DndAction::NoOp);

    // Block ends -> must NOT restore to false (leave manual OS DND enabled).
    assert_eq!(sm.set_desired(false), DndAction::NoOp);
    assert_eq!(sm.shutdown_restore_target(), None);
}

#[test]
fn state_machine_handles_mid_flight_flip_and_shutdown_restore() {
    let mut sm = started();

    // Block starts, then user disables pref before acquire completes.
    assert_eq!(sm.set_desired(true), DndAction::Acquire);
    assert_eq!(sm.set_desired(false), DndAction::NoOp);
    // Acquire finishes (prior was OFF) -> immediately restores to false!
    assert_eq!(sm.on_acquire_complete(Ok(false)), DndAction::Restore(false));
    // Before restore completes, user re-enables pref.
    assert_eq!(sm.set_desired(true), DndAction::NoOp);
    assert_eq!(sm.on_restore_complete(Ok(())), DndAction::Acquire);
    assert_eq!(sm.on_acquire_complete(Ok(false)), DndAction::NoOp);
    assert!(sm.is_active());

    // Clean app shutdown while active -> must synchronously restore false.
    assert_eq!(sm.shutdown_restore_target(), Some(false));
    assert!(!sm.is_active());
    // Calling shutdown a second time is idempotent.
    assert_eq!(sm.shutdown_restore_target(), None);
}

#[test]
fn state_machine_shutdown_does_not_overwrite_manual_dnd() {
    let mut sm = started();
    assert_eq!(sm.set_desired(true), DndAction::Acquire);
    assert_eq!(sm.on_acquire_complete(Ok(true)), DndAction::NoOp);
    assert_eq!(sm.shutdown_restore_target(), None);
}

#[test]
fn detect_linux_desktop_identifies_supported_and_unsupported_environments() {
    assert_eq!(
        detect_linux_desktop(Some("ubuntu:GNOME")),
        vec![DndBackendKind::Gnome]
    );
    assert_eq!(
        detect_linux_desktop(Some("KDE")),
        vec![DndBackendKind::KdePlasma]
    );
    assert_eq!(
        detect_linux_desktop(Some("XFCE")),
        vec![DndBackendKind::Xfce]
    );
    assert_eq!(detect_linux_desktop(Some("Hyprland")), vec![]);
    assert_eq!(detect_linux_desktop(Some("sway")), vec![]);
    assert_eq!(detect_linux_desktop(None), vec![]);
}

use std::cell::Cell;
use std::rc::Rc;

use deepwork_core::client::Client;
use deepwork_core::model::{BlockConfig, LockKind, PomodoroDetail, PomodoroPhase};
use deepwork_core::protocol::{BlockStatus, Capabilities, HardcoreStatus, NetStatus, Status};

use super::*;
use crate::util::tests::run_on_gtk_thread;
use crate::window::tests::test_app;

fn make_block(id: &str, name: &str, active: bool, locked: bool) -> BlockStatus {
    BlockStatus {
        id: id.into(),
        config: BlockConfig {
            name: name.into(),
            color: "blue".into(),
            lock: if locked {
                LockKind::Random
            } else {
                LockKind::None
            },
            ..Default::default()
        },
        active,
        enforcing: active,
        locked,
        session_locked: active && locked,
        settings_locked: locked,
        window_start: active.then_some(0.0),
        window_end: active.then_some(1500.0),
        ..Default::default()
    }
}

fn make_status(blocks: Vec<BlockStatus>) -> Status {
    Status {
        version: deepwork_core::VERSION.into(),
        now: 0.0,
        frozen_until: 0.0,
        freeze_skip_until: 0.0,
        freeze_exit_cooldown_until: 0.0,
        blocks,
        settings: Default::default(),
        net: NetStatus::default(),
        browser_policies: Default::default(),
        extension: Default::default(),
        hardcore: HardcoreStatus::default(),
        capabilities: Capabilities::all("Linux"),
        config_version: 1,
        configs_omitted: false,
        state_recovery: None,
        custom_lists: vec![],
    }
}

#[test]
fn offline_and_idle_states() {
    let offline = derive_mini_timer_state(None, 0.0);
    assert_eq!(offline.phase, MiniTimerPhase::Offline);
    assert_eq!(offline.phase_label, "Offline");
    assert_eq!(offline.countdown, "--:--");
    assert!(!offline.is_active);
    assert!(!offline.can_add_time);
    assert_eq!(offline.break_control, MiniTimerBreakControl::None);
    assert_eq!(offline.stop_control, MiniTimerStopControl::None);

    let idle = derive_mini_timer_state(
        Some(&make_status(vec![make_block("b1", "Work", false, false)])),
        0.0,
    );
    assert_eq!(idle.phase, MiniTimerPhase::Idle);
    assert_eq!(idle.phase_label, "Idle");
    assert_eq!(idle.countdown, "Ready");
    assert!(!idle.is_active);
    assert!(!idle.can_add_time);
    assert_eq!(idle.break_control, MiniTimerBreakControl::None);
    assert_eq!(idle.stop_control, MiniTimerStopControl::None);
}

#[test]
fn focus_single_and_multi_block_states() {
    let mut b1 = make_block("b1", "Deep Work", true, false);
    b1.config.allowance_minutes = 15;
    b1.allowance_left = 600.0;
    b1.window_end = Some(1500.0);

    let single = derive_mini_timer_state(Some(&make_status(vec![b1.clone()])), 0.0);
    assert_eq!(single.phase, MiniTimerPhase::Focus);
    assert_eq!(single.phase_label, "Focus");
    assert_eq!(single.phase_css_class, "active");
    assert_eq!(single.title, "Deep Work");
    assert_eq!(single.countdown, "25:00");
    assert!(single.is_active);
    assert!(single.can_add_time);
    assert!(!single.add_time_needs_confirm);
    assert!(matches!(
        single.break_control,
        MiniTimerBreakControl::TakeBreak { ref block_id, .. } if block_id == "b1"
    ));
    assert!(matches!(
        single.stop_control,
        MiniTimerStopControl::Stop { ref block_id, undo_grace: false, .. } if block_id == "b1"
    ));

    let mut b2 = make_block("b2", "Social", true, true);
    b2.window_end = Some(3600.0);
    let multi = derive_mini_timer_state(Some(&make_status(vec![b1, b2])), 0.0);
    assert_eq!(multi.phase, MiniTimerPhase::Focus);
    assert_eq!(multi.phase_css_class, "locked");
    assert_eq!(multi.title, "2 blocks");
    assert_eq!(multi.countdown, "1:00:00");
    assert_eq!(multi.primary_block_id.as_deref(), Some("b2"));
    assert!(multi.add_time_needs_confirm);
    assert!(matches!(
        multi.stop_control,
        MiniTimerStopControl::Unlock { ref block_id, state: UnlockActionState::Ready, .. } if block_id == "b2"
    ));
}

#[test]
fn manual_break_and_pomodoro_modes() {
    // Manual break
    let mut paused = make_block("b1", "Work", true, false);
    paused.enforcing = false;
    paused.on_break = true;
    paused.paused = true;
    paused.pause_until = 300.0;
    let brk = derive_mini_timer_state(Some(&make_status(vec![paused])), 0.0);
    assert_eq!(brk.phase, MiniTimerPhase::Break);
    assert_eq!(brk.phase_label, "Break");
    assert_eq!(brk.phase_css_class, "break");
    assert_eq!(brk.countdown, "05:00");
    assert!(matches!(
        brk.break_control,
        MiniTimerBreakControl::EndBreak { ref block_id, .. } if block_id == "b1"
    ));

    // Pomodoro focus
    let mut pomo_focus = make_block("p1", "Sprint", true, false);
    pomo_focus.pomodoro = Some((false, 900.0));
    pomo_focus.pomodoro_detail = Some(PomodoroDetail {
        phase: PomodoroPhase::Focus,
        seconds_until_switch: 900.0,
        cycle: 2,
        cycles_per_long_break: 4,
        break_total_seconds: 300.0,
    });
    let pf = derive_mini_timer_state(Some(&make_status(vec![pomo_focus])), 0.0);
    assert_eq!(pf.phase, MiniTimerPhase::PomodoroFocus);
    assert_eq!(pf.phase_label, "Pomodoro 2/4");
    assert_eq!(pf.countdown, "15:00");

    // Pomodoro break
    let mut pomo_break = make_block("p1", "Sprint", true, false);
    pomo_break.enforcing = false;
    pomo_break.on_break = true;
    pomo_break.pomodoro = Some((true, 240.0));
    pomo_break.pomodoro_detail = Some(PomodoroDetail {
        phase: PomodoroPhase::ShortBreak,
        seconds_until_switch: 240.0,
        cycle: 2,
        cycles_per_long_break: 4,
        break_total_seconds: 300.0,
    });
    let pb = derive_mini_timer_state(Some(&make_status(vec![pomo_break])), 0.0);
    assert_eq!(pb.phase, MiniTimerPhase::PomodoroBreak);
    assert_eq!(pb.phase_label, "Pomodoro Break");
    assert_eq!(pb.phase_css_class, "break");
    assert_eq!(pb.countdown, "04:00");
}

#[test]
fn frozen_state_hides_block_controls() {
    let mut status = make_status(vec![make_block("b1", "Work", true, true)]);
    status.frozen_until = 1800.0;
    let frozen = derive_mini_timer_state(Some(&status), 0.0);
    assert_eq!(frozen.phase, MiniTimerPhase::Frozen);
    assert_eq!(frozen.phase_label, "Frozen");
    assert_eq!(frozen.title, "Screen Frozen");
    assert_eq!(frozen.countdown, "30:00");
    assert!(frozen.is_active);
    assert!(!frozen.can_add_time);
    assert_eq!(frozen.break_control, MiniTimerBreakControl::None);
    assert_eq!(frozen.stop_control, MiniTimerStopControl::None);
}

#[test]
fn auto_show_only_triggers_on_inactive_to_active_transition() {
    assert!(should_auto_show(true, false, true));
    assert!(!should_auto_show(true, true, true));
    assert!(!should_auto_show(true, true, false));
    assert!(!should_auto_show(true, false, false));
    assert!(!should_auto_show(false, false, true));
}

#[test]
fn mini_timer_window_updates_from_store_while_main_ui_hidden() {
    run_on_gtk_thread(|| {
        let app = test_app();

        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-mini-timer-test.sock",
        )));
        store.set_ui_visible(false);

        let restored = Rc::new(Cell::new(false));
        let closed = Rc::new(Cell::new(false));
        let callbacks = MiniTimerCallbacks {
            on_restore: {
                let r = restored.clone();
                Rc::new(move || r.set(true))
            },
            on_take_break: Rc::new(|_| {}),
            on_add_time_confirm: Rc::new(|_, _| {}),
            on_stop: Rc::new(|_| {}),
            on_unlock: Rc::new(|_| {}),
            on_error: Rc::new(|_| {}),
            on_closed: {
                let c = closed.clone();
                Rc::new(move || c.set(true))
            },
        };

        let mini = MiniTimer::new(&app, store.clone(), callbacks);
        mini.show(false);
        assert!(mini.is_visible());
        assert!(store.mini_timer_visible());

        // Simulate a 1-second store update while the main window is hidden.
        let mut b = make_block("b1", "Deep Work", true, false);
        b.window_end = Some(deepwork_core::now() + 600.0);
        store.set_status(Ok(make_status(vec![b])), true);
        assert_eq!(mini.title_label.label(), "Deep Work");
        assert_eq!(mini.phase_pill.label(), "Focus");
        assert!(mini.add_time_btn.get_visible());
        assert!(mini.stop_btn.get_visible());

        // Clicking restore triggers callback.
        mini.restore_btn.emit_clicked();
        assert!(restored.get());

        // Hiding clears visibility on the store.
        mini.hide(false);
        assert!(!mini.is_visible());
        assert!(!store.mini_timer_visible());
    });
}

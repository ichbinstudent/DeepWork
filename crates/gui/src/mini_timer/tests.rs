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
        freeze_guard: Default::default(),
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
    assert_eq!(single.primary_block_name.as_deref(), Some("Deep Work"));
    assert_eq!(single.overflow_count, 0);
    assert_eq!(single.overflow_tooltip, None);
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
    assert_eq!(multi.title, "Social");
    assert_eq!(multi.primary_block_name.as_deref(), Some("Social"));
    assert_eq!(multi.overflow_count, 1);
    assert_eq!(
        multi.overflow_tooltip.as_deref(),
        Some("1 other active block:\nDeep Work — Focus")
    );
    assert_eq!(multi.countdown, "1:00:00");
    assert_eq!(multi.primary_block_id.as_deref(), Some("b2"));
    assert!(multi.add_time_needs_confirm);
    assert!(matches!(
        multi.stop_control,
        MiniTimerStopControl::Unlock { ref block_id, state: UnlockActionState::Ready, .. } if block_id == "b2"
    ));
}

#[test]
fn mixed_phase_primary_break_overrides_background_enforcement() {
    // Background block is actively enforcing and locked.
    let mut background = make_block("b1", "Deep Work", true, true);
    background.window_end = Some(1500.0);

    // Primary block (later window_end) is paused on a manual break.
    let mut primary_manual = make_block("b2", "Social", true, false);
    primary_manual.window_end = Some(3600.0);
    primary_manual.enforcing = false;
    primary_manual.on_break = true;
    primary_manual.paused = true;
    primary_manual.pause_until = 300.0;

    let manual_state = derive_mini_timer_state(
        Some(&make_status(vec![background.clone(), primary_manual])),
        0.0,
    );
    assert_eq!(manual_state.title, "Social");
    assert_eq!(manual_state.primary_block_name.as_deref(), Some("Social"));
    assert_eq!(manual_state.phase, MiniTimerPhase::Break);
    assert_eq!(manual_state.phase_label, "Break");
    assert_eq!(manual_state.phase_css_class, "break");
    assert_eq!(manual_state.countdown, "05:00");
    assert_eq!(manual_state.overflow_count, 1);
    assert_eq!(
        manual_state.overflow_tooltip.as_deref(),
        Some("1 other active block:\nDeep Work — Focus")
    );
    assert!(matches!(
        manual_state.break_control,
        MiniTimerBreakControl::EndBreak { ref block_id, ref block_name }
            if block_id == "b2" && block_name == "Social"
    ));

    // Primary block in Pomodoro short break while background block enforces.
    let mut primary_short = make_block("p2", "Sprint", true, false);
    primary_short.window_end = Some(3600.0);
    primary_short.enforcing = false;
    primary_short.on_break = true;
    primary_short.pomodoro = Some((true, 240.0));
    primary_short.pomodoro_detail = Some(PomodoroDetail {
        phase: PomodoroPhase::ShortBreak,
        seconds_until_switch: 240.0,
        cycle: 2,
        cycles_per_long_break: 4,
        break_total_seconds: 300.0,
    });
    let short_state = derive_mini_timer_state(
        Some(&make_status(vec![
            background.clone(),
            primary_short.clone(),
        ])),
        0.0,
    );
    assert_eq!(short_state.title, "Sprint");
    assert_eq!(short_state.phase, MiniTimerPhase::PomodoroBreak);
    assert_eq!(short_state.phase_label, "Pomodoro Break");
    assert_eq!(short_state.phase_css_class, "break");
    assert_eq!(short_state.countdown, "04:00");
    assert_eq!(short_state.overflow_count, 1);
    assert_eq!(
        short_state.overflow_tooltip.as_deref(),
        Some("1 other active block:\nDeep Work — Focus")
    );

    // Primary block in Pomodoro long break while background block enforces.
    let mut primary_long = primary_short;
    primary_long.pomodoro_detail.as_mut().unwrap().phase = PomodoroPhase::LongBreak;
    primary_long
        .pomodoro_detail
        .as_mut()
        .unwrap()
        .seconds_until_switch = 900.0;
    let long_state = derive_mini_timer_state(
        Some(&make_status(vec![background.clone(), primary_long])),
        0.0,
    );
    assert_eq!(long_state.title, "Sprint");
    assert_eq!(long_state.phase, MiniTimerPhase::PomodoroBreak);
    assert_eq!(long_state.phase_label, "Long Break");
    assert_eq!(long_state.phase_css_class, "break");
    assert_eq!(long_state.countdown, "15:00");
    assert_eq!(long_state.overflow_count, 1);

    // Primary unlocked focus while background block is locked -> primary phase_css_class is "active".
    let mut primary_unlocked = make_block("b3", "Writing", true, false);
    primary_unlocked.window_end = Some(3600.0);
    primary_unlocked.config.allowance_minutes = 15;
    primary_unlocked.allowance_left = 600.0;
    let unlocked_state = derive_mini_timer_state(
        Some(&make_status(vec![
            background.clone(),
            primary_unlocked.clone(),
        ])),
        0.0,
    );
    assert_eq!(unlocked_state.title, "Writing");
    assert_eq!(unlocked_state.phase, MiniTimerPhase::Focus);
    assert_eq!(unlocked_state.phase_css_class, "active");
    assert!(matches!(
        unlocked_state.break_control,
        MiniTimerBreakControl::TakeBreak { ref tooltip, .. } if tooltip.contains("Writing")
    ));

    // Cooldown tooltip also includes primary block name in multi-block sessions.
    primary_unlocked.break_cooldown_until = 180.0;
    let cooldown_state =
        derive_mini_timer_state(Some(&make_status(vec![background, primary_unlocked])), 0.0);
    assert!(matches!(
        cooldown_state.break_control,
        MiniTimerBreakControl::Cooldown { ref tooltip, .. } if tooltip.contains("Writing")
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

fn noop_callbacks() -> MiniTimerCallbacks {
    MiniTimerCallbacks {
        on_restore: Rc::new(|| {}),
        on_take_break: Rc::new(|_| {}),
        on_add_time_confirm: Rc::new(|_, _| {}),
        on_stop: Rc::new(|_| {}),
        on_unlock: Rc::new(|_| {}),
        on_error: Rc::new(|_| {}),
        on_closed: Rc::new(|| {}),
    }
}

#[test]
fn phase_announcements_cover_all_seven_phases_and_deduplicate_ticks() {
    use crate::announce::Announcer;

    // 1. Offline (High priority)
    let offline = derive_mini_timer_state(None, 0.0);
    let a_offline = mini_timer_announcement(&offline);
    assert_eq!(a_offline.key, "offline");
    assert_eq!(a_offline.message, "DeepWork service offline.");
    assert!(a_offline.urgent);

    // 2. Idle (Medium priority)
    let idle = derive_mini_timer_state(Some(&make_status(vec![])), 0.0);
    let a_idle = mini_timer_announcement(&idle);
    assert_eq!(a_idle.key, "idle");
    assert_eq!(a_idle.message, "No active focus session.");
    assert!(!a_idle.urgent);

    // 3. Focus (Medium priority) + 1-second tick deduplication
    let b1 = make_block("b1", "Deep Work", true, false);
    let focus_t0 = derive_mini_timer_state(Some(&make_status(vec![b1.clone()])), 0.0);
    let focus_t1 = derive_mini_timer_state(Some(&make_status(vec![b1])), 1.0);
    assert_ne!(focus_t0.countdown, focus_t1.countdown);
    let a_focus_t0 = mini_timer_announcement(&focus_t0);
    let a_focus_t1 = mini_timer_announcement(&focus_t1);
    assert_eq!(a_focus_t0, a_focus_t1);
    assert_eq!(a_focus_t0.message, "Focus: Deep Work.");
    assert!(!a_focus_t0.urgent);

    // 4. PomodoroFocus (Medium priority) + 1-second tick deduplication
    let mut pf = make_block("p1", "Sprint", true, false);
    pf.pomodoro = Some((false, 900.0));
    pf.pomodoro_detail = Some(PomodoroDetail {
        phase: PomodoroPhase::Focus,
        seconds_until_switch: 900.0,
        cycle: 2,
        cycles_per_long_break: 4,
        break_total_seconds: 300.0,
    });
    let pf_t0 = derive_mini_timer_state(Some(&make_status(vec![pf.clone()])), 0.0);
    pf.pomodoro_detail.as_mut().unwrap().seconds_until_switch = 899.0;
    let pf_t1 = derive_mini_timer_state(Some(&make_status(vec![pf])), 1.0);
    assert_ne!(pf_t0.countdown, pf_t1.countdown);
    let a_pf = mini_timer_announcement(&pf_t0);
    assert_eq!(a_pf, mini_timer_announcement(&pf_t1));
    assert_eq!(a_pf.message, "Pomodoro 2/4: Sprint.");
    assert!(!a_pf.urgent);

    // 5. Break (Medium priority)
    let mut paused = make_block("b1", "Work", true, false);
    paused.enforcing = false;
    paused.on_break = true;
    paused.paused = true;
    paused.pause_until = 300.0;
    let brk_t0 = derive_mini_timer_state(Some(&make_status(vec![paused.clone()])), 0.0);
    let brk_t1 = derive_mini_timer_state(Some(&make_status(vec![paused])), 1.0);
    assert_ne!(brk_t0.countdown, brk_t1.countdown);
    let a_brk = mini_timer_announcement(&brk_t0);
    assert_eq!(a_brk, mini_timer_announcement(&brk_t1));
    assert_eq!(a_brk.message, "Break: Work.");
    assert!(!a_brk.urgent);

    // 6. PomodoroBreak (Medium priority, both short and long break)
    let mut pb = make_block("p1", "Sprint", true, false);
    pb.enforcing = false;
    pb.on_break = true;
    pb.pomodoro = Some((true, 240.0));
    pb.pomodoro_detail = Some(PomodoroDetail {
        phase: PomodoroPhase::ShortBreak,
        seconds_until_switch: 240.0,
        cycle: 2,
        cycles_per_long_break: 4,
        break_total_seconds: 300.0,
    });
    let pb_short = derive_mini_timer_state(Some(&make_status(vec![pb.clone()])), 0.0);
    let a_pb_short = mini_timer_announcement(&pb_short);
    assert_eq!(a_pb_short.message, "Pomodoro Break: Sprint.");
    assert!(!a_pb_short.urgent);

    pb.pomodoro_detail.as_mut().unwrap().phase = PomodoroPhase::LongBreak;
    let pb_long = derive_mini_timer_state(Some(&make_status(vec![pb])), 0.0);
    let a_pb_long = mini_timer_announcement(&pb_long);
    assert_eq!(a_pb_long.message, "Long Break: Sprint.");
    assert_ne!(a_pb_short.key, a_pb_long.key);
    assert!(!a_pb_long.urgent);

    // 7. Frozen (High priority) + 1-second tick deduplication
    let mut frozen_status = make_status(vec![]);
    frozen_status.frozen_until = 1800.0;
    let frz_t0 = derive_mini_timer_state(Some(&frozen_status), 0.0);
    let frz_t1 = derive_mini_timer_state(Some(&frozen_status), 1.0);
    assert_ne!(frz_t0.countdown, frz_t1.countdown);
    let a_frz = mini_timer_announcement(&frz_t0);
    assert_eq!(a_frz, mini_timer_announcement(&frz_t1));
    assert_eq!(a_frz.key, "frozen");
    assert_eq!(a_frz.message, "Screen frozen.");
    assert!(a_frz.urgent);

    // Verify Announcer deduplicates 1-second ticks while announcing transitions.
    let mut announcer = Announcer::new();
    assert!(!announcer.check_change(PHASE_ANNOUNCE_KEY, &a_idle.key, false));
    assert!(announcer.check_change(PHASE_ANNOUNCE_KEY, &a_focus_t0.key, false));
    assert!(!announcer.check_change(PHASE_ANNOUNCE_KEY, &a_focus_t1.key, false));
    assert!(announcer.check_change(PHASE_ANNOUNCE_KEY, &a_brk.key, false));
    assert!(announcer.check_change(PHASE_ANNOUNCE_KEY, &a_frz.key, false));
    assert!(announcer.check_change(PHASE_ANNOUNCE_KEY, &a_offline.key, true));
}

#[test]
fn mini_timer_is_resizable_reflowable_and_exposes_status_semantics() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-mini-timer-a11y-test.sock",
        )));
        let mini = MiniTimer::new(&app, store.clone(), noop_callbacks());

        // Window allows natural resizing for 200% text scaling.
        assert!(mini.window.is_resizable());

        // Header title_box, controls, and body use adw::WrapBox for reflow.
        let title_box = mini
            .phase_pill
            .parent()
            .expect("phase_pill should have a parent");
        assert!(
            title_box.is::<adw::WrapBox>(),
            "title_box should be an adw::WrapBox"
        );

        let controls_parent = mini
            .break_btn
            .parent()
            .expect("break_btn should have a parent");
        assert!(
            controls_parent.is::<adw::WrapBox>(),
            "controls should be an adw::WrapBox"
        );

        // Countdown is grouped inside an AccessibleRole::Status container inside a WrapBox body.
        let status_container = mini
            .countdown_label
            .parent()
            .expect("countdown_label should have a status parent");
        assert_eq!(
            status_container.accessible_role(),
            gtk::AccessibleRole::Status
        );
        let body_parent = status_container
            .parent()
            .expect("status region should have a body parent");
        assert!(
            body_parent.is::<adw::WrapBox>(),
            "body should be an adw::WrapBox"
        );

        // Countdown is linked to title_label and phase_pill via LabelledBy.
        assert!(gtk::test_accessible_has_relation(
            &mini.countdown_label,
            gtk::AccessibleRelation::LabelledBy,
        ));

        // Decorative status dot has Presentation role and Hidden state.
        assert_eq!(
            mini.dot.accessible_role(),
            gtk::AccessibleRole::Presentation
        );
        assert!(gtk::test_accessible_has_state(
            &mini.dot,
            gtk::AccessibleState::Hidden,
        ));

        // Full block title syncs to tooltip and accessible label without 14-char cap.
        let long_title = "Quarterly Architecture Review";
        let mut b = make_block("b1", long_title, true, false);
        b.window_end = Some(deepwork_core::now() + 900.0);
        mini.show(false);
        store.set_status(Ok(make_status(vec![b])), true);
        assert_eq!(mini.title_label.label(), long_title);
        assert_eq!(mini.title_label.tooltip_text().as_deref(), Some(long_title));
        crate::util::tests::assert_accessible_label(&mini.title_label, long_title);

        mini.hide(false);
    });
}

#[test]
fn mini_timer_announces_only_phase_changes_when_visible_and_main_ui_hidden() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-mini-timer-announce-test.sock",
        )));
        store.set_ui_visible(false);
        // Seed store in Idle so startup is non-offline.
        store.set_status(Ok(make_status(vec![])), true);

        let mini = MiniTimer::new(&app, store.clone(), noop_callbacks());

        // Showing in Idle seeds announcer silently (no startup burst).
        let startup = crate::announce::capture_announcements(|| {
            mini.show(false);
            crate::util::tests::pump_events();
        });
        assert!(
            startup.is_empty(),
            "opening MiniTimer in Idle should not emit a startup announcement, got: {startup:?}"
        );

        // Transition Idle -> Focus emits Medium priority announcement on window.
        let now = deepwork_core::now();
        let mut b = make_block("b1", "Deep Work", true, false);
        b.window_end = Some(now + 600.0);
        let focus_ann = crate::announce::capture_announcements(|| {
            store.set_status(Ok(make_status(vec![b.clone()])), true);
        });
        assert_eq!(focus_ann.len(), 1);
        assert_eq!(
            focus_ann[0].widget,
            mini.window.clone().upcast::<gtk::Widget>()
        );
        assert_eq!(focus_ann[0].message, "Focus: Deep Work.");
        assert_eq!(
            focus_ann[0].priority,
            gtk::AccessibleAnnouncementPriority::Medium
        );

        // 1-second tick within Focus produces no announcement.
        b.window_end = Some(now + 599.0);
        let tick_ann = crate::announce::capture_announcements(|| {
            store.set_status(Ok(make_status(vec![b.clone()])), true);
        });
        assert!(tick_ann.is_empty(), "1-second tick should not announce");

        // Transition Focus -> Frozen emits High priority announcement.
        let mut frozen = make_status(vec![b.clone()]);
        frozen.frozen_until = now + 300.0;
        let frozen_ann = crate::announce::capture_announcements(|| {
            store.set_status(Ok(frozen), true);
        });
        assert_eq!(frozen_ann.len(), 1);
        assert_eq!(frozen_ann[0].message, "Screen frozen.");
        assert_eq!(
            frozen_ann[0].priority,
            gtk::AccessibleAnnouncementPriority::High
        );

        // While main window is visible, phase changes are recorded silently without announcing.
        store.set_ui_visible(true);
        let while_main_visible = crate::announce::capture_announcements(|| {
            store.set_status(Ok(make_status(vec![b.clone()])), true);
        });
        assert!(
            while_main_visible.is_empty(),
            "MiniTimer must not announce while main window is visible"
        );

        // Hiding main window later and receiving another tick in the same phase does NOT replay.
        store.set_ui_visible(false);
        b.window_end = Some(now + 598.0);
        let after_hide_tick = crate::announce::capture_announcements(|| {
            store.set_status(Ok(make_status(vec![b])), true);
        });
        assert!(
            after_hide_tick.is_empty(),
            "hiding main window must not replay an already-recorded phase"
        );

        // Transition to Offline while main window hidden emits High priority announcement.
        let offline_ann = crate::announce::capture_announcements(|| {
            store.set_status(
                Err(deepwork_core::client::ClientError::Refused {
                    message: "connection refused".into(),
                    code: None,
                }),
                true,
            );
        });
        assert_eq!(offline_ann.len(), 1);
        assert_eq!(offline_ann[0].message, "DeepWork service offline.");
        assert_eq!(
            offline_ann[0].priority,
            gtk::AccessibleAnnouncementPriority::High
        );

        mini.hide(false);
        crate::util::tests::pump_events();
    });
}

#[test]
fn mini_timer_announces_initial_offline_on_startup_when_main_ui_hidden() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-mini-timer-offline-startup-test.sock",
        )));
        store.set_ui_visible(false);

        let mini = MiniTimer::new(&app, store, noop_callbacks());
        let startup = crate::announce::capture_announcements(|| {
            mini.show(false);
            crate::util::tests::pump_events();
        });
        assert_eq!(startup.len(), 1);
        assert_eq!(startup[0].message, "DeepWork service offline.");
        assert_eq!(
            startup[0].priority,
            gtk::AccessibleAnnouncementPriority::High
        );

        mini.hide(false);
        crate::util::tests::pump_events();
    });
}

#[test]
fn mini_timer_multi_block_overflow_badge_tooltips_and_a11y_labels() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-mini-timer-overflow-test.sock",
        )));
        let mini = MiniTimer::new(&app, store.clone(), noop_callbacks());
        mini.show(false);

        let now = deepwork_core::now();

        // Single-block session hides the overflow badge.
        let mut b1 = make_block("b1", "Deep Work", true, false);
        b1.window_end = Some(now + 1500.0);
        store.set_status(Ok(make_status(vec![b1.clone()])), true);
        assert_eq!(mini.title_label.label(), "Deep Work");
        assert!(!mini.overflow_badge.get_visible());
        crate::util::tests::assert_accessible_label(
            &mini.add_time_btn,
            "Add 15 minutes to Deep Work",
        );

        // Two-block session displays b2's name + "+1" badge and targets b2 in tooltips & a11y.
        let mut b2 = make_block("b2", "Social", true, true);
        b2.window_end = Some(now + 3600.0);
        b2.config.allowance_minutes = 15;
        b2.allowance_left = 600.0;
        store.set_status(Ok(make_status(vec![b1.clone(), b2.clone()])), true);
        assert_eq!(mini.title_label.label(), "Social");
        assert!(mini.overflow_badge.get_visible());
        assert_eq!(mini.overflow_badge.label(), "+1");
        assert_eq!(
            mini.overflow_badge.tooltip_text().as_deref(),
            Some("1 other active block:\nDeep Work — Focus")
        );
        crate::util::tests::assert_accessible_label(&mini.add_time_btn, "Add 15 minutes to Social");
        assert_eq!(
            mini.add_time_btn.tooltip_text().as_deref(),
            Some("Add 15 minutes to Social…")
        );
        assert!(
            mini.break_btn
                .tooltip_text()
                .as_deref()
                .is_some_and(|t| t.contains("Social")),
            "break tooltip should include primary block name, got: {:?}",
            mini.break_btn.tooltip_text()
        );
        assert!(
            mini.stop_btn
                .tooltip_text()
                .as_deref()
                .is_some_and(|t| t.contains("Social")),
            "stop/unlock tooltip should include primary block name, got: {:?}",
            mini.stop_btn.tooltip_text()
        );

        // Mixed-phase session: primary b2 paused on manual break while b1 enforces.
        let mut b2_break = b2;
        b2_break.enforcing = false;
        b2_break.on_break = true;
        b2_break.paused = true;
        b2_break.pause_until = now + 300.0;
        store.set_status(Ok(make_status(vec![b1, b2_break])), true);
        assert_eq!(mini.title_label.label(), "Social");
        assert_eq!(mini.phase_pill.label(), "Break");
        assert_eq!(mini.break_btn.label().as_deref(), Some("End"));
        assert_eq!(
            mini.break_btn.tooltip_text().as_deref(),
            Some("End break for Social")
        );
        assert!(mini.overflow_badge.get_visible());
        assert_eq!(mini.overflow_badge.label(), "+1");
        assert_eq!(
            mini.overflow_badge.tooltip_text().as_deref(),
            Some("1 other active block:\nDeep Work — Focus")
        );

        mini.hide(false);
        crate::util::tests::pump_events();
    });
}

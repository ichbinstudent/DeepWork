use gtk::gdk;

use super::{CalloutRect, CalloutState, bridge_corridor, clamp_callout_rect, is_unmodified_escape};

#[test]
fn callout_rect_contains_points_including_edges() {
    let rect = CalloutRect::new(10.0, 20.0, 100.0, 24.0);
    assert!(rect.contains(10.0, 20.0));
    assert!(rect.contains(110.0, 44.0));
    assert!(rect.contains(60.0, 32.0));
    assert!(!rect.contains(9.9, 32.0));
    assert!(!rect.contains(110.1, 32.0));
    assert!(!rect.contains(60.0, 19.9));
    assert!(!rect.contains(60.0, 44.1));
}

#[test]
fn bridge_corridor_spans_gap_above_and_below_trigger() {
    // Callout 6px above trigger cell
    let trigger = CalloutRect::new(100.0, 60.0, 12.0, 26.0);
    let callout_above = CalloutRect::new(50.0, 30.0, 112.0, 24.0);
    let bridge = bridge_corridor(trigger, callout_above).expect("bridge above");
    assert_eq!(bridge.y, 54.0);
    assert_eq!(bridge.h, 6.0);
    // Corridor is narrow around the trigger and clamped within the callout bounds
    assert!(bridge.x >= callout_above.x);
    assert!(bridge.right() <= callout_above.right());
    assert!(bridge.contains(106.0, 57.0));
    assert!(!bridge.contains(55.0, 57.0));

    // Callout 6px below trigger cell
    let callout_below = CalloutRect::new(50.0, 92.0, 112.0, 24.0);
    let bridge_below = bridge_corridor(trigger, callout_below).expect("bridge below");
    assert_eq!(bridge_below.y, 86.0);
    assert_eq!(bridge_below.h, 6.0);
    assert!(bridge_below.contains(106.0, 89.0));
    assert!(!bridge_below.contains(55.0, 89.0));

    // Overlapping callout needs no bridge
    let overlapping = CalloutRect::new(50.0, 50.0, 112.0, 24.0);
    assert_eq!(bridge_corridor(trigger, overlapping), None);
}

#[test]
fn callout_state_retains_pointer_in_rect_and_bridge() {
    let mut state: CalloutState<usize> = CalloutState::default();
    assert!(!state.is_visible());
    assert!(!state.contains_pointer(105.0, 40.0));

    let trigger = CalloutRect::new(100.0, 60.0, 16.0, 40.0);
    let rect = CalloutRect::new(50.0, 30.0, 116.0, 24.0);
    state.set_visible(3, rect, trigger);

    assert!(state.is_visible());
    assert_eq!(state.active(), Some(3));
    // Inside callout pill
    assert!(state.contains_pointer(70.0, 40.0));
    // Inside 6px bridge corridor between trigger and callout
    assert!(state.contains_pointer(108.0, 57.0));
    // Outside both callout and bridge (e.g. adjacent column in the gap)
    assert!(!state.contains_pointer(55.0, 57.0));
    // Below callout (on trigger itself is handled by widget hit-testing)
    assert!(!state.contains_pointer(108.0, 75.0));
}

#[test]
fn callout_state_escape_dismisses_and_resets_on_target_change() {
    let mut state: CalloutState<(usize, usize)> = CalloutState::default();
    let cell_a = (2, 18);
    let cell_b = (2, 19);
    let trigger = CalloutRect::new(100.0, 60.0, 12.0, 26.0);
    let rect = CalloutRect::new(50.0, 30.0, 112.0, 24.0);

    // Dismissing when hidden is a no-op returning false.
    assert!(!state.dismiss());

    // Show callout for cell_a.
    assert!(state.should_show(cell_a));
    state.set_visible(cell_a, rect, trigger);
    assert!(state.is_visible());

    // First Escape dismisses the callout and suppresses re-showing for cell_a.
    assert!(state.dismiss());
    assert!(!state.is_visible());
    assert!(!state.contains_pointer(70.0, 40.0));
    assert!(!state.should_show(cell_a));

    // Second Escape returns false so callers can let Escape propagate.
    assert!(!state.dismiss());

    // Moving to a different target resets dismissal.
    state.on_target_changed(Some(cell_b));
    assert!(state.should_show(cell_b));
    assert!(state.should_show(cell_a));

    // Dismissing again and leaving (None) also resets dismissal.
    state.set_visible(cell_b, rect, trigger);
    assert!(state.dismiss());
    assert!(!state.should_show(cell_b));
    state.on_target_changed(None);
    assert!(state.should_show(cell_b));
}

#[test]
fn unmodified_escape_ignores_modified_shortcuts() {
    assert!(is_unmodified_escape(
        gdk::Key::Escape,
        gdk::ModifierType::empty()
    ));
    assert!(is_unmodified_escape(
        gdk::Key::Escape,
        gdk::ModifierType::LOCK_MASK
    ));
    assert!(!is_unmodified_escape(
        gdk::Key::Escape,
        gdk::ModifierType::SHIFT_MASK
    ));
    assert!(!is_unmodified_escape(
        gdk::Key::Escape,
        gdk::ModifierType::CONTROL_MASK
    ));
    assert!(!is_unmodified_escape(
        gdk::Key::Escape,
        gdk::ModifierType::ALT_MASK
    ));
    assert!(!is_unmodified_escape(
        gdk::Key::Escape,
        gdk::ModifierType::SUPER_MASK
    ));
    assert!(!is_unmodified_escape(
        gdk::Key::Return,
        gdk::ModifierType::empty()
    ));
}

#[test]
fn clamp_callout_rect_respects_bounds() {
    let (x, y) = clamp_callout_rect(42.0, -10.0, 12.0, 140.0, 24.0, 40.0, 200.0, 2.0, 180.0);
    assert_eq!((x, y), (40.0, 12.0));
}

#[test]
fn populate_hook_rows_sets_event_specific_accessible_labels() {
    use std::rc::Rc;

    use adw::prelude::*;

    use crate::hooks::HOOK_EVENTS;
    use crate::prefs::HookSet;
    use crate::util::tests::{assert_accessible_label, run_on_gtk_thread};

    fn find_button_with_label(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(btn) = root.downcast_ref::<gtk::Button>()
            && btn.label().as_deref() == Some(label)
        {
            return Some(btn.clone());
        }
        let mut child = root.first_child();
        while let Some(c) = child {
            if let Some(found) = find_button_with_label(&c, label) {
                return Some(found);
            }
            child = c.next_sibling();
        }
        None
    }

    run_on_gtk_thread(|| {
        let group = adw::PreferencesGroup::new();
        let rows = super::hooks::populate_hook_rows(
            &group,
            &HookSet::default(),
            false,
            Rc::new(|_, _| {}),
            Rc::new(|| (None, None, 10)),
        );
        assert_eq!(rows.len(), HOOK_EVENTS.len());
        for (row, &(kind, title)) in rows.iter().zip(HOOK_EVENTS.iter()) {
            let btn = find_button_with_label(row.upcast_ref(), "Test")
                .expect("hook row should have a Test button");
            assert_eq!(btn.label().as_deref(), Some("Test"));
            assert_accessible_label(&btn, &format!("Test {title}"));
            let tooltip = btn.tooltip_text().expect("Test button should have tooltip");
            assert!(
                tooltip.contains(title),
                "tooltip should include human-readable title {title:?}, got {tooltip:?}"
            );
            assert!(
                !tooltip.contains(kind),
                "tooltip must not expose raw event key {kind:?}, got {tooltip:?}"
            );
        }
    });
}

#[test]
fn populate_hook_rows_commits_dirty_edit_on_test_when_apply_on_button_is_true() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use adw::prelude::*;

    use crate::prefs::HookSet;
    use crate::util::tests::{pump_events, run_on_gtk_thread};

    fn find_button_with_label(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(btn) = root.downcast_ref::<gtk::Button>()
            && btn.label().as_deref() == Some(label)
        {
            return Some(btn.clone());
        }
        let mut child = root.first_child();
        while let Some(c) = child {
            if let Some(found) = find_button_with_label(&c, label) {
                return Some(found);
            }
            child = c.next_sibling();
        }
        None
    }

    run_on_gtk_thread(|| {
        let saved: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let group = adw::PreferencesGroup::new();
        let rows = super::hooks::populate_hook_rows(
            &group,
            &HookSet::default(),
            true,
            {
                let saved = saved.clone();
                Rc::new(move |kind, cmd| {
                    saved.borrow_mut().push((kind.to_string(), cmd));
                })
            },
            Rc::new(|| (None, None, 5)),
        );

        let first = &rows[0];
        first.set_text("echo saved-on-test");
        pump_events();
        assert!(
            saved.borrow().is_empty(),
            "typing with apply_on_button=true should not save immediately"
        );

        let btn = find_button_with_label(first.upcast_ref(), "Test").expect("Test button");
        btn.emit_clicked();
        pump_events();

        assert_eq!(
            saved.borrow().as_slice(),
            &[(
                "block_started".to_string(),
                "echo saved-on-test".to_string()
            )],
            "clicking Test should commit dirty row edit via on_change"
        );
        assert_eq!(first.text().as_str(), "echo saved-on-test");

        // Wait for async test command completion so Test button re-enables, then click again
        // without editing: should NOT fire a duplicate save.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !btn.is_sensitive() && std::time::Instant::now() < deadline {
            pump_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(btn.is_sensitive(), "Test button should re-enable after run");
        btn.emit_clicked();
        pump_events();
        assert_eq!(
            saved.borrow().len(),
            1,
            "clicking Test on a clean row should not trigger a redundant save"
        );
    });
}

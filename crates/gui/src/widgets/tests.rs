use super::*;
use crate::hooks::HOOK_EVENTS;
use crate::prefs::HookSet;
use crate::util::tests::{Find, assert_accessible_label, run_on_gtk_thread};
use std::rc::Rc;

/// An item, a callout 6 px above it, and one below.
fn item() -> [Rect; 3] {
    let callout = |y| Rect::new(50.0, y, 112.0, 24.0);
    [
        Rect::new(100.0, 60.0, 12.0, 26.0),
        callout(30.0),
        callout(92.0),
    ]
}

#[test]
fn rectangles_contain_their_edges() {
    let rect = Rect::new(10.0, 20.0, 100.0, 24.0);
    for (x, y, expected) in [
        (10.0, 20.0, true),
        (110.0, 44.0, true),
        (60.0, 32.0, true),
        (9.9, 32.0, false),
        (110.1, 32.0, false),
        (60.0, 19.9, false),
        (60.0, 44.1, false),
    ] {
        assert_eq!(rect.contains(x, y), expected, "{x}, {y}");
    }
}

#[test]
fn the_pointer_can_move_from_an_item_to_its_callout() {
    let [item, above, below] = item();
    for (callout, y) in [(above, 54.0), (below, 86.0)] {
        let bridge = bridge(item, callout).unwrap();
        assert_eq!((bridge.y, bridge.h), (y, 6.0));
        assert!(bridge.x >= callout.x && bridge.right() <= callout.right());
        assert!(bridge.contains(106.0, y + 3.0));
        // The neighbors of the item stay reachable.
        assert!(!bridge.contains(55.0, y + 3.0));
        let mut state = CalloutState::default();
        assert!(!state.contains(106.0, y + 3.0));
        state.set_visible(3, callout, item);
        assert!(state.contains(106.0, y + 3.0));
        assert!(state.contains(70.0, callout.y + 10.0));
        assert!(!state.contains(55.0, y + 3.0));
        // The item itself is up to the widget.
        assert!(!state.contains(106.0, 70.0));
    }
    // There is no gap to an overlapping callout.
    assert_eq!(bridge(item, Rect { y: 50.0, ..above }), None);
}

#[test]
fn a_dismissed_callout_stays_hidden_until_the_target_changes() {
    let [item, callout, _] = item();
    let mut state = CalloutState::default();
    // There is nothing to dismiss, so Escape does what it usually does.
    assert!(!state.dismiss());
    for next in [Some("b"), None] {
        assert!(state.should_show("a"));
        state.set_visible("a", callout, item);
        assert!(state.dismiss());
        assert!(!state.contains(70.0, 40.0) && !state.should_show("a"));
        assert!(!state.dismiss());
        state.change_to(Some("a"));
        assert!(!state.should_show("a"));
        state.change_to(next);
    }
}

#[test]
fn callouts_stay_within_the_visible_part() {
    let within = Rect::new(40.0, 2.0, 160.0, 178.0);
    let place = |x, y| {
        let trigger = Rect::new(x, y, 0.0, 10.0);
        let callout = place_callout((140.0, 24.0), trigger, 12.0, within);
        assert_eq!((callout.w, callout.h), (140.0, 24.0));
        (callout.x, callout.y)
    };
    assert_eq!(place(120.0, 80.0), (50.0, 50.0));
    // Near the left and the top edge, and near the right one.
    assert_eq!(place(42.0, 20.0), (40.0, 12.0));
    assert_eq!(place(198.0, 80.0), (60.0, 50.0));
}

#[test]
fn populate_hook_rows_sets_event_specific_accessible_labels() {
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
            let btn = row.button("Test");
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

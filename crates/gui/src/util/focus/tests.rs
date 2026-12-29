use super::*;
use crate::util::tests::{Find, pump_events, run_on_gtk_thread, wait_for};
use crate::util::{hbox, set_row_key, spawn, vbox};
use crate::window::tests::test_app;
use deepwork_core::testing::rows;

/// A window with buttons, a field, a switch, a list and a banner. The widgets
/// called "hidden", "no list" and "off" can't have the focus.
struct Scene {
    window: adw::ApplicationWindow,
    content: gtk::Box,
    widgets: Vec<(&'static str, gtk::Widget)>,
}

impl Scene {
    fn new() -> Self {
        let content = vbox(12).build();
        let list = |row: &adw::PreferencesRow| {
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .build();
            list.append(row);
            list
        };
        let switch = adw::SwitchRow::builder().title("Protection").build();
        let row = || {
            adw::ActionRow::builder()
                .title("Active block")
                .activatable(true)
                .build()
        };
        let filled = row();
        set_row_key(&filled, "active-1");
        content.append(&list(switch.upcast_ref()));
        let banner = adw::Banner::builder()
            .title("Restored")
            .button_label("Dismiss")
            .revealed(true);
        let [a, b, last, hidden, off] =
            ["a", "b", "last", "hidden", "off"].map(gtk::Button::with_label);
        let widgets: Vec<(_, gtk::Widget)> = vec![
            ("banner", banner.build().upcast()),
            ("a", a.upcast()),
            ("b", b.upcast()),
            ("entry", gtk::Entry::new().upcast()),
            ("hidden", hidden.upcast()),
            ("off", off.upcast()),
            ("no list", list(row().upcast_ref()).upcast()),
            ("list", list(filled.upcast_ref()).upcast()),
            ("last", last.upcast()),
        ];
        widgets
            .iter()
            .for_each(|(_, widget)| content.append(widget));
        let window = adw::ApplicationWindow::builder()
            .application(&test_app())
            .content(&content)
            .build();
        let mut scene = Self {
            window,
            content,
            widgets,
        };
        scene.widgets.push(("switch", switch.upcast()));
        scene.get("hidden").set_visible(false);
        scene.get("no list").set_visible(false);
        scene.get("off").set_sensitive(false);
        scene.window.present();
        pump_events();
        scene
    }

    fn get(&self, name: &str) -> &gtk::Widget {
        &self.widgets.iter().find(|(n, _)| *n == name).unwrap().1
    }

    /// The widgets with these names, which have commas between them.
    fn all(&self, names: &str) -> Vec<&gtk::Widget> {
        names
            .split(", ")
            .filter(|n| !n.is_empty())
            .map(|n| self.get(n))
            .collect()
    }

    fn focus(&self, name: &str) {
        assert!(
            self.get(name).child_focus(gtk::DirectionType::TabForward)
                || self.get(name).grab_focus()
        );
        self.assert_focus(name);
    }

    #[track_caller]
    fn assert_focus(&self, name: &str) {
        pump_events();
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window);
        assert_eq!(focus.is_some(), !name.is_empty(), "{name}");
        assert!(
            name.is_empty() || has_focus_within(self.get(name)),
            "{name}: {focus:?}"
        );
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

#[test]
fn the_focus_comes_back_after_a_request() {
    run_on_gtk_thread(|| {
        // What is turned off meanwhile, where the user moves the focus, and
        // what is on again at the end.
        for [before, watched, target, off, moved, on, fallbacks, after] in rows(
            "a      | a        | a      | a        |   | a        |                       | a
             a      | a        | a      | a        | b | a        |                       | b
             b      | a        | a      | b        |   | b        |                       |
             a      | a, entry | entry  | a, entry |   | a, entry |                       | entry
             switch | switch   | switch | switch   |   | switch   |                       | switch
             a      | a        | a      | a        |   |          | hidden, off, list, a  | list
             a      | a        | a      | a        |   | a        | last                  | a
             a      | a        | a      | a        | b |          | last                  | b
             a      | a        | a      | gone     |   |          | last                  | last",
        ) {
            let mut scene = Scene::new();
            scene.focus(before);
            let guard = AsyncFocusGuard::capture_any(&scene.all(watched), scene.get(target));
            if off == "gone" {
                scene.content.remove(scene.get(target));
                scene.widgets.retain(|(name, _)| *name != target);
            } else {
                scene.all(off).iter().for_each(|w| w.set_sensitive(false));
                scene.assert_focus("");
            }
            if !moved.is_empty() {
                scene.focus(moved);
            }
            scene.all(on).iter().for_each(|w| w.set_sensitive(true));
            guard.restore_or_fallback(&scene.all(fallbacks));
            scene.assert_focus(after);
        }
    });
}

#[test]
fn widgets_that_go_away_hand_the_focus_on() {
    run_on_gtk_thread(|| {
        for [before, change, target, fallbacks, after] in rows(
            "a      | hide     | a      | hidden, off, list, last | list
             a      | hide     | a      | no list, last           | last
             b      | hide     | a      | last                    | b
             a      | turn off | a      | hidden, off, last       | last
             b      | turn off | a      | last                    | b
             b      | turn on  | off    | last                    | b
             b      | show     | hidden | last                    | b
             banner | hide     | banner | last                    | last
             b      | hide     | banner | last                    | b
             b      | show     | banner | last                    | b",
        ) {
            let scene = Scene::new();
            scene.focus(before);
            let (widget, fallbacks) = (scene.get(target), scene.all(fallbacks));
            let on = matches!(change, "show" | "turn on");
            if let Some(banner) = widget.downcast_ref::<adw::Banner>() {
                set_banner_revealed_with_fallback(banner, on, &fallbacks);
                assert_eq!(banner.is_revealed(), on);
            } else if change.starts_with("turn") {
                set_sensitive_with_fallback(widget, on, &fallbacks);
                assert_eq!(widget.is_sensitive(), on);
            } else {
                set_visible_with_fallback(widget, on, &fallbacks);
                assert_eq!(widget.is_visible(), on);
            }
            scene.assert_focus(after);
        }
    });
}

#[test]
fn dialogs_give_the_focus_back() {
    run_on_gtk_thread(|| {
        let scene = Scene::new();
        scene.focus("a");
        let [keep, stop] = ["Keep Running", "Stop Block"].map(gtk::Button::with_label);
        let content = hbox(8).build();
        append!(content; keep, stop);
        let dialog = adw::Dialog::builder()
            .title("Confirm")
            .child(&content)
            .build();
        present_dialog_with_focus(&dialog, &scene.window, Some(&stop));
        pump_events();
        assert!(has_focus_within(&stop));
        dialog.force_close();
        scene.assert_focus("a");
    });
}

#[test]
fn questions_give_their_answer_and_the_focus_back() {
    run_on_gtk_thread(|| {
        // Without a button, the dialog is just closed.
        for (press, answered, after) in [
            (None, "cancel", "a"),
            (Some("Remove"), "remove", "last"),
            (Some("Cancel"), "cancel", "a"),
        ] {
            let scene = Scene::new();
            scene.focus("a");
            let guard = AsyncFocusGuard::capture(scene.get("a"));
            scene.get("a").set_sensitive(false);
            let alert = adw::AlertDialog::new(Some("Remove all?"), Some("Body"));
            alert.add_responses(&[("cancel", "Cancel"), ("remove", "Remove")]);
            alert.set_close_response("cancel");
            let answer = answer(&alert, &scene.window, &[scene.get("last")]);
            let answers = Rc::new(RefCell::new(vec![]));
            spawn(with!([answers, a = scene.get("a")], async move {
                let answer = answer.await;
                a.set_visible(answer != "remove");
                a.set_sensitive(true);
                guard.restore();
                answers.borrow_mut().push(answer);
            }));
            pump_events();
            match press {
                Some(button) => alert.press(button),
                None => drop(alert.close()),
            }
            scene.assert_focus(after);
            assert_eq!(*answers.borrow(), [answered]);
        }
    });
}

#[test]
fn nothing_in_a_closed_dialog_gets_the_focus() {
    run_on_gtk_thread(|| {
        let scene = Scene::new();
        let (button, field) = (gtk::Button::with_label("Start"), gtk::Entry::new());
        let content = vbox(12).build();
        append!(content; button, field);
        let dialog = adw::Dialog::builder().child(&content).build();
        dialog.present(Some(&scene.window));
        wait_for(|| button.is_mapped());
        assert!(button.grab_focus());
        let focus = AsyncFocusGuard::capture(&button);
        dialog.force_close();
        wait_for(|| button.root().is_none());
        assert!(!focus.restore_or_fallback(&widgets![button, field, content]));
        assert!(!focus_fallback(content.upcast_ref()));
    });
}

#[test]
fn a_dialog_is_still_there_when_its_close_button_returns() {
    use adw::DialogPresentationMode::{BottomSheet, Floating};
    run_on_gtk_thread(|| {
        let scene = Scene::new();
        for mode in [Floating, BottomSheet] {
            let content = adw::ToolbarView::new();
            content.add_top_bar(&adw::HeaderBar::new());
            let dialog = adw::Dialog::builder()
                .child(&content)
                .presentation_mode(mode)
                .build();
            present_dialog(&dialog, Some(scene.window.upcast_ref()));
            let close = content.get::<gtk::Button>(|button| button.has_css_class("close"));
            wait_for(|| close.is_mapped());
            let weak = dialog.downgrade();
            drop((content, dialog));
            close.emit_clicked();
            assert!(weak.upgrade().is_some(), "{mode:?}");
            wait_for(|| weak.upgrade().is_none());
        }
    });
}

#[test]
fn a_number_is_taken_over_while_it_is_typed() {
    run_on_gtk_thread(|| {
        let scene = Scene::new();
        let number = crate::util::number_row(5.0, 60.0, 5.0);
        scene.content.append(&number);
        let field = number.only::<gtk::Text>();
        wait_for(|| field.is_mapped());
        field.grab_focus();
        field.set_text("25");
        assert_eq!(number.value(), 5.0);
        finish_typing(&scene.window);
        assert_eq!(number.value(), 25.0);
        // Nothing, or too much, is put right as always.
        for (text, value) in [("", 5.0), ("900", 60.0)] {
            field.set_text(text);
            finish_typing(&scene.window);
            assert_eq!(number.value(), value, "{text:?}");
        }
        // Nothing to do elsewhere.
        scene.get("a").grab_focus();
        finish_typing(&scene.window);
        finish_typing(&gtk::Button::new());
    });
}

#[test]
fn a_dialog_that_somebody_closed_is_not_closed_again() {
    run_on_gtk_thread(|| {
        let scene = Scene::new();
        let dialog = adw::Dialog::builder().child(&gtk::Entry::new()).build();
        assert!(!close_if_open(&dialog));
        for closes_itself in [true, false] {
            dialog.present(Some(&scene.window));
            pump_events();
            if closes_itself {
                assert!(close_if_open(&dialog));
            } else {
                dialog.force_close();
            }
            wait_for(|| dialog.parent().is_none());
            assert!(!close_if_open(&dialog));
        }
    });
}

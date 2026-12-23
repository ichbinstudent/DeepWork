use super::super::lists::set_row_key;
use super::super::tests::{pump_events, run_on_gtk_thread};
use super::*;

fn find_button(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
    if let Some(b) = root.downcast_ref::<gtk::Button>()
        && b.label().as_deref() == Some(label)
    {
        return Some(b.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(b) = find_button(&c, label) {
            return Some(b);
        }
        child = c.next_sibling();
    }
    None
}

#[test]
fn async_focus_guard_set_visible_and_dialog_focus_gtk() {
    if !crate::util::tests::has_display() {
        return;
    }
    run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }

        let win = adw::Window::builder()
            .default_width(500)
            .default_height(400)
            .build();
        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let btn_a = gtk::Button::with_label("Action A");
        let btn_b = gtk::Button::with_label("Action B");
        let entry = gtk::Entry::new();
        let switch_list = gtk::ListBox::new();
        let switch_row = adw::SwitchRow::builder().title("Protection").build();
        switch_list.append(&switch_row);

        let hidden_target = gtk::Button::with_label("Hide Me");
        let invisible_fb = gtk::Button::with_label("Invisible");
        invisible_fb.set_visible(false);
        let insensitive_fb = gtk::Button::with_label("Insensitive");
        insensitive_fb.set_sensitive(false);
        let fb_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        let fb_row = adw::ActionRow::builder()
            .title("Active block")
            .activatable(true)
            .build();
        set_row_key(&fb_row, "active-1");
        fb_list.append(&fb_row);
        let fb_btn = gtk::Button::with_label("Fallback Button");

        for w in [
            btn_a.upcast_ref::<gtk::Widget>(),
            btn_b.upcast_ref(),
            entry.upcast_ref(),
            switch_list.upcast_ref(),
            hidden_target.upcast_ref(),
            invisible_fb.upcast_ref(),
            insensitive_fb.upcast_ref(),
            fb_list.upcast_ref(),
            fb_btn.upcast_ref(),
        ] {
            root_box.append(w);
        }
        win.set_content(Some(&root_box));
        win.present();
        pump_events();

        // 1. AsyncFocusGuard restores focus when root focus is absent after disable/enable.
        assert!(btn_a.grab_focus());
        pump_events();
        let guard = AsyncFocusGuard::capture(&btn_a);
        assert!(guard.had_focus());
        btn_a.set_sensitive(false);
        pump_events();
        assert!(RootExt::focus(&win).is_none());
        btn_a.set_sensitive(true);
        assert!(guard.restore());
        pump_events();
        assert!(has_focus_within(&btn_a));

        // 2. AsyncFocusGuard does NOT steal focus if the user tabbed elsewhere while in flight.
        let guard = AsyncFocusGuard::capture(&btn_a);
        btn_a.set_sensitive(false);
        pump_events();
        assert!(btn_b.grab_focus());
        pump_events();
        btn_a.set_sensitive(true);
        assert!(!guard.restore());
        pump_events();
        assert!(has_focus_within(&btn_b));
        assert!(!has_focus_within(&btn_a));

        // 3. AsyncFocusGuard does not focus a control that did not originally hold focus.
        let guard = AsyncFocusGuard::capture(&btn_a);
        assert!(!guard.had_focus());
        btn_b.set_sensitive(false);
        pump_events();
        assert!(RootExt::focus(&win).is_none());
        assert!(!guard.restore());
        btn_b.set_sensitive(true);

        // 4. AsyncFocusGuard::capture_any restores to preferred target (e.g. entry on unlock error).
        assert!(btn_a.grab_focus());
        pump_events();
        let guard = AsyncFocusGuard::capture_any(&[btn_a.upcast_ref(), entry.upcast_ref()], &entry);
        assert!(guard.had_focus());
        btn_a.set_sensitive(false);
        entry.set_sensitive(false);
        pump_events();
        entry.set_sensitive(true);
        btn_a.set_sensitive(true);
        assert!(guard.restore());
        pump_events();
        assert!(has_focus_within(&entry));

        // 5. AsyncFocusGuard works with composite adw::SwitchRow widgets.
        assert!(switch_row.grab_focus());
        pump_events();
        let guard = AsyncFocusGuard::capture(&switch_row);
        assert!(guard.had_focus());
        switch_row.set_sensitive(false);
        pump_events();
        switch_row.set_sensitive(true);
        assert!(guard.restore());
        pump_events();
        assert!(has_focus_within(&switch_row));

        // 6. set_visible_with_fallback skips invisible/insensitive fallbacks and focuses ListBox row.
        assert!(hidden_target.grab_focus());
        pump_events();
        assert!(set_visible_with_fallback(
            &hidden_target,
            false,
            &[
                invisible_fb.upcast_ref(),
                insensitive_fb.upcast_ref(),
                fb_list.upcast_ref(),
                fb_btn.upcast_ref(),
            ],
        ));
        pump_events();
        assert!(!hidden_target.is_visible());
        assert!(has_focus_within(&fb_row));

        // 7. set_visible_with_fallback falls through to fb_btn when ListBox is hidden.
        hidden_target.set_visible(true);
        fb_list.set_visible(false);
        assert!(hidden_target.grab_focus());
        pump_events();
        assert!(set_visible_with_fallback(
            &hidden_target,
            false,
            &[fb_list.upcast_ref(), fb_btn.upcast_ref()],
        ));
        pump_events();
        assert!(has_focus_within(&fb_btn));

        // 8. set_visible_with_fallback does not steal focus when hiding an unfocused widget.
        hidden_target.set_visible(true);
        assert!(btn_b.grab_focus());
        pump_events();
        assert!(!set_visible_with_fallback(
            &hidden_target,
            false,
            &[fb_btn.upcast_ref()],
        ));
        pump_events();
        assert!(has_focus_within(&btn_b));

        // 9. present_dialog_with_focus sets initial focus and restores trigger focus on close.
        assert!(btn_a.grab_focus());
        pump_events();
        let keep = gtk::Button::with_label("Keep Running");
        let stop = gtk::Button::with_label("Stop Block");
        let dbox = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        dbox.append(&keep);
        dbox.append(&stop);
        let dialog = adw::Dialog::builder().title("Confirm").child(&dbox).build();
        present_dialog_with_focus(&dialog, &win, Some(&keep));
        pump_events();
        assert!(
            has_focus_within(&keep),
            "dialog should open with focus on initial target"
        );
        dialog.force_close();
        pump_events();
        assert!(
            has_focus_within(&btn_a),
            "closing dialog should restore focus to the trigger control"
        );

        // 10. AsyncFocusGuard::restore_or_fallback falls back when target stays disabled or hidden.
        fb_list.set_visible(true);
        assert!(btn_a.grab_focus());
        pump_events();
        let guard = AsyncFocusGuard::capture(&btn_a);
        btn_a.set_sensitive(false);
        pump_events();
        assert!(guard.restore_or_fallback(&[
            invisible_fb.upcast_ref(),
            insensitive_fb.upcast_ref(),
            fb_list.upcast_ref(),
            fb_btn.upcast_ref(),
        ]));
        pump_events();
        assert!(
            has_focus_within(&fb_row),
            "restore_or_fallback should focus first focusable fallback when target stays disabled"
        );

        // 11. AsyncFocusGuard::restore_or_fallback restores target if re-enabled and visible.
        btn_a.set_sensitive(true);
        assert!(btn_a.grab_focus());
        pump_events();
        let guard = AsyncFocusGuard::capture(&btn_a);
        btn_a.set_sensitive(false);
        pump_events();
        btn_a.set_sensitive(true);
        assert!(guard.restore_or_fallback(&[fb_btn.upcast_ref()]));
        pump_events();
        assert!(has_focus_within(&btn_a));

        // 12. AsyncFocusGuard::restore_or_fallback does NOT steal focus if user moved elsewhere.
        let guard = AsyncFocusGuard::capture(&btn_a);
        btn_a.set_sensitive(false);
        pump_events();
        assert!(btn_b.grab_focus());
        pump_events();
        assert!(!guard.restore_or_fallback(&[fb_btn.upcast_ref()]));
        pump_events();
        assert!(has_focus_within(&btn_b));
        btn_a.set_sensitive(true);

        // 13. AsyncFocusGuard::restore_or_fallback falls back when target is hidden or destroyed.
        let transient_btn = gtk::Button::with_label("Transient");
        root_box.append(&transient_btn);
        pump_events();
        assert!(transient_btn.grab_focus());
        pump_events();
        let guard = AsyncFocusGuard::capture(&transient_btn);
        root_box.remove(&transient_btn);
        drop(transient_btn);
        pump_events();
        assert!(guard.restore_or_fallback(&[fb_btn.upcast_ref()]));
        pump_events();
        assert!(has_focus_within(&fb_btn));

        // 14. set_sensitive_with_fallback moves focus on disable and skips unfocused widgets.
        assert!(btn_a.grab_focus());
        pump_events();
        assert!(set_sensitive_with_fallback(
            &btn_a,
            false,
            &[
                invisible_fb.upcast_ref(),
                insensitive_fb.upcast_ref(),
                fb_btn.upcast_ref(),
            ],
        ));
        pump_events();
        assert!(!btn_a.is_sensitive());
        assert!(has_focus_within(&fb_btn));

        assert!(!set_sensitive_with_fallback(
            &btn_a,
            true,
            &[btn_b.upcast_ref()],
        ));
        assert!(btn_a.is_sensitive());
        assert!(has_focus_within(&fb_btn));

        assert!(!set_sensitive_with_fallback(
            &btn_a,
            false,
            &[btn_b.upcast_ref()],
        ));
        pump_events();
        assert!(
            has_focus_within(&fb_btn),
            "disabling an unfocused widget must not steal focus"
        );
        btn_a.set_sensitive(true);

        // 15. set_banner_revealed_with_fallback moves focus when dismissing a focused banner.
        let banner = adw::Banner::builder()
            .title("State recovered")
            .button_label("Dismiss")
            .revealed(true)
            .build();
        root_box.prepend(&banner);
        pump_events();
        assert!(banner.child_focus(gtk::DirectionType::TabForward));
        pump_events();
        assert!(has_focus_within(&banner));
        assert!(set_banner_revealed_with_fallback(
            &banner,
            false,
            &[fb_btn.upcast_ref()],
        ));
        pump_events();
        assert!(!banner.is_revealed());
        assert!(has_focus_within(&fb_btn));

        assert!(!set_banner_revealed_with_fallback(
            &banner,
            true,
            &[btn_a.upcast_ref()],
        ));
        pump_events();
        assert!(banner.is_revealed());
        assert!(btn_b.grab_focus());
        pump_events();
        assert!(!set_banner_revealed_with_fallback(
            &banner,
            false,
            &[fb_btn.upcast_ref()],
        ));
        pump_events();
        assert!(
            has_focus_within(&btn_b),
            "dismissing an unfocused banner must not steal focus"
        );

        // 16. present_alert_dialog_with_focus restores trigger on cancel after modal teardown.
        assert!(btn_a.grab_focus());
        pump_events();
        let alert = adw::AlertDialog::new(Some("Confirm action?"), Some("Body"));
        alert.add_response("cancel", "Cancel");
        alert.add_response("confirm", "Confirm");
        alert.set_default_response(Some("cancel"));
        alert.set_close_response("cancel");
        let got_resp = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let got_resp_cb = got_resp.clone();
        present_alert_dialog_with_focus(&alert, &win, &[fb_btn.upcast_ref()], move |resp| {
            *got_resp_cb.borrow_mut() = resp.to_string();
        });
        pump_events();
        alert.close();
        pump_events();
        assert_eq!(got_resp.borrow().as_str(), "cancel");
        assert!(
            has_focus_within(&btn_a),
            "canceling AlertDialog should restore focus to trigger on idle"
        );

        // 17. present_alert_dialog_with_focus falls back when response hides trigger.
        let alert2 = adw::AlertDialog::new(Some("Remove all?"), Some("Body"));
        alert2.add_response("cancel", "Cancel");
        alert2.add_response("remove", "Remove");
        alert2.set_default_response(Some("cancel"));
        alert2.set_close_response("remove");
        let btn_a_hide = btn_a.clone();
        present_alert_dialog_with_focus(&alert2, &win, &[fb_btn.upcast_ref()], move |resp| {
            if resp == "remove" {
                btn_a_hide.set_visible(false);
            }
        });
        pump_events();
        alert2.close();
        pump_events();
        assert!(!btn_a.is_visible());
        assert!(
            has_focus_within(&fb_btn),
            "AlertDialog response hiding trigger should move focus to fallback on idle"
        );
        btn_a.set_visible(true);

        // 18. present_alert_dialog_with_focus defers AsyncFocusGuard cancel restore past teardown.
        assert!(btn_a.grab_focus());
        pump_events();
        let guard = AsyncFocusGuard::capture(&btn_a);
        btn_a.set_sensitive(false);
        pump_events();
        let alert3 = adw::AlertDialog::new(Some("Start strict block?"), Some("Body"));
        alert3.add_response("cancel", "Cancel");
        alert3.add_response("confirm", "Start");
        alert3.set_default_response(Some("cancel"));
        alert3.set_close_response("cancel");
        let btn_a_cancel = btn_a.clone();
        present_alert_dialog_with_focus(&alert3, &win, &[], move |resp| {
            if resp != "confirm" {
                btn_a_cancel.set_sensitive(true);
                guard.restore();
            }
        });
        pump_events();
        alert3.close();
        pump_events();
        assert!(btn_a.is_sensitive());
        assert!(
            has_focus_within(&btn_a),
            "deferred AsyncFocusGuard::restore on AlertDialog cancel should restore trigger"
        );

        // 18b. Choosing a response reports that one, not the close response.
        // (Without animations the dialog is closed before `response`.)
        let alert4 = adw::AlertDialog::new(Some("Start strict block?"), Some("Body"));
        alert4.add_response("cancel", "Cancel");
        alert4.add_response("confirm", "Start now");
        alert4.set_default_response(Some("cancel"));
        alert4.set_close_response("cancel");
        let responses = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let responses_cb = responses.clone();
        present_alert_dialog_with_focus(&alert4, &win, &[], move |resp| {
            responses_cb.borrow_mut().push(resp.to_string());
        });
        pump_events();
        find_button(alert4.upcast_ref(), "Start now")
            .expect("confirm button")
            .emit_clicked();
        pump_events();
        assert_eq!(*responses.borrow(), ["confirm"]);

        // 19. set_sensitive_with_fallback moves focus when disabling a focused timed button (confirm/undo).
        assert!(btn_b.grab_focus());
        pump_events();
        assert!(set_sensitive_with_fallback(
            &btn_b,
            false,
            &[invisible_fb.upcast_ref(), fb_btn.upcast_ref()],
        ));
        pump_events();
        assert!(!btn_b.is_sensitive());
        assert!(has_focus_within(&fb_btn));

        // 20. set_sensitive_with_fallback does not steal focus when disabling an unfocused button.
        btn_b.set_sensitive(true);
        assert!(btn_a.grab_focus());
        pump_events();
        assert!(!set_sensitive_with_fallback(
            &btn_b,
            false,
            &[fb_btn.upcast_ref()],
        ));
        pump_events();
        assert!(has_focus_within(&btn_a));

        // 21. Hiding focused primary_btn, cancel_btn, or extend button moves focus to a visible, sensitive fallback.
        btn_b.set_sensitive(true);
        let primary_btn = gtk::Button::with_label("Start Cooldown");
        let extend_btn = gtk::Button::with_label("Extend 5 min");
        let cancel_btn = gtk::Button::with_label("Cancel Cooldown");
        root_box.append(&primary_btn);
        root_box.append(&extend_btn);
        root_box.append(&cancel_btn);
        pump_events();

        assert!(primary_btn.grab_focus());
        pump_events();
        assert!(set_visible_with_fallback(
            &primary_btn,
            false,
            &[cancel_btn.upcast_ref(), extend_btn.upcast_ref()],
        ));
        pump_events();
        assert!(has_focus_within(&cancel_btn));

        primary_btn.set_visible(true);
        assert!(extend_btn.grab_focus());
        pump_events();
        assert!(set_visible_with_fallback(
            &extend_btn,
            false,
            &[primary_btn.upcast_ref(), cancel_btn.upcast_ref()],
        ));
        pump_events();
        assert!(has_focus_within(&primary_btn));

        assert!(cancel_btn.grab_focus());
        pump_events();
        assert!(set_visible_with_fallback(
            &cancel_btn,
            false,
            &[primary_btn.upcast_ref(), extend_btn.upcast_ref()],
        ));
        pump_events();
        assert!(has_focus_within(&primary_btn));

        win.destroy();
    });
}

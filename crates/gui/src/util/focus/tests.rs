use super::super::lists::set_row_key;
use super::super::tests::{pump_events, run_on_gtk_thread};
use super::*;

#[test]
fn async_focus_guard_set_visible_and_dialog_focus_gtk() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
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

        // 10. set_sensitive_with_fallback moves focus when disabling a focused timed button (confirm/undo).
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

        // 11. set_sensitive_with_fallback does not steal focus when disabling an unfocused button.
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

        // 12. Hiding focused primary_btn, cancel_btn, or extend button moves focus to a visible, sensitive fallback.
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

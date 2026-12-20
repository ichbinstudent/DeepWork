use super::*;

/// Run a GTK4/libadwaita widget test on a single dedicated GTK main thread so
/// multiple GTK tests in the same binary never panic with "Attempted to
/// initialize GTK from two different threads".
pub(crate) fn run_on_gtk_thread(f: impl FnOnce() + Send + 'static) {
    use std::sync::{OnceLock, mpsc};

    type Job = Box<dyn FnOnce() + Send>;
    type Message = (Job, mpsc::Sender<std::thread::Result<()>>);
    static TX: OnceLock<mpsc::Sender<Message>> = OnceLock::new();

    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Message>();
        std::thread::spawn(move || {
            let ok =
                gtk::init().is_ok() && gdk::Display::default().is_some() && adw::init().is_ok();
            while let Ok((job, done)) = rx.recv() {
                let res = if ok {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                } else {
                    Ok(())
                };
                let _ = done.send(res);
            }
        });
        tx
    });

    let (done_tx, done_rx) = mpsc::channel();
    tx.send((Box::new(f), done_tx))
        .expect("GTK test thread exited");
    if let Err(payload) = done_rx.recv().expect("GTK test thread dropped response") {
        std::panic::resume_unwind(payload);
    }
}

/// Assert that `widget`'s `Checked` state equals `expected`.
pub(crate) fn assert_checked_state(
    widget: &impl IsA<gtk::Widget>,
    expected: gtk::AccessibleTristate,
) {
    use gtk::glib::translate::{FromGlibPtrFull, IntoGlib, ToGlibPtr};

    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(
        gtk::test_accessible_has_state(accessible, gtk::AccessibleState::Checked),
        "expected AccessibleState::Checked to be set"
    );
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_state(
            accessible.to_glib_none().0,
            gtk::AccessibleState::Checked.into_glib(),
            expected.into_glib(),
        );
        Option::from_glib_full(ptr)
    };
    assert!(
        err.is_none(),
        "unexpected Checked state: {}",
        err.unwrap_or_default()
    );
}

/// Assert that `widget`'s `Label` property equals `expected`.
pub(crate) fn assert_accessible_label(widget: &impl IsA<gtk::Widget>, expected: &str) {
    use gtk::glib::translate::{FromGlibPtrFull, IntoGlib, ToGlibPtr};

    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(
        gtk::test_accessible_has_property(accessible, gtk::AccessibleProperty::Label),
        "expected AccessibleProperty::Label to be set"
    );
    let expected_c = std::ffi::CString::new(expected).expect("label without interior NUL");
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_property(
            accessible.to_glib_none().0,
            gtk::AccessibleProperty::Label.into_glib(),
            expected_c.as_ptr(),
        );
        Option::from_glib_full(ptr)
    };
    assert!(
        err.is_none(),
        "unexpected accessible label: {}",
        err.unwrap_or_default()
    );
}

#[test]
fn form_error_lifecycle_and_delegates() {
    run_on_gtk_thread(|| {
        // 1. adw::EntryRow resolves internal gtk::Text delegate and auto-clears on edit.
        let entry_row = adw::EntryRow::builder().title("Website").build();
        let entry_err = FormError::new(&entry_row);
        assert!(!entry_err.widget().is_visible());
        assert!(!entry_row.has_css_class("error"));

        let entry_targets = accessibility_targets(entry_row.upcast_ref());
        assert!(
            entry_targets.len() >= 2,
            "adw::EntryRow should expose its internal gtk::Text delegate"
        );
        assert!(
            entry_targets.iter().any(|w| w.is::<gtk::Text>()),
            "adw::EntryRow delegate should be a gtk::Text"
        );

        entry_err.clear_on_changed(&entry_row);
        entry_err.set("Not a valid website");
        assert!(entry_err.widget().is_visible());
        assert!(entry_err.is_showing("Not a valid website"));
        assert!(entry_row.has_css_class("error"));

        // Verify icon prefix and label text inside the inline error container.
        let icon = entry_err
            .widget()
            .first_child()
            .and_then(|w| w.downcast::<gtk::Image>().ok())
            .expect("error container starts with dialog-error-symbolic image");
        assert_eq!(icon.icon_name().as_deref(), Some("dialog-error-symbolic"));
        assert_eq!(icon.accessible_role(), gtk::AccessibleRole::Presentation);

        let label = icon
            .next_sibling()
            .and_then(|w| w.downcast::<gtk::Label>().ok())
            .expect("error label follows icon");
        assert_eq!(label.label(), "Not a valid website");

        // Editing the text automatically clears the error.
        entry_row.set_text("example.com");
        assert!(!entry_err.widget().is_visible());
        assert!(!entry_row.has_css_class("error"));
        assert_eq!(label.label(), "");

        // 2. adw::PasswordEntryRow resolves internal gtk::Text delegate.
        let pw_row = adw::PasswordEntryRow::builder().title("Password").build();
        let pw_targets = accessibility_targets(pw_row.upcast_ref());
        assert!(
            pw_targets.iter().any(|w| w.is::<gtk::Text>()),
            "adw::PasswordEntryRow delegate should be a gtk::Text"
        );
        let pw_err = FormError::new(&pw_row);
        pw_err.set("Wrong password");
        assert!(pw_row.has_css_class("error"));
        assert!(pw_err.is_showing("Wrong password"));
        pw_err.clear();
        assert!(!pw_row.has_css_class("error"));
        assert!(!pw_err.widget().is_visible());

        // 3. gtk::Entry resolves internal gtk::Text delegate.
        let entry = gtk::Entry::new();
        let gtk_entry_targets = accessibility_targets(entry.upcast_ref());
        assert!(
            gtk_entry_targets.iter().any(|w| w.is::<gtk::Text>()),
            "gtk::Entry delegate should be a gtk::Text"
        );

        // 4. FormError::unbound + set_for switches targets cleanly across adw::SwitchRow controls.
        let doh = adw::SwitchRow::builder()
            .title("Block encrypted DNS")
            .build();
        let filter = adw::SwitchRow::builder()
            .title("Filter all web traffic")
            .build();
        let switch_targets = accessibility_targets(doh.upcast_ref());
        assert!(
            switch_targets.iter().any(|w| w.is::<gtk::Switch>()),
            "adw::SwitchRow should expose its internal gtk::Switch"
        );

        let group_err = FormError::unbound();
        group_err.set_for(&doh, "A locked block prevents changing this setting");
        assert!(doh.has_css_class("error"));
        assert!(!filter.has_css_class("error"));
        assert!(group_err.is_showing("A locked block prevents changing this setting"));

        group_err.set_for(&filter, "Refused by service");
        assert!(!doh.has_css_class("error"));
        assert!(filter.has_css_class("error"));
        assert!(group_err.is_showing("Refused by service"));

        group_err.clear();
        assert!(!filter.has_css_class("error"));
        assert!(!group_err.widget().is_visible());

        // 5. gtk::Calendar target works directly.
        let cal = gtk::Calendar::new();
        let cal_err = FormError::new(&cal);
        cal_err.set("Pick a date in the future");
        assert!(cal.has_css_class("error"));
        assert!(cal_err.is_showing("Pick a date in the future"));
        cal_err.clear();
        assert!(!cal.has_css_class("error"));
        assert!(!cal_err.widget().is_visible());
    });
}

#[test]
fn form_status_lifecycle_and_dismiss() {
    run_on_gtk_thread(|| {
        let status = FormStatus::new();
        assert!(!status.widget().is_visible());
        assert!(status.widget().has_css_class("form-status"));

        status.set("Imported 3 websites, skipped 1 line. Save to apply.");
        assert!(status.widget().is_visible());
        assert!(status.is_showing("Imported 3 websites, skipped 1 line. Save to apply."));

        let icon = status
            .widget()
            .first_child()
            .and_then(|w| w.downcast::<gtk::Image>().ok())
            .expect("status container starts with dialog-information-symbolic image");
        assert_eq!(
            icon.icon_name().as_deref(),
            Some("dialog-information-symbolic")
        );
        assert_eq!(icon.accessible_role(), gtk::AccessibleRole::Presentation);

        let label = icon
            .next_sibling()
            .and_then(|w| w.downcast::<gtk::Label>().ok())
            .expect("status label follows icon");
        assert_eq!(
            label.label(),
            "Imported 3 websites, skipped 1 line. Save to apply."
        );

        let dismiss = label
            .next_sibling()
            .and_then(|w| w.downcast::<gtk::Button>().ok())
            .expect("dismiss button follows status label");
        assert_eq!(dismiss.tooltip_text().as_deref(), Some("Dismiss"));

        dismiss.emit_clicked();
        assert!(!status.widget().is_visible());
        assert_eq!(label.label(), "");
        assert!(!status.is_showing("Imported 3 websites, skipped 1 line. Save to apply."));
    });
}

fn pump_events() {
    let ctx = gtk::glib::MainContext::default();
    while ctx.iteration(false) {}
}

fn make_site_row(site: &str) -> (adw::ActionRow, gtk::Button) {
    let row = adw::ActionRow::builder().title(site).build();
    set_row_key(&row, site);
    let rm = icon_button("user-trash-symbolic", "Remove");
    set_control_name(&rm, "remove");
    row.add_suffix(&rm);
    (row, rm)
}

/// Exercises GTK4/libadwaita focus preservation under a live display (e.g. Xvfb).
/// Skips cleanly in headless environments without a display server.
#[test]
fn focus_preservation_and_transitions_gtk() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return;
    }
    run_on_gtk_thread(|| {
        use std::cell::Cell;

        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }

        let win = adw::Window::builder()
            .default_width(500)
            .default_height(400)
            .build();
        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let outside_btn = gtk::Button::with_label("Outside");
        let add_site = adw::EntryRow::builder().title("Add website").build();
        let entry_list = gtk::ListBox::new();
        entry_list.append(&add_site);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        root_box.append(&outside_btn);
        root_box.append(&entry_list);
        root_box.append(&list);
        win.set_content(Some(&root_box));
        win.present();
        pump_events();

        // 1. Focus stays on the same row key and control name across reorders/updates.
        let (r1, _rm1) = make_site_row("a.com");
        let (r2, rm2) = make_site_row("b.com");
        let (r3, _rm3) = make_site_row("c.com");
        list.append(&r1);
        list.append(&r2);
        list.append(&r3);
        pump_events();

        assert!(rm2.grab_focus());
        pump_events();
        assert!(has_focus_within(&list));
        assert!(!has_focus_within(&outside_btn));

        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            for site in ["c.com", "a.com", "b.com"] {
                let (row, _) = make_site_row(site);
                l.append(&row);
            }
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should remain set after reorder");
        assert_eq!(focused.widget_name().as_str(), "dw-ctrl:remove");
        let focused_row = direct_row(&list, &focused).expect("focus should stay in list");
        assert_eq!(row_key(&focused_row).as_deref(), Some("b.com"));

        // 2. Deleting a middle row moves focus to the next row's remove button.
        let r_mid = list.row_at_index(1).unwrap();
        assert!(focus_control(&r_mid, "remove")); // "a.com" at index 1
        pump_events();

        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            for site in ["c.com", "b.com"] {
                let (row, _) = make_site_row(site);
                l.append(&row);
            }
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should move to next row");
        assert_eq!(focused.widget_name().as_str(), "dw-ctrl:remove");
        let focused_row = direct_row(&list, &focused).expect("focus should stay in list");
        assert_eq!(row_key(&focused_row).as_deref(), Some("b.com"));

        // 3. Deleting the last row moves focus to the previous row's remove button.
        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            let (row, _) = make_site_row("c.com");
            l.append(&row);
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should move to previous row");
        assert_eq!(focused.widget_name().as_str(), "dw-ctrl:remove");
        let focused_row = direct_row(&list, &focused).expect("focus should stay in list");
        assert_eq!(row_key(&focused_row).as_deref(), Some("c.com"));

        // 4. Deleting the final remaining row falls back to add_site EntryRow.
        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            l.set_visible(false);
        });
        pump_events();
        assert!(
            has_focus_within(&add_site),
            "focus should fall back to add_site when list becomes empty"
        );

        // 5. Rebuilding while focus is outside the list does NOT steal focus.
        assert!(outside_btn.grab_focus());
        pump_events();
        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            l.set_visible(true);
            let (row, _) = make_site_row("x.com");
            l.append(&row);
        });
        pump_events();
        assert!(
            has_focus_within(&outside_btn),
            "rebuild_listbox must not steal focus from outside"
        );

        // 6. Nested ExpanderRow focus is tracked by outer ExpanderRow key.
        rebuild_listbox(&list, &[outside_btn.upcast_ref()], |l| {
            for id in ["social", "news"] {
                let exp = adw::ExpanderRow::builder().title(id).build();
                set_row_key(&exp, id);
                let rm = icon_button("user-trash-symbolic", "Remove list");
                set_control_name(&rm, "remove");
                exp.add_suffix(&rm);
                let inner = adw::ActionRow::builder().title("Websites").build();
                exp.add_row(&inner);
                l.append(&exp);
            }
        });
        pump_events();
        let social_row = list.row_at_index(0).unwrap();
        assert!(focus_control(&social_row, "remove"));
        pump_events();
        rebuild_listbox(&list, &[outside_btn.upcast_ref()], |l| {
            let exp = adw::ExpanderRow::builder().title("news").build();
            set_row_key(&exp, "news");
            let rm = icon_button("user-trash-symbolic", "Remove list");
            set_control_name(&rm, "remove");
            exp.add_suffix(&rm);
            l.append(&exp);
        });
        pump_events();
        let focused = RootExt::focus(&win).expect("focus should survive expander deletion");
        assert_eq!(focused.widget_name().as_str(), "dw-ctrl:remove");
        let focused_row = direct_row(&list, &focused).expect("focus should stay in list");
        assert_eq!(row_key(&focused_row).as_deref(), Some("news"));

        // 7. AdwDialog with set_default_widget + set_focus focuses SpinRow and activates default once.
        let spin = adw::SpinRow::with_range(1.0, 60.0, 1.0);
        spin.set_title("Minutes");
        let go = gtk::Button::with_label("Start");
        let clicks = Rc::new(Cell::new(0u32));
        {
            let clicks = clicks.clone();
            go.connect_clicked(move |_| clicks.set(clicks.get() + 1));
        }
        fn bind_spin_activate(w: &gtk::Widget, btn: &gtk::Button) {
            let mut c = w.first_child();
            while let Some(ch) = c {
                if let Ok(t) = ch.clone().downcast::<gtk::Text>() {
                    let btn = btn.clone();
                    t.connect_activate(move |_| {
                        if btn.is_sensitive() {
                            btn.emit_clicked();
                        }
                    });
                } else {
                    bind_spin_activate(&ch, btn);
                }
                c = ch.next_sibling();
            }
        }
        bind_spin_activate(spin.upcast_ref(), &go);
        let dbox = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let dgroup = adw::PreferencesGroup::new();
        dgroup.add(&spin);
        dbox.append(&dgroup);
        dbox.append(&go);
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        tv.set_content(Some(&dbox));
        let dialog = adw::Dialog::builder().title("Test").child(&tv).build();
        dialog.set_default_widget(Some(&go));
        dialog.set_focus(Some(&spin));
        dialog.present(Some(&win));
        spin.grab_focus();
        pump_events();

        assert!(
            has_focus_within(&spin),
            "dialog should focus SpinRow instead of HeaderBar close button"
        );
        let focused = RootExt::focus(&win).expect("dialog should have focused widget");
        assert!(focused.is::<gtk::Text>());
        focused.emit_by_name::<()>("activate", &[]);
        pump_events();
        assert_eq!(
            clicks.get(),
            1,
            "pressing Enter in SpinRow should activate default button exactly once"
        );

        dialog.force_close();
        win.destroy();
    });
}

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

        win.destroy();
    });
}

#[test]
fn block_summary_omits_lock_for_none() {
    let cfg = BlockConfig {
        websites: vec!["example.com".into()],
        lock: LockKind::None,
        ..Default::default()
    };
    let summary = block_summary(&cfg);
    assert_eq!(summary, "1 website");
    assert!(!summary.contains("Lock:"));
}

#[test]
fn block_summary_includes_lock_label_for_all_locked_kinds() {
    for lock in LockKind::ALL {
        let cfg = BlockConfig {
            websites: vec!["example.com".into()],
            lock,
            ..Default::default()
        };
        let summary = block_summary(&cfg);
        if lock == LockKind::None {
            assert!(!summary.contains("Lock:"));
        } else {
            assert!(
                summary.ends_with(&format!(" · Lock: {}", lock.label())),
                "unexpected summary for {lock:?}: {summary}"
            );
        }
    }
}

#[test]
fn block_summary_empty_locked_block_keeps_empty_and_lock() {
    let cfg = BlockConfig {
        lock: LockKind::Strict,
        ..Default::default()
    };
    assert_eq!(block_summary(&cfg), "Empty · Lock: Strict");
}

#[test]
fn format_client_error_translates_transport_and_protocol_errors() {
    let refused = ClientError::Refused {
        message: "“Work” is locked, so you can't turn off encrypted DNS blocking right now.".into(),
        code: None,
    };
    assert_eq!(
        format_client_error(&refused),
        "“Work” is locked, so you can't turn off encrypted DNS blocking right now."
    );

    let not_running = format_client_error(&ClientError::ServiceNotRunning);
    assert!(not_running.contains("DeepWork service"));

    let denied = format_client_error(&ClientError::PermissionDenied);
    assert!(denied.to_ascii_lowercase().contains("permission"));

    let spoofed = format_client_error(&ClientError::SpoofedService);
    assert!(spoofed.contains("posing as"));

    let io_err = ClientError::Unavailable("Broken pipe (os error 32)".into());
    let io_msg = format_client_error(&io_err);
    assert!(!io_msg.contains("Broken pipe"));
    assert!(!io_msg.contains("os error"));
    assert!(io_msg.contains("DeepWork service"));

    let perm_err = ClientError::Unavailable("you aren't allowed to connect to it".into());
    assert!(
        format_client_error(&perm_err)
            .to_ascii_lowercase()
            .contains("permission")
    );

    let proto_err = ClientError::Protocol("EOF while parsing a value at line 1 column 0".into());
    let proto_msg = format_client_error(&proto_err);
    assert!(!proto_msg.contains("EOF"));
    assert!(!proto_msg.contains("Protocol error"));
    assert!(proto_msg.contains("DeepWork service"));
}

#[test]
fn list_summary_for_counts_only_os_relevant_apps() {
    let social = deepwork_core::lists::get("social").expect("social list");
    assert_eq!(
        list_summary_for(social, TargetOs::Linux),
        "22 websites · 2 apps"
    );
    assert_eq!(list_summary_for(social, TargetOs::MacOs), "22 websites");
    assert_eq!(
        list_summary_for(social, TargetOs::Windows),
        "22 websites · 5 apps"
    );

    let ai = deepwork_core::lists::get("ai").expect("ai list");
    assert_eq!(list_summary_for(ai, TargetOs::Linux), "12 websites");
    assert_eq!(
        list_summary_for(ai, TargetOs::MacOs),
        "12 websites · 2 apps"
    );
    assert_eq!(
        list_summary_for(ai, TargetOs::Windows),
        "12 websites · 2 apps"
    );
}

#[test]
fn accessibility_helpers_expose_roles_icons_and_labels() {
    run_on_gtk_thread(|| {
        // WrapToggleGroup exposes AccessibleRole::Group
        let toggles = WrapToggleGroup::new(&[(15, "15 min"), (30, "30 min")]);
        assert_eq!(
            toggles
                .widget
                .upcast_ref::<gtk::Widget>()
                .upcast_ref::<gtk::Accessible>()
                .accessible_role(),
            gtk::AccessibleRole::Group
        );
        crate::a11y::set_label(
            toggles.widget.upcast_ref::<gtk::Widget>(),
            "Duration presets",
        );
        assert_accessible_label(&toggles.widget, "Duration presets");

        // decorative_image sets Presentation role and keeps it when icon name updates
        let dynamic_icon = decorative_image();
        assert_eq!(
            dynamic_icon.accessible_role(),
            gtk::AccessibleRole::Presentation
        );
        dynamic_icon.set_icon_name(Some("security-high-symbolic"));
        assert_eq!(
            dynamic_icon.icon_name().as_deref(),
            Some("security-high-symbolic")
        );
        assert_eq!(
            dynamic_icon.accessible_role(),
            gtk::AccessibleRole::Presentation
        );

        // decorative_gicon falls back to icon name when None
        let fallback = decorative_gicon(None, "application-x-executable-symbolic", 32);
        assert_eq!(
            fallback.icon_name().as_deref(),
            Some("application-x-executable-symbolic")
        );
        assert_eq!(fallback.pixel_size(), 32);
        assert_eq!(
            fallback.accessible_role(),
            gtk::AccessibleRole::Presentation
        );

        // decorative_gicon uses provided gio::Icon when Some
        let themed: gtk::gio::Icon =
            gtk::gio::ThemedIcon::new("utilities-terminal-symbolic").upcast();
        let with_icon = decorative_gicon(Some(&themed), "application-x-executable-symbolic", 24);
        assert!(with_icon.gicon().is_some());
        assert_eq!(with_icon.pixel_size(), 24);
        assert_eq!(
            with_icon.accessible_role(),
            gtk::AccessibleRole::Presentation
        );

        // text_button_labeled keeps visible label and CSS classes while setting accessible name
        let end_break = text_button_labeled("End Break", &["flat"], "End break for Work");
        assert_eq!(end_break.label().as_deref(), Some("End Break"));
        assert!(end_break.has_css_class("flat"));
        assert_accessible_label(&end_break, "End break for Work");

        let stop = text_button_labeled("Stop", &["flat", "error"], "Stop Work");
        assert_eq!(stop.label().as_deref(), Some("Stop"));
        assert!(stop.has_css_class("flat"));
        assert!(stop.has_css_class("error"));
        assert_accessible_label(&stop, "Stop Work");

        let start = text_button_labeled("Start", &[], "Start Work");
        assert_eq!(start.label().as_deref(), Some("Start"));
        assert_accessible_label(&start, "Start Work");
    });
}

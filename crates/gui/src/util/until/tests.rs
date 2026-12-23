use std::cell::Cell;
use std::rc::Rc;

use gtk::glib::translate::IntoGlib;

use super::super::focus::has_focus_within;
use super::super::tests::{assert_accessible_label, pump_events, run_on_gtk_thread};
use super::*;

#[test]
fn until_picker_sets_accessibility_labels_and_optional_leading_widget() {
    run_on_gtk_thread(|| {
        let now = deepwork_core::now();
        let init = default_until_target(now, 30, None);

        let start_picker = UntilPicker::new("Target date", None, now, init);
        assert_accessible_label(&start_picker.calendar, "Target date");
        assert_accessible_label(&start_picker.date_button, "Choose date");
        assert!(!start_picker.widget().is_visible());

        let preview = gtk::Label::builder().css_classes(["muted-text"]).build();
        let freeze_picker =
            UntilPicker::new("Freeze until date", Some(preview.upcast_ref()), now, init);
        assert_accessible_label(&freeze_picker.calendar, "Freeze until date");
        assert_accessible_label(&freeze_picker.date_button, "Choose date");
        assert_eq!(
            freeze_picker.widget().first_child(),
            Some(preview.upcast::<gtk::Widget>())
        );

        let later_picker = UntilPicker::with_config(
            UntilPickerConfig {
                hour_title: "Start hour",
                minute_title: "Start minute",
                date_title: "Start date",
                calendar_label: "Start date",
                date_button_label: "Choose start date",
                group_title: Some("Starts at"),
                leading: None,
            },
            now,
            init,
        );
        assert_accessible_label(&later_picker.calendar, "Start date");
        assert_accessible_label(&later_picker.date_button, "Choose start date");
        assert_eq!(later_picker.hour_row().title(), "Start hour");
        assert_eq!(later_picker.minute_row().title(), "Start minute");
    });
}

#[test]
fn until_picker_spin_change_notifies_and_calendar_pins_date() {
    run_on_gtk_thread(|| {
        let now = deepwork_core::now();
        let init = default_until_target(now, 30, None);
        let picker = UntilPicker::new("Target date", None, now, init);

        let changes = Rc::new(Cell::new(0u32));
        {
            let changes = changes.clone();
            picker.connect_changed(move || {
                changes.set(changes.get() + 1);
            });
        }

        // Changing the hour spin row fires connect_changed and updates target().
        let next_hour = (init.hour + 1) % 24;
        picker.hour_row().set_value(f64::from(next_hour));
        assert_eq!(changes.get(), 1);
        assert_eq!(picker.target().hour, next_hour);

        // Resetting while unpinned updates the target without firing connect_changed.
        let reset = picker.reset_if_unpinned(now, 90, None);
        assert!(reset.is_some());
        assert_eq!(changes.get(), 1);
        let def = reset.unwrap();
        assert_eq!(picker.target(), def);

        // Selecting a calendar day emits day-selected, pins the date, and fires connect_changed.
        let pinned_dt = gtk::glib::DateTime::from_local(2030, 5, 15, 12, 0, 0.0).unwrap();
        picker.calendar.select_day(&pinned_dt);
        assert_eq!(changes.get(), 2);
        let pinned = picker.target();
        assert_eq!((pinned.year, pinned.month, pinned.day), (2030, 5, 15));

        // Resetting after pinning is a no-op and preserves the pinned date.
        assert!(picker.reset_if_unpinned(now, 45, None).is_none());
        let still_pinned = picker.target();
        assert_eq!(
            (still_pinned.year, still_pinned.month, still_pinned.day),
            (2030, 5, 15)
        );
    });
}

#[test]
fn until_picker_error_state_deduplicates_and_clears() {
    run_on_gtk_thread(|| {
        let now = deepwork_core::now();
        let init = default_until_target(now, 30, None);
        let picker = UntilPicker::new("Target date", None, now, init);
        picker.set_visible(true);

        assert!(!picker.error.widget().is_visible());
        picker.set_error("Choose a time in the future");
        assert!(picker.error.is_showing("Choose a time in the future"));
        // Calling set_error with the same message keeps it visible without error.
        picker.set_error("Choose a time in the future");
        assert!(picker.error.is_showing("Choose a time in the future"));
        picker.clear_error();
        assert!(!picker.error.widget().is_visible());
    });
}

#[test]
fn until_picker_popover_wraps_calendar_with_default_done_button() {
    run_on_gtk_thread(|| {
        let now = deepwork_core::now();
        let init = default_until_target(now, 30, None);
        let picker = UntilPicker::new("Target date", None, now, init);

        let pop_box = picker
            .popover
            .child()
            .and_then(|w| w.downcast::<gtk::Box>().ok())
            .expect("popover child should be a vertical gtk::Box");
        assert_eq!(pop_box.orientation(), gtk::Orientation::Vertical);
        assert_eq!(
            pop_box.first_child(),
            Some(picker.calendar.clone().upcast::<gtk::Widget>())
        );
        assert_eq!(
            pop_box.last_child(),
            Some(picker.done_button.clone().upcast::<gtk::Widget>())
        );
        assert_eq!(picker.done_button.label().as_deref(), Some("Done"));
        assert_eq!(
            picker.popover.default_widget(),
            Some(picker.done_button.clone().upcast::<gtk::Widget>())
        );
    });
}

#[test]
fn until_picker_calendar_navigation_stays_open_and_confirms_via_done_enter_or_escape() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return;
    }
    run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }

        let now = deepwork_core::now();
        let init = default_until_target(now, 30, None);
        let picker = UntilPicker::new("Target date", None, now, init);
        picker.set_visible(true);

        let changes = Rc::new(Cell::new(0u32));
        {
            let changes = changes.clone();
            picker.connect_changed(move || {
                changes.set(changes.get() + 1);
            });
        }

        let win = adw::Window::builder()
            .default_width(500)
            .default_height(450)
            .build();
        win.set_content(Some(picker.widget()));
        win.present();
        pump_events();

        // 1. Open popover and move across multiple dates: popover must stay open.
        picker.date_button.popup();
        pump_events();
        assert!(
            picker.popover.is_visible(),
            "popover should be visible after popup"
        );

        let day1 = gtk::glib::DateTime::from_local(2030, 5, 15, 12, 0, 0.0).unwrap();
        picker.calendar.select_day(&day1);
        pump_events();
        assert!(
            picker.popover.is_visible(),
            "selecting a day must not dismiss the calendar popover"
        );
        assert_eq!(changes.get(), 1);
        assert_eq!(
            (
                picker.target().year,
                picker.target().month,
                picker.target().day
            ),
            (2030, 5, 15)
        );

        let day2 = gtk::glib::DateTime::from_local(2030, 6, 20, 12, 0, 0.0).unwrap();
        picker.calendar.select_day(&day2);
        pump_events();
        assert!(
            picker.popover.is_visible(),
            "multi-step date selection must keep the popover open"
        );
        assert_eq!(changes.get(), 2);
        assert_eq!(
            (
                picker.target().year,
                picker.target().month,
                picker.target().day
            ),
            (2030, 6, 20)
        );
        assert!(
            picker.reset_if_unpinned(now, 45, None).is_none(),
            "calendar selection should pin the date"
        );

        // 2. Modified Ctrl+Return must NOT dismiss the popover.
        let handled = picker.calendar_key_ctrl.emit_by_name::<bool>(
            "key-pressed",
            &[
                &gdk::Key::Return.into_glib(),
                &0u32,
                &gdk::ModifierType::CONTROL_MASK,
            ],
        );
        pump_events();
        assert!(!handled, "Ctrl+Return should not be handled as confirm");
        assert!(
            picker.popover.is_visible(),
            "Ctrl+Return must leave the popover open"
        );

        // 3. Unmodified Return confirms, closes popover, and restores focus to date_button.
        let handled = picker.calendar_key_ctrl.emit_by_name::<bool>(
            "key-pressed",
            &[
                &gdk::Key::Return.into_glib(),
                &0u32,
                &gdk::ModifierType::empty(),
            ],
        );
        pump_events();
        assert!(handled, "unmodified Return should be handled");
        assert!(
            !picker.popover.is_visible(),
            "unmodified Return should close the popover"
        );
        assert!(
            has_focus_within(&picker.date_button),
            "closing popover with Return should restore focus to date_button"
        );

        // 4. Unmodified KP_Enter also confirms, closes popover, and restores focus.
        picker.date_button.popup();
        pump_events();
        assert!(picker.popover.is_visible());
        let handled = picker.calendar_key_ctrl.emit_by_name::<bool>(
            "key-pressed",
            &[
                &gdk::Key::KP_Enter.into_glib(),
                &0u32,
                &gdk::ModifierType::empty(),
            ],
        );
        pump_events();
        assert!(handled, "unmodified KP_Enter should be handled");
        assert!(
            !picker.popover.is_visible(),
            "unmodified KP_Enter should close the popover"
        );
        assert!(
            has_focus_within(&picker.date_button),
            "closing popover with KP_Enter should restore focus to date_button"
        );

        // 5. Activating Done closes the popover and restores focus to date_button.
        picker.date_button.popup();
        pump_events();
        assert!(picker.popover.is_visible());
        picker.done_button.emit_clicked();
        pump_events();
        assert!(
            !picker.popover.is_visible(),
            "clicking Done should close the popover"
        );
        assert!(
            has_focus_within(&picker.date_button),
            "clicking Done should restore focus to date_button"
        );

        // 6. Dismissing the popover (as Escape does) restores focus to date_button.
        picker.date_button.popup();
        pump_events();
        assert!(picker.popover.is_visible());
        picker.popover.popdown();
        pump_events();
        assert!(!picker.popover.is_visible());
        assert!(
            has_focus_within(&picker.date_button),
            "dismissing the popover should restore focus to date_button"
        );

        win.close();
    });
}

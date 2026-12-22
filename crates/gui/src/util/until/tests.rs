use std::cell::Cell;
use std::rc::Rc;

use super::super::tests::{assert_accessible_label, run_on_gtk_thread};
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

use super::super::tests::run_on_gtk_thread;
use super::*;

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
        assert_eq!(
            status.widget().accessible_role(),
            gtk::AccessibleRole::Status
        );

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

        let win = gtk::Window::builder().child(status.widget()).build();
        win.present();
        let ctx = gtk::glib::MainContext::default();
        while ctx.pending() {
            ctx.iteration(false);
        }
        let recorded = crate::announce::capture_announcements(|| {
            status.set("Saved 2 websites");
        });
        assert_eq!(recorded.len(), 1);
        assert_eq!(
            recorded[0].widget,
            status.widget().clone().upcast::<gtk::Widget>()
        );
        assert_eq!(recorded[0].message, "Saved 2 websites");
        assert_eq!(
            recorded[0].priority,
            gtk::AccessibleAnnouncementPriority::Medium
        );
        win.close();
        while ctx.pending() {
            ctx.iteration(false);
        }
    });
}

#[test]
fn unbound_form_error_announces_high_priority_on_mapped_container() {
    run_on_gtk_thread(|| {
        let err = FormError::unbound();

        // Unmapped container emits no announcement.
        let unmapped = crate::announce::capture_announcements(|| {
            err.set("Schedule invalid");
        });
        assert!(
            unmapped.is_empty(),
            "unmapped FormError should not emit an announcement"
        );
        err.clear();

        // Mapped container emits a High priority announcement on its container widget.
        let win = gtk::Window::builder().child(err.widget()).build();
        win.present();
        let ctx = gtk::glib::MainContext::default();
        while ctx.pending() {
            ctx.iteration(false);
        }

        let mapped = crate::announce::capture_announcements(|| {
            err.set("Couldn't reach the DeepWork service");
        });
        assert_eq!(mapped.len(), 1);
        assert_eq!(
            mapped[0].widget,
            err.widget().clone().upcast::<gtk::Widget>()
        );
        assert_eq!(mapped[0].message, "Couldn't reach the DeepWork service");
        assert_eq!(
            mapped[0].priority,
            gtk::AccessibleAnnouncementPriority::High
        );

        win.close();
        while ctx.pending() {
            ctx.iteration(false);
        }
    });
}

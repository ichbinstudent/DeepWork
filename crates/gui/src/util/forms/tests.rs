use super::*;
use crate::announce::capture_announcements;
use crate::util::tests::{Find, pump_events, run_on_gtk_thread};
use gtk::AccessibleAnnouncementPriority as Priority;

#[test]
fn errors_mark_the_field_and_the_control_in_it() {
    run_on_gtk_thread(|| {
        let entry = adw::EntryRow::builder().title("Website").build();
        let password = adw::PasswordEntryRow::builder().title("Password").build();
        let switch = adw::SwitchRow::builder()
            .title("Block encrypted DNS")
            .build();
        let (text, button) = (gtk::Text::static_type(), gtk::Switch::static_type());
        for (field, inner) in [
            (entry.upcast_ref::<gtk::Widget>(), Some(text)),
            (password.upcast_ref(), Some(text)),
            (gtk::Entry::new().upcast_ref(), Some(text)),
            (switch.upcast_ref(), Some(button)),
            (gtk::Calendar::new().upcast_ref(), None),
        ] {
            let targets = accessibility_targets(field);
            assert!(inner.is_none_or(|inner| targets.iter().any(|w| w.type_().is_a(inner))));
            let error = FormError::new(field);
            let check = |shown: bool| {
                assert_eq!(error.is_showing("Not valid"), shown);
                assert_eq!(field.has_css_class("error"), shown);
                for target in &targets {
                    let invalid = gtk::AccessibleState::Invalid;
                    assert_eq!(gtk::test_accessible_has_state(target, invalid), shown);
                    assert_eq!(target.relates(gtk::AccessibleRelation::ErrorMessage), shown);
                }
            };
            let icon: gtk::Image = error.widget().only();
            assert_eq!(icon.icon_name().as_deref(), Some("dialog-error-symbolic"));
            assert_eq!(icon.accessible_role(), AccessibleRole::Presentation);
            check(false);
            error.set("Not valid");
            check(true);
            error.clear();
            check(false);
            if let Some(editable) = field.downcast_ref::<gtk::Editable>() {
                error.clear_on_changed(editable);
                error.set("Not valid");
                editable.set_text("example.com");
                check(false);
            }
        }
    });
}

#[test]
fn an_error_can_move_to_another_field() {
    run_on_gtk_thread(|| {
        let [dns, filter] = ["Block encrypted DNS", "Filter all web traffic"]
            .map(|title| adw::SwitchRow::builder().title(title).build());
        let error = FormError::unbound();
        let row = error.list_row();
        assert!(!error.is_bound() && !row.is_visible());
        error.set_for(&dns, "Locked");
        assert!(dns.has_css_class("error") && !filter.has_css_class("error"));
        error.set_for(&filter, "Refused by service");
        assert!(!dns.has_css_class("error") && filter.has_css_class("error"));
        assert!(error.is_showing("Refused by service") && row.is_visible());
        error.clear();
        assert!(!filter.has_css_class("error") && !row.is_visible());
    });
}

#[test]
fn a_status_message_can_be_dismissed() {
    run_on_gtk_thread(|| {
        let status = FormStatus::new();
        assert!(!status.widget().is_visible() && status.widget().has_css_class("form-status"));
        assert_eq!(status.widget().accessible_role(), AccessibleRole::Status);
        let icon = &status.widget().all::<gtk::Image>()[0];
        assert_eq!(
            icon.icon_name().as_deref(),
            Some("dialog-information-symbolic")
        );
        assert_eq!(icon.accessible_role(), AccessibleRole::Presentation);
        status.set("Imported 3 websites. Save to apply.");
        assert!(status.is_showing("Imported 3 websites. Save to apply."));
        let dismiss: gtk::Button = status.widget().only();
        assert_eq!(dismiss.tooltip_text().as_deref(), Some("Dismiss"));
        dismiss.emit_clicked();
        assert!(!status.widget().is_visible() && status.widget().says(""));
    });
}

#[test]
fn announces_messages_that_are_shown() {
    run_on_gtk_thread(|| {
        let (status, error) = (FormStatus::new(), FormError::unbound());
        assert!(capture_announcements(|| error.set("Schedule invalid")).is_empty());
        error.clear();
        type Set = Box<dyn Fn(&str)>;
        let (set_status, set_error): (Set, Set) = (
            Box::new(with!([status], move |text| status.set(text))),
            Box::new(with!([error], move |text| error.set(text))),
        );
        for (widget, set, priority) in [
            (status.widget(), set_status, Priority::Medium),
            (error.widget(), set_error, Priority::High),
        ] {
            let window = gtk::Window::builder().child(widget).build();
            window.present();
            pump_events();
            let heard = capture_announcements(|| set("Saved 2 websites"));
            assert_eq!(heard.len(), 1);
            assert_eq!(heard[0].widget, *widget.upcast_ref::<gtk::Widget>());
            assert_eq!(
                (heard[0].message.as_str(), heard[0].priority),
                ("Saved 2 websites", priority)
            );
            window.destroy();
        }
    });
}

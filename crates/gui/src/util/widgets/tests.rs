use super::super::tests::{assert_accessible_label, pump_events, run_on_gtk_thread};
use super::*;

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

#[test]
fn action_button_row_avoids_duplicate_tab_stops_and_wires_single_activation() {
    run_on_gtk_thread(|| {
        let (row, button) = action_button_row(
            "Export configuration",
            "Save blocks, schedules, and settings to a JSON file",
            "Export…",
            &["flat"],
            "Export configuration",
        );

        // Outer row is excluded from keyboard Tab focus while the suffix button stays focusable.
        assert!(!row.is_focusable());
        assert!(button.is_focusable());
        assert!(row.is_activatable());
        assert_eq!(
            row.activatable_widget(),
            Some(button.clone().upcast::<gtk::Widget>())
        );

        // Visible label and CSS classes are preserved and accessible name starts with visible label.
        assert_eq!(row.title().as_str(), "Export configuration");
        assert_eq!(
            row.subtitle().as_deref(),
            Some("Save blocks, schedules, and settings to a JSON file")
        );
        assert_eq!(button.label().as_deref(), Some("Export…"));
        assert!(button.has_css_class("flat"));
        assert_accessible_label(&button, "Export configuration");

        // Both clicking the button and activating the row invoke the single callback once each.
        let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
        {
            let calls = calls.clone();
            button.connect_clicked(move |_| calls.set(calls.get() + 1));
        }

        let group = adw::PreferencesGroup::new();
        group.add(&row);
        let win = adw::Window::builder().content(&group).build();
        win.present();
        pump_events();

        // Non-focusable row refuses keyboard focus while the suffix button accepts it.
        assert!(!row.grab_focus());
        assert!(button.grab_focus());

        button.emit_clicked();
        pump_events();
        assert_eq!(calls.get(), 1);

        adw::prelude::ActionRowExt::activate(&row);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while calls.get() < 2 && std::time::Instant::now() < deadline {
            pump_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(calls.get(), 2);

        win.close();
        pump_events();
    });
}

#[test]
fn wrapping_action_row_exposes_a11y_relations_and_triggers_activation() {
    run_on_gtk_thread(|| {
        let wrap_row = WrappingActionRow::new("Social Media", Some("Idle · 12 websites"), true);
        wrap_row.add_prefix(&dot("blue"));
        let start_btn = text_button_labeled("Start", &[], "Start Social Media");
        wrap_row.add_action(&start_btn);

        assert!(wrap_row.row.is_activatable());
        assert!(wrap_row.row.is_focusable());
        assert!(wrap_row.title.wraps());
        assert!(wrap_row.subtitle.wraps());
        assert!(wrap_row.subtitle.is_visible());
        assert!(wrap_row.actions.hexpands());
        assert_eq!(wrap_row.actions.align(), 1.0);
        let outer = wrap_row
            .row
            .child()
            .and_downcast::<adw::WrapBox>()
            .expect("WrappingActionRow child should be adw::WrapBox");
        assert_eq!(outer.align(), 0.0);

        let row_a11y = wrap_row
            .row
            .upcast_ref::<gtk::Widget>()
            .upcast_ref::<gtk::Accessible>();
        assert!(gtk::test_accessible_has_relation(
            row_a11y,
            gtk::AccessibleRelation::LabelledBy
        ));
        assert!(gtk::test_accessible_has_relation(
            row_a11y,
            gtk::AccessibleRelation::DescribedBy
        ));

        assert_eq!(wrap_row.title.label().as_str(), "Social Media");
        assert_eq!(wrap_row.subtitle.label().as_str(), "Idle · 12 websites");

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        list.append(&wrap_row.row);

        let activated = std::rc::Rc::new(std::cell::Cell::new(0u32));
        {
            let activated = activated.clone();
            list.connect_row_activated(move |_, _| {
                activated.set(activated.get() + 1);
            });
        }
        wrap_row.row.emit_activate();
        assert_eq!(activated.get(), 1);

        // Non-activatable rows remain non-focusable so keyboard focus lands on child actions.
        let static_row = WrappingActionRow::new("Temporary pause or skip", None, false);
        assert!(!static_row.row.is_activatable());
        assert!(!static_row.row.is_focusable());
        assert!(!static_row.subtitle.is_visible());
    });
}

#[test]
fn mode_switch_starts_on_the_first_mode_and_reports_changes() {
    run_on_gtk_thread(|| {
        let switch = ModeSwitch::new("Timer mode", &[(7, "Duration"), (3, "Until")]);
        assert_eq!(switch.widget.n_toggles(), 2);
        assert_eq!(switch.widget.active(), 0);

        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        switch.connect_changed({
            let seen = seen.clone();
            move |mode| seen.borrow_mut().push(mode)
        });
        switch.widget.set_active(1);
        switch.widget.set_active(0);
        assert_eq!(*seen.borrow(), [3, 7]);
    });
}

#[test]
fn inputs_leave_the_wheel_to_the_page() {
    run_on_gtk_thread(|| {
        let spin = gtk::SpinButton::with_range(0.0, 10.0, 1.0);
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 10.0, 1.0);
        for input in [spin.upcast_ref::<gtk::Widget>(), scale.upcast_ref()] {
            assert!(
                !scroll_controllers(input).is_empty(),
                "GTK scrolls {}",
                input.type_()
            );
            ignore_wheel(input);
            assert!(
                scroll_controllers(input)
                    .iter()
                    .all(|c| c.propagation_phase() == gtk::PropagationPhase::None)
            );
        }
    });
}

#[test]
fn escape_clears_a_search_before_it_closes() {
    run_on_gtk_thread(|| {
        let search = gtk::SearchEntry::new();
        let closed = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = closed.clone();
        wire_search_escape(&search, move || count.set(count.get() + 1));
        search.set_text("steam");
        search.emit_stop_search();
        assert_eq!((search.text().as_str(), closed.get()), ("", 0));
        search.emit_stop_search();
        assert_eq!(closed.get(), 1);
    });
}

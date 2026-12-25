use glib::translate::IntoGlib;

use super::*;
use crate::util::tests::{Find, assert_accessible_label, pump_events, run_on_gtk_thread};

fn picker(calendar: &str, prefix: &str) -> Rc<UntilPicker> {
    let now = deepwork_core::now();
    UntilPicker::new(calendar, prefix, now, default_until_target(now, 30, None))
}

#[test]
fn rows_and_buttons_have_names() {
    run_on_gtk_thread(|| {
        for (calendar, prefix, titles, button, group) in [
            (
                "Target date",
                "",
                ["Hour", "Minute", "Date"],
                "Choose date",
                "",
            ),
            (
                "Start date",
                "Start",
                ["Start hour", "Start minute", "Start date"],
                "Choose start date",
                "Starts at",
            ),
        ] {
            let picker = picker(calendar, prefix);
            assert_accessible_label(&picker.calendar, calendar);
            assert_accessible_label(&picker.choose_day, button);
            let rows = [
                picker.hour.title(),
                picker.minute.title(),
                picker.day.title(),
            ];
            assert_eq!(rows, titles);
            assert_eq!(picker.widget.only::<adw::PreferencesGroup>().title(), group);
            assert!(!picker.widget.is_visible());
        }
    });
}

#[test]
fn a_chosen_day_stays() {
    run_on_gtk_thread(|| {
        let picker = picker("Target date", "");
        picker.widget.set_visible(true);
        let changes = Rc::new(Cell::new(0));
        picker.connect_changed(with!([changes], move || changes.set(changes.get() + 1)));
        let window = adw::Window::builder()
            .default_width(500)
            .default_height(450)
            .build();
        window.set_content(Some(&picker.widget));
        window.present();
        pump_events();

        let next_hour = (picker.target().hour + 1) % 24;
        picker.hour.set_value(next_hour.into());
        assert_eq!((changes.get(), picker.target().hour), (1, next_hour));
        let now = deepwork_core::now();
        let suggested = picker.suggest(now, 90, None);
        assert_eq!(suggested, Some(default_until_target(now, 90, None)));
        assert_eq!((changes.get(), Some(picker.target())), (1, suggested));

        let popover = picker.choose_day.popover().unwrap();
        let done = popover.button("Done");
        assert_eq!(popover.default_widget().and_downcast(), Some(done.clone()));
        let open = || {
            picker.choose_day.popup();
            pump_events();
            assert!(popover.is_visible());
        };
        open();
        for (count, (year, month, day)) in [(2, (2030, 5, 15)), (3, (2030, 6, 20))] {
            let date = glib::DateTime::from_local(year, month, day, 12, 0, 0.0).unwrap();
            picker.calendar.select_day(&date);
            pump_events();
            assert!(popover.is_visible());
            let target = picker.target();
            let chosen = (target.year.into(), target.month.into(), target.day.into());
            assert_eq!((changes.get(), chosen), (count, (year, month, day)));
        }
        assert_eq!(picker.suggest(now, 45, None), None);
        assert_eq!(picker.target().year, 2030);

        let press = |key: Key, mods: ModifierType| {
            let controllers = picker.calendar.observe_controllers();
            let keys = controllers.iter::<glib::Object>().flatten();
            let mut keys = keys.filter_map(|c| c.downcast::<gtk::EventControllerKey>().ok());
            let handled = keys
                .any(|c| c.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &0u32, &mods]));
            pump_events();
            handled
        };
        let closed = || {
            pump_events();
            assert!(!popover.is_visible());
            assert!(has_focus_within(&picker.choose_day));
        };
        assert!(!press(Key::Return, ModifierType::CONTROL_MASK));
        assert!(popover.is_visible());
        assert!(press(Key::Return, ModifierType::empty()));
        closed();
        open();
        assert!(press(Key::KP_Enter, ModifierType::empty()));
        closed();
        open();
        done.emit_clicked();
        closed();
        open();
        // As Escape does
        popover.popdown();
        closed();
        assert_eq!(changes.get(), 3);
        window.close();
    });
}

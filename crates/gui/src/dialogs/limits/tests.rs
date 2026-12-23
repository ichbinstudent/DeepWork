use super::*;
use crate::util::has_focus_within;
use crate::util::tests::{assert_accessible_label, pump_events, run_on_gtk_thread};

fn collect_action_rows(root: &gtk::Widget, out: &mut Vec<adw::ActionRow>) {
    if let Ok(row) = root.clone().downcast::<adw::ActionRow>() {
        out.push(row);
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        collect_action_rows(&c, out);
        child = c.next_sibling();
    }
}

#[test]
fn blocking_limits_scroller_is_focusable_labeled_and_rows_stay_static() {
    run_on_gtk_thread(|| {
        let (_dialog, scroller) = build_blocking_limits_dialog();
        assert!(
            scroller.is_focusable(),
            "Blocking limits scroller must be keyboard-focusable"
        );
        assert_accessible_label(&scroller, "Blocking limits");

        let mut rows = Vec::new();
        collect_action_rows(scroller.upcast_ref(), &mut rows);
        assert!(
            !rows.is_empty(),
            "Blocking limits dialog should contain OS limitation rows"
        );
        for row in rows {
            assert!(
                !row.is_activatable(),
                "static limit row {:?} must not be activatable",
                row.title()
            );
        }
    });
}

#[test]
fn blocking_limits_sets_initial_focus_on_scroller_and_restores_trigger_focus() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return;
    }
    run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }

        let win = adw::Window::builder()
            .default_width(560)
            .default_height(320)
            .build();
        let trigger = gtk::Button::with_label("Blocking limits");
        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root_box.append(&trigger);
        win.set_content(Some(&root_box));
        win.present();
        pump_events();

        assert!(trigger.grab_focus());
        pump_events();
        assert!(has_focus_within(&trigger));

        let (dialog, scroller) = build_blocking_limits_dialog();
        present_dialog_with_focus(&dialog, &win, Some(&scroller));
        pump_events();

        assert!(
            has_focus_within(&scroller),
            "opening Blocking limits should place initial focus on the scroller"
        );

        dialog.force_close();
        pump_events();
        assert!(
            has_focus_within(&trigger),
            "closing Blocking limits should restore focus to the trigger button"
        );

        win.close();
    });
}

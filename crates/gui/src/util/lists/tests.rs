use std::cell::Cell;
use std::rc::Rc;

use super::super::focus::has_focus_within;
use super::super::tests::{pump_events, run_on_gtk_thread};
use super::super::widgets::icon_button;
use super::*;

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

use super::*;
use crate::util::tests::{Find, pump_events, run_on_gtk_thread, wait_for};
use crate::util::{has_focus_within, icon_button, vbox};
use deepwork_core::testing::rows;

/// A row with buttons to edit and to remove it. In "a.com-" they are off, and
/// "+a.com" can be expanded.
fn row(site: &str) -> gtk::ListBoxRow {
    let key = site.trim_matches(['+', '-']);
    let button = |name: &str| {
        let button = icon_button("user-trash-symbolic", name);
        set_control_name(&button, name);
        button.set_sensitive(!site.ends_with('-'));
        button
    };
    let buttons = ["edit", "remove"].map(button);
    let row: gtk::ListBoxRow = if site.starts_with('+') {
        let row = adw::ExpanderRow::builder().title(key).build();
        buttons.iter().for_each(|b| row.add_suffix(b));
        row.add_row(&adw::ActionRow::builder().title("Websites").build());
        row.upcast()
    } else {
        let row = adw::ActionRow::builder()
            .title(key)
            .activatable(true)
            .build();
        buttons.iter().for_each(|b| row.add_suffix(b));
        row.upcast()
    };
    set_row_key(&row, key);
    row
}

#[test]
fn a_rebuilt_list_keeps_the_focus_near_where_it_was() {
    run_on_gtk_thread(|| {
        let content = vbox(12).build();
        let [outside, other] = ["Outside", "Other"].map(gtk::Button::with_label);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        append!(content; outside, other, list);
        let window = adw::Window::builder().content(&content).build();
        let show = |sites: &str| {
            rebuild_listbox(&list, &widgets![other], |list| {
                let sites = sites.split(' ').filter(|s| !s.is_empty());
                sites.for_each(|site| list.append(&row(site)));
                list.set_visible(list.first_child().is_some());
            });
            pump_events();
        };
        // The row and the button with the focus, before and after.
        let focus = || {
            let focus = RootExt::focus(&window).unwrap();
            let Some(row) = direct_row(&list, &focus) else {
                return focus
                    .downcast::<gtk::Button>()
                    .unwrap()
                    .label()
                    .unwrap()
                    .to_string();
            };
            let control = saved_control_name(&row, &focus).unwrap_or_else(|| "row".into());
            format!("{} {control}", row_key(&row).unwrap())
        };
        window.present();
        for [sites, before, next_sites, after] in rows(
            "a b c   | b remove | c a b | b remove
             a b c   | b edit   | c b a | b edit
             c a b   | a remove | c b   | b remove
             c b     | b remove | c     | c remove
             a b     | b remove | a b-  | b row
             a       | a remove | a-    | a row
             c       | c remove |       | Other
             a       | Outside  | x     | Outside
             +a +b   | a remove | +b    | b remove",
        ) {
            show(sites);
            match before.split_once(' ') {
                Some((key, control)) => {
                    let row = list_rows(&list).find(|r| row_key(r).as_deref() == Some(key));
                    assert!(focus_control(&row.unwrap(), control));
                }
                None => assert!(outside.grab_focus()),
            }
            assert_eq!(focus(), before);
            show(next_sites);
            assert_eq!(focus(), after, "{sites} -> {next_sites}");
        }
        window.destroy();
    });
}

#[test]
fn a_rebuilt_list_in_a_dialog_keeps_the_focus() {
    run_on_gtk_thread(|| {
        let list = gtk::ListBox::new();
        let rebuild = || rebuild_listbox(&list, &[], |list| list.append(&row("a")));
        rebuild();
        let window = adw::Window::builder().content(&vbox(0).build()).build();
        window.present();
        adw::Dialog::builder()
            .child(&list)
            .build()
            .present(Some(&window));
        let button = || list.row("a").control::<gtk::Button>("remove");
        wait_for(|| button().is_mapped());
        assert!(button().grab_focus());
        for _ in 0..2 {
            rebuild();
            assert!(has_focus_within(&button()));
        }
        window.destroy();
    });
}

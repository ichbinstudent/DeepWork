use crate::util::tests::{Find, pump_events, run_on_gtk_thread, wait_for};
use crate::util::{hbox, vbox};
use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::BlockStatus;

use super::*;

#[test]
fn editor_save_alert_dialogs_restore_focus_on_cancel() {
    run_on_gtk_thread(|| {
        let existing = make!(
            BlockStatus, id: "b1",
            config: make!(BlockConfig, name: "Focus", lock: LockKind::Strict),
        );
        let ctx = crate::window::tests::test_ctx([existing.clone()]);
        let (ed, _) = Editor::new(
            &ctx,
            Some(&existing),
            BlockConfig::clone(&existing.config),
            &existing.config,
            None,
            true,
        );

        let page = adw::PreferencesPage::new();
        let name_row = adw::EntryRow::builder().title("Name").text("Focus").build();
        let general = adw::PreferencesGroup::new();
        general.add(&name_row);
        page.add(&general);

        let actions = build_actions_group(&ed);
        page.add(&actions);

        let save_btn = gtk::Button::with_label("Save");
        let back_btn = gtk::Button::with_label("Back");
        let header_box = hbox(8).build();
        append!(header_box; back_btn, save_btn);
        let root_box = vbox(8).build();
        append!(root_box; header_box, page);

        let nav_page = adw::NavigationPage::builder()
            .title("Focus")
            .child(&root_box)
            .build();
        wire_discard_guard(&ed, &nav_page, &back_btn, &page, &name_row);
        ctx.window.set_content(Some(&nav_page));
        ctx.window.present();
        pump_events();

        // 1. Delete Block confirmation cancel restores focus to Delete Block row.
        let del_row = actions.titled::<adw::ButtonRow>("Delete Block");
        assert!(del_row.grab_focus());
        pump_events();
        del_row.emit_by_name::<()>("activated", &[]);
        pump_events();
        let dialog = ctx.dialog();
        dialog.force_close();
        pump_events();
        assert!(crate::util::has_focus_within(&del_row));

        // 2. Unsaved discard confirmation cancel restores focus inside editor (name_row).
        ed.draft.borrow_mut().config.name = "Focus Edited".into();
        assert!(name_row.grab_focus());
        pump_events();
        back_btn.emit_clicked();
        pump_events();
        let dialog = ctx.dialog();
        dialog.force_close();
        pump_events();
        assert!(crate::util::has_focus_within(&name_row));

        // 3. Strict lock protection confirmation cancel restores focus to Save button.
        assert!(save_btn.grab_focus());
        pump_events();
        ed.draft.borrow_mut().config.protect_until = deepwork_core::now() + 3600.0;
        spawn(save(ed.clone(), save_btn.clone()));
        pump_events();
        let dialog = ctx.dialog();
        dialog.force_close();
        pump_events();
        assert!(crate::util::has_focus_within(&save_btn));

        ctx.window.close();
        pump_events();
    });
}

/// Types `text` into the field for a number called `title` without confirming it.
fn start_typing(page: &adw::NavigationPage, title: &str, text: &str) -> adw::SpinRow {
    let row = page.titled::<adw::SpinRow>(title);
    let field = row.only::<gtk::Text>();
    assert!(field.grab_focus());
    field.set_text(text);
    row
}

#[test]
fn a_number_can_be_typed_until_a_dialog_opens() {
    run_on_gtk_thread(|| {
        let ctx = crate::window::tests::test_ctx([]);
        ctx.open();
        let page = ctx.edit(None);
        wait_for(|| page.is_mapped());
        let buttons = ["Choose apps", "Add lists"];
        for (button, minutes) in buttons.into_iter().zip([15.0, 20.0]) {
            let row = start_typing(&page, "Daily break allowance", &minutes.to_string());
            let button = page.get(|content: &adw::ButtonContent| content.label() == button);
            let button = button.ancestor(gtk::Button::static_type());
            button.and_downcast::<gtk::Button>().unwrap().emit_clicked();
            assert_eq!(row.value(), minutes);
            ctx.dialog().force_close();
            pump_events();
        }
    });
}

#[test]
fn a_number_that_is_still_typed_counts_when_saving_or_leaving() {
    run_on_gtk_thread(|| {
        let ctx = crate::window::tests::test_ctx([]);
        ctx.open();
        let page = ctx.edit(None);
        wait_for(|| page.is_mapped());
        assert!(!ctx.has_unsaved_editor_changes());
        let row = start_typing(&page, "Daily break allowance", "15");
        assert!(ctx.has_unsaved_editor_changes());
        assert_eq!(row.value(), 15.0);

        // The focus goes from there to what's wrong.
        let redirect = page.titled::<adw::EntryRow>("Redirect to URL");
        redirect.set_text("not a link");
        let row = start_typing(&page, "Daily break allowance", "20");
        page.button("Create").emit_clicked();
        assert_eq!(row.value(), 20.0);
        assert!(crate::util::has_focus_within(&redirect));
    });
}

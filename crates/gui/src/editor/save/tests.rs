use crate::util::tests::{Find, pump_events, run_on_gtk_thread};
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
            existing.config.clone(),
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
        let header_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header_box.append(&back_btn);
        header_box.append(&save_btn);
        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root_box.append(&header_box);
        root_box.append(&page);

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
        assert!(
            crate::util::has_focus_within(&del_row),
            "canceling delete AlertDialog should restore focus to Delete Block"
        );

        // 2. Unsaved discard confirmation cancel restores focus inside editor (name_row).
        ed.draft.borrow_mut().config.name = "Focus Edited".into();
        assert!(name_row.grab_focus());
        pump_events();
        back_btn.emit_clicked();
        pump_events();
        let dialog = ctx.dialog();
        dialog.force_close();
        pump_events();
        assert!(
            crate::util::has_focus_within(&name_row),
            "canceling discard AlertDialog should restore focus to name_row"
        );

        // 3. Strict lock protection confirmation cancel restores focus to Save button.
        assert!(save_btn.grab_focus());
        pump_events();
        let mut protected_cfg = existing.config.clone();
        protected_cfg.protect_until = deepwork_core::now() + 3600.0;
        let req = SaveRequest {
            ed: ed.clone(),
            btn: save_btn.clone(),
            cfg: protected_cfg,
            original: existing.config.clone(),
            hooks: HookSet::default(),
            password: None,
            id_opt: Some("b1".into()),
            focus_guard: AsyncFocusGuard::capture(&save_btn),
        };
        confirm_protect_if_needed(req);
        pump_events();
        let dialog = ctx.dialog();
        dialog.force_close();
        pump_events();
        assert!(
            crate::util::has_focus_within(&save_btn),
            "canceling strict protect AlertDialog should restore focus to Save button"
        );

        ctx.window.close();
        pump_events();
    });
}

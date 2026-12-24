use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::BlockStatus;

use super::*;

#[test]
fn editor_save_alert_dialogs_restore_focus_on_cancel() {
    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        let existing = BlockStatus {
            id: "b1".into(),
            config: BlockConfig {
                name: "Focus".into(),
                lock: LockKind::Strict,
                ..Default::default()
            },
            ..Default::default()
        };
        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![existing.clone()]);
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
        crate::util::tests::pump_events();

        // 1. Delete Block confirmation cancel restores focus to Delete Block row.
        fn find_button_row(root: &gtk::Widget, title: &str) -> Option<adw::ButtonRow> {
            if let Some(row) = root.downcast_ref::<adw::ButtonRow>()
                && row.title().as_str() == title
            {
                return Some(row.clone());
            }
            let mut child = root.first_child();
            while let Some(c) = child {
                if let Some(found) = find_button_row(&c, title) {
                    return Some(found);
                }
                child = c.next_sibling();
            }
            None
        }
        let del_row =
            find_button_row(actions.upcast_ref(), "Delete Block").expect("Delete Block row");
        assert!(del_row.grab_focus());
        crate::util::tests::pump_events();
        del_row.emit_by_name::<()>("activated", &[]);
        crate::util::tests::pump_events();
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("delete AlertDialog should be visible");
        dialog.force_close();
        crate::util::tests::pump_events();
        assert!(
            crate::util::has_focus_within(&del_row),
            "canceling delete AlertDialog should restore focus to Delete Block"
        );

        // 2. Unsaved discard confirmation cancel restores focus inside editor (name_row).
        ed.draft.borrow_mut().config.name = "Focus Edited".into();
        assert!(name_row.grab_focus());
        crate::util::tests::pump_events();
        back_btn.emit_clicked();
        crate::util::tests::pump_events();
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("discard AlertDialog should be visible");
        dialog.force_close();
        crate::util::tests::pump_events();
        assert!(
            crate::util::has_focus_within(&name_row),
            "canceling discard AlertDialog should restore focus to name_row"
        );

        // 3. Strict lock protection confirmation cancel restores focus to Save button.
        assert!(save_btn.grab_focus());
        crate::util::tests::pump_events();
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
        crate::util::tests::pump_events();
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("strict protect AlertDialog should be visible");
        dialog.force_close();
        crate::util::tests::pump_events();
        assert!(
            crate::util::has_focus_within(&save_btn),
            "canceling strict protect AlertDialog should restore focus to Save button"
        );

        ctx.window.close();
        crate::util::tests::pump_events();
    });
}

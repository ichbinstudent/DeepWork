use super::*;
use crate::pages::stats::history::SessionHistorySection;
use crate::util::AsyncFocusGuard;
use crate::util::tests::assert_accessible_label;
use deepwork_core::model::today_key;
use deepwork_core::protocol::{DayStats, SessionRecord};

fn stats_page(ctx: &TestCtx) -> gtk::Widget {
    ctx.go("stats");
    ctx.window.stack_page("stats")
}

#[test]
fn stats_page_stats_version_bump_updates_summary_tiles() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = stats_page(&ctx);
        let mut version = 0;
        for (focus_seconds, tile) in [(1800.0, "30m"), (3600.0, "1h")] {
            let day = make!(DayStats, focus_seconds: focus_seconds);
            ctx.store
                .set_stats([(today_key(deepwork_core::now()), day)].into());
            assert!(ctx.store.stats_version() > version);
            version = ctx.store.stats_version();
            assert!(page.says(tile));
        }
    });
}

#[test]
fn stats_custom_date_range_labels_hint_and_form_error() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = stats_page(&ctx);
        let range = page.get(|d: &gtk::DropDown| {
            let choices = d.model().and_downcast::<gtk::StringList>();
            choices.is_some_and(|m| m.string(5).as_deref() == Some("Custom range"))
        });
        assert_eq!(range.selected(), 1);
        range.set_selected(5);
        for text in ["Start date", "End date", "Format: YYYY-MM-DD"] {
            assert!(page.get(|l: &gtk::Label| l.label() == text).get_visible());
        }
        let mut entries = page.all::<gtk::Entry>();
        entries.retain(|e| e.placeholder_text().as_deref() == Some("YYYY-MM-DD"));
        let [start, end] = &entries[..] else { panic!() };
        for entry in [start, end] {
            assert!(!entry.text().is_empty());
            assert!(entry.relates(gtk::AccessibleRelation::LabelledBy));
            assert!(entry.relates(gtk::AccessibleRelation::DescribedBy));
        }

        let error: gtk::Box = page.with_class("form-error");
        let wrong = || {
            (
                error.get_visible(),
                start.has_css_class("error"),
                end.has_css_class("error"),
            )
        };
        assert_eq!(wrong(), (false, false, false));
        end.set_text("not-a-date");
        page.press("Apply");
        assert_eq!(wrong(), (true, false, true));
        assert!(gtk::test_accessible_has_state(
            end,
            gtk::AccessibleState::Invalid
        ));
        assert!(end.relates(gtk::AccessibleRelation::ErrorMessage));
        // Editing clears the error.
        end.set_text("2026-12-16");
        assert_eq!(wrong(), (false, false, false));

        start.set_text("bad-start");
        page.press("Apply");
        assert_eq!(wrong(), (true, true, false));
        assert!(start.relates(gtk::AccessibleRelation::ErrorMessage));
        // So does another range.
        range.set_selected(1);
        assert_eq!(wrong(), (false, false, false));
    });
}

#[test]
fn stats_export_dialog_restores_focus_to_export_button() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = stats_page(&ctx);
        ctx.open();
        let export = page.get(|b: &gtk::Button| b.tooltip_text().as_deref() == Some("Export"));
        assert!(export.grab_focus());
        wait_for(|| has_focus_within(&export));
        export.emit_clicked();
        ctx.alert("Export Statistics").force_close();
        wait_for(|| ctx.window.visible_dialog().is_none() && has_focus_within(&export));
    });
}

fn record(id: &str, name: &str, note: &str) -> SessionRecord {
    make!(
        SessionRecord, id: id, block_id: "b1", block_name: name, start_ts: 1_797_422_400.0,
        end_ts: Some(1_797_424_200.0), focus_seconds: 1800.0, blocked_count: 1, note: note,
    )
}

#[test]
fn stats_history_focus_preservation_and_note_editor_a11y() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let history = SessionHistorySection::new_for_test(&ctx);
        ctx.window.set_content(Some(history.test_widget()));
        ctx.open();
        let records = || {
            vec![
                record("s1", "Deep Work", ""),
                record("s2", "Writing", "Drafted intro"),
            ]
        };
        history.apply_test_page(records(), 3, true, false, None);
        let more = history.test_load_more();
        wait_for(|| more.is_visible());

        let row = history.test_list().row("s1");
        let edit: gtk::Button = row.control("edit-note");
        assert_eq!(edit.tooltip_text().as_deref(), Some("Add note"));
        assert_accessible_label(&edit, "Add note for Deep Work");
        edit.emit_clicked();
        let entry: gtk::Entry = row.only();
        wait_for(|| has_focus_within(&entry));
        row.press("Cancel");
        wait_for(|| has_focus_within(&edit));

        // The focus stays on the button for more while there is more, then goes
        // into the list, and to the search once that is empty.
        assert!(more.grab_focus());
        wait_for(|| has_focus_within(more));
        let load = |has_more: bool| {
            let guard = AsyncFocusGuard::capture(more);
            more.set_sensitive(false);
            history.apply_test_page(records(), 3, has_more, true, Some(&guard));
        };
        load(true);
        wait_for(|| has_focus_within(more));
        load(false);
        wait_for(|| has_focus_within(history.test_list()));
        history.apply_test_page(vec![], 0, false, true, None);
        wait_for(|| has_focus_within(history.test_search()));
    });
}

#[test]
fn stats_history_wraps_on_a_narrow_window() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let history = SessionHistorySection::new_for_test(&ctx);
        let records = vec![record("s-wrap", "Deep Work", "Finished draft")];
        history.apply_test_page(records, 1, false, false, None);
        let row = history.test_list().row("s-wrap");
        let around = |w: &gtk::Widget| w.parent().and_downcast::<adw::WrapBox>().unwrap();
        let actions = around(row.control::<gtk::Button>("edit-note").upcast_ref());
        assert_fits(&around(actions.upcast_ref()));

        let entry: gtk::Entry = row.only();
        assert!(entry.hexpands());
        assert_eq!(entry.width_chars(), 12);
        let editor = around(entry.upcast_ref());
        editor.set_visible(true);
        assert_fits(&editor);
    });
}

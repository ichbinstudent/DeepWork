//! Shared automation hook entry rows with asynchronous test-run feedback.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use crate::hooks::{self, HOOK_EVENTS, HookEnv};
use crate::prefs::HookSet;
use crate::util::{FormError, FormStatus, text_button_labeled};

pub type HookChangeCallback = Rc<dyn Fn(&str, String)>;
pub type HookTestContextFn = Rc<dyn Fn() -> (Option<String>, Option<String>, u32)>;

/// Populate `group` with the four lifecycle hook `adw::EntryRow`s, per-row Test
/// buttons, and shared inline status/error output banners.
pub fn populate_hook_rows(
    group: &adw::PreferencesGroup,
    initial: &HookSet,
    apply_on_button: bool,
    on_change: HookChangeCallback,
    test_context: HookTestContextFn,
) -> Vec<adw::EntryRow> {
    let status = FormStatus::new();
    let error = FormError::unbound();
    let mut rows = Vec::with_capacity(HOOK_EVENTS.len());

    for &(kind, title) in HOOK_EVENTS {
        let row = adw::EntryRow::builder()
            .title(title)
            .show_apply_button(apply_on_button)
            .build();
        if let Some(cmd) = initial.command_for(kind) {
            row.set_text(cmd);
        }

        let dirty = Rc::new(Cell::new(false));

        let test_btn = text_button_labeled("Test", &["flat"], &format!("Test {title}"));
        test_btn.set_tooltip_text(Some(&format!(
            "Run a test execution of the “{title}” hook and report exit status, stdout, and stderr"
        )));
        test_btn.set_sensitive(!row.text().trim().is_empty());
        row.add_suffix(&test_btn);

        {
            let test_btn = test_btn.clone();
            let on_change = on_change.clone();
            let dirty = dirty.clone();
            row.connect_changed(move |r| {
                let text = r.text().to_string();
                test_btn.set_sensitive(!text.trim().is_empty());
                if apply_on_button {
                    dirty.set(true);
                } else {
                    on_change(kind, text);
                }
            });
        }

        if apply_on_button {
            let on_change = on_change.clone();
            let dirty = dirty.clone();
            row.connect_apply(move |r| {
                dirty.set(false);
                on_change(kind, r.text().to_string());
            });
        }

        {
            let row_weak = row.downgrade();
            let status = status.clone();
            let error = error.clone();
            let on_change = on_change.clone();
            let dirty = dirty.clone();
            let test_context = test_context.clone();
            test_btn.connect_clicked(move |btn| {
                let Some(row) = row_weak.upgrade() else {
                    return;
                };
                let raw_text = row.text().to_string();
                let command = raw_text.trim().to_string();
                if command.is_empty() {
                    return;
                }
                if apply_on_button && dirty.replace(false) {
                    on_change(kind, raw_text);
                    // Clear adw::EntryRow's internal dirty Apply button state without
                    // losing the row's current text.
                    row.set_show_apply_button(false);
                    row.set_show_apply_button(true);
                }
                let (block_id, block_name, timeout_secs) = test_context();
                let env = HookEnv::for_test(kind, block_id.as_deref(), block_name.as_deref());

                btn.set_sensitive(false);
                error.clear();
                status.set(&format!("Running “{title}” test hook…"));

                let (tx, rx) = async_channel::bounded(1);
                std::thread::spawn(move || {
                    let res = hooks::run_hook_command(
                        &command,
                        &env,
                        Duration::from_secs(timeout_secs as u64),
                    );
                    let _ = tx.send_blocking(res);
                });

                let btn_weak = btn.downgrade();
                let row_done = row.downgrade();
                let status_done = status.clone();
                let error_done = error.clone();
                glib::spawn_future_local(async move {
                    let Ok(res) = rx.recv().await else {
                        return;
                    };
                    if let Some(btn) = btn_weak.upgrade() {
                        let has_text = row_done
                            .upgrade()
                            .is_some_and(|r| !r.text().trim().is_empty());
                        btn.set_sensitive(has_text);
                    }
                    let summary = format!("{title}: {}", res.format_summary(timeout_secs));
                    if res.is_success() {
                        error_done.clear();
                        status_done.set(&summary);
                    } else {
                        status_done.clear();
                        if let Some(row) = row_done.upgrade() {
                            error_done.set_for(&row, &summary);
                        } else {
                            status_done.set(&summary);
                        }
                    }
                });
            });
        }

        group.add(&row);
        rows.push(row);
    }

    if let Some(first) = rows.first() {
        status.set_dismiss_focus_fallback(first);
    }
    group.add(status.widget());
    group.add(error.widget());
    rows
}

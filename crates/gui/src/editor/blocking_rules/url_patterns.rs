//! Extension-enforced URL pattern (regex and host-keyword wildcard) controls
//! for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::editor::Editor;
use crate::util::{
    decorative_icon, icon_button_labeled, rebuild_listbox, set_control_name, set_row_key,
};

pub(in crate::editor) fn render_url_patterns(ed: &Rc<Editor>) {
    let (patterns, exceptions, can_add_exc) = {
        let draft = ed.draft.borrow();
        (
            draft.config.url_patterns.clone(),
            draft.config.url_pattern_exceptions.clone(),
            draft.can_add_url_pattern_exceptions(),
        )
    };
    let total = patterns.len() + exceptions.len();
    ed.url_patterns_group.set_title(&if total == 0 {
        "URL patterns (extension)".to_string()
    } else {
        format!("URL patterns (extension, {total})")
    });
    ed.add_url_pattern_exception.set_sensitive(can_add_exc);

    rebuild_listbox(
        &ed.url_patterns,
        &[
            ed.add_url_pattern.upcast_ref(),
            ed.add_url_pattern_exception.upcast_ref(),
            ed.add_site.upcast_ref(),
        ],
        |patterns_box| {
            patterns_box.set_visible(!patterns.is_empty());
            for pattern in patterns.iter().rev() {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(pattern).as_str())
                    .subtitle("Blocked in companion browser extension")
                    .build();
                set_row_key(&row, pattern);
                row.add_prefix(&decorative_icon("edit-find-symbolic"));
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("Remove URL pattern {pattern}"),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(ed.draft.borrow().removable_url_pattern(pattern));
                let (ed2, pattern) = (ed.clone(), pattern.clone());
                rm.connect_clicked(move |_| {
                    ed2.draft.borrow_mut().remove_url_pattern(&pattern);
                    render_url_patterns(&ed2);
                });
                row.add_suffix(&rm);
                patterns_box.append(&row);
            }
        },
    );

    rebuild_listbox(
        &ed.url_pattern_exceptions,
        &[
            ed.add_url_pattern_exception.upcast_ref(),
            ed.add_url_pattern.upcast_ref(),
            ed.add_site.upcast_ref(),
        ],
        |exc_box| {
            exc_box.set_visible(!exceptions.is_empty());
            for pattern in exceptions.iter().rev() {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(pattern).as_str())
                    .subtitle("Exception — overrides matching URL patterns")
                    .build();
                set_row_key(&row, pattern);
                row.add_prefix(&decorative_icon("emblem-ok-symbolic"));
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("Remove URL pattern exception {pattern}"),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(ed.draft.borrow().removable_url_pattern_exception(pattern));
                let (ed2, pattern) = (ed.clone(), pattern.clone());
                rm.connect_clicked(move |_| {
                    ed2.draft
                        .borrow_mut()
                        .remove_url_pattern_exception(&pattern);
                    render_url_patterns(&ed2);
                });
                row.add_suffix(&rm);
                exc_box.append(&row);
            }
        },
    );

    ed.refresh_usage_limit();
}

pub(in crate::editor) fn commit_pending_url_pattern(ed: &Rc<Editor>) -> bool {
    if !ed.add_url_pattern.is_sensitive() {
        return true;
    }
    let text = ed.add_url_pattern.text().trim().to_string();
    if text.is_empty() {
        return true;
    }
    match ed.draft.borrow_mut().add_url_pattern(&text) {
        Ok(()) => {
            ed.add_url_pattern.set_text("");
            ed.url_pattern_error.clear();
            render_url_patterns(ed);
            true
        }
        Err(e) => {
            ed.url_pattern_error.set(&e);
            false
        }
    }
}

pub(in crate::editor) fn commit_pending_url_pattern_exception(ed: &Rc<Editor>) -> bool {
    if !ed.add_url_pattern_exception.is_sensitive() {
        return true;
    }
    let text = ed.add_url_pattern_exception.text().trim().to_string();
    if text.is_empty() {
        return true;
    }
    match ed.draft.borrow_mut().add_url_pattern_exception(&text) {
        Ok(()) => {
            ed.add_url_pattern_exception.set_text("");
            ed.url_pattern_exception_error.clear();
            render_url_patterns(ed);
            true
        }
        Err(e) => {
            ed.url_pattern_exception_error.set(&e);
            false
        }
    }
}

pub(in crate::editor) fn build_url_pattern_group(ed: &Rc<Editor>) {
    let add_pattern = ed.add_url_pattern.clone();
    ed.url_pattern_error.clear_on_changed(&add_pattern);
    {
        let ed = ed.clone();
        add_pattern.connect_apply(move |_| {
            commit_pending_url_pattern(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_pattern.connect_entry_activated(move |_| {
            commit_pending_url_pattern(&ed);
        });
    }

    let add_exc = ed.add_url_pattern_exception.clone();
    ed.url_pattern_exception_error.clear_on_changed(&add_exc);
    {
        let ed = ed.clone();
        add_exc.connect_apply(move |_| {
            commit_pending_url_pattern_exception(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_exc.connect_entry_activated(move |_| {
            commit_pending_url_pattern_exception(&ed);
        });
    }

    ed.url_patterns_group.add(&add_pattern);
    ed.url_patterns_group.add(ed.url_pattern_error.widget());
    ed.url_patterns_group.add(&ed.url_patterns);
    ed.url_patterns_group.add(&add_exc);
    ed.url_patterns_group
        .add(ed.url_pattern_exception_error.widget());
    ed.url_patterns_group.add(&ed.url_pattern_exceptions);
    render_url_patterns(ed);
}

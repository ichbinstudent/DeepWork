//! Window title blocking controls for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::Capabilities;
use gtk::glib;

use super::platform_label;
use crate::editor::Editor;
use crate::util::{
    decorative_icon, icon_button_labeled, rebuild_listbox, set_control_name, set_row_key,
};

pub(crate) fn should_show_window_titles(caps: &Capabilities, rule_count: usize) -> bool {
    caps.window_titles || rule_count > 0
}

pub(super) fn window_title_group_description(caps: &Capabilities) -> String {
    if caps.window_titles {
        "Windows whose title matches are asked to close while the block is on. \
         Plain text matches anywhere in a title (case-insensitive); use * for wildcard patterns."
            .to_string()
    } else if caps.os == "Linux" {
        "Blocking by window title isn't available on Wayland sessions yet (supported on \
         Linux X11 and Windows). Existing rules are kept on this block."
            .to_string()
    } else {
        format!(
            "Blocking by window title isn't available on {} yet (supported on Windows and \
             Linux X11). Existing rules are kept on this block.",
            platform_label(caps)
        )
    }
}

pub(in crate::editor) fn render_window_titles(ed: &Rc<Editor>) {
    let list = ed.draft.borrow().config.window_titles.clone();
    let caps = ed.ctx.store.capabilities();
    let visible = should_show_window_titles(&caps, list.len());
    if !visible {
        if !ed.add_window_title.text().is_empty() {
            ed.add_window_title.set_text("");
        }
        ed.window_title_error.clear();
    }
    ed.window_titles_group
        .set_description(Some(&window_title_group_description(&caps)));
    ed.window_titles_group.set_title(&if list.is_empty() {
        "Window titles".to_string()
    } else {
        format!("Window titles ({})", list.len())
    });
    ed.add_window_title.set_sensitive(caps.window_titles);
    rebuild_listbox(
        &ed.window_titles,
        &[
            ed.add_window_title.upcast_ref(),
            ed.add_app.upcast_ref(),
            ed.add_site.upcast_ref(),
        ],
        |titles_box| {
            titles_box.set_visible(!list.is_empty());
            ed.window_titles_group.set_visible(visible);
            for pattern in list.iter().rev() {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(pattern).as_str())
                    .build();
                set_row_key(&row, pattern);
                row.add_prefix(&decorative_icon("window-new-symbolic"));
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("Remove window title {pattern}"),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(ed.draft.borrow().removable_window_title(pattern));
                let (ed2, pattern) = (ed.clone(), pattern.clone());
                rm.connect_clicked(move |_| {
                    ed2.draft.borrow_mut().remove_window_title(&pattern);
                    render_window_titles(&ed2);
                });
                row.add_suffix(&rm);
                titles_box.append(&row);
            }
        },
    );
    ed.refresh_usage_limit();
}

pub(in crate::editor) fn commit_pending_window_title(ed: &Rc<Editor>) -> bool {
    if !ed.add_window_title.is_sensitive() {
        return true;
    }
    let text = ed.add_window_title.text().trim().to_string();
    if text.is_empty() {
        return true;
    }
    let res = ed.draft.borrow_mut().add_window_title(&text);
    match res {
        Ok(()) => {
            ed.add_window_title.set_text("");
            ed.window_title_error.clear();
            render_window_titles(ed);
            true
        }
        Err(e) => {
            ed.window_title_error.set(&e);
            false
        }
    }
}

pub(in crate::editor) fn build_window_title_group(ed: &Rc<Editor>, caps: &Capabilities) {
    let add_window_title = ed.add_window_title.clone();
    add_window_title.set_sensitive(caps.window_titles);
    ed.window_title_error.clear_on_changed(&add_window_title);
    {
        let ed = ed.clone();
        add_window_title.connect_apply(move |_| {
            commit_pending_window_title(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_window_title.connect_entry_activated(move |_| {
            commit_pending_window_title(&ed);
        });
    }
    ed.window_titles_group.add(&add_window_title);
    ed.window_titles_group.add(ed.window_title_error.widget());
    ed.window_titles_group.add(&ed.window_titles);
    render_window_titles(ed);
}

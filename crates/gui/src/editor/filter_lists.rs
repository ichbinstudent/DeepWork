//! Filter list controls for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::lists;
use gtk::glib;

use super::Editor;
use super::blocking_rules::update_exceptions_visibility;
use crate::apps::{self, AppEntry};
use crate::dialogs;
use crate::util::{
    decorative_icon, icon_button_labeled, list_summary, rebuild_listbox, set_control_name,
    set_row_key,
};

fn list_app_names_for(
    l: &lists::FilterList,
    os: lists::TargetOs,
    installed: &[AppEntry],
) -> Vec<String> {
    l.apps_for(os)
        .map(|a| apps::describe_list_app(a, installed))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(super) fn render_lists(ed: &Rc<Editor>) {
    let ids = ed.draft.borrow().config.lists.clone();
    ed.lists_group.set_title(&if ids.is_empty() {
        "Filter lists".to_string()
    } else {
        format!("Filter lists ({})", ids.len())
    });
    rebuild_listbox(&ed.lists, &[ed.add_lists.upcast_ref()], |lists_box| {
        for id in &ids {
            let Some(l) = lists::get(id) else { continue };
            let row = adw::ExpanderRow::builder()
                .title(glib::markup_escape_text(l.name).as_str())
                .subtitle(list_summary(l))
                .build();
            set_row_key(&row, id);
            row.add_prefix(&decorative_icon(l.icon));
            let rm = icon_button_labeled(
                "user-trash-symbolic",
                "Remove list",
                &format!("Remove filter list {}", l.name),
            );
            set_control_name(&rm, "remove");
            rm.set_sensitive(
                !ed.draft.borrow().locked || !ed.draft.borrow().original.lists.contains(id),
            );
            let (ed2, id2) = (ed.clone(), id.clone());
            rm.connect_clicked(move |_| {
                ed2.draft.borrow_mut().config.lists.retain(|x| *x != id2);
                render_lists(&ed2);
            });
            row.add_suffix(&rm);
            if !l.websites.is_empty() {
                let r = adw::ActionRow::builder()
                    .title("Websites")
                    .subtitle(l.websites.join(", "))
                    .subtitle_selectable(true)
                    .build();
                row.add_row(&r);
            }
            let names = list_app_names_for(l, lists::TargetOs::current(), &ed.installed.borrow());
            if !names.is_empty() {
                let r = adw::ActionRow::builder()
                    .title("Applications")
                    .subtitle(glib::markup_escape_text(&names.join(", ")).as_str())
                    .subtitle_selectable(true)
                    .build();
                row.add_row(&r);
            }
            lists_box.append(&row);
        }
    });
    update_exceptions_visibility(ed);
}

pub(super) fn build_lists_group(ed: &Rc<Editor>) {
    let add_lists = ed.add_lists.clone();
    add_lists.add_css_class("flat");
    {
        let ed = ed.clone();
        add_lists.connect_clicked(move |_| {
            let fixed = if ed.draft.borrow().locked {
                ed.draft.borrow().original.lists.clone()
            } else {
                vec![]
            };
            let ed2 = ed.clone();
            dialogs::choose_lists(
                &ed.ctx,
                ed.draft.borrow().config.lists.clone(),
                fixed,
                move |chosen| {
                    ed2.draft.borrow_mut().config.lists = chosen;
                    render_lists(&ed2);
                },
            );
        });
    }
    ed.lists_group.set_header_suffix(Some(&add_lists));
    ed.lists.set_placeholder(Some(
        &gtk::Label::builder()
            .label("Add ready-made lists like social media, chat apps or games.")
            .wrap(true)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["muted-text"])
            .build(),
    ));
    ed.lists.set_margin_top(0);
    ed.lists_group.add(&ed.lists);
}

#[cfg(test)]
mod tests;

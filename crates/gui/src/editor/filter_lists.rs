//! Filter list controls for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::lists;
use gtk::glib;

use super::Editor;
use super::blocking_rules::update_visibility;
use super::draft::Rules;
use crate::apps::{self, AppEntry};
use crate::dialogs;
use crate::util::{
    Margins, decorative_icon, icon_button_labeled, list_summary, plural, rebuild_listbox,
    set_control_name, set_row_key,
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

/// The row of a list, without what's in it.
fn list_row(ed: &Rc<Editor>, id: &str, name: &str, kind: &str, icon: &str) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder()
        .title(glib::markup_escape_text(name))
        .build();
    set_row_key(&row, id);
    row.add_prefix(&decorative_icon(icon));
    let remove = icon_button_labeled(
        "user-trash-symbolic",
        "Remove list",
        &format!("Remove {kind} list {name}"),
    );
    set_control_name(&remove, "remove");
    let is_fixed = {
        let draft = ed.draft.borrow();
        draft.locked && draft.original.lists.iter().any(|list| list == id)
    };
    remove.set_sensitive(!is_fixed);
    remove.connect_clicked(with!([ed, id = id.to_string()], move |_| {
        ed.draft
            .borrow_mut()
            .config
            .lists
            .retain(|list| *list != id);
        render_lists(&ed);
    }));
    row.add_suffix(&remove);
    row
}

pub(super) fn render_lists(ed: &Rc<Editor>) {
    let ids = ed.draft.borrow().config.lists.clone();
    ed.lists_group.set_title(&match ids.len() {
        0 => "Filter lists".to_string(),
        count => format!("Filter lists ({count})"),
    });
    let add_details = |row: &adw::ExpanderRow, title: &str, items: String| {
        if !items.is_empty() {
            let items = glib::markup_escape_text(&items);
            let details = adw::ActionRow::builder().title(title).subtitle(items);
            row.add_row(&details.subtitle_selectable(true).build());
        }
    };
    let custom_lists = ed.ctx.store.custom_lists();
    rebuild_listbox(&ed.lists, &widgets![ed.add_lists], |lists_box| {
        for id in &ids {
            let row = if let Some(list) = lists::get(id) {
                let row = list_row(ed, id, list.name, "filter", list.icon);
                row.set_subtitle(&list_summary(list));
                add_details(&row, "Websites", list.websites.join(", "));
                let os = lists::TargetOs::current();
                let apps = list_app_names_for(list, os, &ed.installed.borrow());
                add_details(&row, "Applications", apps.join(", "));
                row
            } else if let Some(list) = custom_lists.iter().find(|list| list.id == *id) {
                let row = list_row(ed, id, &list.name, "custom", "folder-documents-symbolic");
                let count = plural(list.websites.len(), "website", "websites");
                let subtitle = list
                    .source_url
                    .iter()
                    .fold(count, |text, url| format!("{text} · {url}"));
                row.set_subtitle(&glib::markup_escape_text(&subtitle));
                let changed = Rc::new(weak!([ed], || render_lists(&ed)));
                for button in dialogs::custom_list_buttons(&ed.ctx, list, changed) {
                    row.add_suffix(&button);
                }
                let shown = list.websites.len().min(50);
                let mut websites = list.websites[..shown].join(", ");
                if list.websites.len() > shown {
                    websites += &format!(" … (+{} more)", list.websites.len() - shown);
                }
                add_details(&row, "Websites", websites);
                row
            } else {
                continue;
            };
            lists_box.append(&row);
        }
    });
    update_visibility(ed, Rules::Exceptions);
    ed.refresh_usage_limit();
}

pub(super) fn build_lists_group(ed: &Rc<Editor>) {
    let add_lists = ed.add_lists.clone();
    add_lists.add_css_class("flat");
    add_lists.connect_clicked(with!([ed], move |_| {
        // The dialog takes the focus from a number that is still being typed, which changes the
        // draft.
        let (chosen, fixed) = {
            let draft = ed.draft.borrow();
            let fixed = draft.locked.then(|| draft.original.lists.clone());
            (draft.config.lists.clone(), fixed.unwrap_or_default())
        };
        dialogs::choose_lists(
            &ed.ctx,
            chosen,
            fixed,
            with!([ed], move |chosen| {
                ed.draft.borrow_mut().config.lists = chosen;
                render_lists(&ed);
            }),
        );
    }));
    ed.lists_group.set_header_suffix(Some(&add_lists));
    ed.lists.set_placeholder(Some(
        &gtk::Label::builder()
            .label("Add ready-made lists (social media, chat apps, games) or reusable custom website lists.")
            .wrap(true)
            .margins(18, 12)
            .css_classes(["muted-text"])
            .build(),
    ));
    ed.lists.set_margin_top(0);
    ed.lists_group.add(&ed.lists);
}

#[cfg(test)]
mod tests;

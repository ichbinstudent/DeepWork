//! Application blocking and allowlist controls for the block editor.

use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::AppMode;
use deepwork_core::protocol::Capabilities;
use gtk::glib;

use crate::apps;
use crate::dialogs;
use crate::editor::Editor;
use crate::util::{
    decorative_gicon, icon_button_labeled, rebuild_listbox, row_key, set_control_name, set_row_key,
};

pub(super) const LINUX_ALLOW_TOGGLE_FALLBACK_ERROR: &str = "This app can't be allowed on Linux. Only system-installed apps, system Flatpaks, and Snaps can be verified for allow-only mode.";

fn apps_group_title(mode: AppMode, count: usize) -> String {
    let title = match mode {
        AppMode::Block => "Applications",
        AppMode::Allow => "Allowed applications",
    };
    if count == 0 {
        title.to_string()
    } else {
        format!("{title} ({count})")
    }
}

fn build_app_row(
    ed: &Rc<Editor>,
    rule: &str,
    removable: bool,
    installed: &[apps::AppEntry],
    index: &apps::AppRuleIndex,
) -> adw::ActionRow {
    let (name, icon) = index.describe_rule(rule, installed);
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&name).as_str())
        .build();
    set_row_key(&row, rule);
    if name != *rule {
        row.set_subtitle(&glib::markup_escape_text(rule));
    }
    row.add_prefix(&decorative_gicon(
        icon.as_ref(),
        "application-x-executable-symbolic",
        24,
    ));
    let rm = icon_button_labeled(
        "user-trash-symbolic",
        "Remove",
        &format!("Remove app {name}"),
    );
    set_control_name(&rm, "remove");
    rm.set_sensitive(removable);
    let (ed2, rule_owned) = (ed.clone(), rule.to_string());
    rm.connect_clicked(move |_| {
        ed2.draft.borrow_mut().remove_app(&rule_owned);
        render_apps(&ed2);
    });
    row.add_suffix(&rm);
    row
}

fn listbox_row_count(list: &gtk::ListBox) -> usize {
    let mut count = 0;
    let mut child = list.first_child();
    while let Some(c) = child {
        if c.is::<gtk::ListBoxRow>() {
            count += 1;
        }
        child = c.next_sibling();
    }
    count
}

fn remove_app_rows_by_key(list: &gtk::ListBox, removed: &[String]) {
    let removed_set: HashSet<&str> = removed.iter().map(String::as_str).collect();
    let mut to_remove = Vec::with_capacity(removed_set.len());
    let mut child = list.first_child();
    while let Some(c) = child {
        let next = c.next_sibling();
        if let Ok(row) = c.downcast::<gtk::ListBoxRow>()
            && row_key(&row).is_some_and(|k| removed_set.contains(k.as_str()))
        {
            to_remove.push(row);
            if to_remove.len() == removed_set.len() {
                break;
            }
        }
        child = next;
    }
    for row in to_remove {
        list.remove(&row);
    }
}

fn sync_app_rows_incremental(
    ed: &Rc<Editor>,
    mode: AppMode,
    added: &[String],
    removed: &[String],
    expected_total: usize,
) {
    if !added.is_empty() {
        let installed = ed.installed.borrow();
        let installed_index = ed.installed_index.borrow();
        let draft = ed.draft.borrow();
        for rule in added {
            let row = build_app_row(
                ed,
                rule,
                draft.removable_app(rule),
                &installed,
                &installed_index,
            );
            ed.apps.prepend(&row);
        }
    }
    if !removed.is_empty() {
        remove_app_rows_by_key(&ed.apps, removed);
    }
    ed.apps.set_visible(expected_total > 0);
    ed.apps_group
        .set_title(&apps_group_title(mode, expected_total));
    if listbox_row_count(&ed.apps) != expected_total {
        render_apps(ed);
    } else {
        ed.refresh_usage_limit();
    }
}

pub(super) fn apps_group_description(mode: AppMode, caps: &Capabilities) -> String {
    match mode {
        AppMode::Block => "Closed as soon as they start while the block is on.".to_string(),
        AppMode::Allow if caps.app_allowlist => if cfg!(target_os = "linux") {
            "Every other app is closed while the block is on. On Linux, only system-installed \
             apps, system Flatpaks, and Snaps can be allowed; apps installed only for your \
             user account cannot be added. Your desktop and system services keep running; \
             apps of filter lists stay blocked."
        } else {
            "Every other app is closed while the block is on. Your desktop and system \
             services keep running; apps of filter lists stay blocked."
        }
        .to_string(),
        AppMode::Allow => format!(
            "Blocking all apps except these isn't available on {} yet. \
             Apps of filter lists are still blocked.",
            caps.os
        ),
    }
}

pub(in crate::editor) fn render_apps(ed: &Rc<Editor>) {
    let (list, mode, can_add) = {
        let draft = ed.draft.borrow();
        (
            draft.config.apps.clone(),
            draft.config.app_mode,
            draft.can_add_apps(),
        )
    };
    let caps = ed.ctx.store.capabilities();
    let description = apps_group_description(mode, &caps);
    let add = match mode {
        AppMode::Block => "Add by process name, e.g. steam",
        AppMode::Allow if caps.app_allowlist => {
            if cfg!(target_os = "linux") {
                "Allow by path or sandbox ID, e.g. /usr/bin/firefox, flatpak:org.mozilla.firefox"
            } else {
                "Allow by process name, e.g. heptabase"
            }
        }
        AppMode::Allow => "Allow by process name, e.g. heptabase",
    };
    if ed.apps_group.is_sensitive() {
        ed.apps_group.set_description(Some(&description));
    }
    ed.add_app.set_title(add);
    ed.add_app.set_sensitive(can_add);
    ed.choose_app.set_sensitive(can_add);
    ed.apps_group.set_title(&apps_group_title(mode, list.len()));
    let installed = ed.installed.borrow();
    let installed_index = ed.installed_index.borrow();
    let draft = ed.draft.borrow();
    rebuild_listbox(
        &ed.apps,
        &[ed.add_app.upcast_ref(), ed.choose_app.upcast_ref()],
        |apps_box| {
            apps_box.set_visible(!list.is_empty());
            for rule in list.iter().rev() {
                let row = build_app_row(
                    ed,
                    rule,
                    draft.removable_app(rule),
                    &installed,
                    &installed_index,
                );
                apps_box.append(&row);
            }
        },
    );
    drop(draft);
    ed.refresh_usage_limit();
}

pub(in crate::editor) fn commit_pending_app(ed: &Rc<Editor>) -> bool {
    let text = ed.add_app.text().trim().to_string();
    if text.is_empty() {
        return true;
    }
    #[cfg(target_os = "linux")]
    let text = {
        let allow_mode = ed.draft.borrow().config.app_mode == AppMode::Allow;
        if allow_mode {
            match deepwork_core::model::resolve_linux_allow_rule(&text) {
                Ok(canonical) => canonical,
                Err(e) => {
                    ed.app_error.set(&e.0);
                    return false;
                }
            }
        } else {
            text
        }
    };
    let res = ed.draft.borrow_mut().add_apps(&[text]);
    match res {
        Ok(()) => {
            ed.add_app.set_text("");
            ed.app_error.clear();
            render_apps(ed);
            true
        }
        Err(e) => {
            ed.app_error.set(&e);
            false
        }
    }
}

fn add_chosen_app(
    ed: &Editor,
    mode: AppMode,
    entry: &apps::AppEntry,
) -> Result<Vec<String>, String> {
    let before_len = ed.draft.borrow().config.apps.len();
    let add_res = if cfg!(target_os = "linux") && mode == AppMode::Allow {
        match &entry.allow_path {
            Some(path) => ed.draft.borrow_mut().add_apps(std::slice::from_ref(path)),
            None => Err(LINUX_ALLOW_TOGGLE_FALLBACK_ERROR.into()),
        }
    } else {
        ed.draft.borrow_mut().add_apps(&entry.rules)
    };
    add_res.map(|()| ed.draft.borrow().config.apps[before_len..].to_vec())
}

fn remove_chosen_app(ed: &Editor, mode: AppMode, entry: &apps::AppEntry) -> Vec<String> {
    if cfg!(target_os = "linux") && mode == AppMode::Allow {
        entry
            .allow_path
            .as_ref()
            .map(|path| {
                ed.draft
                    .borrow_mut()
                    .remove_apps(std::slice::from_ref(path))
            })
            .unwrap_or_default()
    } else {
        ed.draft.borrow_mut().remove_apps(&entry.rules)
    }
}

fn toggle_chosen_app(
    ed: &Rc<Editor>,
    mode: AppMode,
    entry: &apps::AppEntry,
    active: bool,
) -> Result<Vec<String>, String> {
    let (added, removed) = if active {
        (add_chosen_app(ed, mode, entry)?, Vec::new())
    } else {
        (Vec::new(), remove_chosen_app(ed, mode, entry))
    };
    ed.app_error.clear();
    let (after_len, updated) = {
        let draft = ed.draft.borrow();
        (draft.config.apps.len(), draft.config.apps.clone())
    };
    sync_app_rows_incremental(ed, mode, &added, &removed, after_len);
    Ok(updated)
}

fn open_app_chooser(ed: &Rc<Editor>) {
    let (mode, selected, fixed) = {
        let draft = ed.draft.borrow();
        let fixed = if draft.locked && draft.original.app_mode == AppMode::Block {
            draft.original.apps.clone()
        } else {
            vec![]
        };
        (draft.config.app_mode, draft.config.apps.clone(), fixed)
    };
    if ed.installed.borrow().is_empty()
        && let Some(cached) = apps::cached_installed()
    {
        ed.set_installed(apps::resolve_installed(cached));
    }
    let ed2 = ed.clone();
    let installed = ed.installed.borrow();
    dialogs::choose_app(
        &ed.ctx,
        &installed,
        mode,
        selected,
        fixed,
        move |entry, active| toggle_chosen_app(&ed2, mode, entry, active),
    );
}

pub(in crate::editor) fn build_app_group(ed: &Rc<Editor>, caps: &Capabilities) {
    let (mode, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.app_mode, draft.locked)
    };
    let allow_only = adw::SwitchRow::builder()
        .title("Block all apps except these")
        .subtitle(if caps.app_allowlist {
            "Only the apps on the list may run".to_string()
        } else {
            format!(
                "Isn't available on {} yet — turn off to block specific apps instead",
                caps.os
            )
        })
        .active(mode == AppMode::Allow)
        .sensitive(!locked && (caps.app_allowlist || mode == AppMode::Allow))
        .visible(caps.app_allowlist || mode == AppMode::Allow)
        .build();
    {
        let ed = ed.clone();
        allow_only.connect_active_notify(move |row| {
            let mode = if row.is_active() {
                AppMode::Allow
            } else {
                AppMode::Block
            };
            let mut pending = ed.add_app.text().to_string();
            let changed = ed.draft.borrow_mut().set_app_mode(mode, &mut pending);
            if changed {
                ed.add_app.set_text(&pending);
                ed.app_error.clear();
                render_apps(&ed);
            }
        });
    }
    ed.apps_group.add(&allow_only);
    let add_app = ed.add_app.clone();
    ed.app_error.clear_on_changed(&add_app);
    let choose = ed.choose_app.clone();
    choose.add_css_class("flat");
    {
        let ed = ed.clone();
        choose.connect_clicked(move |_| open_app_chooser(&ed));
    }
    ed.apps_group.set_header_suffix(Some(&choose));
    {
        let ed = ed.clone();
        add_app.connect_apply(move |_| {
            commit_pending_app(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_app.connect_entry_activated(move |_| {
            commit_pending_app(&ed);
        });
    }
    ed.apps_group.add(&add_app);
    ed.apps_group.add(ed.app_error.widget());
    ed.apps_group.add(&ed.apps);
    render_apps(ed);
}

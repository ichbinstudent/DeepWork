//! Application blocking and allowlist controls for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::AppMode;
use deepwork_core::protocol::Capabilities;

use crate::apps;
use crate::dialogs;
use crate::editor::Editor;
use crate::util::{
    decorative_gicon, glib_escape, icon_button_labeled, list_rows, rebuild_listbox, row_key,
    set_control_name, set_row_key,
};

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

fn build_app_row(ed: &Rc<Editor>, rule: &str) -> adw::ActionRow {
    let (name, icon) = apps::describe_rule(rule, &ed.installed.borrow());
    let row = adw::ActionRow::builder().title(glib_escape(&name)).build();
    set_row_key(&row, rule);
    if name != rule {
        row.set_subtitle(&glib_escape(rule));
    }
    row.add_prefix(&decorative_gicon(
        icon.as_ref(),
        "application-x-executable-symbolic",
        24,
    ));
    let remove = format!("Remove app {name}");
    let remove = icon_button_labeled("user-trash-symbolic", "Remove", &remove);
    set_control_name(&remove, "remove");
    remove.set_sensitive(ed.draft.borrow().removable_app(rule));
    remove.connect_clicked(with!([ed, rule = rule.to_string()], move |_| {
        ed.draft.borrow_mut().remove_app(&rule);
        render_apps(&ed);
    }));
    row.add_suffix(&remove);
    row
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
    rebuild_listbox(&ed.apps, &widgets![ed.add_app, ed.choose_app], |rows| {
        rows.set_visible(!list.is_empty());
        for rule in list.iter().rev() {
            rows.append(&build_app_row(ed, rule));
        }
    });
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

/// Changes only the rows of `rules`, because there can be many others.
fn toggle_app(ed: &Rc<Editor>, rules: &[String], add: bool) -> Result<Vec<String>, String> {
    let before = ed.draft.borrow().config.apps.len();
    let removed = if add {
        ed.draft.borrow_mut().add_apps(rules)?;
        vec![]
    } else {
        ed.draft.borrow_mut().remove_apps(rules)
    };
    ed.app_error.clear();
    let (mode, apps) = {
        let config = &ed.draft.borrow().config;
        (config.app_mode, config.apps.clone())
    };
    for rule in apps.iter().skip(before) {
        ed.apps.prepend(&build_app_row(ed, rule));
    }
    let is_removed = |row: &gtk::ListBoxRow| row_key(row).is_some_and(|k| removed.contains(&k));
    let rows: Vec<_> = list_rows(&ed.apps).filter(is_removed).collect();
    rows.iter().for_each(|row| ed.apps.remove(row));
    ed.apps.set_visible(!apps.is_empty());
    ed.apps_group.set_title(&apps_group_title(mode, apps.len()));
    ed.refresh_usage_limit();
    Ok(apps)
}

fn open_app_chooser(ed: &Rc<Editor>) {
    if ed.installed.borrow().is_empty()
        && let Some(cached) = apps::cached_installed()
    {
        ed.set_installed(apps::resolve_installed(cached));
    }
    let draft = ed.draft.borrow();
    let is_fixed = draft.locked && draft.original.app_mode == AppMode::Block;
    let fixed: &[_] = if is_fixed { &draft.original.apps } else { &[] };
    dialogs::choose_app(
        &ed.ctx,
        &ed.installed.borrow(),
        None,
        draft.config.app_mode,
        [&draft.config.apps, fixed],
        with!([ed], move |rules, add| toggle_app(&ed, rules, add)),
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
    allow_only.connect_active_notify(with!([ed], move |row| {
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
    }));
    ed.apps_group.add(&allow_only);
    let add_app = ed.add_app.clone();
    ed.app_error.clear_on_changed(&add_app);
    let choose = ed.choose_app.clone();
    choose.add_css_class("flat");
    choose.connect_clicked(with!([ed], move |_| open_app_chooser(&ed)));
    ed.apps_group.set_header_suffix(Some(&choose));
    add_app.connect_apply(with!([ed], move |_| {
        commit_pending_app(&ed);
    }));
    add_app.connect_entry_activated(with!([ed], move |_| {
        commit_pending_app(&ed);
    }));
    ed.apps_group.add(&add_app);
    ed.apps_group.add(ed.app_error.widget());
    ed.apps_group.add(&ed.apps);
    render_apps(ed);
}

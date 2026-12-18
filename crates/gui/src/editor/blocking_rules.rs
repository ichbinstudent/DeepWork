//! Website and application controls for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::lists;
use deepwork_core::model::{AppMode, MAX_WEBSITES};
use deepwork_core::protocol::Capabilities;
use gtk::{gio, glib};

use super::Editor;
use crate::apps;
use crate::dialogs;
use crate::util::{
    FormError, decorative_icon, icon_button_labeled, plural, rebuild_listbox, set_control_name,
    set_row_key,
};

fn render_sites(ed: &Rc<Editor>) {
    const MAX_ROWS: usize = 100;
    let (total, locked, visible) = {
        let draft = ed.draft.borrow();
        let total = draft.config.websites.len();
        let visible: Vec<_> = draft
            .config
            .websites
            .iter()
            .rev()
            .take(MAX_ROWS)
            .map(|site| (site.clone(), draft.removable_site(site)))
            .collect();
        (total, draft.locked, visible)
    };
    ed.sites_group.set_title(&if total == 0 {
        "Websites".to_string()
    } else {
        format!("Websites ({total})")
    });
    rebuild_listbox(&ed.sites, &[ed.add_site.upcast_ref()], |sites_box| {
        sites_box.set_visible(total > 0);
        for (site, removable) in visible {
            let row = adw::ActionRow::builder().title(site.as_str()).build();
            set_row_key(&row, &site);
            row.add_prefix(&decorative_icon("dw-globe-symbolic"));
            let rm = icon_button_labeled(
                "user-trash-symbolic",
                "Remove",
                &format!("Remove website {site}"),
            );
            set_control_name(&rm, "remove");
            rm.set_sensitive(removable);
            let ed2 = ed.clone();
            rm.connect_clicked(move |_| {
                ed2.draft.borrow_mut().remove_site(&site);
                render_sites(&ed2);
            });
            row.add_suffix(&rm);
            sites_box.append(&row);
        }
        if total > MAX_ROWS {
            let more = adw::ActionRow::builder()
                .title(format!("…and {} more", total - MAX_ROWS))
                .build();
            set_row_key(&more, "__more__");
            more.add_css_class("muted-text");
            sites_box.append(&more);
        }
        if total > 10 && !locked {
            let clear = adw::ButtonRow::builder()
                .title("Remove All Websites")
                .start_icon_name("edit-clear-all-symbolic")
                .build();
            set_row_key(&clear, "__clear__");
            clear.add_css_class("destructive-action");
            let ed2 = ed.clone();
            clear.connect_activated(move |_| {
                let count = ed2.draft.borrow().config.websites.len();
                let d = adw::AlertDialog::new(
                    Some("Remove all websites?"),
                    Some(&format!(
                        "This will remove {} from this block. You can still cancel by leaving \
                         the editor without saving.",
                        plural(count, "website", "websites")
                    )),
                );
                d.add_response("cancel", "Cancel");
                d.add_response("remove", "Remove All");
                d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
                d.set_default_response(Some("cancel"));
                d.set_close_response("cancel");
                let ed3 = ed2.clone();
                d.connect_response(None, move |_, r| {
                    if r == "remove" {
                        ed3.draft.borrow_mut().clear_sites();
                        render_sites(&ed3);
                    }
                });
                d.present(Some(&ed2.ctx.window));
            });
            sites_box.append(&clear);
        }
    });
}

fn import_sites(ed: &Rc<Editor>) {
    let lists_filter = gtk::FileFilter::new();
    lists_filter.set_name(Some("Domain lists"));
    lists_filter.add_mime_type("text/plain");
    lists_filter.add_pattern("hosts*");
    lists_filter.add_pattern("*.txt");
    lists_filter.add_pattern("*.list");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&lists_filter);
    filters.append(&all);
    let dialog = gtk::FileDialog::builder()
        .title("Import Websites")
        .modal(true)
        .filters(&filters)
        .build();
    let ed = ed.clone();
    dialog.open(
        Some(&ed.ctx.window.clone()),
        gio::Cancellable::NONE,
        move |res| {
            let Ok(file) = res else { return };
            let bytes = match file.load_contents(gio::Cancellable::NONE) {
                Ok((bytes, _)) => bytes,
                Err(e) => return ed.ctx.toast(&format!("Couldn't read the file: {e}")),
            };
            let (domains, skipped) = lists::parse_domain_list(&String::from_utf8_lossy(&bytes));
            let added = ed.draft.borrow_mut().import_sites(domains);
            render_sites(&ed);
            let mut msg = format!("Imported {}", plural(added.0, "website", "websites"));
            if added.1 > 0 {
                msg.push_str(&format!(", {} over the limit of {MAX_WEBSITES}", added.1));
            }
            if skipped > 0 {
                msg.push_str(&format!(", skipped {}", plural(skipped, "line", "lines")));
            }
            msg.push_str(". Save to apply.");
            ed.ctx.toast(&msg);
        },
    );
}

fn render_apps(ed: &Rc<Editor>) {
    let (list, mode) = {
        let draft = ed.draft.borrow();
        (draft.config.apps.clone(), draft.config.app_mode)
    };
    let caps = ed.ctx.store.capabilities();
    let (title, description, add) = match mode {
        AppMode::Block => (
            "Applications",
            "Closed as soon as they start while the block is on.".to_string(),
            "Add by process name, e.g. steam",
        ),
        AppMode::Allow if caps.app_allowlist => (
            "Allowed applications",
            if cfg!(target_os = "linux") {
                "Every other app is closed while the block is on. On Linux, allowed apps \
                 must be root-owned system executables (symlinks resolve automatically; \
                 Flatpak and user-installed apps cannot be added). Your desktop and system \
                 services keep running; apps of filter lists stay blocked."
            } else {
                "Every other app is closed while the block is on. Your desktop and system \
                 services keep running; apps of filter lists stay blocked."
            }
            .to_string(),
            if cfg!(target_os = "linux") {
                "Allow by executable path, e.g. /usr/bin/firefox"
            } else {
                "Allow by process name, e.g. heptabase"
            },
        ),
        AppMode::Allow => (
            "Allowed applications",
            format!(
                "Blocking all apps except these isn't available on {} yet. \
                 Apps of filter lists are still blocked.",
                caps.os
            ),
            "Allow by process name, e.g. heptabase",
        ),
    };
    if ed.apps_group.is_sensitive() {
        ed.apps_group.set_description(Some(&description));
    }
    ed.add_app.set_title(add);
    ed.add_app.set_sensitive(ed.draft.borrow().can_add_apps());
    ed.choose_app
        .set_sensitive(ed.draft.borrow().can_add_apps());
    ed.apps_group.set_title(&if list.is_empty() {
        title.to_string()
    } else {
        format!("{title} ({})", list.len())
    });
    rebuild_listbox(
        &ed.apps,
        &[ed.add_app.upcast_ref(), ed.choose_app.upcast_ref()],
        |apps_box| {
            apps_box.set_visible(!list.is_empty());
            for rule in list.iter().rev() {
                let (name, icon) = apps::describe_rule(rule, &ed.installed);
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&name).as_str())
                    .build();
                set_row_key(&row, rule);
                if name != *rule {
                    row.set_subtitle(&glib::markup_escape_text(rule));
                }
                let img = match icon {
                    Some(i) => gtk::Image::from_gicon(&i),
                    None => gtk::Image::from_icon_name("application-x-executable-symbolic"),
                };
                img.set_pixel_size(24);
                row.add_prefix(&img);
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("Remove app {name}"),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(ed.draft.borrow().removable_app(rule));
                let (ed2, rule) = (ed.clone(), rule.clone());
                rm.connect_clicked(move |_| {
                    ed2.draft.borrow_mut().remove_app(&rule);
                    render_apps(&ed2);
                });
                row.add_suffix(&rm);
                apps_box.append(&row);
            }
        },
    );
}

pub(super) fn build_website_group(ed: &Rc<Editor>) {
    let add_site = ed.add_site.clone();
    let site_error = FormError::new(&add_site);
    site_error.clear_on_changed(&add_site);
    let import = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .label("Import…")
                .icon_name("document-open-symbolic")
                .build(),
        )
        .tooltip_text("Import websites from a text, hosts or adblock list")
        .build();
    import.add_css_class("flat");
    {
        let ed = ed.clone();
        import.connect_clicked(move |_| import_sites(&ed));
    }
    ed.sites_group.set_header_suffix(Some(&import));
    let on_add_site = {
        let (ed, site_error) = (ed.clone(), site_error.clone());
        move |row: &adw::EntryRow| {
            let text = row.text().to_string();
            if text.trim().is_empty() {
                return;
            }
            let result = ed.draft.borrow_mut().add_sites(&text);
            match result {
                Ok(_) => {
                    row.set_text("");
                    site_error.clear();
                    render_sites(&ed);
                }
                Err(e) => {
                    site_error.set(&e);
                }
            }
        }
    };
    {
        let f = on_add_site.clone();
        add_site.connect_apply(move |r| f(r));
    }
    add_site.connect_entry_activated(move |r| on_add_site(r));
    ed.sites_group.add(&add_site);
    ed.sites_group.add(site_error.widget());
    ed.sites_group.add(&ed.sites);
    render_sites(ed);
}

pub(super) fn build_app_group(ed: &Rc<Editor>, caps: &Capabilities) {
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
            if ed.draft.borrow_mut().set_app_mode(mode) {
                render_apps(&ed);
            }
        });
    }
    ed.apps_group.add(&allow_only);
    let add_app = ed.add_app.clone();
    let app_error = FormError::new(&add_app);
    app_error.clear_on_changed(&add_app);
    let choose = ed.choose_app.clone();
    choose.add_css_class("flat");
    {
        let (ed, app_error) = (ed.clone(), app_error.clone());
        choose.connect_clicked(move |_| {
            let mode = ed.draft.borrow().config.app_mode;
            let (ed2, app_error) = (ed.clone(), app_error.clone());
            dialogs::choose_app(&ed.ctx, &ed.installed, mode, move |entry| {
                let result = if cfg!(target_os = "linux") && mode == AppMode::Allow {
                    match &entry.allow_path {
                        Some(path) => ed2.draft.borrow_mut().add_apps(std::slice::from_ref(path)),
                        None => Err(
                            "Allow-only mode on Linux requires a root-owned system executable."
                                .into(),
                        ),
                    }
                } else {
                    ed2.draft.borrow_mut().add_apps(&entry.rules)
                };
                match result {
                    Ok(_) => {
                        app_error.clear();
                        render_apps(&ed2);
                    }
                    Err(e) => app_error.set(&e),
                }
            });
        });
    }
    ed.apps_group.set_header_suffix(Some(&choose));
    let on_add_app = {
        let (ed, app_error) = (ed.clone(), app_error.clone());
        move |row: &adw::EntryRow| {
            let text = row.text().trim().to_string();
            if text.is_empty() {
                return;
            }
            #[cfg(target_os = "linux")]
            let text = {
                let allow_mode = ed.draft.borrow().config.app_mode == AppMode::Allow;
                if allow_mode {
                    match deepwork_core::model::resolve_linux_allow_path(&text) {
                        Ok(canonical) => canonical,
                        Err(e) => {
                            app_error.set(&e.0);
                            return;
                        }
                    }
                } else {
                    text
                }
            };
            let result = ed.draft.borrow_mut().add_apps(&[text]);
            match result {
                Ok(_) => {
                    row.set_text("");
                    app_error.clear();
                    render_apps(&ed);
                }
                Err(e) => {
                    app_error.set(&e);
                }
            }
        }
    };
    {
        let f = on_add_app.clone();
        add_app.connect_apply(move |r| f(r));
    }
    add_app.connect_entry_activated(move |r| on_add_app(r));
    ed.apps_group.add(&add_app);
    ed.apps_group.add(app_error.widget());
    ed.apps_group.add(&ed.apps);
    render_apps(ed);
}

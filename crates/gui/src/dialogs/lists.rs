use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::lists::{
    LISTS, fetch_remote_domain_list, parse_domain_list, validate_remote_list_url,
};
use deepwork_core::model::{CustomList, MAX_WEBSITES};
use deepwork_core::protocol::{BlockStatus, ErrorCode};
use gtk::glib;

use super::{dialog_shell, explain};
use crate::util::{
    decorative_icon, glib_escape, icon_button_labeled, plural, present_alert_dialog_with_focus,
    present_dialog_with_focus,
};
use crate::window::Ctx;

pub(super) struct TruncatedDomains {
    pub(super) domains: Vec<String>,
    pub(super) truncated: usize,
}

pub(super) fn truncate_fetched_domains(mut domains: Vec<String>) -> TruncatedDomains {
    let total = domains.len();
    let truncated = total.saturating_sub(MAX_WEBSITES);
    if total > MAX_WEBSITES {
        domains.truncate(MAX_WEBSITES);
    }
    TruncatedDomains { domains, truncated }
}

pub(super) fn format_refresh_toast(
    name: &str,
    kept: usize,
    truncated: usize,
    skipped: usize,
) -> String {
    let mut details = vec![plural(kept, "website", "websites")];
    if truncated > 0 {
        details.push(format!("{truncated} over limit of {MAX_WEBSITES}"));
    }
    if skipped > 0 {
        details.push(format!("{} skipped", plural(skipped, "line", "lines")));
    }
    format!("Refreshed “{name}” ({})", details.join(", "))
}

pub(super) fn format_save_custom_list_toast(created: bool, name: &str, skipped: usize) -> String {
    let action = if created { "Created" } else { "Saved" };
    if skipped == 0 {
        format!("{action} “{name}”")
    } else {
        format!(
            "{action} “{name}” ({} skipped)",
            plural(skipped, "line", "lines")
        )
    }
}

pub(super) fn count_referencing_blocks(blocks: &[BlockStatus], list_id: &str) -> usize {
    blocks
        .iter()
        .filter(|b| b.config.lists.iter().any(|id| id == list_id))
        .count()
}

pub(super) fn delete_custom_list_confirmation(
    name: &str,
    affected_blocks: usize,
) -> (String, String) {
    let heading = format!("Delete “{name}”?");
    let body = if affected_blocks == 0 {
        "This permanently deletes the custom list. This can't be undone.".to_string()
    } else {
        format!(
            "This permanently deletes the custom list and removes it from {}. This can't be undone.",
            plural(affected_blocks, "block", "blocks")
        )
    };
    (heading, body)
}

/// Build the refresh button for a custom list row, showing a disabled spinner
/// while an HTTPS refresh is in flight.
pub fn custom_list_refresh_button(list_name: &str, refreshing: bool) -> gtk::Button {
    if refreshing {
        let spinner = adw::Spinner::builder()
            .width_request(16)
            .height_request(16)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let btn = gtk::Button::builder()
            .child(&spinner)
            .tooltip_text("Refreshing from URL…")
            .sensitive(false)
            .valign(gtk::Align::Center)
            .build();
        btn.add_css_class("flat");
        crate::a11y::set_label(&btn, &format!("Refreshing custom list {list_name}"));
        btn
    } else {
        icon_button_labeled(
            "view-refresh-symbolic",
            "Refresh from URL",
            &format!("Refresh custom list {list_name}"),
        )
    }
}

fn custom_list_subtitle(cl: &CustomList) -> String {
    let mut parts = vec![plural(cl.websites.len(), "website", "websites")];
    if let Some(url) = &cl.source_url {
        parts.push(url.clone());
    }
    if let Some(ts) = cl.last_refreshed {
        parts.push(format!("Refreshed {}", deepwork_core::format_time(ts)));
    }
    parts.join(" · ")
}

fn order_selected_lists(set: &[String], custom_lists: &[CustomList]) -> Vec<String> {
    let mut ordered: Vec<String> = LISTS
        .iter()
        .filter(|l| set.iter().any(|s| s == l.id))
        .map(|l| l.id.to_string())
        .collect();
    for cl in custom_lists {
        if set.iter().any(|s| s == &cl.id) {
            ordered.push(cl.id.clone());
        }
    }
    ordered
}

fn confirm_locked_merge(
    ctx: &Rc<Ctx>,
    list_id: String,
    updated: CustomList,
    reason: String,
    on_saved: Rc<dyn Fn()>,
    on_settled: Rc<dyn Fn()>,
) {
    let d = adw::AlertDialog::new(
        Some("Attached block is locked"),
        Some(&format!(
            "{reason}\n\nYou can keep all existing websites and add only the new ones."
        )),
    );
    d.add_response("cancel", "Cancel");
    d.add_response("merge", "Add New Sites Only");
    d.set_response_appearance("merge", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("merge"));
    d.set_close_response("cancel");
    let ctx2 = ctx.clone();
    d.connect_response(None, move |_, resp| {
        if resp != "merge" {
            on_settled();
            return;
        }
        let id = list_id.clone();
        let list = updated.clone();
        let name = list.name.clone();
        let ctx3 = ctx2.clone();
        let on_saved2 = on_saved.clone();
        let on_settled2 = on_settled.clone();
        ctx2.store.run_and_refresh(
            move |c| c.update_custom_list(&id, list, true),
            move |res| match res {
                Ok(()) => {
                    on_settled2();
                    ctx3.toast(&format!("Merged new websites into “{name}”"));
                    on_saved2();
                }
                Err(e) => {
                    on_settled2();
                    explain(&ctx3, "Couldn't update custom list", &e.to_string());
                }
            },
        );
    });
    d.present(Some(&ctx.window));
}

/// Fetch a custom list's HTTPS source URL off the GTK main thread via
/// `async-channel`, push the refreshed domains to the daemon, and offer an
/// additive merge if a locked block refuses domain removal.
pub fn refresh_custom_list(ctx: &Rc<Ctx>, list: CustomList, on_done: impl Fn() + 'static) {
    let Some(url) = list.source_url.clone() else {
        ctx.toast("This custom list has no source URL to refresh");
        return;
    };
    if !ctx.begin_custom_list_refresh(&list.id) {
        return;
    }
    let ctx2 = ctx.clone();
    let on_done: Rc<dyn Fn()> = Rc::new(on_done);
    on_done();
    let finish: Rc<dyn Fn()> = {
        let ctx_f = ctx.clone();
        let id_f = list.id.clone();
        let on_done_f = on_done.clone();
        Rc::new(move || {
            ctx_f.finish_custom_list_refresh(&id_f);
            on_done_f();
        })
    };
    let (tx, rx) = async_channel::bounded(1);
    let url_bg = url.clone();
    std::thread::spawn(move || {
        let res = fetch_remote_domain_list(&url_bg);
        let _ = tx.send_blocking(res);
    });
    glib::spawn_future_local(async move {
        let Ok(res) = rx.recv().await else {
            finish();
            return;
        };
        match res {
            Ok(fetched) => {
                let TruncatedDomains { domains, truncated } =
                    truncate_fetched_domains(fetched.domains);
                let count = domains.len();
                let skipped = fetched.skipped;
                let updated = CustomList {
                    id: list.id.clone(),
                    name: list.name.clone(),
                    websites: domains,
                    source_url: Some(url),
                    last_refreshed: Some(deepwork_core::now()),
                };
                let id = list.id.clone();
                let name = list.name.clone();
                let updated_for_rpc = updated.clone();
                let ctx3 = ctx2.clone();
                let finish2 = finish.clone();
                ctx2.store.run_and_refresh(
                    move |c| c.update_custom_list(&id, updated_for_rpc, false),
                    move |rpc_res| match rpc_res {
                        Ok(()) => {
                            finish2();
                            ctx3.toast(&format_refresh_toast(&name, count, truncated, skipped));
                        }
                        Err(ClientError::Refused {
                            code: Some(ErrorCode::Locked),
                            message,
                        }) => {
                            confirm_locked_merge(
                                &ctx3,
                                list.id.clone(),
                                updated,
                                message,
                                Rc::new(|| {}),
                                finish2,
                            );
                        }
                        Err(e) => {
                            finish2();
                            explain(&ctx3, "Couldn't refresh custom list", &e.to_string());
                        }
                    },
                );
            }
            Err(e) => {
                finish();
                explain(&ctx2, "Couldn't fetch remote list", &e);
            }
        }
    });
}

pub(super) fn build_website_editor(
    initial_text: &str,
) -> (gtk::Label, gtk::TextView, gtk::ScrolledWindow) {
    let buffer = gtk::TextBuffer::new(None);
    if !initial_text.is_empty() {
        buffer.set_text(initial_text);
    }

    let sites_heading = crate::a11y::heading_label(
        "Websites (one per line, or paste hosts / adblock rules)",
        2,
        "heading",
    );
    sites_heading.set_xalign(0.0);

    let text_view = gtk::TextView::builder()
        .buffer(&buffer)
        .accepts_tab(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .build();
    crate::a11y::set_labelled_by(&text_view, &[sites_heading.upcast_ref()]);

    let text_scroller = gtk::ScrolledWindow::builder()
        .child(&text_view)
        .min_content_height(220)
        .vexpand(true)
        .css_classes(["card"])
        .build();

    (sites_heading, text_view, text_scroller)
}

/// Create or edit a reusable custom website list, with optional client-side
/// HTTPS URL fetch and preview off the GTK main thread.
pub fn edit_custom_list(
    ctx: &Rc<Ctx>,
    existing: Option<CustomList>,
    on_saved: impl Fn(String) + 'static,
) {
    let is_new = existing.is_none();
    let existing_id = existing.as_ref().map(|l| l.id.clone());
    let last_refreshed = Rc::new(RefCell::new(
        existing.as_ref().and_then(|l| l.last_refreshed),
    ));
    let on_saved: Rc<dyn Fn(String)> = Rc::new(on_saved);

    let name_entry = adw::EntryRow::builder()
        .title("List name")
        .text(existing.as_ref().map_or("", |l| l.name.as_str()))
        .build();
    let url_entry = adw::EntryRow::builder()
        .title("Optional HTTPS list URL (hosts, adblock, or plain domains)")
        .text(
            existing
                .as_ref()
                .and_then(|l| l.source_url.as_deref())
                .unwrap_or(""),
        )
        .build();

    let fetch_btn = gtk::Button::builder()
        .label("Fetch URL")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    url_entry.add_suffix(&fetch_btn);

    let meta_group = adw::PreferencesGroup::new();
    meta_group.add(&name_entry);
    meta_group.add(&url_entry);

    let status_label = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["muted-text"])
        .visible(false)
        .build();

    let initial_websites = existing
        .as_ref()
        .map(|cl| cl.websites.join("\n"))
        .unwrap_or_default();
    let (sites_heading, text_view, text_scroller) = build_website_editor(&initial_websites);
    let buffer = text_view.buffer();

    let save_btn = gtk::Button::builder()
        .label(if is_new { "Create List" } else { "Save List" })
        .halign(gtk::Align::End)
        .css_classes(["suggested-action", "pill"])
        .build();

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();
    content.append(&meta_group);
    content.append(&status_label);
    content.append(&sites_heading);
    content.append(&text_scroller);
    content.append(&save_btn);

    let dialog = dialog_shell(
        if is_new {
            "New custom list"
        } else {
            "Edit custom list"
        },
        560,
        &content,
    );
    dialog.set_content_height(560);

    // Async HTTPS fetch off the GTK main thread.
    {
        let fetching = Rc::new(Cell::new(false));
        let url_entry = url_entry.clone();
        let buffer = buffer.clone();
        let status_label = status_label.clone();
        let last_refreshed = last_refreshed.clone();
        let fetch_btn_cb = fetch_btn.clone();
        fetch_btn.connect_clicked(move |_| {
            if fetching.get() {
                return;
            }
            let raw_url = url_entry.text().to_string();
            if let Err(e) = validate_remote_list_url(&raw_url) {
                status_label.set_label(&e);
                status_label.set_visible(true);
                return;
            }
            fetching.set(true);
            fetch_btn_cb.set_sensitive(false);
            status_label.set_label("Fetching remote list…");
            status_label.set_visible(true);

            let (tx, rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let res = fetch_remote_domain_list(&raw_url);
                let _ = tx.send_blocking(res);
            });
            let fetching2 = fetching.clone();
            let fetch_btn2 = fetch_btn_cb.clone();
            let buffer2 = buffer.clone();
            let status_label2 = status_label.clone();
            let last_refreshed2 = last_refreshed.clone();
            glib::spawn_future_local(async move {
                let res = rx.recv().await;
                fetching2.set(false);
                fetch_btn2.set_sensitive(true);
                match res {
                    Ok(Ok(fetched)) => {
                        let TruncatedDomains {
                            domains: kept,
                            truncated,
                        } = truncate_fetched_domains(fetched.domains);
                        buffer2.set_text(&kept.join("\n"));
                        *last_refreshed2.borrow_mut() = Some(deepwork_core::now());
                        let mut summary = format!(
                            "Fetched {} ({} bytes)",
                            plural(kept.len(), "website", "websites"),
                            fetched.bytes_read
                        );
                        if truncated > 0 {
                            summary
                                .push_str(&format!(", {truncated} over limit of {MAX_WEBSITES}"));
                        }
                        if fetched.skipped > 0 {
                            summary.push_str(&format!(", {} lines skipped", fetched.skipped));
                        }
                        status_label2.set_label(&summary);
                        status_label2.set_visible(true);
                    }
                    Ok(Err(e)) => {
                        status_label2.set_label(&e);
                        status_label2.set_visible(true);
                    }
                    Err(_) => {
                        status_label2.set_label("Fetch cancelled");
                        status_label2.set_visible(true);
                    }
                }
            });
        });
    }

    // Save handler.
    {
        let ctx = ctx.clone();
        let dialog_ref = dialog.clone();
        let name_entry = name_entry.clone();
        let url_entry = url_entry.clone();
        let buffer = buffer.clone();
        let status_label = status_label.clone();
        let last_refreshed = last_refreshed.clone();
        let save_btn_cb = save_btn.clone();
        save_btn.connect_clicked(move |_| {
            let name = name_entry.text().trim().to_string();
            if name.is_empty() {
                status_label.set_label("Enter a name for the custom list");
                status_label.set_visible(true);
                name_entry.grab_focus();
                return;
            }
            let raw_url = url_entry.text().trim().to_string();
            let source_url = if raw_url.is_empty() {
                None
            } else {
                match validate_remote_list_url(&raw_url) {
                    Ok(parsed) => Some(parsed.normalized),
                    Err(e) => {
                        status_label.set_label(&e);
                        status_label.set_visible(true);
                        url_entry.grab_focus();
                        return;
                    }
                }
            };
            let (start, end) = buffer.bounds();
            let raw_text = buffer.text(&start, &end, false);
            let (websites, skipped) = parse_domain_list(&raw_text);
            if websites.len() > MAX_WEBSITES {
                status_label.set_label(&format!(
                    "A custom list can hold at most {MAX_WEBSITES} websites (currently {})",
                    websites.len()
                ));
                status_label.set_visible(true);
                return;
            }
            let list = CustomList {
                id: existing_id.clone().unwrap_or_default(),
                name: name.clone(),
                websites,
                source_url,
                last_refreshed: *last_refreshed.borrow(),
            };
            save_btn_cb.set_sensitive(false);
            let ctx2 = ctx.clone();
            let dialog2 = dialog_ref.clone();
            let status2 = status_label.clone();
            let save_btn2 = save_btn_cb.clone();
            let on_saved2 = on_saved.clone();
            if let Some(id) = existing_id.clone() {
                let list_for_merge = list.clone();
                let id_for_rpc = id.clone();
                ctx.store.run_and_refresh(
                    move |c| c.update_custom_list(&id_for_rpc, list, false),
                    move |res| {
                        save_btn2.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                dialog2.close();
                                ctx2.toast(&format_save_custom_list_toast(false, &name, skipped));
                                on_saved2(id);
                            }
                            Err(ClientError::Refused {
                                code: Some(ErrorCode::Locked),
                                message,
                            }) => {
                                let id_done = id.clone();
                                let dialog3 = dialog2.clone();
                                confirm_locked_merge(
                                    &ctx2,
                                    id,
                                    list_for_merge,
                                    message,
                                    Rc::new(move || {
                                        dialog3.close();
                                        on_saved2(id_done.clone());
                                    }),
                                    Rc::new(|| {}),
                                );
                            }
                            Err(e) => {
                                status2.set_label(&e.to_string());
                                status2.set_visible(true);
                            }
                        }
                    },
                );
            } else {
                ctx.store.run_and_refresh(
                    move |c| c.create_custom_list(list),
                    move |res| {
                        save_btn2.set_sensitive(true);
                        match res {
                            Ok(new_id) => {
                                dialog2.close();
                                ctx2.toast(&format_save_custom_list_toast(true, &name, skipped));
                                on_saved2(new_id);
                            }
                            Err(e) => {
                                status2.set_label(&e.to_string());
                                status2.set_visible(true);
                            }
                        }
                    },
                );
            }
        });
    }

    present_dialog_with_focus(&dialog, &ctx.window, Some(&name_entry));
}

/// Pick built-in and custom filter lists. `fixed` ones are shown checked and
/// can't be unchecked (the block is locked).
pub fn choose_lists(
    ctx: &Rc<Ctx>,
    selected: Vec<String>,
    fixed: Vec<String>,
    on_change: impl Fn(Vec<String>) + 'static,
) {
    let chosen: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(selected));
    let fixed = Rc::new(fixed);
    let on_change: Rc<dyn Fn(Vec<String>)> = Rc::new(on_change);

    let custom_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    custom_box.add_css_class("boxed-list");

    type RebuildFn = Rc<dyn Fn()>;
    let rebuild_custom: Rc<RefCell<Option<RebuildFn>>> = Rc::new(RefCell::new(None));
    {
        let ctx = ctx.clone();
        let chosen = chosen.clone();
        let fixed = fixed.clone();
        let on_change = on_change.clone();
        let custom_box = custom_box.clone();
        let rebuild_slot = rebuild_custom.clone();
        let rebuild_fn: Rc<dyn Fn()> = Rc::new(move || {
            while let Some(child) = custom_box.first_child() {
                custom_box.remove(&child);
            }
            let custom_lists = ctx.store.custom_lists();
            if custom_lists.is_empty() {
                let empty = adw::ActionRow::builder()
                    .title("No custom lists yet")
                    .subtitle("Create a reusable list or subscribe to an HTTPS domain list URL.")
                    .build();
                custom_box.append(&empty);
                return;
            }
            for cl in &custom_lists {
                let row = adw::ActionRow::builder()
                    .title(glib_escape(&cl.name))
                    .subtitle(glib_escape(&custom_list_subtitle(cl)))
                    .activatable(true)
                    .build();
                row.add_prefix(&decorative_icon("folder-documents-symbolic"));

                if cl.source_url.is_some() {
                    let refresh_btn =
                        custom_list_refresh_button(&cl.name, ctx.is_custom_list_refreshing(&cl.id));
                    let ctx_r = ctx.clone();
                    let cl_r = cl.clone();
                    let rebuild_r = rebuild_slot.clone();
                    refresh_btn.connect_clicked(move |_| {
                        let rebuild_r2 = rebuild_r.clone();
                        refresh_custom_list(&ctx_r, cl_r.clone(), move || {
                            if let Some(f) = rebuild_r2.borrow().as_ref() {
                                f();
                            }
                        });
                    });
                    row.add_suffix(&refresh_btn);
                }

                let edit_btn = icon_button_labeled(
                    "document-edit-symbolic",
                    "Edit list",
                    &format!("Edit custom list {}", cl.name),
                );
                {
                    let ctx_e = ctx.clone();
                    let cl_e = cl.clone();
                    let rebuild_e = rebuild_slot.clone();
                    edit_btn.connect_clicked(move |_| {
                        let rebuild_e2 = rebuild_e.clone();
                        edit_custom_list(&ctx_e, Some(cl_e.clone()), move |_| {
                            if let Some(f) = rebuild_e2.borrow().as_ref() {
                                f();
                            }
                        });
                    });
                }
                row.add_suffix(&edit_btn);

                let is_fixed = fixed.iter().any(|f| f == &cl.id);
                let del_btn = icon_button_labeled(
                    "user-trash-symbolic",
                    "Delete list",
                    &format!("Delete custom list {}", cl.name),
                );
                del_btn.set_sensitive(!is_fixed);
                {
                    let ctx_d = ctx.clone();
                    let id_d = cl.id.clone();
                    let name_d = cl.name.clone();
                    let chosen_d = chosen.clone();
                    let on_change_d = on_change.clone();
                    let rebuild_d = rebuild_slot.clone();
                    del_btn.connect_clicked(move |_| {
                        let affected_blocks = ctx_d
                            .store
                            .status()
                            .map_or(0, |s| count_referencing_blocks(&s.blocks, &id_d));
                        let (heading, body) =
                            delete_custom_list_confirmation(&name_d, affected_blocks);
                        let d = adw::AlertDialog::new(Some(&heading), Some(&body));
                        d.add_response("cancel", "Cancel");
                        d.add_response("delete", "Delete List");
                        d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
                        d.set_default_response(Some("cancel"));
                        d.set_close_response("cancel");
                        let ctx_confirm = ctx_d.clone();
                        let id_confirm = id_d.clone();
                        let name_confirm = name_d.clone();
                        let chosen_confirm = chosen_d.clone();
                        let on_change_confirm = on_change_d.clone();
                        let rebuild_confirm = rebuild_d.clone();
                        present_alert_dialog_with_focus(&d, &ctx_d.window, &[], move |resp| {
                            if resp != "delete" {
                                return;
                            }
                            let ctx_rpc = ctx_confirm.clone();
                            let id_rpc = id_confirm.clone();
                            let id_done = id_confirm.clone();
                            let name_done = name_confirm.clone();
                            let chosen_done = chosen_confirm.clone();
                            let on_change_done = on_change_confirm.clone();
                            let rebuild_done = rebuild_confirm.clone();
                            ctx_confirm.store.run_and_refresh(
                                move |c| c.delete_custom_list(&id_rpc),
                                move |res| match res {
                                    Ok(()) => {
                                        chosen_done.borrow_mut().retain(|x| x != &id_done);
                                        on_change_done(chosen_done.borrow().clone());
                                        ctx_rpc.toast(&format!("Deleted “{name_done}”"));
                                        if let Some(f) = rebuild_done.borrow().as_ref() {
                                            f();
                                        }
                                    }
                                    Err(e) => explain(
                                        &ctx_rpc,
                                        "Couldn't delete custom list",
                                        &e.to_string(),
                                    ),
                                },
                            );
                        });
                    });
                }
                row.add_suffix(&del_btn);

                let check = gtk::CheckButton::builder()
                    .active(chosen.borrow().iter().any(|c| c == &cl.id))
                    .valign(gtk::Align::Center)
                    .build();
                if is_fixed {
                    check.set_sensitive(false);
                    row.set_tooltip_text(Some(
                        "The block is locked, so this list can't be removed",
                    ));
                }
                row.add_suffix(&check);
                row.set_activatable_widget(Some(&check));

                let (chosen_t, on_change_t, ctx_t, id_t) = (
                    chosen.clone(),
                    on_change.clone(),
                    ctx.clone(),
                    cl.id.clone(),
                );
                check.connect_toggled(move |c| {
                    let mut set = chosen_t.borrow().clone();
                    set.retain(|x| x != &id_t);
                    if c.is_active() {
                        set.push(id_t.clone());
                    }
                    let ordered = order_selected_lists(&set, &ctx_t.store.custom_lists());
                    *chosen_t.borrow_mut() = ordered.clone();
                    on_change_t(ordered);
                });
                custom_box.append(&row);
            }
        });
        *rebuild_custom.borrow_mut() = Some(rebuild_fn.clone());
        rebuild_fn();
    }

    let new_custom_btn = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .label("New custom list")
                .icon_name("list-add-symbolic")
                .build(),
        )
        .css_classes(["flat"])
        .build();
    {
        let ctx_n = ctx.clone();
        let chosen_n = chosen.clone();
        let on_change_n = on_change.clone();
        let rebuild_n = rebuild_custom.clone();
        new_custom_btn.connect_clicked(move |_| {
            let ctx_n2 = ctx_n.clone();
            let chosen_n2 = chosen_n.clone();
            let on_change_n2 = on_change_n.clone();
            let rebuild_n2 = rebuild_n.clone();
            edit_custom_list(&ctx_n, None, move |new_id| {
                let mut set = chosen_n2.borrow().clone();
                if !set.contains(&new_id) {
                    set.push(new_id);
                }
                let ordered = order_selected_lists(&set, &ctx_n2.store.custom_lists());
                *chosen_n2.borrow_mut() = ordered.clone();
                on_change_n2(ordered);
                if let Some(f) = rebuild_n2.borrow().as_ref() {
                    f();
                }
            });
        });
    }

    let custom_header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    custom_header.append(
        &gtk::Label::builder()
            .label("Custom lists")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build(),
    );
    custom_header.append(&new_custom_btn);

    let builtin_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    builtin_list.add_css_class("boxed-list");
    for l in LISTS {
        let row = adw::ActionRow::builder()
            .title(glib_escape(l.name))
            .subtitle(glib_escape(&format!(
                "{} · {}",
                l.description,
                crate::util::list_summary(l)
            )))
            .activatable(true)
            .build();
        row.add_prefix(&decorative_icon(l.icon));
        let check = gtk::CheckButton::builder()
            .active(chosen.borrow().iter().any(|c| c == l.id))
            .valign(gtk::Align::Center)
            .build();
        if fixed.iter().any(|f| f == l.id) {
            check.set_sensitive(false);
            row.set_tooltip_text(Some("The block is locked, so this list can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        let (chosen, on_change, ctx_t, id) = (chosen.clone(), on_change.clone(), ctx.clone(), l.id);
        check.connect_toggled(move |c| {
            let mut set: Vec<String> = chosen.borrow().clone();
            set.retain(|x| x != id);
            if c.is_active() {
                set.push(id.to_string());
            }
            let ordered = order_selected_lists(&set, &ctx_t.store.custom_lists());
            *chosen.borrow_mut() = ordered.clone();
            on_change(ordered);
        });
        builtin_list.append(&row);
    }

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(
        &gtk::Label::builder()
            .label("Everything in a list is blocked along with the block's own websites and apps. Custom lists are shared across blocks and can be refreshed from an HTTPS URL.")
            .wrap(true)
            .xalign(0.0)
            .css_classes(["muted-text"])
            .build(),
    );
    content.append(&custom_header);
    content.append(&custom_box);
    content.append(
        &gtk::Label::builder()
            .label("Built-in lists")
            .xalign(0.0)
            .margin_top(6)
            .css_classes(["heading"])
            .build(),
    );
    content.append(&builtin_list);

    let clamp = adw::Clamp::builder().child(&content).build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let dialog = dialog_shell("Filter lists", 580, &scroller);
    dialog.set_content_height(680);
    let first_row = builtin_list.row_at_index(0);
    present_dialog_with_focus(&dialog, &ctx.window, first_row.as_ref());
}

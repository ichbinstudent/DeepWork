use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::lists::{
    FilterList, LISTS, RemoteListFetch, fetch_remote_domain_list, parse_domain_list,
    validate_remote_list_url,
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

pub(super) struct FetchedPreview {
    pub(super) domains: Vec<String>,
    pub(super) summary: String,
}

pub(super) fn format_fetch_preview_summary(
    kept: usize,
    bytes_read: usize,
    truncated: usize,
    skipped: usize,
) -> String {
    let mut summary = format!(
        "Fetched {} ({bytes_read} bytes)",
        plural(kept, "website", "websites"),
    );
    if truncated > 0 {
        summary.push_str(&format!(", {truncated} over limit of {MAX_WEBSITES}"));
    }
    if skipped > 0 {
        summary.push_str(&format!(", {skipped} lines skipped"));
    }
    summary
}

pub(super) fn prepare_fetched_preview(fetched: RemoteListFetch) -> FetchedPreview {
    let TruncatedDomains { domains, truncated } = truncate_fetched_domains(fetched.domains);
    let summary = format_fetch_preview_summary(
        domains.len(),
        fetched.bytes_read,
        truncated,
        fetched.skipped,
    );
    FetchedPreview { domains, summary }
}

fn spawn_remote_list_fetch(
    url: String,
    on_done: impl FnOnce(Option<Result<RemoteListFetch, String>>) + 'static,
) {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let res = fetch_remote_domain_list(&url);
        let _ = tx.send_blocking(res);
    });
    glib::spawn_future_local(async move {
        on_done(rx.recv().await.ok());
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CustomListFormField {
    Name,
    Url,
    Websites,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CustomListFormError {
    pub(super) field: CustomListFormField,
    pub(super) message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ValidatedCustomList {
    pub(super) list: CustomList,
    pub(super) skipped: usize,
}

pub(super) fn validate_custom_list_form(
    existing_id: Option<&str>,
    raw_name: &str,
    raw_url: &str,
    raw_websites: &str,
    last_refreshed: Option<f64>,
) -> Result<ValidatedCustomList, CustomListFormError> {
    let name = raw_name.trim().to_string();
    if name.is_empty() {
        return Err(CustomListFormError {
            field: CustomListFormField::Name,
            message: "Enter a name for the custom list".into(),
        });
    }
    let trimmed_url = raw_url.trim();
    let source_url = if trimmed_url.is_empty() {
        None
    } else {
        match validate_remote_list_url(trimmed_url) {
            Ok(parsed) => Some(parsed.normalized),
            Err(message) => {
                return Err(CustomListFormError {
                    field: CustomListFormField::Url,
                    message,
                });
            }
        }
    };
    let (websites, skipped) = parse_domain_list(raw_websites);
    if websites.len() > MAX_WEBSITES {
        return Err(CustomListFormError {
            field: CustomListFormField::Websites,
            message: format!(
                "A custom list can hold at most {MAX_WEBSITES} websites (currently {})",
                websites.len()
            ),
        });
    }
    Ok(ValidatedCustomList {
        list: CustomList {
            id: existing_id.unwrap_or_default().to_string(),
            name,
            websites,
            source_url,
            last_refreshed,
        },
        skipped,
    })
}

pub(super) fn toggle_selected_list(
    selected: &[String],
    list_id: &str,
    active: bool,
    custom_lists: &[CustomList],
) -> Vec<String> {
    let mut set = selected.to_vec();
    set.retain(|x| x != list_id);
    if active {
        set.push(list_id.to_string());
    }
    order_selected_lists(&set, custom_lists)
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
    spawn_remote_list_fetch(url.clone(), move |res| {
        let Some(res) = res else {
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

struct CustomListSubmitCtx {
    ctx: Rc<Ctx>,
    dialog: adw::Dialog,
    status_label: gtk::Label,
    save_btn: gtk::Button,
    on_saved: Rc<dyn Fn(String)>,
}

fn connect_fetch_url_button(
    fetch_btn: &gtk::Button,
    url_entry: &adw::EntryRow,
    buffer: &gtk::TextBuffer,
    status_label: &gtk::Label,
    last_refreshed: &Rc<RefCell<Option<f64>>>,
) {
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

        let fetching2 = fetching.clone();
        let fetch_btn2 = fetch_btn_cb.clone();
        let buffer2 = buffer.clone();
        let status_label2 = status_label.clone();
        let last_refreshed2 = last_refreshed.clone();
        spawn_remote_list_fetch(raw_url, move |res| {
            fetching2.set(false);
            fetch_btn2.set_sensitive(true);
            match res {
                Some(Ok(fetched)) => {
                    let preview = prepare_fetched_preview(fetched);
                    buffer2.set_text(&preview.domains.join("\n"));
                    *last_refreshed2.borrow_mut() = Some(deepwork_core::now());
                    status_label2.set_label(&preview.summary);
                    status_label2.set_visible(true);
                }
                Some(Err(e)) => {
                    status_label2.set_label(&e);
                    status_label2.set_visible(true);
                }
                None => {
                    status_label2.set_label("Fetch cancelled");
                    status_label2.set_visible(true);
                }
            }
        });
    });
}

fn submit_custom_list(
    submit: CustomListSubmitCtx,
    existing_id: Option<String>,
    validated: ValidatedCustomList,
) {
    let ValidatedCustomList { list, skipped } = validated;
    let name = list.name.clone();
    submit.save_btn.set_sensitive(false);
    let ctx2 = submit.ctx.clone();
    let dialog2 = submit.dialog;
    let status2 = submit.status_label;
    let save_btn2 = submit.save_btn;
    let on_saved2 = submit.on_saved;

    if let Some(id) = existing_id {
        let list_for_merge = list.clone();
        let id_for_rpc = id.clone();
        submit.ctx.store.run_and_refresh(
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
        submit.ctx.store.run_and_refresh(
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

    connect_fetch_url_button(
        &fetch_btn,
        &url_entry,
        &buffer,
        &status_label,
        &last_refreshed,
    );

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
            let (start, end) = buffer.bounds();
            let raw_text = buffer.text(&start, &end, false);
            let validated = match validate_custom_list_form(
                existing_id.as_deref(),
                &name_entry.text(),
                &url_entry.text(),
                &raw_text,
                *last_refreshed.borrow(),
            ) {
                Ok(validated) => validated,
                Err(err) => {
                    status_label.set_label(&err.message);
                    status_label.set_visible(true);
                    match err.field {
                        CustomListFormField::Name => {
                            name_entry.grab_focus();
                        }
                        CustomListFormField::Url => {
                            url_entry.grab_focus();
                        }
                        CustomListFormField::Websites => {}
                    }
                    return;
                }
            };
            submit_custom_list(
                CustomListSubmitCtx {
                    ctx: ctx.clone(),
                    dialog: dialog_ref.clone(),
                    status_label: status_label.clone(),
                    save_btn: save_btn_cb.clone(),
                    on_saved: on_saved.clone(),
                },
                existing_id.clone(),
                validated,
            );
        });
    }

    present_dialog_with_focus(&dialog, &ctx.window, Some(&name_entry));
}

#[derive(Clone)]
struct ListPickerState {
    ctx: Rc<Ctx>,
    chosen: Rc<RefCell<Vec<String>>>,
    fixed: Rc<Vec<String>>,
    on_change: Rc<dyn Fn(Vec<String>)>,
    custom_box: glib::WeakRef<gtk::ListBox>,
}

impl ListPickerState {
    fn is_selected(&self, list_id: &str) -> bool {
        self.chosen.borrow().iter().any(|c| c == list_id)
    }

    fn is_fixed(&self, list_id: &str) -> bool {
        self.fixed.iter().any(|f| f == list_id)
    }

    fn set_list_selected(&self, list_id: &str, active: bool) {
        let ordered = toggle_selected_list(
            &self.chosen.borrow(),
            list_id,
            active,
            &self.ctx.store.custom_lists(),
        );
        *self.chosen.borrow_mut() = ordered.clone();
        (self.on_change)(ordered);
    }

    fn remove_deleted_list(&self, list_id: &str) {
        self.chosen.borrow_mut().retain(|x| x != list_id);
        (self.on_change)(self.chosen.borrow().clone());
    }

    fn rebuild_custom_rows(&self) {
        let Some(custom_box) = self.custom_box.upgrade() else {
            return;
        };
        while let Some(child) = custom_box.first_child() {
            custom_box.remove(&child);
        }
        let custom_lists = self.ctx.store.custom_lists();
        if custom_lists.is_empty() {
            let empty = adw::ActionRow::builder()
                .title("No custom lists yet")
                .subtitle("Create a reusable list or subscribe to an HTTPS domain list URL.")
                .build();
            custom_box.append(&empty);
            return;
        }
        for cl in &custom_lists {
            custom_box.append(&self.build_custom_row(cl));
        }
    }

    fn build_custom_row(&self, cl: &CustomList) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(glib_escape(&cl.name))
            .subtitle(glib_escape(&custom_list_subtitle(cl)))
            .activatable(true)
            .build();
        row.add_prefix(&decorative_icon("folder-documents-symbolic"));

        if cl.source_url.is_some() {
            let refresh_btn =
                custom_list_refresh_button(&cl.name, self.ctx.is_custom_list_refreshing(&cl.id));
            let state = self.clone();
            let cl_r = cl.clone();
            refresh_btn.connect_clicked(move |_| {
                let state2 = state.clone();
                refresh_custom_list(&state.ctx, cl_r.clone(), move || {
                    state2.rebuild_custom_rows();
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
            let state = self.clone();
            let cl_e = cl.clone();
            edit_btn.connect_clicked(move |_| {
                let state2 = state.clone();
                edit_custom_list(&state.ctx, Some(cl_e.clone()), move |_| {
                    state2.rebuild_custom_rows();
                });
            });
        }
        row.add_suffix(&edit_btn);

        let is_fixed = self.is_fixed(&cl.id);
        let del_btn = icon_button_labeled(
            "user-trash-symbolic",
            "Delete list",
            &format!("Delete custom list {}", cl.name),
        );
        del_btn.set_sensitive(!is_fixed);
        {
            let state = self.clone();
            let id_d = cl.id.clone();
            let name_d = cl.name.clone();
            del_btn.connect_clicked(move |_| {
                state.confirm_delete_custom_list(id_d.clone(), name_d.clone());
            });
        }
        row.add_suffix(&del_btn);

        let check = gtk::CheckButton::builder()
            .active(self.is_selected(&cl.id))
            .valign(gtk::Align::Center)
            .build();
        if is_fixed {
            check.set_sensitive(false);
            row.set_tooltip_text(Some("The block is locked, so this list can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));

        let state = self.clone();
        let id_t = cl.id.clone();
        check.connect_toggled(move |c| {
            state.set_list_selected(&id_t, c.is_active());
        });
        row
    }

    fn confirm_delete_custom_list(&self, list_id: String, list_name: String) {
        let affected_blocks = self
            .ctx
            .store
            .status()
            .map_or(0, |s| count_referencing_blocks(&s.blocks, &list_id));
        let (heading, body) = delete_custom_list_confirmation(&list_name, affected_blocks);
        let d = adw::AlertDialog::new(Some(&heading), Some(&body));
        d.add_response("cancel", "Cancel");
        d.add_response("delete", "Delete List");
        d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");
        let state = self.clone();
        present_alert_dialog_with_focus(&d, &self.ctx.window, &[], move |resp| {
            if resp == "delete" {
                state.delete_custom_list_rpc(list_id.clone(), list_name.clone());
            }
        });
    }

    fn delete_custom_list_rpc(&self, list_id: String, list_name: String) {
        let state = self.clone();
        let id_rpc = list_id.clone();
        self.ctx.store.run_and_refresh(
            move |c| c.delete_custom_list(&id_rpc),
            move |res| match res {
                Ok(()) => {
                    state.remove_deleted_list(&list_id);
                    state.ctx.toast(&format!("Deleted “{list_name}”"));
                    state.rebuild_custom_rows();
                }
                Err(e) => explain(&state.ctx, "Couldn't delete custom list", &e.to_string()),
            },
        );
    }

    fn build_builtin_row(&self, list: &'static FilterList) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(glib_escape(list.name))
            .subtitle(glib_escape(&format!(
                "{} · {}",
                list.description,
                crate::util::list_summary(list)
            )))
            .activatable(true)
            .build();
        row.add_prefix(&decorative_icon(list.icon));
        let check = gtk::CheckButton::builder()
            .active(self.is_selected(list.id))
            .valign(gtk::Align::Center)
            .build();
        if self.is_fixed(list.id) {
            check.set_sensitive(false);
            row.set_tooltip_text(Some("The block is locked, so this list can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        let state = self.clone();
        let id = list.id;
        check.connect_toggled(move |c| {
            state.set_list_selected(id, c.is_active());
        });
        row
    }
}

/// Pick built-in and custom filter lists. `fixed` ones are shown checked and
/// can't be unchecked (the block is locked).
pub fn choose_lists(
    ctx: &Rc<Ctx>,
    selected: Vec<String>,
    fixed: Vec<String>,
    on_change: impl Fn(Vec<String>) + 'static,
) {
    let custom_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    custom_box.add_css_class("boxed-list");

    let state = ListPickerState {
        ctx: ctx.clone(),
        chosen: Rc::new(RefCell::new(selected)),
        fixed: Rc::new(fixed),
        on_change: Rc::new(on_change),
        custom_box: custom_box.downgrade(),
    };
    state.rebuild_custom_rows();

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
        let state = state.clone();
        new_custom_btn.connect_clicked(move |_| {
            let state2 = state.clone();
            edit_custom_list(&state.ctx, None, move |new_id| {
                state2.set_list_selected(&new_id, true);
                state2.rebuild_custom_rows();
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
    for list in LISTS {
        builtin_list.append(&state.build_builtin_row(list));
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

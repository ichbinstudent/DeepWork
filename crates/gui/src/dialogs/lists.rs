//! Choosing filter lists, and the user's own lists of websites.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::{self, Client};
use deepwork_core::lists::{
    LISTS, RemoteListFetch, fetch_remote_domain_list, parse_domain_list, validate_remote_list_url,
};
use deepwork_core::model::{CustomList, MAX_WEBSITES};
use deepwork_core::protocol::{BlockStatus, ErrorCode, ExitCooldownAction};
use gtk::{Align, gio};

use super::timed::{Question, cooldown};
use super::{dialog_shell, explain, presses};
use crate::a11y;
use crate::util::{
    AsyncFocusGuard, FormError, FormStatus, answer, ask, boxed_list, close_if_open,
    decorative_icon, glib_escape, hbox, icon_button_labeled, plural, present_dialog_with_focus,
    rebuild_listbox, set_control_name, set_row_key, spawn, text_button, text_px, vbox, wrap_label,
};
use crate::window::Ctx;

const FETCHING: &str = "Fetching remote list…";

/// Domains from the web: as many as a list can have, how many bytes were read,
/// and what was left out, such as ", 2 lines skipped".
pub(super) fn prepare_fetched(fetched: RemoteListFetch) -> (Vec<String>, usize, String) {
    let mut domains = fetched.domains;
    let mut left_out = String::new();
    let over = domains.len().saturating_sub(MAX_WEBSITES);
    if over > 0 {
        domains.truncate(MAX_WEBSITES);
        left_out = format!(", {over} over limit of {MAX_WEBSITES}");
    }
    if fetched.skipped > 0 {
        left_out += &format!(", {} skipped", plural(fetched.skipped, "line", "lines"));
    }
    (domains, fetched.bytes_read, left_out)
}

async fn fetch(url: String) -> Result<(Vec<String>, usize, String), String> {
    let fetched = gio::spawn_blocking(move || fetch_remote_domain_list(&url)).await;
    fetched
        .unwrap_or_else(|_| Err("Fetch cancelled".into()))
        .map(prepare_fetched)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Name,
    Url,
    Websites,
}

/// The list as it was entered, and how many lines have no website.
pub(super) fn validate_custom_list(
    name: &str,
    url: &str,
    websites: &str,
) -> Result<(CustomList, usize), (Field, String)> {
    let (name, url) = (name.trim().to_string(), url.trim());
    if name.is_empty() {
        return Err((Field::Name, "Enter a name for the custom list".into()));
    }
    let source_url = match url {
        "" => None,
        url => Some(
            validate_remote_list_url(url)
                .map_err(|e| (Field::Url, e))?
                .normalized,
        ),
    };
    let (websites, skipped) = parse_domain_list(websites);
    if websites.len() > MAX_WEBSITES {
        let message = format!(
            "A custom list can hold at most {MAX_WEBSITES} websites (currently {})",
            websites.len()
        );
        return Err((Field::Websites, message));
    }
    Ok((
        make!(CustomList, name: name, websites: websites, source_url: source_url),
        skipped,
    ))
}

/// The chosen lists after this one was chosen or not, in the order in which
/// they are shown. Lists that are gone are left out.
pub(super) fn toggle_list(
    chosen: &[String],
    list: &str,
    active: bool,
    custom: &[CustomList],
) -> Vec<String> {
    let all = LISTS
        .iter()
        .map(|l| l.id)
        .chain(custom.iter().map(|l| l.id.as_str()));
    let is_chosen = |id: &str| {
        if id == list {
            active
        } else {
            chosen.iter().any(|c| c == id)
        }
    };
    all.filter(|id| is_chosen(id)).map(String::from).collect()
}

/// Which blocks with this list count down to a change now.
pub(super) fn armed_blocks(blocks: &[BlockStatus], list: &str) -> Vec<String> {
    let is_armed = |b: &&BlockStatus| {
        b.config.lists.iter().any(|id| id == list)
            && b.exit_cooldown_until > 0.0
            && b.exit_cooldown_action
                .is_none_or(|a| a == ExitCooldownAction::Update)
    };
    blocks
        .iter()
        .filter(is_armed)
        .map(|b| b.id.clone())
        .collect()
}

/// Saves `list` in place of the custom list `id`, or deletes that, and says
/// `done`. That may need a cooldown, and with a locked block only new websites
/// can be added. Returns whether anything was changed.
async fn change(
    ctx: &Rc<Ctx>,
    question: Question,
    done: &str,
    id: &str,
    list: Option<CustomList>,
) -> client::Result<bool> {
    let id = id.to_string();
    let op = with!([id, list], move |c: &Client| match &list {
        Some(list) => c.update_custom_list(&id, list.clone(), false),
        None => c.delete_custom_list(&id),
    });
    let Err(e) = ctx.store.run(op.clone()).await else {
        ctx.toast(done);
        return Ok(true);
    };
    match (e.code(), list) {
        (Some(ErrorCode::Cooldown), _) => {
            let status = ctx.store.status();
            let blocks = status.map_or(vec![], |s| armed_blocks(&s.blocks, &id));
            if blocks.is_empty() {
                return Err(e);
            }
            let is_done = cooldown(ctx, blocks, question, op).await;
            if is_done {
                ctx.toast(done);
            }
            Ok(is_done)
        }
        (Some(ErrorCode::Locked), Some(list)) => {
            let text =
                format!("{e}\n\nYou can keep all existing websites and add only the new ones.");
            let dialog = adw::AlertDialog::new(Some("Attached block is locked"), Some(&text));
            dialog.add_responses(&[("cancel", "Cancel"), ("merge", "Add New Sites Only")]);
            dialog.set_response_appearance("merge", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("merge"));
            dialog.set_close_response("cancel");
            if answer(&dialog, &ctx.window, &[]).await != "merge" {
                return Ok(false);
            }
            let done = format!("Merged new websites into “{}”", list.name);
            ctx.store
                .run(move |c| c.update_custom_list(&id, list, true))
                .await?;
            ctx.toast(&done);
            Ok(true)
        }
        _ => Err(e),
    }
}

/// Asks before a change to a list that takes websites away from a running block.
fn question(
    title: &'static str,
    heading: String,
    text: &str,
    confirm: &'static str,
    ready: &'static str,
) -> Question {
    Question {
        action: Some(ExitCooldownAction::Update),
        title,
        heading,
        text: text.into(),
        confirm,
        ready,
        harmless: true,
        ask_now: false,
    }
}

/// Buttons in the row of a custom list to refresh and edit it. `changed` runs
/// when the row has to be built again.
pub fn custom_list_buttons(
    ctx: &Rc<Ctx>,
    list: &CustomList,
    changed: Rc<dyn Fn()>,
) -> Vec<gtk::Button> {
    let name = &list.name;
    let edit = icon_button_labeled(
        "document-edit-symbolic",
        "Edit list",
        &format!("Edit custom list {name}"),
    );
    set_control_name(&edit, "edit");
    edit.connect_clicked(with!([ctx, list, changed], move |_| {
        spawn(with!([ctx, list, changed], async move {
            if edit_custom_list(&ctx, Some(list)).await.is_some() {
                changed();
            }
        }));
    }));
    if list.source_url.is_none() {
        return vec![edit];
    }
    let refresh = if ctx.refreshing_lists.borrow().contains(&list.id) {
        let spinner = adw::Spinner::builder().width_request(16).height_request(16);
        let button = gtk::Button::builder()
            .child(&spinner.halign(Align::Center).valign(Align::Center).build())
            .tooltip_text("Refreshing from URL…")
            .sensitive(false)
            .valign(Align::Center)
            .css_classes(["flat"])
            .build();
        a11y::set_label(&button, &format!("Refreshing custom list {name}"));
        button
    } else {
        icon_button_labeled(
            "view-refresh-symbolic",
            "Refresh from URL",
            &format!("Refresh custom list {name}"),
        )
    };
    set_control_name(&refresh, "refresh");
    refresh.connect_clicked(with!([ctx, list], move |_| {
        if ctx.refreshing_lists.borrow_mut().insert(list.id.clone()) {
            changed();
            spawn(with!([ctx, list, changed], async move {
                refresh_custom_list(&ctx, &list).await;
                ctx.refreshing_lists.borrow_mut().remove(&list.id);
                changed();
            }));
        }
    }));
    vec![refresh, edit]
}

/// Gets the websites of a list from the web again.
async fn refresh_custom_list(ctx: &Rc<Ctx>, list: &CustomList) {
    let (websites, _, left_out) = match fetch(list.source_url.clone().unwrap_or_default()).await {
        Ok(fetched) => fetched,
        Err(e) => return explain(ctx, "Couldn't fetch remote list", &e),
    };
    let name = &list.name;
    let question = question(
        "Refresh custom list",
        format!("Refresh “{name}”?"),
        "Refreshing this custom list removes websites from an active block, which requires a short cooldown to help you stick with your focus session. You can cancel at any time to keep your current list.",
        "Refresh List",
        "You can now refresh the custom list, or keep your current websites.",
    );
    let count = plural(websites.len(), "website", "websites");
    let done = format!("Refreshed “{name}” ({count}{left_out})");
    let last_refreshed = Some(deepwork_core::now());
    let new = CustomList {
        websites,
        last_refreshed,
        ..list.clone()
    };
    if let Err(e) = change(ctx, question, &done, &list.id, Some(new)).await {
        explain(ctx, "Couldn't refresh custom list", &e.to_string());
    }
}

/// Lets the user edit a custom list, or create one, also with the websites of a
/// list on the web. Returns its id if it was saved.
pub async fn edit_custom_list(ctx: &Rc<Ctx>, existing: Option<CustomList>) -> Option<String> {
    let is_new = existing.is_none();
    let old = existing.unwrap_or_default();
    let [name, url] = [
        ("List name", old.name.as_str()),
        (
            "HTTPS address of a list (optional)",
            old.source_url.as_deref().unwrap_or(""),
        ),
    ]
    .map(|(title, text)| adw::EntryRow::builder().title(title).text(text).build());
    let fetch_btn = text_button("Fetch", &["flat"]);
    url.add_suffix(&fetch_btn);

    let heading = "Websites (one per line, or paste hosts / adblock rules)";
    let heading = a11y::heading_label(heading, 2, "heading");
    heading.set_xalign(0.0);
    heading.set_wrap(true);
    let websites = gtk::TextView::builder()
        .accepts_tab(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .build();
    a11y::set_labelled_by(&websites, &[heading.upcast_ref()]);
    let buffer = websites.buffer();
    buffer.set_text(&old.websites.join("\n"));
    let scroller = gtk::ScrolledWindow::builder()
        .child(&websites)
        .min_content_height(220)
        .vexpand(true)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["card"])
        .build();

    let errors = [
        FormError::new(&name),
        FormError::new(&url),
        FormError::new(&websites),
    ];
    let [name_error, url_error, websites_error] = &errors;
    name_error.clear_on_changed(&name);
    url_error.clear_on_changed(&url);
    buffer.connect_changed(with!([websites_error], move |_| websites_error.clear()));
    let save_error = FormError::unbound();
    let status = FormStatus::new();
    status.set_dismiss_focus_fallback(&url);
    let say = |message: &str| {
        status.set(message);
        if !status.widget().is_mapped() {
            ctx.announce(message, gtk::AccessibleAnnouncementPriority::Medium);
        }
    };

    let group = adw::PreferencesGroup::new();
    group.add(&name);
    group.add(&name_error.list_row());
    group.add(&url);
    group.add(&url_error.list_row());
    let (title, label) = if is_new {
        ("New custom list", "Create List")
    } else {
        ("Edit custom list", "Save List")
    };
    let save = text_button(label, &["suggested-action", "pill"]);
    save.set_halign(Align::End);
    let content = vbox(12)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();
    append!(
        content; group, status.widget(), heading, scroller, websites_error.widget(),
            save_error.widget(), save
    );
    let dialog = dialog_shell(title, 560, &content);
    dialog.set_content_height(text_px(560));
    let pressed = presses(&dialog, &[&fetch_btn, &save]);
    present_dialog_with_focus(&dialog, &ctx.window, Some(&name));

    let mut last_refreshed = old.last_refreshed;
    while let Ok(button) = pressed.recv().await {
        errors.iter().for_each(FormError::clear);
        save_error.clear();
        status.clear();
        let focus = AsyncFocusGuard::capture(&button);
        let enable = |on| {
            fetch_btn.set_sensitive(on);
            save.set_sensitive(on);
        };
        if button == fetch_btn {
            let address = url.text().to_string();
            if let Err(e) = validate_remote_list_url(&address) {
                url_error.set(&e);
                url.grab_focus();
                continue;
            }
            enable(false);
            say(FETCHING);
            let fetched = fetch(address).await;
            enable(true);
            focus.restore();
            match fetched {
                Ok((domains, bytes, left_out)) => {
                    buffer.set_text(&domains.join("\n"));
                    last_refreshed = Some(deepwork_core::now());
                    let count = plural(domains.len(), "website", "websites");
                    say(&format!("Fetched {count} ({bytes} bytes){left_out}"));
                }
                Err(e) => {
                    status.clear();
                    url_error.set(&e);
                }
            }
            continue;
        }
        let (start, end) = buffer.bounds();
        let text = buffer.text(&start, &end, false);
        let (list, skipped) = match validate_custom_list(&name.text(), &url.text(), &text) {
            Ok(valid) => valid,
            Err((field, message)) => {
                errors[field as usize].set(&message);
                widgets![name, url, websites][field as usize].grab_focus();
                continue;
            }
        };
        let mut done = format!(
            "{} “{}”",
            if is_new { "Created" } else { "Saved" },
            list.name
        );
        if skipped > 0 {
            done += &format!(" ({} skipped)", plural(skipped, "line", "lines"));
        }
        enable(false);
        let list = CustomList {
            id: old.id.clone(),
            last_refreshed,
            ..list
        };
        let result = if is_new {
            let result = ctx.store.run(move |c| c.create_custom_list(list)).await;
            result.inspect(|_| ctx.toast(&done)).map(Some)
        } else {
            let question = question(
                "Save custom list",
                format!("Save changes to “{}”?", list.name),
                "Removing websites from a custom list used by an active block requires a short cooldown to help you stick with your focus session. You can cancel at any time to keep your current list.",
                "Save List",
                "You can now save the custom list changes, or keep your current websites.",
            );
            let changed = change(ctx, question, &done, &old.id, Some(list)).await;
            changed.map(|changed| changed.then(|| old.id.clone()))
        };
        enable(true);
        match result {
            Ok(Some(id)) => {
                close_if_open(&dialog);
                return Some(id);
            }
            Ok(None) => {}
            Err(e) => save_error.set(&e.to_string()),
        }
        focus.restore();
    }
    None
}

struct Picker {
    ctx: Rc<Ctx>,
    chosen: RefCell<Vec<String>>,
    /// These can't be unchecked, because the block is locked.
    fixed: Vec<String>,
    on_change: Box<dyn Fn(Vec<String>)>,
    custom: gtk::ListBox,
    new: gtk::Button,
    builtin: gtk::ListBox,
}

impl Picker {
    fn select(&self, id: &str, active: bool) {
        let chosen = toggle_list(
            &self.chosen.borrow(),
            id,
            active,
            &self.ctx.store.custom_lists(),
        );
        self.chosen.replace(chosen.clone());
        (self.on_change)(chosen);
    }

    /// The row of a list, with `buttons` and a box to check.
    fn row(
        self: &Rc<Self>,
        id: &str,
        kind: &str,
        [name, subtitle, icon]: [&str; 3],
        buttons: &[gtk::Button],
    ) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(glib_escape(name))
            .subtitle(glib_escape(subtitle))
            .activatable(true)
            .build();
        set_row_key(&row, id);
        row.add_prefix(&decorative_icon(icon));
        buttons.iter().for_each(|b| row.add_suffix(b));
        let is_chosen = self.chosen.borrow().iter().any(|c| c == id);
        let check = gtk::CheckButton::builder()
            .active(is_chosen)
            .valign(Align::Center)
            .build();
        set_control_name(&check, "toggle");
        if self.fixed.iter().any(|f| f == id) {
            check.set_sensitive(false);
            row.set_tooltip_text(Some("The block is locked, so this list can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        a11y::set_label(&check, &format!("Select {kind} list {name}"));
        let id = id.to_string();
        check.connect_toggled(weak!([this = self], |check| this.select(&id, check.is_active())));
        row
    }

    fn show_custom_lists(self: &Rc<Self>) {
        let custom = self.ctx.store.custom_lists();
        rebuild_listbox(&self.custom, &widgets![self.new, self.builtin], |rows| {
            if custom.is_empty() {
                let row = adw::ActionRow::builder()
                    .title("No custom lists yet")
                    .subtitle("Create a reusable list or subscribe to an HTTPS domain list URL.")
                    .activatable(false)
                    .selectable(false)
                    .focusable(false);
                rows.append(&row.build());
            }
            for list in custom.iter() {
                let mut about = vec![plural(list.websites.len(), "website", "websites")];
                about.extend(list.source_url.clone());
                let refreshed = list.last_refreshed.map(deepwork_core::format_time);
                about.extend(refreshed.map(|time| format!("Refreshed {time}")));
                let changed = Rc::new(weak!([this = self], || this.show_custom_lists()));
                let mut buttons = custom_list_buttons(&self.ctx, list, changed);
                let delete = icon_button_labeled(
                    "user-trash-symbolic",
                    "Delete list",
                    &format!("Delete custom list {}", list.name),
                );
                set_control_name(&delete, "delete");
                delete.set_sensitive(!self.fixed.contains(&list.id));
                delete.connect_clicked(with!(
                    [list],
                    weak!([this = self], |_| spawn(this.delete(list.clone())))
                ));
                buttons.push(delete);
                let texts = [&list.name, &about.join(" · "), "folder-documents-symbolic"];
                rows.append(&self.row(&list.id, "custom", texts, &buttons));
            }
        });
    }

    async fn delete(self: Rc<Self>, list: CustomList) {
        let (ctx, id, name) = (&self.ctx, &list.id, &list.name);
        let status = ctx.store.status();
        let blocks = status.iter().flat_map(|s| &s.blocks);
        let from = match blocks.filter(|b| b.config.lists.contains(id)).count() {
            0 => String::new(),
            blocks => format!(" and removes it from {}", plural(blocks, "block", "blocks")),
        };
        let text = format!("This permanently deletes the custom list{from}. This can't be undone.");
        let heading = format!("Delete “{name}”?");
        if !ask(&ctx.window, &heading, &text, ["Cancel", "Delete List"], &[]).await {
            return;
        }
        let question = Question {
            harmless: false,
            ..question(
                "Delete custom list",
                heading,
                "Deleting a custom list used by an active block requires a short cooldown to help you stick with your focus session. You can cancel at any time to keep blocking its websites.",
                "Delete List",
                "You can now delete the custom list, or keep blocking its websites.",
            )
        };
        match change(ctx, question, &format!("Deleted “{name}”"), id, None).await {
            Ok(true) => {
                self.select(id, false);
                self.show_custom_lists();
            }
            Ok(false) => {}
            Err(e) => explain(ctx, "Couldn't delete custom list", &e.to_string()),
        }
    }
}

/// Pick built-in and custom filter lists. `fixed` ones are shown checked and
/// can't be unchecked (the block is locked).
pub fn choose_lists(
    ctx: &Rc<Ctx>,
    chosen: Vec<String>,
    fixed: Vec<String>,
    on_change: impl Fn(Vec<String>) + 'static,
) {
    let new = adw::ButtonContent::builder()
        .label("New custom list")
        .icon_name("list-add-symbolic");
    let picker = Rc::new(Picker {
        ctx: ctx.clone(),
        chosen: RefCell::new(chosen),
        fixed,
        on_change: Box::new(on_change),
        custom: boxed_list("Custom lists"),
        new: gtk::Button::builder()
            .child(&new.build())
            .css_classes(["flat"])
            .build(),
        builtin: boxed_list("Built-in lists"),
    });
    let Picker {
        custom,
        new,
        builtin,
        ..
    } = &*picker;
    new.connect_clicked(weak!([picker], |_| {
        spawn(async move {
            if let Some(id) = edit_custom_list(&picker.ctx, None).await {
                picker.select(&id, true);
                picker.show_custom_lists();
            }
        })
    }));
    picker.show_custom_lists();
    for list in LISTS {
        let about = format!("{} · {}", list.description, crate::util::list_summary(list));
        builtin.append(&picker.row(list.id, "filter", [list.name, &about, list.icon], &[]));
    }

    let [custom_heading, builtin_heading] = ["Custom lists", "Built-in lists"].map(|text| {
        let heading = a11y::heading_label(text, 2, "heading");
        heading.set_xalign(0.0);
        heading
    });
    custom_heading.set_hexpand(true);
    builtin_heading.set_margin_top(6);
    let header = hbox(8).build();
    append!(header; custom_heading, new);
    let text = "Everything in a list is blocked along with the block's own websites and apps. Custom lists are shared across blocks and can be refreshed from an HTTPS URL.";
    let text = wrap_label(text).css_classes(["muted-text"]).build();
    let content = vbox(12)
        .margin_top(6)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    append!(content; text, header, custom, builtin_heading, builtin);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&adw::Clamp::builder().child(&content).build())
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let dialog = dialog_shell("Filter lists", 580, &scroller);
    dialog.set_content_height(text_px(680));
    present_dialog_with_focus(&dialog, &ctx.window, builtin.row_at_index(0).as_ref());
    // The rows don't keep it.
    dialog.connect_closed(move |_| drop(picker.clone()));
}

//! Save, delete, and unsaved-changes discard flows for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::Client;
use deepwork_core::format_time;
use deepwork_core::model::{
    BlockConfig, LockKind, validate_block_message, validate_redirect_url, weakening_reasons_with,
};
use deepwork_core::protocol::ExitCooldownAction;
use gdk::{Key, ModifierType};
use glib::Propagation;
use gtk::{gdk, glib};

use super::blocking_rules::{
    commit_pending_app, commit_pending_exception, commit_pending_site, commit_pending_url_pattern,
    commit_pending_url_pattern_exception, commit_pending_window_title,
};
use super::general::BlockPageWidgets;
use super::lock::{confirm_hardcore, needs_hardcore_confirm};
use super::{Editor, group, open_duplicate_with_return};
use crate::dialogs::{Question, run_with_cooldown};
use crate::prefs;
use crate::util::{AsyncFocusGuard, FormError, ask, can_focus, icon_button, spawn};

pub(super) fn build_actions_group(ed: &Rc<Editor>) -> adw::PreferencesGroup {
    let [duplicate, delete] = [
        ("Duplicate Block", "edit-copy-symbolic"),
        ("Delete Block", "user-trash-symbolic"),
    ]
    .map(|(title, icon)| {
        adw::ButtonRow::builder()
            .title(title)
            .start_icon_name(icon)
            .build()
    });
    duplicate.connect_activated(with!([ed], move |_| {
        spawn(with!([ed], async move {
            let source = ed.draft.borrow().original.clone();
            if ed.ctx.may_discard_edits().await {
                let return_target = ed.ctx.take_editor_return_target();
                ed.ctx.blocks_nav.pop();
                open_duplicate_with_return(&ed.ctx, &source, return_target);
            }
        }));
    }));
    delete.add_css_class("destructive-action");
    delete.set_sensitive(!ed.draft.borrow().locked);
    delete.connect_activated(with!([ed], move |row| spawn(self::delete(
        ed.clone(),
        row.clone()
    ))));
    let actions = group("", "");
    actions.add(&duplicate);
    actions.add(&delete);
    actions
}

async fn delete(ed: Rc<Editor>, row: adw::ButtonRow) {
    let (ctx, Some(id)) = (&ed.ctx, &ed.id) else {
        return;
    };
    let focus = AsyncFocusGuard::capture(&row);
    let name = ed.draft.borrow().original.name.clone();
    let text = format!("“{name}” and its settings will be removed.");
    let answers = ["Cancel", "Delete"];
    if !ask(
        &ctx.window,
        "Delete this block?",
        &text,
        answers,
        &widgets![row],
    )
    .await
    {
        return;
    }
    let question = Question {
        action: Some(ExitCooldownAction::Delete),
        title: "Delete block",
        heading: format!("Delete “{name}”?"),
        text: "Deleting an active block requires a short cooldown to help you stick with your focus session. You can cancel at any time to keep it running.".into(),
        confirm: "Delete Block",
        ready: "You can now delete the block, or keep it running.",
        harmless: false,
        ask_now: false,
    };
    row.set_sensitive(false);
    let op = with!([id], move |c: &Client| c.delete_block(&id));
    let result = run_with_cooldown(ctx, id, question, op, || row.set_sensitive(true)).await;
    row.set_sensitive(true);
    match result {
        Ok(true) => {
            prefs::remove_block_hooks(id);
            ctx.blocks_nav.pop();
            ctx.toast("Block deleted");
        }
        Ok(false) => {}
        Err(e) => {
            ctx.toast_failure("", &e);
            focus.restore();
        }
    }
}

/// What is checked when the block is saved.
pub(super) struct Checked {
    pub(super) password_error: FormError,
    pub(super) has_password: bool,
    pub(super) block_page: BlockPageWidgets,
}

pub(super) fn build_editor_page(
    ed: &Rc<Editor>,
    page_box: &gtk::Box,
    prefs: &adw::PreferencesPage,
    name: &adw::EntryRow,
    checked: Checked,
) -> adw::NavigationPage {
    let (title, label) = match ed.id {
        Some(_) => (ed.draft.borrow().config.name.clone(), "Save"),
        None => ("New block".into(), "Create"),
    };
    let save_btn = gtk::Button::with_label(label);
    save_btn.add_css_class("suggested-action");
    let back_btn = icon_button("go-previous-symbolic", "Back");
    let header = adw::HeaderBar::new();
    header.set_show_back_button(false);
    header.pack_start(&back_btn);
    header.pack_end(&save_btn);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(page_box));
    let page = adw::NavigationPage::builder()
        .title(&title)
        .child(&tv)
        .can_pop(false)
        .build();
    let stop = Rc::new(weak!([ed], || {
        ed.cancel_import();
        ed.cancel_search_announcements();
    }));
    page.connect_hidden(with!([stop], move |_| stop()));
    page.connect_destroy(move |_| stop());

    wire_discard_guard(ed, &page, &back_btn, prefs, name);
    wire_save_shortcut(&page, &save_btn);
    save_btn.connect_clicked(with!([ed], move |button| {
        if commit_pending_entries(&ed) && checked.is_valid(&ed) {
            spawn(save(ed.clone(), button.clone()));
        }
    }));
    page
}

fn wire_discard_guard(
    ed: &Rc<Editor>,
    page: &adw::NavigationPage,
    back_btn: &gtk::Button,
    prefs: &adw::PreferencesPage,
    name: &adw::EntryRow,
) {
    let may_discard = with!([ed, prefs, name], move || {
        with!([ed, prefs, name], async move {
            if !ed.is_dirty() {
                return true;
            }
            if ed.discard_dialog_open.replace(true) {
                return false;
            }
            let ctx = &ed.ctx;
            let before = gtk::prelude::GtkWindowExt::focus(&ctx.window);
            let text = "Your changes to this block haven't been saved yet.";
            let answers = ["Keep Editing", "Discard Changes"];
            let heading = "Discard unsaved changes?";
            let discards = ask(&ctx.window, heading, text, answers, &widgets![name]).await;
            ed.discard_dialog_open.set(false);
            if !discards {
                if ctx.current_page() != "focus" {
                    ctx.go("focus");
                }
                let before = before.filter(|w| can_focus(w) && w.is_ancestor(&prefs));
                before.unwrap_or(name.upcast()).grab_focus();
            }
            discards
        })
    });
    let leave = Rc::new(with!([ctx = ed.ctx], move || {
        spawn(with!([ctx], async move {
            if ctx.may_discard_edits().await {
                ctx.blocks_nav.pop();
            }
        }));
    }));
    back_btn.connect_clicked(with!([leave], move |_| leave()));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, mods| {
        let (alt, others) = (
            ModifierType::ALT_MASK,
            ModifierType::CONTROL_MASK | ModifierType::SUPER_MASK,
        );
        let wanted = match key {
            Key::Escape => ModifierType::empty(),
            Key::Left => alt,
            _ => return Propagation::Proceed,
        };
        if mods & (alt | others) != wanted {
            return Propagation::Proceed;
        }
        leave();
        Propagation::Stop
    });
    page.add_controller(keys);
    ed.ctx.register_editor_guard(
        page,
        Rc::new(with!([ed], move || ed.is_dirty())),
        Rc::new(move || Box::pin(may_discard())),
    );
}

fn wire_save_shortcut(page: &adw::NavigationPage, save: &gtk::Button) {
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_scope(gtk::ShortcutScope::Managed);
    let action = gtk::CallbackAction::new(with!([save], move |_, _| {
        if save.is_sensitive() && save.is_mapped() {
            save.emit_clicked();
            Propagation::Stop
        } else {
            Propagation::Proceed
        }
    }));
    let trigger = gtk::ShortcutTrigger::parse_string("<Control>s");
    shortcuts.add_shortcut(gtk::Shortcut::new(trigger, Some(action)));
    page.add_controller(shortcuts);
}

/// Adds what was typed into the entries and not confirmed yet.
fn commit_pending_entries(ed: &Rc<Editor>) -> bool {
    type Commit = fn(&Rc<Editor>) -> bool;
    let entries: [(Commit, &adw::EntryRow); 6] = [
        (commit_pending_site, &ed.add_site),
        (commit_pending_exception, &ed.add_exception),
        (commit_pending_url_pattern, &ed.add_url_pattern),
        (
            commit_pending_url_pattern_exception,
            &ed.add_url_pattern_exception,
        ),
        (commit_pending_app, &ed.add_app),
        (commit_pending_window_title, &ed.add_window_title),
    ];
    let wrong = entries.iter().find(|(commit, _)| !commit(ed));
    wrong.map(|(_, entry)| entry.grab_focus()).is_none()
}

impl Checked {
    fn is_valid(&self, ed: &Editor) -> bool {
        let cfg = &ed.draft.borrow().config;
        let page = &self.block_page;
        let has_password = self.has_password || !ed.password.text().is_empty();
        let password = if cfg.lock == LockKind::Password && !has_password {
            Some("Enter a password for the password lock".into())
        } else {
            None
        };
        let checks = [
            (
                &page.message_error,
                page.message_row.upcast_ref::<gtk::Widget>(),
                validate_block_message(&cfg.block_message)
                    .err()
                    .map(|e| e.0),
            ),
            (
                &page.redirect_error,
                page.redirect_row.upcast_ref(),
                validate_redirect_url(&cfg.redirect_url).err().map(|e| e.0),
            ),
            (&self.password_error, ed.password.upcast_ref(), password),
        ];
        checks.into_iter().all(|(error, widget, wrong)| {
            match &wrong {
                Some(wrong) => {
                    error.set(wrong);
                    widget.grab_focus();
                }
                None => error.clear(),
            }
            wrong.is_none()
        })
    }
}

/// Asks before a strict block can't be changed for a while.
async fn confirm_protect(ed: &Editor, cfg: &BlockConfig, button: &gtk::Button) -> bool {
    let before = ed
        .id
        .as_ref()
        .map(|_| ed.draft.borrow().original.protect_until);
    let is_new = before.is_none_or(|before| (cfg.protect_until - before).abs() > 1.0);
    if !cfg.lock.is_strict() || cfg.protect_until <= deepwork_core::now() || !is_new {
        return true;
    }
    let (name, lock, until) = (&cfg.name, cfg.lock.label(), format_time(cfg.protect_until));
    let text = format!(
        "“{name}” uses {lock} lock and its settings will stay protected until {until}.\n\nYou will not be able to stop, delete, or weaken this block until then."
    );
    let heading = "Protect settings with strict lock?";
    let answers = ["Cancel", "Protect Settings"];
    ask(&ed.ctx.window, heading, &text, answers, &widgets![button]).await
}

async fn save(ed: Rc<Editor>, button: gtk::Button) {
    let ctx = &ed.ctx;
    let focus = AsyncFocusGuard::capture(&button);
    let (cfg, original) = {
        let draft = ed.draft.borrow();
        (draft.config.clone(), draft.original.clone())
    };
    let password = Some(ed.password.text().to_string()).filter(|p| !p.is_empty());
    let hooks = ed.hooks.borrow().clone();
    if needs_hardcore_confirm(cfg.lock, original.lock) && !confirm_hardcore(&ed).await {
        return;
    }
    if !confirm_protect(&ed, &cfg, &button).await {
        return;
    }
    button.set_sensitive(false);
    let saved = if let Some(id) = &ed.id {
        let lists = ctx.store.custom_lists();
        let weaker = weakening_reasons_with(&original, &cfg, &lists, &lists, password.is_some());
        let what = match weaker.is_empty() {
            true => "Weakening an active block".to_string(),
            false => {
                format!(
                    "Saving changes that weaken an active block ({})",
                    weaker.join(", ")
                )
            }
        };
        let question = Question {
            action: Some(ExitCooldownAction::Update),
            title: "Save weakening changes",
            heading: format!("Weaken “{}”?", original.name),
            text: format!(
                "{what} requires a short cooldown to help you stick with your focus session. You can cancel at any time to keep it running."
            ),
            confirm: "Save Changes",
            ready: "You can now save your changes, or keep the block running as it is.",
            harmless: false,
            ask_now: false,
        };
        let op = with!([id], move |c: &Client| {
            c.update_block(&id, cfg.clone(), password.clone())
        });
        let saved = run_with_cooldown(ctx, id, question, op, || button.set_sensitive(true)).await;
        saved.map(|saved| saved.then(|| id.clone()))
    } else {
        ctx.store
            .run(move |c| c.create_block(cfg, password))
            .await
            .map(Some)
    };
    button.set_sensitive(true);
    match saved {
        Ok(Some(id)) => {
            prefs::save_block_hooks(&id, hooks);
            if ed.id.is_none() {
                ctx.set_editor_return_block_id(Some(id));
            }
            ctx.blocks_nav.pop();
            ctx.toast(if ed.id.is_some() {
                "Saved"
            } else {
                "Block created"
            });
        }
        Ok(None) => {}
        Err(e) => {
            ctx.toast_failure("", &e);
            focus.restore();
        }
    }
}

#[cfg(test)]
mod tests;

//! Save, delete, and unsaved-changes discard flows for the block editor.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::format_time;
use deepwork_core::model::{
    BlockConfig, LockKind, validate_block_message, validate_redirect_url, weakening_reasons_with,
};
use deepwork_core::protocol::{ErrorCode, ExitCooldownAction};
use gtk::{gdk, glib};

use super::blocking_rules::{
    commit_pending_app, commit_pending_exception, commit_pending_site, commit_pending_url_pattern,
    commit_pending_url_pattern_exception, commit_pending_window_title,
};
use super::general::BlockPageWidgets;
use super::lock::confirm_hardcore;
use super::{Editor, group, needs_hardcore_confirm, open_duplicate_with_return};
use crate::dialogs;
use crate::prefs::{self, HookSet};
use crate::util::{AsyncFocusGuard, FormError, icon_button, present_alert_dialog_with_focus};
use crate::window::{ConfirmDiscardFn, DiscardAction};

pub(super) fn build_actions_group(ed: &Rc<Editor>) -> adw::PreferencesGroup {
    let locked = ed.draft.borrow().locked;
    let actions = group("", "");
    let dup = adw::ButtonRow::builder()
        .title("Duplicate Block")
        .start_icon_name("edit-copy-symbolic")
        .build();
    {
        let ed = ed.clone();
        dup.connect_activated(move |_| {
            let ctx = ed.ctx.clone();
            let source = ed.draft.borrow().original.clone();
            ed.ctx.confirm_discard_editor(Rc::new(move || {
                let return_target = ctx.take_editor_return_target();
                ctx.blocks_nav.pop();
                open_duplicate_with_return(&ctx, &source, return_target);
            }));
        });
    }
    actions.add(&dup);

    let del = adw::ButtonRow::builder()
        .title("Delete Block")
        .start_icon_name("user-trash-symbolic")
        .build();
    del.add_css_class("destructive-action");
    del.set_sensitive(!locked);
    let ed = ed.clone();
    del.connect_activated(move |del_btn| {
        let focus_guard = AsyncFocusGuard::capture(del_btn);
        let d = adw::AlertDialog::new(
            Some("Delete this block?"),
            Some(&format!(
                "“{}” and its settings will be removed.",
                ed.draft.borrow().original.name
            )),
        );
        d.add_response("cancel", "Cancel");
        d.add_response("delete", "Delete");
        d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");
        let (ed2, del_btn_cb) = (ed.clone(), del_btn.clone());
        present_alert_dialog_with_focus(&d, &ed.ctx.window, &[del_btn.upcast_ref()], move |r| {
            if r == "delete"
                && let Some(id) = ed2.id.clone()
            {
                del_btn_cb.set_sensitive(false);
                let block_name = ed2.draft.borrow().original.name.clone();
                let (ed3, del_btn, id_rpc, id_cd, focus_guard) = (
                    ed2.clone(),
                    del_btn_cb.clone(),
                    id.clone(),
                    id,
                    focus_guard.clone(),
                );
                ed2.ctx.store.run_and_refresh(
                    move |c| c.delete_block(&id_rpc),
                    move |res| match res {
                        Ok(()) => {
                            prefs::remove_block_hooks(&id_cd);
                            ed3.ctx.blocks_nav.pop();
                            ed3.ctx.toast("Block deleted");
                        }
                        Err(ClientError::Refused {
                            code: Some(ErrorCode::Cooldown),
                            ..
                        }) => {
                            del_btn.set_sensitive(true);
                            let id_op = id_cd.clone();
                            let id_cleanup = id_cd.clone();
                            let ctx_done = ed3.ctx.clone();
                            dialogs::confirm_action_with_cooldown(
                                &ed3.ctx,
                                id_cd,
                                dialogs::CooldownDialogSpec {
                                    action: ExitCooldownAction::Delete,
                                    window_title: "Delete block".into(),
                                    heading: format!("Delete “{block_name}”?"),
                                    description: "Deleting an active block requires a short \
                                                      cooldown to help you stick with your focus \
                                                      session. You can cancel at any time to keep \
                                                      it running."
                                        .into(),
                                    confirm_label: "Delete Block".into(),
                                    ready_detail: "You can now delete the block, or keep it \
                                                       running."
                                        .into(),
                                    destructive: true,
                                    arm_on_open: false,
                                },
                                Arc::new(move |c| c.delete_block(&id_op)),
                                move || {
                                    prefs::remove_block_hooks(&id_cleanup);
                                    ctx_done.blocks_nav.pop();
                                    ctx_done.toast("Block deleted");
                                },
                            );
                        }
                        Err(e) => {
                            ed3.ctx
                                .toast_error(&crate::util::log_and_format_client_error(&e));
                            del_btn.set_sensitive(true);
                            focus_guard.restore();
                        }
                    },
                );
            }
        });
    });
    actions.add(&del);
    actions
}

pub(super) fn build_editor_page(
    ed: &Rc<Editor>,
    page_box: &gtk::Box,
    prefs: &adw::PreferencesPage,
    name: &adw::EntryRow,
    password_error: FormError,
    has_password: bool,
    block_page: BlockPageWidgets,
) -> adw::NavigationPage {
    let is_edit = ed.id.is_some();
    let save = gtk::Button::builder()
        .label(if is_edit { "Save" } else { "Create" })
        .build();
    save.add_css_class("suggested-action");
    let header = adw::HeaderBar::new();
    header.set_show_back_button(false);
    let back_btn = icon_button("go-previous-symbolic", "Back");
    header.pack_start(&back_btn);
    header.pack_end(&save);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(page_box));
    let title = if is_edit {
        ed.draft.borrow().config.name.clone()
    } else {
        "New block".into()
    };
    let page = adw::NavigationPage::builder()
        .title(&title)
        .child(&tv)
        .can_pop(false)
        .build();
    {
        let ed_cancel = Rc::downgrade(ed);
        page.connect_hidden(move |_| {
            if let Some(ed) = ed_cancel.upgrade() {
                ed.cancel_import();
                ed.cancel_search_announcements();
            }
        });
    }
    {
        let ed_cancel = Rc::downgrade(ed);
        page.connect_destroy(move |_| {
            if let Some(ed) = ed_cancel.upgrade() {
                ed.cancel_import();
                ed.cancel_search_announcements();
            }
        });
    }

    wire_discard_guard(ed, &page, &back_btn, prefs, name);
    wire_save_button(ed, &page, &save, password_error, has_password, block_page);
    page
}

fn wire_discard_guard(
    ed: &Rc<Editor>,
    page: &adw::NavigationPage,
    back_btn: &gtk::Button,
    prefs: &adw::PreferencesPage,
    name: &adw::EntryRow,
) {
    let confirm_discard: ConfirmDiscardFn = {
        let (ed, prefs, name) = (ed.clone(), prefs.clone(), name.clone());
        Rc::new(move |on_discard: DiscardAction| {
            if !ed.is_dirty() {
                on_discard();
                return;
            }
            if ed.discard_dialog_open.replace(true) {
                return;
            }
            let prev_focus = gtk::prelude::GtkWindowExt::focus(&ed.ctx.window);
            let d = adw::AlertDialog::new(
                Some("Discard unsaved changes?"),
                Some("Your changes to this block haven't been saved yet."),
            );
            d.add_response("keep", "Keep Editing");
            d.add_response("discard", "Discard Changes");
            d.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
            d.set_default_response(Some("keep"));
            d.set_close_response("keep");
            let (ed2, prefs, name_cb) = (ed.clone(), prefs.clone(), name.clone());
            present_alert_dialog_with_focus(&d, &ed.ctx.window, &[name.upcast_ref()], move |r| {
                ed2.discard_dialog_open.set(false);
                if r == "discard" {
                    on_discard();
                } else {
                    if ed2.ctx.current_page() != "focus" {
                        ed2.ctx.go("focus");
                    }
                    if let Some(prev) = &prev_focus
                        && prev.is_visible()
                        && prev.is_sensitive()
                        && prev.is_ancestor(prefs.upcast_ref::<gtk::Widget>())
                    {
                        prev.grab_focus();
                    } else {
                        name_cb.grab_focus();
                    }
                }
            });
        })
    };
    let request_pop: Rc<dyn Fn()> = {
        let (ed, confirm_discard) = (ed.clone(), confirm_discard.clone());
        Rc::new(move || {
            let ctx = ed.ctx.clone();
            confirm_discard(Rc::new(move || {
                ctx.blocks_nav.pop();
            }));
        })
    };
    {
        let request_pop = request_pop.clone();
        back_btn.connect_clicked(move |_| request_pop());
    }
    {
        let key_ctrl = gtk::EventControllerKey::new();
        let request_pop = request_pop.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let nav_mods = gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK;
            let is_escape = key == gdk::Key::Escape && !mods.intersects(nav_mods);
            let is_alt_left = key == gdk::Key::Left
                && mods.contains(gdk::ModifierType::ALT_MASK)
                && !mods
                    .intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SUPER_MASK);
            if is_escape || is_alt_left {
                request_pop();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        page.add_controller(key_ctrl);
    }
    {
        let ed_dirty = ed.clone();
        ed.ctx.register_editor_guard(
            page,
            Rc::new(move || ed_dirty.is_dirty()),
            confirm_discard.clone(),
        );
    }
}

struct SaveRequest {
    ed: Rc<Editor>,
    btn: gtk::Button,
    cfg: BlockConfig,
    original: BlockConfig,
    hooks: HookSet,
    password: Option<String>,
    id_opt: Option<String>,
    focus_guard: AsyncFocusGuard,
}

fn wire_save_shortcut(page: &adw::NavigationPage, save: &gtk::Button) {
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_scope(gtk::ShortcutScope::Managed);
    let save_btn = save.clone();
    let action = gtk::CallbackAction::new(move |_, _| {
        if save_btn.is_sensitive() && save_btn.is_mapped() {
            save_btn.emit_clicked();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>s"),
        Some(action),
    ));
    page.add_controller(shortcuts);
}

fn commit_pending_entries(ed: &Rc<Editor>) -> bool {
    if !commit_pending_site(ed) {
        ed.add_site.grab_focus();
        return false;
    }
    if !commit_pending_exception(ed) {
        ed.add_exception.grab_focus();
        return false;
    }
    if !commit_pending_url_pattern(ed) {
        ed.add_url_pattern.grab_focus();
        return false;
    }
    if !commit_pending_url_pattern_exception(ed) {
        ed.add_url_pattern_exception.grab_focus();
        return false;
    }
    if !commit_pending_app(ed) {
        ed.add_app.grab_focus();
        return false;
    }
    if !commit_pending_window_title(ed) {
        ed.add_window_title.grab_focus();
        return false;
    }
    true
}

fn validate_password(
    ed: &Editor,
    cfg: &BlockConfig,
    password_error: &FormError,
    has_password: bool,
) -> bool {
    if cfg.lock == LockKind::Password && ed.password.text().is_empty() && !has_password {
        password_error.set("Enter a password for the password lock");
        ed.password.grab_focus();
        return false;
    }
    password_error.clear();
    true
}

fn present_save_cooldown_dialog(req: SaveRequest) {
    let Some(id) = req.id_opt else {
        req.ed.ctx.toast("Cooldown active. Try again shortly.");
        req.focus_guard.restore();
        return;
    };
    let custom_lists = req.ed.ctx.store.custom_lists();
    let reasons = weakening_reasons_with(
        &req.original,
        &req.cfg,
        &custom_lists,
        &custom_lists,
        req.password.is_some(),
    );
    let description = if reasons.is_empty() {
        "Weakening an active block requires a short cooldown to help you stick with your focus \
         session. You can cancel at any time to keep it running."
            .to_string()
    } else {
        format!(
            "Saving changes that weaken an active block ({}) requires a short cooldown to help \
             you stick with your focus session. You can cancel at any time to keep it running.",
            reasons.join(", ")
        )
    };
    let id_op = id.clone();
    let id_hooks = id.clone();
    let hooks_to_save = req.hooks;
    let cfg_op = req.cfg;
    let pw_op = req.password;
    let ctx_done = req.ed.ctx.clone();
    dialogs::confirm_action_with_cooldown(
        &req.ed.ctx,
        id,
        dialogs::CooldownDialogSpec {
            action: ExitCooldownAction::Update,
            window_title: "Save weakening changes".into(),
            heading: format!("Weaken “{}”?", req.original.name),
            description,
            confirm_label: "Save Changes".into(),
            ready_detail: "You can now save your changes, or keep the block running as it is."
                .into(),
            destructive: true,
            arm_on_open: false,
        },
        Arc::new(move |c| c.update_block(&id_op, cfg_op.clone(), pw_op.clone())),
        move || {
            prefs::save_block_hooks(&id_hooks, hooks_to_save.clone());
            ctx_done.blocks_nav.pop();
            ctx_done.toast("Saved");
        },
    );
}

fn handle_save_result(req: SaveRequest, res: Result<Option<String>, ClientError>) {
    req.btn.set_sensitive(true);
    match res {
        Ok(created_id) => {
            let is_edit = req.id_opt.is_some();
            if let Some(target_id) = req.id_opt.as_deref().or(created_id.as_deref()) {
                prefs::save_block_hooks(target_id, req.hooks);
            }
            if let Some(new_id) = created_id {
                req.ed.ctx.set_editor_return_block_id(Some(new_id));
            }
            req.ed.ctx.blocks_nav.pop();
            req.ed
                .ctx
                .toast(if is_edit { "Saved" } else { "Block created" });
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            ..
        }) => present_save_cooldown_dialog(req),
        Err(e) => {
            req.ed
                .ctx
                .toast_error(&crate::util::log_and_format_client_error(&e));
            req.focus_guard.restore();
        }
    }
}

fn execute_save(req: SaveRequest) {
    req.btn.set_sensitive(false);
    let id_rpc = req.id_opt.clone();
    let cfg_rpc = req.cfg.clone();
    let pw_rpc = req.password.clone();
    let ctx = req.ed.ctx.clone();
    ctx.store.run_and_refresh(
        move |c| match &id_rpc {
            Some(id) => c.update_block(id, cfg_rpc, pw_rpc).map(|()| None),
            None => c.create_block(cfg_rpc, pw_rpc).map(Some),
        },
        move |res| handle_save_result(req, res),
    );
}

fn confirm_protect_if_needed(req: SaveRequest) {
    let is_edit = req.id_opt.is_some();
    let needs_protect_confirm = req.cfg.lock.is_strict()
        && req.cfg.protect_until > deepwork_core::now()
        && (!is_edit || (req.cfg.protect_until - req.original.protect_until).abs() > 1.0);
    if !needs_protect_confirm {
        execute_save(req);
        return;
    }
    let until = format_time(req.cfg.protect_until);
    let d = adw::AlertDialog::new(
        Some("Protect settings with strict lock?"),
        Some(&format!(
            "“{}” uses {} lock and its settings will stay protected until {until}.\n\n\
             You will not be able to stop, delete, or weaken this block until then.",
            req.cfg.name,
            req.cfg.lock.label(),
        )),
    );
    d.add_response("cancel", "Cancel");
    d.add_response("confirm", "Protect Settings");
    d.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let window = req.ed.ctx.window.clone();
    let fallback_btn = req.btn.clone();
    let pending = Cell::new(Some(req));
    present_alert_dialog_with_focus(&d, &window, &[fallback_btn.upcast_ref()], move |resp| {
        if resp == "confirm"
            && let Some(req) = pending.take()
        {
            execute_save(req);
        }
    });
}

fn validate_block_page(cfg: &BlockConfig, block_page: &BlockPageWidgets) -> bool {
    if let Err(e) = validate_block_message(&cfg.block_message) {
        block_page.message_error.set(&e.0);
        block_page.message_row.grab_focus();
        return false;
    }
    block_page.message_error.clear();
    if let Err(e) = validate_redirect_url(&cfg.redirect_url) {
        block_page.redirect_error.set(&e.0);
        block_page.redirect_row.grab_focus();
        return false;
    }
    block_page.redirect_error.clear();
    true
}

fn wire_save_button(
    ed: &Rc<Editor>,
    page: &adw::NavigationPage,
    save: &gtk::Button,
    password_error: FormError,
    has_password: bool,
    block_page: BlockPageWidgets,
) {
    wire_save_shortcut(page, save);
    let ed = ed.clone();
    save.connect_clicked(move |btn| {
        if !commit_pending_entries(&ed) {
            return;
        }
        let (cfg, original) = {
            let d = ed.draft.borrow();
            (d.config.clone(), d.original.clone())
        };
        if !validate_block_page(&cfg, &block_page) {
            return;
        }
        if !validate_password(&ed, &cfg, &password_error, has_password) {
            return;
        }
        let req = SaveRequest {
            ed: ed.clone(),
            btn: btn.clone(),
            cfg,
            original,
            hooks: ed.hooks.borrow().clone(),
            password: Some(ed.password.text().to_string()).filter(|p| !p.is_empty()),
            id_opt: ed.id.clone(),
            focus_guard: AsyncFocusGuard::capture(btn),
        };
        if needs_hardcore_confirm(req.cfg.lock, req.original.lock) {
            let ed_confirm = req.ed.clone();
            confirm_hardcore(&ed_confirm, move || confirm_protect_if_needed(req));
        } else {
            confirm_protect_if_needed(req);
        }
    });
}

#[cfg(test)]
mod tests;

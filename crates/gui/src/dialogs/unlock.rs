use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, UnlockScope};
use deepwork_core::{format_clock, format_time};

use super::{big_button, dialog_shell, explain, for_each_text_descendant, loading_view, vbox};
use crate::a11y;
use crate::util::{AsyncFocusGuard, FormError, present_dialog_with_focus};
use crate::window::Ctx;

fn after_unlock(ctx: &Rc<Ctx>, scope: UnlockScope, name: &str) {
    match scope {
        UnlockScope::Settings => explain(
            ctx,
            "Settings unlocked for 15 minutes",
            &format!(
                "You can change or delete “{name}” for the next 15 minutes. \
                 If you leave it as it is, the lock comes back on its own."
            ),
        ),
        UnlockScope::Session => explain(
            ctx,
            "Session unlocked for 5 minutes",
            &format!(
                "“{name}” stays unlocked for 5 minutes. You can stop it from Focus or the tray; \
                 otherwise the lock comes back on its own."
            ),
        ),
    }
}

/// Find the `GtkText` inside an entry so we can intercept pastes.
fn block_paste(entry: &impl IsA<gtk::Widget>, on_paste: Rc<dyn Fn()>) {
    for_each_text_descendant(entry.upcast_ref(), &mut |text| {
        let on_paste = on_paste.clone();
        text.connect_paste_clipboard(move |t| {
            t.stop_signal_emission_by_name("paste-clipboard");
            on_paste();
        });
    });
}

pub fn unlock(ctx: &Rc<Ctx>, block: &BlockStatus) {
    unlock_then(ctx, block, UnlockScope::Session, Rc::new(|| {}));
}

/// Unlock a running block's session or its protected settings, the way its lock
/// type allows. `then` runs after a successful unlock.
pub fn unlock_then(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    let name = block.config.name.clone();
    let protected_only = scope == UnlockScope::Settings && block.protected && !block.active;
    let until = format_time(block.config.protect_until);
    match block.config.lock {
        LockKind::Strict | LockKind::Hardcore => explain(
            ctx,
            if block.config.lock == LockKind::Hardcore {
                "Hardcore lock"
            } else {
                "Strict lock"
            },
            &if protected_only {
                format!("“{name}” is strict, so its settings stay protected until {until}.")
            } else {
                format!("“{name}” can't be unlocked. It ends on its own when the time is up.")
            },
        ),
        LockKind::Restart => explain(
            ctx,
            "Unlocks after a restart",
            &if protected_only {
                format!(
                    "“{name}” stays protected until you restart your computer (or until {until})."
                )
            } else {
                format!(
                    "“{name}” unlocks after you restart your computer. Blocking stays on until then."
                )
            },
        ),
        LockKind::Random => unlock_random(ctx, block, scope, then),
        LockKind::Password => unlock_password(ctx, block, scope, then),
        LockKind::Cooldown => unlock_cooldown(ctx, block, scope, then),
        LockKind::None if block.protected => explain(
            ctx,
            "Settings are protected",
            &format!("“{name}” is protected until {until}."),
        ),
        LockKind::None => {}
    }
}

struct UnlockSubmit {
    ctx: Rc<Ctx>,
    dialog: adw::Dialog,
    input: gtk::Widget,
    error: FormError,
    go: gtk::Button,
    id: String,
    name: String,
    scope: UnlockScope,
    in_flight: Rc<Cell<bool>>,
    then: Rc<dyn Fn()>,
}

impl UnlockSubmit {
    fn run(&self, response: String, on_error: impl FnOnce(String, AsyncFocusGuard) + 'static) {
        if self.in_flight.get() {
            return;
        }
        let focus_guard = AsyncFocusGuard::capture_any(
            &[self.go.upcast_ref(), self.input.upcast_ref()],
            &self.input,
        );
        self.in_flight.set(true);
        self.go.set_sensitive(false);
        self.input.set_sensitive(false);
        let (ctx, dialog, error, id, name, scope, in_flight, then) = (
            self.ctx.clone(),
            self.dialog.clone(),
            self.error.clone(),
            self.id.clone(),
            self.name.clone(),
            self.scope,
            self.in_flight.clone(),
            self.then.clone(),
        );
        self.ctx.store.run_and_refresh(
            move |c| c.unlock(&id, &response, scope),
            move |res| match res {
                Ok(_) => {
                    in_flight.set(false);
                    error.clear();
                    dialog.close();
                    then();
                    after_unlock(&ctx, scope, &name);
                }
                Err(e) => {
                    let err_msg = crate::util::log_and_format_client_error(&e);
                    error.set(&err_msg);
                    on_error(err_msg, focus_guard);
                }
            },
        );
    }

    fn finish_error(&self) {
        self.in_flight.set(false);
        self.input.set_sensitive(true);
    }
}

fn unlock_random(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    let stack = gtk::Stack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();

    stack.add_named(&loading_view("Loading challenge…"), Some("loading"));

    let content = vbox(14);
    let instruction = gtk::Label::builder()
        .label("To unlock, type the characters below exactly as shown. Pasting is turned off.")
        .wrap(true)
        .xalign(0.0)
        .build();
    content.append(&instruction);
    let shown = gtk::Label::builder()
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::Char)
        .selectable(true)
        .xalign(0.0)
        .css_classes(["challenge"])
        .build();
    // Line breaks must not add hyphens that look like part of the text.
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
    shown.set_attributes(Some(&attrs));
    content.append(&shown);
    let entry = gtk::Entry::builder().placeholder_text("Type here…").build();
    a11y::set_label(&entry, "Challenge text");
    entry.add_css_class("monospace");
    let entry_error = FormError::new(&entry);
    const PASTE_DISABLED_MSG: &str = "Pasting is disabled. Type one character at a time.";
    {
        let entry_ref = entry.clone();
        let entry_error = entry_error.clone();
        block_paste(
            &entry,
            Rc::new(move || {
                entry_ref.error_bell();
                entry_error.set(PASTE_DISABLED_MSG);
            }),
        );
    }
    content.append(&entry);
    content.append(entry_error.widget());
    let progress = gtk::Label::builder()
        .xalign(1.0)
        .css_classes(["muted-text", "numeric", "caption"])
        .build();
    content.append(&progress);
    a11y::set_described_by(
        &entry,
        &[
            instruction.upcast_ref(),
            shown.upcast_ref(),
            progress.upcast_ref(),
        ],
    );
    let go = big_button("Unlock", "destructive-action");
    go.set_sensitive(false);
    content.append(&go);
    stack.add_named(&content, Some("challenge"));
    stack.set_visible_child_name("loading");

    let dialog = dialog_shell("Unlock", 520, &stack);
    dialog.present(Some(&ctx.window));

    let id_rpc = block.id.clone();
    let id = block.id.clone();
    let name = block.config.name.clone();
    let ctx2 = ctx.clone();
    ctx.act(
        move |c| c.unlock_challenge(&id_rpc, scope),
        move |res| {
            let Some(challenge) = res else {
                dialog.close();
                return;
            };
            let current_challenge = Rc::new(RefCell::new(challenge));
            shown.set_label(&current_challenge.borrow());
            progress.set_label(&format!(
                "0 / {} correct",
                current_challenge.borrow().chars().count()
            ));
            let last = Rc::new(RefCell::new(String::new()));
            let guard = Rc::new(Cell::new(false));
            let in_flight = Rc::new(Cell::new(false));
            {
                let (current_challenge, go, progress, last, guard, in_flight, entry_error) = (
                    current_challenge.clone(),
                    go.clone(),
                    progress.clone(),
                    last.clone(),
                    guard.clone(),
                    in_flight.clone(),
                    entry_error.clone(),
                );
                entry.connect_changed(move |e| {
                    if guard.get() {
                        return;
                    }
                    let text = e.text().to_string();
                    // Typing adds one character at a time; anything bigger is a paste or drop.
                    if text.chars().count() > last.borrow().chars().count() + 1 {
                        guard.set(true);
                        e.set_text(&last.borrow());
                        e.set_position(-1);
                        guard.set(false);
                        e.error_bell();
                        entry_error.set(PASTE_DISABLED_MSG);
                        return;
                    }
                    *last.borrow_mut() = text.clone();
                    let challenge = current_challenge.borrow();
                    let correct = challenge
                        .chars()
                        .zip(text.chars())
                        .take_while(|(a, b)| a == b)
                        .count();
                    progress.set_label(&format!(
                        "{correct} / {} correct",
                        challenge.chars().count()
                    ));
                    if text.chars().count() > correct {
                        let msg = format!(
                            "Character {} doesn't match the challenge text.",
                            correct + 1
                        );
                        if !entry_error.is_showing(&msg) {
                            entry_error.set(&msg);
                        }
                    } else {
                        entry_error.clear();
                    }
                    go.set_sensitive(!in_flight.get() && text.as_str() == challenge.as_str());
                });
            }
            let submitter = Rc::new(UnlockSubmit {
                ctx: ctx2.clone(),
                dialog: dialog.clone(),
                input: entry.clone().upcast(),
                error: entry_error.clone(),
                go: go.clone(),
                id: id.clone(),
                name: name.clone(),
                scope,
                in_flight,
                then: then.clone(),
            });
            let submit: Rc<dyn Fn()> = {
                let (submitter, shown, entry, progress, current_challenge, last, guard) = (
                    submitter,
                    shown.clone(),
                    entry.clone(),
                    progress.clone(),
                    current_challenge.clone(),
                    last.clone(),
                    guard.clone(),
                );
                Rc::new(move || {
                    let response = entry.text().to_string();
                    let (submitter2, shown, entry, progress, current_challenge, last, guard) = (
                        submitter.clone(),
                        shown.clone(),
                        entry.clone(),
                        progress.clone(),
                        current_challenge.clone(),
                        last.clone(),
                        guard.clone(),
                    );
                    submitter.run(response, move |err_msg, focus_guard| {
                        let ctx = submitter2.ctx.clone();
                        let id_refresh = submitter2.id.clone();
                        let scope = submitter2.scope;
                        ctx.store.run_and_refresh(
                            move |c| c.unlock_challenge(&id_refresh, scope),
                            move |refresh_res| {
                                if let Ok(next_challenge) = refresh_res {
                                    *current_challenge.borrow_mut() = next_challenge.clone();
                                    shown.set_label(&next_challenge);
                                    guard.set(true);
                                    last.borrow_mut().clear();
                                    entry.set_text("");
                                    guard.set(false);
                                    progress.set_label(&format!(
                                        "0 / {} correct",
                                        next_challenge.chars().count()
                                    ));
                                    submitter2.go.set_sensitive(false);
                                } else {
                                    submitter2.go.set_sensitive(
                                        entry.text().as_str()
                                            == current_challenge.borrow().as_str(),
                                    );
                                }
                                submitter2.finish_error();
                                submitter2.error.set(&err_msg);
                                focus_guard.restore();
                            },
                        );
                    });
                })
            };
            {
                let submit = submit.clone();
                go.connect_clicked(move |_| submit());
            }
            {
                let go = go.clone();
                entry.connect_activate(move |_| {
                    if go.is_sensitive() {
                        submit();
                    }
                });
            }
            stack.set_visible_child_name("challenge");
            entry.grab_focus();
        },
    );
}

fn unlock_password(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    let content = vbox(14);
    content.append(
        &gtk::Label::builder()
            .label(format!(
                "“{}” is protected by a password. Ask the person who set it.",
                block.config.name
            ))
            .wrap(true)
            .xalign(0.0)
            .build(),
    );
    let pw = adw::PasswordEntryRow::builder().title("Password").build();
    let pw_error = FormError::new(&pw);
    pw_error.clear_on_changed(&pw);
    let group = adw::PreferencesGroup::new();
    group.add(&pw);
    group.add(pw_error.widget());
    content.append(&group);
    let go = big_button("Unlock", "destructive-action");
    content.append(&go);
    let dialog = dialog_shell("Unlock", 420, &content);
    let submitter = Rc::new(UnlockSubmit {
        ctx: ctx.clone(),
        dialog: dialog.clone(),
        input: pw.clone().upcast(),
        error: pw_error,
        go: go.clone(),
        id: block.id.clone(),
        name: block.config.name.clone(),
        scope,
        in_flight: Rc::new(Cell::new(false)),
        then,
    });
    let submit: Rc<dyn Fn()> = {
        let (submitter, pw) = (submitter, pw.clone());
        Rc::new(move || {
            let text = pw.text().to_string();
            let submitter2 = submitter.clone();
            submitter.run(text, move |_, focus_guard| {
                submitter2.finish_error();
                submitter2.go.set_sensitive(true);
                focus_guard.restore();
            });
        })
    };
    {
        let submit = submit.clone();
        go.connect_clicked(move |_| submit());
    }
    pw.connect_entry_activated(move |_| submit());
    present_dialog_with_focus(&dialog, &ctx.window, Some(&pw));
}

fn unlock_cooldown(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    let content = vbox(14);
    let status_label = gtk::Label::builder().wrap(true).xalign(0.0).build();
    let timer_label = gtk::Label::builder()
        .css_classes(["duration-big", "numeric"])
        .halign(gtk::Align::Center)
        .build();
    let detail_label = gtk::Label::builder()
        .css_classes(["muted-text"])
        .wrap(true)
        .halign(gtk::Align::Center)
        .build();
    let primary_btn = big_button("Start Cooldown", "destructive-action");
    let cancel_btn = big_button("Cancel Cooldown", "flat");

    content.append(&status_label);
    content.append(&timer_label);
    content.append(&detail_label);
    content.append(&primary_btn);
    content.append(&cancel_btn);

    let dialog = dialog_shell("Cooldown unlock", 460, &content);
    let in_flight = Rc::new(Cell::new(false));
    let id = block.id.clone();
    let fallback_block = block.clone();

    let refresh: Rc<dyn Fn()> = {
        let (
            ctx,
            dialog,
            id,
            fallback_block,
            status_label,
            timer_label,
            detail_label,
            primary_btn,
            cancel_btn,
            in_flight,
        ) = (
            ctx.clone(),
            dialog.clone(),
            id.clone(),
            fallback_block.clone(),
            status_label.clone(),
            timer_label.clone(),
            detail_label.clone(),
            primary_btn.clone(),
            cancel_btn.clone(),
            in_flight.clone(),
        );
        Rc::new(move || {
            let b = ctx
                .store
                .block(&id)
                .unwrap_or_else(|| fallback_block.clone());
            let still_locked = match scope {
                UnlockScope::Session => b.session_locked,
                UnlockScope::Settings => b.settings_locked,
            };
            if !still_locked {
                dialog.close();
                return;
            }
            let now = deepwork_core::now();
            let name = &b.config.name;
            let busy = in_flight.get();
            if b.cooldown_claim_until > now {
                let claim_until = b.cooldown_claim_until;
                status_label.set_label(&format!(
                    "The cooldown for “{name}” has finished. Confirm now to unlock, or cancel to stay focused."
                ));
                timer_label.set_label(&format_clock(claim_until - now));
                timer_label.set_visible(true);
                detail_label.set_label(&format!(
                    "Claim window ends at {}",
                    format_time(claim_until)
                ));
                detail_label.set_visible(true);
                primary_btn.set_label("Confirm Unlock");
                primary_btn.set_visible(true);
                primary_btn.set_sensitive(!busy);
                cancel_btn.set_visible(true);
                cancel_btn.set_sensitive(!busy);
            } else if b.cooldown_unlock_at > now {
                let unlock_at = b.cooldown_unlock_at;
                status_label.set_label(&format!(
                    "Blocking stays active while the cooldown counts down for “{name}”. When it finishes, you will have 5 minutes to confirm the unlock."
                ));
                timer_label.set_label(&format_clock(unlock_at - now));
                timer_label.set_visible(true);
                detail_label.set_label(&format!("Ready to unlock at {}", format_time(unlock_at)));
                detail_label.set_visible(true);
                primary_btn.set_visible(false);
                cancel_btn.set_visible(true);
                cancel_btn.set_sensitive(!busy);
            } else {
                status_label.set_label(&format!(
                    "To unlock “{name}”, start a {}-minute cooldown. Full blocking stays active until the timer finishes, then you must confirm within 5 minutes.",
                    b.config.cooldown_minutes
                ));
                timer_label.set_visible(false);
                detail_label.set_label(&format!(
                    "Would be ready at {}",
                    format_time(now + b.config.cooldown_minutes as f64 * 60.0)
                ));
                detail_label.set_visible(true);
                primary_btn.set_label("Start Cooldown");
                primary_btn.set_visible(true);
                primary_btn.set_sensitive(!busy);
                cancel_btn.set_visible(false);
            }
        })
    };

    refresh();

    let timer_id: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
    {
        let refresh = refresh.clone();
        let id = gtk::glib::timeout_add_local(Duration::from_secs(1), move || {
            refresh();
            gtk::glib::ControlFlow::Continue
        });
        *timer_id.borrow_mut() = Some(id);
    }
    {
        let timer_id = timer_id.clone();
        dialog.connect_closed(move |_| {
            if let Some(id) = timer_id.borrow_mut().take() {
                id.remove();
            }
        });
    }

    {
        let (ctx, dialog, id, name, in_flight, refresh, then, cancel_btn) = (
            ctx.clone(),
            dialog.clone(),
            block.id.clone(),
            block.config.name.clone(),
            in_flight.clone(),
            refresh.clone(),
            then.clone(),
            cancel_btn.clone(),
        );
        primary_btn.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            refresh();
            let now = deepwork_core::now();
            let in_claim = ctx
                .store
                .block(&id)
                .is_some_and(|b| b.cooldown_claim_until > now);
            if in_claim {
                let (ctx2, dialog, id_rpc, name, in_flight, refresh, then, cancel_btn) = (
                    ctx.clone(),
                    dialog.clone(),
                    id.clone(),
                    name.clone(),
                    in_flight.clone(),
                    refresh.clone(),
                    then.clone(),
                    cancel_btn.clone(),
                );
                ctx.store.run_and_refresh(
                    move |c| c.unlock(&id_rpc, "", scope),
                    move |res| {
                        in_flight.set(false);
                        match res {
                            Ok(_) => {
                                dialog.close();
                                then();
                                after_unlock(&ctx2, scope, &name);
                            }
                            Err(e) => {
                                ctx2.toast(&e.to_string());
                                refresh();
                                if !focus_guard.restore() {
                                    focus_guard.restore_to(&cancel_btn);
                                }
                            }
                        }
                    },
                );
            } else {
                let (id_rpc, in_flight, refresh, cancel_btn) = (
                    id.clone(),
                    in_flight.clone(),
                    refresh.clone(),
                    cancel_btn.clone(),
                );
                ctx.act(
                    move |c| c.request_cooldown_unlock(&id_rpc),
                    move |_| {
                        in_flight.set(false);
                        refresh();
                        if !focus_guard.restore() {
                            focus_guard.restore_to(&cancel_btn);
                        }
                    },
                );
            }
        });
    }

    {
        let (ctx, dialog, id, in_flight, refresh) = (
            ctx.clone(),
            dialog.clone(),
            block.id.clone(),
            in_flight.clone(),
            refresh.clone(),
        );
        cancel_btn.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            refresh();
            let (ctx2, dialog, id_rpc, in_flight, refresh) = (
                ctx.clone(),
                dialog.clone(),
                id.clone(),
                in_flight.clone(),
                refresh.clone(),
            );
            ctx.act(
                move |c| c.cancel_cooldown_unlock(&id_rpc),
                move |res| {
                    in_flight.set(false);
                    if res.is_some() {
                        ctx2.toast("Cooldown canceled");
                        dialog.close();
                    } else {
                        refresh();
                        focus_guard.restore();
                    }
                },
            );
        });
    }

    let initial = if primary_btn.is_visible() {
        &primary_btn
    } else {
        &cancel_btn
    };
    present_dialog_with_focus(&dialog, &ctx.window, Some(initial));
}

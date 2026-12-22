use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, UnlockScope};

use super::unlock_cooldown::unlock_cooldown;
use super::{big_button, dialog_shell, explain, for_each_text_descendant, loading_view, vbox};
use crate::a11y;
use crate::util::{AsyncFocusGuard, FormError, present_dialog_with_focus};
use crate::window::Ctx;

pub(super) fn after_unlock(ctx: &Rc<Ctx>, scope: UnlockScope, name: &str) {
    let heading = format!("{} unlocked for {}", scope.label(), scope.grace_label());
    let grace = scope.grace_label();
    match scope {
        UnlockScope::Settings => explain(
            ctx,
            &heading,
            &format!(
                "You can change or delete “{name}” for the next {grace}. \
                 If you leave it as it is, the lock comes back on its own."
            ),
        ),
        UnlockScope::Session => explain(
            ctx,
            &heading,
            &format!(
                "“{name}” stays unlocked for {grace}. You can stop it from Focus or the tray; \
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
    let commitment_only = scope == UnlockScope::Settings
        && block.commitment_locked
        && !block.active
        && !block.protected;
    let until = format_time(block.config.protect_until);
    let start_at = block
        .next_sched_start
        .map(format_time)
        .filter(|s| !s.is_empty());
    match block.config.lock {
        LockKind::Strict | LockKind::Hardcore => explain(
            ctx,
            if commitment_only {
                "Scheduled window committed"
            } else if block.config.lock == LockKind::Hardcore {
                "Hardcore lock"
            } else {
                "Strict lock"
            },
            &if protected_only {
                format!("“{name}” is strict, so its settings stay protected until {until}.")
            } else if commitment_only {
                let kind = if block.config.lock == LockKind::Hardcore {
                    "Hardcore"
                } else {
                    "Strict"
                };
                match &start_at {
                    Some(start) => format!(
                        "“{name}” starts soon ({start}) and is locked in. {kind} blocks can't be skipped, paused, or weakened once committed."
                    ),
                    None => format!(
                        "“{name}” starts soon and is locked in. {kind} blocks can't be skipped, paused, or weakened once committed."
                    ),
                }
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
            } else if commitment_only {
                match &start_at {
                    Some(start) => format!(
                        "“{name}” starts soon ({start}) and is committed until you restart your computer."
                    ),
                    None => format!(
                        "“{name}” starts soon and is committed until you restart your computer."
                    ),
                }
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
        .label(format!(
            "To unlock {} for “{}” for {}, type the characters below exactly as shown. Pasting is turned off.",
            scope.target_phrase(),
            block.config.name,
            scope.grace_label(),
        ))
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
    let go = big_button(scope.action_label(), "destructive-action");
    go.set_sensitive(false);
    content.append(&go);
    stack.add_named(&content, Some("challenge"));
    stack.set_visible_child_name("loading");

    let dialog = dialog_shell(scope.dialog_title(), 520, &stack);
    present_dialog_with_focus(&dialog, &ctx.window, None::<&gtk::Widget>);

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
                "Enter the password to unlock {} for “{}” for {}. Ask the person who set it.",
                scope.target_phrase(),
                block.config.name,
                scope.grace_label(),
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
    let go = big_button(scope.action_label(), "destructive-action");
    content.append(&go);
    let dialog = dialog_shell(scope.dialog_title(), 420, &content);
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

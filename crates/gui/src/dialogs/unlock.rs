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

const PASTE_DISABLED_MSG: &str = "Pasting is disabled. Type one character at a time.";

pub(crate) fn format_after_unlock_toast(scope: UnlockScope, name: &str) -> String {
    format!(
        "{} unlocked for “{name}” ({})",
        scope.label(),
        scope.grace_label()
    )
}

fn after_unlock(ctx: &Rc<Ctx>, scope: UnlockScope, name: &str) {
    ctx.toast(&format_after_unlock_toast(scope, name));
}

fn complete_unlock(
    ctx: &Rc<Ctx>,
    dialog: &adw::Dialog,
    scope: UnlockScope,
    name: &str,
    then: &dyn Fn(),
) {
    dialog.close();
    after_unlock(ctx, scope, name);
    then();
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

fn format_strict_explanation(
    lock: LockKind,
    name: &str,
    protected_only: bool,
    commitment_only: bool,
    until: &str,
    start_at: Option<&str>,
) -> (&'static str, String) {
    let heading = if commitment_only {
        "Scheduled window committed"
    } else if lock == LockKind::Hardcore {
        "Hardcore lock"
    } else {
        "Strict lock"
    };
    let body = if protected_only {
        format!("“{name}” is strict, so its settings stay protected until {until}.")
    } else if commitment_only {
        let kind = if lock == LockKind::Hardcore {
            "Hardcore"
        } else {
            "Strict"
        };
        match start_at {
            Some(start) => format!(
                "“{name}” starts soon ({start}) and is locked in. {kind} blocks can't be skipped, paused, or weakened once committed."
            ),
            None => format!(
                "“{name}” starts soon and is locked in. {kind} blocks can't be skipped, paused, or weakened once committed."
            ),
        }
    } else {
        format!("“{name}” can't be unlocked. It ends on its own when the time is up.")
    };
    (heading, body)
}

fn format_restart_explanation(
    name: &str,
    protected_only: bool,
    commitment_only: bool,
    until: &str,
    start_at: Option<&str>,
) -> (&'static str, String) {
    let body = if protected_only {
        format!("“{name}” stays protected until you restart your computer (or until {until}).")
    } else if commitment_only {
        match start_at {
            Some(start) => format!(
                "“{name}” starts soon ({start}) and is committed until you restart your computer."
            ),
            None => {
                format!("“{name}” starts soon and is committed until you restart your computer.")
            }
        }
    } else {
        format!("“{name}” unlocks after you restart your computer. Blocking stays on until then.")
    };
    ("Unlocks after a restart", body)
}

pub(super) fn non_interactive_unlock_explanation(
    block: &BlockStatus,
    scope: UnlockScope,
) -> Option<(&'static str, String)> {
    let name = &block.config.name;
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
        LockKind::Strict | LockKind::Hardcore => Some(format_strict_explanation(
            block.config.lock,
            name,
            protected_only,
            commitment_only,
            &until,
            start_at.as_deref(),
        )),
        LockKind::Restart => Some(format_restart_explanation(
            name,
            protected_only,
            commitment_only,
            &until,
            start_at.as_deref(),
        )),
        LockKind::None if block.protected => Some((
            "Settings are protected",
            format!("“{name}” is protected until {until}."),
        )),
        LockKind::Random | LockKind::Password | LockKind::Cooldown | LockKind::None => None,
    }
}

pub fn unlock(ctx: &Rc<Ctx>, block: &BlockStatus) {
    unlock_then(ctx, block, UnlockScope::Session, Rc::new(|| {}));
}

/// Unlock a running block's session or its protected settings, the way its lock
/// type allows. `then` runs after a successful unlock.
pub fn unlock_then(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    if let Some((heading, body)) = non_interactive_unlock_explanation(block, scope) {
        explain(ctx, heading, &body);
        return;
    }
    match block.config.lock {
        LockKind::Random => unlock_random(ctx, block, scope, then),
        LockKind::Password => unlock_password(ctx, block, scope, then),
        LockKind::Cooldown => unlock_cooldown(ctx, block, scope, then),
        LockKind::Strict | LockKind::Hardcore | LockKind::Restart | LockKind::None => {}
    }
}

pub(super) struct UnlockSubmit {
    pub(super) ctx: Rc<Ctx>,
    pub(super) dialog: adw::Dialog,
    pub(super) input: Option<gtk::Widget>,
    pub(super) error: FormError,
    pub(super) go: gtk::Button,
    pub(super) id: String,
    pub(super) name: String,
    pub(super) scope: UnlockScope,
    pub(super) in_flight: Rc<Cell<bool>>,
    pub(super) then: Rc<dyn Fn()>,
}

impl UnlockSubmit {
    pub(super) fn run(
        &self,
        response: String,
        on_error: impl FnOnce(String, AsyncFocusGuard) + 'static,
    ) {
        if self.in_flight.get() {
            return;
        }
        let focus_guard = match &self.input {
            Some(input) => {
                AsyncFocusGuard::capture_any(&[self.go.upcast_ref(), input.upcast_ref()], input)
            }
            None => AsyncFocusGuard::capture(&self.go),
        };
        self.in_flight.set(true);
        self.go.set_sensitive(false);
        if let Some(input) = &self.input {
            input.set_sensitive(false);
        }
        self.dispatch(response, focus_guard, on_error);
    }

    pub(super) fn run_prepared(
        &self,
        response: String,
        focus_guard: AsyncFocusGuard,
        on_error: impl FnOnce(String, AsyncFocusGuard) + 'static,
    ) {
        self.dispatch(response, focus_guard, on_error);
    }

    fn dispatch(
        &self,
        response: String,
        focus_guard: AsyncFocusGuard,
        on_error: impl FnOnce(String, AsyncFocusGuard) + 'static,
    ) {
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
                    complete_unlock(&ctx, &dialog, scope, &name, then.as_ref());
                }
                Err(e) => {
                    let err_msg = crate::util::log_and_format_client_error(&e);
                    error.set(&err_msg);
                    on_error(err_msg, focus_guard);
                }
            },
        );
    }

    pub(super) fn finish_error(&self) {
        self.in_flight.set(false);
        if let Some(input) = &self.input {
            input.set_sensitive(true);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ChallengeInputOutcome {
    PasteRejected {
        message: &'static str,
    },
    Evaluated {
        correct: usize,
        total: usize,
        mismatch: Option<String>,
        ready_to_submit: bool,
    },
}

pub(super) fn evaluate_challenge_input(
    previous: &str,
    next: &str,
    challenge: &str,
) -> ChallengeInputOutcome {
    // Typing adds one character at a time; anything bigger is a paste or drop.
    if next.chars().count() > previous.chars().count() + 1 {
        return ChallengeInputOutcome::PasteRejected {
            message: PASTE_DISABLED_MSG,
        };
    }
    let total = challenge.chars().count();
    let correct = challenge
        .chars()
        .zip(next.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let mismatch = (next.chars().count() > correct).then(|| {
        format!(
            "Character {} doesn't match the challenge text.",
            correct + 1
        )
    });
    ChallengeInputOutcome::Evaluated {
        correct,
        total,
        mismatch,
        ready_to_submit: next == challenge,
    }
}

struct RandomChallengeController {
    shown: gtk::Label,
    entry: gtk::Entry,
    progress: gtk::Label,
    submitter: UnlockSubmit,
    current_challenge: RefCell<String>,
    last: RefCell<String>,
    guard: Cell<bool>,
}

impl RandomChallengeController {
    fn reset_for_challenge(&self, challenge: String) {
        let total = challenge.chars().count();
        self.shown.set_label(&challenge);
        *self.current_challenge.borrow_mut() = challenge;
        self.guard.set(true);
        self.last.borrow_mut().clear();
        self.entry.set_text("");
        self.guard.set(false);
        self.progress.set_label(&format!("0 / {total} correct"));
        self.submitter.go.set_sensitive(false);
    }

    fn on_entry_changed(&self, e: &gtk::Entry) {
        if self.guard.get() {
            return;
        }
        let text = e.text().to_string();
        let outcome =
            evaluate_challenge_input(&self.last.borrow(), &text, &self.current_challenge.borrow());
        match outcome {
            ChallengeInputOutcome::PasteRejected { message } => {
                self.guard.set(true);
                e.set_text(&self.last.borrow());
                e.set_position(-1);
                self.guard.set(false);
                e.error_bell();
                self.submitter.error.set(message);
            }
            ChallengeInputOutcome::Evaluated {
                correct,
                total,
                mismatch,
                ready_to_submit,
            } => {
                *self.last.borrow_mut() = text;
                self.progress
                    .set_label(&format!("{correct} / {total} correct"));
                if let Some(msg) = mismatch {
                    if !self.submitter.error.is_showing(&msg) {
                        self.submitter.error.set(&msg);
                    }
                } else {
                    self.submitter.error.clear();
                }
                self.submitter
                    .go
                    .set_sensitive(!self.submitter.in_flight.get() && ready_to_submit);
            }
        }
    }

    fn submit(self: &Rc<Self>) {
        let response = self.entry.text().to_string();
        let weak = Rc::downgrade(self);
        self.submitter.run(response, move |err_msg, focus_guard| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.reload_challenge_on_error(err_msg, focus_guard);
            }
        });
    }

    fn reload_challenge_on_error(self: &Rc<Self>, err_msg: String, focus_guard: AsyncFocusGuard) {
        let ctx = self.submitter.ctx.clone();
        let id_refresh = self.submitter.id.clone();
        let scope = self.submitter.scope;
        let weak = Rc::downgrade(self);
        ctx.store.run_and_refresh(
            move |c| c.unlock_challenge(&id_refresh, scope),
            move |refresh_res| {
                let Some(ctrl) = weak.upgrade() else {
                    return;
                };
                if let Ok(next_challenge) = refresh_res {
                    ctrl.reset_for_challenge(next_challenge);
                } else {
                    ctrl.submitter.go.set_sensitive(
                        ctrl.entry.text().as_str() == ctrl.current_challenge.borrow().as_str(),
                    );
                }
                ctrl.submitter.finish_error();
                ctrl.submitter.error.set(&err_msg);
                focus_guard.restore();
            },
        );
    }

    fn attach_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.entry.connect_changed(move |e| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.on_entry_changed(e);
            }
        });

        let weak = Rc::downgrade(self);
        self.submitter.go.connect_clicked(move |_| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.submit();
            }
        });

        let weak = Rc::downgrade(self);
        self.entry.connect_activate(move |_| {
            if let Some(ctrl) = weak.upgrade()
                && ctrl.submitter.go.is_sensitive()
            {
                ctrl.submit();
            }
        });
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
    let closed = Rc::new(Cell::new(false));
    let controller_slot: Rc<RefCell<Option<Rc<RandomChallengeController>>>> =
        Rc::new(RefCell::new(None));
    {
        let closed = closed.clone();
        let controller_slot = controller_slot.clone();
        dialog.connect_closed(move |_| {
            closed.set(true);
            controller_slot.borrow_mut().take();
        });
    }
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
            if closed.get() {
                return;
            }
            let ctrl = Rc::new(RandomChallengeController {
                shown,
                entry: entry.clone(),
                progress,
                submitter: UnlockSubmit {
                    ctx: ctx2,
                    dialog,
                    input: Some(entry.clone().upcast()),
                    error: entry_error,
                    go,
                    id,
                    name,
                    scope,
                    in_flight: Rc::new(Cell::new(false)),
                    then,
                },
                current_challenge: RefCell::new(String::new()),
                last: RefCell::new(String::new()),
                guard: Cell::new(false),
            });
            ctrl.reset_for_challenge(challenge);
            ctrl.attach_signals();
            *controller_slot.borrow_mut() = Some(ctrl);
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
        input: Some(pw.clone().upcast()),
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

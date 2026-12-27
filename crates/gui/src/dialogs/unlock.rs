//! Unlocks a block's session or settings, the way its lock allows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, UnlockScope};

use super::timed::unlock_cooldown;
use super::{
    big_button, dialog_box, dialog_shell, explain, for_each_text_descendant, loading_view, presses,
};
use crate::a11y;
use crate::util::{
    AsyncFocusGuard, FormError, close_if_open, log_and_format_client_error,
    present_dialog_with_focus, set_sensitive, spawn, start_label, wrap_label,
};
use crate::window::Ctx;

const PASTE_DISABLED: &str = "Pasting is disabled. Type one character at a time.";

/// Why this can't be unlocked now, for locks that only end by themselves.
pub(super) fn why_locked(
    block: &BlockStatus,
    scope: UnlockScope,
) -> Option<(&'static str, String)> {
    let is_idle = scope == UnlockScope::Settings && !block.active;
    let is_protected = is_idle && block.protected;
    let is_committed = is_idle && block.commitment_locked && !block.protected;
    let until = format_time(block.config.protect_until);
    let starts = block
        .next_sched_start
        .map(format_time)
        .filter(|s| !s.is_empty());
    let soon = format!(
        "starts soon{}",
        starts.map_or(String::new(), |s| format!(" ({s})"))
    );
    let lock = block.config.lock;
    let (heading, why) = match lock {
        LockKind::Strict | LockKind::Hardcore => {
            let (kind, heading) = match lock {
                LockKind::Hardcore => ("Hardcore", "Hardcore lock"),
                _ => ("Strict", "Strict lock"),
            };
            if is_protected {
                let why = format!("is strict, so its settings stay protected until {until}.");
                (heading, why)
            } else if is_committed {
                let why = format!(
                    "{soon} and is locked in. {kind} blocks can't be skipped, paused, or weakened once committed."
                );
                ("Scheduled window committed", why)
            } else {
                (
                    heading,
                    "can't be unlocked. It ends on its own when the time is up.".into(),
                )
            }
        }
        LockKind::Restart => {
            let why = if is_protected {
                format!("stays protected until you restart your computer (or until {until}).")
            } else if is_committed {
                format!("{soon} and is committed until you restart your computer.")
            } else {
                "unlocks after you restart your computer. Blocking stays on until then.".into()
            };
            ("Unlocks after a restart", why)
        }
        LockKind::None if block.protected => (
            "Settings are protected",
            format!("is protected until {until}."),
        ),
        LockKind::Random | LockKind::Password | LockKind::Cooldown | LockKind::None => return None,
    };
    Some((heading, format!("“{}” {why}", block.config.name)))
}

pub fn unlock(ctx: &Rc<Ctx>, block: &BlockStatus) {
    spawn(with!([ctx, block], async move {
        unlock_block(&ctx, &block, UnlockScope::Session).await;
    }));
}

/// Lets the user unlock `scope` of a block, or says why that isn't possible.
/// Returns the block as it is when it has been unlocked.
pub async fn unlock_block(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    scope: UnlockScope,
) -> Option<BlockStatus> {
    if let Some((heading, why)) = why_locked(block, scope) {
        explain(ctx, heading, &why);
        return None;
    }
    let is_unlocked = match block.config.lock {
        LockKind::Random => unlock_random(ctx, block, scope).await,
        LockKind::Password => unlock_password(ctx, block, scope).await,
        LockKind::Cooldown => unlock_cooldown(ctx, block, scope).await,
        LockKind::Strict | LockKind::Hardcore | LockKind::Restart | LockKind::None => false,
    };
    if !is_unlocked {
        return None;
    }
    let (what, name, how_long) = (scope.label(), &block.config.name, scope.grace_label());
    ctx.toast(&format!("{what} unlocked for “{name}” ({how_long})"));
    ctx.store.block(&block.id)
}

/// What typing `next` instead of `previous` means: how many characters are
/// right, and the error to show, if any. `None`: it was more than one character.
pub(super) fn check_challenge(
    previous: &str,
    next: &str,
    challenge: &str,
) -> Option<(usize, Option<String>)> {
    // Typing adds one character at a time; anything bigger is a paste or drop.
    let typed = next.chars().count();
    if typed > previous.chars().count() + 1 {
        return None;
    }
    let same = challenge
        .chars()
        .zip(next.chars())
        .take_while(|(a, b)| a == b);
    let correct = same.count();
    let wrong = format!(
        "Character {} doesn't match the challenge text.",
        correct + 1
    );
    Some((correct, (typed > correct).then_some(wrong)))
}

async fn unlock_random(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope) -> bool {
    let instruction = wrap_label(format!(
        "To unlock {} for “{}” for {}, type the characters below exactly as shown. Pasting is turned off.",
        scope.target_phrase(),
        block.config.name,
        scope.grace_label(),
    ))
    .build();
    let shown = start_label("")
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::Char)
        .selectable(true)
        .css_classes(["challenge"])
        .build();
    // Line breaks must not add hyphens that look like part of the text.
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
    shown.set_attributes(Some(&attrs));
    let entry = gtk::Entry::builder().placeholder_text("Type here…").build();
    a11y::set_label(&entry, "Challenge text");
    entry.add_css_class("monospace");
    let error = FormError::new(&entry);
    let progress = gtk::Label::builder()
        .xalign(1.0)
        .css_classes(["muted-text", "numeric", "caption"])
        .build();
    let help = [
        instruction.upcast_ref(),
        shown.upcast_ref(),
        progress.upcast_ref(),
    ];
    a11y::set_described_by(&entry, &help);
    let go = big_button(scope.action_label(), "destructive-action");
    let content = dialog_box(14);
    append!(content; instruction, shown, entry, error.widget(), progress, go);
    let stack = gtk::Stack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    stack.add_named(&loading_view("Loading challenge…"), Some("loading"));
    stack.add_named(&content, Some("challenge"));
    let dialog = dialog_shell(scope.dialog_title(), 520, &stack);
    let pressed = presses(&dialog, &[&go]);
    present_dialog_with_focus(&dialog, &ctx.window, None::<&gtk::Widget>);

    let id = &block.id;
    let load = || {
        ctx.store
            .run(with!([id], move |c| c.unlock_challenge(&id, scope)))
    };
    let challenge = match load().await {
        Ok(challenge) => challenge,
        Err(e) => {
            ctx.toast_failure("", &e);
            close_if_open(&dialog);
            return false;
        }
    };
    let refuse_paste = with!([error, entry = entry.downgrade()], move || {
        if let Some(entry) = entry.upgrade() {
            entry.error_bell();
        }
        error.set(PASTE_DISABLED);
    });
    for_each_text_descendant(entry.upcast_ref(), &mut |text| {
        text.connect_paste_clipboard(with!([refuse_paste], move |text| {
            text.stop_signal_emission_by_name("paste-clipboard");
            refuse_paste();
        }));
    });
    // The text to type, and what was typed of it before.
    let state = Rc::new(RefCell::new((challenge, String::new())));
    let quiet = Rc::new(Cell::new(false));
    let changed = with!([state, go, progress, error], move |entry: &gtk::Entry| {
        if quiet.get() {
            return;
        }
        let text = entry.text();
        let (challenge, before) = state.borrow().clone();
        let Some((correct, wrong)) = check_challenge(&before, &text, &challenge) else {
            // This says twice that the text changed, first to an empty one.
            quiet.set(true);
            entry.set_text(&before);
            entry.set_position(-1);
            quiet.set(false);
            return refuse_paste();
        };
        state.borrow_mut().1 = text.to_string();
        progress.set_label(&format!(
            "{correct} / {} correct",
            challenge.chars().count()
        ));
        match wrong {
            Some(wrong) if error.is_showing(&wrong) => {}
            Some(wrong) => error.set(&wrong),
            None => error.clear(),
        }
        go.set_sensitive(entry.is_sensitive() && text.as_str() == challenge);
    });
    let restart = with!([entry, changed, shown, state], move |challenge: &str| {
        shown.set_label(challenge);
        state.replace((challenge.into(), String::new()));
        entry.set_text("");
        changed(&entry);
    });
    let challenge = state.borrow().0.clone();
    restart(&challenge);
    entry.connect_changed(changed);
    entry.connect_activate(with!([go], move |_| {
        if go.is_sensitive() {
            go.emit_clicked();
        }
    }));
    stack.set_visible_child_name("challenge");
    entry.grab_focus();

    while pressed.recv().await.is_ok() {
        let focus = AsyncFocusGuard::capture_any(&widgets![go, entry], &entry);
        let text = entry.text();
        set_sensitive(widgets![go, entry], false);
        let result = ctx
            .store
            .run(with!([id], move |c| c.unlock(&id, &text, scope)));
        let Err(e) = result.await else {
            close_if_open(&dialog);
            return true;
        };
        // The next try needs another text.
        let next = load().await;
        entry.set_sensitive(true);
        match next {
            Ok(challenge) => restart(&challenge),
            Err(_) => go.set_sensitive(entry.text().as_str() == state.borrow().0),
        }
        error.set(&log_and_format_client_error(&e));
        focus.restore();
    }
    false
}

async fn unlock_password(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope) -> bool {
    let text = wrap_label(format!(
        "Enter the password to unlock {} for “{}” for {}. Ask the person who set it.",
        scope.target_phrase(),
        block.config.name,
        scope.grace_label(),
    ));
    let password = adw::PasswordEntryRow::builder().title("Password").build();
    let error = FormError::new(&password);
    error.clear_on_changed(&password);
    let group = adw::PreferencesGroup::new();
    group.add(&password);
    group.add(error.widget());
    let go = big_button(scope.action_label(), "destructive-action");
    let content = dialog_box(14);
    append!(content; text.build(), group, go);
    let dialog = dialog_shell(scope.dialog_title(), 420, &content);
    let pressed = presses(&dialog, &[&go]);
    password.connect_entry_activated(with!([go], move |_| go.emit_clicked()));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&password));
    while pressed.recv().await.is_ok() {
        let focus = AsyncFocusGuard::capture_any(&widgets![go, password], &password);
        let text = password.text();
        set_sensitive(widgets![go, password], false);
        let result = ctx
            .store
            .run(with!([id = block.id], move |c| c.unlock(&id, &text, scope)));
        let Err(e) = result.await else {
            close_if_open(&dialog);
            return true;
        };
        error.set(&log_and_format_client_error(&e));
        set_sensitive(widgets![go, password], true);
        focus.restore();
    }
    false
}

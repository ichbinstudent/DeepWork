//! Dialogs with a countdown: before an action on a running block, while the
//! start of a strict block can be undone, and to unlock with a cooldown.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use async_channel::Receiver;
use deepwork_core::client::{self, Client, ClientError};
use deepwork_core::model::{EXIT_COOLDOWN_GRACE, LockKind};
use deepwork_core::protocol::{
    BlockStatus, CooldownPhase, ErrorCode, ExitCooldownAction, UnlockScope,
};
use deepwork_core::{format_clock, format_time};
use gtk::AccessibleAnnouncementPriority as Priority;
use gtk::{Align, Justification, Orientation, glib};

use super::{big_button, dialog_box, dialog_shell, presses};
use crate::a11y;
use crate::util::{
    AsyncFocusGuard, FormError, log_and_format_client_error, plural, present_dialog_with_focus,
    set_sensitive_with_fallback, set_visible_with_fallback, text_button,
};
use crate::window::Ctx;

/// Seconds before the end at which a dialog warns (WCAG 2.2 SC 2.2.1).
const WARNING: f64 = 20.0;
const UNLOCK_WARNING: f64 = 60.0;

/// How often the countdown is brought up to date.
const TICK: Duration = Duration::from_millis(250);

/// What a countdown is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Idle,
    Counting,
    /// The action is possible for a while,
    Ready,
    /// and soon not any more.
    Warning,
    Expired,
}

impl Phase {
    fn is_open(self) -> bool {
        matches!(self, Phase::Ready | Phase::Warning)
    }
}

/// What a dialog shows of its countdown. A new phase is announced.
pub(super) struct View {
    pub(super) phase: Phase,
    pub(super) countdown: String,
    pub(super) detail: String,
    pub(super) announcement: String,
}

impl View {
    fn new(
        phase: Phase,
        countdown: impl Into<String>,
        detail: impl Into<String>,
        announcement: impl Into<String>,
    ) -> Self {
        let (countdown, detail) = (countdown.into(), detail.into());
        let announcement = announcement.into();
        Self {
            phase,
            countdown,
            detail,
            announcement,
        }
    }
}

/// What [`cooldown`] asks.
pub struct Question {
    /// What the cooldown is for. Without one, the start of a strict block is to
    /// be undone, as long as that's possible.
    pub action: Option<ExitCooldownAction>,
    pub title: &'static str,
    pub heading: String,
    pub text: String,
    pub confirm: &'static str,
    /// What can be done when the cooldown is over.
    pub ready: &'static str,
    /// The button isn't red.
    pub harmless: bool,
    /// The service hasn't been asked for the cooldown yet.
    pub ask_now: bool,
}

/// Before an action on running blocks. The last cooldown that was `seen` ends
/// `until` then.
pub(super) fn describe_exit(until: f64, now: f64, seen: bool, q: &Question) -> View {
    let left = until - now;
    let grace = left + EXIT_COOLDOWN_GRACE;
    let (confirm, ready) = (q.confirm, q.ready);
    if left > 0.0 {
        let left = left.ceil() as usize;
        let wait = format!(
            "Wait {} before confirming",
            plural(left, "second", "seconds")
        );
        let said = format!("Exit cooldown started. {wait}.");
        View::new(Phase::Counting, format!("{left}s"), wait, said)
    } else if until > 0.0 && grace > 0.0 {
        let left = format_minutes(grace);
        let detail = format!("{ready} Window expires in {left}.");
        if grace <= WARNING {
            let said = format!("Ready window expires in {left}. Select {confirm} or Extend 1 min.");
            View::new(Phase::Warning, "Ready", detail, said)
        } else {
            let said = format!("{detail} You can select {confirm} or extend by 1 minute.");
            View::new(Phase::Ready, "Ready", detail, said)
        }
    } else if until > 0.0 || seen {
        let text = "Ready window expired. Select Restart Cooldown to start a new 30-second cooldown, or Keep Running.";
        View::new(Phase::Expired, "Expired", text, text)
    } else {
        View::new(Phase::Idle, "Starting…", "Starting exit cooldown…", "")
    }
}

/// While the start of a block with this lock can be undone.
pub(super) fn describe_undo(until: f64, now: f64, lock: LockKind) -> View {
    let left = until - now;
    if left <= 0.0 {
        return View::new(
            Phase::Expired,
            "Locked",
            "The undo grace period ended. This block is now locked until it ends.",
            "Undo grace period ended. This block is now locked.",
        );
    }
    let secs = left.ceil() as usize;
    let time = plural(secs, "second", "seconds");
    let lock = lock.label().to_lowercase();
    let detail = format!("You have {time} left to undo before the {lock} lock engages.");
    let (phase, said) = if left <= WARNING {
        (
            Phase::Warning,
            format!("Undo grace period expires in {time}."),
        )
    } else {
        (
            Phase::Ready,
            format!("Undo grace period active. {time} remaining to undo."),
        )
    };
    View::new(phase, format!("{secs}s"), detail, said)
}

/// What to do to unlock `scope` with a cooldown, and the countdown. `expired`:
/// it could have been unlocked before.
pub(super) fn describe_unlock(
    block: &BlockStatus,
    scope: UnlockScope,
    now: f64,
    expired: bool,
) -> (String, View) {
    let (name, minutes) = (&block.config.name, block.config.cooldown_minutes);
    let (what, how_long) = (scope.target_phrase(), scope.grace_label());
    match block.cooldown_phase(now) {
        CooldownPhase::Claimable { claim_until } => {
            let left = claim_until - now;
            let cancel = if block.active {
                "stay focused"
            } else {
                "keep settings locked"
            };
            let text = format!(
                "The cooldown for “{name}” has finished. Confirm now to unlock {what} for {how_long}, or cancel to {cancel}."
            );
            let (time, extend) = (format_minutes(left), block.cooldown_can_extend);
            let (phase, said) = if left <= UNLOCK_WARNING {
                let or = if extend { " or Extend 5 min" } else { "" };
                let confirm = scope.confirm_action_label();
                let said = format!(
                    "Unlock claim window for “{name}” expires in {time}. Select {confirm}{or}."
                );
                (Phase::Warning, said)
            } else {
                let or = if extend {
                    " or extend by 5 minutes"
                } else {
                    ""
                };
                let said = format!(
                    "Cooldown finished for “{name}”. You have {time} to confirm unlocking {what}{or}."
                );
                (Phase::Ready, said)
            };
            let detail = format!("Claim window ends at {}", format_time(claim_until));
            (text, View::new(phase, format_clock(left), detail, said))
        }
        CooldownPhase::Pending { unlock_at } => {
            let stays = if block.active {
                "Blocking stays active"
            } else {
                "Settings stay locked"
            };
            let text = format!(
                "{stays} while the cooldown counts down for “{name}”. When it finishes, you will have 5 minutes to confirm unlocking {what} for {how_long}."
            );
            let detail = format!("Ready to unlock at {}", format_time(unlock_at));
            let said = format!("Cooldown started for “{name}”. {detail}.");
            (
                text,
                View::new(Phase::Counting, format_clock(unlock_at - now), detail, said),
            )
        }
        CooldownPhase::Idle => {
            let ready = format_time(now + minutes as f64 * 60.0);
            let detail = format!("Would be ready at {ready}");
            let (phase, text, said) = if expired {
                let text = format!(
                    "The 5-minute claim window for “{name}” expired. Start a new {minutes}-minute cooldown to unlock {what} for {how_long}."
                );
                let said = format!(
                    "Unlock claim window expired for “{name}”. Start a new cooldown to unlock."
                );
                (Phase::Expired, text, said)
            } else {
                let stays = if block.active {
                    "Full blocking stays active"
                } else {
                    "Settings stay locked"
                };
                let text = format!(
                    "To unlock {what} for “{name}” for {how_long}, start a {minutes}-minute cooldown. {stays} until the timer finishes, then you must confirm within 5 minutes."
                );
                (Phase::Idle, text, String::new())
            };
            (text, View::new(phase, "", detail, said))
        }
    }
}

/// "4m 30s", "5m" or "45s".
pub(super) fn format_minutes(seconds: f64) -> String {
    let seconds = seconds.ceil() as u64;
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m {s}s"),
    }
}

fn centered(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .justify(Justification::Center)
        .css_classes(classes)
        .build()
}

/// Screen readers read what changes in it.
fn status_region(spacing: i32, name: &str, labels: &[&gtk::Label]) -> gtk::Box {
    let region = a11y::status_region(spacing, name);
    region.set_orientation(Orientation::Vertical);
    region.set_halign(Align::Center);
    labels.iter().for_each(|label| region.append(*label));
    region
}

/// The parts of an open dialog that all of them have.
struct Timed {
    ctx: Rc<Ctx>,
    /// A phase is announced once for all dialogs with the same title.
    title: &'static str,
    dialog: adw::Dialog,
    countdown: gtk::Label,
    detail: gtk::Label,
    error: FormError,
    /// One that vanishes leaves the focus to the first that can have it.
    buttons: Vec<gtk::Button>,
    pressed: Receiver<gtk::Button>,
    /// The button that was pressed last, and what went wrong then.
    last: RefCell<Option<(gtk::Button, AsyncFocusGuard, Option<String>)>>,
}

impl Timed {
    /// The button that was pressed, or `Some(None)` after a moment without that.
    /// `None`: the dialog is closed.
    async fn next(&self) -> Option<Option<gtk::Button>> {
        match glib::future_with_timeout(TICK, self.pressed.recv()).await {
            Ok(button) => button.ok().map(Some),
            Err(_) => Some(None),
        }
    }

    /// Shows `view`, and which buttons there are and can be pressed.
    fn show(&self, view: &View, buttons: &[(bool, bool)]) {
        self.countdown.set_label(&view.countdown);
        self.countdown.set_visible(!view.countdown.is_empty());
        self.detail.set_label(&view.detail);
        let states = || self.buttons.iter().zip(buttons);
        // The others can only get the focus when they are there.
        for (button, (visible, sensitive)) in states() {
            if *visible {
                button.set_visible(true);
            }
            if *sensitive {
                button.set_sensitive(true);
            }
        }
        let all = self.widgets();
        for (button, (visible, sensitive)) in states() {
            set_visible_with_fallback(button, *visible, &all);
            set_sensitive_with_fallback(button, *sensitive, &all);
        }
        if let Some((pressed, focus, error)) = self.last.take() {
            if let Some(error) = error {
                let mut buttons = [&pressed].into_iter().chain(&self.buttons);
                match buttons.find(|b| b.is_visible() && self.error.is_bound()) {
                    Some(button) => self.error.set_for(button, &error),
                    None => self.error.set(&error),
                }
            }
            focus.restore_or_fallback(&all);
        }
        let priority = match view.phase {
            Phase::Warning | Phase::Expired => Priority::High,
            _ => Priority::Medium,
        };
        let phase = format!("{:?}", view.phase);
        self.ctx
            .announce_change(self.title, &phase, Some(&view.announcement), priority);
    }

    fn widgets(&self) -> Vec<&gtk::Widget> {
        self.buttons.iter().map(|b| b.upcast_ref()).collect()
    }

    /// Runs `op`, while no button can be pressed.
    async fn run<T: Send + 'static>(
        &self,
        pressed: Option<&gtk::Button>,
        op: impl FnOnce(&Client) -> client::Result<T> + Send + 'static,
    ) -> client::Result<T> {
        self.error.clear();
        self.last
            .replace(pressed.map(|b| (b.clone(), AsyncFocusGuard::capture(b), None)));
        for button in &self.buttons {
            // The default one closes the dialog, which is always possible.
            if self.dialog.default_widget().as_ref() != Some(button.upcast_ref()) {
                button.set_sensitive(false);
            }
        }
        self.ctx.store.run(op).await
    }

    /// Says what went wrong, after the buttons are as they should be.
    fn failed(&self, e: &ClientError) {
        if let Some((.., error)) = self.last.borrow_mut().as_mut() {
            *error = Some(log_and_format_client_error(e));
        }
    }

    /// The action is possible for longer, which isn't a new phase.
    fn extended(&self, message: &str) {
        self.ctx.record_announcement_state(self.title, "Ready");
        self.ctx.announce(message, Priority::Medium);
    }

    fn close(&self) {
        if !self.pressed.is_closed() {
            self.dialog.close();
        }
        self.ctx.clear_announcement_state(self.title);
    }
}

/// Runs `op` on block `id`, if necessary after the cooldown that `question` is
/// for. `accepted` runs before that. Returns whether it was done in the end.
pub async fn run_with_cooldown<R>(
    ctx: &Rc<Ctx>,
    id: &str,
    question: Question,
    op: impl Fn(&Client) -> client::Result<()> + Clone + Send + 'static,
    accepted: impl FnOnce() -> R,
) -> client::Result<bool> {
    match ctx.store.run(op.clone()).await {
        Err(e) if e.code() == Some(ErrorCode::Cooldown) => {
            accepted();
            Ok(cooldown(ctx, vec![id.into()], question, op).await)
        }
        Err(e) => Err(e),
        Ok(()) => {
            accepted();
            Ok(true)
        }
    }
}

/// Lets a cooldown on the blocks `ids` run out, and then the user confirm `op`.
/// Returns whether it was done, and otherwise ends the cooldown.
pub async fn cooldown(
    ctx: &Rc<Ctx>,
    ids: Vec<String>,
    q: Question,
    op: impl Fn(&Client) -> client::Result<()> + Clone + Send + 'static,
) -> bool {
    let content = dialog_box(18);
    let heading = a11y::heading_label(&q.heading, 2, "title-4");
    heading.set_wrap(true);
    let countdown = centered("", &["duration-big", "numeric"]);
    let detail = centered("", &["muted-text"]);
    let is_undo = q.action.is_none();
    let status = if is_undo {
        "Undo grace status"
    } else {
        "Exit cooldown status"
    };
    let region = status_region(4, status, &[&countdown, &detail]);
    let [extend, restart] = ["Extend 1 min", "Restart Cooldown"].map(|label| {
        let button = text_button(label, &["pill"]);
        button.set_halign(Align::Center);
        button.set_visible(false);
        button
    });
    let error = FormError::unbound();
    let buttons = crate::util::wrap_box(12, 8)
        .align(0.5)
        .halign(Align::Center)
        .margin_top(6)
        .build();
    let keep = text_button("Keep Running", &["pill", "suggested-action"]);
    let red = if q.harmless {
        &["pill"][..]
    } else {
        &["pill", "destructive-action"]
    };
    let confirm = text_button(q.confirm, red);
    append!(buttons; keep, confirm);
    let text = centered(&q.text, &[]);
    append!(content; heading, text, region, extend, restart, error.widget(), buttons);

    let dialog = dialog_shell(q.title, 420, &content);
    dialog.set_default_widget(Some(&keep));
    keep.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    let timed = Timed {
        ctx: ctx.clone(),
        title: q.title,
        pressed: presses(&dialog, &[&confirm, &extend, &restart]),
        buttons: vec![
            confirm.clone(),
            extend.clone(),
            keep.clone(),
            restart.clone(),
        ],
        dialog,
        countdown,
        detail,
        error,
        last: RefCell::default(),
    };
    if !is_undo {
        ctx.record_announcement_state(q.title, "Idle");
    }
    present_dialog_with_focus(&timed.dialog, &ctx.window, Some(&keep));

    let counts = |b: &&BlockStatus| {
        b.exit_cooldown_until > 0.0 && b.exit_cooldown_action.is_none_or(|a| Some(a) == q.action)
    };
    let (mut seen, mut ask_now) = (false, q.ask_now);
    let done = loop {
        let blocks: Vec<_> = ids.iter().filter_map(|id| ctx.store.block(id)).collect();
        if !blocks
            .iter()
            .any(|b| b.active || b.exit_cooldown_until > 0.0)
        {
            break false;
        }
        let until = blocks.iter().filter(counts).map(|b| b.exit_cooldown_until);
        let until = until.fold(0.0, f64::max);
        seen |= until > 0.0;
        let now = deepwork_core::now();
        let view = if is_undo {
            describe_undo(blocks[0].undo_grace_until, now, blocks[0].config.lock)
        } else {
            describe_exit(until, now, seen, &q)
        };
        let is_open = view.phase.is_open();
        let (extends, expired) = (
            is_open && !is_undo,
            view.phase == Phase::Expired && !is_undo,
        );
        timed.show(
            &view,
            &[
                (true, is_open),
                (extends, extends),
                (true, true),
                (expired, expired),
            ],
        );

        let ask = std::mem::take(&mut ask_now) && !seen;
        let button = if ask {
            None
        } else {
            match timed.next().await {
                Some(None) => continue,
                Some(button) => button,
                None => break false,
            }
        };
        let (extends, restarts) = (
            button.as_ref() == Some(&extend),
            button.as_ref() == Some(&restart),
        );
        let counting: Vec<_> = blocks.iter().filter(counts).map(|b| b.id.clone()).collect();
        let result = timed.run(
            button.as_ref(),
            with!([op], move |c: &Client| {
                if extends {
                    return counting.iter().try_for_each(|id| c.extend_exit(id));
                }
                if restarts {
                    counting.iter().try_for_each(|id| c.cancel_exit(id))?;
                }
                op(c)
            }),
        );
        match result.await {
            Ok(()) if extends => timed.extended("Ready window extended by 1 minute"),
            Ok(()) => break true,
            Err(e) if e.code() == Some(ErrorCode::Cooldown) => {}
            Err(e) if ask => {
                ctx.toast_failure("", &e);
                break false;
            }
            Err(e) => timed.failed(&e),
        }
    };
    timed.close();
    if !done && !is_undo {
        let cancel = move |c: &Client| {
            ids.iter().for_each(|id| drop(c.cancel_exit(id)));
            Ok(())
        };
        let _ = ctx.store.run(cancel).await;
    }
    done
}

/// Unlocks `scope` of a block with a cooldown. Returns whether it was unlocked.
pub(super) async fn unlock_cooldown(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    scope: UnlockScope,
) -> bool {
    let status = centered("", &[]);
    let countdown = centered("", &["duration-big", "numeric"]);
    let detail = centered("", &["muted-text"]);
    let region = status_region(8, "Cooldown unlock status", &[&status, &countdown, &detail]);
    let primary = big_button("Start Cooldown", "destructive-action");
    let extend = big_button("Extend 5 min", "flat");
    let cancel = big_button("Cancel Cooldown", "flat");
    let error = FormError::new(&primary);
    let content = dialog_box(14);
    append!(content; region, error.widget(), primary, extend, cancel);

    let title = scope.cooldown_dialog_title();
    let dialog = dialog_shell(title, 460, &content);
    let timed = Timed {
        ctx: ctx.clone(),
        title,
        pressed: presses(&dialog, &[&primary, &extend, &cancel]),
        buttons: vec![primary.clone(), extend.clone(), cancel.clone()],
        dialog,
        countdown,
        detail,
        error,
        last: RefCell::default(),
    };
    ctx.record_announcement_state(title, "Idle");
    let is_pending =
        |b: &BlockStatus, now| matches!(b.cooldown_phase(now), CooldownPhase::Pending { .. });
    let initial = if is_pending(block, deepwork_core::now()) {
        &cancel
    } else {
        &primary
    };
    present_dialog_with_focus(&timed.dialog, &ctx.window, Some(initial));

    let mut was_open = false;
    let done = loop {
        let block = ctx.store.block(&block.id).unwrap_or_else(|| block.clone());
        let is_locked = match scope {
            UnlockScope::Session => block.session_locked,
            UnlockScope::Settings => block.settings_locked,
        };
        if !is_locked {
            break false;
        }
        let (text, view) = describe_unlock(&block, scope, deepwork_core::now(), was_open);
        let (is_open, counting) = (view.phase.is_open(), view.phase == Phase::Counting);
        was_open = is_open || was_open && !counting;
        status.set_label(&text);
        primary.set_label(if is_open {
            scope.confirm_action_label()
        } else {
            "Start Cooldown"
        });
        let extends = is_open && block.cooldown_can_extend;
        let cancels = is_open || counting;
        timed.show(
            &view,
            &[
                (!counting, !counting),
                (extends, extends),
                (cancels, cancels),
            ],
        );

        let button = match timed.next().await {
            Some(None) => continue,
            Some(Some(button)) => button,
            None => break false,
        };
        let id = block.id.clone();
        let (extends, cancels) = (button == extend, button == cancel);
        let result = timed.run(Some(&button), move |c| match () {
            () if extends => c.extend_cooldown_unlock(&id),
            () if cancels => c.cancel_cooldown_unlock(&id),
            () if is_open => c.unlock(&id, "", scope).map(drop),
            () => c.request_cooldown_unlock(&id).map(drop),
        });
        match result.await {
            Ok(()) if extends => timed.extended("Unlock claim window extended by 5 minutes"),
            Ok(()) if cancels => {
                ctx.toast("Cooldown canceled");
                break false;
            }
            Ok(()) if is_open => break true,
            Ok(()) => {}
            Err(e) => timed.failed(&e),
        }
    };
    timed.close();
    done
}

#[cfg(test)]
mod tests;

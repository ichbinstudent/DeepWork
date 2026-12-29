//! Dialogs and actions for pausing, skipping, and resuming a block's schedule.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::Client;
use deepwork_core::format_time;
use deepwork_core::model::{LockKind, MAX_SCHEDULE_PAUSE_DAYS, MAX_SCHEDULE_PAUSE_SECONDS};
use deepwork_core::protocol::{BlockStatus, ExitCooldownAction, UnlockScope};
use gtk::glib;

use super::timed::{Question, cooldown, run_with_cooldown};
use super::unlock::unlock_block;
use super::{big_button, dialog_box, dialog_shell, presses};
use crate::a11y;
use crate::util::{
    AsyncFocusGuard, FormError, ask, close_if_open, log_and_format_client_error,
    present_dialog_with_focus, spawn, start_label, text_button, wrap_label,
};
use crate::window::Ctx;

pub(super) fn validate_pause_until(ts: f64, now: f64) -> Result<(), String> {
    if !ts.is_finite() || ts <= now {
        return Err("Pick a date and time in the future".into());
    }
    if ts > now + MAX_SCHEDULE_PAUSE_SECONDS {
        return Err(format!(
            "Schedules can be paused for at most {MAX_SCHEDULE_PAUSE_DAYS} days"
        ));
    }
    Ok(())
}

/// This time on the day of `date`.
fn at_time(date: &glib::DateTime, hour: i32, minute: i32) -> Option<glib::DateTime> {
    let (year, month, day) = date.ymd();
    glib::DateTime::from_local(year, month, day, hour, minute, 0.0).ok()
}

/// Nine o'clock in some days.
fn morning_in(days: i32) -> Option<glib::DateTime> {
    at_time(
        &glib::DateTime::now_local().ok()?.add_days(days).ok()?,
        9,
        0,
    )
}

/// What has to be unlocked to pause or skip the schedule.
pub(super) fn scope_to_pause(block: &BlockStatus) -> Option<UnlockScope> {
    let session = block.session_locked.then_some(UnlockScope::Session);
    scope_to_cancel(block).or(session)
}

/// What has to be unlocked to cancel a session that is planned.
pub(super) fn scope_to_cancel(block: &BlockStatus) -> Option<UnlockScope> {
    (block.settings_locked || block.commitment_locked).then_some(UnlockScope::Settings)
}

/// The block, after it was unlocked if it has to be.
async fn unlocked(
    ctx: &Rc<Ctx>,
    block: BlockStatus,
    scope: Option<UnlockScope>,
) -> Option<BlockStatus> {
    match scope {
        Some(scope) => unlock_block(ctx, &block, scope).await,
        None => Some(block),
    }
}

/// Whether the service will ask for a cooldown for changes to the schedule.
fn needs_cooldown(block: &BlockStatus) -> bool {
    block.active && block.config.lock == LockKind::None
}

/// Open the "Pause schedule" dialog for `block`, prompting to unlock first if locked.
pub fn pause_schedule(ctx: &Rc<Ctx>, block: &BlockStatus) {
    spawn(with!([ctx, block], async move {
        let scope = scope_to_pause(&block);
        if let Some(block) = unlocked(&ctx, block, scope).await {
            pause(&ctx, &block).await;
        }
    }));
}

async fn pause(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let name = &block.config.name;
    let text = wrap_label(format!(
        "Pause the recurring schedule for “{name}” until a return date and time. It will resume automatically without turning the schedule off."
    ));
    let presets = crate::util::wrap_box(6, 6).build();
    let buttons = [("Until tomorrow", 1), ("For 3 days", 3), ("For 1 week", 7)]
        .map(|(label, days)| (text_button(label, &["flat"]), days));
    buttons
        .iter()
        .for_each(|(button, _)| presets.append(button));

    let calendar = gtk::Calendar::new();
    a11y::set_label(&calendar, "Resume schedule date");
    let initial = if block.schedule_paused_until > deepwork_core::now() {
        glib::DateTime::from_unix_local(block.schedule_paused_until as i64).ok()
    } else {
        morning_in(1)
    };
    let times = adw::PreferencesGroup::new();
    let [hour, minute] = [
        (
            "Resume hour (24h)",
            23.0,
            1.0,
            initial.as_ref().map_or(9, |t| t.hour()),
        ),
        (
            "Resume minute",
            59.0,
            5.0,
            initial.as_ref().map_or(0, |t| t.minute()),
        ),
    ]
    .map(|(title, max, step, value)| {
        let row = crate::util::number_row(0.0, max, step);
        row.set_title(title);
        row.set_value(value.into());
        times.add(&row);
        row
    });
    if let Some(initial) = &initial {
        calendar.select_day(initial);
    }
    let preview = start_label("")
        .wrap(true)
        .css_classes(["caption", "muted-text"])
        .build();
    let (error, failure) = (FormError::new(&calendar), FormError::unbound());
    let go = big_button("Pause Schedule", "suggested-action");
    let content = dialog_box(14);
    append!(
        content; text.build(), presets, calendar, times, preview, error.widget(), failure.widget(), go
    );

    // Shows when the schedule goes on, and returns that if it's possible.
    let update = with!(
        [calendar, hour, minute, go, preview, error, failure],
        move || {
            failure.clear();
            let time = at_time(&calendar.date(), hour.value() as i32, minute.value() as i32);
            let until = time.map_or(0.0, |t| t.to_unix() as f64);
            let valid = validate_pause_until(until, deepwork_core::now());
            match &valid {
                Ok(()) => {
                    error.clear();
                    let text = format!("Schedule resumes automatically at {}", format_time(until));
                    preview.set_label(&text);
                }
                Err(why) if error.is_showing(why) => {}
                Err(why) => error.set(why),
            }
            preview.set_visible(valid.is_ok());
            go.set_sensitive(valid.is_ok());
            valid.is_ok().then_some(until)
        }
    );
    let update: Rc<dyn Fn() -> Option<f64>> = Rc::new(update);
    update();
    for signal in [
        "day-selected",
        "prev-month",
        "next-month",
        "prev-year",
        "next-year",
    ] {
        calendar.connect_local(
            signal,
            false,
            with!([update], move |_| {
                update();
                None
            }),
        );
    }
    for row in [&hour, &minute] {
        row.connect_value_notify(with!([update], move |_| {
            update();
        }));
    }
    for (button, days) in &buttons {
        let days = *days;
        button.connect_clicked(with!(
            [ctx, calendar, hour, minute, preview, update],
            move |_| {
                if let Some(morning) = morning_in(days) {
                    calendar.select_day(&morning);
                    hour.set_value(9.0);
                    minute.set_value(0.0);
                    if update().is_some() {
                        ctx.announce(
                            &preview.label(),
                            gtk::AccessibleAnnouncementPriority::Medium,
                        );
                    }
                }
            }
        ));
    }

    let dialog = dialog_shell("Pause schedule", 420, &content);
    dialog.set_default_widget(Some(&go));
    let pressed = presses(&dialog, &[&go]);
    present_dialog_with_focus(&dialog, &ctx.window, Some(&buttons[0].0));
    while pressed.recv().await.is_ok() {
        let Some(until) = update() else { continue };
        let focus = AsyncFocusGuard::capture(&go);
        go.set_sensitive(false);
        let question = Question {
            action: Some(ExitCooldownAction::SchedulePause),
            title: "Pause schedule",
            heading: format!("Pause “{name}” schedule?"),
            text: "Pausing the schedule of an active block requires a short cooldown. You can cancel at any time to keep it running.".into(),
            confirm: "Pause Schedule",
            ready: "You can now pause the schedule, or keep it running.",
            harmless: false,
            ask_now: false,
        };
        let op = with!([id = block.id], move |c: &Client| c
            .pause_schedule(&id, until));
        match run_with_cooldown(ctx, &block.id, question, op, || close_if_open(&dialog)).await {
            Ok(true) => ctx.toast(&format!(
                "Paused “{name}” schedule until {}",
                format_time(until)
            )),
            Ok(false) => {}
            Err(e) => {
                failure.set(&log_and_format_client_error(&e));
                go.set_sensitive(true);
                focus.restore();
            }
        }
    }
}

/// Skip the next scheduled occurrence of `block`, enforcing unlock or exit cooldown if needed.
pub fn skip_next_schedule(ctx: &Rc<Ctx>, block: &BlockStatus) {
    spawn(with!([ctx, block], async move {
        let scope = scope_to_pause(&block);
        let Some(block) = unlocked(&ctx, block, scope).await else {
            return;
        };
        let (id, name, ask_now) = (&block.id, &block.config.name, needs_cooldown(&block));
        let current = if ask_now { "current " } else { "" };
        let question = Question {
            action: Some(ExitCooldownAction::SchedulePause),
            title: "Skip next window",
            heading: format!("Skip {current}scheduled window for “{name}”?"),
            text: "Skipping an active scheduled window requires a short cooldown. You can cancel at any time to keep it running.".into(),
            confirm: "Skip Window",
            ready: "You can now skip this window, or keep it running.",
            harmless: false,
            ask_now,
        };
        let op = with!([id], move |c: &Client| c.skip_next_schedule(&id));
        let done = if ask_now {
            Ok(cooldown(&ctx, vec![id.clone()], question, op).await)
        } else {
            run_with_cooldown(&ctx, id, question, op, || {}).await
        };
        match done {
            Ok(true) => ctx.toast(&format!("Skipped next scheduled window for “{name}”")),
            Ok(false) => {}
            Err(e) => ctx.toast_failure("", &e),
        }
    }));
}

/// Resume a paused or skipped schedule immediately.
pub fn resume_schedule(ctx: &Rc<Ctx>, block: &BlockStatus) {
    spawn(with!([ctx, block], async move {
        let (id, name) = (block.id, &block.config.name);
        if ctx.act(move |c| c.resume_schedule(&id)).await.is_some() {
            ctx.toast(&format!("Resumed “{name}” schedule"));
        }
    }));
}

/// Cancels a session planned for `start`, after unlocking the block if
/// necessary and asking. The button `trigger` can't be pressed meanwhile.
pub fn cancel_scheduled_session(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    start: f64,
    trigger: &impl IsA<gtk::Widget>,
) {
    let trigger = trigger.upcast_ref::<gtk::Widget>().downgrade();
    spawn(with!([ctx, block], async move {
        let scope = scope_to_cancel(&block);
        let Some(block) = unlocked(&ctx, block, scope).await else {
            return;
        };
        let (id, name, ask_now) = (&block.id, &block.config.name, needs_cooldown(&block));
        let time = format_time(start);
        let question = Question {
            action: Some(ExitCooldownAction::SchedulePause),
            title: "Cancel scheduled session",
            heading: format!("Cancel scheduled session for “{name}”?"),
            text: format!(
                "Cancelling the scheduled session starting at {time} while “{name}” is active requires a short cooldown. You can cancel at any time to keep it scheduled."
            ),
            confirm: "Cancel Session",
            ready: "You can now cancel this scheduled session, or keep it scheduled.",
            harmless: false,
            ask_now,
        };
        let op = with!([id], move |c: &Client| c
            .cancel_scheduled_session(&id, start));
        let done = if ask_now {
            Ok(cooldown(&ctx, vec![id.clone()], question, op).await)
        } else {
            let trigger = trigger.upgrade();
            let focus = trigger.as_ref().map(AsyncFocusGuard::capture);
            let text = format!(
                "The scheduled session starting at {time} will be removed and won't start automatically."
            );
            let answers = ["Keep Session", "Cancel Session"];
            let sensitive = |on| {
                trigger.iter().for_each(|t| t.set_sensitive(on));
            };
            let mut done = Ok(false);
            if ask(&ctx.window, &question.heading, &text, answers, &[]).await {
                sensitive(false);
                done = run_with_cooldown(&ctx, id, question, op, || sensitive(true)).await;
                sensitive(true);
            }
            if !matches!(done, Ok(true)) {
                focus.map(|f| f.restore());
            }
            done
        };
        match done {
            Ok(true) => ctx.toast(&format!("Cancelled scheduled session for “{name}”")),
            Ok(false) => {}
            Err(e) => ctx.toast_failure("", &e),
        }
    }));
}

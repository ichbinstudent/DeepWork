//! Questions before a block stops and before the computer is frozen.

use std::rc::Rc;

use deepwork_core::client::Client;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, ExitCooldownAction};

use super::timed::{Question, cooldown};
use crate::util::{ask, spawn};
use crate::window::Ctx;

/// Stops a running block after asking: one without a lock after a cooldown, and
/// a strict one while its start can be undone.
pub fn confirm_stop(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let (lock, name) = (block.config.lock, &block.config.name);
    let stop = with!([id = block.id], move |c: &Client| c.stop_block(&id));
    let mut question = Question {
        action: Some(ExitCooldownAction::Stop),
        title: "Stop block",
        heading: format!("Stop “{name}”?"),
        text: "Stopping an active block requires a short cooldown to help you stick with your focus session. You can cancel at any time to keep it running.".into(),
        confirm: "Stop Block",
        ready: "You can now stop the block, or keep it running.",
        harmless: false,
        ask_now: true,
    };
    let mut done = format!("Stopped “{name}”");
    if lock != LockKind::None {
        if block.undo_grace_until <= deepwork_core::now() {
            let text = "The current session will end and blocked websites and apps will be available again.";
            let answers = ["Keep Running", "Stop Block"];
            let answer = ask(&ctx.window, &question.heading, text, answers, &[]);
            return spawn(with!([ctx], async move {
                if answer.await {
                    ctx.act(stop).await;
                }
            }));
        }
        let (kind, effect) = match lock {
            LockKind::Hardcore => ("hardcore", "the lock and admin restrictions take effect"),
            _ => ("strict", "the lock takes effect"),
        };
        question = Question {
            action: None,
            title: "Undo block start",
            heading: format!("Undo “{name}”?"),
            text: format!(
                "You started a {kind} block within the last minute. Undo now to stop it before {effect}."
            ),
            confirm: "Undo Start",
            ask_now: false,
            ..question
        };
        done = format!("Undid “{name}”");
    }
    spawn(with!([ctx, id = block.id], async move {
        if cooldown(&ctx, vec![id], question, stop).await {
            ctx.toast(&done);
        }
    }));
}

/// Asks before the computer is frozen for `minutes`, or until then.
pub fn confirm_freeze(ctx: &Ctx, minutes: u32, is_until: bool) -> impl Future<Output = bool> {
    let seconds = minutes as f64 * 60.0;
    let until = deepwork_core::format_time(deepwork_core::now() + seconds);
    let duration = deepwork_core::format_duration(seconds);
    let heading = if is_until {
        format!("Freeze until {until}?")
    } else {
        format!("Freeze for {duration}?")
    };
    let text = format!(
        "Save your work first. Your screen will lock now for {duration} and keep locking until {until}. This can't be cancelled."
    );
    ask(&ctx.window, &heading, &text, ["Cancel", "Freeze"], &[])
}

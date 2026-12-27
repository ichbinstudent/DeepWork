use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::Client;
use deepwork_core::format_duration;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, ExitCooldownAction};

use super::timed::{Question, run_with_cooldown};
use super::{big_button, bind_spin_activate, dialog_box, dialog_shell, explain, presses};
use crate::util::{
    AsyncFocusGuard, FormError, close_if_open, has_focus_within, log_and_format_client_error,
    present_dialog_with_focus, set_sensitive, spawn, wrap_label,
};
use crate::window::Ctx;

pub fn take_break(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let name = &block.config.name;
    let wait = block.break_cooldown_until - deepwork_core::now();
    if wait > 0.0 {
        let wait = format_duration(wait);
        let text = format!("Wait {wait} before taking another break from “{name}”.");
        return explain(ctx, "Break cooldown", &text);
    }
    let left_min = (block.allowance_left / 60.0).floor();
    if left_min == 0.0 {
        let text = "You've used today's break allowance for this block. It resets tomorrow.";
        return explain(ctx, "No breaks left", text);
    }
    let availability = if block.config.lock == LockKind::Hardcore {
        "Websites and apps it blocks are available during the break, while Hardcore VPN tunnel blocking stays active."
    } else {
        "Everything it blocks is available during the break."
    };
    let text = wrap_label(format!(
        "You have {} of break time left today for “{name}”. {availability} Each break uses at least 1 minute of allowance.",
        format_duration(block.allowance_left)
    ));
    let mins = crate::util::number_row(1.0, left_min, 1.0);
    mins.set_title("Break length (minutes)");
    mins.set_value(left_min.min(5.0));
    let group = adw::PreferencesGroup::new();
    group.add(&mins);
    let error = FormError::unbound();
    mins.connect_value_notify(with!([error], move |_| error.clear()));
    let go = big_button("Start Break", "suggested-action");
    let content = dialog_box(14);
    append!(content; text.build(), group, error.widget(), go);
    let dialog = dialog_shell("Take a break", 420, &content);
    bind_spin_activate(&mins, &go);
    dialog.set_default_widget(Some(&go));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&mins));

    let pressed = presses(&dialog, &[&go]);
    spawn(with!([ctx, block], async move {
        let (id, name) = (&block.id, &block.config.name);
        while pressed.recv().await.is_ok() {
            error.clear();
            let has_focus = has_focus_within(&mins);
            let focus = AsyncFocusGuard::capture(widgets![go, mins][has_focus as usize]);
            let minutes = mins.value() as u32;
            set_sensitive(widgets![go, mins], false);
            let question = Question {
                action: Some(ExitCooldownAction::Break),
                title: "Take a break",
                heading: format!("Start a break from “{name}”?"),
                text: "Taking a break from an active block requires a short cooldown to help you stick with your focus session. You can cancel at any time to keep it running.".into(),
                confirm: "Start Break",
                ready: "You can now start your break, or keep the block running.",
                harmless: false,
                ask_now: false,
            };
            let op = with!([id], move |c: &Client| c.take_break(&id, minutes));
            match run_with_cooldown(&ctx, id, question, op, || close_if_open(&dialog)).await {
                Ok(true) => ctx.toast(&format!("Break started for “{name}”")),
                Ok(false) => {}
                Err(e) => {
                    error.set(&log_and_format_client_error(&e));
                    set_sensitive(widgets![go, mins], true);
                    focus.restore();
                }
            }
        }
    }));
}

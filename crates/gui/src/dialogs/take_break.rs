use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::format_duration;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, ErrorCode, ExitCooldownAction};

use super::confirm::{CooldownDialogSpec, confirm_action_with_cooldown};
use super::{big_button, bind_spin_activate, dialog_shell, explain, vbox};
use crate::util::{AsyncFocusGuard, FormError, present_dialog_with_focus};
use crate::window::Ctx;

pub fn take_break(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let now = deepwork_core::now();
    if block.break_cooldown_until > now {
        return explain(
            ctx,
            "Break cooldown",
            &format!(
                "Wait {} before taking another break from “{}”.",
                format_duration(block.break_cooldown_until - now),
                block.config.name
            ),
        );
    }
    let left_min = (block.allowance_left / 60.0).floor() as u32;
    if left_min == 0 {
        return explain(
            ctx,
            "No breaks left",
            "You've used today's break allowance for this block. It resets tomorrow.",
        );
    }
    let content = vbox(14);
    let availability = if block.config.lock == LockKind::Hardcore {
        "Websites and apps it blocks are available during the break, while Hardcore VPN tunnel blocking stays active."
    } else {
        "Everything it blocks is available during the break."
    };
    content.append(
        &gtk::Label::builder()
            .label(format!(
                "You have {} of break time left today for “{}”. {availability} Each break uses at least 1 minute of allowance.",
                format_duration(block.allowance_left),
                block.config.name
            ))
            .wrap(true)
            .xalign(0.0)
            .build(),
    );
    let mins = adw::SpinRow::with_range(1.0, left_min as f64, 1.0);
    mins.set_title("Break length (minutes)");
    mins.set_value(left_min.min(5) as f64);
    let group = adw::PreferencesGroup::new();
    group.add(&mins);
    content.append(&group);
    let error = FormError::unbound();
    content.append(error.widget());
    {
        let error = error.clone();
        mins.connect_value_notify(move |_| error.clear());
    }
    let go = big_button("Start Break", "suggested-action");
    content.append(&go);
    let dialog = dialog_shell("Take a break", 420, &content);
    bind_spin_activate(&mins, &go);
    dialog.set_default_widget(Some(&go));
    let (ctx2, d2, id, name, mins2, error) = (
        ctx.clone(),
        dialog.clone(),
        block.id.clone(),
        block.config.name.clone(),
        mins.clone(),
        error,
    );
    go.connect_clicked(move |btn| {
        error.clear();
        let focus_guard = if crate::util::has_focus_within(&mins2) {
            AsyncFocusGuard::capture(&mins2)
        } else {
            AsyncFocusGuard::capture(btn)
        };
        btn.set_sensitive(false);
        mins2.set_sensitive(false);
        let m = mins2.value() as u32;
        let (ctx3, btn, mins2, d2, id_rpc, id_cd, name_cd, error2) = (
            ctx2.clone(),
            btn.clone(),
            mins2.clone(),
            d2.clone(),
            id.clone(),
            id.clone(),
            name.clone(),
            error.clone(),
        );
        ctx2.store.run_and_refresh(
            move |c| c.take_break(&id_rpc, m),
            move |res| match res {
                Ok(()) => {
                    d2.close();
                }
                Err(ClientError::Refused {
                    code: Some(ErrorCode::Cooldown),
                    ..
                }) => {
                    d2.close();
                    let id_op = id_cd.clone();
                    let ctx_done = ctx3.clone();
                    let name_done = name_cd.clone();
                    confirm_action_with_cooldown(
                        &ctx3,
                        id_cd,
                        CooldownDialogSpec {
                            action: ExitCooldownAction::Break,
                            window_title: "Take a break".into(),
                            heading: format!("Start a break from “{name_cd}”?"),
                            description: "Taking a break from an active block requires a short \
                                          cooldown to help you stick with your focus session. You \
                                          can cancel at any time to keep it running."
                                .into(),
                            confirm_label: "Start Break".into(),
                            ready_detail:
                                "You can now start your break, or keep the block running.".into(),
                            destructive: true,
                            arm_on_open: false,
                        },
                        Arc::new(move |c| c.take_break(&id_op, m)),
                        move || ctx_done.toast(&format!("Break started for “{name_done}”")),
                    );
                }
                Err(e) => {
                    error2.set(&crate::util::log_and_format_client_error(&e));
                    btn.set_sensitive(true);
                    mins2.set_sensitive(true);
                    focus_guard.restore();
                }
            },
        );
    });
    present_dialog_with_focus(&dialog, &ctx.window, Some(&mins));
}

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::client::{Client, ClientError};
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, ErrorCode, ExitCooldownAction};

use super::exit_cooldown::{
    EXIT_COOLDOWN_ANNOUNCE_KEY, ExitCooldownPhase, describe_exit_cooldown_for,
    exit_cooldown_status_box,
};
use super::timers::attach_periodic_timer;
use super::undo_grace::confirm_undo_grace;
use super::{dialog_shell, vbox};
use crate::a11y;
use crate::util::{AsyncFocusGuard, present_dialog_with_focus};
use crate::window::Ctx;

/// Ask for explicit confirmation before stopping a running block.
/// Unlocked (`LockKind::None`) blocks go through the daemon-enforced exit
/// cooldown dialog; session-unlocked blocks confirm via an alert dialog.
pub fn confirm_stop(ctx: &Rc<Ctx>, block: &BlockStatus) {
    if block.config.lock == LockKind::None {
        let id = block.id.clone();
        let name = block.config.name.clone();
        let id_op = id.clone();
        let ctx_done = ctx.clone();
        let name_done = name.clone();
        confirm_action_with_cooldown(
            ctx,
            id,
            CooldownDialogSpec {
                action: ExitCooldownAction::Stop,
                window_title: "Stop block".into(),
                heading: format!("Stop “{name}”?"),
                description: "Stopping an active block requires a short cooldown to help you \
                              stick with your focus session. You can cancel at any time to keep \
                              it running."
                    .into(),
                confirm_label: "Stop Block".into(),
                ready_detail: "You can now stop the block, or keep it running.".into(),
                destructive: true,
                arm_on_open: true,
            },
            Arc::new(move |c| c.stop_block(&id_op)),
            move || ctx_done.toast(&format!("Stopped “{name_done}”")),
        );
        return;
    }
    if block.undo_grace_until > deepwork_core::now() {
        confirm_undo_grace(ctx, block);
        return;
    }
    let d = adw::AlertDialog::new(
        Some(&format!("Stop “{}”?", block.config.name)),
        Some("The current session will end and blocked websites and apps will be available again."),
    );
    d.add_response("cancel", "Keep Running");
    d.add_response("stop", "Stop Block");
    d.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let (ctx2, id) = (ctx.clone(), block.id.clone());
    d.connect_response(None, move |_, resp| {
        if resp == "stop" {
            let id = id.clone();
            ctx2.act(move |c| c.stop_block(&id), |_| {});
        }
    });
    d.present(Some(&ctx.window));
}

/// Configuration for [`confirm_action_with_cooldown`].
pub struct CooldownDialogSpec {
    pub action: ExitCooldownAction,
    pub window_title: String,
    pub heading: String,
    pub description: String,
    pub confirm_label: String,
    pub ready_detail: String,
    pub destructive: bool,
    pub arm_on_open: bool,
}

/// Daemon RPC invoked by [`confirm_action_with_cooldown`] to arm and confirm
/// the cooldown-gated action.
pub type CooldownOp = Arc<dyn Fn(&Client) -> Result<(), ClientError> + Send + Sync + 'static>;

/// Confirm a cooldown-gated action on an active unlocked (`LockKind::None`)
/// block after the daemon-enforced per-action cooldown expires, allowing the
/// user to cancel and keep the focus session running.
pub fn confirm_action_with_cooldown(
    ctx: &Rc<Ctx>,
    block_id: String,
    spec: CooldownDialogSpec,
    op: CooldownOp,
    on_success: impl Fn() + 'static,
) {
    let id = block_id;
    let action = spec.action;
    let on_success: Rc<dyn Fn()> = Rc::new(on_success);
    let confirm_label = Rc::new(spec.confirm_label.clone());
    let ready_detail = Rc::new(spec.ready_detail);
    let content = vbox(18);

    let heading = a11y::heading_label(&spec.heading, 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let desc = gtk::Label::builder()
        .label(&spec.description)
        .wrap(true)
        .xalign(0.0)
        .build();
    content.append(&desc);

    let countdown = gtk::Label::builder()
        .label("Starting cooldown…")
        .css_classes(["duration-big"])
        .build();
    let detail = gtk::Label::builder()
        .label("Waiting for the service…")
        .wrap(true)
        .css_classes(["muted-text"])
        .build();
    let timer_box = exit_cooldown_status_box();
    timer_box.append(&countdown);
    timer_box.append(&detail);
    content.append(&timer_box);

    let extend = gtk::Button::builder()
        .label("Extend 1 min")
        .halign(gtk::Align::Center)
        .visible(false)
        .build();
    extend.add_css_class("pill");
    content.append(&extend);

    let buttons = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .margin_top(6)
        .build();
    let keep = gtk::Button::builder().label("Keep Running").build();
    keep.add_css_class("pill");
    keep.add_css_class("suggested-action");
    let confirm = gtk::Button::builder()
        .label(&spec.confirm_label)
        .sensitive(false)
        .build();
    confirm.add_css_class("pill");
    if spec.destructive {
        confirm.add_css_class("destructive-action");
    }
    buttons.append(&keep);
    buttons.append(&confirm);
    content.append(&buttons);

    let dialog = dialog_shell(&spec.window_title, 420, &content);
    let completed = Rc::new(Cell::new(false));
    let canceled = Rc::new(Cell::new(false));
    let in_flight = Rc::new(Cell::new(false));
    let extend_in_flight = Rc::new(Cell::new(false));
    let already_armed = ctx.store.block(&id).is_some_and(|b| {
        b.exit_cooldown_until > 0.0 && b.exit_cooldown_action.is_none_or(|a| a == action)
    });
    let saw_cooldown = Rc::new(Cell::new(already_armed));

    ctx.record_announcement_state(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        ExitCooldownPhase::Starting.state_key(),
    );

    let refresh_ui: Rc<dyn Fn()> = {
        let (
            ctx,
            id,
            dialog,
            countdown,
            detail,
            confirm,
            extend,
            in_flight,
            extend_in_flight,
            saw_cooldown,
            confirm_label,
            ready_detail,
        ) = (
            ctx.clone(),
            id.clone(),
            dialog.clone(),
            countdown.clone(),
            detail.clone(),
            confirm.clone(),
            extend.clone(),
            in_flight.clone(),
            extend_in_flight.clone(),
            saw_cooldown.clone(),
            confirm_label.clone(),
            ready_detail.clone(),
        );
        Rc::new(move || {
            let Some(b) = ctx.store.block(&id) else {
                dialog.close();
                return;
            };
            if !b.active {
                dialog.close();
                return;
            }
            let matching_until = if b.exit_cooldown_until > 0.0
                && b.exit_cooldown_action.is_none_or(|a| a == action)
            {
                b.exit_cooldown_until
            } else {
                0.0
            };
            if matching_until > 0.0 {
                saw_cooldown.set(true);
            }
            let now = deepwork_core::now();
            let view = describe_exit_cooldown_for(
                matching_until,
                now,
                saw_cooldown.get(),
                confirm_label.as_str(),
                ready_detail.as_str(),
            );
            countdown.set_label(&view.countdown);
            detail.set_label(&view.detail);
            let busy = in_flight.get() || extend_in_flight.get();
            confirm.set_sensitive(view.can_stop && !busy);
            extend.set_visible(view.show_extend);
            extend.set_sensitive(view.show_extend && !busy);
            ctx.announce_change(
                EXIT_COOLDOWN_ANNOUNCE_KEY,
                view.phase.state_key(),
                view.announcement.as_deref(),
                view.priority,
            );
        })
    };

    refresh_ui();

    // Initiate the daemon cooldown on open when requested and not already armed.
    if spec.arm_on_open && !already_armed {
        let (ctx2, dialog2, completed2, refresh2, on_success2, op_rpc) = (
            ctx.clone(),
            dialog.clone(),
            completed.clone(),
            refresh_ui.clone(),
            on_success.clone(),
            op.clone(),
        );
        ctx.store.run_and_refresh(
            move |c| op_rpc(c),
            move |res| match res {
                Ok(()) => {
                    completed2.set(true);
                    dialog2.close();
                    on_success2();
                }
                Err(ClientError::Refused {
                    code: Some(ErrorCode::Cooldown),
                    ..
                }) => {
                    refresh2();
                }
                Err(e) => {
                    ctx2.toast(&crate::util::log_and_format_client_error(&e));
                    dialog2.close();
                }
            },
        );
    }

    {
        let refresh = refresh_ui.clone();
        attach_periodic_timer(&dialog, Duration::from_millis(250), move || refresh());
    }

    {
        let (ctx, id, extend_in_flight, in_flight, confirm, keep, refresh_ui) = (
            ctx.clone(),
            id.clone(),
            extend_in_flight.clone(),
            in_flight.clone(),
            confirm.clone(),
            keep.clone(),
            refresh_ui.clone(),
        );
        extend.connect_clicked(move |btn| {
            if in_flight.get() || extend_in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            extend_in_flight.set(true);
            btn.set_sensitive(false);
            confirm.set_sensitive(false);
            let (ctx2, id_rpc, extend_in_flight2, confirm2, keep2, refresh2) = (
                ctx.clone(),
                id.clone(),
                extend_in_flight.clone(),
                confirm.clone(),
                keep.clone(),
                refresh_ui.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| c.extend_exit(&id_rpc),
                move |res| {
                    extend_in_flight2.set(false);
                    match res {
                        Ok(()) => {
                            ctx2.record_announcement_state(
                                EXIT_COOLDOWN_ANNOUNCE_KEY,
                                ExitCooldownPhase::Ready.state_key(),
                            );
                            ctx2.announce(
                                "Ready window extended by 1 minute",
                                gtk::AccessibleAnnouncementPriority::Medium,
                            );
                            refresh2();
                        }
                        Err(e) => {
                            ctx2.toast(&crate::util::log_and_format_client_error(&e));
                            refresh2();
                        }
                    }
                    if !focus_guard.restore() && !focus_guard.restore_to(&confirm2) {
                        focus_guard.restore_to(&keep2);
                    }
                },
            );
        });
    }

    {
        let (ctx, id, dialog, canceled) =
            (ctx.clone(), id.clone(), dialog.clone(), canceled.clone());
        keep.connect_clicked(move |_| {
            canceled.set(true);
            let id = id.clone();
            ctx.store
                .run_and_refresh(move |c| c.cancel_exit(&id), |_| {});
            dialog.close();
        });
    }

    {
        let (ctx, dialog, completed, in_flight, extend_in_flight, extend, refresh_ui, keep) = (
            ctx.clone(),
            dialog.clone(),
            completed.clone(),
            in_flight.clone(),
            extend_in_flight.clone(),
            extend.clone(),
            refresh_ui.clone(),
            keep.clone(),
        );
        confirm.connect_clicked(move |btn| {
            if in_flight.get() || extend_in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            btn.set_sensitive(false);
            extend.set_sensitive(false);
            let (ctx2, dialog2, completed2, in_flight2, refresh2, keep2, on_success2, op_rpc) = (
                ctx.clone(),
                dialog.clone(),
                completed.clone(),
                in_flight.clone(),
                refresh_ui.clone(),
                keep.clone(),
                on_success.clone(),
                op.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| op_rpc(c),
                move |res| {
                    in_flight2.set(false);
                    match res {
                        Ok(()) => {
                            completed2.set(true);
                            dialog2.close();
                            on_success2();
                        }
                        Err(ClientError::Refused {
                            code: Some(ErrorCode::Cooldown),
                            ..
                        }) => {
                            refresh2();
                            if !focus_guard.restore() {
                                focus_guard.restore_to(&keep2);
                            }
                        }
                        Err(e) => {
                            ctx2.toast(&crate::util::log_and_format_client_error(&e));
                            refresh2();
                            if !focus_guard.restore() {
                                focus_guard.restore_to(&keep2);
                            }
                        }
                    }
                },
            );
        });
    }

    {
        let (ctx, id, completed, canceled) =
            (ctx.clone(), id.clone(), completed.clone(), canceled.clone());
        dialog.connect_closed(move |_| {
            ctx.clear_announcement_state(EXIT_COOLDOWN_ANNOUNCE_KEY);
            if !completed.get() && !canceled.get() {
                let id = id.clone();
                ctx.store
                    .run_and_refresh(move |c| c.cancel_exit(&id), |_| {});
            }
        });
    }

    dialog.set_default_widget(Some(&keep));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&keep));
}

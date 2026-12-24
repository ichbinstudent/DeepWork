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
use crate::util::{
    AsyncFocusGuard, FormError, present_alert_dialog_with_focus, present_dialog_with_focus,
    set_sensitive_with_fallback, set_visible_with_fallback,
};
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
    present_alert_dialog_with_focus(&d, &ctx.window, &[], move |resp| {
        if resp == "stop" {
            let id = id.clone();
            ctx2.act(move |c| c.stop_block(&id), |_| {});
        }
    });
}

/// Ask for explicit confirmation before freezing the computer.
///
/// When `until_heading` is `true`, the heading reads `"Freeze until <time>?"`;
/// otherwise it reads `"Freeze for <duration>?"`.
pub fn confirm_freeze_with_hooks(
    ctx: &Rc<Ctx>,
    minutes: u32,
    now: f64,
    until_heading: bool,
    on_start: impl Fn() + 'static,
    on_done: impl Fn() + 'static,
) {
    let until = deepwork_core::format_time(now + minutes as f64 * 60.0);
    let duration = deepwork_core::format_duration(minutes as f64 * 60.0);
    let heading = if until_heading {
        format!("Freeze until {until}?")
    } else {
        format!("Freeze for {duration}?")
    };
    let body = format!(
        "Save your work first. Your screen will lock now for {duration} and keep locking until {until}. This can't be cancelled."
    );
    let d = adw::AlertDialog::new(Some(&heading), Some(&body));
    d.add_response("cancel", "Cancel");
    d.add_response("freeze", "Freeze");
    d.set_response_appearance("freeze", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");

    let ctx2 = ctx.clone();
    let on_done = Rc::new(on_done);
    present_alert_dialog_with_focus(&d, &ctx.window, &[], move |r| {
        if r != "freeze" {
            return;
        }
        on_start();
        let on_done = Rc::clone(&on_done);
        ctx2.act(
            move |c| c.freeze(minutes),
            move |_| {
                on_done();
            },
        );
    });
}

/// Ask for explicit confirmation before freezing the computer for `minutes`.
pub fn confirm_freeze(ctx: &Rc<Ctx>, minutes: u32) {
    confirm_freeze_with_hooks(ctx, minutes, deepwork_core::now(), false, || {}, || {});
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DialogPhase {
    Idle,
    ConfirmInFlight,
    ExtendInFlight,
    RestartInFlight,
    Completed,
    Canceled,
}

impl DialogPhase {
    pub(super) fn is_busy(self) -> bool {
        matches!(
            self,
            Self::ConfirmInFlight | Self::ExtendInFlight | Self::RestartInFlight
        )
    }

    pub(super) fn should_cancel_on_close(self) -> bool {
        !matches!(self, Self::Completed | Self::Canceled)
    }

    pub(super) fn begin_confirm(&mut self) -> bool {
        if *self != Self::Idle {
            return false;
        }
        *self = Self::ConfirmInFlight;
        true
    }

    pub(super) fn begin_extend(&mut self) -> bool {
        if *self != Self::Idle {
            return false;
        }
        *self = Self::ExtendInFlight;
        true
    }

    pub(super) fn begin_restart(&mut self) -> bool {
        if *self != Self::Idle {
            return false;
        }
        *self = Self::RestartInFlight;
        true
    }

    pub(super) fn finish_success(&mut self) {
        *self = Self::Completed;
    }

    pub(super) fn finish_idle(&mut self) {
        if self.is_busy() {
            *self = Self::Idle;
        }
    }

    pub(super) fn mark_canceled(&mut self) {
        if *self != Self::Completed {
            *self = Self::Canceled;
        }
    }
}

struct CooldownDialogController {
    ctx: Rc<Ctx>,
    ids: Vec<String>,
    action: ExitCooldownAction,
    dialog: adw::Dialog,
    countdown: gtk::Label,
    detail: gtk::Label,
    confirm: gtk::Button,
    extend: gtk::Button,
    restart: gtk::Button,
    keep: gtk::Button,
    error: FormError,
    confirm_label: String,
    ready_detail: String,
    op: CooldownOp,
    on_success: Box<dyn Fn()>,
    phase: Cell<DialogPhase>,
    saw_cooldown: Cell<bool>,
}

impl CooldownDialogController {
    fn update_phase<R>(&self, f: impl FnOnce(&mut DialogPhase) -> R) -> R {
        let mut phase = self.phase.get();
        let out = f(&mut phase);
        self.phase.set(phase);
        out
    }

    fn refresh_ui(&self) {
        let blocks: Vec<BlockStatus> = self
            .ids
            .iter()
            .filter_map(|id| self.ctx.store.block(id))
            .collect();
        if blocks.is_empty()
            || !blocks
                .iter()
                .any(|b| b.active || b.exit_cooldown_until > 0.0)
        {
            self.dialog.close();
            return;
        }
        let matching_until = blocks
            .iter()
            .filter(|b| {
                b.exit_cooldown_until > 0.0
                    && b.exit_cooldown_action.is_none_or(|a| a == self.action)
            })
            .map(|b| b.exit_cooldown_until)
            .fold(0.0_f64, f64::max);
        if matching_until > 0.0 {
            self.saw_cooldown.set(true);
        }
        let view = describe_exit_cooldown_for(
            matching_until,
            deepwork_core::now(),
            self.saw_cooldown.get(),
            &self.confirm_label,
            &self.ready_detail,
        );
        self.countdown.set_label(&view.countdown);
        self.detail.set_label(&view.detail);
        let busy = self.phase.get().is_busy();
        set_sensitive_with_fallback(
            &self.confirm,
            view.can_stop && !busy,
            &[self.keep.upcast_ref()],
        );
        set_visible_with_fallback(
            &self.extend,
            view.show_extend,
            &[self.confirm.upcast_ref(), self.keep.upcast_ref()],
        );
        set_sensitive_with_fallback(
            &self.extend,
            view.show_extend && !busy,
            &[self.confirm.upcast_ref(), self.keep.upcast_ref()],
        );
        set_visible_with_fallback(&self.restart, view.show_restart, &[self.keep.upcast_ref()]);
        set_sensitive_with_fallback(
            &self.restart,
            view.show_restart && !busy,
            &[self.keep.upcast_ref()],
        );
        self.ctx.announce_change(
            EXIT_COOLDOWN_ANNOUNCE_KEY,
            view.phase.state_key(),
            view.announcement.as_deref(),
            view.priority,
        );
    }

    fn handle_action_result(
        &self,
        res: Result<(), ClientError>,
        focus_guard: Option<AsyncFocusGuard>,
        close_on_error: bool,
    ) {
        match res {
            Ok(()) => {
                self.error.clear();
                self.update_phase(DialogPhase::finish_success);
                self.dialog.close();
                (self.on_success)();
            }
            Err(ClientError::Refused {
                code: Some(ErrorCode::Cooldown),
                ..
            }) => {
                self.error.clear();
                self.update_phase(DialogPhase::finish_idle);
                self.refresh_ui();
                if let Some(guard) = focus_guard {
                    guard.restore_or_fallback(&[self.keep.upcast_ref()]);
                }
            }
            Err(e) => {
                self.update_phase(DialogPhase::finish_idle);
                let msg = crate::util::log_and_format_client_error(&e);
                if close_on_error {
                    self.dialog.close();
                    self.ctx.toast_error(&msg);
                } else {
                    self.error.set(&msg);
                    self.refresh_ui();
                    if let Some(guard) = focus_guard {
                        guard.restore_or_fallback(&[self.keep.upcast_ref()]);
                    }
                }
            }
        }
    }

    fn arm_on_open(self: &Rc<Self>) {
        let ctrl = Rc::clone(self);
        let op = self.op.clone();
        self.ctx.store.run_and_refresh(
            move |c| op(c),
            move |res| ctrl.handle_action_result(res, None, true),
        );
    }

    fn on_extend_clicked(self: &Rc<Self>, btn: &gtk::Button) {
        if !self.update_phase(DialogPhase::begin_extend) {
            return;
        }
        self.error.clear();
        let focus_guard = AsyncFocusGuard::capture(btn);
        btn.set_sensitive(false);
        self.confirm.set_sensitive(false);
        self.restart.set_sensitive(false);
        let ctrl = Rc::clone(self);
        let ids: Vec<String> = self
            .ids
            .iter()
            .filter(|id| {
                self.ctx
                    .store
                    .block(id)
                    .is_some_and(|b| b.exit_cooldown_until > 0.0)
            })
            .cloned()
            .collect();
        let ids = if ids.is_empty() {
            self.ids.clone()
        } else {
            ids
        };
        self.ctx.store.run_and_refresh(
            move |c| {
                for id in &ids {
                    c.extend_exit(id)?;
                }
                Ok(())
            },
            move |res| {
                ctrl.update_phase(DialogPhase::finish_idle);
                match res {
                    Ok(()) => {
                        ctrl.error.clear();
                        ctrl.ctx.record_announcement_state(
                            EXIT_COOLDOWN_ANNOUNCE_KEY,
                            ExitCooldownPhase::Ready.state_key(),
                        );
                        ctrl.ctx.announce(
                            "Ready window extended by 1 minute",
                            gtk::AccessibleAnnouncementPriority::Medium,
                        );
                        ctrl.refresh_ui();
                    }
                    Err(e) => {
                        ctrl.error
                            .set(&crate::util::log_and_format_client_error(&e));
                        ctrl.refresh_ui();
                    }
                }
                focus_guard
                    .restore_or_fallback(&[ctrl.confirm.upcast_ref(), ctrl.keep.upcast_ref()]);
            },
        );
    }

    fn on_restart_clicked(self: &Rc<Self>, btn: &gtk::Button) {
        if !self.update_phase(DialogPhase::begin_restart) {
            return;
        }
        self.error.clear();
        let focus_guard = AsyncFocusGuard::capture(btn);
        btn.set_sensitive(false);
        self.confirm.set_sensitive(false);
        self.extend.set_sensitive(false);
        let cancel_ids: Vec<String> = self
            .ids
            .iter()
            .filter(|id| {
                self.ctx.store.block(id).is_some_and(|b| {
                    b.exit_cooldown_until > 0.0
                        && b.exit_cooldown_action.is_none_or(|a| a == self.action)
                })
            })
            .cloned()
            .collect();
        let ctrl = Rc::clone(self);
        let op = self.op.clone();
        self.ctx.store.run_and_refresh(
            move |c| {
                for id in &cancel_ids {
                    c.cancel_exit(id)?;
                }
                op(c)
            },
            move |res| ctrl.handle_action_result(res, Some(focus_guard), false),
        );
    }

    fn on_keep_clicked(&self) {
        if self.phase.get().should_cancel_on_close() {
            self.update_phase(DialogPhase::mark_canceled);
            let ids = self.ids.clone();
            self.ctx.store.run_and_refresh(
                move |c| {
                    for id in &ids {
                        let _ = c.cancel_exit(id);
                    }
                    Ok(())
                },
                |_| {},
            );
        }
        self.dialog.close();
    }

    fn on_confirm_clicked(self: &Rc<Self>, btn: &gtk::Button) {
        if !self.update_phase(DialogPhase::begin_confirm) {
            return;
        }
        self.error.clear();
        let focus_guard = AsyncFocusGuard::capture(btn);
        btn.set_sensitive(false);
        self.extend.set_sensitive(false);
        self.restart.set_sensitive(false);
        let ctrl = Rc::clone(self);
        let op = self.op.clone();
        self.ctx.store.run_and_refresh(
            move |c| op(c),
            move |res| ctrl.handle_action_result(res, Some(focus_guard), false),
        );
    }

    fn on_closed(&self) {
        self.ctx
            .clear_announcement_state(EXIT_COOLDOWN_ANNOUNCE_KEY);
        if self.phase.get().should_cancel_on_close() {
            self.update_phase(DialogPhase::mark_canceled);
            let ids = self.ids.clone();
            self.ctx.store.run_and_refresh(
                move |c| {
                    for id in &ids {
                        let _ = c.cancel_exit(id);
                    }
                    Ok(())
                },
                |_| {},
            );
        }
    }

    fn connect_signals(self: &Rc<Self>) {
        let ctrl = Rc::clone(self);
        attach_periodic_timer(&self.dialog, Duration::from_millis(250), move || {
            ctrl.refresh_ui();
        });

        let ctrl = Rc::clone(self);
        self.extend.connect_clicked(move |btn| {
            ctrl.on_extend_clicked(btn);
        });

        let ctrl = Rc::clone(self);
        self.restart.connect_clicked(move |btn| {
            ctrl.on_restart_clicked(btn);
        });

        let ctrl = Rc::clone(self);
        self.keep.connect_clicked(move |_| {
            ctrl.on_keep_clicked();
        });

        let ctrl = Rc::clone(self);
        self.confirm.connect_clicked(move |btn| {
            ctrl.on_confirm_clicked(btn);
        });

        let ctrl = Rc::clone(self);
        self.dialog.connect_closed(move |_| {
            ctrl.on_closed();
        });
    }
}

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
    confirm_blocks_action_with_cooldown(ctx, vec![block_id], spec, op, on_success);
}

/// Confirm a cooldown-gated action that affects one or more active or
/// usage-metering unlocked (`LockKind::None`) blocks (such as editing or
/// deleting a shared custom list).
pub(super) fn confirm_blocks_action_with_cooldown(
    ctx: &Rc<Ctx>,
    block_ids: Vec<String>,
    spec: CooldownDialogSpec,
    op: CooldownOp,
    on_success: impl Fn() + 'static,
) {
    let content = vbox(18);

    let heading = a11y::heading_label(&spec.heading, 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let desc = gtk::Label::builder()
        .label(&spec.description)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    content.append(&desc);

    let countdown = gtk::Label::builder()
        .label("Starting cooldown…")
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["duration-big"])
        .build();
    let detail = gtk::Label::builder()
        .label("Waiting for the service…")
        .wrap(true)
        .justify(gtk::Justification::Center)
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

    let restart = gtk::Button::builder()
        .label("Restart Cooldown")
        .halign(gtk::Align::Center)
        .visible(false)
        .build();
    restart.add_css_class("pill");
    content.append(&restart);

    let error = FormError::unbound();
    content.append(error.widget());

    let buttons = adw::WrapBox::builder()
        .child_spacing(12)
        .line_spacing(8)
        .align(0.5)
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
    let already_armed = block_ids.iter().any(|block_id| {
        ctx.store.block(block_id).is_some_and(|b| {
            b.exit_cooldown_until > 0.0 && b.exit_cooldown_action.is_none_or(|a| a == spec.action)
        })
    });
    let controller = Rc::new(CooldownDialogController {
        ctx: ctx.clone(),
        ids: block_ids,
        action: spec.action,
        dialog,
        countdown,
        detail,
        confirm,
        extend,
        restart,
        keep,
        error,
        confirm_label: spec.confirm_label,
        ready_detail: spec.ready_detail,
        op,
        on_success: Box::new(on_success),
        phase: Cell::new(DialogPhase::Idle),
        saw_cooldown: Cell::new(already_armed),
    });

    ctx.record_announcement_state(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        ExitCooldownPhase::Starting.state_key(),
    );

    controller.refresh_ui();
    if spec.arm_on_open && !already_armed {
        controller.arm_on_open();
    }
    controller.connect_signals();

    controller.dialog.set_default_widget(Some(&controller.keep));
    present_dialog_with_focus(&controller.dialog, &ctx.window, Some(&controller.keep));
}

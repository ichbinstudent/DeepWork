//! Dialogs and actions for pausing, skipping, and resuming a block's schedule.

use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::format_time;
use deepwork_core::model::{LockKind, MAX_SCHEDULE_PAUSE_DAYS, MAX_SCHEDULE_PAUSE_SECONDS};
use deepwork_core::protocol::{BlockStatus, ErrorCode, ExitCooldownAction, UnlockScope};
use gtk::glib;

use super::confirm::{CooldownDialogSpec, CooldownOp, confirm_action_with_cooldown};
use super::unlock::unlock_then;
use super::{big_button, dialog_shell, vbox};
use crate::a11y;
use crate::util::{
    AsyncFocusGuard, FormError, log_and_format_client_error, present_alert_dialog_with_focus,
    present_dialog_with_focus, text_button,
};
use crate::window::Ctx;

fn validate_pause_until(ts: f64, now: f64) -> Result<(), String> {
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

fn combine_local_date_time(date: &glib::DateTime, hour: i32, minute: i32) -> f64 {
    glib::DateTime::from_local(
        date.year(),
        date.month(),
        date.day_of_month(),
        hour,
        minute,
        0.0,
    )
    .map(|d| d.to_unix() as f64)
    .unwrap_or(0.0)
}

fn preset_local_datetime(days_ahead: i32, hour: i32, minute: i32) -> Option<glib::DateTime> {
    let now = glib::DateTime::now_local().ok()?;
    let target = now.add_days(days_ahead).ok()?;
    glib::DateTime::from_local(
        target.year(),
        target.month(),
        target.day_of_month(),
        hour,
        minute,
        0.0,
    )
    .ok()
}

fn unlock_scope_for_schedule_pause(block: &BlockStatus) -> Option<UnlockScope> {
    if block.settings_locked || block.commitment_locked {
        Some(UnlockScope::Settings)
    } else if block.session_locked {
        Some(UnlockScope::Session)
    } else {
        None
    }
}

fn pause_cooldown_spec(name: &str) -> CooldownDialogSpec {
    CooldownDialogSpec {
        action: ExitCooldownAction::SchedulePause,
        window_title: "Pause schedule".into(),
        heading: format!("Pause “{name}” schedule?"),
        description: "Pausing the schedule of an active block requires a short \
                      cooldown. You can cancel at any time to keep it running."
            .into(),
        confirm_label: "Pause Schedule".into(),
        ready_detail: "You can now pause the schedule, or keep it running.".into(),
        destructive: true,
        arm_on_open: false,
    }
}

fn skip_cooldown_spec(name: &str, arm_on_open: bool) -> CooldownDialogSpec {
    let heading = if arm_on_open {
        format!("Skip current scheduled window for “{name}”?")
    } else {
        format!("Skip scheduled window for “{name}”?")
    };
    CooldownDialogSpec {
        action: ExitCooldownAction::SchedulePause,
        window_title: "Skip next window".into(),
        heading,
        description: "Skipping an active scheduled window requires a short cooldown. \
                      You can cancel at any time to keep it running."
            .into(),
        confirm_label: "Skip Window".into(),
        ready_detail: "You can now skip this window, or keep it running.".into(),
        destructive: true,
        arm_on_open,
    }
}

fn cancel_scheduled_cooldown_spec(
    name: &str,
    start_ts: f64,
    arm_on_open: bool,
) -> CooldownDialogSpec {
    CooldownDialogSpec {
        action: ExitCooldownAction::SchedulePause,
        window_title: "Cancel scheduled session".into(),
        heading: format!("Cancel scheduled session for “{name}”?"),
        description: format!(
            "Cancelling the scheduled session starting at {} while “{name}” is active \
             requires a short cooldown. You can cancel at any time to keep it scheduled.",
            format_time(start_ts)
        ),
        confirm_label: "Cancel Session".into(),
        ready_detail: "You can now cancel this scheduled session, or keep it scheduled.".into(),
        destructive: true,
        arm_on_open,
    }
}

struct CooldownAction {
    block_id: String,
    spec: CooldownDialogSpec,
    op: CooldownOp,
    success_toast: String,
}

fn confirm_cooldown_action(ctx: &Rc<Ctx>, action: CooldownAction) {
    let ctx_done = Rc::clone(ctx);
    let success_toast = action.success_toast;
    confirm_action_with_cooldown(ctx, action.block_id, action.spec, action.op, move || {
        ctx_done.toast(&success_toast)
    });
}

fn run_with_cooldown_fallback(
    ctx: &Rc<Ctx>,
    action: CooldownAction,
    on_accepted: impl FnOnce() + 'static,
    on_err: impl FnOnce(String) + 'static,
) {
    let ctx_res = Rc::clone(ctx);
    let op_rpc = Arc::clone(&action.op);
    ctx.store.run_and_refresh(
        move |c| op_rpc(c),
        move |res| match res {
            Ok(()) => {
                on_accepted();
                ctx_res.toast(&action.success_toast);
            }
            Err(ClientError::Refused {
                code: Some(ErrorCode::Cooldown),
                ..
            }) => {
                on_accepted();
                confirm_cooldown_action(&ctx_res, action);
            }
            Err(e) => on_err(log_and_format_client_error(&e)),
        },
    );
}

struct PauseDialogController {
    ctx: Rc<Ctx>,
    dialog: adw::Dialog,
    block_id: String,
    block_name: String,
    cal: gtk::Calendar,
    hour_row: adw::SpinRow,
    min_row: adw::SpinRow,
    preview: gtk::Label,
    error: FormError,
    rpc_error: FormError,
    go: gtk::Button,
}

impl PauseDialogController {
    fn selected_pause_until(&self) -> f64 {
        combine_local_date_time(
            &self.cal.date(),
            self.hour_row.value() as i32,
            self.min_row.value() as i32,
        )
    }

    fn sync_preview(&self) {
        self.rpc_error.clear();
        let ts = self.selected_pause_until();
        match validate_pause_until(ts, deepwork_core::now()) {
            Ok(()) => {
                self.error.clear();
                self.preview.set_label(&format!(
                    "Schedule resumes automatically at {}",
                    format_time(ts)
                ));
                self.preview.set_visible(true);
                self.go.set_sensitive(true);
            }
            Err(msg) => {
                self.preview.set_visible(false);
                if !self.error.is_showing(&msg) {
                    self.error.set(&msg);
                }
                self.go.set_sensitive(false);
            }
        }
    }

    fn apply_preset(&self, days: i32) {
        if let Some(dt) = preset_local_datetime(days, 9, 0) {
            self.cal.select_day(&dt);
            self.hour_row.set_value(9.0);
            self.min_row.set_value(0.0);
            self.sync_preview();
            if self.preview.is_visible() {
                self.ctx.announce(
                    self.preview.label().as_str(),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
        }
    }

    fn bind_preset(self: &Rc<Self>, btn: &gtk::Button, days: i32) {
        let ctrl = Rc::clone(self);
        btn.connect_clicked(move |_| ctrl.apply_preset(days));
    }

    fn on_submit(self: &Rc<Self>, btn: &gtk::Button) {
        self.rpc_error.clear();
        let ts = self.selected_pause_until();
        if validate_pause_until(ts, deepwork_core::now()).is_err() {
            self.sync_preview();
            return;
        }
        let focus_guard = AsyncFocusGuard::capture(btn);
        btn.set_sensitive(false);
        let id_op = self.block_id.clone();
        let action = CooldownAction {
            block_id: self.block_id.clone(),
            spec: pause_cooldown_spec(&self.block_name),
            op: Arc::new(move |c| c.pause_schedule(&id_op, ts)),
            success_toast: format!(
                "Paused “{}” schedule until {}",
                self.block_name,
                format_time(ts)
            ),
        };
        let ctrl_ok = Rc::clone(self);
        let ctrl_err = Rc::clone(self);
        let btn = btn.clone();
        run_with_cooldown_fallback(
            &self.ctx,
            action,
            move || {
                ctrl_ok.dialog.close();
            },
            move |msg| {
                ctrl_err.rpc_error.set(&msg);
                btn.set_sensitive(true);
                focus_guard.restore();
            },
        );
    }

    fn connect_signals(self: &Rc<Self>, presets: &[(&gtk::Button, i32)]) {
        for &(btn, days) in presets {
            self.bind_preset(btn, days);
        }

        let ctrl = Rc::clone(self);
        self.cal.connect_day_selected(move |_| ctrl.sync_preview());
        let ctrl = Rc::clone(self);
        self.cal.connect_prev_month(move |_| ctrl.sync_preview());
        let ctrl = Rc::clone(self);
        self.cal.connect_next_month(move |_| ctrl.sync_preview());
        let ctrl = Rc::clone(self);
        self.cal.connect_prev_year(move |_| ctrl.sync_preview());
        let ctrl = Rc::clone(self);
        self.cal.connect_next_year(move |_| ctrl.sync_preview());
        let ctrl = Rc::clone(self);
        self.hour_row
            .connect_value_notify(move |_| ctrl.sync_preview());
        let ctrl = Rc::clone(self);
        self.min_row
            .connect_value_notify(move |_| ctrl.sync_preview());

        let ctrl = Rc::clone(self);
        self.go.connect_clicked(move |btn| ctrl.on_submit(btn));
    }
}

/// Open the "Pause schedule" dialog for `block`, prompting to unlock first if locked.
pub fn pause_schedule(ctx: &Rc<Ctx>, block: &BlockStatus) {
    if let Some(scope) = unlock_scope_for_schedule_pause(block) {
        let (ctx2, id) = (ctx.clone(), block.id.clone());
        unlock_then(
            ctx,
            block,
            scope,
            Rc::new(move || {
                if let Some(b) = ctx2.store.block(&id) {
                    open_pause_dialog(&ctx2, &b);
                }
            }),
        );
        return;
    }
    open_pause_dialog(ctx, block);
}

fn open_pause_dialog(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let now = deepwork_core::now();
    let content = vbox(14);
    content.append(
        &gtk::Label::builder()
            .label(format!(
                "Pause the recurring schedule for “{}” until a return date and time. \
                 It will resume automatically without turning the schedule off.",
                block.config.name
            ))
            .wrap(true)
            .xalign(0.0)
            .build(),
    );

    let presets_box = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .build();
    let preset_tomorrow = text_button("Until tomorrow", &["flat"]);
    let preset_3d = text_button("For 3 days", &["flat"]);
    let preset_1w = text_button("For 1 week", &["flat"]);
    presets_box.append(&preset_tomorrow);
    presets_box.append(&preset_3d);
    presets_box.append(&preset_1w);
    content.append(&presets_box);

    let cal = gtk::Calendar::new();
    a11y::set_label(&cal, "Resume schedule date");
    let initial = if block.schedule_paused_until > now {
        glib::DateTime::from_unix_local(block.schedule_paused_until as i64).ok()
    } else {
        preset_local_datetime(1, 9, 0)
    };
    let (init_hour, init_min) = if let Some(ref dt) = initial {
        cal.select_day(dt);
        (dt.hour() as f64, dt.minute() as f64)
    } else {
        (9.0, 0.0)
    };
    content.append(&cal);

    let time_group = adw::PreferencesGroup::new();
    let hour_row = adw::SpinRow::with_range(0.0, 23.0, 1.0);
    hour_row.set_title("Resume hour (24h)");
    hour_row.set_value(init_hour);
    let min_row = adw::SpinRow::with_range(0.0, 59.0, 5.0);
    min_row.set_title("Resume minute");
    min_row.set_value(init_min);
    time_group.add(&hour_row);
    time_group.add(&min_row);
    content.append(&time_group);

    let preview = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "muted-text"])
        .build();
    let error = FormError::new(&cal);
    let rpc_error = FormError::unbound();
    content.append(&preview);
    content.append(error.widget());
    content.append(rpc_error.widget());

    let go = big_button("Pause Schedule", "suggested-action");
    content.append(&go);

    let dialog = dialog_shell("Pause schedule", 420, &content);
    dialog.set_default_widget(Some(&go));

    let ctrl = Rc::new(PauseDialogController {
        ctx: Rc::clone(ctx),
        dialog,
        block_id: block.id.clone(),
        block_name: block.config.name.clone(),
        cal,
        hour_row,
        min_row,
        preview,
        error,
        rpc_error,
        go,
    });
    ctrl.sync_preview();
    ctrl.connect_signals(&[(&preset_tomorrow, 1), (&preset_3d, 3), (&preset_1w, 7)]);

    present_dialog_with_focus(&ctrl.dialog, &ctx.window, Some(&preset_tomorrow));
}

/// Skip the next scheduled occurrence of `block`, enforcing unlock or exit cooldown if needed.
pub fn skip_next_schedule(ctx: &Rc<Ctx>, block: &BlockStatus) {
    if let Some(scope) = unlock_scope_for_schedule_pause(block) {
        let (ctx2, id) = (ctx.clone(), block.id.clone());
        unlock_then(
            ctx,
            block,
            scope,
            Rc::new(move || {
                if let Some(b) = ctx2.store.block(&id) {
                    run_skip_next(&ctx2, &b);
                }
            }),
        );
        return;
    }
    run_skip_next(ctx, block);
}

fn run_skip_next(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let id = block.id.clone();
    let name = block.config.name.clone();
    let id_op = id.clone();
    let op: CooldownOp = Arc::new(move |c| c.skip_next_schedule(&id_op));
    let success_toast = format!("Skipped next scheduled window for “{name}”");
    if block.active && block.config.lock == LockKind::None {
        confirm_cooldown_action(
            ctx,
            CooldownAction {
                block_id: id,
                spec: skip_cooldown_spec(&name, true),
                op,
                success_toast,
            },
        );
        return;
    }
    let ctx_err = Rc::clone(ctx);
    run_with_cooldown_fallback(
        ctx,
        CooldownAction {
            block_id: id,
            spec: skip_cooldown_spec(&name, false),
            op,
            success_toast,
        },
        || {},
        move |msg| ctx_err.toast_error(&msg),
    );
}

/// Resume a paused or skipped schedule immediately.
pub fn resume_schedule(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let id = block.id.clone();
    let name = block.config.name.clone();
    let ctx2 = ctx.clone();
    ctx.act(
        move |c| c.resume_schedule(&id),
        move |ok| {
            if ok.is_some() {
                ctx2.toast(&format!("Resumed “{name}” schedule"));
            }
        },
    );
}

fn unlock_scope_for_cancel_scheduled(block: &BlockStatus) -> Option<UnlockScope> {
    if block.settings_locked || block.commitment_locked {
        Some(UnlockScope::Settings)
    } else {
        None
    }
}

/// Confirm and cancel an upcoming one-off scheduled session, prompting to unlock
/// first when settings or commitment lock is active, or opening the live exit
/// cooldown dialog for active unlocked blocks / `ErrorCode::Cooldown`.
pub fn cancel_scheduled_session(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    start_ts: f64,
    trigger: &impl IsA<gtk::Widget>,
) {
    let trigger_widget = trigger.upcast_ref::<gtk::Widget>();
    if let Some(scope) = unlock_scope_for_cancel_scheduled(block) {
        let (ctx2, id, trigger_weak) = (ctx.clone(), block.id.clone(), trigger_widget.downgrade());
        unlock_then(
            ctx,
            block,
            scope,
            Rc::new(move || {
                if let Some(b) = ctx2.store.block(&id) {
                    let upgraded = trigger_weak.upgrade();
                    run_cancel_scheduled_session(&ctx2, &b, start_ts, upgraded.as_ref());
                }
            }),
        );
        return;
    }
    run_cancel_scheduled_session(ctx, block, start_ts, Some(trigger_widget));
}

fn run_cancel_scheduled_session(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    start_ts: f64,
    trigger: Option<&gtk::Widget>,
) {
    let id = block.id.clone();
    let name = block.config.name.clone();
    let id_op = id.clone();
    let op: CooldownOp = Arc::new(move |c| c.cancel_scheduled_session(&id_op, start_ts));
    let success_toast = format!("Cancelled scheduled session for “{name}”");
    if block.active && block.config.lock == LockKind::None {
        confirm_cooldown_action(
            ctx,
            CooldownAction {
                block_id: id,
                spec: cancel_scheduled_cooldown_spec(&name, start_ts, true),
                op,
                success_toast,
            },
        );
        return;
    }

    let focus_guard = trigger.map(AsyncFocusGuard::capture);
    let heading = format!("Cancel scheduled session for “{name}”?");
    let body = format!(
        "The scheduled session starting at {} will be removed and won't start automatically.",
        format_time(start_ts)
    );
    let d = adw::AlertDialog::new(Some(&heading), Some(&body));
    d.add_response("keep", "Keep Session");
    d.add_response("cancel", "Cancel Session");
    d.set_response_appearance("cancel", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("keep"));
    d.set_close_response("keep");

    let (ctx2, trigger) = (ctx.clone(), trigger.cloned());
    present_alert_dialog_with_focus(&d, &ctx.window, &[], move |resp| {
        if resp != "cancel" {
            if let Some(ref guard) = focus_guard {
                guard.restore();
            }
            return;
        }
        if let Some(ref t) = trigger {
            t.set_sensitive(false);
        }
        let trigger_ok = trigger.clone();
        let trigger_err = trigger.clone();
        let ctx_err = Rc::clone(&ctx2);
        let focus_guard = focus_guard.clone();
        run_with_cooldown_fallback(
            &ctx2,
            CooldownAction {
                block_id: id.clone(),
                spec: cancel_scheduled_cooldown_spec(&name, start_ts, false),
                op: Arc::clone(&op),
                success_toast: success_toast.clone(),
            },
            move || {
                if let Some(ref t) = trigger_ok {
                    t.set_sensitive(true);
                }
            },
            move |msg| {
                if let Some(ref t) = trigger_err {
                    t.set_sensitive(true);
                }
                ctx_err.toast_error(&msg);
                if let Some(ref guard) = focus_guard {
                    guard.restore();
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_pause_until_enforces_future_and_horizon() {
        let now = 1_700_000_000.0;
        assert!(validate_pause_until(0.0, now).is_err());
        assert!(validate_pause_until(f64::NAN, now).is_err());
        assert!(validate_pause_until(now, now).is_err());
        assert!(validate_pause_until(now - 60.0, now).is_err());
        assert!(validate_pause_until(now + 3600.0, now).is_ok());
        assert!(validate_pause_until(now + MAX_SCHEDULE_PAUSE_SECONDS, now).is_ok());
        assert!(validate_pause_until(now + MAX_SCHEDULE_PAUSE_SECONDS + 1.0, now).is_err());
    }

    #[test]
    fn unlock_scope_requires_settings_unlock_during_commitment_horizon() {
        let mut block = BlockStatus::default();
        assert_eq!(unlock_scope_for_schedule_pause(&block), None);

        block.commitment_locked = true;
        assert_eq!(
            unlock_scope_for_schedule_pause(&block),
            Some(UnlockScope::Settings)
        );

        block.commitment_locked = false;
        block.session_locked = true;
        assert_eq!(
            unlock_scope_for_schedule_pause(&block),
            Some(UnlockScope::Session)
        );
    }

    #[test]
    fn unlock_scope_for_cancel_scheduled_checks_settings_and_commitment_locks() {
        let mut block = BlockStatus::default();
        assert_eq!(unlock_scope_for_cancel_scheduled(&block), None);

        block.session_locked = true;
        assert_eq!(unlock_scope_for_cancel_scheduled(&block), None);

        block.settings_locked = true;
        assert_eq!(
            unlock_scope_for_cancel_scheduled(&block),
            Some(UnlockScope::Settings)
        );

        block.settings_locked = false;
        block.commitment_locked = true;
        assert_eq!(
            unlock_scope_for_cancel_scheduled(&block),
            Some(UnlockScope::Settings)
        );
    }

    #[test]
    fn pause_cooldown_spec_uses_schedule_pause_action_without_arm_on_open() {
        let spec = pause_cooldown_spec("Deep Focus");
        assert_eq!(spec.action, ExitCooldownAction::SchedulePause);
        assert_eq!(spec.window_title, "Pause schedule");
        assert_eq!(spec.heading, "Pause “Deep Focus” schedule?");
        assert_eq!(spec.confirm_label, "Pause Schedule");
        assert!(spec.destructive);
        assert!(!spec.arm_on_open);
    }

    #[test]
    fn skip_cooldown_spec_preserves_arm_on_open_and_heading() {
        let armed = skip_cooldown_spec("Deep Focus", true);
        assert_eq!(armed.action, ExitCooldownAction::SchedulePause);
        assert_eq!(armed.window_title, "Skip next window");
        assert_eq!(
            armed.heading,
            "Skip current scheduled window for “Deep Focus”?"
        );
        assert_eq!(armed.confirm_label, "Skip Window");
        assert!(armed.destructive);
        assert!(armed.arm_on_open);

        let refused = skip_cooldown_spec("Deep Focus", false);
        assert_eq!(refused.action, ExitCooldownAction::SchedulePause);
        assert_eq!(refused.window_title, "Skip next window");
        assert_eq!(refused.heading, "Skip scheduled window for “Deep Focus”?");
        assert_eq!(refused.confirm_label, "Skip Window");
        assert!(refused.destructive);
        assert!(!refused.arm_on_open);
    }

    #[test]
    fn cancel_scheduled_cooldown_spec_includes_start_time_and_arm_flag() {
        let start_ts = 1_700_000_000.0;
        let expected_time = format_time(start_ts);

        let armed = cancel_scheduled_cooldown_spec("Deep Focus", start_ts, true);
        assert_eq!(armed.action, ExitCooldownAction::SchedulePause);
        assert_eq!(armed.window_title, "Cancel scheduled session");
        assert_eq!(armed.heading, "Cancel scheduled session for “Deep Focus”?");
        assert!(armed.description.contains(&expected_time));
        assert!(armed.description.contains("“Deep Focus”"));
        assert_eq!(armed.confirm_label, "Cancel Session");
        assert!(armed.destructive);
        assert!(armed.arm_on_open);

        let refused = cancel_scheduled_cooldown_spec("Deep Focus", start_ts, false);
        assert_eq!(refused.action, ExitCooldownAction::SchedulePause);
        assert_eq!(refused.heading, armed.heading);
        assert_eq!(refused.description, armed.description);
        assert!(!refused.arm_on_open);
    }
}

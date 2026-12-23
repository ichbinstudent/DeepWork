//! Dialogs and actions for pausing, skipping, and resuming a block's schedule.

use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::format_time;
use deepwork_core::model::{LockKind, MAX_SCHEDULE_PAUSE_DAYS, MAX_SCHEDULE_PAUSE_SECONDS};
use deepwork_core::protocol::{BlockStatus, ErrorCode, ExitCooldownAction, UnlockScope};
use gtk::glib;

use super::confirm::{CooldownDialogSpec, confirm_action_with_cooldown};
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

    let sync_preview: Rc<dyn Fn()> = {
        let (cal, hour_row, min_row, preview, error, rpc_error, go) = (
            cal.clone(),
            hour_row.clone(),
            min_row.clone(),
            preview.clone(),
            error.clone(),
            rpc_error.clone(),
            go.clone(),
        );
        Rc::new(move || {
            rpc_error.clear();
            let ts = combine_local_date_time(
                &cal.date(),
                hour_row.value() as i32,
                min_row.value() as i32,
            );
            match validate_pause_until(ts, deepwork_core::now()) {
                Ok(()) => {
                    error.clear();
                    preview.set_label(&format!(
                        "Schedule resumes automatically at {}",
                        format_time(ts)
                    ));
                    preview.set_visible(true);
                    go.set_sensitive(true);
                }
                Err(msg) => {
                    preview.set_visible(false);
                    if !error.is_showing(&msg) {
                        error.set(&msg);
                    }
                    go.set_sensitive(false);
                }
            }
        })
    };
    sync_preview();

    let bind_preset = |btn: &gtk::Button, days: i32| {
        let (ctx, cal, hour_row, min_row, preview, sync) = (
            ctx.clone(),
            cal.clone(),
            hour_row.clone(),
            min_row.clone(),
            preview.clone(),
            sync_preview.clone(),
        );
        btn.connect_clicked(move |_| {
            if let Some(dt) = preset_local_datetime(days, 9, 0) {
                cal.select_day(&dt);
                hour_row.set_value(9.0);
                min_row.set_value(0.0);
                sync();
                if preview.is_visible() {
                    ctx.announce(
                        preview.label().as_str(),
                        gtk::AccessibleAnnouncementPriority::Medium,
                    );
                }
            }
        });
    };
    bind_preset(&preset_tomorrow, 1);
    bind_preset(&preset_3d, 3);
    bind_preset(&preset_1w, 7);

    {
        let s = sync_preview.clone();
        cal.connect_day_selected(move |_| s());
    }
    {
        let s = sync_preview.clone();
        cal.connect_prev_month(move |_| s());
    }
    {
        let s = sync_preview.clone();
        cal.connect_next_month(move |_| s());
    }
    {
        let s = sync_preview.clone();
        cal.connect_prev_year(move |_| s());
    }
    {
        let s = sync_preview.clone();
        cal.connect_next_year(move |_| s());
    }
    {
        let s = sync_preview.clone();
        hour_row.connect_value_notify(move |_| s());
    }
    {
        let s = sync_preview.clone();
        min_row.connect_value_notify(move |_| s());
    }

    let (ctx2, d2, id, name, cal2, hour2, min2, sync2, rpc_error) = (
        ctx.clone(),
        dialog.clone(),
        block.id.clone(),
        block.config.name.clone(),
        cal.clone(),
        hour_row.clone(),
        min_row.clone(),
        sync_preview.clone(),
        rpc_error,
    );
    go.connect_clicked(move |btn| {
        rpc_error.clear();
        let ts = combine_local_date_time(&cal2.date(), hour2.value() as i32, min2.value() as i32);
        if validate_pause_until(ts, deepwork_core::now()).is_err() {
            sync2();
            return;
        }
        let focus_guard = AsyncFocusGuard::capture(btn);
        btn.set_sensitive(false);
        let (ctx3, btn, d2, id_rpc, id_cd, name_cd, rpc_error2) = (
            ctx2.clone(),
            btn.clone(),
            d2.clone(),
            id.clone(),
            id.clone(),
            name.clone(),
            rpc_error.clone(),
        );
        ctx2.store.run_and_refresh(
            move |c| c.pause_schedule(&id_rpc, ts),
            move |res| match res {
                Ok(()) => {
                    d2.close();
                    ctx3.toast(&format!(
                        "Paused “{name_cd}” schedule until {}",
                        format_time(ts)
                    ));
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
                            action: ExitCooldownAction::SchedulePause,
                            window_title: "Pause schedule".into(),
                            heading: format!("Pause “{name_cd}” schedule?"),
                            description:
                                "Pausing the schedule of an active block requires a short \
                                          cooldown. You can cancel at any time to keep it running."
                                    .into(),
                            confirm_label: "Pause Schedule".into(),
                            ready_detail: "You can now pause the schedule, or keep it running."
                                .into(),
                            destructive: true,
                            arm_on_open: false,
                        },
                        Arc::new(move |c| c.pause_schedule(&id_op, ts)),
                        move || {
                            ctx_done.toast(&format!(
                                "Paused “{name_done}” schedule until {}",
                                format_time(ts)
                            ))
                        },
                    );
                }
                Err(e) => {
                    rpc_error2.set(&log_and_format_client_error(&e));
                    btn.set_sensitive(true);
                    focus_guard.restore();
                }
            },
        );
    });

    present_dialog_with_focus(&dialog, &ctx.window, Some(&preset_tomorrow));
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
    if block.active && block.config.lock == LockKind::None {
        let id_op = id.clone();
        let ctx_done = ctx.clone();
        let name_done = name.clone();
        confirm_action_with_cooldown(
            ctx,
            id,
            CooldownDialogSpec {
                action: ExitCooldownAction::SchedulePause,
                window_title: "Skip next window".into(),
                heading: format!("Skip current scheduled window for “{name}”?"),
                description: "Skipping an active scheduled window requires a short cooldown. \
                              You can cancel at any time to keep it running."
                    .into(),
                confirm_label: "Skip Window".into(),
                ready_detail: "You can now skip this window, or keep it running.".into(),
                destructive: true,
                arm_on_open: true,
            },
            Arc::new(move |c| c.skip_next_schedule(&id_op)),
            move || ctx_done.toast(&format!("Skipped next scheduled window for “{name_done}”")),
        );
        return;
    }
    let (ctx2, id_rpc, name_done) = (ctx.clone(), id.clone(), name.clone());
    ctx.store.run_and_refresh(
        move |c| c.skip_next_schedule(&id_rpc),
        move |res| match res {
            Ok(()) => {
                ctx2.toast(&format!("Skipped next scheduled window for “{name_done}”"));
            }
            Err(ClientError::Refused {
                code: Some(ErrorCode::Cooldown),
                ..
            }) => {
                let id_op = id.clone();
                let ctx_done = ctx2.clone();
                let name_cd = name_done.clone();
                confirm_action_with_cooldown(
                    &ctx2,
                    id.clone(),
                    CooldownDialogSpec {
                        action: ExitCooldownAction::SchedulePause,
                        window_title: "Skip next window".into(),
                        heading: format!("Skip scheduled window for “{name_done}”?"),
                        description: "Skipping an active scheduled window requires a short \
                                      cooldown. You can cancel at any time to keep it running."
                            .into(),
                        confirm_label: "Skip Window".into(),
                        ready_detail: "You can now skip this window, or keep it running.".into(),
                        destructive: true,
                        arm_on_open: false,
                    },
                    Arc::new(move |c| c.skip_next_schedule(&id_op)),
                    move || {
                        ctx_done.toast(&format!("Skipped next scheduled window for “{name_cd}”"))
                    },
                );
            }
            Err(e) => {
                ctx2.toast_error(&log_and_format_client_error(&e));
            }
        },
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

fn open_cancel_scheduled_cooldown(
    ctx: &Rc<Ctx>,
    id: String,
    name: String,
    start_ts: f64,
    arm_on_open: bool,
) {
    let id_op = id.clone();
    let ctx_done = ctx.clone();
    let name_done = name.clone();
    confirm_action_with_cooldown(
        ctx,
        id,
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
        },
        Arc::new(move |c| c.cancel_scheduled_session(&id_op, start_ts)),
        move || ctx_done.toast(&format!("Cancelled scheduled session for “{name_done}”")),
    );
}

/// Confirm and cancel an upcoming one-off scheduled session, opening the live
/// exit cooldown dialog for active unlocked blocks or `ErrorCode::Cooldown`.
pub fn cancel_scheduled_session(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    start_ts: f64,
    trigger: &gtk::Button,
) {
    let id = block.id.clone();
    let name = block.config.name.clone();
    if block.active && block.config.lock == LockKind::None {
        open_cancel_scheduled_cooldown(ctx, id, name, start_ts, true);
        return;
    }

    let focus_guard = AsyncFocusGuard::capture(trigger);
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

    let (ctx2, trigger) = (ctx.clone(), trigger.clone());
    present_alert_dialog_with_focus(&d, &ctx.window, &[], move |resp| {
        if resp != "cancel" {
            focus_guard.restore();
            return;
        }
        trigger.set_sensitive(false);
        let (ctx3, trigger2, id_rpc, id_cd, name_done, focus_guard) = (
            ctx2.clone(),
            trigger.clone(),
            id.clone(),
            id.clone(),
            name.clone(),
            focus_guard.clone(),
        );
        ctx2.store.run_and_refresh(
            move |c| c.cancel_scheduled_session(&id_rpc, start_ts),
            move |res| {
                trigger2.set_sensitive(true);
                match res {
                    Ok(()) => {
                        ctx3.toast(&format!("Cancelled scheduled session for “{name_done}”"));
                    }
                    Err(ClientError::Refused {
                        code: Some(ErrorCode::Cooldown),
                        ..
                    }) => {
                        open_cancel_scheduled_cooldown(&ctx3, id_cd, name_done, start_ts, false);
                    }
                    Err(e) => {
                        ctx3.toast_error(&log_and_format_client_error(&e));
                        focus_guard.restore();
                    }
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
}

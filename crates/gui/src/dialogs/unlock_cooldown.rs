use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::protocol::{BlockStatus, UnlockScope};
use deepwork_core::{format_clock, format_time};

use super::timers::attach_periodic_timer;
use super::unlock::after_unlock;
use super::{big_button, dialog_shell, vbox};
use crate::util::{
    AsyncFocusGuard, FormError, log_and_format_client_error, present_dialog_with_focus,
};
use crate::window::Ctx;

pub(super) fn unlock_cooldown(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    scope: UnlockScope,
    then: Rc<dyn Fn()>,
) {
    let content = vbox(14);
    let status_label = gtk::Label::builder().wrap(true).xalign(0.0).build();
    let timer_label = gtk::Label::builder()
        .css_classes(["duration-big", "numeric"])
        .halign(gtk::Align::Center)
        .build();
    let detail_label = gtk::Label::builder()
        .css_classes(["muted-text"])
        .wrap(true)
        .halign(gtk::Align::Center)
        .build();
    let primary_btn = big_button("Start Cooldown", "destructive-action");
    let cancel_btn = big_button("Cancel Cooldown", "flat");
    let error = FormError::new(&primary_btn);

    content.append(&status_label);
    content.append(&timer_label);
    content.append(&detail_label);
    content.append(error.widget());
    content.append(&primary_btn);
    content.append(&cancel_btn);

    let dialog = dialog_shell(scope.cooldown_dialog_title(), 460, &content);
    let in_flight = Rc::new(Cell::new(false));
    let id = block.id.clone();
    let fallback_block = block.clone();

    let refresh: Rc<dyn Fn()> = {
        let (
            ctx,
            dialog,
            id,
            fallback_block,
            status_label,
            timer_label,
            detail_label,
            primary_btn,
            cancel_btn,
            in_flight,
        ) = (
            ctx.clone(),
            dialog.clone(),
            id.clone(),
            fallback_block.clone(),
            status_label.clone(),
            timer_label.clone(),
            detail_label.clone(),
            primary_btn.clone(),
            cancel_btn.clone(),
            in_flight.clone(),
        );
        Rc::new(move || {
            let b = ctx
                .store
                .block(&id)
                .unwrap_or_else(|| fallback_block.clone());
            let still_locked = match scope {
                UnlockScope::Session => b.session_locked,
                UnlockScope::Settings => b.settings_locked,
            };
            if !still_locked {
                dialog.close();
                return;
            }
            let now = deepwork_core::now();
            let name = &b.config.name;
            let busy = in_flight.get();
            if b.cooldown_claim_until > now {
                let claim_until = b.cooldown_claim_until;
                let cancel_note = if b.active {
                    "or cancel to stay focused."
                } else {
                    "or cancel to keep settings locked."
                };
                status_label.set_label(&format!(
                    "The cooldown for “{name}” has finished. Confirm now to unlock {} for {}, {cancel_note}",
                    scope.target_phrase(),
                    scope.grace_label(),
                ));
                timer_label.set_label(&format_clock(claim_until - now));
                timer_label.set_visible(true);
                detail_label.set_label(&format!(
                    "Claim window ends at {}",
                    format_time(claim_until)
                ));
                detail_label.set_visible(true);
                primary_btn.set_label(scope.confirm_action_label());
                primary_btn.set_visible(true);
                primary_btn.set_sensitive(!busy);
                cancel_btn.set_visible(true);
                cancel_btn.set_sensitive(!busy);
            } else if b.cooldown_unlock_at > now {
                let unlock_at = b.cooldown_unlock_at;
                let wait_note = if b.active {
                    format!("Blocking stays active while the cooldown counts down for “{name}”.")
                } else {
                    format!("Settings stay locked while the cooldown counts down for “{name}”.")
                };
                status_label.set_label(&format!(
                    "{wait_note} When it finishes, you will have 5 minutes to confirm unlocking {} for {}.",
                    scope.target_phrase(),
                    scope.grace_label(),
                ));
                timer_label.set_label(&format_clock(unlock_at - now));
                timer_label.set_visible(true);
                detail_label.set_label(&format!("Ready to unlock at {}", format_time(unlock_at)));
                detail_label.set_visible(true);
                primary_btn.set_visible(false);
                cancel_btn.set_visible(true);
                cancel_btn.set_sensitive(!busy);
            } else {
                let wait_note = if b.active {
                    "Full blocking stays active until the timer finishes"
                } else {
                    "Settings stay locked until the timer finishes"
                };
                status_label.set_label(&format!(
                    "To unlock {} for “{name}” for {}, start a {}-minute cooldown. {wait_note}, then you must confirm within 5 minutes.",
                    scope.target_phrase(),
                    scope.grace_label(),
                    b.config.cooldown_minutes
                ));
                timer_label.set_visible(false);
                detail_label.set_label(&format!(
                    "Would be ready at {}",
                    format_time(now + b.config.cooldown_minutes as f64 * 60.0)
                ));
                detail_label.set_visible(true);
                primary_btn.set_label("Start Cooldown");
                primary_btn.set_visible(true);
                primary_btn.set_sensitive(!busy);
                cancel_btn.set_visible(false);
            }
        })
    };

    refresh();

    {
        let refresh = refresh.clone();
        attach_periodic_timer(&dialog, Duration::from_secs(1), move || refresh());
    }

    {
        let (ctx, dialog, id, name, in_flight, refresh, then, cancel_btn, error) = (
            ctx.clone(),
            dialog.clone(),
            block.id.clone(),
            block.config.name.clone(),
            in_flight.clone(),
            refresh.clone(),
            then.clone(),
            cancel_btn.clone(),
            error.clone(),
        );
        primary_btn.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            error.clear();
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            refresh();
            let now = deepwork_core::now();
            let in_claim = ctx
                .store
                .block(&id)
                .is_some_and(|b| b.cooldown_claim_until > now);
            if in_claim {
                let (ctx2, dialog, id_rpc, name, in_flight, refresh, then, cancel_btn, error) = (
                    ctx.clone(),
                    dialog.clone(),
                    id.clone(),
                    name.clone(),
                    in_flight.clone(),
                    refresh.clone(),
                    then.clone(),
                    cancel_btn.clone(),
                    error.clone(),
                );
                ctx.store.run_and_refresh(
                    move |c| c.unlock(&id_rpc, "", scope),
                    move |res| {
                        in_flight.set(false);
                        match res {
                            Ok(_) => {
                                error.clear();
                                dialog.close();
                                then();
                                after_unlock(&ctx2, scope, &name);
                            }
                            Err(e) => {
                                let err_msg = log_and_format_client_error(&e);
                                refresh();
                                error.set(&err_msg);
                                if !focus_guard.restore() {
                                    focus_guard.restore_to(&cancel_btn);
                                }
                            }
                        }
                    },
                );
            } else {
                let (id_rpc, in_flight, refresh, cancel_btn) = (
                    id.clone(),
                    in_flight.clone(),
                    refresh.clone(),
                    cancel_btn.clone(),
                );
                ctx.act(
                    move |c| c.request_cooldown_unlock(&id_rpc),
                    move |_| {
                        in_flight.set(false);
                        refresh();
                        if !focus_guard.restore() {
                            focus_guard.restore_to(&cancel_btn);
                        }
                    },
                );
            }
        });
    }

    {
        let (ctx, dialog, id, in_flight, refresh, error) = (
            ctx.clone(),
            dialog.clone(),
            block.id.clone(),
            in_flight.clone(),
            refresh.clone(),
            error.clone(),
        );
        cancel_btn.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            error.clear();
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            refresh();
            let (ctx2, dialog, id_rpc, in_flight, refresh) = (
                ctx.clone(),
                dialog.clone(),
                id.clone(),
                in_flight.clone(),
                refresh.clone(),
            );
            ctx.act(
                move |c| c.cancel_cooldown_unlock(&id_rpc),
                move |res| {
                    in_flight.set(false);
                    if res.is_some() {
                        ctx2.toast("Cooldown canceled");
                        dialog.close();
                    } else {
                        refresh();
                        focus_guard.restore();
                    }
                },
            );
        });
    }

    let initial = if primary_btn.is_visible() {
        &primary_btn
    } else {
        &cancel_btn
    };
    present_dialog_with_focus(&dialog, &ctx.window, Some(initial));
}

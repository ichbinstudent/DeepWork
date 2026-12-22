use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::protocol::{BlockStatus, UnlockScope};
use deepwork_core::{format_clock, format_time};

use super::exit_cooldown::format_grace_remaining;
use super::timed::{MIN_EXPIRY_WARNING_SECONDS, set_timed_control_visible, timed_status_region};
use super::timers::attach_periodic_timer;
use super::unlock::after_unlock;
use super::{big_button, dialog_shell, vbox};
use crate::util::{
    AsyncFocusGuard, FormError, log_and_format_client_error, present_dialog_with_focus,
};
use crate::window::Ctx;

pub(crate) const UNLOCK_COOLDOWN_ANNOUNCE_KEY: &str = "unlock_cooldown";
pub(crate) const UNLOCK_COOLDOWN_WARNING_SECONDS: f64 = 60.0;
const _: () = assert!(UNLOCK_COOLDOWN_WARNING_SECONDS >= MIN_EXPIRY_WARNING_SECONDS);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnlockCooldownPhase {
    Idle,
    Counting,
    ClaimReady,
    ClaimWarning,
    Expired,
}

impl UnlockCooldownPhase {
    pub(crate) fn state_key(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Counting => "counting",
            Self::ClaimReady => "claim_ready",
            Self::ClaimWarning => "claim_warning",
            Self::Expired => "expired",
        }
    }
}

pub(crate) struct UnlockCooldownView {
    pub(crate) phase: UnlockCooldownPhase,
    pub(crate) status: String,
    pub(crate) timer: Option<String>,
    pub(crate) detail: String,
    pub(crate) primary_label: Option<&'static str>,
    pub(crate) show_extend: bool,
    pub(crate) show_cancel: bool,
    pub(crate) announcement: Option<String>,
    pub(crate) priority: gtk::AccessibleAnnouncementPriority,
}

pub(crate) fn unlock_cooldown_status_box() -> gtk::Box {
    timed_status_region(8, "Cooldown unlock status")
}

pub(crate) fn describe_unlock_cooldown(
    block: &BlockStatus,
    scope: UnlockScope,
    now: f64,
    saw_claim_window: bool,
) -> UnlockCooldownView {
    let name = &block.config.name;
    if block.cooldown_claim_until > now {
        let claim_until = block.cooldown_claim_until;
        let claim_left = claim_until - now;
        let remaining = format_grace_remaining(claim_left.ceil().max(1.0) as u64);
        let cancel_note = if block.active {
            "or cancel to stay focused."
        } else {
            "or cancel to keep settings locked."
        };
        let status = format!(
            "The cooldown for “{name}” has finished. Confirm now to unlock {} for {}, {cancel_note}",
            scope.target_phrase(),
            scope.grace_label(),
        );
        let detail = format!("Claim window ends at {}", format_time(claim_until));
        let confirm_label = scope.confirm_action_label();
        if claim_left <= UNLOCK_COOLDOWN_WARNING_SECONDS {
            UnlockCooldownView {
                phase: UnlockCooldownPhase::ClaimWarning,
                status,
                timer: Some(format_clock(claim_left)),
                detail,
                primary_label: Some(confirm_label),
                show_extend: true,
                show_cancel: true,
                announcement: Some(format!(
                    "Unlock claim window for “{name}” expires in {remaining}. Select {confirm_label} or Extend 5 min."
                )),
                priority: gtk::AccessibleAnnouncementPriority::High,
            }
        } else {
            UnlockCooldownView {
                phase: UnlockCooldownPhase::ClaimReady,
                status,
                timer: Some(format_clock(claim_left)),
                detail,
                primary_label: Some(confirm_label),
                show_extend: true,
                show_cancel: true,
                announcement: Some(format!(
                    "Cooldown finished for “{name}”. You have {remaining} to confirm unlocking {} or extend by 5 minutes.",
                    scope.target_phrase(),
                )),
                priority: gtk::AccessibleAnnouncementPriority::Medium,
            }
        }
    } else if block.cooldown_unlock_at > now {
        let unlock_at = block.cooldown_unlock_at;
        let wait_note = if block.active {
            format!("Blocking stays active while the cooldown counts down for “{name}”.")
        } else {
            format!("Settings stay locked while the cooldown counts down for “{name}”.")
        };
        let ready_at = format_time(unlock_at);
        UnlockCooldownView {
            phase: UnlockCooldownPhase::Counting,
            status: format!(
                "{wait_note} When it finishes, you will have 5 minutes to confirm unlocking {} for {}.",
                scope.target_phrase(),
                scope.grace_label(),
            ),
            timer: Some(format_clock(unlock_at - now)),
            detail: format!("Ready to unlock at {ready_at}"),
            primary_label: None,
            show_extend: false,
            show_cancel: true,
            announcement: Some(format!(
                "Cooldown started for “{name}”. Ready to unlock at {ready_at}."
            )),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        }
    } else if saw_claim_window {
        UnlockCooldownView {
            phase: UnlockCooldownPhase::Expired,
            status: format!(
                "The 5-minute claim window for “{name}” expired. Start a new {}-minute cooldown to unlock {} for {}.",
                block.config.cooldown_minutes,
                scope.target_phrase(),
                scope.grace_label(),
            ),
            timer: None,
            detail: format!(
                "Would be ready at {}",
                format_time(now + block.config.cooldown_minutes as f64 * 60.0)
            ),
            primary_label: Some("Start Cooldown"),
            show_extend: false,
            show_cancel: false,
            announcement: Some(format!(
                "Unlock claim window expired for “{name}”. Start a new cooldown to unlock."
            )),
            priority: gtk::AccessibleAnnouncementPriority::High,
        }
    } else {
        let wait_note = if block.active {
            "Full blocking stays active until the timer finishes"
        } else {
            "Settings stay locked until the timer finishes"
        };
        UnlockCooldownView {
            phase: UnlockCooldownPhase::Idle,
            status: format!(
                "To unlock {} for “{name}” for {}, start a {}-minute cooldown. {wait_note}, then you must confirm within 5 minutes.",
                scope.target_phrase(),
                scope.grace_label(),
                block.config.cooldown_minutes
            ),
            timer: None,
            detail: format!(
                "Would be ready at {}",
                format_time(now + block.config.cooldown_minutes as f64 * 60.0)
            ),
            primary_label: Some("Start Cooldown"),
            show_extend: false,
            show_cancel: false,
            announcement: None,
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        }
    }
}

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
    let status_box = unlock_cooldown_status_box();
    status_box.append(&status_label);
    status_box.append(&timer_label);
    status_box.append(&detail_label);

    let primary_btn = big_button("Start Cooldown", "destructive-action");
    let extend_btn = big_button("Extend 5 min", "flat");
    extend_btn.set_visible(false);
    let cancel_btn = big_button("Cancel Cooldown", "flat");
    let error = FormError::new(&primary_btn);

    content.append(&status_box);
    content.append(error.widget());
    content.append(&primary_btn);
    content.append(&extend_btn);
    content.append(&cancel_btn);

    let dialog = dialog_shell(scope.cooldown_dialog_title(), 460, &content);
    let in_flight = Rc::new(Cell::new(false));
    let saw_claim_window = Rc::new(Cell::new(false));
    let id = block.id.clone();
    let fallback_block = block.clone();

    ctx.record_announcement_state(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        UnlockCooldownPhase::Idle.state_key(),
    );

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
            extend_btn,
            cancel_btn,
            in_flight,
            saw_claim_window,
        ) = (
            ctx.clone(),
            dialog.clone(),
            id.clone(),
            fallback_block.clone(),
            status_label.clone(),
            timer_label.clone(),
            detail_label.clone(),
            primary_btn.clone(),
            extend_btn.clone(),
            cancel_btn.clone(),
            in_flight.clone(),
            saw_claim_window.clone(),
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
            if b.cooldown_claim_until > now {
                saw_claim_window.set(true);
            } else if b.cooldown_unlock_at > now {
                saw_claim_window.set(false);
            }
            let view = describe_unlock_cooldown(&b, scope, now, saw_claim_window.get());
            let busy = in_flight.get();

            status_label.set_label(&view.status);
            if let Some(timer) = &view.timer {
                timer_label.set_label(timer);
                timer_label.set_visible(true);
            } else {
                timer_label.set_visible(false);
            }
            detail_label.set_label(&view.detail);
            detail_label.set_visible(true);

            // Show and enable incoming controls first so focus fallbacks are ready.
            if let Some(label) = view.primary_label {
                primary_btn.set_label(label);
                primary_btn.set_visible(true);
                primary_btn.set_sensitive(!busy);
            }
            if view.show_extend {
                extend_btn.set_visible(true);
                extend_btn.set_sensitive(!busy);
            }
            if view.show_cancel {
                cancel_btn.set_visible(true);
                cancel_btn.set_sensitive(!busy);
            }

            if view.primary_label.is_none() {
                set_timed_control_visible(
                    &primary_btn,
                    false,
                    &[cancel_btn.upcast_ref(), extend_btn.upcast_ref()],
                );
            }
            if !view.show_extend {
                set_timed_control_visible(
                    &extend_btn,
                    false,
                    &[primary_btn.upcast_ref(), cancel_btn.upcast_ref()],
                );
            }
            if !view.show_cancel {
                set_timed_control_visible(
                    &cancel_btn,
                    false,
                    &[primary_btn.upcast_ref(), extend_btn.upcast_ref()],
                );
            }

            ctx.announce_change(
                UNLOCK_COOLDOWN_ANNOUNCE_KEY,
                view.phase.state_key(),
                view.announcement.as_deref(),
                view.priority,
            );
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
        let (ctx, id, in_flight, refresh, primary_btn, cancel_btn, error) = (
            ctx.clone(),
            block.id.clone(),
            in_flight.clone(),
            refresh.clone(),
            primary_btn.clone(),
            cancel_btn.clone(),
            error.clone(),
        );
        extend_btn.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            error.clear();
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            refresh();
            let (ctx2, id_rpc, in_flight, refresh, primary_btn, cancel_btn, error) = (
                ctx.clone(),
                id.clone(),
                in_flight.clone(),
                refresh.clone(),
                primary_btn.clone(),
                cancel_btn.clone(),
                error.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| c.extend_cooldown_unlock(&id_rpc),
                move |res| {
                    in_flight.set(false);
                    match res {
                        Ok(()) => {
                            error.clear();
                            ctx2.record_announcement_state(
                                UNLOCK_COOLDOWN_ANNOUNCE_KEY,
                                UnlockCooldownPhase::ClaimReady.state_key(),
                            );
                            ctx2.announce(
                                "Unlock claim window extended by 5 minutes",
                                gtk::AccessibleAnnouncementPriority::Medium,
                            );
                            refresh();
                        }
                        Err(e) => {
                            let err_msg = log_and_format_client_error(&e);
                            refresh();
                            error.set(&err_msg);
                        }
                    }
                    if !focus_guard.restore() && !focus_guard.restore_to(&primary_btn) {
                        focus_guard.restore_to(&cancel_btn);
                    }
                },
            );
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

    {
        let ctx = ctx.clone();
        dialog.connect_closed(move |_| {
            ctx.clear_announcement_state(UNLOCK_COOLDOWN_ANNOUNCE_KEY);
        });
    }

    let initial = if primary_btn.is_visible() {
        &primary_btn
    } else {
        &cancel_btn
    };
    present_dialog_with_focus(&dialog, &ctx.window, Some(initial));
}

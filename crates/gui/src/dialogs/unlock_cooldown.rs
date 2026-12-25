use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::protocol::{BlockStatus, CooldownPhase, UnlockScope};
use deepwork_core::{format_clock, format_time};

use super::exit_cooldown::format_grace_remaining;
use super::timed::{MIN_EXPIRY_WARNING_SECONDS, timed_status_region};
use super::timers::attach_periodic_timer;
use super::unlock::UnlockSubmit;
use super::{big_button, dialog_shell, vbox};
use crate::util::{
    AsyncFocusGuard, FormError, log_and_format_client_error, present_dialog_with_focus,
    set_visible_with_fallback,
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
    match block.cooldown_phase(now) {
        CooldownPhase::Claimable { claim_until } => {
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
            let show_extend = block.cooldown_can_extend;
            if claim_left <= UNLOCK_COOLDOWN_WARNING_SECONDS {
                let announcement = if show_extend {
                    format!(
                        "Unlock claim window for “{name}” expires in {remaining}. Select {confirm_label} or Extend 5 min."
                    )
                } else {
                    format!(
                        "Unlock claim window for “{name}” expires in {remaining}. Select {confirm_label}."
                    )
                };
                UnlockCooldownView {
                    phase: UnlockCooldownPhase::ClaimWarning,
                    status,
                    timer: Some(format_clock(claim_left)),
                    detail,
                    primary_label: Some(confirm_label),
                    show_extend,
                    show_cancel: true,
                    announcement: Some(announcement),
                    priority: gtk::AccessibleAnnouncementPriority::High,
                }
            } else {
                let announcement = if show_extend {
                    format!(
                        "Cooldown finished for “{name}”. You have {remaining} to confirm unlocking {} or extend by 5 minutes.",
                        scope.target_phrase(),
                    )
                } else {
                    format!(
                        "Cooldown finished for “{name}”. You have {remaining} to confirm unlocking {}.",
                        scope.target_phrase(),
                    )
                };
                UnlockCooldownView {
                    phase: UnlockCooldownPhase::ClaimReady,
                    status,
                    timer: Some(format_clock(claim_left)),
                    detail,
                    primary_label: Some(confirm_label),
                    show_extend,
                    show_cancel: true,
                    announcement: Some(announcement),
                    priority: gtk::AccessibleAnnouncementPriority::Medium,
                }
            }
        }
        CooldownPhase::Pending { unlock_at } => {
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
        }
        CooldownPhase::Idle if saw_claim_window => UnlockCooldownView {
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
        },
        CooldownPhase::Idle => {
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
}

struct CooldownDialogController {
    ctx: Rc<Ctx>,
    dialog: adw::Dialog,
    status_label: gtk::Label,
    timer_label: gtk::Label,
    detail_label: gtk::Label,
    primary_btn: gtk::Button,
    extend_btn: gtk::Button,
    cancel_btn: gtk::Button,
    error: FormError,
    id: String,
    name: String,
    scope: UnlockScope,
    fallback_block: BlockStatus,
    then: Rc<dyn Fn()>,
    in_flight: Rc<Cell<bool>>,
    saw_claim_window: Cell<bool>,
}

impl CooldownDialogController {
    fn refresh(&self) {
        let b = self
            .ctx
            .store
            .block(&self.id)
            .unwrap_or_else(|| self.fallback_block.clone());
        let still_locked = match self.scope {
            UnlockScope::Session => b.session_locked,
            UnlockScope::Settings => b.settings_locked,
        };
        if !still_locked {
            self.dialog.close();
            return;
        }
        let now = deepwork_core::now();
        match b.cooldown_phase(now) {
            CooldownPhase::Claimable { .. } => self.saw_claim_window.set(true),
            CooldownPhase::Pending { .. } => self.saw_claim_window.set(false),
            CooldownPhase::Idle => {}
        }
        let view = describe_unlock_cooldown(&b, self.scope, now, self.saw_claim_window.get());
        self.apply_view(&view);
    }

    fn apply_view(&self, view: &UnlockCooldownView) {
        let busy = self.in_flight.get();

        self.status_label.set_label(&view.status);
        if let Some(timer) = &view.timer {
            self.timer_label.set_label(timer);
            self.timer_label.set_visible(true);
        } else {
            self.timer_label.set_visible(false);
        }
        self.detail_label.set_label(&view.detail);
        self.detail_label.set_visible(true);

        // Show and enable incoming controls first so focus fallbacks are ready.
        if let Some(label) = view.primary_label {
            self.primary_btn.set_label(label);
            self.primary_btn.set_visible(true);
            self.primary_btn.set_sensitive(!busy);
        }
        if view.show_extend {
            self.extend_btn.set_visible(true);
            self.extend_btn.set_sensitive(!busy);
        }
        if view.show_cancel {
            self.cancel_btn.set_visible(true);
            self.cancel_btn.set_sensitive(!busy);
        }

        if view.primary_label.is_none() {
            set_visible_with_fallback(
                &self.primary_btn,
                false,
                &[self.cancel_btn.upcast_ref(), self.extend_btn.upcast_ref()],
            );
        }
        if !view.show_extend {
            set_visible_with_fallback(
                &self.extend_btn,
                false,
                &[self.primary_btn.upcast_ref(), self.cancel_btn.upcast_ref()],
            );
        }
        if !view.show_cancel {
            set_visible_with_fallback(
                &self.cancel_btn,
                false,
                &[self.primary_btn.upcast_ref(), self.extend_btn.upcast_ref()],
            );
        }

        self.ctx.announce_change(
            UNLOCK_COOLDOWN_ANNOUNCE_KEY,
            view.phase.state_key(),
            view.announcement.as_deref(),
            view.priority,
        );
    }

    fn start_rpc(&self, btn: &gtk::Button) -> Option<AsyncFocusGuard> {
        if self.in_flight.get() {
            return None;
        }
        self.error.clear();
        let focus_guard = AsyncFocusGuard::capture(btn);
        self.in_flight.set(true);
        self.refresh();
        Some(focus_guard)
    }

    fn unlock_submit(&self) -> UnlockSubmit {
        UnlockSubmit {
            ctx: self.ctx.clone(),
            dialog: self.dialog.clone(),
            input: None,
            error: self.error.clone(),
            go: self.primary_btn.clone(),
            id: self.id.clone(),
            name: self.name.clone(),
            scope: self.scope,
            in_flight: self.in_flight.clone(),
            then: self.then.clone(),
        }
    }

    fn on_primary_clicked(self: &Rc<Self>, btn: &gtk::Button) {
        let Some(focus_guard) = self.start_rpc(btn) else {
            return;
        };
        let now = deepwork_core::now();
        let block = self
            .ctx
            .store
            .block(&self.id)
            .unwrap_or_else(|| self.fallback_block.clone());
        let in_claim = matches!(block.cooldown_phase(now), CooldownPhase::Claimable { .. });
        let weak = Rc::downgrade(self);
        if in_claim {
            self.unlock_submit()
                .run_prepared(String::new(), focus_guard, move |_, focus_guard| {
                    if let Some(ctrl) = weak.upgrade() {
                        ctrl.in_flight.set(false);
                        ctrl.refresh();
                        if !focus_guard.restore() {
                            focus_guard.restore_to(&ctrl.cancel_btn);
                        }
                    }
                });
        } else {
            let id_rpc = self.id.clone();
            self.ctx.store.run_and_refresh(
                move |c| c.request_cooldown_unlock(&id_rpc),
                move |res| {
                    let Some(ctrl) = weak.upgrade() else {
                        return;
                    };
                    ctrl.in_flight.set(false);
                    match res {
                        Ok(_) => {
                            ctrl.error.clear();
                            ctrl.refresh();
                        }
                        Err(e) => {
                            let err_msg = log_and_format_client_error(&e);
                            ctrl.refresh();
                            if ctrl.primary_btn.is_visible() {
                                ctrl.error.set_for(&ctrl.primary_btn, &err_msg);
                            } else {
                                ctrl.error.set_for(&ctrl.cancel_btn, &err_msg);
                            }
                        }
                    }
                    if !focus_guard.restore() {
                        focus_guard.restore_to(&ctrl.cancel_btn);
                    }
                },
            );
        }
    }

    fn on_extend_clicked(self: &Rc<Self>, btn: &gtk::Button) {
        let Some(focus_guard) = self.start_rpc(btn) else {
            return;
        };
        let id_rpc = self.id.clone();
        let weak = Rc::downgrade(self);
        self.ctx.store.run_and_refresh(
            move |c| c.extend_cooldown_unlock(&id_rpc),
            move |res| {
                let Some(ctrl) = weak.upgrade() else {
                    return;
                };
                ctrl.in_flight.set(false);
                match res {
                    Ok(()) => {
                        ctrl.error.clear();
                        ctrl.ctx.record_announcement_state(
                            UNLOCK_COOLDOWN_ANNOUNCE_KEY,
                            UnlockCooldownPhase::ClaimReady.state_key(),
                        );
                        ctrl.ctx.announce(
                            "Unlock claim window extended by 5 minutes",
                            gtk::AccessibleAnnouncementPriority::Medium,
                        );
                        ctrl.refresh();
                    }
                    Err(e) => {
                        let err_msg = log_and_format_client_error(&e);
                        ctrl.refresh();
                        if ctrl.extend_btn.is_visible() {
                            ctrl.error.set_for(&ctrl.extend_btn, &err_msg);
                        } else if ctrl.primary_btn.is_visible() {
                            ctrl.error.set_for(&ctrl.primary_btn, &err_msg);
                        } else {
                            ctrl.error.set_for(&ctrl.cancel_btn, &err_msg);
                        }
                    }
                }
                if !focus_guard.restore() && !focus_guard.restore_to(&ctrl.primary_btn) {
                    focus_guard.restore_to(&ctrl.cancel_btn);
                }
            },
        );
    }

    fn on_cancel_clicked(self: &Rc<Self>, btn: &gtk::Button) {
        let Some(focus_guard) = self.start_rpc(btn) else {
            return;
        };
        let id_rpc = self.id.clone();
        let weak = Rc::downgrade(self);
        self.ctx.store.run_and_refresh(
            move |c| c.cancel_cooldown_unlock(&id_rpc),
            move |res| {
                let Some(ctrl) = weak.upgrade() else {
                    return;
                };
                ctrl.in_flight.set(false);
                match res {
                    Ok(()) => {
                        ctrl.error.clear();
                        ctrl.ctx.toast("Cooldown canceled");
                        ctrl.dialog.close();
                    }
                    Err(e) => {
                        let err_msg = log_and_format_client_error(&e);
                        ctrl.refresh();
                        if ctrl.cancel_btn.is_visible() {
                            ctrl.error.set_for(&ctrl.cancel_btn, &err_msg);
                        } else {
                            ctrl.error.set_for(&ctrl.primary_btn, &err_msg);
                        }
                        if !focus_guard.restore() {
                            focus_guard.restore_to(&ctrl.primary_btn);
                        }
                    }
                }
            },
        );
    }

    fn attach_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        attach_periodic_timer(&self.dialog, Duration::from_secs(1), move || {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.refresh();
            }
        });

        let weak = Rc::downgrade(self);
        self.primary_btn.connect_clicked(move |btn| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.on_primary_clicked(btn);
            }
        });

        let weak = Rc::downgrade(self);
        self.extend_btn.connect_clicked(move |btn| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.on_extend_clicked(btn);
            }
        });

        let weak = Rc::downgrade(self);
        self.cancel_btn.connect_clicked(move |btn| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.on_cancel_clicked(btn);
            }
        });
    }
}

pub(super) fn unlock_cooldown(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    scope: UnlockScope,
    then: Rc<dyn Fn()>,
) {
    let content = vbox(14);
    let status_label = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    let timer_label = gtk::Label::builder()
        .css_classes(["duration-big", "numeric"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .halign(gtk::Align::Center)
        .build();
    let detail_label = gtk::Label::builder()
        .css_classes(["muted-text"])
        .wrap(true)
        .justify(gtk::Justification::Center)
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

    ctx.record_announcement_state(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        UnlockCooldownPhase::Idle.state_key(),
    );

    let ctrl = Rc::new(CooldownDialogController {
        ctx: ctx.clone(),
        dialog: dialog.clone(),
        status_label,
        timer_label,
        detail_label,
        primary_btn: primary_btn.clone(),
        extend_btn,
        cancel_btn: cancel_btn.clone(),
        error,
        id: block.id.clone(),
        name: block.config.name.clone(),
        scope,
        fallback_block: block.clone(),
        then,
        in_flight: Rc::new(Cell::new(false)),
        saw_claim_window: Cell::new(false),
    });

    ctrl.refresh();
    ctrl.attach_signals();

    {
        let ctx = ctx.clone();
        let owner = RefCell::new(Some(ctrl));
        dialog.connect_closed(move |_| {
            ctx.clear_announcement_state(UNLOCK_COOLDOWN_ANNOUNCE_KEY);
            owner.borrow_mut().take();
        });
    }

    let initial = if primary_btn.is_visible() {
        &primary_btn
    } else {
        &cancel_btn
    };
    present_dialog_with_focus(&dialog, &ctx.window, Some(initial));
}

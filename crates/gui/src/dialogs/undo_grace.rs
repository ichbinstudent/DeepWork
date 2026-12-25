use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;

use super::timed::{MIN_EXPIRY_WARNING_SECONDS, timed_status_region};
use super::timers::attach_periodic_timer;
use super::{dialog_shell, vbox};
use crate::a11y;
use crate::util::{
    AsyncFocusGuard, FormError, present_dialog_with_focus, set_sensitive_with_fallback,
};
use crate::window::Ctx;

const UNDO_GRACE_WARNING_SECONDS: f64 = MIN_EXPIRY_WARNING_SECONDS;
pub(crate) const UNDO_GRACE_ANNOUNCE_KEY: &str = "undo_grace";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UndoGracePhase {
    Active,
    Warning,
    Expired,
}

impl UndoGracePhase {
    pub(crate) fn state_key(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Warning => "warning",
            Self::Expired => "expired",
        }
    }
}

pub(crate) struct UndoGraceView {
    pub(crate) phase: UndoGracePhase,
    pub(crate) countdown: String,
    pub(crate) detail: String,
    pub(crate) can_undo: bool,
    pub(crate) announcement: Option<String>,
    pub(crate) priority: gtk::AccessibleAnnouncementPriority,
}

pub(crate) fn describe_undo_grace(
    undo_grace_until: f64,
    now: f64,
    lock: LockKind,
) -> UndoGraceView {
    let remaining = undo_grace_until - now;
    if remaining > 0.0 {
        let left = remaining.ceil().max(1.0) as u64;
        let secs_text = if left == 1 {
            "1 second".to_string()
        } else {
            format!("{left} seconds")
        };
        let lock_name = lock.label().to_lowercase();
        let detail =
            format!("You have {secs_text} left to undo before the {lock_name} lock engages.");
        if remaining <= UNDO_GRACE_WARNING_SECONDS {
            UndoGraceView {
                phase: UndoGracePhase::Warning,
                countdown: format!("{left}s"),
                detail,
                can_undo: true,
                announcement: Some(format!("Undo grace period expires in {secs_text}.")),
                priority: gtk::AccessibleAnnouncementPriority::High,
            }
        } else {
            UndoGraceView {
                phase: UndoGracePhase::Active,
                countdown: format!("{left}s"),
                detail,
                can_undo: true,
                announcement: Some(format!(
                    "Undo grace period active. {secs_text} remaining to undo."
                )),
                priority: gtk::AccessibleAnnouncementPriority::Medium,
            }
        }
    } else {
        UndoGraceView {
            phase: UndoGracePhase::Expired,
            countdown: "Locked".to_string(),
            detail: "The undo grace period ended. This block is now locked until it ends."
                .to_string(),
            can_undo: false,
            announcement: Some("Undo grace period ended. This block is now locked.".to_string()),
            priority: gtk::AccessibleAnnouncementPriority::High,
        }
    }
}

/// Live countdown confirmation dialog for undoing a newly started Strict or
/// Hardcore block within its 60-second undo grace period.
pub(super) fn confirm_undo_grace(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let id = block.id.clone();
    let name = block.config.name.clone();
    let content = vbox(18);

    let heading = a11y::heading_label(&format!("Undo “{name}”?"), 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let description = if block.config.lock == LockKind::Hardcore {
        "You started a hardcore block within the last minute. Undo now to stop it before the lock \
         and admin restrictions take effect."
    } else {
        "You started a strict block within the last minute. Undo now to stop it before the lock \
         takes effect."
    };
    let desc = gtk::Label::builder()
        .label(description)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build();
    content.append(&desc);

    let countdown = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["duration-big", "numeric"])
        .build();
    let detail = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["muted-text"])
        .build();
    let timer_box = timed_status_region(4, "Undo grace status");
    timer_box.append(&countdown);
    timer_box.append(&detail);
    content.append(&timer_box);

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
    let undo = gtk::Button::builder().label("Undo Start").build();
    undo.add_css_class("pill");
    undo.add_css_class("destructive-action");
    buttons.append(&keep);
    buttons.append(&undo);
    content.append(&buttons);

    let dialog = dialog_shell("Undo block start", 420, &content);
    let in_flight = Rc::new(Cell::new(false));

    let refresh_ui: Rc<dyn Fn()> = {
        let (ctx, id, dialog, countdown, detail, undo, keep, in_flight) = (
            ctx.clone(),
            id.clone(),
            dialog.clone(),
            countdown.clone(),
            detail.clone(),
            undo.clone(),
            keep.clone(),
            in_flight.clone(),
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
            let now = deepwork_core::now();
            let view = describe_undo_grace(b.undo_grace_until, now, b.config.lock);
            countdown.set_label(&view.countdown);
            detail.set_label(&view.detail);
            set_sensitive_with_fallback(
                &undo,
                view.can_undo && !in_flight.get(),
                &[keep.upcast_ref()],
            );
            ctx.announce_change(
                UNDO_GRACE_ANNOUNCE_KEY,
                view.phase.state_key(),
                view.announcement.as_deref(),
                view.priority,
            );
        })
    };

    refresh_ui();

    {
        let refresh = refresh_ui.clone();
        attach_periodic_timer(&dialog, Duration::from_millis(250), move || refresh());
    }

    {
        let dialog = dialog.clone();
        keep.connect_clicked(move |_| {
            dialog.close();
        });
    }

    {
        let (ctx, id, name, dialog, in_flight, refresh_ui, keep, error) = (
            ctx.clone(),
            id.clone(),
            name.clone(),
            dialog.clone(),
            in_flight.clone(),
            refresh_ui.clone(),
            keep.clone(),
            error.clone(),
        );
        undo.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            error.clear();
            let now = deepwork_core::now();
            let still_in_grace = ctx
                .store
                .block(&id)
                .is_some_and(|b| b.active && b.undo_grace_until > now);
            if !still_in_grace {
                refresh_ui();
                keep.grab_focus();
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            btn.set_sensitive(false);
            let (ctx2, id_rpc, name_done, dialog2, in_flight2, refresh2, keep2, error2) = (
                ctx.clone(),
                id.clone(),
                name.clone(),
                dialog.clone(),
                in_flight.clone(),
                refresh_ui.clone(),
                keep.clone(),
                error.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| c.stop_block(&id_rpc),
                move |res| {
                    in_flight2.set(false);
                    match res {
                        Ok(()) => {
                            dialog2.close();
                            ctx2.toast(&format!("Undid “{name_done}”"));
                        }
                        Err(e) => {
                            error2.set(&crate::util::log_and_format_client_error(&e));
                            refresh2();
                            focus_guard.restore_or_fallback(&[keep2.upcast_ref()]);
                        }
                    }
                },
            );
        });
    }

    {
        let ctx = ctx.clone();
        dialog.connect_closed(move |_| {
            ctx.clear_announcement_state(UNDO_GRACE_ANNOUNCE_KEY);
        });
    }

    dialog.set_default_widget(Some(&keep));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&keep));
}

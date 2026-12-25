//! The hero's button that starts a block at once, and the one that starts several.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::Client;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{BlockStatus, Status};

use crate::util::{
    AsyncFocusGuard, set_control_name, set_visible_with_fallback, spawn, text_button_labeled,
};
use crate::window::Ctx;
use crate::{dialogs, prefs};

use super::focus::Landmarks;
use super::state::{QuickStartTarget, select_quick_start_target};

pub(super) fn quick_start_requires_dialog(block: &BlockStatus) -> bool {
    block.active || block.config.lock != LockKind::None
}

pub(super) fn build_start_session_button(ctx: &Rc<Ctx>) -> gtk::Button {
    let label = "Start session with several blocks";
    let button = text_button_labeled("Start session", &["flat"], label);
    button.set_visible(false);
    set_control_name(&button, "start-session");
    button.connect_clicked(with!([ctx], move |_| {
        let Some(status) = ctx.store.status() else {
            return;
        };
        let idle: Vec<_> = status
            .blocks
            .iter()
            .filter(|b| !b.active)
            .cloned()
            .collect();
        if idle.len() >= 2 {
            dialogs::start_session(&ctx, &idle);
        }
    }));
    button
}

/// What [`Landmarks::quick_start`] starts.
#[derive(Clone, Default)]
pub(super) struct QuickStart {
    target: Rc<RefCell<Option<QuickStartTarget>>>,
    in_flight: Rc<Cell<bool>>,
}

impl QuickStart {
    pub(super) fn connect(&self, ctx: &Rc<Ctx>, page: &Landmarks) {
        page.quick_start
            .connect_clicked(with!([this = self, ctx, page], move |button| {
                let target = this.target.borrow().clone();
                let block = target.as_ref().and_then(|t| ctx.store.block(&t.block_id));
                let (Some(QuickStartTarget { minutes, .. }), Some(block)) = (target, block) else {
                    return;
                };
                if this.in_flight.get() {
                    return;
                }
                if quick_start_requires_dialog(&block) {
                    return dialogs::start(&ctx, &block, Some(minutes));
                }
                let focus = AsyncFocusGuard::capture(button);
                this.in_flight.set(true);
                button.set_sensitive(false);
                spawn(with!([ctx, page, in_flight = this.in_flight], async move {
                    let start = with!([id = block.id], move |c: &Client| c
                        .start_block(&id, minutes, None));
                    let started = ctx.act(start).await;
                    in_flight.set(false);
                    page.quick_start.set_sensitive(true);
                    if started.is_some() {
                        prefs::save_last_start(&block.id, minutes);
                        let end = ctx.store.block(&block.id).and_then(|b| b.window_end);
                        let until = end.map(format_time).unwrap_or_default();
                        ctx.toast(&format!("“{}” is on until {until}", block.config.name));
                    }
                    focus.restore_or_fallback(&page.all());
                }));
            }));
    }

    pub(super) fn sync(
        &self,
        page: &Landmarks,
        status: &Status,
        now: f64,
        last: &(Option<String>, u32),
    ) {
        let next = select_quick_start_target(status, now, last.0.as_deref(), last.1);
        if *self.target.borrow() == next {
            return;
        }
        if let Some(target) = &next {
            page.quick_start.set_label(&target.label);
        }
        set_visible_with_fallback(&page.quick_start, next.is_some(), &page.all());
        *self.target.borrow_mut() = next;
    }
}

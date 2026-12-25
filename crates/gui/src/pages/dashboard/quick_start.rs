//! Quick-start hero button and multi-block session launcher for the Focus page.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;

use crate::dialogs;
use crate::prefs;
use crate::util::{
    AsyncFocusGuard, set_control_name, set_visible_with_fallback, text_button, text_button_labeled,
};
use crate::window::Ctx;

use super::state::{QuickStartTarget, select_quick_start_target};

pub(super) fn quick_start_requires_dialog(block: &BlockStatus) -> bool {
    block.active || block.config.lock != LockKind::None
}

pub(super) fn build_start_session_button(ctx: &Rc<Ctx>) -> gtk::Button {
    let start_session_btn = text_button_labeled(
        "Start session",
        &["flat"],
        "Start session with several blocks",
    );
    start_session_btn.set_visible(false);
    set_control_name(&start_session_btn, "start-session");
    start_session_btn.connect_clicked(with!([ctx], move |_| {
        let Some(status) = ctx.store.status() else {
            return;
        };
        let idle: Vec<BlockStatus> = status
            .blocks
            .iter()
            .filter(|b| !b.active)
            .cloned()
            .collect();
        if idle.len() >= 2 {
            dialogs::start_session(&ctx, &idle);
        }
    }));
    start_session_btn
}

#[derive(Clone)]
pub(super) struct QuickStartController {
    pub(super) button: gtk::Button,
    target: Rc<RefCell<Option<QuickStartTarget>>>,
    in_flight: Rc<Cell<bool>>,
}

impl QuickStartController {
    pub(super) fn new() -> Self {
        let button = text_button("", &["pill", "suggested-action"]);
        if let Some(lbl) = button.child().and_downcast::<gtk::Label>() {
            lbl.set_wrap(true);
            lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            lbl.set_justify(gtk::Justification::Center);
        }
        button.set_halign(gtk::Align::Start);
        button.set_margin_top(14);
        button.set_visible(false);
        set_control_name(&button, "quick-start");

        Self {
            button,
            target: Rc::default(),
            in_flight: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn connect_clicked(
        &self,
        ctx: &Rc<Ctx>,
        running_list: &gtk::ListBox,
        others_list: &gtk::ListBox,
        create_btn: &gtk::Button,
        new_btn: &gtk::Button,
    ) {
        self.button.connect_clicked(with!(
            [
                ctx,
                target_cell = self.target,
                in_flight = self.in_flight,
                running_list_qs = running_list,
                others_list_qs = others_list,
                create_btn_qs = create_btn,
                new_btn_qs = new_btn
            ],
            move |btn| {
                if in_flight.get() {
                    return;
                }
                let Some(target) = target_cell.borrow().clone() else {
                    return;
                };
                let Some(block) = ctx.store.block(&target.block_id) else {
                    return;
                };
                if quick_start_requires_dialog(&block) {
                    dialogs::start(&ctx, &block, Some(target.duration_minutes));
                    return;
                }
                let focus_guard = AsyncFocusGuard::capture(btn);
                in_flight.set(true);
                btn.set_sensitive(false);
                let id_rpc = block.id.clone();
                let id_done = block.id.clone();
                let name = block.config.name.clone();
                let minutes = target.duration_minutes;
                let (ctx2, btn, in_flight, running_list, others_list, create_btn, new_btn) = (
                    ctx.clone(),
                    btn.clone(),
                    in_flight.clone(),
                    running_list_qs.clone(),
                    others_list_qs.clone(),
                    create_btn_qs.clone(),
                    new_btn_qs.clone(),
                );
                ctx.act(
                    move |c| c.start_block(&id_rpc, minutes, None),
                    move |res| {
                        in_flight.set(false);
                        btn.set_sensitive(true);
                        if res.is_some() {
                            prefs::save_last_start(&id_done, minutes);
                            let until = ctx2
                                .store
                                .block(&id_done)
                                .and_then(|b| b.window_end)
                                .map(format_time)
                                .unwrap_or_default();
                            ctx2.toast(&format!("“{name}” is on until {until}"));
                        }
                        let fallbacks: [&gtk::Widget; 4] = [
                            running_list.upcast_ref(),
                            others_list.upcast_ref(),
                            create_btn.upcast_ref(),
                            new_btn.upcast_ref(),
                        ];
                        focus_guard.restore_or_fallback(&fallbacks);
                    },
                );
            }
        ));
    }

    pub(super) fn sync(
        &self,
        frozen: bool,
        active: &[&BlockStatus],
        idle: &[&BlockStatus],
        last_id: Option<&str>,
        last_minutes: u32,
        hide_fallbacks: &[&gtk::Widget],
    ) {
        let next_quick = select_quick_start_target(frozen, active, idle, last_id, last_minutes);
        if *self.target.borrow() != next_quick {
            if let Some(target) = &next_quick {
                self.button.set_label(&target.label);
                self.button.set_visible(true);
            } else {
                set_visible_with_fallback(&self.button, false, hide_fallbacks);
            }
            *self.target.borrow_mut() = next_quick;
        }
    }
}

//! Navigation-pop focus restoration for the Focus page.

use std::rc::Rc;

use adw::prelude::*;

use crate::util::{focus_listbox, row_key};
use crate::window::Ctx;

pub(super) struct ReturnFocusTargets {
    pub(super) running_list: gtk::ListBox,
    pub(super) others_list: gtk::ListBox,
    pub(super) quick_start_btn: gtk::Button,
    pub(super) create_btn: gtk::Button,
    pub(super) new_btn: gtk::Button,
}

pub(super) fn attach_return_focus_handler(ctx: &Rc<Ctx>, targets: ReturnFocusTargets) {
    let ctx_pop = Rc::downgrade(ctx);
    let running_weak = targets.running_list.downgrade();
    let others_weak = targets.others_list.downgrade();
    let quick_weak = targets.quick_start_btn.downgrade();
    let create_weak = targets.create_btn.downgrade();
    let new_weak = targets.new_btn.downgrade();

    ctx.blocks_nav.connect_popped(move |nav, _| {
        if nav.visible_page().and_then(|p| p.tag()).as_deref() != Some("list") {
            return;
        }
        let nav_weak = nav.downgrade();
        let (ctx_pop, running_weak, others_weak, quick_weak, create_weak, new_weak) = (
            ctx_pop.clone(),
            running_weak.clone(),
            others_weak.clone(),
            quick_weak.clone(),
            create_weak.clone(),
            new_weak.clone(),
        );
        gtk::glib::idle_add_local_once(move || {
            let (
                Some(nav),
                Some(ctx),
                Some(running_list),
                Some(others_list),
                Some(quick_start_btn),
                Some(create_btn),
                Some(new_btn),
            ) = (
                nav_weak.upgrade(),
                ctx_pop.upgrade(),
                running_weak.upgrade(),
                others_weak.upgrade(),
                quick_weak.upgrade(),
                create_weak.upgrade(),
                new_weak.upgrade(),
            )
            else {
                return;
            };
            if nav.visible_page().and_then(|p| p.tag()).as_deref() != Some("list")
                || ctx.current_page() != "focus"
            {
                return;
            }
            let target = ctx.take_editor_return_target();
            let (block_id, row_index, trigger) = target
                .map(|t| (t.block_id, t.row_index, t.trigger))
                .unwrap_or((None, 0, None));
            let fallbacks_from_running: [&gtk::Widget; 4] = [
                others_list.upcast_ref(),
                quick_start_btn.upcast_ref(),
                create_btn.upcast_ref(),
                new_btn.upcast_ref(),
            ];
            let fallbacks_from_others: [&gtk::Widget; 4] = [
                running_list.upcast_ref(),
                quick_start_btn.upcast_ref(),
                create_btn.upcast_ref(),
                new_btn.upcast_ref(),
            ];
            if let Some(id) = block_id.as_deref() {
                if listbox_has_key(&running_list, id) {
                    focus_listbox(&running_list, Some(id), row_index, &fallbacks_from_running);
                } else {
                    focus_listbox(&others_list, Some(id), row_index, &fallbacks_from_others);
                }
            } else if let Some(trigger) = trigger.and_then(|w| w.upgrade())
                && trigger.is_visible()
                && trigger.is_sensitive()
                && trigger.is_mapped()
            {
                let _ = trigger.grab_focus();
            } else {
                focus_listbox(&others_list, None, row_index, &fallbacks_from_others);
            }
        });
    });
}

fn listbox_has_key(list: &gtk::ListBox, key: &str) -> bool {
    let mut i = 0;
    while let Some(row) = list.row_at_index(i) {
        if row_key(&row).as_deref() == Some(key) {
            return true;
        }
        i += 1;
    }
    false
}

//! Where keyboard focus goes on the Focus page when its widget disappears, or
//! when the block editor closes.

use std::rc::Rc;

use adw::prelude::*;

use crate::util::{can_focus, focus_listbox, list_rows, row_key};
use crate::window::Ctx;

#[derive(Clone)]
pub(super) struct Landmarks {
    pub running: gtk::ListBox,
    pub others: gtk::ListBox,
    pub quick_start: gtk::Button,
    pub create: gtk::Button,
    pub new: gtk::Button,
}

impl Landmarks {
    pub fn all(&self) -> [&gtk::Widget; 4] {
        widgets![self.running, self.others, self.create, self.new]
    }

    pub fn focus_others(&self) {
        focus_listbox(&self.others, None, 0, &self.all());
    }

    /// Back to the block or the button that the editor was opened with.
    pub fn restore_after_editor(self, ctx: &Rc<Ctx>) {
        let shown = |nav: &adw::NavigationView| {
            nav.visible_page().and_then(|p| p.tag()).as_deref() == Some("list")
        };
        let ctx_weak = Rc::downgrade(ctx);
        ctx.blocks_nav.connect_popped(move |nav, _| {
            if !shown(nav) {
                return;
            }
            gtk::glib::idle_add_local_once(with!([ctx_weak, page = self, nav], move || {
                let Some(ctx) = ctx_weak.upgrade() else {
                    return;
                };
                if !shown(&nav) || ctx.current_page() != "focus" {
                    return;
                }
                let target = ctx.take_editor_return_target();
                let index = target.as_ref().map_or(0, |t| t.row_index);
                let id = target.as_ref().and_then(|t| t.block_id.as_deref());
                let trigger = target.as_ref().and_then(|t| t.trigger.as_ref()?.upgrade());
                let runs = |id| list_rows(&page.running).any(|r| row_key(&r).as_deref() == id);
                let (list, other) = match id {
                    Some(_) if runs(id) => (&page.running, &page.others),
                    _ => (&page.others, &page.running),
                };
                match trigger.filter(|t| id.is_none() && can_focus(t)) {
                    Some(trigger) => {
                        trigger.grab_focus();
                    }
                    None => focus_listbox(
                        list,
                        id,
                        index,
                        &widgets![other, page.quick_start, page.create, page.new],
                    ),
                }
            }));
        });
    }
}

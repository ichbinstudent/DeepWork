use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use super::{dialog_shell, glib_escape};
use crate::util::{decorative_icon, present_dialog_with_focus};
use crate::window::Ctx;

/// Pick built-in filter lists. `fixed` ones are shown checked and can't be
/// unchecked (the block is locked).
pub fn choose_lists(
    ctx: &Rc<Ctx>,
    selected: Vec<String>,
    fixed: Vec<String>,
    on_change: impl Fn(Vec<String>) + 'static,
) {
    use deepwork_core::lists::LISTS;
    let chosen: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(selected));
    let on_change = Rc::new(on_change);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    list.add_css_class("boxed-list");
    for l in LISTS {
        let row = adw::ActionRow::builder()
            .title(glib_escape(l.name))
            .subtitle(glib_escape(&format!(
                "{} · {}",
                l.description,
                crate::util::list_summary(l)
            )))
            .activatable(true)
            .build();
        row.add_prefix(&decorative_icon(l.icon));
        let check = gtk::CheckButton::builder()
            .active(chosen.borrow().iter().any(|c| c == l.id))
            .valign(gtk::Align::Center)
            .build();
        if fixed.iter().any(|f| f == l.id) {
            check.set_sensitive(false);
            row.set_tooltip_text(Some("The block is locked, so this list can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        let (chosen, on_change, id) = (chosen.clone(), on_change.clone(), l.id);
        check.connect_toggled(move |c| {
            let mut set: Vec<String> = chosen.borrow().clone();
            set.retain(|x| x != id);
            if c.is_active() {
                set.push(id.to_string());
            }
            // Keep the built-in order.
            let ordered: Vec<String> = LISTS
                .iter()
                .filter(|l| set.iter().any(|s| s == l.id))
                .map(|l| l.id.to_string())
                .collect();
            *chosen.borrow_mut() = ordered.clone();
            on_change(ordered);
        });
        list.append(&row);
    }
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(
        &gtk::Label::builder()
            .label("Everything in a list is blocked along with the block's own websites and apps. Lists are updated with new versions of DeepWork.")
            .wrap(true)
            .xalign(0.0)
            .css_classes(["muted-text"])
            .build(),
    );
    content.append(&list);
    let clamp = adw::Clamp::builder().child(&content).build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let dialog = dialog_shell("Filter lists", 560, &scroller);
    dialog.set_content_height(680);
    let first_row = list.row_at_index(0);
    present_dialog_with_focus(&dialog, &ctx.window, first_row.as_ref());
}

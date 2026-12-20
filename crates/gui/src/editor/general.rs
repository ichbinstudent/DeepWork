//! General block settings (name and color) for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{BlockConfig, COLORS};

use super::{Editor, group};
use crate::a11y;
use crate::util::dot;

pub(super) fn build_general_group(
    ed: &Rc<Editor>,
    cfg: &BlockConfig,
) -> (adw::PreferencesGroup, adw::EntryRow) {
    let general = group("", "");
    let name = adw::EntryRow::builder()
        .title("Name")
        .text(&cfg.name)
        .build();
    {
        let ed = ed.clone();
        name.connect_changed(move |e| ed.draft.borrow_mut().config.name = e.text().to_string());
    }
    general.add(&name);
    let color_row = adw::ActionRow::builder().title("Color").build();
    let colors = a11y::radio_group(4, &color_row);
    colors.set_valign(gtk::Align::Center);
    colors.set_align(1.0);
    a11y::set_label(colors.upcast_ref::<gtk::Widget>(), "Color");
    let mut first: Option<gtk::ToggleButton> = None;
    for c in COLORS {
        let b = a11y::radio_toggle(&dot(c), &format!("Color: {c}"));
        b.add_css_class("color-choice");
        if let Some(f) = &first {
            b.set_group(Some(f));
        } else {
            first = Some(b.clone());
        }
        b.set_active(cfg.color == *c);
        let (ed, c) = (ed.clone(), c.to_string());
        b.connect_toggled(move |b| {
            if b.is_active() {
                ed.draft.borrow_mut().config.color = c.clone();
            }
        });
        colors.append(&b);
    }
    color_row.add_suffix(&colors);
    general.add(&color_row);
    (general, name)
}

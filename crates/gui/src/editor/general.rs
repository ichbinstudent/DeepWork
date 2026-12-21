//! General block settings (name and color) for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{BlockConfig, COLORS};

use super::{Editor, group};
use crate::a11y;
use crate::util::{FormError, dot};

pub(super) struct BlockPageWidgets {
    pub(super) group: adw::PreferencesGroup,
    pub(super) message_row: adw::EntryRow,
    pub(super) redirect_row: adw::EntryRow,
    pub(super) message_error: FormError,
    pub(super) redirect_error: FormError,
}

pub(super) fn build_block_page_group(ed: &Rc<Editor>, cfg: &BlockConfig) -> BlockPageWidgets {
    let locked = ed.draft.borrow().locked;
    let block_page = group(
        "Block page",
        "Optional message or redirect for this block. Plain HTTP visits show the block page or \
         redirect; HTTPS visits show the message in a desktop notification. Leave empty to use \
         your global defaults.",
    );
    let message_row = adw::EntryRow::builder()
        .title("Custom message")
        .text(&cfg.block_message)
        .sensitive(!locked)
        .build();
    let message_error = FormError::new(&message_row);
    message_error.clear_on_changed(&message_row);
    {
        let ed = ed.clone();
        message_row.connect_changed(move |e| {
            ed.draft.borrow_mut().config.block_message = e.text().to_string();
        });
    }
    block_page.add(&message_row);
    block_page.add(&message_error.list_row());

    let redirect_row = adw::EntryRow::builder()
        .title("Redirect URL (http:// or https://)")
        .text(&cfg.redirect_url)
        .sensitive(!locked)
        .build();
    let redirect_error = FormError::new(&redirect_row);
    redirect_error.clear_on_changed(&redirect_row);
    {
        let ed = ed.clone();
        redirect_row.connect_changed(move |e| {
            ed.draft.borrow_mut().config.redirect_url = e.text().to_string();
        });
    }
    block_page.add(&redirect_row);
    block_page.add(&redirect_error.list_row());

    BlockPageWidgets {
        group: block_page,
        message_row,
        redirect_row,
        message_error,
        redirect_error,
    }
}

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

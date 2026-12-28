//! Dialogs: start a block, unlock it, take a break, choose an app.

mod apps;
mod confirm;
mod extension;
mod limits;
mod lists;
mod preferred_width;
mod schedule_pause;
mod shortcuts;
mod start;
mod sync;
mod take_break;
mod timed;
mod unlock;

use adw::prelude::*;
use async_channel::Receiver;
use gtk::{Align, Orientation};

use crate::util::{answer, text_px, vbox};
use crate::window::Ctx;

pub use apps::choose_app;
pub use confirm::{confirm_freeze, confirm_stop};
pub use extension::extension_setup;
pub use limits::blocking_limits;
pub use lists::{choose_lists, custom_list_buttons};
pub use schedule_pause::{
    cancel_scheduled_session, pause_schedule, resume_schedule, skip_next_schedule,
};
pub use shortcuts::present_shortcuts_window;
pub use start::{effective_minutes, start, start_session};
pub use sync::{add_computer, set_up_sync};
pub use take_break::take_break;
pub use timed::{Question, run_with_cooldown};
pub use unlock::{unlock, unlock_block};

/// Milliseconds before a change is announced.
pub(super) const DEBOUNCE: u64 = 300;

/// A dialog with a header bar around `content`.
///
/// `width` is for normal text and grows with the system's text size. Plain
/// content is made scrollable, and the dialog keeps following its height as it
/// changes. A `gtk::ScrolledWindow` is used as it is, with a fixed size.
pub(crate) fn dialog_shell(
    title: &str,
    width: i32,
    content: &impl IsA<gtk::Widget>,
) -> adw::Dialog {
    let width = text_px(width);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    let has_own_scroller = content
        .upcast_ref::<gtk::Widget>()
        .is::<gtk::ScrolledWindow>();
    if has_own_scroller {
        tv.set_content(Some(content));
    } else {
        let scroller = gtk::ScrolledWindow::builder()
            .child(&preferred_width::with_preferred_width(content, width))
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .build();
        tv.set_content(Some(&scroller));
    }
    adw::Dialog::builder()
        .title(title)
        .content_width(width)
        .follows_content_size(!has_own_scroller)
        .child(&tv)
        .build()
}

/// A [`dialog_shell`] whose `footer` (the main action) stays in view while the
/// content scrolls.
pub(crate) fn dialog_shell_with_footer(
    title: &str,
    width: i32,
    content: &impl IsA<gtk::Widget>,
    footer: &[&gtk::Widget],
) -> adw::Dialog {
    let bar = gtk::Box::builder()
        .orientation(Orientation::Vertical)
        .margin_top(6)
        .margin_bottom(14)
        .margin_start(24)
        .margin_end(24)
        .build();
    for widget in footer {
        bar.append(*widget);
    }
    let dialog = dialog_shell(title, width, content);
    if let Some(tv) = dialog.child().and_downcast::<adw::ToolbarView>() {
        tv.add_bottom_bar(&bar);
    }
    dialog
}

/// The buttons that are pressed in `dialog`, until it closes.
pub(super) fn presses(dialog: &adw::Dialog, buttons: &[&gtk::Button]) -> Receiver<gtk::Button> {
    let (tx, rx) = async_channel::bounded(1);
    for button in buttons {
        button.connect_clicked(with!([tx], move |button| {
            let _ = tx.try_send(button.clone());
        }));
    }
    dialog.connect_closed(move |_| {
        tx.close();
    });
    rx
}

/// The content of a dialog: widgets below each other.
pub(crate) fn dialog_box(spacing: i32) -> gtk::Box {
    vbox(spacing)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build()
}

pub(super) fn for_each_text_descendant(root: &gtk::Widget, f: &mut impl FnMut(gtk::Text)) {
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Ok(text) = c.clone().downcast::<gtk::Text>() {
            f(text);
        } else {
            for_each_text_descendant(&c, f);
        }
        child = c.next_sibling();
    }
}

pub(super) fn bind_spin_activate(spin: &adw::SpinRow, default_btn: &gtk::Button) {
    for_each_text_descendant(spin.upcast_ref(), &mut |text| {
        text.connect_activate(with!([btn = default_btn], move |_| {
            if btn.is_sensitive() {
                btn.emit_clicked();
            }
        }));
    });
}

pub(crate) fn big_button(label: &str, class: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .label(label)
        .halign(Align::Center)
        .margin_top(6)
        .build();
    b.add_css_class("pill");
    b.add_css_class(class);
    b
}

pub fn explain(ctx: &Ctx, heading: &str, body: &str) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("ok", "OK");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("ok");
    drop(answer(&dialog, &ctx.window, &[]));
}

pub(super) fn loading_view(label: &str) -> gtk::Widget {
    let content = dialog_box(12);
    content.set_halign(Align::Center);
    content.set_valign(Align::Center);
    content.set_vexpand(true);
    let spinner = adw::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .halign(Align::Center)
        .build();
    append!(
        content; spinner, gtk::Label::builder()
            .label(label)
            .css_classes(["muted-text"])
            .build()
    );
    content.upcast()
}

#[cfg(test)]
mod tests;

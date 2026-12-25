//! Dialogs: start a block, unlock it, take a break, choose an app.

mod apps;
mod confirm;
mod exit_cooldown;
mod extension_setup;
mod limits;
mod lists;
mod preferred_width;
mod schedule_pause;
mod shortcuts;
mod start;
mod take_break;
mod timed;
mod timers;
mod undo_grace;
mod unlock;
mod unlock_cooldown;

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;

use crate::util::{present_alert_dialog_with_focus, text_px};
use crate::window::Ctx;

pub use apps::choose_app;
#[cfg(test)]
pub(crate) use apps::choose_app_with_lists;
pub use confirm::{
    CooldownDialogSpec, confirm_action_with_cooldown, confirm_freeze, confirm_freeze_with_hooks,
    confirm_stop,
};
#[cfg(test)]
pub(crate) use exit_cooldown::{
    EXIT_COOLDOWN_ANNOUNCE_KEY, ExitCooldownPhase, describe_exit_cooldown,
    exit_cooldown_status_box, format_grace_remaining,
};
pub use extension_setup::extension_setup;
pub use limits::blocking_limits;
pub use lists::{choose_lists, custom_list_refresh_button, edit_custom_list, refresh_custom_list};
pub use schedule_pause::{
    cancel_scheduled_session, pause_schedule, resume_schedule, skip_next_schedule,
};
pub use shortcuts::present_shortcuts_window;
pub use start::{effective_minutes, start, start_session};
pub use take_break::take_break;
#[cfg(test)]
pub(crate) use undo_grace::{UNDO_GRACE_ANNOUNCE_KEY, UndoGracePhase, describe_undo_grace};
pub use unlock::{unlock, unlock_then};
#[cfg(test)]
pub(crate) use unlock_cooldown::{
    UNLOCK_COOLDOWN_ANNOUNCE_KEY, UNLOCK_COOLDOWN_WARNING_SECONDS, UnlockCooldownPhase,
    describe_unlock_cooldown, unlock_cooldown_status_box,
};

pub(super) const DEBOUNCE: Duration = Duration::from_millis(300);

/// A dialog with a header bar around `content`.
///
/// `width` is for normal text and grows with the system's text size. Plain
/// content is made scrollable, and the dialog keeps following its height as it
/// changes. A `gtk::ScrolledWindow` is used as it is, with a fixed size.
pub(super) fn dialog_shell(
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
pub(super) fn dialog_shell_with_footer(
    title: &str,
    width: i32,
    content: &impl IsA<gtk::Widget>,
    footer: &[&gtk::Widget],
) -> adw::Dialog {
    let bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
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

pub(super) fn vbox(spacing: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(spacing)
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
        let btn = default_btn.clone();
        text.connect_activate(move |_| {
            if btn.is_sensitive() {
                btn.emit_clicked();
            }
        });
    });
}

pub(super) fn big_button(label: &str, class: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .label(label)
        .halign(gtk::Align::Center)
        .margin_top(6)
        .build();
    b.add_css_class("pill");
    b.add_css_class(class);
    b
}

pub(super) fn explain(ctx: &Rc<Ctx>, heading: &str, body: &str) {
    let d = adw::AlertDialog::new(Some(heading), Some(body));
    d.add_response("ok", "OK");
    d.set_default_response(Some("ok"));
    d.set_close_response("ok");
    present_alert_dialog_with_focus(&d, &ctx.window, &[], |_| {});
}

pub(super) fn loading_view(label: &str) -> gtk::Widget {
    let content = vbox(12);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);
    content.set_vexpand(true);
    let spinner = adw::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .halign(gtk::Align::Center)
        .build();
    content.append(&spinner);
    content.append(
        &gtk::Label::builder()
            .label(label)
            .css_classes(["muted-text"])
            .build(),
    );
    content.upcast()
}

#[cfg(test)]
mod tests;

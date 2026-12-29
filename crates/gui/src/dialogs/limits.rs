use adw::prelude::*;

use super::{dialog_box, dialog_shell};
use crate::a11y;
use crate::util::{present_dialog, present_dialog_with_focus};

fn build_blocking_limits_dialog() -> (adw::Dialog, gtk::ScrolledWindow) {
    let content = dialog_box(12);
    content.append(&crate::pages::settings::limits_group(Some(
        "What can still get through",
    )));
    let scroller = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .focusable(true)
        .build();
    a11y::set_label(&scroller, "Blocking limits");
    let dialog = dialog_shell("Blocking limits", 480, &scroller);
    (dialog, scroller)
}

/// Show what DeepWork can't stop on this operating system.
pub fn blocking_limits(parent: Option<&impl IsA<gtk::Widget>>) {
    let (dialog, scroller) = build_blocking_limits_dialog();
    if let Some(parent) = parent {
        present_dialog_with_focus(&dialog, parent, Some(&scroller));
    } else {
        dialog.set_focus(Some(&scroller));
        present_dialog(&dialog, None);
    }
}

#[cfg(test)]
mod tests;

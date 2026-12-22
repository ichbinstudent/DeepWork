use adw::prelude::*;

use super::{dialog_shell, vbox};
use crate::util::present_dialog_with_focus;

/// Show what DeepWork can't stop on this operating system.
pub fn blocking_limits(parent: Option<&impl IsA<gtk::Widget>>) {
    let content = vbox(12);
    content.append(&crate::pages::settings::limits_group(Some(
        "What can still get through",
    )));
    let scroller = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .build();
    let dialog = dialog_shell("Blocking limits", 480, &scroller);
    if let Some(parent) = parent {
        present_dialog_with_focus(&dialog, parent, None::<&gtk::Widget>);
    } else {
        dialog.present(None::<&gtk::Widget>);
    }
}

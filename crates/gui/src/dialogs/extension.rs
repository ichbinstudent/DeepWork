//! How to add the browser extension.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::AccessibleAnnouncementPriority as Priority;
use gtk::glib;

use super::{dialog_box, dialog_shell};
use crate::pages::settings::extension_status_display;
use crate::util::{action_button_row, decorative_image, glib_escape, present_dialog_with_focus};
use crate::window::Ctx;

const CHROME_WEB_STORE: &str =
    "https://chromewebstore.google.com/detail/affbhkbblidmmbokjacjjbeglikdnmmf";
const FIREFOX_ADD_ONS: &str = "https://addons.mozilla.org/firefox/addon/deepwork-companion/";

/// `button`, called "Copy", copies `text`, and says so for a moment.
pub(super) fn copy_on_click(ctx: &Rc<Ctx>, button: &gtk::Button, text: &str) {
    button.connect_clicked(with!([ctx, text = text.to_string()], move |button| {
        gtk::prelude::WidgetExt::display(button)
            .clipboard()
            .set_text(&text);
        ctx.announce("Copied", Priority::Medium);
        button.set_label("Copied");
        let button = button.downgrade();
        glib::timeout_add_local_once(Duration::from_secs(2), move || {
            if let Some(button) = button.upgrade() {
                button.set_label("Copy");
            }
        });
    }));
}

/// Where `browser` gets the extension from: the page of a store, with a button that copies its
/// address. The browser that opens addresses may be another one.
fn store(
    ctx: &Rc<Ctx>,
    browser: &str,
    note: &str,
    page: &str,
) -> (adw::PreferencesGroup, gtk::Button) {
    let group = adw::PreferencesGroup::builder()
        .title(browser)
        .description(note)
        .build();
    let (row, button) = action_button_row(
        "Open this address in the browser and add the extension",
        &glib_escape(page),
        "Copy",
        &[],
        &format!("Copy the address for {browser}"),
    );
    copy_on_click(ctx, &button, page);
    group.add(&row);
    (group, button)
}

fn build(ctx: &Rc<Ctx>) -> (adw::Dialog, gtk::Button) {
    let content = dialog_box(18);

    let status = adw::PreferencesGroup::new();
    let row = adw::ActionRow::builder().title("Browser extension").build();
    let icon = decorative_image();
    row.add_prefix(&icon);
    status.add(&row);
    content.append(&status);
    ctx.store.keep_updated(
        &row,
        with!([store = ctx.store], move |row| {
            let status = store.status();
            let extension = status.map(|s| s.extension.clone()).unwrap_or_default();
            let shown = extension_status_display(&extension);
            icon.set_icon_name(Some(shown.icon));
            row.set_subtitle(&glib_escape(&shown.subtitle));
        }),
    );

    // The installer for Windows makes Chrome and Brave add it (`windows/deepwork.iss`).
    let note = if cfg!(windows) {
        "Chrome and Brave add it by themselves, unless you turned that off when you installed \
         DeepWork. If it's missing there, restart the browser. Edge asks you first to allow \
         extensions from other stores."
    } else {
        "Edge asks you first to allow extensions from other stores."
    };
    let browsers = "Chrome, Chromium, Edge, Brave, or Vivaldi";
    let (chromium, first) = store(ctx, browsers, note, CHROME_WEB_STORE);
    let note = "It needs Firefox 142 or newer.";
    let (firefox, _) = store(ctx, "Firefox", note, FIREFOX_ADD_ONS);
    append!(content; chromium, firefox);

    let dialog = dialog_shell("Set Up Browser Extension", 520, &content);
    (dialog, first)
}

/// Shows how to add the extension to a browser, and whether it's connected.
pub fn extension_setup(ctx: &Rc<Ctx>) {
    let (dialog, first) = build(ctx);
    present_dialog_with_focus(&dialog, &ctx.window, Some(&first));
}

#[cfg(test)]
mod tests;

//! How to add the browser extension.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::AccessibleAnnouncementPriority as Priority;
use gtk::glib;

use super::{dialog_box, dialog_shell};
use crate::pages::settings::extension_status_display;
use crate::util::{action_button_row, decorative_image, glib_escape, present_dialog_with_focus};
use crate::window::Ctx;

const CHROMIUM_FOLDER: &str = "browser-extension";
const FIREFOX_FOLDER: &str = "browser-extension-firefox";

/// Where the installed program `exe` has the extension: next to it on Windows,
/// in `share/deepwork` on Linux.
fn installed_folder(exe: &Path, name: &str) -> Option<PathBuf> {
    let bin = exe.parent()?;
    let shared = bin.parent().map(|prefix| prefix.join("share/deepwork"));
    [Some(bin.to_path_buf()), shared]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(name))
        .find(|dir| dir.join("manifest.json").is_file())
}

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

/// A step that needs `text` in the browser, with a button that copies it.
fn copy_row(ctx: &Rc<Ctx>, title: &str, text: &str, what: &str) -> (adw::ActionRow, gtk::Button) {
    let (row, button) = action_button_row(
        title,
        &glib_escape(text),
        "Copy",
        &[],
        &format!("Copy {what}"),
    );
    copy_on_click(ctx, &button, text);
    (row, button)
}

fn build(ctx: &Rc<Ctx>, folder: impl Fn(&str) -> Option<PathBuf>) -> (adw::Dialog, gtk::Button) {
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

    let step = |title: &str| adw::ActionRow::builder().title(title).build();
    let missing = || {
        step("DeepWork's folder with the extension is missing. Install DeepWork again to get it.")
    };

    let chromium = adw::PreferencesGroup::builder()
        .title("Chrome, Chromium, Edge, Brave, or Vivaldi")
        .build();
    let (page, first) = copy_row(
        ctx,
        "1. Open this address in the browser",
        "chrome://extensions",
        "the address for Chrome and similar browsers",
    );
    chromium.add(&page);
    chromium.add(&step("2. Turn on “Developer mode”"));
    match folder(CHROMIUM_FOLDER) {
        Some(dir) => {
            let title = "3. Choose “Load unpacked” and select this folder";
            let what = "the folder for Chrome and similar browsers";
            chromium.add(&copy_row(ctx, title, &dir.to_string_lossy(), what).0);
        }
        None => chromium.add(&missing()),
    }
    content.append(&chromium);

    let firefox = adw::PreferencesGroup::builder()
        .title("Firefox")
        .description("Firefox removes the extension when you close it. Add it again after that.")
        .build();
    let (page, _) = copy_row(
        ctx,
        "1. Open this address in Firefox",
        "about:debugging#/runtime/this-firefox",
        "the address for Firefox",
    );
    firefox.add(&page);
    match folder(FIREFOX_FOLDER) {
        Some(dir) => {
            let title = "2. Choose “Load Temporary Add-on” and select this file";
            let file = dir.join("manifest.json");
            firefox.add(&copy_row(ctx, title, &file.to_string_lossy(), "the file for Firefox").0);
        }
        None => firefox.add(&missing()),
    }
    content.append(&firefox);

    (
        dialog_shell("Set Up Browser Extension", 520, &content),
        first,
    )
}

/// Shows how to add the extension to a browser, and whether it's connected.
pub fn extension_setup(ctx: &Rc<Ctx>) {
    let exe = std::env::current_exe().unwrap_or_default();
    let (dialog, first) = build(ctx, |name| installed_folder(&exe, name));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&first));
}

#[cfg(test)]
mod tests;

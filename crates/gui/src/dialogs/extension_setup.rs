//! Guided browser extension setup and per-user native-host pairing dialog.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::native_host::{
    DEFAULT_CHROMIUM_EXTENSION_ID, NativeHostBrowser, detect_native_host_registrations,
    find_extension_dir, register_per_user_native_hosts, validate_chromium_extension_id,
};
use deepwork_core::protocol::ExtensionStatus;
use gtk::{gio, glib};

use super::{dialog_box, dialog_shell};
use crate::util::{
    FormError, action_button_row, decorative_image, glib_escape, present_dialog_with_focus,
    text_button_labeled,
};
use crate::window::Ctx;

fn format_live_status(ext: &ExtensionStatus) -> (&'static str, String, String) {
    if ext.connected {
        let browsers = if ext.browsers.is_empty() {
            "Browser".to_string()
        } else {
            ext.browsers.join(", ")
        };
        let version = ext
            .version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| format!(" (v{v})"))
            .unwrap_or_default();
        (
            "security-high-symbolic",
            "Connected".to_string(),
            format!("{browsers}{version} is connected and showing in-tab block pages."),
        )
    } else {
        (
            "security-low-symbolic",
            "Not connected".to_string(),
            "Follow the steps below to load the extension and pair your browser.".to_string(),
        )
    }
}

fn format_registered_browsers(browsers: &[NativeHostBrowser]) -> String {
    if browsers.is_empty() {
        "No per-user native host manifests registered yet".to_string()
    } else {
        let names = browsers
            .iter()
            .map(|b| b.name())
            .collect::<Vec<_>>()
            .join(", ");
        format!("Registered for: {names}")
    }
}

/// Present the guided browser extension setup and pairing dialog.
pub fn extension_setup(ctx: &Rc<Ctx>) {
    let content = dialog_box(18);

    // Live connection status banner/row.
    let status_group = adw::PreferencesGroup::builder()
        .title("Connection status")
        .build();
    let status_row = adw::ActionRow::builder().title("Not connected").build();
    status_row.add_css_class("property");
    let status_icon = decorative_image();
    status_row.add_prefix(&status_icon);
    status_group.add(&status_row);

    let manifests_row = adw::ActionRow::builder()
        .title("Browser native host")
        .subtitle(glib_escape(&format_registered_browsers(
            &detect_native_host_registrations(),
        )))
        .build();
    manifests_row.add_css_class("property");
    status_group.add(&manifests_row);
    content.append(&status_group);

    let update_status_row = {
        let ctx = ctx.clone();
        let row = status_row.clone();
        let icon = status_icon.clone();
        move || {
            let ext = ctx
                .store
                .status()
                .map(|s| s.extension.clone())
                .unwrap_or_default();
            let (icon_name, title, subtitle) = format_live_status(&ext);
            icon.set_icon_name(Some(icon_name));
            row.set_title(&glib_escape(&title));
            row.set_subtitle(&glib_escape(&subtitle));
        }
    };
    update_status_row();

    // Step 1 & 2: Open bundled extension folder and load in browser.
    let steps_group = adw::PreferencesGroup::builder()
        .title("1. Load the extension in your browser")
        .description(
            "Open the bundled extension folder, then load it in Chrome, Edge, Brave, or Firefox.",
        )
        .build();

    let extension_dir = find_extension_dir();
    let folder_subtitle = if extension_dir.is_some() {
        "Open the folder containing the DeepWork Companion extension files"
    } else {
        "Bundled extension folder was not found on this system. Reinstall DeepWork to include it."
    };
    let (open_folder_row, open_folder_btn) = action_button_row(
        "Extension folder",
        folder_subtitle,
        "Open folder",
        &[],
        "Open bundled extension folder",
    );
    open_folder_btn.set_sensitive(extension_dir.is_some());
    if let Some(dir) = extension_dir {
        let ctx_open = ctx.clone();
        open_folder_btn.connect_clicked(move |_| {
            let file = gio::File::for_path(&dir);
            let launcher = gtk::FileLauncher::new(Some(&file));
            let ctx_err = ctx_open.clone();
            launcher.launch(Some(&ctx_open.window), gio::Cancellable::NONE, move |res| {
                if let Err(e) = res {
                    ctx_err.toast_error(&format!("Could not open extension folder: {e}"));
                }
            });
        });
    }
    steps_group.add(&open_folder_row);

    let chromium_steps = adw::ActionRow::builder()
        .title("Chrome, Edge, or Brave")
        .subtitle(
            "Open chrome://extensions (or edge://extensions / brave://extensions), turn on \
             Developer mode, click Load unpacked, and select the extension folder.",
        )
        .build();
    steps_group.add(&chromium_steps);

    let firefox_steps = adw::ActionRow::builder()
        .title("Firefox")
        .subtitle(
            "Open about:debugging#/runtime/this-firefox, click Load Temporary Add-on…, and \
             select manifest.firefox.json inside the extension folder.",
        )
        .build();
    steps_group.add(&firefox_steps);
    content.append(&steps_group);

    // Step 3: Pair browser native host (per-user, no root/admin).
    let pair_group = adw::PreferencesGroup::builder()
        .title("2. Pair your browser")
        .description(
            "DeepWork writes per-user native messaging manifests for your installed browsers \
             without requiring administrator privileges. If your browser shows a different \
             Extension ID, paste it below.",
        )
        .build();

    let id_row = adw::EntryRow::builder()
        .title("Chromium Extension ID")
        .text(DEFAULT_CHROMIUM_EXTENSION_ID)
        .build();
    let id_error = FormError::new(&id_row);
    id_error.clear_on_changed(&id_row);
    pair_group.add(&id_row);
    pair_group.add(&id_error.list_row());

    let feedback_label = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .margin_top(6)
        .css_classes(["muted-text"])
        .build();

    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::End)
        .margin_top(12)
        .build();

    let firefox_only_btn = text_button_labeled(
        "Register Firefox only",
        &[],
        "Register Firefox native messaging host only",
    );
    let register_btn = text_button_labeled(
        "Pair browsers",
        &["suggested-action"],
        "Register per-user native messaging host manifests",
    );
    actions.append(&firefox_only_btn);
    actions.append(&register_btn);

    {
        let ctx = ctx.clone();
        let id_row = id_row.clone();
        let id_error = id_error.clone();
        let manifests_row = manifests_row.clone();
        let feedback = feedback_label.clone();
        register_btn.connect_clicked(move |_| {
            id_error.clear();
            let validated_id = match validate_chromium_extension_id(&id_row.text()) {
                Ok(id) => id,
                Err(msg) => {
                    id_error.set(&msg);
                    return;
                }
            };
            match register_per_user_native_hosts(Some(&validated_id), true) {
                Ok(report) => {
                    let names = report
                        .registered
                        .iter()
                        .map(|b| b.name())
                        .collect::<Vec<_>>()
                        .join(", ");
                    manifests_row.set_subtitle(&glib_escape(&format_registered_browsers(
                        &detect_native_host_registrations(),
                    )));
                    feedback.set_label(&format!(
                        "Paired for {names}. Open the extension popup and click Retry connection \
                         (or wait a few seconds) to confirm Connected status."
                    ));
                    feedback.set_visible(true);
                    ctx.toast(&format!("Browser native host registered for {names}"));
                }
                Err(msg) => {
                    id_error.set(&msg);
                }
            }
        });
    }

    {
        let ctx = ctx.clone();
        let id_error = id_error.clone();
        let manifests_row = manifests_row.clone();
        let feedback = feedback_label.clone();
        firefox_only_btn.connect_clicked(move |_| {
            id_error.clear();
            match register_per_user_native_hosts(None, true) {
                Ok(_) => {
                    manifests_row.set_subtitle(&glib_escape(&format_registered_browsers(
                        &detect_native_host_registrations(),
                    )));
                    feedback.set_label(
                        "Registered for Firefox. Load the extension in Firefox or click Retry \
                         connection in the extension popup.",
                    );
                    feedback.set_visible(true);
                    ctx.toast("Firefox native host registered");
                }
                Err(msg) => {
                    id_error.set(&msg);
                }
            }
        });
    }

    content.append(&pair_group);
    content.append(&feedback_label);
    content.append(&actions);

    let dialog = dialog_shell("Browser extension setup", 520, &content);

    // Poll live extension connection status while the dialog is open, stopping
    // automatically once the dialog is closed so no closures or widgets leak.
    let dialog_weak = dialog.downgrade();
    let row_weak = status_row.downgrade();
    let icon_weak = status_icon.downgrade();
    let ctx_poll = ctx.clone();
    glib::timeout_add_local(Duration::from_secs(1), move || {
        let (Some(_dialog), Some(row), Some(icon)) = (
            dialog_weak.upgrade(),
            row_weak.upgrade(),
            icon_weak.upgrade(),
        ) else {
            return glib::ControlFlow::Break;
        };
        let ext = ctx_poll
            .store
            .status()
            .map(|s| s.extension.clone())
            .unwrap_or_default();
        let (icon_name, title, subtitle) = format_live_status(&ext);
        icon.set_icon_name(Some(icon_name));
        row.set_title(&glib_escape(&title));
        row.set_subtitle(&glib_escape(&subtitle));
        glib::ControlFlow::Continue
    });

    present_dialog_with_focus(&dialog, &ctx.window, Some(&open_folder_btn));
}

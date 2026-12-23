//! Offline and loading pages plus OS-specific service troubleshooting copy.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;

use super::ctx::Ctx;
use crate::block_actions::{OfflineCategory, classify_offline_error};
use crate::util::AsyncFocusGuard;

#[cfg(not(windows))]
pub(super) const START_SERVICE: &str = "sudo systemctl enable --now deepwork";
#[cfg(not(windows))]
const OFFLINE_HELP: &str = "Blocking is done by a small background service that runs with \
    administrator rights. Install it with <b>./install.sh</b> from the DeepWork folder, or start \
    it with:";
#[cfg(not(windows))]
const PERMISSION_HELP: &str = "Only the user who installed DeepWork and administrators may \
    control it. Add your user ID (<b>id -u</b>) to <b>allowed_users</b> in \
    <b>/etc/deepwork/config.json</b>, then restart the service:";
#[cfg(not(windows))]
pub(super) const PERMISSION_CMD: &str = "sudo systemctl restart deepwork";

#[cfg(windows)]
pub(super) const START_SERVICE: &str = "sc start DeepWork";
#[cfg(windows)]
const OFFLINE_HELP: &str = "Blocking is done by a small background service that runs with \
    administrator rights. If DeepWork was installed, start the <b>DeepWork</b> service in \
    <i>Services</i>, or from an administrator terminal with:";
#[cfg(windows)]
const PERMISSION_HELP: &str = "Only the user who installed DeepWork and administrators may \
    control it. In an administrator terminal, allow your user SID (from <b>whoami /user</b>) \
    and restart the service:";
#[cfg(windows)]
pub(super) const PERMISSION_CMD: &str =
    "deepwork-daemon --allow-user <SID> && sc stop DeepWork && sc start DeepWork";

const PIPE_SPOOFED_HELP: &str = "A program took the name of the DeepWork service connection while \
    the service wasn't running, so the app won't talk to it. Your blocks are still enforced. \
    Restart the computer, and if that doesn't help, ask an administrator to look for it.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OfflinePresentation {
    pub(super) icon: &'static str,
    pub(super) title: &'static str,
    pub(super) description: String,
    pub(super) command: Option<&'static str>,
    pub(super) sidebar_label: &'static str,
    pub(super) alert_state: &'static str,
    pub(super) alert_message: &'static str,
    pub(super) retry_failed_toast: &'static str,
}

pub(super) fn offline_presentation(error: Option<&ClientError>) -> OfflinePresentation {
    match classify_offline_error(error) {
        OfflineCategory::ServiceNotRunning => OfflinePresentation {
            icon: "dw-shield-symbolic",
            title: "The DeepWork service isn't running",
            description: OFFLINE_HELP.to_string(),
            command: Some(START_SERVICE),
            sidebar_label: "Service not running",
            alert_state: "offline:not_running",
            alert_message: "The DeepWork service isn't running.",
            retry_failed_toast: "Still can't connect: the DeepWork service isn't running.",
        },
        OfflineCategory::PermissionDenied => OfflinePresentation {
            icon: "changes-prevent-symbolic",
            title: "Access to the DeepWork service was denied",
            description: format!(
                "Your account does not have permission to connect to the DeepWork service. \
                 {PERMISSION_HELP}"
            ),
            command: Some(PERMISSION_CMD),
            sidebar_label: "Access denied",
            alert_state: "offline:permission_denied",
            alert_message: "Access to the DeepWork service was denied.",
            retry_failed_toast: "Still can't connect: access to the DeepWork service was denied.",
        },
        OfflineCategory::PipeSpoofed => OfflinePresentation {
            icon: "dialog-warning-symbolic",
            title: "Security warning: unexpected service owner",
            description: PIPE_SPOOFED_HELP.to_string(),
            command: None,
            sidebar_label: "Security warning",
            alert_state: "offline:spoofed_service",
            alert_message: "Security warning: another program is posing as the DeepWork service.",
            retry_failed_toast: "Still can't connect: another program is posing as the DeepWork \
                service.",
        },
        OfflineCategory::Protocol(_) => OfflinePresentation {
            icon: "dialog-error-symbolic",
            title: "Couldn't understand the DeepWork service",
            description: "The app received an invalid or incompatible response from the service. \
                 Restart or update both the DeepWork app and the background service."
                .to_string(),
            command: None,
            sidebar_label: "Protocol error",
            alert_state: "offline:protocol",
            alert_message: "Couldn't understand the response from the DeepWork service.",
            retry_failed_toast: "Still can't connect: invalid response from the DeepWork \
                service.",
        },
        OfflineCategory::Unavailable(_) => unavailable_presentation(error),
    }
}

fn unavailable_presentation(error: Option<&ClientError>) -> OfflinePresentation {
    let description = match error {
        Some(ClientError::Refused { message, .. }) if !message.trim().is_empty() => {
            crate::util::glib_escape(message.trim())
        }
        _ => "The DeepWork service is currently unavailable. Try again in a moment, or \
             check that the service is running properly."
            .to_string(),
    };
    OfflinePresentation {
        icon: "dialog-error-symbolic",
        title: "Can't reach the DeepWork service",
        description,
        command: None,
        sidebar_label: "Service unavailable",
        alert_state: "offline:unavailable",
        alert_message: "Can't reach the DeepWork service.",
        retry_failed_toast: "Still can't reach the DeepWork service.",
    }
}

#[derive(Clone)]
pub(super) struct OfflinePage {
    pub(super) root: gtk::Widget,
    pub(super) retry_btn: gtk::Button,
    status_page: adw::StatusPage,
    cmd_row: gtk::Box,
    cmd: gtk::Label,
    retry_status: gtk::Label,
}

impl OfflinePage {
    pub(super) fn apply(&self, presentation: &OfflinePresentation) {
        self.status_page.set_icon_name(Some(presentation.icon));
        self.status_page.set_title(presentation.title);
        self.status_page
            .set_description(Some(&presentation.description));
        if let Some(command) = presentation.command {
            self.cmd.set_label(command);
            self.cmd_row.set_visible(true);
        } else {
            self.cmd.set_label("");
            self.cmd_row.set_visible(false);
        }
    }

    pub(super) fn clear_retry_status(&self) {
        self.retry_status.set_visible(false);
        self.retry_status.set_label("");
    }
}

pub(super) fn offline_page(ctx: &Rc<Ctx>) -> OfflinePage {
    let retry = gtk::Button::builder()
        .label("Try again")
        .halign(gtk::Align::Center)
        .build();
    retry.add_css_class("pill");
    retry.add_css_class("suggested-action");
    let copy_diag = gtk::Button::builder()
        .label("Copy diagnostics")
        .halign(gtk::Align::Center)
        .build();
    copy_diag.add_css_class("pill");
    let cmd = gtk::Label::builder()
        .label(START_SERVICE)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["monospace", "card"])
        .build();
    cmd.set_margin_start(8);
    let copy_cmd = gtk::Button::builder()
        .label("Copy command")
        .valign(gtk::Align::Center)
        .build();
    {
        let ctx = ctx.clone();
        let cmd = cmd.clone();
        copy_cmd.connect_clicked(move |_| {
            let text = cmd.label();
            if !text.is_empty() {
                gtk::prelude::WidgetExt::display(&ctx.window)
                    .clipboard()
                    .set_text(text.as_str());
                ctx.toast("Command copied to clipboard");
            }
        });
    }
    let cmd_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::Center)
        .margin_bottom(12)
        .build();
    cmd_row.append(&cmd);
    cmd_row.append(&copy_cmd);
    {
        let ctx = ctx.clone();
        copy_diag.connect_clicked(move |_| {
            let status = ctx.store.status();
            let caps = ctx.store.capabilities();
            let err = ctx.store.error();
            let report = deepwork_core::diagnostics::format_diagnostics(
                status.as_deref(),
                &caps,
                err.as_ref(),
                deepwork_core::VERSION,
            );
            gtk::prelude::WidgetExt::display(&ctx.window)
                .clipboard()
                .set_text(&report);
            ctx.toast("Diagnostics copied to clipboard");
        });
    }
    let retry_status = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["caption", "muted-text"])
        .visible(false)
        .build();
    let guide = gtk::LinkButton::builder()
        .uri(crate::TROUBLESHOOTING_URL)
        .label("Troubleshooting guide")
        .halign(gtk::Align::Center)
        .build();
    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();
    inner.append(&cmd_row);
    inner.append(&retry);
    inner.append(&copy_diag);
    inner.append(&retry_status);
    inner.append(&guide);
    let initial = offline_presentation(None);
    let status = adw::StatusPage::builder()
        .icon_name(initial.icon)
        .title(initial.title)
        .description(&initial.description)
        .child(&inner)
        .vexpand(true)
        .build();
    connect_retry_button(ctx, &retry, &retry_status);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&status));
    OfflinePage {
        root: tv.upcast(),
        retry_btn: retry,
        status_page: status,
        cmd_row,
        cmd,
        retry_status,
    }
}

fn connect_retry_button(ctx: &Rc<Ctx>, retry: &gtk::Button, retry_status: &gtk::Label) {
    let ctx = ctx.clone();
    let retry_status = retry_status.clone();
    retry.connect_clicked(move |btn| {
        let focus_guard = AsyncFocusGuard::capture(btn);
        btn.set_sensitive(false);
        let btn = btn.clone();
        let ctx = ctx.clone();
        let store = ctx.store.clone();
        let retry_status = retry_status.clone();
        store.refresh_then(move || {
            handle_retry_result(&ctx, &btn, &retry_status, &focus_guard);
        });
    });
}

fn handle_retry_result(
    ctx: &Ctx,
    btn: &gtk::Button,
    retry_status: &gtk::Label,
    focus_guard: &AsyncFocusGuard,
) {
    btn.set_sensitive(true);
    if !ctx.store.online() {
        let err = ctx.store.error();
        let msg = offline_presentation(err.as_ref()).retry_failed_toast;
        retry_status.set_label(msg);
        retry_status.set_visible(true);
        ctx.toast_error(msg);
        focus_guard.restore();
    } else {
        retry_status.set_visible(false);
        retry_status.set_label("");
    }
}

pub(super) fn loading_page() -> gtk::Widget {
    let spinner = adw::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .halign(gtk::Align::Center)
        .build();
    let label = gtk::Label::builder()
        .label("Connecting to DeepWork service…")
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["muted-text"])
        .build();
    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .vexpand(true)
        .build();
    inner.append(&spinner);
    inner.append(&label);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&inner));
    tv.upcast()
}

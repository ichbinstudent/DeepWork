//! Main window: sidebar navigation, pages, toasts and the offline screen.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::{self, ClientError};
use deepwork_core::protocol::{Capabilities, StateRecoveryOutcome, StateRecoveryStatus, Status};
use gtk::gio;

use crate::a11y;
use crate::announce::Announcer;
use crate::block_actions::{OfflineCategory, classify_offline_error};
use crate::pages;
use crate::store::Store;
use crate::util::{AsyncFocusGuard, decorative_icon};

type GoTo = Box<dyn Fn(&str)>;
pub type DiscardAction = Rc<dyn Fn()>;
pub type ConfirmDiscardFn = Rc<dyn Fn(DiscardAction)>;

/// Focus target captured before pushing the block editor so popping restores
/// keyboard focus cleanly to the originating list row or trigger control.
#[derive(Clone, Default)]
pub struct EditorReturnTarget {
    pub block_id: Option<String>,
    pub row_index: i32,
    pub trigger: Option<gtk::glib::WeakRef<gtk::Widget>>,
}

/// Identifies what an open block editor page is editing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorTarget {
    New,
    Draft,
    Block(String),
}

struct ActiveEditor {
    page: adw::NavigationPage,
    target: EditorTarget,
    focus: Rc<dyn Fn()>,
}

struct EditorGuard {
    page: adw::NavigationPage,
    is_dirty: Rc<dyn Fn() -> bool>,
    confirm_discard: ConfirmDiscardFn,
}

/// Everything pages need to talk to each other.
pub struct Ctx {
    pub store: Rc<Store>,
    pub window: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    /// Navigation stack of the "Focus" page (the block editor is pushed here).
    pub blocks_nav: adw::NavigationView,
    /// Fires when the window gets narrow, so pages can adapt.
    pub narrow: adw::Breakpoint,
    /// Fires when the window gets compact, so pages can tighten padding and stack layouts.
    pub compact: adw::Breakpoint,
    go_to: RefCell<Option<GoTo>>,
    current_page: RefCell<String>,
    editor_return_target: RefCell<Option<EditorReturnTarget>>,
    announcer: RefCell<Announcer>,
    editor_guards: RefCell<Vec<EditorGuard>>,
    active_editor: RefCell<Option<ActiveEditor>>,
}

impl Ctx {
    pub fn toast(&self, msg: &str) {
        let t = adw::Toast::new(msg);
        t.set_timeout(4);
        self.toasts.add_toast(t);
    }

    /// Announce a status message immediately to assistive technologies without
    /// moving keyboard focus.
    pub fn announce(&self, message: &str, priority: gtk::AccessibleAnnouncementPriority) {
        crate::announce::announce_widget(&self.window, message, priority);
    }

    /// Announce a polled state transition for `key` when `state` changes.
    ///
    /// The first observation of `key` is recorded silently to avoid startup
    /// bursts. Returns true if an announcement was emitted.
    pub fn announce_change(
        &self,
        key: &'static str,
        state: &str,
        message: Option<&str>,
        priority: gtk::AccessibleAnnouncementPriority,
    ) -> bool {
        if self.announcer.borrow_mut().check_change(key, state, false)
            && let Some(msg) = message
            && !msg.trim().is_empty()
        {
            self.announce(msg, priority);
            return true;
        }
        false
    }

    /// Announce an urgent alert for `key` when `state` changes, including on
    /// the first observation (e.g. service offline or version mismatch at
    /// startup). Returns true if an announcement was emitted.
    pub fn announce_alert(
        &self,
        key: &'static str,
        state: &str,
        message: Option<&str>,
        priority: gtk::AccessibleAnnouncementPriority,
    ) -> bool {
        if self.announcer.borrow_mut().check_change(key, state, true)
            && let Some(msg) = message
            && !msg.trim().is_empty()
        {
            self.announce(msg, priority);
            return true;
        }
        false
    }

    /// Update the recorded state for `key` without speaking an announcement.
    pub fn record_announcement_state(&self, key: &'static str, state: &str) {
        self.announcer.borrow_mut().record(key, state);
    }

    /// Clear the recorded state for `key` so a reopened dialog announces fresh transitions.
    pub fn clear_announcement_state(&self, key: &'static str) {
        self.announcer.borrow_mut().clear(key);
    }

    /// Return whether `key` has recorded announcement state.
    #[cfg(test)]
    pub fn has_announcement_state(&self, key: &str) -> bool {
        self.announcer.borrow().has_key(key)
    }

    /// Run a daemon request on the background worker, refresh state, show any
    /// error as a toast, and run `on_done` on the GTK main thread.
    pub fn act<T: Send + 'static>(
        self: &Rc<Self>,
        op: impl FnOnce(&client::Client) -> client::Result<T> + Send + 'static,
        on_done: impl FnOnce(Option<T>) + 'static,
    ) {
        let ctx = self.clone();
        self.store.run_and_refresh(op, move |r| match r {
            Ok(v) => on_done(Some(v)),
            Err(e) => {
                ctx.toast(&crate::util::log_and_format_client_error(&e));
                on_done(None);
            }
        });
    }

    /// Switch to a sidebar page by name.
    pub fn go(&self, page: &str) {
        if let Some(f) = self.go_to.borrow().as_ref() {
            f(page);
        }
    }

    /// Name of the currently active sidebar page.
    pub fn current_page(&self) -> String {
        self.current_page.borrow().clone()
    }

    /// Record the focus target to restore when the block editor closes.
    pub fn set_editor_return_target(&self, target: Option<EditorReturnTarget>) {
        *self.editor_return_target.borrow_mut() = target;
    }

    /// Take and clear the recorded editor return focus target.
    pub fn take_editor_return_target(&self) -> Option<EditorReturnTarget> {
        self.editor_return_target.borrow_mut().take()
    }

    /// Update the preferred block ID on the recorded editor return focus target.
    pub fn set_editor_return_block_id(&self, block_id: Option<String>) {
        let mut slot = self.editor_return_target.borrow_mut();
        match slot.as_mut() {
            Some(target) => target.block_id = block_id,
            None => {
                *slot = Some(EditorReturnTarget {
                    block_id,
                    row_index: 0,
                    trigger: None,
                });
            }
        }
    }

    /// Record the currently active editor page, its target, and a focus callback.
    pub fn set_active_editor(
        &self,
        page: &adw::NavigationPage,
        target: EditorTarget,
        focus: Rc<dyn Fn()>,
    ) {
        *self.active_editor.borrow_mut() = Some(ActiveEditor {
            page: page.clone(),
            target,
            focus,
        });
    }

    /// Return the target of the currently active editor page, if any.
    pub fn active_editor_target(&self) -> Option<EditorTarget> {
        self.active_editor
            .borrow()
            .as_ref()
            .map(|e| e.target.clone())
    }

    /// Returns true if an editor page is currently open on `blocks_nav`.
    pub fn has_active_editor(&self) -> bool {
        self.active_editor.borrow().is_some()
            || self
                .blocks_nav
                .visible_page()
                .and_then(|p| p.tag())
                .as_deref()
                != Some("list")
    }

    /// Switch to the Focus view and focus the currently active editor.
    pub fn focus_active_editor(&self) {
        let focus = self
            .active_editor
            .borrow()
            .as_ref()
            .map(|e| e.focus.clone());
        if self.current_page() != "focus" {
            self.go("focus");
        }
        if let Some(focus) = focus {
            focus();
        }
    }

    /// Register a dirty-state guard for an open editor page.
    pub fn register_editor_guard(
        &self,
        page: &adw::NavigationPage,
        is_dirty: Rc<dyn Fn() -> bool>,
        confirm_discard: ConfirmDiscardFn,
    ) {
        let mut guards = self.editor_guards.borrow_mut();
        guards.retain(|g| g.page != *page);
        guards.push(EditorGuard {
            page: page.clone(),
            is_dirty,
            confirm_discard,
        });
    }

    /// Returns true if any open editor page currently has unsaved changes.
    pub fn has_unsaved_editor_changes(&self) -> bool {
        let guards: Vec<_> = self
            .editor_guards
            .borrow()
            .iter()
            .map(|g| g.is_dirty.clone())
            .collect();
        guards.into_iter().any(|is_dirty| is_dirty())
    }

    /// If an open editor has unsaved changes, prompt to confirm discarding them
    /// before invoking `on_discard`; otherwise run `on_discard` immediately.
    pub fn confirm_discard_editor(&self, on_discard: DiscardAction) {
        let confirm = {
            let guards = self.editor_guards.borrow();
            guards
                .iter()
                .rev()
                .find(|g| (g.is_dirty)())
                .map(|g| g.confirm_discard.clone())
        };
        if let Some(confirm) = confirm {
            confirm(on_discard);
        } else {
            on_discard();
        }
    }
}

struct NavItem {
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    action: &'static str,
}

const NAV: &[NavItem] = &[
    NavItem {
        name: "focus",
        title: "Focus",
        icon: "dw-focus-symbolic",
        action: "nav-focus",
    },
    NavItem {
        name: "freeze",
        title: "Freeze",
        icon: "weather-snow-symbolic",
        action: "nav-freeze",
    },
    NavItem {
        name: "stats",
        title: "Statistics",
        icon: "dw-chart-symbolic",
        action: "nav-stats",
    },
    NavItem {
        name: "settings",
        title: "Settings",
        icon: "emblem-system-symbolic",
        action: "nav-settings",
    },
];

fn sidebar_row(item: &NavItem) -> gtk::ListBoxRow {
    let b = gtk::Box::builder()
        .spacing(12)
        .margin_top(2)
        .margin_bottom(2)
        .build();
    b.append(&decorative_icon(item.icon));
    b.append(&gtk::Label::builder().label(item.title).xalign(0.0).build());
    gtk::ListBoxRow::builder().child(&b).name(item.name).build()
}

fn page_visible(name: &str, caps: &Capabilities, _status: Option<&Status>) -> bool {
    match name {
        "freeze" => caps.freeze,
        _ => NAV.iter().any(|i| i.name == name),
    }
}

fn resolve_page(name: &str, caps: &Capabilities, status: Option<&Status>) -> &'static NavItem {
    match NAV.iter().find(|i| i.name == name) {
        Some(item) if page_visible(item.name, caps, status) => item,
        _ => &NAV[0],
    }
}

fn navigate_to(
    list: &gtk::ListBox,
    stack: &gtk::Stack,
    content: &adw::NavigationPage,
    split: &adw::NavigationSplitView,
    store: &Store,
    current_page: &RefCell<String>,
    name: &str,
) {
    let caps = store.capabilities();
    let status = store.status();
    let mut item = resolve_page(name, &caps, status.as_deref());
    let mut target_row = None;
    let mut i = 0;
    while let Some(row) = list.row_at_index(i) {
        if row.widget_name() == item.name {
            if row.get_visible() {
                target_row = Some(row);
            } else {
                item = &NAV[0];
            }
            break;
        }
        i += 1;
    }
    if target_row.is_none() {
        let mut j = 0;
        while let Some(row) = list.row_at_index(j) {
            if row.widget_name() == item.name {
                target_row = Some(row);
                break;
            }
            j += 1;
        }
    }
    *current_page.borrow_mut() = item.name.to_string();
    if let Some(row) = target_row {
        list.select_row(Some(&row));
    }
    stack.set_visible_child_name(item.name);
    content.set_title(item.title);
    split.set_show_content(true);
}

#[cfg(not(windows))]
const START_SERVICE: &str = "sudo systemctl enable --now deepwork";
#[cfg(not(windows))]
const OFFLINE_HELP: &str = "Blocking is done by a small background service that runs with \
    administrator rights. Install it with <b>./install.sh</b> from the DeepWork folder, or start \
    it with:";
#[cfg(not(windows))]
const PERMISSION_HELP: &str = "Only the user who installed DeepWork and administrators may \
    control it. Add your user ID (<b>id -u</b>) to <b>allowed_users</b> in \
    <b>/etc/deepwork/config.json</b>, then restart the service:";
#[cfg(not(windows))]
const PERMISSION_CMD: &str = "sudo systemctl restart deepwork";

#[cfg(windows)]
const START_SERVICE: &str = "sc start DeepWork";
#[cfg(windows)]
const OFFLINE_HELP: &str = "Blocking is done by a small background service that runs with \
    administrator rights. If DeepWork was installed, start the <b>DeepWork</b> service in \
    <i>Services</i>, or from an administrator terminal with:";
#[cfg(windows)]
const PERMISSION_HELP: &str = "Only the user who installed DeepWork and administrators may \
    control it. In an administrator terminal, allow your user SID (from <b>whoami /user</b>) \
    and restart the service:";
#[cfg(windows)]
const PERMISSION_CMD: &str =
    "deepwork-daemon --allow-user <SID> && sc stop DeepWork && sc start DeepWork";

const PIPE_SPOOFED_HELP: &str = "A program took the name of the DeepWork service connection while \
    the service wasn't running, so the app won't talk to it. Your blocks are still enforced. \
    Restart the computer, and if that doesn't help, ask an administrator to look for it.";

#[derive(Debug, Clone, PartialEq, Eq)]
struct OfflinePresentation {
    icon: &'static str,
    title: &'static str,
    description: String,
    command: Option<&'static str>,
    sidebar_label: &'static str,
    alert_state: &'static str,
    alert_message: &'static str,
    retry_failed_toast: &'static str,
}

fn offline_presentation(error: Option<&ClientError>) -> OfflinePresentation {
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
        OfflineCategory::Unavailable(_) => {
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
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VersionMismatchBanner {
    title: String,
    show_quit_button: bool,
}

fn version_mismatch_banner(
    app_version: &str,
    service_version: &str,
) -> Option<VersionMismatchBanner> {
    if service_version.is_empty() || service_version == app_version {
        return None;
    }
    match deepwork_core::compare_versions(app_version, service_version) {
        Some(std::cmp::Ordering::Equal) => None,
        Some(std::cmp::Ordering::Less) => Some(VersionMismatchBanner {
            title: format!(
                "This app is version {app_version}, the DeepWork service is {service_version}. \
                 Quit and reopen the app after updating."
            ),
            show_quit_button: true,
        }),
        Some(std::cmp::Ordering::Greater) => Some(VersionMismatchBanner {
            title: format!(
                "This app is version {app_version}, the DeepWork service is {service_version}. \
                 Update or restart the DeepWork service."
            ),
            show_quit_button: false,
        }),
        None => Some(VersionMismatchBanner {
            title: format!(
                "This app is version {app_version}, the DeepWork service is {service_version}. \
                 Restart or update both the app and the service so their versions match."
            ),
            show_quit_button: false,
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StateRecoveryBanner {
    title: String,
    alert_state: String,
}

fn state_recovery_banner(recovery: Option<&StateRecoveryStatus>) -> Option<StateRecoveryBanner> {
    let recovery = recovery?;
    let mut title = if recovery.reason.trim().is_empty() {
        match recovery.outcome {
            StateRecoveryOutcome::RestoredFromBackup => {
                "DeepWork restored your previous backup after a state file problem.".to_string()
            }
            StateRecoveryOutcome::ResetToEmpty => {
                "DeepWork could not load your saved state and started without saved blocks."
                    .to_string()
            }
            StateRecoveryOutcome::Unknown => {
                "DeepWork recovered from a state file problem on startup.".to_string()
            }
        }
    } else {
        recovery.reason.trim().to_string()
    };
    if let Some(path) = recovery
        .corrupt_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        title.push_str(&format!(" Unreadable file saved at {path}."));
    }
    let alert_state = format!(
        "recovery:{:?}:{}:{}",
        recovery.outcome,
        recovery.reason.trim(),
        recovery.corrupt_path.as_deref().unwrap_or("")
    );
    Some(StateRecoveryBanner { title, alert_state })
}

#[derive(Clone)]
struct OfflinePage {
    root: gtk::Widget,
    retry_btn: gtk::Button,
    status_page: adw::StatusPage,
    cmd: gtk::Label,
    retry_status: gtk::Label,
}

impl OfflinePage {
    fn apply(&self, presentation: &OfflinePresentation) {
        self.status_page.set_icon_name(Some(presentation.icon));
        self.status_page.set_title(presentation.title);
        self.status_page
            .set_description(Some(&presentation.description));
        if let Some(command) = presentation.command {
            self.cmd.set_label(command);
            self.cmd.set_visible(true);
        } else {
            self.cmd.set_visible(false);
        }
    }

    fn clear_retry_status(&self) {
        self.retry_status.set_visible(false);
        self.retry_status.set_label("");
    }
}

fn offline_page(ctx: &Rc<Ctx>) -> OfflinePage {
    let retry = gtk::Button::builder()
        .label("Try again")
        .halign(gtk::Align::Center)
        .build();
    retry.add_css_class("pill");
    retry.add_css_class("suggested-action");
    let cmd = gtk::Label::builder()
        .label(START_SERVICE)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["monospace", "card"])
        .margin_bottom(12)
        .build();
    cmd.set_margin_start(8);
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
    inner.append(&cmd);
    inner.append(&retry);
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
    {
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
                btn.set_sensitive(true);
                if !ctx.store.online() {
                    let err = ctx.store.error();
                    let msg = offline_presentation(err.as_ref()).retry_failed_toast;
                    retry_status.set_label(msg);
                    retry_status.set_visible(true);
                    ctx.toast(msg);
                    ctx.announce(msg, gtk::AccessibleAnnouncementPriority::High);
                    focus_guard.restore();
                } else {
                    retry_status.set_visible(false);
                    retry_status.set_label("");
                }
            });
        });
    }
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&status));
    OfflinePage {
        root: tv.upcast(),
        retry_btn: retry,
        status_page: status,
        cmd,
        retry_status,
    }
}

fn loading_page() -> gtk::Widget {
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

/// Build the main window. When `keep_running` is true, closing the window only
/// hides it (the app lives on in the tray).
pub fn build(
    app: &adw::Application,
    store: Rc<Store>,
    keep_running: Rc<std::cell::Cell<bool>>,
) -> Rc<Ctx> {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("DeepWork")
        .default_width(1060)
        .default_height(760)
        .width_request(320)
        .height_request(480)
        .build();
    let toasts = adw::ToastOverlay::new();
    let narrow = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 720sp").expect("condition"),
    );
    let compact = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 480sp").expect("condition"),
    );
    {
        let win_apply = window.clone();
        compact.connect_apply(move |_| win_apply.add_css_class("compact"));
        let win_unapply = window.clone();
        compact.connect_unapply(move |_| win_unapply.remove_css_class("compact"));
    }
    window.add_breakpoint(narrow.clone());
    window.add_breakpoint(compact.clone());

    let ctx = Rc::new(Ctx {
        store: store.clone(),
        window: window.clone(),
        toasts: toasts.clone(),
        blocks_nav: adw::NavigationView::new(),
        narrow: narrow.clone(),
        compact: compact.clone(),
        go_to: RefCell::new(None),
        current_page: RefCell::new(NAV[0].name.to_string()),
        editor_return_target: RefCell::new(None),
        announcer: RefCell::new(Announcer::new()),
        editor_guards: RefCell::new(Vec::new()),
        active_editor: RefCell::new(None),
    });
    {
        let ctx_pop = Rc::downgrade(&ctx);
        ctx.blocks_nav.connect_popped(move |nav, popped| {
            if let Some(ctx) = ctx_pop.upgrade() {
                ctx.editor_guards.borrow_mut().retain(|g| g.page != *popped);
                let mut active = ctx.active_editor.borrow_mut();
                let popped_active = active.as_ref().is_some_and(|e| e.page == *popped);
                let back_to_list =
                    nav.visible_page().and_then(|p| p.tag()).as_deref() == Some("list");
                if popped_active || back_to_list {
                    *active = None;
                }
            }
        });
    }

    // ---------------------------------------------------------------- content
    // Not homogeneous: the window's minimum size follows the visible page only.
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    stack.add_named(&pages::dashboard::build(&ctx), Some("focus"));
    stack.add_named(&pages::freeze::build(&ctx), Some("freeze"));
    stack.add_named(&pages::stats::build(&ctx), Some("stats"));
    stack.add_named(&pages::settings::build(&ctx), Some("settings"));
    let content = adw::NavigationPage::builder()
        .title("Focus")
        .child(&stack)
        .build();

    // ---------------------------------------------------------------- sidebar
    let list = gtk::ListBox::new();
    list.set_activate_on_single_click(true);
    list.add_css_class("navigation-sidebar");
    for item in NAV {
        list.append(&sidebar_row(item));
    }
    let service_dot = gtk::Box::builder().valign(gtk::Align::Center).build();
    service_dot.add_css_class("status-dot");
    let service_label = gtk::Label::builder().xalign(0.0).wrap(true).build();
    let service = a11y::status_region(10, "Service status");
    service.add_css_class("service-status");
    service.append(&service_dot);
    service.append(&service_label);

    let menu = gio::Menu::new();
    menu.append(Some("Blocking limits"), Some("app.blocking-limits"));
    menu.append(Some("About DeepWork"), Some("app.about"));
    menu.append(Some("Quit"), Some("app.quit"));
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Main menu")
        .menu_model(&menu)
        .primary(true)
        .build();
    a11y::set_label(&menu_btn, "Main menu");
    let side_header = adw::HeaderBar::new();
    side_header.pack_end(&menu_btn);
    let side_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    side_box.append(&a11y::navigation_landmark(&scroller, "Primary navigation"));
    side_box.append(&service);
    let side_tv = adw::ToolbarView::new();
    side_tv.add_top_bar(&side_header);
    side_tv.set_content(Some(&side_box));
    let sidebar = adw::NavigationPage::builder()
        .title("DeepWork")
        .child(&side_tv)
        .build();

    let split = adw::NavigationSplitView::builder()
        .sidebar(&sidebar)
        .content(&content)
        .min_sidebar_width(200.0)
        .max_sidebar_width(260.0)
        .build();
    narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
    compact.add_setter(&split, "collapsed", Some(&true.to_value()));

    {
        let stack = stack.clone();
        let content = content.clone();
        let split = split.clone();
        let ctx = ctx.clone();
        let store = store.clone();
        list.connect_row_activated(move |list, row| {
            navigate_to(
                list,
                &stack,
                &content,
                &split,
                &store,
                &ctx.current_page,
                row.widget_name().as_str(),
            );
        });
    }
    {
        let list = list.clone();
        let stack = stack.clone();
        let content = content.clone();
        let split = split.clone();
        let ctx_nav = ctx.clone();
        let store = store.clone();
        *ctx.go_to.borrow_mut() = Some(Box::new(move |name: &str| {
            navigate_to(
                &list,
                &stack,
                &content,
                &split,
                &store,
                &ctx_nav.current_page,
                name,
            );
        }));
    }
    navigate_to(
        &list,
        &stack,
        &content,
        &split,
        &store,
        &ctx.current_page,
        NAV[0].name,
    );

    // ---------------------------------------------------------------- shortcuts
    let mut actions = Vec::with_capacity(NAV.len() + 1);
    {
        let ctx = ctx.clone();
        actions.push(
            gio::ActionEntry::builder("new-block")
                .activate(move |_, _, _| {
                    if ctx.store.online() {
                        crate::editor::open(&ctx, None);
                    }
                })
                .build(),
        );
    }
    for item in NAV {
        let ctx = ctx.clone();
        let page = item.name;
        actions.push(
            gio::ActionEntry::builder(item.action)
                .activate(move |_, _, _| {
                    if !ctx.store.online() {
                        return;
                    }
                    let caps = ctx.store.capabilities();
                    let status = ctx.store.status();
                    if !page_visible(page, &caps, status.as_deref()) {
                        return;
                    }
                    ctx.go(page);
                })
                .build(),
        );
    }
    window.add_action_entries(actions);

    // ---------------------------------------------------------------- online / offline
    let top = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    let offline = offline_page(&ctx);
    top.add_named(&loading_page(), Some("loading"));
    top.add_named(&split, Some("main"));
    top.add_named(&offline.root, Some("offline"));
    // App and service from different versions (e.g. the app was open during
    // an update): it works, but newer features may be missing.
    let mismatch = adw::Banner::builder().build();
    {
        let window = window.clone();
        mismatch.connect_button_clicked(move |_| {
            if let Some(app) = window.application() {
                app.activate_action("quit", None);
            }
        });
    }
    let recovery_banner = adw::Banner::builder()
        .name("state-recovery-banner")
        .button_label("Dismiss")
        .use_markup(false)
        .build();
    {
        let ctx = ctx.clone();
        recovery_banner.connect_button_clicked(move |_| {
            ctx.act(|client| client.dismiss_state_recovery(), |_| {});
        });
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&mismatch);
    column.append(&recovery_banner);
    column.append(&top);
    top.set_vexpand(true);
    toasts.set_child(Some(&column));
    window.set_content(Some(&toasts));

    let was_online = Cell::new(None::<bool>);
    let last_offline_error = RefCell::new(None::<String>);
    let update = {
        let ctx = ctx.clone();
        let store = store.clone();
        let top = top.clone();
        let list = list.clone();
        let stack = stack.clone();
        let content = content.clone();
        let split = split.clone();
        let mismatch = mismatch.clone();
        let recovery_banner = recovery_banner.clone();
        let offline = offline.clone();
        move || {
            if !store.loaded() {
                top.set_visible_child_name("loading");
                service_dot.remove_css_class("offline");
                service_label.set_label("Connecting…");
                return;
            }
            let online = store.online();
            let prev = was_online.replace(Some(online));
            let focus_in_offline =
                prev == Some(false) && online && crate::util::has_focus_within(&offline.root);
            top.set_visible_child_name(if online { "main" } else { "offline" });
            if !online && prev != Some(false) {
                offline.retry_btn.grab_focus();
            } else if focus_in_offline && let Some(row) = list.selected_row() {
                row.grab_focus();
            }
            if online {
                last_offline_error.borrow_mut().take();
                offline.clear_retry_status();
                ctx.announce_change(
                    "service",
                    "online",
                    Some("The DeepWork service is running."),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
                // Pages for features this OS doesn't have stay out of the way.
                let caps = store.capabilities();
                let s = store.status().unwrap();
                let mut i = 0;
                while let Some(row) = list.row_at_index(i) {
                    let visible = page_visible(row.widget_name().as_str(), &caps, Some(&s));
                    row.set_visible(visible);
                    i += 1;
                }
                if let Some(current) = stack.visible_child_name()
                    && !page_visible(current.as_str(), &caps, Some(&s))
                {
                    navigate_to(
                        &list,
                        &stack,
                        &content,
                        &split,
                        &store,
                        &ctx.current_page,
                        NAV[0].name,
                    );
                }
                let banner = version_mismatch_banner(deepwork_core::VERSION, &s.version);
                if let Some(banner) = &banner {
                    mismatch.set_title(&banner.title);
                    mismatch.set_button_label(banner.show_quit_button.then_some("Quit"));
                    ctx.announce_alert(
                        "mismatch",
                        &format!("mismatch:{}", s.version),
                        Some(&banner.title),
                        gtk::AccessibleAnnouncementPriority::High,
                    );
                } else {
                    ctx.record_announcement_state("mismatch", "ok");
                }
                mismatch.set_revealed(banner.is_some());
                let recovery = state_recovery_banner(s.state_recovery.as_ref());
                if let Some(banner) = &recovery {
                    recovery_banner.set_title(&banner.title);
                    ctx.announce_alert(
                        "state_recovery",
                        &banner.alert_state,
                        Some(&banner.title),
                        gtk::AccessibleAnnouncementPriority::High,
                    );
                } else {
                    ctx.record_announcement_state("state_recovery", "ok");
                }
                recovery_banner.set_revealed(recovery.is_some());
                let now = deepwork_core::now();
                let n = s.blocks.iter().filter(|b| b.enforcing).count();
                service_dot.remove_css_class("offline");
                service_label.set_label(&if s.frozen_until > now {
                    "Frozen".to_string()
                } else if n > 0 {
                    format!(
                        "Protecting you · {}",
                        crate::util::plural(n, "block", "blocks")
                    )
                } else {
                    "Service running".to_string()
                });
            } else {
                recovery_banner.set_revealed(false);
                let err = store.error();
                if let Some(ref e) = err
                    && !matches!(e, ClientError::Refused { .. })
                {
                    let detail = e.to_string();
                    let mut last = last_offline_error.borrow_mut();
                    if last.as_deref() != Some(detail.as_str()) {
                        eprintln!("deepwork: service offline: {detail}");
                        *last = Some(detail);
                    }
                } else {
                    last_offline_error.borrow_mut().take();
                }
                let presentation = offline_presentation(err.as_ref());
                offline.apply(&presentation);
                service_dot.add_css_class("offline");
                service_label.set_label(presentation.sidebar_label);
                ctx.announce_alert(
                    "service",
                    presentation.alert_state,
                    Some(presentation.alert_message),
                    gtk::AccessibleAnnouncementPriority::High,
                );
            }
        }
    };
    update();
    store.subscribe_ui(update);

    {
        let store = store.clone();
        window.connect_visible_notify(move |w| {
            store.set_ui_visible(w.is_visible());
        });
    }

    debug_hooks(&ctx);

    let allow_close = Rc::new(Cell::new(false));
    let ctx_close = ctx.clone();
    window.connect_close_request(move |w| {
        if keep_running.get() {
            w.set_visible(false);
            gtk::glib::Propagation::Stop
        } else if allow_close.get() {
            gtk::glib::Propagation::Proceed
        } else if ctx_close.has_unsaved_editor_changes() {
            let w = w.clone();
            let allow_close = allow_close.clone();
            ctx_close.confirm_discard_editor(Rc::new(move || {
                allow_close.set(true);
                w.close();
            }));
            gtk::glib::Propagation::Stop
        } else {
            gtk::glib::Propagation::Proceed
        }
    });
    ctx
}

/// Development aid: `DEEPWORK_DEBUG_PAGE=stats`, `DEEPWORK_DEBUG_OPEN=edit|start|unlock|apps|new`
/// and `DEEPWORK_DEBUG_SHOT=/path.png` render the window to a PNG and quit.
/// `DEEPWORK_DEBUG_FPS=1` redraws the window every frame for 3 seconds (about
/// what scrolling costs), prints the frame rate and quits.
/// Kept in release builds so CI can take screenshots of the real program.
fn debug_hooks(ctx: &Rc<Ctx>) {
    use gtk::glib;
    if std::env::var_os("DEEPWORK_DEBUG_FPS").is_some() {
        measure_frames(&ctx.window);
    }
    if let Some((w, h)) = std::env::var("DEEPWORK_DEBUG_SIZE").ok().and_then(|s| {
        let (w, h) = s.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    }) {
        ctx.window.set_default_size(w, h);
    }
    if let Ok(page) = std::env::var("DEEPWORK_DEBUG_PAGE") {
        ctx.go(&page);
    }
    let ctx2 = ctx.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
        let first = ctx2.store.status().and_then(|s| s.blocks.first().cloned());
        match (std::env::var("DEEPWORK_DEBUG_OPEN").as_deref(), first) {
            (Ok("new"), _) => crate::editor::open(&ctx2, None),
            (Ok("edit"), Some(b)) => crate::editor::open(&ctx2, Some(&b)),
            (Ok("start"), Some(b)) => crate::dialogs::start(&ctx2, &b, None),
            (Ok("stop"), Some(b)) => crate::dialogs::confirm_stop(&ctx2, &b),
            (Ok("unlock"), Some(b)) => crate::dialogs::unlock(&ctx2, &b),
            (Ok("apps"), _) => {
                let installed = crate::apps::installed();
                let running = crate::apps::running(&installed);
                for (kind, apps) in [("installed", &installed), ("running", &running)] {
                    let list: Vec<String> = apps
                        .iter()
                        .map(|a| format!("{} [{}]", a.name, a.detail))
                        .collect();
                    eprintln!("{kind} apps ({}): {}", list.len(), list.join("; "));
                }
                let chosen: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
                crate::dialogs::choose_app(
                    &ctx2,
                    &installed,
                    deepwork_core::model::AppMode::Block,
                    vec![],
                    vec![],
                    move |entry, active| {
                        let mut list = chosen.borrow_mut();
                        if active {
                            for r in &entry.rules {
                                if !list.iter().any(|x| x.eq_ignore_ascii_case(r)) {
                                    list.push(r.clone());
                                }
                            }
                        } else {
                            list.retain(|x| !entry.rules.iter().any(|r| x.eq_ignore_ascii_case(r)));
                        }
                        Ok(list.clone())
                    },
                );
            }
            (Ok("lists"), Some(b)) => {
                crate::dialogs::choose_lists(&ctx2, b.config.lists.clone(), vec![], |_| {})
            }
            (Ok("limits"), _) => crate::dialogs::blocking_limits(Some(&ctx2.window)),
            _ => {}
        }
    });
    if let Some(frac) = std::env::var("DEEPWORK_DEBUG_SCROLL")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
    {
        let win = ctx.window.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(1800), move || {
            fn walk(w: &gtk::Widget, frac: f64) {
                if let Some(sw) = w.downcast_ref::<gtk::ScrolledWindow>()
                    && sw.is_mapped()
                {
                    let a = sw.vadjustment();
                    a.set_value((a.upper() - a.page_size()) * frac);
                }
                let mut c = w.first_child();
                while let Some(ch) = c {
                    walk(&ch, frac);
                    c = ch.next_sibling();
                }
            }
            walk(win.upcast_ref(), frac);
        });
    }
    let Ok(path) = std::env::var("DEEPWORK_DEBUG_SHOT") else {
        return;
    };
    // Headless backends don't tick the frame clock, so animations would never finish.
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    let win = ctx.window.clone();
    let started = std::time::Instant::now();
    glib::timeout_add_local_once(DEBUG_SHOT_INITIAL_DELAY, move || {
        if try_debug_shot(&win, &path, started) == glib::ControlFlow::Continue {
            glib::timeout_add_local(DEBUG_SHOT_POLL_INTERVAL, move || {
                try_debug_shot(&win, &path, started)
            });
        }
    });
}

const DEBUG_SHOT_INITIAL_DELAY: std::time::Duration = std::time::Duration::from_millis(2500);
const DEBUG_SHOT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);
const DEBUG_SHOT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DebugShotProbe {
    width: i32,
    height: i32,
    has_node: bool,
    has_renderer: bool,
}

impl DebugShotProbe {
    fn is_ready(self) -> bool {
        self.width > 0 && self.height > 0 && self.has_node && self.has_renderer
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DebugShotAction {
    Capture,
    Retry,
    Timeout,
}

fn decide_debug_shot(
    probe: DebugShotProbe,
    elapsed: std::time::Duration,
    deadline: std::time::Duration,
) -> DebugShotAction {
    if probe.is_ready() {
        DebugShotAction::Capture
    } else if elapsed >= deadline {
        DebugShotAction::Timeout
    } else {
        DebugShotAction::Retry
    }
}

fn try_debug_shot(
    win: &adw::ApplicationWindow,
    path: &str,
    started: std::time::Instant,
) -> gtk::glib::ControlFlow {
    let target: gtk::Widget = win.clone().upcast();
    let (w, h) = (target.width(), target.height());
    let node = if w > 0 && h > 0 {
        let paintable = gtk::WidgetPaintable::new(Some(&target));
        let snap = gtk::Snapshot::new();
        paintable.snapshot(&snap, w as f64, h as f64);
        snap.to_node()
    } else {
        None
    };
    let renderer = win.renderer();
    let probe = DebugShotProbe {
        width: w,
        height: h,
        has_node: node.is_some(),
        has_renderer: renderer.is_some(),
    };
    let elapsed = started.elapsed();

    match decide_debug_shot(probe, elapsed, DEBUG_SHOT_DEADLINE) {
        DebugShotAction::Capture => {
            eprintln!("debug shot: {} {w}x{h}", target.type_().name());
            if let (Some(node), Some(renderer)) = (node, renderer) {
                let tex = renderer.render_texture(&node, None);
                if let Err(e) = tex.save_to_png(path) {
                    eprintln!("debug shot: save failed: {e}");
                    std::process::exit(1);
                }
            }
            if let Some(app) = win.application() {
                app.quit();
            }
            gtk::glib::ControlFlow::Break
        }
        DebugShotAction::Retry => gtk::glib::ControlFlow::Continue,
        DebugShotAction::Timeout => {
            eprintln!(
                "debug shot: timed out after {:.2}s ({} {}x{}, node={}, renderer={})",
                elapsed.as_secs_f64(),
                target.type_().name(),
                probe.width,
                probe.height,
                probe.has_node,
                probe.has_renderer,
            );
            std::process::exit(1);
        }
    }
}

/// Count frames while redrawing the whole window each one, then report the
/// rate, the average and the longest gap between frames, and the renderer.
fn measure_frames(window: &adw::ApplicationWindow) {
    use std::cell::Cell;
    let first = Cell::new(None::<i64>);
    let last = Cell::new(0i64);
    let frames = Cell::new(0u32);
    let longest = Cell::new(0i64);
    window.add_tick_callback(move |w, clock| {
        let t = clock.frame_time(); // microseconds
        w.queue_draw();
        let Some(start) = first.get() else {
            // Skip the first second: start-up isn't what we measure.
            first.set(Some(t + 1_000_000));
            last.set(t);
            return gtk::glib::ControlFlow::Continue;
        };
        if t >= start {
            frames.set(frames.get() + 1);
            longest.set(longest.get().max(t - last.get()));
        }
        last.set(t);
        let elapsed = t - start;
        if elapsed >= 3_000_000 {
            let n = frames.get().max(1);
            let renderer = w
                .renderer()
                .map(|r| r.type_().name().to_string())
                .unwrap_or_default();
            eprintln!(
                "fps: {:.1} frames/s, gaps {:.1} ms on average, {:.1} ms at most, refresh {:.1} Hz, {renderer}",
                n as f64 / (elapsed as f64 / 1e6),
                elapsed as f64 / 1e3 / n as f64,
                longest.get() as f64 / 1e3,
                match clock.refresh_info(t).0 {
                    0 => 0.0,
                    interval => 1e6 / interval as f64,
                },
            );
            if let Some(app) = w.application() {
                app.quit();
            }
            return gtk::glib::ControlFlow::Break;
        }
        gtk::glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests;

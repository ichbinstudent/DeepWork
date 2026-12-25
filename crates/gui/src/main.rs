//! DeepWork — GTK4/libadwaita front-end.

// No console window behind the app on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod a11y;
mod announce;
mod apps;
mod audio;
mod backup;
mod block_actions;
mod dialogs;
mod dnd;
mod editor;
mod hooks;
mod hotkeys;
mod mini_timer;
mod pages;
mod platform;
mod prefs;
mod queued_sessions;
mod starters;
mod store;
mod theme;
mod util;
mod widgets;
mod window;

use std::cell::{Cell, RefCell};
#[cfg(not(windows))]
use std::collections::HashMap;
use std::rc::Rc;
#[cfg(any(not(windows), test))]
use std::time::{Duration, Instant};

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::protocol::ErrorCode;
use gtk::{gdk, gio, glib};

use crate::audio::AudioController;
use crate::dnd::DndController;
use crate::hotkeys::HotkeyController;
use crate::mini_timer::{MiniTimer, MiniTimerCallbacks};
use crate::platform::hotkey_model::{HotkeyTarget, resolve_hotkey_target};
use crate::platform::tray::Tray;
use crate::platform::{Action, NotificationUrgency};
use crate::store::Store;
use crate::window::Ctx;

pub const APP_ID: &str = "io.github.ichbinstudent.DeepWork";
pub const REPO_URL: &str = "https://github.com/ichbinstudent/DeepWork";
pub const TROUBLESHOOTING_URL: &str =
    "https://github.com/ichbinstudent/DeepWork/blob/main/docs/TROUBLESHOOTING.md";
const RESOURCE_PREFIX: &str = "/io/github/ichbinstudent/DeepWork";

/// GTK and libadwaita draw CSD window shadows from the `window.csd` CSS node.
/// Load this above their application-priority styles on every platform. A thin
/// line marks the edge instead: light windows would run into each other.
const WINDOW_EDGE_CSS: &str = "window.csd { box-shadow: none; } \
    window.csd:not(.maximized):not(.fullscreen):not(.tiled):not(.tiled-top):not(.tiled-right)\
:not(.tiled-bottom):not(.tiled-left) \
    { outline: 1px solid alpha(currentColor, 0.16); outline-offset: -1px; }";

/// The system font of Windows in the size that current Windows apps use for text, 14 px instead of
/// the 12 px of classic dialogs that GTK takes over. Small text would be under 10 px otherwise.
/// Relative, so that a text size chosen in the Windows settings still counts.
#[cfg(any(windows, test))]
fn readable_font(system: &str) -> Option<String> {
    let mut font = gtk::pango::FontDescription::from_string(system);
    if font.size() <= 0 || font.is_size_absolute() {
        return None;
    }
    font.set_size(font.size() * 7 / 6);
    Some(font.to_string())
}

#[cfg(windows)]
fn use_readable_font() {
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    let font = settings.gtk_font_name().and_then(|f| readable_font(&f));
    if font.is_some() {
        settings.set_gtk_font_name(font.as_deref());
    }
}

fn load_style() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    #[cfg(windows)]
    use_readable_font();
    let provider = gtk::CssProvider::new();
    provider.load_from_resource(&format!("{RESOURCE_PREFIX}/style.css"));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let edge = gtk::CssProvider::new();
    edge.load_from_string(WINDOW_EDGE_CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &edge,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
    );

    let style = adw::StyleManager::default();
    let dot_provider = gtk::CssProvider::new();
    dot_provider.load_from_string(&theme::dot_stylesheet(style.is_dark()));
    gtk::style_context_add_provider_for_display(
        &display,
        &dot_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    // Keep `dot_provider` alive inside the signal handler so GTK retains the
    // stylesheet and refreshes `.dot.<color>` swatches on live theme switches.
    style.connect_dark_notify(move |sm| {
        dot_provider.load_from_string(&theme::dot_stylesheet(sm.is_dark()));
    });

    gtk::IconTheme::for_display(&display).add_resource_path(&format!("{RESOURCE_PREFIX}/icons"));
}

fn event_urgency(kind: &str) -> Option<NotificationUrgency> {
    match kind {
        "hardcore_break"
        | "freeze_warning"
        | "block_warning"
        | "usage_limit_reached"
        | "cooldown_ready"
        | "frozen" => Some(NotificationUrgency::Warning),
        "app_blocked" | "site_blocked" | "window_blocked" | "block_started" | "block_ended"
        | "usage_warning" | "break_started" | "break_ended" | "cooldown_expired" | "thawed"
        | "clock" => Some(NotificationUrgency::Info),
        _ => None,
    }
}

/// A notification replaces an earlier one with the same id.
fn notification_id(ev: &deepwork_core::protocol::Event) -> String {
    match (ev.kind.as_str(), &ev.block_id) {
        // Only the last of these counts.
        ("app_blocked" | "site_blocked" | "window_blocked", _) => format!("deepwork-{}", ev.kind),
        // One for each block, and one for the freeze: what's new makes the
        // warning before it outdated, and some desktops show warnings until
        // they're closed.
        (
            "block_warning"
            | "block_started"
            | "block_ended"
            | "break_started"
            | "break_ended"
            | "usage_warning"
            | "usage_limit_reached",
            Some(block),
        ) => format!("deepwork-block-{block}"),
        ("freeze_warning" | "frozen" | "thawed", _) => "deepwork-freeze".to_string(),
        _ => format!("deepwork-{}-{}", ev.kind, ev.seq),
    }
}

fn notification_default_action(kind: &str) -> &'static str {
    match kind {
        "freeze_warning" | "frozen" => "app.open-freeze",
        "app_blocked"
        | "site_blocked"
        | "window_blocked"
        | "block_warning"
        | "usage_warning"
        | "usage_limit_reached"
        | "cooldown_ready"
        | "cooldown_expired" => "app.open-focus",
        _ => "app.show",
    }
}

#[cfg(any(windows, test))]
fn notification_target_page(default_action: &str) -> Option<&'static str> {
    match default_action {
        "app.open-focus" => Some("focus"),
        "app.open-freeze" => Some("freeze"),
        "app.open-settings" => Some("settings"),
        _ => None,
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowsNotificationFallback {
    None,
    ShowWindowAndToast(Option<&'static str>),
    ToastVisibleWindow,
}

#[cfg(any(windows, test))]
fn windows_notification_fallback(
    tray_delivered: bool,
    urgency: NotificationUrgency,
    target_page: Option<&'static str>,
    window_visible: bool,
) -> WindowsNotificationFallback {
    if tray_delivered {
        WindowsNotificationFallback::None
    } else if urgency.is_urgent() {
        WindowsNotificationFallback::ShowWindowAndToast(target_page)
    } else if window_visible {
        WindowsNotificationFallback::ToastVisibleWindow
    } else {
        WindowsNotificationFallback::None
    }
}

#[cfg(any(not(windows), test))]
fn notification_priority(urgency: NotificationUrgency) -> gio::NotificationPriority {
    match urgency {
        NotificationUrgency::Info => gio::NotificationPriority::Normal,
        NotificationUrgency::Warning => gio::NotificationPriority::Urgent,
        NotificationUrgency::Error => gio::NotificationPriority::High,
    }
}

fn toast_message(title: &str, body: &str) -> String {
    if title.is_empty() || title == "DeepWork" {
        body.to_string()
    } else if body.is_empty() {
        title.to_string()
    } else {
        format!("{title} — {body}")
    }
}

fn hook_failure_notification(
    failure: &hooks::HookFailure,
) -> (String, String, String, &'static str) {
    (
        format!("deepwork-hook-failure-{}", failure.event),
        format!("Hook failed: {}", failure.title),
        failure.summary.clone(),
        "app.open-settings",
    )
}

/// Whether a notification sent at `last` may still be on the screen. KDE Plasma
/// takes a new one with the same id as a correction of the old one, and doesn't
/// show it once the old one is gone. The old one has to be withdrawn first then.
#[cfg(any(not(windows), test))]
fn still_on_screen(last: Instant, now: Instant) -> bool {
    now.duration_since(last) < Duration::from_secs(5)
}

#[cfg(any(not(windows), test))]
fn build_notification(
    title: &str,
    body: &str,
    urgency: NotificationUrgency,
    default_action: &str,
) -> gio::Notification {
    let n = gio::Notification::new(title);
    n.set_body(Some(body));
    n.set_icon(&gio::ThemedIcon::new(APP_ID));
    n.set_default_action(default_action);
    n.set_priority(notification_priority(urgency));
    n
}

#[derive(Debug, PartialEq, Eq)]
enum TrayStartDecision {
    Confirm(u32),
    Execute(u32),
}

fn tray_start_decision(
    block: &deepwork_core::protocol::BlockStatus,
    minutes: u32,
    add_time: bool,
) -> TrayStartDecision {
    if platform::tray_menu::needs_confirmation(block) {
        TrayStartDecision::Confirm(minutes)
    } else if add_time {
        TrayStartDecision::Execute(dialogs::effective_minutes(block, minutes))
    } else {
        TrayStartDecision::Execute(minutes)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum TraySkipScheduleDecision {
    Dialog,
    Execute,
}

fn tray_skip_schedule_decision(
    block: &deepwork_core::protocol::BlockStatus,
) -> TraySkipScheduleDecision {
    if platform::tray_menu::schedule_skip_needs_dialog(block) {
        TraySkipScheduleDecision::Dialog
    } else {
        TraySkipScheduleDecision::Execute
    }
}

fn is_cooldown_error(err: &ClientError) -> bool {
    matches!(
        err,
        ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            ..
        }
    )
}

fn about_version(version: &str) -> String {
    if version.starts_with("0.") {
        format!("{version} (beta)")
    } else {
        version.to_string()
    }
}

const APP_ACCELERATORS: &[(&str, &[&str])] = &[
    ("app.quit", &["<Control>q"]),
    ("app.shortcuts", &["<Control>question"]),
    ("window.close", &["<Control>w"]),
    ("win.new-block", &["<Control>n"]),
    ("win.focus-search", &["<Control>f"]),
    ("win.nav-focus", &["<Control>1"]),
    ("win.nav-freeze", &["<Control>2"]),
    ("win.nav-stats", &["<Control>3"]),
    ("win.nav-settings", &["<Control>4"]),
];

/// Everything the app-level callbacks share.
struct App {
    app: adw::Application,
    store: Rc<Store>,
    hotkeys: Rc<HotkeyController>,
    dnd: Rc<DndController>,
    audio: Rc<AudioController>,
    ui: RefCell<Option<Rc<Ctx>>>,
    mini_timer: RefCell<Option<Rc<MiniTimer>>>,
    /// Hide instead of quitting when the window closes (tray or background mode).
    keep_running: Rc<Cell<bool>>,
    /// Unprivileged background runner for user-configured lifecycle hooks.
    hook_runner: hooks::HookRunner,
    /// Bounded receiver for live hook failures, timeouts, and queue drops.
    hook_failure_rx: RefCell<Option<async_channel::Receiver<hooks::HookFailure>>>,
    /// Per-event rate limiter for live hook failure alerts.
    hook_failure_throttle: RefCell<hooks::HookFailureThrottle>,
    /// When each notification that may still be on the screen was sent.
    #[cfg(not(windows))]
    sent: RefCell<HashMap<String, Instant>>,
}

impl App {
    fn show(self: &Rc<Self>, page: Option<&str>) -> Rc<Ctx> {
        if self
            .ui
            .borrow()
            .as_ref()
            .is_some_and(|ctx| !ctx.window.is_realized())
        {
            let stale = self.ui.borrow_mut().take();
            drop(stale);
        }
        let ctx = self
            .ui
            .borrow_mut()
            .get_or_insert_with(|| {
                let ctx = window::build_with_controllers(
                    &self.app,
                    self.store.clone(),
                    self.hotkeys.clone(),
                    self.dnd.clone(),
                    self.audio.clone(),
                    self.keep_running.clone(),
                );
                // Tests and development aids shouldn't change how the user's window opens.
                if !cfg!(test) && !window::debug_run() {
                    if let Some(saved) = prefs::load_window() {
                        window::size::restore(&ctx.window, saved);
                    }
                    window::size::watch(&ctx.window, prefs::save_window);
                }
                let weak = Rc::downgrade(self);
                ctx.set_toggle_mini_timer(Rc::new(move || {
                    if let Some(app) = weak.upgrade() {
                        app.toggle_mini_timer();
                    }
                }));
                ctx
            })
            .clone();
        ctx.window.present();
        if let Some(p) = page {
            ctx.go(p);
        }
        ctx
    }

    fn ensure_mini_timer(self: &Rc<Self>) -> Rc<MiniTimer> {
        self.mini_timer
            .borrow_mut()
            .get_or_insert_with(|| {
                let weak_restore = Rc::downgrade(self);
                let weak_break = Rc::downgrade(self);
                let weak_add = Rc::downgrade(self);
                let weak_stop = Rc::downgrade(self);
                let weak_unlock = Rc::downgrade(self);
                let weak_err = Rc::downgrade(self);
                let weak_closed = Rc::downgrade(self);
                MiniTimer::new(
                    &self.app,
                    self.store.clone(),
                    MiniTimerCallbacks {
                        on_restore: Rc::new(move || {
                            if let Some(app) = weak_restore.upgrade() {
                                app.show(Some("focus"));
                            }
                        }),
                        on_take_break: Rc::new(move |id| {
                            if let Some(app) = weak_break.upgrade()
                                && let Some(b) = app.store.block(&id)
                            {
                                dialogs::take_break(&app.show(Some("focus")), &b);
                            }
                        }),
                        on_add_time_confirm: Rc::new(move |id, minutes| {
                            if let Some(app) = weak_add.upgrade()
                                && let Some(b) = app.store.block(&id)
                            {
                                dialogs::start(&app.show(Some("focus")), &b, Some(minutes));
                            }
                        }),
                        on_stop: Rc::new(move |id| {
                            if let Some(app) = weak_stop.upgrade()
                                && let Some(b) = app.store.block(&id)
                            {
                                dialogs::confirm_stop(&app.show(Some("focus")), &b);
                            }
                        }),
                        on_unlock: Rc::new(move |id| {
                            if let Some(app) = weak_unlock.upgrade()
                                && let Some(b) = app.store.block(&id)
                            {
                                dialogs::unlock(&app.show(Some("focus")), &b);
                            }
                        }),
                        on_error: Rc::new(move |err| {
                            if let Some(app) = weak_err.upgrade() {
                                app.report_error(err);
                            }
                        }),
                        on_closed: Rc::new(move || {
                            if let Some(app) = weak_closed.upgrade() {
                                app.on_mini_timer_closed();
                            }
                        }),
                    },
                )
            })
            .clone()
    }

    fn toggle_mini_timer(self: &Rc<Self>) {
        let mini = self.ensure_mini_timer();
        mini.toggle();
    }

    fn on_mini_timer_closed(&self) {
        if self.keep_running.get() {
            return;
        }
        let main_visible = self
            .ui
            .borrow()
            .as_ref()
            .is_some_and(|ctx| ctx.window.is_visible());
        if !main_visible {
            self.request_quit();
        }
    }

    fn send(
        self: &Rc<Self>,
        id: &str,
        title: &str,
        body: &str,
        urgency: NotificationUrgency,
        default_action: &str,
    ) -> bool {
        // GLib's own notifications don't work here, and trying holds up the
        // app for five seconds.
        #[cfg(windows)]
        {
            let _ = id;
            let target_page = notification_target_page(default_action);
            let delivered = crate::platform::tray::notify(title, body, urgency, target_page);
            let visible_ctx = (!delivered)
                .then(|| {
                    self.ui
                        .borrow()
                        .as_ref()
                        .filter(|ctx| ctx.window.is_visible())
                        .cloned()
                })
                .flatten();
            match windows_notification_fallback(
                delivered,
                urgency,
                target_page,
                visible_ctx.is_some(),
            ) {
                WindowsNotificationFallback::None => false,
                WindowsNotificationFallback::ShowWindowAndToast(page) => {
                    let ctx = self.show(page);
                    ctx.toast(&toast_message(title, body));
                    true
                }
                WindowsNotificationFallback::ToastVisibleWindow => {
                    if let Some(ctx) = visible_ctx {
                        ctx.toast(&toast_message(title, body));
                        true
                    } else {
                        false
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            let now = Instant::now();
            let mut sent = self.sent.borrow_mut();
            sent.retain(|_, last| still_on_screen(*last, now));
            if sent.insert(id.to_string(), now).is_none() {
                self.app.withdraw_notification(id);
            }
            let n = build_notification(title, body, urgency, default_action);
            self.app.send_notification(Some(id), &n);
            false
        }
    }

    fn handle_hook_failure(self: &Rc<Self>, failure: hooks::HookFailure) {
        if !self
            .hook_failure_throttle
            .borrow_mut()
            .allow(&failure.event)
        {
            return;
        }
        let (id, title, body, action) = hook_failure_notification(&failure);
        let visible_ctx = self
            .ui
            .borrow()
            .as_ref()
            .filter(|ctx| ctx.window.is_visible())
            .cloned();
        let toasted = self.send(&id, &title, &body, NotificationUrgency::Error, action);
        if !toasted && let Some(ctx) = visible_ctx {
            ctx.toast(&toast_message(&title, &body));
        }
    }

    fn notify(self: &Rc<Self>, events: Vec<deepwork_core::protocol::Event>) {
        self.hook_runner.dispatch_events(&events);
        let status = self.store.status();
        self.audio.handle_events(&events, |ended_block_id| {
            status.as_deref().is_some_and(|s| {
                s.blocks
                    .iter()
                    .any(|b| b.enforcing && Some(b.id.as_str()) != ended_block_id)
            })
        });
        for ev in events {
            if let Some(urgency) = event_urgency(&ev.kind) {
                let id = notification_id(&ev);
                let action = notification_default_action(&ev.kind);
                self.send(&id, &ev.title, &ev.body, urgency, action);
            }
        }
    }

    fn report_error(self: &Rc<Self>, err: &ClientError) {
        self.send(
            "deepwork-error",
            "DeepWork",
            &util::log_and_format_client_error(err),
            NotificationUrgency::Error,
            "app.show",
        );
    }

    /// Run a daemon request from the tray on the background worker; errors
    /// become desktop notifications.
    fn report<T: Send + 'static>(
        self: &Rc<Self>,
        op: impl FnOnce(&deepwork_core::client::Client) -> deepwork_core::client::Result<T>
        + Send
        + 'static,
    ) {
        self.report_on_ok(op, |_| {});
    }

    /// Run a daemon request from the tray on the background worker, invoking
    /// `on_ok` on success or sending a desktop notification on error.
    fn report_on_ok<T: Send + 'static>(
        self: &Rc<Self>,
        op: impl FnOnce(&deepwork_core::client::Client) -> deepwork_core::client::Result<T>
        + Send
        + 'static,
        on_ok: impl FnOnce(T) + 'static,
    ) {
        let app = Rc::downgrade(self);
        self.store.run_and_refresh(op, move |r| match r {
            Ok(value) => on_ok(value),
            Err(e) => {
                if let Some(app) = app.upgrade() {
                    app.report_error(&e);
                }
            }
        });
    }

    fn request_quit(&self) {
        if let Some(ctx) = self.ui.borrow().as_ref().cloned()
            && ctx.has_unsaved_editor_changes()
        {
            ctx.window.present();
            let gapp = self.app.clone();
            ctx.confirm_discard_editor(Rc::new(move || {
                gapp.quit();
            }));
            return;
        }
        self.app.quit();
    }

    fn handle_start(self: &Rc<Self>, id: String, minutes: u32) {
        let Some(b) = self.store.block(&id) else {
            return;
        };
        match tray_start_decision(&b, minutes, false) {
            TrayStartDecision::Confirm(m) => {
                dialogs::start(&self.show(Some("focus")), &b, Some(m));
            }
            TrayStartDecision::Execute(m) => {
                let id_rpc = id.clone();
                self.report_on_ok(
                    move |c| c.start_block(&id_rpc, m, None),
                    move |_| prefs::save_last_start(&id, m),
                );
            }
        }
    }

    fn handle_add_time(self: &Rc<Self>, id: String, minutes: u32) {
        let Some(b) = self.store.block(&id) else {
            return;
        };
        match tray_start_decision(&b, minutes, true) {
            TrayStartDecision::Confirm(m) => {
                dialogs::start(&self.show(Some("focus")), &b, Some(m));
            }
            TrayStartDecision::Execute(m) => {
                self.report(move |c| c.start_block(&id, m, None));
            }
        }
    }

    fn handle_skip_next_schedule(self: &Rc<Self>, id: String) {
        let Some(b) = self.store.block(&id) else {
            return;
        };
        match tray_skip_schedule_decision(&b) {
            TraySkipScheduleDecision::Dialog => {
                dialogs::skip_next_schedule(&self.show(Some("focus")), &b);
            }
            TraySkipScheduleDecision::Execute => {
                let app = Rc::downgrade(self);
                let id_rpc = id.clone();
                self.store.run_and_refresh(
                    move |c| c.skip_next_schedule(&id_rpc),
                    move |r| {
                        let Err(e) = r else {
                            return;
                        };
                        let Some(app) = app.upgrade() else {
                            return;
                        };
                        if is_cooldown_error(&e) {
                            if let Some(b) = app.store.block(&id) {
                                dialogs::skip_next_schedule(&app.show(Some("focus")), &b);
                            }
                        } else {
                            app.report_error(&e);
                        }
                    },
                );
            }
        }
    }

    fn handle(self: &Rc<Self>, action: Action) {
        let with_block = |id: &str, f: &dyn Fn(&Rc<Ctx>, &deepwork_core::protocol::BlockStatus)| {
            if let Some(b) = self.store.block(id) {
                f(&self.show(Some("focus")), &b);
            }
        };
        match action {
            Action::Open(page) => {
                self.show(page);
            }
            Action::Start(id, m) => self.handle_start(id, m),
            Action::AddTime(id, m) => self.handle_add_time(id, m),
            Action::Stop(id) => with_block(&id, &|ctx, b| dialogs::confirm_stop(ctx, b)),
            Action::EndBreak(id) => self.report(move |c| c.end_break(&id)),
            Action::StartCustom(id) => with_block(&id, &|ctx, b| dialogs::start(ctx, b, None)),
            Action::Unlock(id) => with_block(&id, &|ctx, b| dialogs::unlock(ctx, b)),
            Action::Break(id) => with_block(&id, &|ctx, b| dialogs::take_break(ctx, b)),
            Action::Freeze(minutes) => {
                dialogs::confirm_freeze(&self.show(Some("freeze")), minutes);
            }
            Action::SkipNextFreeze => {
                let ctx = self.show(Some("freeze"));
                ctx.skip_next_freeze();
            }
            Action::ResumeFreezeSchedule => {
                let locks_now = self.store.status().is_some_and(|s| {
                    deepwork_core::model::freeze_restore_window_at(
                        &s.settings,
                        s.freeze_skip_until,
                        deepwork_core::now(),
                        &deepwork_core::model::current_zone(),
                    )
                    .is_some()
                });
                if locks_now {
                    let ctx = self.show(Some("freeze"));
                    ctx.resume_freeze_schedule();
                } else {
                    self.report(move |c| c.resume_freeze_schedule());
                }
            }
            Action::PauseSchedule(id) => {
                with_block(&id, &|ctx, b| dialogs::pause_schedule(ctx, b));
            }
            Action::SkipNextSchedule(id) => self.handle_skip_next_schedule(id),
            Action::ResumeSchedule(id) => self.report(move |c| c.resume_schedule(&id)),
            Action::ToggleTimer => self.store.refresh(),
            Action::ToggleMiniTimer => self.toggle_mini_timer(),
            Action::ToggleAudioMute => {
                self.audio.toggle_muted();
            }
            Action::Quit => self.request_quit(),
        }
    }

    fn handle_global_hotkey(self: &Rc<Self>) {
        let prefs = prefs::load();
        let status = self.store.status();
        match resolve_hotkey_target(status.as_deref(), &prefs) {
            HotkeyTarget::Start {
                block_id,
                duration_minutes,
            } => self.handle(Action::Start(block_id, duration_minutes)),
            HotkeyTarget::ServiceOffline => {
                if let Some(err) = self.store.error() {
                    self.report_error(&err);
                } else {
                    self.send(
                        "deepwork-error",
                        "DeepWork",
                        "Cannot start focus block: the DeepWork service is offline.",
                        NotificationUrgency::Error,
                        "app.show",
                    );
                }
            }
            HotkeyTarget::NoBlocks => {
                self.send(
                    "deepwork-hotkey",
                    "DeepWork",
                    "No focus blocks exist yet. Open DeepWork to create one.",
                    NotificationUrgency::Info,
                    "app.open-focus",
                );
            }
            HotkeyTarget::ConfiguredBlockMissing { .. } => {
                self.send(
                    "deepwork-hotkey",
                    "DeepWork",
                    "The block assigned to your global shortcut no longer exists. Pick another block in Settings.",
                    NotificationUrgency::Warning,
                    "app.show",
                );
            }
        }
    }
}

/// The Windows build carries GTK's image loaders next to the program. The
/// loader list needs absolute paths, so it's written from a template at
/// start-up (`@LOADERS_DIR@` stands for the loaders' folder).
#[cfg(windows)]
fn use_bundled_image_loaders() {
    if std::env::var_os("GDK_PIXBUF_MODULE_FILE").is_some() {
        return;
    }
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(r"lib\gdk-pixbuf-2.0\2.10.0")))
    else {
        return;
    };
    let Ok(template) = std::fs::read_to_string(dir.join("loaders.cache.in")) else {
        return;
    };
    let loaders = dir.join("loaders").to_string_lossy().replace('\\', "/");
    let cache = std::env::temp_dir().join("deepwork-pixbuf-loaders.cache");
    if std::fs::write(&cache, template.replace("@LOADERS_DIR@", &loaders)).is_ok() {
        // SAFETY: nothing else runs yet.
        unsafe { std::env::set_var("GDK_PIXBUF_MODULE_FILE", cache) };
    }
}

fn present_about_dialog(gapp: &adw::Application) {
    let dialog = adw::AboutDialog::builder()
        .application_name("DeepWork")
        .application_icon(APP_ID)
        .version(about_version(deepwork_core::VERSION))
        .developer_name("DeepWork contributors")
        .website(REPO_URL)
        .issue_url("https://github.com/ichbinstudent/DeepWork/issues")
        .license_type(gtk::License::Gpl30)
        .comments("Block distracting websites and apps, on a schedule or on demand, with locks you can't easily talk your way out of.")
        .build();
    dialog.present(gapp.active_window().as_ref());
}

fn register_app_actions(gapp: &adw::Application, app: &Rc<App>) {
    let show = {
        let app = Rc::downgrade(app);
        gio::ActionEntry::builder("show")
            .activate(move |_: &adw::Application, _, _| {
                if let Some(app) = app.upgrade() {
                    app.show(None);
                }
            })
            .build()
    };
    let blocking_limits = gio::ActionEntry::builder("blocking-limits")
        .activate(|gapp: &adw::Application, _, _| {
            dialogs::blocking_limits(gapp.active_window().as_ref());
        })
        .build();
    let shortcuts = {
        let app = Rc::downgrade(app);
        gio::ActionEntry::builder("shortcuts")
            .activate(move |gapp: &adw::Application, _, _| {
                if let Some(app) = app.upgrade() {
                    let prefs = prefs::load_global_shortcut();
                    let status = app.hotkeys.status();
                    let _ = dialogs::present_shortcuts_window(
                        gapp.active_window().as_ref(),
                        &prefs,
                        &status,
                    );
                }
            })
            .build()
    };
    let about = gio::ActionEntry::builder("about")
        .activate(|gapp: &adw::Application, _, _| present_about_dialog(gapp))
        .build();
    let quit_app = app.clone();
    let quit = gio::ActionEntry::builder("quit")
        .activate(move |_: &adw::Application, _, _| quit_app.request_quit())
        .build();
    let open_focus = {
        let app = Rc::downgrade(app);
        gio::ActionEntry::builder("open-focus")
            .activate(move |_: &adw::Application, _, _| {
                if let Some(app) = app.upgrade() {
                    app.show(Some("focus"));
                }
            })
            .build()
    };
    let open_freeze = {
        let app = Rc::downgrade(app);
        gio::ActionEntry::builder("open-freeze")
            .activate(move |_: &adw::Application, _, _| {
                if let Some(app) = app.upgrade() {
                    app.show(Some("freeze"));
                }
            })
            .build()
    };
    let open_settings = {
        let app = Rc::downgrade(app);
        gio::ActionEntry::builder("open-settings")
            .activate(move |_: &adw::Application, _, _| {
                if let Some(app) = app.upgrade() {
                    app.show(Some("settings"));
                }
            })
            .build()
    };
    let toggle_mini_timer = {
        let app = Rc::downgrade(app);
        gio::ActionEntry::builder("toggle-mini-timer")
            .activate(move |_: &adw::Application, _, _| {
                if let Some(app) = app.upgrade() {
                    app.toggle_mini_timer();
                }
            })
            .build()
    };
    gapp.add_action_entries([
        show,
        shortcuts,
        blocking_limits,
        about,
        quit,
        open_focus,
        open_freeze,
        open_settings,
        toggle_mini_timer,
    ]);
}

fn configure_accelerators(gapp: &adw::Application) {
    for &(action, accels) in APP_ACCELERATORS {
        gapp.set_accels_for_action(action, accels);
    }
}

fn start_background_services(gapp: &adw::Application, app: &Rc<App>) {
    let store = app.store.clone();
    store.refresh();
    store.refresh_stats();

    // Top-bar / system-tray indicator.
    let (a1, a2) = (Rc::downgrade(app), Rc::downgrade(app));
    let tray = Tray::start(
        gapp,
        move |action| {
            if let Some(app) = a1.upgrade() {
                app.handle(action);
            }
        },
        move || {
            // With a tray icon there is always a way back to the window.
            if let Some(app) = a2.upgrade() {
                app.keep_running.set(true);
                std::mem::forget(app.app.hold());
            }
        },
    );
    match tray {
        Ok(tray) => {
            tray.update(&store);
            let s = store.clone();
            store.subscribe(move || tray.update(&s));
        }
        Err(e) => eprintln!("deepwork: no tray icon: {e}"),
    }

    // Native OS global hotkeys (started after Tray so Windows tray HWND exists).
    {
        let weak_hotkey_app = Rc::downgrade(app);
        app.hotkeys.start(gapp, move || {
            if let Some(app) = weak_hotkey_app.upgrade() {
                app.handle_global_hotkey();
            }
        });
    }

    if let Some(hook_failure_rx) = app.hook_failure_rx.borrow_mut().take() {
        let weak_app = Rc::downgrade(app);
        glib::spawn_future_local(async move {
            while let Ok(failure) = hook_failure_rx.recv().await {
                if let Some(app) = weak_app.upgrade() {
                    app.handle_hook_failure(failure);
                } else {
                    break;
                }
            }
        });
    }

    // Native OS Do Not Disturb controller synced to active focus blocks.
    app.dnd.start(gapp, &store);

    // Signing out or Ctrl+C: quit properly, which turns notifications back on.
    #[cfg(unix)]
    for signal in [1, 2, 15] {
        let gapp = gapp.clone();
        glib_unix::unix_signal_add_local(signal, move || {
            gapp.quit();
            glib::ControlFlow::Break
        });
    }

    let weak_app = Rc::downgrade(app);
    store.poll_in_background(move |events| {
        if let Some(app) = weak_app.upgrade() {
            app.notify(events);
        }
    });

    let mini = app.ensure_mini_timer();
    if prefs::load_mini_timer_enabled() {
        mini.show(false);
    }
    if let Ok(shot_path) = std::env::var("DEEPWORK_DEBUG_MINI_SHOT")
        && !shot_path.trim().is_empty()
    {
        mini.show(false);
        let win = mini.window().clone();
        let gapp = gapp.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(2500), move || {
            let paintable = gtk::WidgetPaintable::new(Some(&win));
            let w = win.width().max(1);
            let h = win.height().max(1);
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, w as f64, h as f64);
            if let Some(node) = snapshot.to_node()
                && let Some(renderer) = win.native().and_then(|n| n.renderer())
            {
                let rect = gtk::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
                let _ = renderer
                    .render_texture(node, Some(&rect))
                    .save_to_png(&shot_path);
            }
            gapp.quit();
        });
    }
}

const USAGE: &str = "usage: deepwork [--background]

Opens DeepWork, or shows its window if it is already running.

  --background   start without a window, for the tray icon and notifications
  --version      show the version
  --help         show this help

To control blocks from a terminal, use deepworkctl.";

#[derive(Debug, PartialEq, Eq)]
enum Launch {
    Run { background: bool },
    Print(String),
    Wrong(String),
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Launch {
    let mut background = false;
    for arg in args {
        match arg.as_str() {
            "--background" => background = true,
            "--version" => return Launch::Print(format!("deepwork {}", deepwork_core::VERSION)),
            "--help" | "-h" => return Launch::Print(USAGE.to_string()),
            // Without a console nobody would see the message, so open anyway.
            _ if cfg!(windows) => {}
            other => return Launch::Wrong(format!("deepwork: unknown option “{other}”\n{USAGE}")),
        }
    }
    Launch::Run { background }
}

fn main() -> glib::ExitCode {
    // KDE Plasma and others show this above notifications.
    glib::set_application_name("DeepWork");
    #[cfg(windows)]
    use_bundled_image_loaders();
    #[cfg(all(windows, target_arch = "aarch64"))]
    platform::windows::gpu::turn_on();
    gio::resources_register_include!("deepwork.gresource").expect("embedded resources");

    let background = match parse_args(
        std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into()),
    ) {
        Launch::Run { background } => background,
        Launch::Print(text) => {
            println!("{text}");
            return glib::ExitCode::SUCCESS;
        }
        Launch::Wrong(message) => {
            eprintln!("{message}");
            return glib::ExitCode::from(2);
        }
    };
    #[cfg(windows)]
    platform::windows::set_app_id();
    #[cfg(windows)]
    platform::windows::fine_timer();
    platform::apps::preload();
    // A copy pointed at another service (a sandbox) is separate from the others.
    let sandboxed = std::env::var_os("DEEPWORK_SOCKET").is_some();
    // One copy per user: a second one shows the first one's window instead.
    #[cfg(windows)]
    if std::env::var_os("DEEPWORK_DEBUG_SHOT").is_none()
        && !sandboxed
        && std::env::var_os("DEEPWORK_DEBUG_FPS").is_none()
        && platform::windows::hand_over_to_running_copy(background)
    {
        return glib::ExitCode::SUCCESS;
    }
    let adw_app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(if sandboxed {
            gio::ApplicationFlags::NON_UNIQUE
        } else {
            gio::ApplicationFlags::empty()
        })
        .build();
    let store = Rc::new(Store::new());
    let audio = AudioController::new();
    store.set_audio_muted(audio.is_muted());
    {
        let store = store.clone();
        let audio_weak = Rc::downgrade(&audio);
        audio.subscribe(move || {
            if let Some(audio) = audio_weak.upgrade() {
                store.set_audio_muted(audio.is_muted());
            }
        });
    }
    let (hook_runner, hook_failure_rx) = hooks::HookRunner::new();
    let app = Rc::new(App {
        app: adw_app.clone(),
        store,
        hotkeys: HotkeyController::new(),
        dnd: DndController::new(),
        audio,
        ui: RefCell::new(None),
        mini_timer: RefCell::new(None),
        keep_running: Rc::new(Cell::new(background)),
        hook_runner,
        hook_failure_rx: RefCell::new(Some(hook_failure_rx)),
        hook_failure_throttle: RefCell::new(hooks::HookFailureThrottle::new(
            hooks::HOOK_FAILURE_THROTTLE_INTERVAL,
        )),
        #[cfg(not(windows))]
        sent: RefCell::default(),
    });
    let skip_first_window = Rc::new(Cell::new(background));

    {
        let app = app.clone();
        adw_app.connect_startup(move |gapp| {
            load_style();
            gtk::Window::set_default_icon_name(APP_ID);
            if background {
                // Keep running without a window for the tray and notifications.
                std::mem::forget(gapp.hold());
            }
            register_app_actions(gapp, &app);
            configure_accelerators(gapp);
            start_background_services(gapp, &app);
        });
    }

    {
        let app = app.clone();
        adw_app.connect_activate(move |_| {
            if skip_first_window.replace(false) {
                return;
            }
            app.show(None);
        });
    }

    // GTK doesn't know our flags; keep only the program name.
    adw_app.run_with_args(&["deepwork"])
}

#[cfg(test)]
mod tests;

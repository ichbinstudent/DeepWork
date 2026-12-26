//! DeepWork — GTK4/libadwaita front-end.

// No console window behind the app on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[macro_use(make)]
extern crate deepwork_core;

#[macro_use]
mod macros;

mod a11y;
mod announce;
mod apps;
mod audio;
mod backup;
mod block_actions;
mod coach;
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
use deepwork_core::client::{self, Client, ClientError};
use deepwork_core::model::freeze_restore_window;
use deepwork_core::protocol::{BlockStatus, ErrorCode, Event};
use gtk::{gdk, gio, glib};

use crate::audio::AudioController;
use crate::coach::News;
use crate::dnd::DndController;
use crate::hotkeys::HotkeyController;
use crate::mini_timer::{MiniTimer, MiniTimerCallbacks};
use crate::platform::hotkey_model::{HotkeyTarget, resolve_hotkey_target};
use crate::platform::tray::Tray;
use crate::platform::tray_menu::{needs_confirmation, schedule_skip_needs_dialog};
use crate::platform::{Action, NotificationUrgency};
use crate::store::Store;
use crate::util::spawn;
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

/// How an event is shown: how urgent it is, the id of its notification, which
/// replaces an earlier one with the same id, and what a click on it does.
fn notice(event: &Event) -> Option<(NotificationUrgency, String, &'static str)> {
    use NotificationUrgency::{Info, Warning};
    // What's new about a block or the freeze makes the warning before it
    // outdated, and some desktops show warnings until they're closed.
    let block = event.block_id.as_ref().map(|id| format!("block-{id}"));
    let freeze = Some("freeze".to_string());
    let kind = &event.kind;
    let (urgency, replaces, action) = match kind.as_str() {
        "freeze_warning" | "frozen" => (Warning, freeze, "app.open-freeze"),
        "thawed" => (Info, freeze, "app.show"),
        "block_warning" | "usage_limit_reached" => (Warning, block, "app.open-focus"),
        "usage_warning" => (Info, block, "app.open-focus"),
        "block_started" | "block_ended" | "break_started" | "break_ended" => {
            (Info, block, "app.show")
        }
        // Only the last of these counts.
        "app_blocked" | "site_blocked" | "window_blocked" => {
            (Info, Some(kind.clone()), "app.open-focus")
        }
        "cooldown_ready" => (Warning, None, "app.open-focus"),
        "cooldown_expired" => (Info, None, "app.open-focus"),
        "hardcore_break" => (Warning, None, "app.show"),
        "coach_ambient_drift"
        | "coach_high_switching"
        | "coach_welcome_back"
        | "coach_break"
        | "coach_last_minutes" => (Info, Some("coach".into()), "app.open-coach"),
        "coach_hard_block" => (Warning, Some("coach-block".into()), "app.open-coach"),
        "coach_session_ended" => (Info, Some("coach-ended".into()), "app.open-coach"),
        "clock" => (Info, None, "app.show"),
        _ => return None,
    };
    let id = replaces.unwrap_or_else(|| format!("{kind}-{}", event.seq));
    Some((urgency, format!("deepwork-{id}"), action))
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

fn about_version(version: &str) -> String {
    let beta = if version.starts_with("0.") {
        " (beta)"
    } else {
        ""
    };
    format!("{version}{beta}")
}

const APP_ACCELERATORS: [(&str, &str); 10] = [
    ("app.quit", "<Control>q"),
    ("app.shortcuts", "<Control>question"),
    ("window.close", "<Control>w"),
    ("win.new-block", "<Control>n"),
    ("win.focus-search", "<Control>f"),
    ("win.nav-focus", "<Control>1"),
    ("win.nav-coach", "<Control>2"),
    ("win.nav-freeze", "<Control>3"),
    ("win.nav-stats", "<Control>4"),
    ("win.nav-settings", "<Control>5"),
];

/// Everything the app-level callbacks share.
struct App {
    app: adw::Application,
    store: Rc<Store>,
    hotkeys: Rc<HotkeyController>,
    dnd: Rc<DndController>,
    audio: Rc<AudioController>,
    semantic: Rc<coach::SemanticCoach>,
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
    /// Tracks active Stage 2 Focus Coach friction dialogs so polls never duplicate them.
    friction: coach::FrictionPresenter,
    /// When each notification that may still be on the screen was sent.
    #[cfg(not(windows))]
    sent: RefCell<HashMap<String, Instant>>,
}

impl App {
    fn new(
        app: adw::Application,
        store: Rc<Store>,
        audio: Rc<AudioController>,
        keep_running: bool,
    ) -> Rc<Self> {
        let (hook_runner, hook_failure_rx) = hooks::HookRunner::new();
        Rc::new(Self {
            app,
            semantic: coach::SemanticCoach::new(&store),
            store,
            hotkeys: HotkeyController::new(),
            dnd: DndController::new(),
            audio,
            ui: RefCell::new(None),
            mini_timer: RefCell::new(None),
            keep_running: Rc::new(Cell::new(keep_running)),
            hook_runner,
            hook_failure_rx: RefCell::new(Some(hook_failure_rx)),
            hook_failure_throttle: RefCell::new(hooks::HookFailureThrottle::new(
                hooks::HOOK_FAILURE_THROTTLE_INTERVAL,
            )),
            friction: coach::FrictionPresenter::default(),
            #[cfg(not(windows))]
            sent: RefCell::default(),
        })
    }

    fn show(self: &Rc<Self>, page: Option<&str>) -> Rc<Ctx> {
        let is_gone = |ctx: &mut Rc<Ctx>| !ctx.window.is_realized();
        drop(self.ui.borrow_mut().take_if(is_gone));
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
                    self.semantic.clone(),
                    self.keep_running.clone(),
                );
                // Tests and development aids shouldn't change how the user's window opens.
                if !cfg!(test) && !window::debug_run() {
                    if let Some(saved) = prefs::load_window() {
                        window::size::restore(&ctx.window, saved);
                    }
                    window::size::watch(&ctx.window, prefs::save_window);
                }
                ctx
            })
            .clone();
        ctx.window.present();
        if let Some(p) = page {
            ctx.go(p);
        }
        if let Some(mini) = &*self.mini_timer.borrow() {
            mini.forget_news();
        }
        ctx
    }

    fn ensure_mini_timer(self: &Rc<Self>) -> Rc<MiniTimer> {
        let new = || {
            let callbacks = MiniTimerCallbacks {
                on_action: Rc::new(weak!([app = self], |action: Action| app.handle(action))),
                on_error: Rc::new(weak!([app = self], |e: &ClientError| app.report_error(e))),
                on_closed: Rc::new(weak!([app = self], || app.on_mini_timer_closed())),
            };
            MiniTimer::new(&self.app, self.store.clone(), callbacks)
        };
        self.mini_timer.borrow_mut().get_or_insert_with(new).clone()
    }

    fn toggle_mini_timer(self: &Rc<Self>) {
        self.ensure_mini_timer().toggle();
    }

    fn on_mini_timer_closed(&self) {
        let window = self.ui.borrow().as_ref().map(|ctx| ctx.window.clone());
        if !self.keep_running.get() && !window.is_some_and(|w| w.is_visible()) {
            self.request_quit();
        }
    }

    fn send(
        self: &Rc<Self>,
        id: &str,
        title: &str,
        body: &str,
        urgency: NotificationUrgency,
        default_action: &'static str,
    ) -> bool {
        // GLib's own notifications don't work here, and trying holds up the
        // app for five seconds.
        #[cfg(windows)]
        {
            let _ = id;
            let page = target_page(default_action);
            !crate::platform::tray::notify(title, body, urgency, page)
                && self.toast_instead(title, body, urgency, page)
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

    /// Shows news that can't be a notification in the window: the urgent ones
    /// open it, and the others only show if it's open already.
    #[cfg(any(windows, test))]
    fn toast_instead(
        self: &Rc<Self>,
        title: &str,
        body: &str,
        urgency: NotificationUrgency,
        page: Option<&str>,
    ) -> bool {
        let ui = self.ui.borrow().clone();
        let ctx = if urgency.is_urgent() {
            Some(self.show(page))
        } else {
            ui.filter(|ctx| ctx.window.is_visible())
        };
        if let Some(ctx) = ctx {
            ctx.toast(&toast_message(title, body));
            true
        } else {
            false
        }
    }

    fn notify(self: &Rc<Self>, events: Vec<Event>) {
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
            let news = News::of(&ev).filter(|_| prefs::load_coach_pops_up());
            let ui = self.ui.borrow().clone();
            if ev.kind == "coach_session_ended" {
                let session_id = ev
                    .body
                    .split('|')
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if session_id.as_deref().is_some_and(coach::was_reviewed) {
                    continue;
                }
                // Behind other windows, nobody sees it.
                let is_seen =
                    |c: &Rc<Ctx>| c.window.is_active() || news.is_none() && c.window.is_visible();
                if let Some(ctx) = ui.as_ref().filter(|ctx| is_seen(ctx)) {
                    coach::open_new_review(ctx, session_id);
                    continue;
                }
            }
            if let Some(news) = news {
                // The coach's page says it, too.
                let is_open = |c: Rc<Ctx>| c.window.is_active() && c.current_page() == "coach";
                if !ui.is_some_and(is_open) {
                    self.ensure_mini_timer().say(news);
                }
                // Elsewhere, other windows may hide the mini timer.
                if cfg!(windows) {
                    continue;
                }
            }
            if let Some((urgency, id, action)) = notice(&ev) {
                let body = if ev.kind == "coach_session_ended" {
                    ev.body
                        .split_once('|')
                        .map(|(_, intent)| format!("Review ready for “{intent}”"))
                        .unwrap_or_else(|| ev.body.clone())
                } else {
                    ev.body.clone()
                };
                self.send(&id, &ev.title, &body, urgency, action);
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

    /// Sends a request from the tray. An error becomes a notification.
    fn request<T: Send + 'static>(
        self: &Rc<Self>,
        op: impl FnOnce(&Client) -> client::Result<T> + Send + 'static,
    ) -> impl Future<Output = Option<T>> + 'static {
        let (result, app) = (self.store.run(op), self.clone());
        async move { result.await.inspect_err(|e| app.report_error(e)).ok() }
    }

    fn request_quit(&self) {
        let ui = self.ui.borrow().clone();
        let gapp = self.app.clone();
        spawn(async move {
            if let Some(ctx) = ui.filter(|ctx| ctx.has_unsaved_editor_changes()) {
                ctx.window.present();
                if !ctx.may_discard_edits().await {
                    return;
                }
            }
            gapp.quit();
        });
    }

    /// Starts a block or adds time to it. A lock needs a confirmation.
    async fn start(self: Rc<Self>, id: String, minutes: u32, adds: bool) {
        let Some(block) = self.store.block(&id) else {
            return;
        };
        if needs_confirmation(&block) {
            return dialogs::start(&self.show(Some("focus")), &block, Some(minutes));
        }
        let minutes = if adds {
            dialogs::effective_minutes(&block, minutes)
        } else {
            minutes
        };
        let start = with!([id], move |c: &Client| c.start_block(&id, minutes, None));
        if self.request(start).await.is_some() && !adds {
            prefs::save_last_start(&id, minutes);
        }
    }

    async fn skip_next_schedule(self: Rc<Self>, id: String) {
        if !self
            .store
            .block(&id)
            .is_some_and(|b| schedule_skip_needs_dialog(&b))
        {
            let skip = with!([id], move |c: &Client| c.skip_next_schedule(&id));
            match self.store.run(skip).await {
                Ok(_) => return,
                Err(e) if e.code() == Some(ErrorCode::Cooldown) => {}
                Err(e) => return self.report_error(&e),
            }
        }
        if let Some(block) = self.store.block(&id) {
            dialogs::skip_next_schedule(&self.show(Some("focus")), &block);
        }
    }

    async fn freeze(self: Rc<Self>, minutes: u32) {
        let ctx = self.show(Some("freeze"));
        if dialogs::confirm_freeze(&ctx, minutes, false).await {
            ctx.act(move |c| c.freeze(minutes)).await;
        }
    }

    async fn resume_freeze_schedule(self: Rc<Self>) {
        let locks_now = self.store.status().is_some_and(|s| {
            let now = deepwork_core::now();
            freeze_restore_window(&s.settings, s.freeze_skip_until, now).is_some()
        });
        if locks_now {
            self.show(Some("freeze")).resume_freeze_schedule.call(&());
        } else {
            self.request(|c| c.resume_freeze_schedule()).await;
        }
    }

    fn handle(self: &Rc<Self>, action: Action) {
        let app = self.clone();
        let with_block = |id: &str, open: fn(&Rc<Ctx>, &BlockStatus)| {
            if let Some(block) = self.store.block(id) {
                open(&self.show(Some("focus")), &block);
            }
        };
        match action {
            Action::Open(page) => drop(self.show(page)),
            Action::Start(id, minutes) => spawn(app.start(id, minutes, false)),
            Action::AddTime(id, minutes) => spawn(app.start(id, minutes, true)),
            Action::StartCustom(id) => with_block(&id, |ctx, b| dialogs::start(ctx, b, None)),
            Action::Stop(id) => with_block(&id, dialogs::confirm_stop),
            Action::Unlock(id) => with_block(&id, dialogs::unlock),
            Action::Break(id) => with_block(&id, dialogs::take_break),
            Action::PauseSchedule(id) => with_block(&id, dialogs::pause_schedule),
            Action::SkipNextSchedule(id) => spawn(app.skip_next_schedule(id)),
            Action::Freeze(minutes) => spawn(app.freeze(minutes)),
            Action::SkipNextFreeze => self.show(Some("freeze")).skip_next_freeze.call(&()),
            Action::ResumeFreezeSchedule => spawn(app.resume_freeze_schedule()),
            Action::EndBreak(id) => spawn(self.request(move |c| c.end_break(&id))),
            Action::ResumeSchedule(id) => spawn(self.request(move |c| c.resume_schedule(&id))),
            Action::ToggleTimer => spawn(self.store.refresh()),
            Action::ToggleMiniTimer => self.toggle_mini_timer(),
            Action::ToggleAudioMute => drop(self.audio.toggle_muted()),
            Action::StartCoach => {
                self.show(Some("coach")).plan_session.call(&());
            }
            Action::StopCoach => {
                let app = self.clone();
                spawn(async move {
                    if let Some(Some(review)) = app.request(|c| c.stop_coach_session()).await {
                        let ctx = app.show(Some("coach"));
                        coach::show_new_review(&ctx, &review);
                    }
                });
            }
            Action::ReviewCoach => coach::open_latest_review(&self.show(Some("coach"))),
            Action::Quit => self.request_quit(),
        }
    }

    fn handle_global_hotkey(self: &Rc<Self>) {
        let target = resolve_hotkey_target(self.store.status().as_deref(), &prefs::load());
        let (id, text, urgency, action) = match target {
            HotkeyTarget::Start {
                block_id,
                duration_minutes,
            } => {
                return self.handle(Action::Start(block_id, duration_minutes));
            }
            HotkeyTarget::ServiceOffline => match self.store.error() {
                Some(err) => return self.report_error(&err),
                None => (
                    "deepwork-error",
                    "Cannot start focus block: the DeepWork service is offline.",
                    NotificationUrgency::Error,
                    "app.show",
                ),
            },
            HotkeyTarget::NoBlocks => (
                "deepwork-hotkey",
                "No focus blocks exist yet. Open DeepWork to create one.",
                NotificationUrgency::Info,
                "app.open-focus",
            ),
            HotkeyTarget::ConfiguredBlockMissing { .. } => (
                "deepwork-hotkey",
                "The block assigned to your global shortcut no longer exists. Pick another block in Settings.",
                NotificationUrgency::Warning,
                "app.show",
            ),
        };
        self.send(id, "DeepWork", text, urgency, action);
    }
}

/// The page that a click on a notification opens.
#[cfg(any(windows, test))]
fn target_page(action: &'static str) -> Option<&'static str> {
    action.strip_prefix("app.open-")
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
    type Run = fn(&Rc<App>);
    let actions: [(&str, Run); 9] = [
        ("show", |app| drop(app.show(None))),
        ("open-focus", |app| drop(app.show(Some("focus")))),
        ("open-coach", |app| drop(app.show(Some("coach")))),
        ("open-freeze", |app| drop(app.show(Some("freeze")))),
        ("open-settings", |app| drop(app.show(Some("settings")))),
        ("toggle-mini-timer", App::toggle_mini_timer),
        ("blocking-limits", |app| {
            dialogs::blocking_limits(app.app.active_window().as_ref())
        }),
        ("shortcuts", |app| {
            let (window, shortcut) = (app.app.active_window(), prefs::load_global_shortcut());
            dialogs::present_shortcuts_window(window.as_ref(), &shortcut, &app.hotkeys.status());
        }),
        ("about", |app| present_about_dialog(&app.app)),
        ("quit", |app| app.request_quit()),
    ];
    gapp.add_action_entries(actions.map(|(name, run)| {
        let run = weak!([app], |_: &_, _: &_, _: Option<&_>| run(&app));
        gio::ActionEntry::builder(name).activate(run).build()
    }));
    for (action, keys) in APP_ACCELERATORS {
        gapp.set_accels_for_action(action, &[keys]);
    }
}

fn start_background_services(gapp: &adw::Application, app: &Rc<App>) {
    let store = app.store.clone();
    spawn(store.refresh());
    spawn(store.refresh_stats());

    // Top-bar / system-tray indicator.
    let tray = Tray::start(
        gapp,
        weak!([app], |action| app.handle(action)),
        // With a tray icon there is always a way back to the window.
        weak!([app], || {
            app.keep_running.set(true);
            std::mem::forget(app.app.hold());
        }),
    );
    match tray {
        Ok(tray) => {
            tray.update(&store);
            store.subscribe(with!([store], move || tray.update(&store)));
        }
        Err(e) => eprintln!("deepwork: no tray icon: {e}"),
    }

    // Started after the tray, whose window gets them on Windows.
    app.hotkeys
        .start(gapp, weak!([app], || app.handle_global_hotkey()));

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
        glib_unix::unix_signal_add_local(
            signal,
            with!([gapp], move || {
                gapp.quit();
                glib::ControlFlow::Break
            }),
        );
    }

    store.poll_in_background(weak!([app], |events| app.notify(events)));

    // Watch for Stage 2 Focus Coach friction prompts destined for the desktop modal
    // (desktop apps and Chromium tabs, since Firefox uses its in-page overlay).
    store.subscribe(weak!([app], || {
        let Some(status) = app.store.status() else {
            return;
        };
        if app.friction.needs_present(status.coach.as_ref()) {
            let ctx = app.show(Some("coach"));
            app.friction.sync(&ctx, status.coach.as_ref());
        } else if let Some(ctx) = app.ui.borrow().clone() {
            app.friction.sync(&ctx, status.coach.as_ref());
        }
    }));

    // Rates window titles while a session runs, also without a window.
    store.subscribe(weak!([semantic = app.semantic], || semantic.follow_session()));

    let mini = app.ensure_mini_timer();
    if prefs::load_mini_timer_enabled() {
        mini.show(false);
    }
    if let Ok(path) = std::env::var("DEEPWORK_DEBUG_MINI_SHOT")
        && !path.trim().is_empty()
    {
        mini.show(false);
        let win = mini.window().clone();
        glib::timeout_add_local_once(
            std::time::Duration::from_millis(2500),
            with!([gapp], move || {
                window::save_shot(win.upcast_ref(), path.as_ref());
                gapp.quit();
            }),
        );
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
        && std::env::var_os("DEEPWORK_DEBUG_MINI_SHOT").is_none()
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
    let muted = with!([store], move |audio: &AudioController| {
        store.set_audio_muted(audio.is_muted())
    });
    audio.subscribe(weak!([audio], || muted(&audio)));
    let app = App::new(adw_app.clone(), store, audio, background);
    let skip_first_window = Rc::new(Cell::new(background));

    adw_app.connect_startup(with!([app], move |gapp| {
        load_style();
        gtk::Window::set_default_icon_name(APP_ID);
        if background {
            // Keep running without a window for the tray and notifications.
            std::mem::forget(gapp.hold());
        }
        register_app_actions(gapp, &app);
        start_background_services(gapp, &app);
    }));

    adw_app.connect_activate(with!([app], move |_| {
        if skip_first_window.replace(false) {
            return;
        }
        app.show(None);
    }));

    // GTK doesn't know our flags; keep only the program name.
    adw_app.run_with_args(&["deepwork"])
}

#[cfg(test)]
mod tests;

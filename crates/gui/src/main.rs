//! DeepWork — GTK4/libadwaita front-end.

// No console window behind the app on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod a11y;
mod announce;
mod apps;
mod dialogs;
mod editor;
mod pages;
mod platform;
mod store;
mod theme;
mod util;
mod widgets;
mod window;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::platform::tray::Tray;
use crate::platform::{Action, NotificationUrgency};
use crate::store::Store;
use crate::window::Ctx;

pub const APP_ID: &str = "io.github.ichbinstudent.DeepWork";
pub const REPO_URL: &str = "https://github.com/ichbinstudent/deepwork";
pub const TROUBLESHOOTING_URL: &str =
    "https://github.com/ichbinstudent/deepwork/blob/main/docs/TROUBLESHOOTING.md";
const RESOURCE_PREFIX: &str = "/io/github/ichbinstudent/DeepWork";

fn load_style() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_resource(&format!("{RESOURCE_PREFIX}/style.css"));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    gtk::IconTheme::for_display(&display).add_resource_path(&format!("{RESOURCE_PREFIX}/icons"));
}

fn event_urgency(kind: &str) -> Option<NotificationUrgency> {
    match kind {
        "hardcore_break" => Some(NotificationUrgency::Warning),
        "app_blocked" | "block_started" | "block_ended" | "break_started" | "break_ended"
        | "frozen" | "thawed" | "clock" => Some(NotificationUrgency::Info),
        _ => None,
    }
}

fn notification_id(ev: &deepwork_core::protocol::Event) -> String {
    if ev.kind == "app_blocked" {
        // Shared id so repeated "app blocked" messages replace each other.
        "deepwork-app_blocked".to_string()
    } else {
        format!("deepwork-{}-{}", ev.kind, ev.seq)
    }
}

fn notification_priority(urgency: NotificationUrgency) -> gio::NotificationPriority {
    match urgency {
        NotificationUrgency::Info => gio::NotificationPriority::Normal,
        NotificationUrgency::Warning => gio::NotificationPriority::Urgent,
        NotificationUrgency::Error => gio::NotificationPriority::High,
    }
}

#[cfg(any(windows, test))]
fn toast_message(title: &str, body: &str) -> String {
    if title.is_empty() || title == "DeepWork" {
        body.to_string()
    } else if body.is_empty() {
        title.to_string()
    } else {
        format!("{title} — {body}")
    }
}

fn build_notification(title: &str, body: &str, urgency: NotificationUrgency) -> gio::Notification {
    let n = gio::Notification::new(title);
    n.set_body(Some(body));
    n.set_icon(&gio::ThemedIcon::new(APP_ID));
    n.set_default_action("app.show");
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

/// Everything the app-level callbacks share.
struct App {
    app: adw::Application,
    store: Rc<Store>,
    ui: RefCell<Option<Rc<Ctx>>>,
    /// Hide instead of quitting when the window closes (tray or background mode).
    keep_running: Rc<Cell<bool>>,
}

impl App {
    fn show(&self, page: Option<&str>) -> Rc<Ctx> {
        let ctx = self
            .ui
            .borrow_mut()
            .get_or_insert_with(|| {
                window::build(&self.app, self.store.clone(), self.keep_running.clone())
            })
            .clone();
        ctx.window.present();
        if let Some(p) = page {
            ctx.go(p);
        }
        ctx
    }

    fn send(&self, id: &str, title: &str, body: &str, urgency: NotificationUrgency) {
        #[cfg(windows)]
        {
            if crate::platform::tray::notify(title, body, urgency) {
                return;
            }
            if urgency.is_urgent() {
                let ctx = self.show(None);
                ctx.toast(&toast_message(title, body));
                return;
            }
        }
        let n = build_notification(title, body, urgency);
        self.app.send_notification(Some(id), &n);
    }

    fn notify(&self, events: Vec<deepwork_core::protocol::Event>) {
        for ev in events {
            if let Some(urgency) = event_urgency(&ev.kind) {
                let id = notification_id(&ev);
                self.send(&id, &ev.title, &ev.body, urgency);
            }
        }
    }

    /// Run a daemon request from the tray on the background worker; errors
    /// become desktop notifications.
    fn report<T: Send + 'static>(
        self: &Rc<Self>,
        op: impl FnOnce(&deepwork_core::client::Client) -> deepwork_core::client::Result<T>
        + Send
        + 'static,
    ) {
        let app = Rc::downgrade(self);
        self.store.run_and_refresh(op, move |r| {
            if let Err(e) = r
                && let Some(app) = app.upgrade()
            {
                app.send(
                    "deepwork-error",
                    "DeepWork",
                    &e.to_string(),
                    NotificationUrgency::Error,
                );
            }
        });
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
            Action::Start(id, m) => {
                if let Some(b) = self.store.block(&id) {
                    match tray_start_decision(&b, m, false) {
                        TrayStartDecision::Confirm(m) => {
                            dialogs::start(&self.show(Some("focus")), &b, Some(m));
                        }
                        TrayStartDecision::Execute(m) => {
                            self.report(move |c| c.start_block(&id, m));
                        }
                    }
                }
            }
            Action::AddTime(id, m) => {
                if let Some(b) = self.store.block(&id) {
                    match tray_start_decision(&b, m, true) {
                        TrayStartDecision::Confirm(m) => {
                            dialogs::start(&self.show(Some("focus")), &b, Some(m));
                        }
                        TrayStartDecision::Execute(m) => {
                            self.report(move |c| c.start_block(&id, m));
                        }
                    }
                }
            }
            Action::Stop(id) => with_block(&id, &|ctx, b| {
                if b.config.lock == deepwork_core::model::LockKind::None {
                    dialogs::confirm_stop(ctx, b);
                } else {
                    let id = b.id.clone();
                    ctx.act(move |c| c.stop_block(&id), |_| {});
                }
            }),
            Action::EndBreak(id) => self.report(move |c| c.end_break(&id)),
            Action::StartCustom(id) => with_block(&id, &|ctx, b| dialogs::start(ctx, b, None)),
            Action::Unlock(id) => with_block(&id, &|ctx, b| dialogs::unlock(ctx, b)),
            Action::Break(id) => with_block(&id, &|ctx, b| dialogs::take_break(ctx, b)),
            Action::ToggleTimer => self.store.refresh(),
            Action::Quit => self.app.quit(),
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

fn main() -> glib::ExitCode {
    #[cfg(windows)]
    use_bundled_image_loaders();
    gio::resources_register_include!("deepwork.gresource").expect("embedded resources");

    if std::env::args().any(|a| a == "--version") {
        println!("deepwork {}", deepwork_core::VERSION);
        return glib::ExitCode::SUCCESS;
    }
    let background = std::env::args().any(|a| a == "--background");
    #[cfg(windows)]
    platform::windows::set_app_id();
    #[cfg(windows)]
    platform::windows::fine_timer();
    platform::apps::preload();
    // One copy per user: a second one shows the first one's window instead.
    #[cfg(windows)]
    if std::env::var_os("DEEPWORK_DEBUG_SHOT").is_none()
        && std::env::var_os("DEEPWORK_DEBUG_FPS").is_none()
        && platform::windows::hand_over_to_running_copy(background)
    {
        return glib::ExitCode::SUCCESS;
    }
    let adw_app = adw::Application::builder().application_id(APP_ID).build();
    let app = Rc::new(App {
        app: adw_app.clone(),
        store: Rc::new(Store::new()),
        ui: RefCell::new(None),
        keep_running: Rc::new(Cell::new(background)),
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

            let show = {
                let app = Rc::downgrade(&app);
                gio::ActionEntry::builder("show")
                    .activate(move |_: &adw::Application, _, _| {
                        if let Some(app) = app.upgrade() {
                            app.show(None);
                        }
                    })
                    .build()
            };
            let about = gio::ActionEntry::builder("about")
                .activate(|gapp: &adw::Application, _, _| {
                    let dialog = adw::AboutDialog::builder()
                        .application_name("DeepWork")
                        .application_icon(APP_ID)
                        .version(if deepwork_core::VERSION.starts_with("0.") {
                            format!("{} (beta)", deepwork_core::VERSION)
                        } else {
                            deepwork_core::VERSION.to_string()
                        })
                        .developer_name("DeepWork contributors")
                        .website(REPO_URL)
                        .issue_url("https://github.com/ichbinstudent/deepwork/issues")
                        .license_type(gtk::License::Gpl30)
                        .comments("Block distracting websites and apps, on a schedule or on demand, with locks you can't easily talk your way out of.")
                        .build();
                    dialog.present(gapp.active_window().as_ref());
                })
                .build();
            let quit = gio::ActionEntry::builder("quit")
                .activate(|gapp: &adw::Application, _, _| gapp.quit())
                .build();
            gapp.add_action_entries([show, about, quit]);
            gapp.set_accels_for_action("app.quit", &["<Control>q"]);
            gapp.set_accels_for_action("window.close", &["<Control>w"]);

            let store = app.store.clone();
            store.refresh();
            store.refresh_stats();

            // Top-bar / system-tray indicator.
            {
                let (a1, a2) = (Rc::downgrade(&app), Rc::downgrade(&app));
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
            }

            let weak_app = Rc::downgrade(&app);
            store.poll_in_background(move |events| {
                if let Some(app) = weak_app.upgrade() {
                    app.notify(events);
                }
            });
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
mod tests {
    use super::*;
    use crate::platform::tray_menu::test_util::block;
    use deepwork_core::model::LockKind;
    use deepwork_core::protocol::Event;

    fn event(seq: u64, kind: &str) -> Event {
        Event {
            seq,
            ts: 1_700_000_000.0,
            kind: kind.into(),
            title: "Title".into(),
            body: "Body".into(),
        }
    }

    #[test]
    fn event_urgency_allowlist_and_levels() {
        assert_eq!(
            event_urgency("hardcore_break"),
            Some(NotificationUrgency::Warning)
        );
        assert!(NotificationUrgency::Warning.is_urgent());
        assert!(NotificationUrgency::Error.is_urgent());
        assert!(!NotificationUrgency::Info.is_urgent());

        for kind in [
            "app_blocked",
            "block_started",
            "block_ended",
            "break_started",
            "break_ended",
            "frozen",
            "thawed",
            "clock",
        ] {
            assert_eq!(
                event_urgency(kind),
                Some(NotificationUrgency::Info),
                "expected Info for {kind}"
            );
        }
        assert_eq!(event_urgency("unknown"), None);
    }

    #[test]
    fn notification_id_is_unique_for_lifecycle_and_shared_for_app_blocked() {
        assert_eq!(
            notification_id(&event(1, "block_started")),
            "deepwork-block_started-1"
        );
        assert_eq!(
            notification_id(&event(2, "block_started")),
            "deepwork-block_started-2"
        );
        assert_eq!(
            notification_id(&event(3, "break_started")),
            "deepwork-break_started-3"
        );
        assert_eq!(
            notification_id(&event(4, "break_ended")),
            "deepwork-break_ended-4"
        );
        assert_eq!(
            notification_id(&event(5, "hardcore_break")),
            "deepwork-hardcore_break-5"
        );
        assert_eq!(
            notification_id(&event(10, "app_blocked")),
            "deepwork-app_blocked"
        );
        assert_eq!(
            notification_id(&event(11, "app_blocked")),
            "deepwork-app_blocked"
        );
    }

    #[test]
    fn notification_priority_and_build() {
        assert_eq!(
            notification_priority(NotificationUrgency::Info),
            gio::NotificationPriority::Normal
        );
        assert_eq!(
            notification_priority(NotificationUrgency::Warning),
            gio::NotificationPriority::Urgent
        );
        assert_eq!(
            notification_priority(NotificationUrgency::Error),
            gio::NotificationPriority::High
        );
        // Verify constructing gio::Notification with default action & priority works headlessly.
        let _ = build_notification("Title", "Body", NotificationUrgency::Info);
        let _ = build_notification("Hardcore", "Recovery window", NotificationUrgency::Warning);
        let _ = build_notification("DeepWork", "Error", NotificationUrgency::Error);
    }

    #[test]
    fn toast_message_formats_errors_and_alerts() {
        assert_eq!(
            toast_message("DeepWork", "Block is locked"),
            "Block is locked"
        );
        assert_eq!(toast_message("", "Block is locked"), "Block is locked");
        assert_eq!(toast_message("Headline", ""), "Headline");
        assert_eq!(
            toast_message(
                "Administrator rights are back for an hour",
                "Hardcore mode resumes after 15:00."
            ),
            "Administrator rights are back for an hour — Hardcore mode resumes after 15:00."
        );
    }

    #[test]
    fn locked_blocks_require_confirmation_for_tray_start_and_add_time() {
        for lock in LockKind::ALL {
            let mut idle = block(false, false);
            idle.config.lock = lock;
            let expected_start = if lock == LockKind::None {
                TrayStartDecision::Execute(120)
            } else {
                TrayStartDecision::Confirm(120)
            };
            assert_eq!(tray_start_decision(&idle, 120, false), expected_start);

            let mut active = block(true, lock != LockKind::None);
            active.config.lock = lock;
            let expected_add = if lock == LockKind::None {
                TrayStartDecision::Execute(60)
            } else {
                TrayStartDecision::Confirm(60)
            };
            assert_eq!(tray_start_decision(&active, 60, true), expected_add);
        }

        // An active block marked locked requires confirmation even if lock is None.
        let mut locked_none = block(true, true);
        locked_none.config.lock = LockKind::None;
        assert_eq!(
            tray_start_decision(&locked_none, 15, true),
            TrayStartDecision::Confirm(15)
        );
    }
}

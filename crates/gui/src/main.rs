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

use crate::platform::Action;
use crate::platform::tray::Tray;
use crate::store::Store;
use crate::window::Ctx;

pub const APP_ID: &str = "io.github.ichbinstudent.DeepWork";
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

fn notification_spec(
    ev: &deepwork_core::protocol::Event,
) -> Option<(String, Option<&'static str>)> {
    if matches!(
        ev.kind.as_str(),
        "app_blocked"
            | "site_blocked"
            | "block_started"
            | "block_ended"
            | "frozen"
            | "thawed"
            | "clock"
    ) {
        let action = (ev.kind == "site_blocked").then_some("app.open-focus");
        Some((format!("deepwork-{}", ev.kind), action))
    } else {
        None
    }
}

fn build_notification(title: &str, body: &str, default_action: Option<&str>) -> gio::Notification {
    let n = gio::Notification::new(title);
    n.set_body(Some(body));
    n.set_icon(&gio::ThemedIcon::new(APP_ID));
    if let Some(action) = default_action {
        n.set_default_action(action);
    }
    n
}

fn send(app: &adw::Application, id: &str, title: &str, body: &str, default_action: Option<&str>) {
    #[cfg(windows)]
    if crate::platform::tray::notify(title, body) {
        return;
    }
    let n = build_notification(title, body, default_action);
    app.send_notification(Some(id), &n);
}

fn notify(app: &adw::Application, events: Vec<deepwork_core::protocol::Event>) {
    for ev in events {
        if let Some((id, action)) = notification_spec(&ev) {
            // One id per kind so repeated "app blocked" / "site blocked" messages replace each other.
            send(app, &id, &ev.title, &ev.body, action);
        }
    }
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

    /// Run a daemon request from the tray on the background worker; errors
    /// become desktop notifications.
    fn report<T: Send + 'static>(
        &self,
        op: impl FnOnce(&deepwork_core::client::Client) -> deepwork_core::client::Result<T>
        + Send
        + 'static,
    ) {
        let app = self.app.clone();
        self.store.run_and_refresh(op, move |r| {
            if let Err(e) = r {
                send(&app, "deepwork-error", "DeepWork", &e.to_string(), None);
            }
        });
    }

    fn handle(&self, action: Action) {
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
                        .website("https://github.com/ichbinstudent/deepwork")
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
            let open_focus = {
                let app = Rc::downgrade(&app);
                gio::ActionEntry::builder("open-focus")
                    .activate(move |_: &adw::Application, _, _| {
                        if let Some(app) = app.upgrade() {
                            app.show(Some("focus"));
                        }
                    })
                    .build()
            };
            gapp.add_action_entries([about, quit, open_focus]);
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

            let weak_app = gapp.downgrade();
            store.poll_in_background(move |events| {
                if let Some(gapp) = weak_app.upgrade() {
                    notify(&gapp, events);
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

    fn sample_event(kind: &str) -> Event {
        Event {
            seq: 1,
            ts: 1_700_000_000.0,
            kind: kind.into(),
            title: "reddit.com is blocked".into(),
            body: "Blocked by “Focus” · unblocks in 30 min".into(),
        }
    }

    #[test]
    fn site_blocked_event_uses_single_replacement_id_and_focus_action() {
        let ev = sample_event("site_blocked");
        let spec = notification_spec(&ev);
        assert_eq!(
            spec,
            Some(("deepwork-site_blocked".to_string(), Some("app.open-focus")))
        );

        // Constructing the gio::Notification with the default action succeeds headlessly.
        let (id, action) = spec.unwrap();
        assert_eq!(id, "deepwork-site_blocked");
        let _notification = build_notification(&ev.title, &ev.body, action);
    }

    #[test]
    fn other_event_kinds_preserve_ids_and_ignore_unknown_kinds() {
        assert_eq!(
            notification_spec(&sample_event("app_blocked")),
            Some(("deepwork-app_blocked".to_string(), None))
        );
        assert_eq!(
            notification_spec(&sample_event("block_started")),
            Some(("deepwork-block_started".to_string(), None))
        );
        assert_eq!(notification_spec(&sample_event("unknown_event")), None);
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

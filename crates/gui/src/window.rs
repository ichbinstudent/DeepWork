//! Main window: sidebar navigation, pages, toasts and the offline screen.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::{self, ClientError, OfflineKind};
use gtk::gio;

use crate::a11y;
use crate::announce::Announcer;
use crate::pages;
use crate::store::Store;
use crate::util::{decorative_icon, set_accessible_name};

type GoTo = Box<dyn Fn(&str)>;

/// Everything pages need to talk to each other.
pub struct Ctx {
    pub store: Rc<Store>,
    pub window: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    /// Navigation stack of the "Blocks" page (the editor is pushed here).
    pub blocks_nav: adw::NavigationView,
    /// Fires when the window gets narrow, so pages can adapt.
    pub narrow: adw::Breakpoint,
    go_to: RefCell<Option<GoTo>>,
    announcer: RefCell<Announcer>,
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
        if !message.trim().is_empty() {
            self.window
                .upcast_ref::<gtk::Widget>()
                .announce(message, priority);
        }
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
                ctx.toast(&e.to_string());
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
        name: "blocks",
        title: "Blocks",
        icon: "dw-shield-symbolic",
        action: "nav-blocks",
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

fn navigate_to(
    list: &gtk::ListBox,
    stack: &gtk::Stack,
    content: &adw::NavigationPage,
    split: &adw::NavigationSplitView,
    name: &str,
) {
    let Some(item) = NAV.iter().find(|i| i.name == name) else {
        return;
    };
    let mut i = 0;
    while let Some(row) = list.row_at_index(i) {
        if row.widget_name() == item.name {
            list.select_row(Some(&row));
            break;
        }
        i += 1;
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

#[derive(Clone)]
struct OfflinePage {
    widget: gtk::Widget,
    retry: gtk::Button,
    status: adw::StatusPage,
    cmd: gtk::Label,
}

struct OfflineDisplay {
    sidebar_label: &'static str,
    announce_state: String,
    announce_message: String,
}

impl OfflinePage {
    fn new(store: &Rc<Store>) -> Self {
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
        inner.append(&guide);
        let status = adw::StatusPage::builder()
            .icon_name("dw-shield-symbolic")
            .title("The DeepWork service isn't running")
            .description(OFFLINE_HELP)
            .child(&inner)
            .vexpand(true)
            .build();
        let s = store.clone();
        retry.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn = btn.clone();
            s.refresh_then(move || btn.set_sensitive(true));
        });
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        tv.set_content(Some(&status));
        Self {
            widget: tv.upcast(),
            retry,
            status,
            cmd,
        }
    }

    fn update(&self, err: Option<&ClientError>) -> OfflineDisplay {
        let kind = err
            .map(ClientError::offline_kind)
            .unwrap_or(OfflineKind::ServiceStopped);
        match kind {
            OfflineKind::ServiceStopped => {
                self.status.set_icon_name(Some("dw-shield-symbolic"));
                self.status.set_title("The DeepWork service isn't running");
                self.status.set_description(Some(OFFLINE_HELP));
                self.cmd.set_label(START_SERVICE);
                self.cmd.set_visible(true);
                OfflineDisplay {
                    sidebar_label: "Service offline",
                    announce_state: "offline:stopped".into(),
                    announce_message: "The DeepWork service isn't running.".into(),
                }
            }
            OfflineKind::PermissionDenied => {
                self.status.set_icon_name(Some("changes-prevent-symbolic"));
                self.status
                    .set_title("You aren't allowed to control DeepWork");
                self.status.set_description(Some(PERMISSION_HELP));
                self.cmd.set_label(PERMISSION_CMD);
                self.cmd.set_visible(true);
                OfflineDisplay {
                    sidebar_label: "Access denied",
                    announce_state: "offline:permission_denied".into(),
                    announce_message: "You aren't allowed to control DeepWork. Check \
                        allowed_users in the DeepWork configuration."
                        .into(),
                }
            }
            OfflineKind::PipeSpoofed => {
                self.status.set_icon_name(Some("dialog-warning-symbolic"));
                self.status
                    .set_title("Another program is posing as the DeepWork service");
                self.status.set_description(Some(PIPE_SPOOFED_HELP));
                self.cmd.set_visible(false);
                OfflineDisplay {
                    sidebar_label: "Service warning",
                    announce_state: "offline:pipe_spoofed".into(),
                    announce_message: "Security warning: another program is posing as the \
                        DeepWork service. Restart the computer."
                        .into(),
                }
            }
            OfflineKind::Other => {
                let raw = err
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "Unknown error".into());
                let escaped = gtk::glib::markup_escape_text(&raw);
                self.status.set_icon_name(Some("dialog-error-symbolic"));
                self.status.set_title("Can't reach the DeepWork service");
                self.status.set_description(Some(escaped.as_str()));
                self.cmd.set_visible(false);
                OfflineDisplay {
                    sidebar_label: "Service error",
                    announce_state: format!("offline:other:{raw}"),
                    announce_message: format!("Can't reach the DeepWork service: {raw}"),
                }
            }
        }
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
        .css_classes(["dim-label"])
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
    window.add_breakpoint(narrow.clone());

    let ctx = Rc::new(Ctx {
        store: store.clone(),
        window: window.clone(),
        toasts: toasts.clone(),
        blocks_nav: adw::NavigationView::new(),
        narrow: narrow.clone(),
        go_to: RefCell::new(None),
        announcer: RefCell::new(Announcer::new()),
    });

    // ---------------------------------------------------------------- content
    // Not homogeneous: the window's minimum size follows the visible page only.
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    stack.add_named(&pages::dashboard::build(&ctx), Some("focus"));
    stack.add_named(&pages::blocks::build(&ctx), Some("blocks"));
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
    menu.append(Some("About DeepWork"), Some("app.about"));
    menu.append(Some("Quit"), Some("app.quit"));
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Main menu")
        .menu_model(&menu)
        .primary(true)
        .build();
    set_accessible_name(&menu_btn, "Main menu");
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

    {
        let stack = stack.clone();
        let content = content.clone();
        let split = split.clone();
        list.connect_row_activated(move |list, row| {
            navigate_to(list, &stack, &content, &split, row.widget_name().as_str());
        });
    }
    {
        let list = list.clone();
        let stack = stack.clone();
        let content = content.clone();
        let split = split.clone();
        *ctx.go_to.borrow_mut() = Some(Box::new(move |name: &str| {
            navigate_to(&list, &stack, &content, &split, name);
        }));
    }
    navigate_to(&list, &stack, &content, &split, NAV[0].name);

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
                    if page == "freeze" && !ctx.store.capabilities().freeze {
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
        .build();
    let offline = OfflinePage::new(&store);
    top.add_named(&loading_page(), Some("loading"));
    top.add_named(&split, Some("main"));
    top.add_named(&offline.widget, Some("offline"));
    // App and service from different versions (e.g. the app was open during
    // an update): it works, but newer features may be missing.
    let mismatch = adw::Banner::builder().button_label("Quit").build();
    {
        let window = window.clone();
        mismatch.connect_button_clicked(move |_| {
            if let Some(app) = window.application() {
                app.quit();
            }
        });
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&mismatch);
    column.append(&top);
    top.set_vexpand(true);
    toasts.set_child(Some(&column));
    window.set_content(Some(&toasts));

    let was_online = Cell::new(None::<bool>);
    let update = {
        let ctx = ctx.clone();
        let store = store.clone();
        let top = top.clone();
        let list = list.clone();
        let mismatch = mismatch.clone();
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
                prev == Some(false) && online && crate::util::has_focus_within(&offline.widget);
            top.set_visible_child_name(if online { "main" } else { "offline" });
            if !online && prev != Some(false) {
                offline.retry.grab_focus();
            } else if focus_in_offline && let Some(row) = list.selected_row() {
                row.grab_focus();
            }
            if online {
                ctx.announce_change(
                    "service",
                    "online",
                    Some("The DeepWork service is running."),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
                // Pages for features this OS doesn't have stay out of the way.
                let caps = store.capabilities();
                let mut i = 0;
                while let Some(row) = list.row_at_index(i) {
                    if row.widget_name() == "freeze" {
                        row.set_visible(caps.freeze);
                    }
                    i += 1;
                }
                let s = store.status().unwrap();
                let differs = !s.version.is_empty() && s.version != deepwork_core::VERSION;
                if differs {
                    let msg = format!(
                        "This app is version {}, the DeepWork service {}. Quit and reopen the app \
                         after updating.",
                        deepwork_core::VERSION,
                        s.version
                    );
                    mismatch.set_title(&msg);
                    ctx.announce_alert(
                        "mismatch",
                        &format!("mismatch:{}", s.version),
                        Some(&msg),
                        gtk::AccessibleAnnouncementPriority::High,
                    );
                } else {
                    ctx.record_announcement_state("mismatch", "ok");
                }
                mismatch.set_revealed(differs);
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
                let err = store.error();
                let display = offline.update(err.as_ref());
                service_dot.add_css_class("offline");
                service_label.set_label(display.sidebar_label);
                ctx.announce_alert(
                    "service",
                    &display.announce_state,
                    Some(&display.announce_message),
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

    window.connect_close_request(move |w| {
        if keep_running.get() {
            w.set_visible(false);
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
                crate::dialogs::choose_app(
                    &ctx2,
                    &installed,
                    deepwork_core::model::AppMode::Block,
                    |_| {},
                );
            }
            (Ok("lists"), Some(b)) => {
                crate::dialogs::choose_lists(&ctx2, b.config.lists.clone(), vec![], |_| {})
            }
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
    glib::timeout_add_local_once(std::time::Duration::from_millis(2500), move || {
        let target: gtk::Widget = win.clone().upcast();
        let (w, h) = (target.width(), target.height());
        eprintln!("debug shot: {} {w}x{h}", target.type_().name());
        let paintable = gtk::WidgetPaintable::new(Some(&target));
        let snap = gtk::Snapshot::new();
        paintable.snapshot(&snap, w as f64, h as f64);
        match (snap.to_node(), win.renderer()) {
            (Some(node), Some(renderer)) => {
                let tex = renderer.render_texture(&node, None);
                if let Err(e) = tex.save_to_png(&path) {
                    eprintln!("debug shot: save failed: {e}");
                }
            }
            (n, r) => eprintln!("debug shot: node={} renderer={}", n.is_some(), r.is_some()),
        }
        if let Some(app) = win.application() {
            app.quit();
        }
    });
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

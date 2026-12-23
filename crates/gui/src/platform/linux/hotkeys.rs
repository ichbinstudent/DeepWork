//! Linux global shortcuts via the XDG Desktop Portal (`org.freedesktop.portal.GlobalShortcuts`).
//!
//! Uses GIO D-Bus directly on the GTK main loop so global hotkeys work on both
//! Wayland and X11 without extra runtime dependencies, and degrades cleanly when
//! the desktop session lacks the GlobalShortcuts portal.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk::gio;
use gtk::glib::{Variant, variant::ObjectPath};
use gtk::prelude::*;

use crate::platform::hotkey_model::{HotkeyBackendKind, HotkeyStatus, parse_accelerator};
use crate::prefs::GlobalShortcutPrefs;

const QUICK_START_SHORTCUT_ID: &str = "start-focus";
const QUICK_START_DESCRIPTION: &str = "Start a focus block";

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";
const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

const UNSUPPORTED_MSG: &str = "Global shortcuts require a desktop environment with the XDG \
GlobalShortcuts portal (such as GNOME 48+, KDE Plasma, or Hyprland).";

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_token(prefix: &str) -> String {
    let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("deepwork_{prefix}_{}_{seq}", std::process::id())
}

fn sender_segment(conn: &gio::DBusConnection) -> Option<String> {
    let unique = conn.unique_name()?;
    let stripped = unique.as_str().trim_start_matches(':');
    Some(stripped.replace('.', "_"))
}

fn request_object_path(conn: &gio::DBusConnection, token: &str) -> Option<String> {
    let sender = sender_segment(conn)?;
    Some(format!(
        "/org/freedesktop/portal/desktop/request/{sender}/{token}"
    ))
}

/// Extract the `trigger_description` for `QUICK_START_SHORTCUT_ID` from a portal `a(sa{sv})` list.
fn extract_trigger_from_shortcuts(shortcuts: &Variant) -> Option<String> {
    let list: Vec<(String, HashMap<String, Variant>)> = shortcuts.get()?;
    for (id, props) in list {
        if id == QUICK_START_SHORTCUT_ID {
            let desc = props
                .get("trigger_description")
                .and_then(|v| v.get::<String>())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            return Some(desc.unwrap_or_default());
        }
    }
    None
}

pub struct GlobalHotkeys {
    conn: RefCell<Option<gio::DBusConnection>>,
    portal_version: Cell<u32>,
    session_handle: RefCell<Option<String>>,
    session_creating: Cell<bool>,
    pending_configure: Cell<bool>,
    activated_sub: RefCell<Option<gio::SignalSubscription>>,
    changed_sub: RefCell<Option<gio::SignalSubscription>>,
    prefs: RefCell<GlobalShortcutPrefs>,
    status: RefCell<HotkeyStatus>,
    on_trigger: Box<dyn Fn()>,
    on_status: Box<dyn Fn(HotkeyStatus)>,
}

impl GlobalHotkeys {
    pub fn start(
        app: &adw::Application,
        initial: &GlobalShortcutPrefs,
        on_trigger: impl Fn() + 'static,
        on_status: impl Fn(HotkeyStatus) + 'static,
    ) -> Rc<Self> {
        let initial_status = HotkeyStatus {
            backend: HotkeyBackendKind::Portal,
            available: false,
            registered: false,
            trigger_description: None,
            detail: Some("Checking desktop global shortcut support…".to_string()),
            is_error: false,
        };
        let this = Rc::new(Self {
            conn: RefCell::new(None),
            portal_version: Cell::new(0),
            session_handle: RefCell::new(None),
            session_creating: Cell::new(false),
            pending_configure: Cell::new(false),
            activated_sub: RefCell::new(None),
            changed_sub: RefCell::new(None),
            prefs: RefCell::new(initial.clone()),
            status: RefCell::new(initial_status.clone()),
            on_trigger: Box::new(on_trigger),
            on_status: Box::new(on_status),
        });
        (this.on_status)(initial_status);

        let weak = Rc::downgrade(&this);
        gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |res| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            match res {
                Ok(conn) => {
                    *this.conn.borrow_mut() = Some(conn.clone());
                    this.probe_portal(&conn);
                }
                Err(_) => {
                    this.set_status(HotkeyStatus {
                        backend: HotkeyBackendKind::Portal,
                        available: false,
                        registered: false,
                        trigger_description: None,
                        detail: Some(UNSUPPORTED_MSG.to_string()),
                        is_error: false,
                    });
                }
            }
        });

        let shutdown_ref = this.clone();
        app.connect_shutdown(move |_| shutdown_ref.close_session());

        this
    }

    pub fn apply(self: &Rc<Self>, prefs: &GlobalShortcutPrefs) {
        *self.prefs.borrow_mut() = prefs.clone();
        if self.portal_version.get() == 0 {
            return;
        }
        if !prefs.enabled {
            self.close_session();
            self.set_status(HotkeyStatus {
                backend: HotkeyBackendKind::Portal,
                available: true,
                registered: false,
                trigger_description: None,
                detail: None,
                is_error: false,
            });
            return;
        }
        if self.session_handle.borrow().is_some() {
            self.list_shortcuts();
        } else {
            self.ensure_session();
        }
    }

    pub fn configure(self: &Rc<Self>, _parent: Option<&gtk::Window>) {
        if self.portal_version.get() == 0 {
            return;
        }
        if !self.prefs.borrow().enabled {
            return;
        }
        if let Some(session) = self.session_handle.borrow().clone() {
            self.open_portal_configure(&session);
        } else {
            self.pending_configure.set(true);
            self.ensure_session();
        }
    }

    pub fn status(&self) -> HotkeyStatus {
        self.status.borrow().clone()
    }

    fn set_status(&self, next: HotkeyStatus) {
        if *self.status.borrow() != next {
            *self.status.borrow_mut() = next.clone();
            (self.on_status)(next);
        }
    }

    fn probe_portal(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let weak = Rc::downgrade(self);
        let params = (PORTAL_IFACE, "version").to_variant();
        conn.call(
            Some(PORTAL_BUS),
            PORTAL_PATH,
            DBUS_PROPS_IFACE,
            "Get",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            3_000,
            gio::Cancellable::NONE,
            move |res| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                let version = res
                    .ok()
                    .and_then(|v| v.child_value(0).get::<Variant>())
                    .and_then(|inner| inner.get::<u32>())
                    .unwrap_or(0);
                if version == 0 {
                    this.set_status(HotkeyStatus {
                        backend: HotkeyBackendKind::Portal,
                        available: false,
                        registered: false,
                        trigger_description: None,
                        detail: Some(UNSUPPORTED_MSG.to_string()),
                        is_error: false,
                    });
                    return;
                }
                this.portal_version.set(version);
                if this.prefs.borrow().enabled {
                    this.ensure_session();
                } else {
                    this.set_status(HotkeyStatus {
                        backend: HotkeyBackendKind::Portal,
                        available: true,
                        registered: false,
                        trigger_description: None,
                        detail: None,
                        is_error: false,
                    });
                }
            },
        );
    }

    fn ensure_session(self: &Rc<Self>) {
        if self.session_handle.borrow().is_some() || self.session_creating.get() {
            return;
        }
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        let handle_token = next_token("req");
        let session_token = next_token("sess");
        let Some(req_path) = request_object_path(&conn, &handle_token) else {
            return;
        };

        self.session_creating.set(true);
        let sub_slot: Rc<RefCell<Option<gio::SignalSubscription>>> = Rc::new(RefCell::new(None));
        let sub_for_cb = sub_slot.clone();
        let conn_for_cb = conn.clone();
        let weak = Rc::downgrade(self);

        let sub = conn.subscribe_to_signal(
            Some(PORTAL_BUS),
            Some(REQUEST_IFACE),
            Some("Response"),
            Some(&req_path),
            None,
            gio::DBusSignalFlags::NONE,
            move |sig| {
                let _ = sub_for_cb.borrow_mut().take();
                let Some(this) = weak.upgrade() else {
                    return;
                };
                this.session_creating.set(false);
                let code = sig.parameters.child_value(0).get::<u32>().unwrap_or(2);
                let results = sig
                    .parameters
                    .child_value(1)
                    .get::<HashMap<String, Variant>>()
                    .unwrap_or_default();
                if code != 0 {
                    this.pending_configure.set(false);
                    this.set_status(HotkeyStatus {
                        backend: HotkeyBackendKind::Portal,
                        available: true,
                        registered: false,
                        trigger_description: None,
                        detail: Some(
                            "Could not open a desktop global shortcuts session.".to_string(),
                        ),
                        is_error: true,
                    });
                    return;
                }
                let Some(session_path) = results
                    .get("session_handle")
                    .and_then(|v| v.get::<String>())
                else {
                    this.pending_configure.set(false);
                    return;
                };
                if !this.prefs.borrow().enabled {
                    this.close_handle(&session_path);
                    return;
                }
                *this.session_handle.borrow_mut() = Some(session_path.clone());
                this.subscribe_session_signals(&conn_for_cb, &session_path);
                if this.pending_configure.replace(false) {
                    this.open_portal_configure(&session_path);
                } else {
                    this.list_shortcuts();
                }
            },
        );
        *sub_slot.borrow_mut() = Some(sub);

        let mut opts: HashMap<String, Variant> = HashMap::new();
        opts.insert("handle_token".to_string(), handle_token.to_variant());
        opts.insert(
            "session_handle_token".to_string(),
            session_token.to_variant(),
        );
        let params = (opts,).to_variant();

        let weak_err = Rc::downgrade(self);
        let sub_err = sub_slot;
        conn.call(
            Some(PORTAL_BUS),
            PORTAL_PATH,
            PORTAL_IFACE,
            "CreateSession",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            gio::Cancellable::NONE,
            move |res| {
                if let Err(e) = res {
                    let _ = sub_err.borrow_mut().take();
                    if let Some(this) = weak_err.upgrade() {
                        this.session_creating.set(false);
                        this.pending_configure.set(false);
                        this.set_status(HotkeyStatus {
                            backend: HotkeyBackendKind::Portal,
                            available: false,
                            registered: false,
                            trigger_description: None,
                            detail: Some(format!("Global shortcuts unavailable: {e}")),
                            is_error: false,
                        });
                    }
                }
            },
        );
    }

    fn subscribe_session_signals(self: &Rc<Self>, conn: &gio::DBusConnection, session_path: &str) {
        self.unsubscribe_session_signals();

        let expected = session_path.to_string();
        let weak_act = Rc::downgrade(self);
        let act_sub = conn.subscribe_to_signal(
            Some(PORTAL_BUS),
            Some(PORTAL_IFACE),
            Some("Activated"),
            Some(PORTAL_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |sig| {
                let Some(this) = weak_act.upgrade() else {
                    return;
                };
                if !this.prefs.borrow().enabled {
                    return;
                }
                let path = sig
                    .parameters
                    .child_value(0)
                    .get::<ObjectPath>()
                    .map(|p| p.to_string())
                    .or_else(|| sig.parameters.child_value(0).get::<String>());
                let shortcut_id = sig.parameters.child_value(1).get::<String>();
                if path.as_deref() == Some(expected.as_str())
                    && shortcut_id.as_deref() == Some(QUICK_START_SHORTCUT_ID)
                {
                    (this.on_trigger)();
                }
            },
        );
        *self.activated_sub.borrow_mut() = Some(act_sub);

        let expected_chg = session_path.to_string();
        let weak_chg = Rc::downgrade(self);
        let chg_sub = conn.subscribe_to_signal(
            Some(PORTAL_BUS),
            Some(PORTAL_IFACE),
            Some("ShortcutsChanged"),
            Some(PORTAL_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |sig| {
                let Some(this) = weak_chg.upgrade() else {
                    return;
                };
                let path = sig
                    .parameters
                    .child_value(0)
                    .get::<ObjectPath>()
                    .map(|p| p.to_string())
                    .or_else(|| sig.parameters.child_value(0).get::<String>());
                if path.as_deref() == Some(expected_chg.as_str()) {
                    let shortcuts = sig.parameters.child_value(1);
                    this.apply_shortcuts_variant(&shortcuts);
                }
            },
        );
        *self.changed_sub.borrow_mut() = Some(chg_sub);
    }

    fn unsubscribe_session_signals(&self) {
        let _ = self.activated_sub.borrow_mut().take();
        let _ = self.changed_sub.borrow_mut().take();
    }

    fn list_shortcuts(self: &Rc<Self>) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        let Some(session_path) = self.session_handle.borrow().clone() else {
            return;
        };
        let Ok(session_obj) = ObjectPath::try_from(session_path.as_str()) else {
            return;
        };
        let handle_token = next_token("list");
        let Some(req_path) = request_object_path(&conn, &handle_token) else {
            return;
        };

        let sub_slot: Rc<RefCell<Option<gio::SignalSubscription>>> = Rc::new(RefCell::new(None));
        let sub_for_cb = sub_slot.clone();
        let weak = Rc::downgrade(self);

        let sub = conn.subscribe_to_signal(
            Some(PORTAL_BUS),
            Some(REQUEST_IFACE),
            Some("Response"),
            Some(&req_path),
            None,
            gio::DBusSignalFlags::NONE,
            move |sig| {
                let _ = sub_for_cb.borrow_mut().take();
                let Some(this) = weak.upgrade() else {
                    return;
                };
                let code = sig.parameters.child_value(0).get::<u32>().unwrap_or(2);
                if code != 0 {
                    return;
                }
                let results = sig
                    .parameters
                    .child_value(1)
                    .get::<HashMap<String, Variant>>()
                    .unwrap_or_default();
                if let Some(shortcuts) = results.get("shortcuts") {
                    this.apply_shortcuts_variant(shortcuts);
                } else {
                    this.set_unassigned_status();
                }
            },
        );
        *sub_slot.borrow_mut() = Some(sub);

        let mut opts: HashMap<String, Variant> = HashMap::new();
        opts.insert("handle_token".to_string(), handle_token.to_variant());
        let params = (session_obj, opts).to_variant();

        let sub_err = sub_slot;
        conn.call(
            Some(PORTAL_BUS),
            PORTAL_PATH,
            PORTAL_IFACE,
            "ListShortcuts",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            gio::Cancellable::NONE,
            move |res| {
                if res.is_err() {
                    let _ = sub_err.borrow_mut().take();
                }
            },
        );
    }

    fn open_portal_configure(self: &Rc<Self>, session_path: &str) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        let Ok(session_obj) = ObjectPath::try_from(session_path) else {
            return;
        };
        let already_bound = self.status.borrow().registered;
        if self.portal_version.get() >= 2 && already_bound {
            let opts: HashMap<String, Variant> = HashMap::new();
            let params = (session_obj, "", opts).to_variant();
            let weak = Rc::downgrade(self);
            let session_fallback = session_path.to_string();
            conn.call(
                Some(PORTAL_BUS),
                PORTAL_PATH,
                PORTAL_IFACE,
                "ConfigureShortcuts",
                Some(&params),
                None,
                gio::DBusCallFlags::NONE,
                10_000,
                gio::Cancellable::NONE,
                move |res| {
                    if res.is_err()
                        && let Some(this) = weak.upgrade()
                    {
                        this.bind_shortcuts(&session_fallback);
                    }
                },
            );
        } else {
            self.bind_shortcuts(session_path);
        }
    }

    fn bind_shortcuts(self: &Rc<Self>, session_path: &str) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        let Ok(session_obj) = ObjectPath::try_from(session_path) else {
            return;
        };
        let handle_token = next_token("bind");
        let Some(req_path) = request_object_path(&conn, &handle_token) else {
            return;
        };

        let sub_slot: Rc<RefCell<Option<gio::SignalSubscription>>> = Rc::new(RefCell::new(None));
        let sub_for_cb = sub_slot.clone();
        let weak = Rc::downgrade(self);

        let sub = conn.subscribe_to_signal(
            Some(PORTAL_BUS),
            Some(REQUEST_IFACE),
            Some("Response"),
            Some(&req_path),
            None,
            gio::DBusSignalFlags::NONE,
            move |sig| {
                let _ = sub_for_cb.borrow_mut().take();
                let Some(this) = weak.upgrade() else {
                    return;
                };
                let code = sig.parameters.child_value(0).get::<u32>().unwrap_or(2);
                if code == 0 {
                    let results = sig
                        .parameters
                        .child_value(1)
                        .get::<HashMap<String, Variant>>()
                        .unwrap_or_default();
                    if let Some(shortcuts) = results.get("shortcuts") {
                        this.apply_shortcuts_variant(shortcuts);
                    } else {
                        this.list_shortcuts();
                    }
                } else if code == 2 {
                    this.set_status(HotkeyStatus {
                        backend: HotkeyBackendKind::Portal,
                        available: true,
                        registered: this.status.borrow().registered,
                        trigger_description: this.status.borrow().trigger_description.clone(),
                        detail: Some(
                            "The desktop portal could not bind the global shortcut.".to_string(),
                        ),
                        is_error: true,
                    });
                }
            },
        );
        *sub_slot.borrow_mut() = Some(sub);

        let mut shortcut_props: HashMap<String, Variant> = HashMap::new();
        shortcut_props.insert(
            "description".to_string(),
            QUICK_START_DESCRIPTION.to_variant(),
        );
        if let Ok(parsed) = parse_accelerator(&self.prefs.borrow().accelerator) {
            shortcut_props.insert(
                "preferred_trigger".to_string(),
                parsed.to_xdg_trigger().to_variant(),
            );
        }
        let shortcuts = vec![(QUICK_START_SHORTCUT_ID.to_string(), shortcut_props)];
        let mut opts: HashMap<String, Variant> = HashMap::new();
        opts.insert("handle_token".to_string(), handle_token.to_variant());

        let params = (session_obj, shortcuts, "", opts).to_variant();
        let weak_err = Rc::downgrade(self);
        let sub_err = sub_slot;
        conn.call(
            Some(PORTAL_BUS),
            PORTAL_PATH,
            PORTAL_IFACE,
            "BindShortcuts",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            10_000,
            gio::Cancellable::NONE,
            move |res| {
                if let Err(e) = res {
                    let _ = sub_err.borrow_mut().take();
                    if let Some(this) = weak_err.upgrade() {
                        this.set_status(HotkeyStatus {
                            backend: HotkeyBackendKind::Portal,
                            available: true,
                            registered: this.status.borrow().registered,
                            trigger_description: this.status.borrow().trigger_description.clone(),
                            detail: Some(format!("Failed to open system shortcut dialog: {e}")),
                            is_error: true,
                        });
                    }
                }
            },
        );
    }

    fn apply_shortcuts_variant(&self, shortcuts: &Variant) {
        if let Some(trigger) = extract_trigger_from_shortcuts(shortcuts) {
            let has_trigger = !trigger.is_empty();
            self.set_status(HotkeyStatus {
                backend: HotkeyBackendKind::Portal,
                available: true,
                registered: has_trigger,
                trigger_description: has_trigger.then_some(trigger),
                detail: if has_trigger {
                    None
                } else {
                    Some("No system shortcut assigned yet. Click Configure to set one.".to_string())
                },
                is_error: false,
            });
        } else {
            self.set_unassigned_status();
        }
    }

    fn set_unassigned_status(&self) {
        self.set_status(HotkeyStatus {
            backend: HotkeyBackendKind::Portal,
            available: true,
            registered: false,
            trigger_description: None,
            detail: Some(
                "No system shortcut assigned yet. Click Configure to set one.".to_string(),
            ),
            is_error: false,
        });
    }

    fn close_session(&self) {
        self.unsubscribe_session_signals();
        if let Some(path) = self.session_handle.borrow_mut().take() {
            self.close_handle(&path);
        }
    }

    fn close_handle(&self, session_path: &str) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        conn.call(
            Some(PORTAL_BUS),
            session_path,
            SESSION_IFACE,
            "Close",
            None,
            None,
            gio::DBusCallFlags::NONE,
            2_000,
            gio::Cancellable::NONE,
            |_| {},
        );
    }
}

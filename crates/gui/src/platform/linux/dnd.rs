//! Linux native OS Do Not Disturb backend.
//!
//! Supports:
//! - GNOME via `gio::Settings` (`org.gnome.desktop.notifications` -> `show-banners`)
//! - KDE Plasma via session D-Bus (`org.freedesktop.Notifications` `Inhibited` property,
//!   with `Inhibit`/`UnInhibit` fallback when `Inhibited` is read-only)
//! - XFCE via session D-Bus (`org.xfce.Xfconf` channel `xfce4-notifyd`, property `/do-not-disturb`)
//!
//! All probes and writes run asynchronously on GIO / GTK main loop so the UI never blocks.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use gtk::glib::Variant;

use crate::platform::dnd_model::{
    DndAction, DndBackendKind, DndStateMachine, DndStatus, UNSUPPORTED_DND_DETAIL,
    detect_linux_desktop, dnd_left_on, note_dnd_held,
};

const GNOME_SCHEMA_ID: &str = "org.gnome.desktop.notifications";
const GNOME_SHOW_BANNERS_KEY: &str = "show-banners";

const DBUS_BUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_IFACE: &str = "org.freedesktop.DBus";
const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

const KDE_NOTIF_BUS: &str = "org.freedesktop.Notifications";
const KDE_NOTIF_PATH: &str = "/org/freedesktop/Notifications";
const KDE_NOTIF_IFACE: &str = "org.freedesktop.Notifications";
const KDE_INHIBITED_PROP: &str = "Inhibited";

const XFCONF_BUS: &str = "org.xfce.Xfconf";
const XFCONF_PATH: &str = "/org/xfce/Xfconf";
const XFCONF_IFACE: &str = "org.xfce.Xfconf";
const XFCE_CHANNEL: &str = "xfce4-notifyd";
const XFCE_DND_PROP: &str = "/do-not-disturb";

const DBUS_TIMEOUT_MS: i32 = 2_000;
const SHUTDOWN_TIMEOUT_MS: i32 = 500;

enum ActiveBackend {
    Gnome(gio::Settings),
    KdePlasma(gio::DBusConnection),
    Xfce(gio::DBusConnection),
}

impl ActiveBackend {
    fn kind(&self) -> DndBackendKind {
        match self {
            Self::Gnome(_) => DndBackendKind::Gnome,
            Self::KdePlasma(_) => DndBackendKind::KdePlasma,
            Self::Xfce(_) => DndBackendKind::Xfce,
        }
    }
}

fn unwrap_dbus_bool(reply: &Variant) -> Option<bool> {
    if let Some((inner,)) = reply.get::<(Variant,)>() {
        return inner.get::<bool>();
    }
    reply.get::<bool>()
}

fn has_gnome_notifications_schema() -> bool {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(GNOME_SCHEMA_ID, true))
        .is_some_and(|schema| schema.has_key(GNOME_SHOW_BANNERS_KEY))
}

pub struct SystemDnd {
    backend: RefCell<Option<ActiveBackend>>,
    state: RefCell<DndStateMachine>,
    kde_inhibit_cookie: Cell<Option<u32>>,
    status: RefCell<DndStatus>,
    on_status: Box<dyn Fn(DndStatus)>,
}

impl SystemDnd {
    pub fn start(app: &adw::Application, on_status: impl Fn(DndStatus) + 'static) -> Rc<Self> {
        let candidates = detect_linux_desktop(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref());
        let initial_status = match candidates.first().copied() {
            Some(kind) => DndStatus::checking(kind),
            None => DndStatus::unsupported(UNSUPPORTED_DND_DETAIL),
        };
        let this = Rc::new(Self {
            backend: RefCell::new(None),
            state: RefCell::new(DndStateMachine::new()),
            kde_inhibit_cookie: Cell::new(None),
            status: RefCell::new(initial_status.clone()),
            on_status: Box::new(on_status),
        });
        (this.on_status)(initial_status);

        if !candidates.is_empty() {
            this.probe_candidates(candidates, 0);
        }

        let shutdown_ref = this.clone();
        app.connect_shutdown(move |_| shutdown_ref.shutdown());

        this
    }

    pub fn set_desired(self: &Rc<Self>, desired: bool) {
        let action = self.state.borrow_mut().set_desired(desired);
        self.execute_action(action);
    }

    pub fn status(&self) -> DndStatus {
        self.status.borrow().clone()
    }

    fn set_status(&self, next: DndStatus) {
        if *self.status.borrow() != next {
            *self.status.borrow_mut() = next.clone();
            (self.on_status)(next);
        }
    }

    fn sync_ready_status(&self, error: Option<String>) {
        let Some(kind) = self.backend.borrow().as_ref().map(ActiveBackend::kind) else {
            return;
        };
        let active = self.state.borrow().is_active();
        let (detail, is_error) = match error {
            Some(msg) => (Some(msg), true),
            None => (None, false),
        };
        self.set_status(DndStatus {
            backend: kind,
            available: true,
            active,
            detail,
            is_error,
        });
    }

    fn probe_candidates(self: &Rc<Self>, candidates: Vec<DndBackendKind>, index: usize) {
        let Some(&kind) = candidates.get(index) else {
            self.set_status(DndStatus::unsupported(UNSUPPORTED_DND_DETAIL));
            return;
        };

        match kind {
            DndBackendKind::Gnome => {
                if has_gnome_notifications_schema() {
                    let settings = gio::Settings::new(GNOME_SCHEMA_ID);
                    self.activate_backend(ActiveBackend::Gnome(settings));
                } else {
                    self.probe_candidates(candidates, index + 1);
                }
            }
            DndBackendKind::KdePlasma => {
                let weak = Rc::downgrade(self);
                gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |res| {
                    let Some(this) = weak.upgrade() else {
                        return;
                    };
                    let Ok(conn) = res else {
                        this.probe_candidates(candidates, index + 1);
                        return;
                    };
                    let weak2 = Rc::downgrade(&this);
                    let conn_clone = conn.clone();
                    let params = (KDE_NOTIF_IFACE, KDE_INHIBITED_PROP).to_variant();
                    conn.call(
                        Some(KDE_NOTIF_BUS),
                        KDE_NOTIF_PATH,
                        DBUS_PROPS_IFACE,
                        "Get",
                        Some(&params),
                        None,
                        gio::DBusCallFlags::NONE,
                        DBUS_TIMEOUT_MS,
                        gio::Cancellable::NONE,
                        move |reply| {
                            let Some(this) = weak2.upgrade() else {
                                return;
                            };
                            if reply.ok().and_then(|v| unwrap_dbus_bool(&v)).is_some() {
                                this.activate_backend(ActiveBackend::KdePlasma(conn_clone));
                            } else {
                                this.probe_candidates(candidates, index + 1);
                            }
                        },
                    );
                });
            }
            DndBackendKind::Xfce => {
                let weak = Rc::downgrade(self);
                gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |res| {
                    let Some(this) = weak.upgrade() else {
                        return;
                    };
                    let Ok(conn) = res else {
                        this.probe_candidates(candidates, index + 1);
                        return;
                    };
                    let weak2 = Rc::downgrade(&this);
                    let conn_clone = conn.clone();
                    let params = (XFCONF_BUS,).to_variant();
                    conn.call(
                        Some(DBUS_BUS),
                        DBUS_PATH,
                        DBUS_IFACE,
                        "NameHasOwner",
                        Some(&params),
                        None,
                        gio::DBusCallFlags::NONE,
                        DBUS_TIMEOUT_MS,
                        gio::Cancellable::NONE,
                        move |reply| {
                            let Some(this) = weak2.upgrade() else {
                                return;
                            };
                            let has_owner = reply
                                .ok()
                                .and_then(|v| v.get::<(bool,)>())
                                .is_some_and(|(owned,)| owned);
                            if has_owner {
                                this.activate_backend(ActiveBackend::Xfce(conn_clone));
                            } else {
                                this.probe_candidates(candidates, index + 1);
                            }
                        },
                    );
                });
            }
            DndBackendKind::Windows | DndBackendKind::Unsupported => {
                self.probe_candidates(candidates, index + 1);
            }
        }
    }

    fn activate_backend(self: &Rc<Self>, backend: ActiveBackend) {
        let left_on = dnd_left_on(backend.kind());
        *self.backend.borrow_mut() = Some(backend);
        self.sync_ready_status(None);
        // A focus block may already be enforcing.
        let action = self.state.borrow_mut().start(left_on);
        self.execute_action(action);
    }

    fn execute_action(self: &Rc<Self>, action: DndAction) {
        match action {
            DndAction::NoOp => self.sync_ready_status(None),
            DndAction::Acquire => self.run_acquire(),
            DndAction::Restore(target) => self.run_restore(target),
        }
    }

    fn note_held(&self, held: bool) {
        if let Some(active) = self.backend.borrow().as_ref() {
            note_dnd_held(active.kind(), held);
        }
    }

    fn finish_acquire(self: &Rc<Self>, result: Result<bool, String>) {
        let (next, error) = match result {
            Ok(prior) => {
                // Plasma ends an `Inhibit` by itself when the app is gone.
                if !prior && self.kde_inhibit_cookie.get().is_none() {
                    self.note_held(true);
                }
                (self.state.borrow_mut().on_acquire_complete(Ok(prior)), None)
            }
            Err(err) => (
                self.state.borrow_mut().on_acquire_complete(Err(())),
                Some(err),
            ),
        };
        self.sync_ready_status(error);
        if next != DndAction::NoOp {
            self.execute_action(next);
        }
    }

    fn finish_restore(self: &Rc<Self>, result: Result<(), String>) {
        let (next, error) = match result {
            Ok(()) => {
                self.note_held(false);
                (self.state.borrow_mut().on_restore_complete(Ok(())), None)
            }
            Err(err) => (
                self.state.borrow_mut().on_restore_complete(Err(())),
                Some(err),
            ),
        };
        self.sync_ready_status(error);
        if next != DndAction::NoOp {
            self.execute_action(next);
        }
    }

    fn run_acquire(self: &Rc<Self>) {
        let backend = self.backend.borrow();
        let Some(active) = backend.as_ref() else {
            return;
        };
        match active {
            ActiveBackend::Gnome(settings) => {
                let prior_dnd = !settings.boolean(GNOME_SHOW_BANNERS_KEY);
                let result = if prior_dnd {
                    Ok(true)
                } else {
                    settings
                        .set_boolean(GNOME_SHOW_BANNERS_KEY, false)
                        .map(|()| false)
                        .map_err(|e| format!("Could not enable GNOME Do Not Disturb: {e}"))
                };
                drop(backend);
                self.finish_acquire(result);
            }
            ActiveBackend::KdePlasma(conn) => {
                let conn = conn.clone();
                let conn_next = conn.clone();
                drop(backend);
                let weak = Rc::downgrade(self);
                let params = (KDE_NOTIF_IFACE, KDE_INHIBITED_PROP).to_variant();
                conn.call(
                    Some(KDE_NOTIF_BUS),
                    KDE_NOTIF_PATH,
                    DBUS_PROPS_IFACE,
                    "Get",
                    Some(&params),
                    None,
                    gio::DBusCallFlags::NONE,
                    DBUS_TIMEOUT_MS,
                    gio::Cancellable::NONE,
                    move |reply| {
                        let Some(this) = weak.upgrade() else {
                            return;
                        };
                        let prior_dnd = match reply.ok().and_then(|v| unwrap_dbus_bool(&v)) {
                            Some(v) => v,
                            None => {
                                this.finish_acquire(Err(
                                    "Could not read KDE Plasma Do Not Disturb state.".to_string(),
                                ));
                                return;
                            }
                        };
                        if prior_dnd {
                            this.finish_acquire(Ok(true));
                            return;
                        }
                        this.kde_enable(&conn_next);
                    },
                );
            }
            ActiveBackend::Xfce(conn) => {
                let conn = conn.clone();
                let conn_next = conn.clone();
                drop(backend);
                let weak = Rc::downgrade(self);
                let params = (XFCE_CHANNEL, XFCE_DND_PROP).to_variant();
                conn.call(
                    Some(XFCONF_BUS),
                    XFCONF_PATH,
                    XFCONF_IFACE,
                    "GetProperty",
                    Some(&params),
                    None,
                    gio::DBusCallFlags::NONE,
                    DBUS_TIMEOUT_MS,
                    gio::Cancellable::NONE,
                    move |reply| {
                        let Some(this) = weak.upgrade() else {
                            return;
                        };
                        // In xfconf, an unset `/do-not-disturb` property defaults to false.
                        let prior_dnd = match reply {
                            Ok(v) => unwrap_dbus_bool(&v).unwrap_or(false),
                            Err(_) => false,
                        };
                        if prior_dnd {
                            this.finish_acquire(Ok(true));
                            return;
                        }
                        let weak2 = Rc::downgrade(&this);
                        let set_params =
                            (XFCE_CHANNEL, XFCE_DND_PROP, Variant::from(true)).to_variant();
                        conn_next.call(
                            Some(XFCONF_BUS),
                            XFCONF_PATH,
                            XFCONF_IFACE,
                            "SetProperty",
                            Some(&set_params),
                            None,
                            gio::DBusCallFlags::NONE,
                            DBUS_TIMEOUT_MS,
                            gio::Cancellable::NONE,
                            move |set_reply| {
                                let Some(this) = weak2.upgrade() else {
                                    return;
                                };
                                match set_reply {
                                    Ok(_) => this.finish_acquire(Ok(false)),
                                    Err(e) => this.finish_acquire(Err(format!(
                                        "Could not enable XFCE Do Not Disturb: {e}"
                                    ))),
                                }
                            },
                        );
                    },
                );
            }
        }
    }

    fn kde_enable(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let weak = Rc::downgrade(self);
        let conn_fallback = conn.clone();
        let params = (KDE_NOTIF_IFACE, KDE_INHIBITED_PROP, Variant::from(true)).to_variant();
        conn.call(
            Some(KDE_NOTIF_BUS),
            KDE_NOTIF_PATH,
            DBUS_PROPS_IFACE,
            "Set",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            DBUS_TIMEOUT_MS,
            gio::Cancellable::NONE,
            move |reply| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                if reply.is_ok() {
                    this.kde_inhibit_cookie.set(None);
                    this.finish_acquire(Ok(false));
                    return;
                }
                // Plasma 5/6 exposes `Inhibited` as read-only and uses `Inhibit`/`UnInhibit`.
                let weak2 = Rc::downgrade(&this);
                let hints: HashMap<String, Variant> = HashMap::new();
                let inhibit_params = (crate::APP_ID, "Focus block active", hints).to_variant();
                conn_fallback.call(
                    Some(KDE_NOTIF_BUS),
                    KDE_NOTIF_PATH,
                    KDE_NOTIF_IFACE,
                    "Inhibit",
                    Some(&inhibit_params),
                    None,
                    gio::DBusCallFlags::NONE,
                    DBUS_TIMEOUT_MS,
                    gio::Cancellable::NONE,
                    move |inhibit_reply| {
                        let Some(this) = weak2.upgrade() else {
                            return;
                        };
                        match inhibit_reply.ok().and_then(|v| v.get::<(u32,)>()) {
                            Some((cookie,)) => {
                                this.kde_inhibit_cookie.set(Some(cookie));
                                this.finish_acquire(Ok(false));
                            }
                            None => {
                                this.finish_acquire(Err(
                                    "Could not enable KDE Plasma Do Not Disturb.".to_string(),
                                ));
                            }
                        }
                    },
                );
            },
        );
    }

    fn run_restore(self: &Rc<Self>, target: bool) {
        let backend = self.backend.borrow();
        let Some(active) = backend.as_ref() else {
            return;
        };
        match active {
            ActiveBackend::Gnome(settings) => {
                let result = settings
                    .set_boolean(GNOME_SHOW_BANNERS_KEY, !target)
                    .map_err(|e| format!("Could not restore GNOME notifications: {e}"));
                drop(backend);
                self.finish_restore(result);
            }
            ActiveBackend::KdePlasma(conn) => {
                let conn = conn.clone();
                drop(backend);
                let weak = Rc::downgrade(self);
                if let Some(cookie) = self.kde_inhibit_cookie.take() {
                    let params = (cookie,).to_variant();
                    conn.call(
                        Some(KDE_NOTIF_BUS),
                        KDE_NOTIF_PATH,
                        KDE_NOTIF_IFACE,
                        "UnInhibit",
                        Some(&params),
                        None,
                        gio::DBusCallFlags::NONE,
                        DBUS_TIMEOUT_MS,
                        gio::Cancellable::NONE,
                        move |reply| {
                            let Some(this) = weak.upgrade() else {
                                return;
                            };
                            match reply {
                                Ok(_) => this.finish_restore(Ok(())),
                                Err(e) => this.finish_restore(Err(format!(
                                    "Could not restore KDE Plasma notifications: {e}"
                                ))),
                            }
                        },
                    );
                } else {
                    let params =
                        (KDE_NOTIF_IFACE, KDE_INHIBITED_PROP, Variant::from(target)).to_variant();
                    conn.call(
                        Some(KDE_NOTIF_BUS),
                        KDE_NOTIF_PATH,
                        DBUS_PROPS_IFACE,
                        "Set",
                        Some(&params),
                        None,
                        gio::DBusCallFlags::NONE,
                        DBUS_TIMEOUT_MS,
                        gio::Cancellable::NONE,
                        move |reply| {
                            let Some(this) = weak.upgrade() else {
                                return;
                            };
                            match reply {
                                Ok(_) => this.finish_restore(Ok(())),
                                Err(e) => this.finish_restore(Err(format!(
                                    "Could not restore KDE Plasma notifications: {e}"
                                ))),
                            }
                        },
                    );
                }
            }
            ActiveBackend::Xfce(conn) => {
                let conn = conn.clone();
                drop(backend);
                let weak = Rc::downgrade(self);
                let params = (XFCE_CHANNEL, XFCE_DND_PROP, Variant::from(target)).to_variant();
                conn.call(
                    Some(XFCONF_BUS),
                    XFCONF_PATH,
                    XFCONF_IFACE,
                    "SetProperty",
                    Some(&params),
                    None,
                    gio::DBusCallFlags::NONE,
                    DBUS_TIMEOUT_MS,
                    gio::Cancellable::NONE,
                    move |reply| {
                        let Some(this) = weak.upgrade() else {
                            return;
                        };
                        match reply {
                            Ok(_) => this.finish_restore(Ok(())),
                            Err(e) => this.finish_restore(Err(format!(
                                "Could not restore XFCE notifications: {e}"
                            ))),
                        }
                    },
                );
            }
        }
    }

    fn shutdown(&self) {
        let Some(target) = self.state.borrow_mut().shutdown_restore_target() else {
            return;
        };
        let backend = self.backend.borrow();
        let Some(active) = backend.as_ref() else {
            return;
        };
        let restored = match active {
            ActiveBackend::Gnome(settings) => {
                let done = settings.set_boolean(GNOME_SHOW_BANNERS_KEY, !target);
                gio::Settings::sync();
                done.is_ok()
            }
            ActiveBackend::KdePlasma(conn) => {
                if let Some(cookie) = self.kde_inhibit_cookie.take() {
                    let params = (cookie,).to_variant();
                    conn.call_sync(
                        Some(KDE_NOTIF_BUS),
                        KDE_NOTIF_PATH,
                        KDE_NOTIF_IFACE,
                        "UnInhibit",
                        Some(&params),
                        None,
                        gio::DBusCallFlags::NONE,
                        SHUTDOWN_TIMEOUT_MS,
                        gio::Cancellable::NONE,
                    )
                    .is_ok()
                } else {
                    let params =
                        (KDE_NOTIF_IFACE, KDE_INHIBITED_PROP, Variant::from(target)).to_variant();
                    conn.call_sync(
                        Some(KDE_NOTIF_BUS),
                        KDE_NOTIF_PATH,
                        DBUS_PROPS_IFACE,
                        "Set",
                        Some(&params),
                        None,
                        gio::DBusCallFlags::NONE,
                        SHUTDOWN_TIMEOUT_MS,
                        gio::Cancellable::NONE,
                    )
                    .is_ok()
                }
            }
            ActiveBackend::Xfce(conn) => {
                let params = (XFCE_CHANNEL, XFCE_DND_PROP, Variant::from(target)).to_variant();
                conn.call_sync(
                    Some(XFCONF_BUS),
                    XFCONF_PATH,
                    XFCONF_IFACE,
                    "SetProperty",
                    Some(&params),
                    None,
                    gio::DBusCallFlags::NONE,
                    SHUTDOWN_TIMEOUT_MS,
                    gio::Cancellable::NONE,
                )
                .is_ok()
            }
        };
        if restored {
            note_dnd_held(active.kind(), false);
        }
    }
}

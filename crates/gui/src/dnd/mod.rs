//! Application-level controller bridging `GuiPrefs::dnd`, daemon focus-block
//! `Status`, the native OS Do Not Disturb backend, and the Settings UI.

use std::cell::RefCell;
use std::rc::Rc;

use deepwork_core::protocol::Status;

use crate::platform::dnd::SystemDnd;
use crate::platform::dnd_model::{DndBackendKind, DndStatus, desired_dnd};
use crate::prefs::{self, DndPrefs};
use crate::store::Store;

type StatusListener = Box<dyn Fn(&DndStatus)>;

/// Shared controller owned by `App` and exposed to pages via `Ctx`.
pub struct DndController {
    backend: RefCell<Option<Rc<SystemDnd>>>,
    prefs: RefCell<DndPrefs>,
    last_status: RefCell<Option<Rc<Status>>>,
    status: RefCell<DndStatus>,
    listeners: RefCell<Vec<StatusListener>>,
}

impl DndController {
    pub fn new() -> Rc<Self> {
        let initial_backend = if cfg!(windows) {
            DndBackendKind::Windows
        } else {
            DndBackendKind::Unsupported
        };
        Rc::new(Self {
            backend: RefCell::new(None),
            prefs: RefCell::new(DndPrefs::default()),
            last_status: RefCell::new(None),
            status: RefCell::new(DndStatus {
                backend: initial_backend,
                available: false,
                active: false,
                detail: None,
                is_error: false,
            }),
            listeners: RefCell::new(Vec::new()),
        })
    }

    /// Start the native OS Do Not Disturb backend and subscribe to daemon status updates.
    ///
    /// Uses `Store::subscribe` so reconciliation continues while the main window is
    /// hidden in tray or `--background` mode.
    pub fn start(self: &Rc<Self>, app: &adw::Application, store: &Rc<Store>) {
        *self.prefs.borrow_mut() = prefs::load_dnd();

        let weak = Rc::downgrade(self);
        let backend = SystemDnd::start(app, move |status| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.on_status_changed(status);
            }
        });
        let current = backend.status();
        *self.backend.borrow_mut() = Some(backend);
        self.on_status_changed(current);

        self.reconcile(store.status());

        let weak_store = Rc::downgrade(self);
        let store_ref = store.clone();
        store.subscribe(move || {
            if let Some(ctrl) = weak_store.upgrade() {
                ctrl.reconcile(store_ref.status());
            }
        });
    }

    pub fn status(&self) -> DndStatus {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self, listener: impl Fn(&DndStatus) + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }

    /// Persist updated Do Not Disturb preferences and reconcile OS state immediately.
    pub fn update_prefs(&self, next: DndPrefs) {
        prefs::save_dnd(next.clone());
        *self.prefs.borrow_mut() = next;
        self.reconcile_current();
    }

    fn reconcile(&self, status: Option<Rc<Status>>) {
        *self.last_status.borrow_mut() = status;
        self.reconcile_current();
    }

    fn reconcile_current(&self) {
        let desired = {
            let status = self.last_status.borrow();
            let prefs = self.prefs.borrow();
            desired_dnd(status.as_deref(), &prefs)
        };
        if let Some(backend) = self.backend.borrow().as_ref().cloned() {
            backend.set_desired(desired);
        }
    }

    fn on_status_changed(&self, next: DndStatus) {
        *self.status.borrow_mut() = next.clone();
        let listeners = self.listeners.borrow();
        for f in listeners.iter() {
            f(&next);
        }
    }
}

#[cfg(test)]
mod tests;

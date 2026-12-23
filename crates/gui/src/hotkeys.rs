//! Application-level controller bridging `GuiPrefs`, the OS global hotkey backend,
//! and the Settings UI.

use std::cell::RefCell;
use std::rc::Rc;

use crate::platform::hotkey_model::{HotkeyBackendKind, HotkeyStatus};
use crate::platform::hotkeys::GlobalHotkeys;
use crate::prefs::{self, GlobalShortcutPrefs};

type StatusListener = Box<dyn Fn(&HotkeyStatus)>;

/// Shared controller owned by `App` and exposed to pages via `Ctx`.
pub struct HotkeyController {
    backend: RefCell<Option<Rc<GlobalHotkeys>>>,
    status: RefCell<HotkeyStatus>,
    listeners: RefCell<Vec<StatusListener>>,
}

impl HotkeyController {
    pub fn new() -> Rc<Self> {
        let backend_kind = if cfg!(target_os = "linux") {
            HotkeyBackendKind::Portal
        } else if cfg!(windows) {
            HotkeyBackendKind::InAppRecorder
        } else {
            HotkeyBackendKind::Unsupported
        };
        Rc::new(Self {
            backend: RefCell::new(None),
            status: RefCell::new(HotkeyStatus {
                backend: backend_kind,
                available: false,
                registered: false,
                trigger_description: None,
                detail: None,
                is_error: false,
            }),
            listeners: RefCell::new(Vec::new()),
        })
    }

    /// Start the native OS hotkey backend during application startup.
    pub fn start(self: &Rc<Self>, app: &adw::Application, on_trigger: impl Fn() + 'static) {
        let initial = prefs::load_global_shortcut();
        let weak = Rc::downgrade(self);
        let backend = GlobalHotkeys::start(app, &initial, on_trigger, move |status| {
            if let Some(ctrl) = weak.upgrade() {
                ctrl.on_status_changed(status);
            }
        });
        let current = backend.status();
        *self.backend.borrow_mut() = Some(backend);
        self.on_status_changed(current);
    }

    pub fn status(&self) -> HotkeyStatus {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self, listener: impl Fn(&HotkeyStatus) + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }

    /// Persist updated global shortcut preferences and re-register the OS hotkey immediately.
    pub fn update_prefs(&self, next: GlobalShortcutPrefs) {
        let normalized = next.normalized();
        prefs::save_global_shortcut(normalized.clone());
        if let Some(backend) = self.backend.borrow().as_ref().cloned() {
            backend.apply(&normalized);
        }
    }

    /// Open the OS portal shortcut configuration dialog (Linux).
    pub fn configure(&self, parent: Option<&gtk::Window>) {
        if let Some(backend) = self.backend.borrow().as_ref().cloned() {
            backend.configure(parent);
        }
    }

    fn on_status_changed(&self, next: HotkeyStatus) {
        *self.status.borrow_mut() = next.clone();
        let listeners = self.listeners.borrow();
        for f in listeners.iter() {
            f(&next);
        }
    }
}

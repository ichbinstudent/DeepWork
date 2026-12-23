//! Windows global hotkeys via `RegisterHotKey` / `UnregisterHotKey` on the
//! hidden `DeepWorkTray` window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
};

use super::tray;
use crate::platform::hotkey_model::{HotkeyBackendKind, HotkeyStatus, parse_accelerator};
use crate::prefs::GlobalShortcutPrefs;

const QUICK_START_HOTKEY_ID: i32 = 1;

pub struct GlobalHotkeys {
    registered: Cell<bool>,
    status: RefCell<HotkeyStatus>,
    on_status: Box<dyn Fn(HotkeyStatus)>,
}

impl GlobalHotkeys {
    pub fn start(
        app: &adw::Application,
        initial: &GlobalShortcutPrefs,
        on_trigger: impl Fn() + 'static,
        on_status: impl Fn(HotkeyStatus) + 'static,
    ) -> Rc<Self> {
        let this = Rc::new(Self {
            registered: Cell::new(false),
            status: RefCell::new(HotkeyStatus {
                backend: HotkeyBackendKind::InAppRecorder,
                available: tray::hwnd().is_some(),
                registered: false,
                trigger_description: None,
                detail: None,
                is_error: false,
            }),
            on_status: Box::new(on_status),
        });

        tray::set_hotkey_handler(Some(Box::new(move |id| {
            if id == QUICK_START_HOTKEY_ID {
                on_trigger();
            }
        })));

        this.apply(initial);

        let shutdown_ref = this.clone();
        app.connect_shutdown(move |_| {
            shutdown_ref.unregister();
            tray::set_hotkey_handler(None);
        });

        this
    }

    pub fn apply(&self, prefs: &GlobalShortcutPrefs) {
        self.unregister();

        let Some(hwnd) = tray::hwnd() else {
            self.set_status(HotkeyStatus {
                backend: HotkeyBackendKind::InAppRecorder,
                available: false,
                registered: false,
                trigger_description: None,
                detail: Some("Global hotkeys require the DeepWork system tray window.".to_string()),
                is_error: true,
            });
            return;
        };

        if !prefs.enabled {
            self.set_status(HotkeyStatus {
                backend: HotkeyBackendKind::InAppRecorder,
                available: true,
                registered: false,
                trigger_description: None,
                detail: None,
                is_error: false,
            });
            return;
        }

        let parsed = match parse_accelerator(&prefs.accelerator) {
            Ok(p) => p,
            Err(e) => {
                self.set_status(HotkeyStatus {
                    backend: HotkeyBackendKind::InAppRecorder,
                    available: true,
                    registered: false,
                    trigger_description: None,
                    detail: Some(e.to_string()),
                    is_error: true,
                });
                return;
            }
        };

        let (mods, vk) = parsed.to_win32();
        // SAFETY: `hwnd` is our own hidden `DeepWorkTray` window created on the main thread.
        let result = unsafe {
            RegisterHotKey(
                Some(hwnd),
                QUICK_START_HOTKEY_ID,
                HOT_KEY_MODIFIERS(mods),
                vk,
            )
        };
        match result {
            Ok(()) => {
                self.registered.set(true);
                self.set_status(HotkeyStatus {
                    backend: HotkeyBackendKind::InAppRecorder,
                    available: true,
                    registered: true,
                    trigger_description: Some(parsed.to_display_label()),
                    detail: None,
                    is_error: false,
                });
            }
            Err(_) => {
                // SAFETY: called immediately after a failed Win32 API call on the same thread.
                let err = unsafe { GetLastError() };
                let detail = if err == ERROR_HOTKEY_ALREADY_REGISTERED {
                    format!(
                        "{} is already in use by another application. Choose a different shortcut.",
                        parsed.to_display_label()
                    )
                } else {
                    format!(
                        "Could not register {}: {}",
                        parsed.to_display_label(),
                        std::io::Error::last_os_error()
                    )
                };
                self.set_status(HotkeyStatus {
                    backend: HotkeyBackendKind::InAppRecorder,
                    available: true,
                    registered: false,
                    trigger_description: None,
                    detail: Some(detail),
                    is_error: true,
                });
            }
        }
    }

    pub fn configure(&self, _parent: Option<&gtk::Window>) {}

    pub fn status(&self) -> HotkeyStatus {
        self.status.borrow().clone()
    }

    fn unregister(&self) {
        if !self.registered.replace(false) {
            return;
        }
        if let Some(hwnd) = tray::hwnd() {
            // SAFETY: unregistering our own previously registered hotkey ID on `hwnd`.
            let _ = unsafe { UnregisterHotKey(Some(hwnd), QUICK_START_HOTKEY_ID) };
        }
    }

    fn set_status(&self, next: HotkeyStatus) {
        if *self.status.borrow() != next {
            *self.status.borrow_mut() = next.clone();
            (self.on_status)(next);
        }
    }
}

impl Drop for GlobalHotkeys {
    fn drop(&mut self) {
        self.unregister();
    }
}

//! Windows native OS Do Not Disturb backend.
//!
//! Toggles per-user toast banner suppression via HKCU registry
//! (`Software\Microsoft\Windows\CurrentVersion\Notifications\Settings`,
//! `NOC_GLOBAL_SETTING_TOASTS_ENABLED`) on a dedicated background worker thread
//! so the GTK main loop never blocks. DeepWork's own urgent alerts
//! (`NotificationUrgency::Warning` / `NotificationUrgency::Error`) remain
//! unaffected because `tray::notify` bypasses Quiet Time for urgent alerts and
//! falls back to in-app toasts when needed.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, RRF_RT_REG_DWORD,
    RegCloseKey, RegCreateKeyExW, RegGetValueW, RegSetValueExW,
};
use windows::core::PCWSTR;

use super::wide;
use crate::platform::dnd_model::{
    DndAction, DndBackendKind, DndStateMachine, DndStatus, dnd_left_on, note_dnd_held,
};

const NOTIFICATIONS_SETTINGS_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";
const TOASTS_ENABLED_VALUE: &str = "NOC_GLOBAL_SETTING_TOASTS_ENABLED";

enum WorkerRequest {
    Acquire,
    Restore(bool),
}

enum WorkerReply {
    Acquire(Result<bool, String>),
    Restore(Result<(), String>),
}

/// Read the current Windows DND state (`true` = toast banners suppressed).
fn read_os_dnd() -> Result<bool, String> {
    let key = wide(NOTIFICATIONS_SETTINGS_KEY);
    let value = wide(TOASTS_ENABLED_VALUE);
    let mut data = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: valid NUL-terminated UTF-16 strings and properly sized u32 buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&mut size),
        )
    };
    if status == ERROR_SUCCESS {
        Ok(data == 0)
    } else if status == ERROR_FILE_NOT_FOUND {
        // Missing value means Windows default: toast notifications enabled (DND off).
        Ok(false)
    } else {
        Err(format!(
            "Could not read Windows notification settings (error {}).",
            status.0
        ))
    }
}

/// Write the Windows DND state (`dnd_enabled = true` sets `NOC_GLOBAL_SETTING_TOASTS_ENABLED = 0`).
fn write_os_dnd(dnd_enabled: bool) -> Result<(), String> {
    let key_path = wide(NOTIFICATIONS_SETTINGS_KEY);
    let value_name = wide(TOASTS_ENABLED_VALUE);
    let mut hkey = HKEY::default();
    // SAFETY: valid NUL-terminated UTF-16 key path and out pointer.
    let open_status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if open_status != ERROR_SUCCESS {
        return Err(format!(
            "Could not open Windows notification settings (error {}).",
            open_status.0
        ));
    }

    let dword: u32 = u32::from(!dnd_enabled);
    let bytes = dword.to_le_bytes();
    // SAFETY: `hkey` is a valid opened registry handle and `bytes` is a 4-byte REG_DWORD.
    let set_status = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            REG_DWORD,
            Some(&bytes),
        )
    };
    // SAFETY: `hkey` was opened by `RegCreateKeyExW` above.
    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if set_status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "Could not update Windows notification settings (error {}).",
            set_status.0
        ))
    }
}

pub struct SystemDnd {
    worker_tx: async_channel::Sender<WorkerRequest>,
    state: RefCell<DndStateMachine>,
    status: RefCell<DndStatus>,
    on_status: Box<dyn Fn(DndStatus)>,
}

impl SystemDnd {
    pub fn start(app: &adw::Application, on_status: impl Fn(DndStatus) + 'static) -> Rc<Self> {
        let (worker_tx, worker_rx) = async_channel::unbounded::<WorkerRequest>();
        let (reply_tx, reply_rx) = async_channel::unbounded::<WorkerReply>();

        std::thread::spawn(move || {
            while let Ok(req) = worker_rx.recv_blocking() {
                let reply = match req {
                    WorkerRequest::Acquire => {
                        let res = read_os_dnd().and_then(|prior| {
                            if prior {
                                Ok(true)
                            } else {
                                write_os_dnd(true).map(|()| false)
                            }
                        });
                        WorkerReply::Acquire(res)
                    }
                    WorkerRequest::Restore(target) => WorkerReply::Restore(write_os_dnd(target)),
                };
                if reply_tx.send_blocking(reply).is_err() {
                    break;
                }
            }
        });

        let initial_status = DndStatus {
            backend: DndBackendKind::Windows,
            available: true,
            active: false,
            detail: None,
            is_error: false,
        };

        let this = Rc::new(Self {
            worker_tx,
            state: RefCell::new(DndStateMachine::new()),
            status: RefCell::new(initial_status.clone()),
            on_status: Box::new(on_status),
        });
        (this.on_status)(initial_status);

        let weak = Rc::downgrade(&this);
        glib::spawn_future_local(async move {
            while let Ok(reply) = reply_rx.recv().await {
                let Some(this) = weak.upgrade() else {
                    break;
                };
                this.handle_reply(reply);
            }
        });

        let shutdown_ref = this.clone();
        app.connect_shutdown(move |_| shutdown_ref.shutdown());

        let left_on = dnd_left_on(DndBackendKind::Windows);
        let action = this.state.borrow_mut().start(left_on);
        this.execute_action(action);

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

    fn sync_status(&self, error: Option<String>) {
        let active = self.state.borrow().is_active();
        let (detail, is_error) = match error {
            Some(msg) => (Some(msg), true),
            None => (None, false),
        };
        self.set_status(DndStatus {
            backend: DndBackendKind::Windows,
            available: true,
            active,
            detail,
            is_error,
        });
    }

    fn execute_action(&self, action: DndAction) {
        match action {
            DndAction::NoOp => self.sync_status(None),
            DndAction::Acquire => {
                let _ = self.worker_tx.try_send(WorkerRequest::Acquire);
            }
            DndAction::Restore(target) => {
                let _ = self.worker_tx.try_send(WorkerRequest::Restore(target));
            }
        }
    }

    fn handle_reply(&self, reply: WorkerReply) {
        let (next, error) = match reply {
            WorkerReply::Acquire(Ok(prior)) => {
                if !prior {
                    note_dnd_held(DndBackendKind::Windows, true);
                }
                (self.state.borrow_mut().on_acquire_complete(Ok(prior)), None)
            }
            WorkerReply::Acquire(Err(err)) => (
                self.state.borrow_mut().on_acquire_complete(Err(())),
                Some(err),
            ),
            WorkerReply::Restore(Ok(())) => {
                note_dnd_held(DndBackendKind::Windows, false);
                (self.state.borrow_mut().on_restore_complete(Ok(())), None)
            }
            WorkerReply::Restore(Err(err)) => (
                self.state.borrow_mut().on_restore_complete(Err(())),
                Some(err),
            ),
        };
        self.sync_status(error);
        if next != DndAction::NoOp {
            self.execute_action(next);
        }
    }

    fn shutdown(&self) {
        let target = self.state.borrow_mut().shutdown_restore_target();
        if target.is_some_and(|dnd| write_os_dnd(dnd).is_ok()) {
            note_dnd_held(DndBackendKind::Windows, false);
        }
    }
}

//! Fallback global hotkey backend for platforms without native support yet.

use std::rc::Rc;

use crate::platform::hotkey_model::HotkeyStatus;
use crate::prefs::GlobalShortcutPrefs;

pub struct GlobalHotkeys {
    status: HotkeyStatus,
}

impl GlobalHotkeys {
    pub fn start(
        _app: &adw::Application,
        _initial: &GlobalShortcutPrefs,
        _on_trigger: impl Fn() + 'static,
        on_status: impl Fn(HotkeyStatus) + 'static,
    ) -> Rc<Self> {
        let status =
            HotkeyStatus::unsupported("Global hotkeys are not supported on this platform yet.");
        on_status(status.clone());
        Rc::new(Self { status })
    }

    pub fn apply(&self, _prefs: &GlobalShortcutPrefs) {}

    pub fn configure(&self, _parent: Option<&gtk::Window>) {}

    pub fn status(&self) -> HotkeyStatus {
        self.status.clone()
    }
}

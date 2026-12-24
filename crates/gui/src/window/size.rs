//! Opens the main window in the size it was left in.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use crate::prefs::WindowPrefs;

/// While the window is being dragged to a new size, only the last one counts.
const SAVE_DELAY: Duration = Duration::from_millis(400);

pub fn restore(window: &impl IsA<gtk::Window>, saved: WindowPrefs) {
    if saved.width > 0 && saved.height > 0 {
        window.set_default_size(saved.width, saved.height);
    }
    window.set_maximized(saved.maximized);
}

/// Calls `save` a moment after the window was resized or maximized. GTK keeps the default size at
/// the last one that wasn't maximized.
pub fn watch(window: &impl IsA<gtk::Window>, save: impl Fn(WindowPrefs) + 'static) {
    let save = Rc::new(save);
    let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let changed = move |window: &gtk::Window| {
        if let Some(earlier) = pending.take() {
            earlier.remove();
        }
        let (window, save, done) = (window.downgrade(), save.clone(), pending.clone());
        *pending.borrow_mut() = Some(glib::timeout_add_local_once(SAVE_DELAY, move || {
            done.take();
            if let Some(window) = window.upgrade() {
                let (width, height) = window.default_size();
                save(WindowPrefs {
                    width,
                    height,
                    maximized: window.is_maximized(),
                });
            }
        }));
    };
    let window = window.upcast_ref::<gtk::Window>();
    for property in ["default-width", "default-height", "maximized"] {
        let changed = changed.clone();
        window.connect_notify_local(Some(property), move |window, _| changed(window));
    }
}

#[cfg(test)]
mod tests;

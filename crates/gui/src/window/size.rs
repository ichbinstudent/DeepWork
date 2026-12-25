//! Opens the main window in the size it was left in, or in one that fits the
//! text and the screen.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::prefs::WindowPrefs;

/// While the window is being dragged to a new size, only the last one counts.
const SAVE_DELAY: Duration = Duration::from_millis(400);

/// The usual size, with text of the usual size.
const USUAL: (i32, i32) = (1060, 760);

/// The size to open in before anyone has resized the window. The layout goes
/// by the size of the text: larger text needs a larger window to show the
/// sidebar. On Windows that includes display scaling, which GTK applies to
/// the text only between 100 % and 200 %.
pub fn first() -> (i32, i32) {
    let dpi = gtk::Settings::default().map_or(-1, |s| s.gtk_xft_dpi());
    let screen = gdk::Display::default()
        .and_then(|d| d.monitors().item(0))
        .and_downcast::<gdk::Monitor>()
        .map(|m| (m.geometry().width(), m.geometry().height()));
    fitting(f64::from(dpi) / (96.0 * 1024.0), screen)
}

/// [`USUAL`] for text that is `text_scale` times as large as usual, with some
/// room left on the screen.
fn fitting(text_scale: f64, screen: Option<(i32, i32)>) -> (i32, i32) {
    let scale = text_scale.clamp(1.0, 3.0);
    let fit = |usual: i32, screen: Option<i32>, share: f64| {
        let wanted = f64::from(usual) * scale;
        let most = screen
            .filter(|&s| s > 0)
            .map_or(wanted, |s| f64::from(s) * share);
        wanted.min(most).round() as i32
    };
    (
        fit(USUAL.0, screen.map(|s| s.0), 0.95),
        fit(USUAL.1, screen.map(|s| s.1), 0.9),
    )
}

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
        window.connect_notify_local(
            Some(property),
            with!([changed], move |window, _| changed(window)),
        );
    }
}

#[cfg(test)]
mod tests;

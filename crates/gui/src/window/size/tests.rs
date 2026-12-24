use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::*;
use crate::util::tests::{has_display, run_on_gtk_thread};

#[test]
fn window_opens_in_the_saved_size() {
    if !has_display() {
        return;
    }
    run_on_gtk_thread(|| {
        let window = gtk::Window::new();
        window.set_default_size(1060, 760);
        let saved = WindowPrefs {
            width: 900,
            height: 640,
            maximized: true,
        };
        restore(&window, saved);
        assert_eq!(window.default_size(), (900, 640));
        assert!(window.is_maximized());

        // Nonsense in the file leaves the usual size.
        let broken = WindowPrefs {
            width: 0,
            height: -5,
            maximized: false,
        };
        restore(&window, broken);
        assert_eq!(window.default_size(), (900, 640));
        assert!(!window.is_maximized());
        window.destroy();
    });
}

#[test]
fn only_the_last_size_of_a_resize_is_saved() {
    if !has_display() {
        return;
    }
    run_on_gtk_thread(|| {
        let window = gtk::Window::new();
        let saves: Rc<RefCell<Vec<WindowPrefs>>> = Rc::default();
        let log = saves.clone();
        watch(&window, move |size| log.borrow_mut().push(size));
        for width in [800, 820, 840] {
            window.set_default_size(width, 600);
        }
        assert!(saves.borrow().is_empty());

        let end = Instant::now() + SAVE_DELAY + Duration::from_millis(300);
        while Instant::now() < end {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            *saves.borrow(),
            [WindowPrefs {
                width: 840,
                height: 600,
                maximized: false
            }]
        );
        window.destroy();
    });
}

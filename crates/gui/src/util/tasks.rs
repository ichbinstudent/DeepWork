//! Runs futures on the main loop.

use std::cell::Cell;
use std::rc::Rc;
use std::task::{Context, Waker};
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

/// Runs `task` on the main loop, and right away what it does before it first
/// has to wait. Nobody hears about its result.
pub fn spawn<T: 'static>(task: impl Future<Output = T> + 'static) {
    let mut task = Box::pin(task);
    if task
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending()
    {
        glib::spawn_future_local(task);
    }
}

/// Runs a new `task` at every click on `button`.
pub fn on_click<F: Future<Output = ()> + 'static>(
    button: &impl IsA<gtk::Button>,
    task: impl Fn() -> F + 'static,
) {
    button.as_ref().connect_clicked(move |_| spawn(task()));
}

/// Runs a task a moment later, and only the last of several in quick succession.
/// One that is still waiting when this is dropped doesn't run.
pub struct Debounce {
    delay: Duration,
    waiting: Rc<Cell<Option<glib::SourceId>>>,
}

impl Debounce {
    pub fn new(milliseconds: u64) -> Self {
        Self {
            delay: Duration::from_millis(milliseconds),
            waiting: Rc::default(),
        }
    }

    pub fn run(&self, task: impl FnOnce() + 'static) {
        let later = with!([waiting = self.waiting], move || {
            waiting.take();
            task();
        });
        self.cancel();
        self.waiting
            .set(Some(glib::timeout_add_local_once(self.delay, later)));
    }

    pub fn cancel(&self) {
        if let Some(earlier) = self.waiting.take() {
            earlier.remove();
        }
    }
}

impl Drop for Debounce {
    fn drop(&mut self) {
        self.cancel();
    }
}

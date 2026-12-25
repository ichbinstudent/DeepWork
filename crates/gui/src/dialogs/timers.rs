//! Shared dialog-scoped GLib timer helpers that cancel automatically on close.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;

/// Run `tick` every `interval` while `dialog` is open, automatically removing
/// the underlying GLib timeout source when `dialog` closes.
pub(super) fn attach_periodic_timer(
    dialog: &adw::Dialog,
    interval: Duration,
    tick: impl Fn() + 'static,
) {
    let timer_id: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
    let closed = Rc::new(Cell::new(false));
    let source = {
        let (timer_id, closed) = (timer_id.clone(), closed.clone());
        gtk::glib::timeout_add_local(interval, move || {
            if closed.get() {
                timer_id.borrow_mut().take();
                return gtk::glib::ControlFlow::Break;
            }
            tick();
            if closed.get() {
                timer_id.borrow_mut().take();
                gtk::glib::ControlFlow::Break
            } else {
                gtk::glib::ControlFlow::Continue
            }
        })
    };
    *timer_id.borrow_mut() = Some(source);
    dialog.connect_closed(move |_| {
        closed.set(true);
        if let Some(source) = timer_id.borrow_mut().take() {
            source.remove();
        }
    });
}

/// Dialog-scoped debounced one-shot timer. Scheduling a new callback cancels
/// any pending one, and closing the dialog cancels any pending timer.
#[derive(Clone)]
pub(super) struct DebounceTimer {
    delay: Duration,
    pending: Rc<RefCell<Option<gtk::glib::SourceId>>>,
    closed: Rc<Cell<bool>>,
}

impl DebounceTimer {
    pub(super) fn new(dialog: &adw::Dialog, delay: Duration) -> Self {
        let pending: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
        let closed = Rc::new(Cell::new(false));
        {
            let (pending, closed) = (pending.clone(), closed.clone());
            dialog.connect_closed(move |_| {
                closed.set(true);
                if let Some(id) = pending.borrow_mut().take() {
                    id.remove();
                }
            });
        }
        Self {
            delay,
            pending,
            closed,
        }
    }

    pub(super) fn schedule(&self, f: impl FnOnce() + 'static) {
        if let Some(id) = self.pending.borrow_mut().take() {
            id.remove();
        }
        if self.closed.get() {
            return;
        }
        let id = gtk::glib::timeout_add_local_once(
            self.delay,
            with!([pending = self.pending, closed = self.closed], move || {
                pending.borrow_mut().take();
                if !closed.get() {
                    f();
                }
            }),
        );
        *self.pending.borrow_mut() = Some(id);
    }
}

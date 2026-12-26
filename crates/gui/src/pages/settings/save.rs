//! Shared async `set_settings` mutation helper for Settings sections.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::Settings;
use deepwork_core::protocol::Status;

use crate::util::{AsyncFocusGuard, FormError, log_and_format_client_error, spawn};
use crate::window::Ctx;

/// Persist a `Settings` mutation asynchronously while guarding against
/// concurrent saves, preserving keyboard focus, resyncing UI state from the
/// daemon response, and reporting refusal/connection errors inline.
pub(in crate::pages) fn save_settings<W>(
    ctx: &Rc<Ctx>,
    in_flight: &Rc<Cell<bool>>,
    target: &W,
    error: &FormError,
    before_send: impl FnOnce(),
    mutate: impl FnOnce(&mut Settings),
    on_finish: impl FnOnce(&Rc<Ctx>, Option<&Status>) + 'static,
) where
    W: IsA<gtk::Widget> + Clone + 'static,
{
    if in_flight.get() {
        return;
    }
    let focus_guard = AsyncFocusGuard::capture(target);
    error.clear();
    in_flight.set(true);
    before_send();

    let mut settings = ctx
        .store
        .status()
        .map(|s| s.settings.clone())
        .unwrap_or_default();
    mutate(&mut settings);

    spawn(with!([ctx, in_flight, error, target], async move {
        let result = ctx.store.run(move |c| c.set_settings(settings)).await;
        in_flight.set(false);
        on_finish(&ctx, ctx.store.status().as_deref());
        if let Err(e) = result {
            error.set_for(&target, &log_and_format_client_error(&e));
        }
        focus_guard.restore();
    }));
}

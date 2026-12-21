//! Shared async `set_settings` mutation helper for Settings sections.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::Settings;
use deepwork_core::protocol::Status;

use crate::util::{AsyncFocusGuard, FormError, log_and_format_client_error};
use crate::window::Ctx;

/// Persist a `Settings` mutation asynchronously while guarding against
/// concurrent saves, preserving keyboard focus, resyncing UI state from the
/// daemon response, and reporting refusal/connection errors inline.
pub(super) fn save_settings<W>(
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

    let ctx2 = ctx.clone();
    let in_flight = in_flight.clone();
    let error = error.clone();
    let target = target.clone();
    ctx.store.run_and_refresh(
        move |c| c.set_settings(settings),
        move |res| {
            in_flight.set(false);
            let status = ctx2.store.status();
            on_finish(&ctx2, status.as_deref());
            if let Err(e) = res {
                error.set_for(&target, &log_and_format_client_error(&e));
            }
            focus_guard.restore();
        },
    );
}

//! Focus session start dialogs (single-block start/extend/schedule and multi-block session).

mod confirm;
mod pomodoro;
mod session;
mod single_block;
mod timer_controls;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use confirm::build_strict_start_confirmation;
#[cfg(test)]
pub(super) use pomodoro::{
    DEFAULT_SESSION_POMODORO, format_pomodoro_rhythm, pomodoro_rounds_minutes,
    pomodoro_switch_lock_reason, start_pomodoro_override,
};
pub use session::start_session;
pub use single_block::{effective_minutes, start};

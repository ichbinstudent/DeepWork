//! Dialogs to start one block, now or later, or several, and to add time.

mod confirm;
mod pomodoro;
mod session;
mod single_block;
mod timer;

pub use session::start_session;
pub use single_block::start;
pub use timer::effective_minutes;

#[cfg(test)]
mod tests;

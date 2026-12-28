//! Data model and pure blocking logic.
//!
//! Everything here is side-effect free and takes `now` (unix seconds)
//! explicitly so it can be unit-tested. The daemon owns the only mutable copy
//! of the state; the GUI only ever sees [`crate::protocol::BlockStatus`].

mod block;
mod custom_list;
mod day_times;
mod lock;
mod schedule;
mod settings;
mod validation;

pub use block::*;
pub use custom_list::*;
pub use day_times::*;
pub use lock::*;
pub use schedule::*;
pub use settings::*;
pub use validation::*;
pub(crate) use validation::{is_shell_package, normalize_domain_cow};

#[cfg(test)]
mod tests;

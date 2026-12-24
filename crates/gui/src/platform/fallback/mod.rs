//! Systems without a native implementation yet: no tray icon, installed
//! apps from GIO only, no list of running apps.
//!
//! - macOS tray: `NSStatusItem` (e.g. through the `tray-icon` crate).

pub mod apps;
pub mod dnd;
pub mod hotkeys;
pub mod tray;

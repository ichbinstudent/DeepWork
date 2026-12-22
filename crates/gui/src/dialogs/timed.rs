//! Shared accessibility and focus helpers for timed confirmation/unlock dialogs.

use adw::prelude::*;

use crate::a11y;
use crate::util::{set_sensitive_with_fallback, set_visible_with_fallback};

/// Minimum lead time (seconds) before a timed window expires to fire a
/// high-priority expiry warning (WCAG 2.2 SC 2.2.1 Timing Adjustable).
pub(crate) const MIN_EXPIRY_WARNING_SECONDS: f64 = 20.0;

/// Build a centered vertical `AccessibleRole::Status` region for timed dialog
/// countdown and status labels (WCAG 2.2 SC 4.1.3, Technique `ARIA22`).
pub(crate) fn timed_status_region(spacing: i32, label: &str) -> gtk::Box {
    let region = a11y::status_region(spacing, label);
    region.set_orientation(gtk::Orientation::Vertical);
    region.set_halign(gtk::Align::Center);
    region
}

/// Show or hide a timed-dialog control while preserving keyboard focus on a
/// visible, sensitive fallback when hiding the focused control (WCAG 2.2 SC 2.4.3).
pub(crate) fn set_timed_control_visible(
    widget: &impl IsA<gtk::Widget>,
    visible: bool,
    fallbacks: &[&gtk::Widget],
) -> bool {
    set_visible_with_fallback(widget, visible, fallbacks)
}

/// Enable or disable a timed-dialog control while preserving keyboard focus on
/// a visible, sensitive fallback when disabling the focused control (WCAG 2.2 SC 2.4.3).
pub(crate) fn set_timed_control_sensitive(
    widget: &impl IsA<gtk::Widget>,
    sensitive: bool,
    fallbacks: &[&gtk::Widget],
) -> bool {
    set_sensitive_with_fallback(widget, sensitive, fallbacks)
}

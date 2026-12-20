//! Shared GTK4 accessibility helpers for custom Cairo widgets.
//!
//! Centralizes `AccessibleRole`, `AccessibleProperty`, `AccessibleRelation`,
//! and `AccessibleState` updates so custom `gtk::DrawingArea` widgets
//! (`BarChart`, `Ring`, and future widgets such as `ScheduleGrid`) expose
//! consistent semantics on both Linux AT-SPI and Windows UI Automation.

use std::f64::consts::PI;

use gtk::accessible::{Property, Relation, State};
use gtk::prelude::*;
use gtk::{cairo, gdk};

use crate::theme::{FOCUS_RING_ALPHA, FOCUS_RING_WIDTH};

use super::{rounded_rect, set_source_alpha};

/// Create a keyboard-focusable `gtk::DrawingArea` with the given accessible
/// role and an `EventControllerFocus` that queues a redraw on focus enter and
/// leave so Cairo focus indicators appear and clear immediately.
///
/// In GTK4, `accessible-role` is construct-only, so custom Cairo widgets must
/// assign their role at construction time.
pub fn drawing_area(role: gtk::AccessibleRole) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .accessible_role(role)
        .focusable(true)
        .build();
    let focus = gtk::EventControllerFocus::new();
    {
        let area = area.clone();
        focus.connect_enter(move |_| area.queue_draw());
    }
    {
        let area = area.clone();
        focus.connect_leave(move |_| area.queue_draw());
    }
    area.add_controller(focus);
    area
}

/// Draw a high-contrast 2px rounded-rectangle keyboard focus indicator.
pub fn draw_focus_rect(
    cr: &cairo::Context,
    fg: &gdk::RGBA,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
) {
    let _ = cr.save();
    cr.set_dash(&[], 0.0);
    cr.set_line_width(FOCUS_RING_WIDTH);
    set_source_alpha(cr, fg, FOCUS_RING_ALPHA);
    rounded_rect(cr, x, y, w, h, radius);
    let _ = cr.stroke();
    let _ = cr.restore();
}

/// Draw a high-contrast 2px circular keyboard focus indicator.
pub fn draw_focus_circle(cr: &cairo::Context, fg: &gdk::RGBA, cx: f64, cy: f64, radius: f64) {
    if radius <= 0.0 {
        return;
    }
    let _ = cr.save();
    cr.set_dash(&[], 0.0);
    cr.set_line_width(FOCUS_RING_WIDTH);
    set_source_alpha(cr, fg, FOCUS_RING_ALPHA);
    cr.new_sub_path();
    cr.arc(cx, cy, radius, 0.0, 2.0 * PI);
    let _ = cr.stroke();
    let _ = cr.restore();
}

/// Set `AccessibleProperty::Label` on an accessible widget.
#[allow(dead_code)]
pub fn set_label(widget: &impl IsA<gtk::Accessible>, label: &str) {
    widget.update_property(&[Property::Label(label)]);
}

/// Set `AccessibleProperty::Description` on an accessible widget.
pub fn set_description(widget: &impl IsA<gtk::Accessible>, description: &str) {
    widget.update_property(&[Property::Description(description)]);
}

/// Set both `AccessibleProperty::Label` and `AccessibleProperty::Description`.
#[allow(dead_code)]
pub fn set_label_and_description(
    widget: &impl IsA<gtk::Accessible>,
    label: &str,
    description: &str,
) {
    widget.update_property(&[Property::Label(label), Property::Description(description)]);
}

/// Link `widget` to one or more labelling widgets via
/// `AccessibleRelation::LabelledBy`.
pub fn set_labelled_by(widget: &impl IsA<gtk::Accessible>, labels: &[&gtk::Accessible]) {
    widget.update_relation(&[Relation::LabelledBy(labels)]);
}

/// Link `widget` to an extended description / data table widget via
/// `AccessibleRelation::Details`.
pub fn set_details(widget: &impl IsA<gtk::Accessible>, targets: &[&gtk::Accessible]) {
    widget.update_relation(&[Relation::Details(targets)]);
}

/// Link `widget` to one or more describing widgets via
/// `AccessibleRelation::DescribedBy`.
#[allow(dead_code)]
pub fn set_described_by(widget: &impl IsA<gtk::Accessible>, targets: &[&gtk::Accessible]) {
    widget.update_relation(&[Relation::DescribedBy(targets)]);
}

/// Initialize numeric bounds (`ValueMin` and `ValueMax`) for a progress bar or
/// range widget.
pub fn set_progress_range(widget: &impl IsA<gtk::Accessible>, min: f64, max: f64) {
    widget.update_property(&[Property::ValueMin(min), Property::ValueMax(max)]);
}

/// Update the accessible label, current numeric value, and human-readable value
/// text for a progress bar or range widget.
pub fn set_progress_value(
    widget: &impl IsA<gtk::Accessible>,
    label: &str,
    now: f64,
    value_text: &str,
) {
    widget.update_property(&[
        Property::Label(label),
        Property::ValueNow(now),
        Property::ValueText(value_text),
    ]);
}

/// Hide a purely decorative or duplicate overlaid widget from assistive
/// technologies while keeping it visually rendered.
pub fn hide_from_screen_reader(widget: &impl IsA<gtk::Accessible>) {
    widget.update_state(&[State::Hidden(true)]);
}

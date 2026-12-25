//! Shared GTK4 accessibility widget helpers (WCAG 2.2 SC 1.3.1).

use std::f64::consts::PI;

use adw::prelude::*;
use gtk::accessible::{Property, Relation, State};
use gtk::{cairo, gdk};

use crate::theme::{FOCUS_RING_ALPHA, FOCUS_RING_WIDTH};
use crate::util::pill;
use crate::widgets::{rounded_rect, set_source_alpha};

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
///
/// GTK links a button to its visible text, and libadwaita a row's
/// activatable widget to the row's title. Those links would win over `label`,
/// so call this after `set_activatable_widget`.
pub fn set_label(widget: &impl IsA<gtk::Accessible>, label: &str) {
    if widget.is::<gtk::Button>() || widget.is::<gtk::CheckButton>() {
        widget.reset_relation(gtk::AccessibleRelation::LabelledBy);
    }
    widget.update_property(&[Property::Label(label)]);
}

/// Set `AccessibleProperty::Description` on an accessible widget.
pub fn set_description(widget: &impl IsA<gtk::Accessible>, description: &str) {
    widget.update_property(&[Property::Description(description)]);
}

/// Set `AccessibleProperty::ValueText` on an accessible widget.
pub fn set_value_text(widget: &impl IsA<gtk::Accessible>, value_text: &str) {
    widget.update_property(&[Property::ValueText(value_text)]);
}

/// Link `widget` to one or more labelling widgets via
/// `AccessibleRelation::LabelledBy`.
pub fn set_labelled_by(widget: &impl IsA<gtk::Accessible>, labels: &[&gtk::Accessible]) {
    widget.update_relation(&[Relation::LabelledBy(labels)]);
}

/// Link `widget` to one or more describing widgets via
/// `AccessibleRelation::DescribedBy`.
pub fn set_described_by(widget: &impl IsA<gtk::Accessible>, targets: &[&gtk::Accessible]) {
    widget.update_relation(&[Relation::DescribedBy(targets)]);
}

/// Link `widget` to an extended description / data table widget via
/// `AccessibleRelation::Details`.
pub fn set_details(widget: &impl IsA<gtk::Accessible>, targets: &[&gtk::Accessible]) {
    widget.update_relation(&[Relation::Details(targets)]);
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

/// Build a `gtk::Label` exposed as a heading at the given `level` (1..=6).
pub fn heading_label(text: &str, level: i32, css_class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .accessible_role(gtk::AccessibleRole::Heading)
        .build();
    if !css_class.is_empty() {
        label.add_css_class(css_class);
    }
    label.update_property(&[gtk::accessible::Property::Level(level)]);
    label
}

/// Build a statistics summary tile (`.stat-tile`) with `AccessibleRole::Group`
/// and `LabelledBy` relations linking both the tile container and its live
/// value label to the metric label.
pub fn stat_tile(label: &str) -> (gtk::Box, gtk::Label) {
    stat_tile_impl(label, None)
}

/// Build a statistics summary tile with a concise explanatory subtitle linked
/// via `AccessibleRelation::DescribedBy`.
#[cfg(test)]
pub fn stat_tile_with_subtitle(label: &str, subtitle: &str) -> (gtk::Box, gtk::Label) {
    stat_tile_impl(label, Some(subtitle))
}

/// Build a statistics summary tile with a dynamic subtitle label whose text and
/// visibility can be updated via [`set_stat_tile_subtitle`] while keeping
/// `AccessibleRelation::DescribedBy` in sync.
pub fn stat_tile_with_dynamic_subtitle(label: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let (container, value) = stat_tile_impl(label, Some(""));
    let subtitle = container
        .last_child()
        .and_downcast::<gtk::Label>()
        .expect("stat tile subtitle child");
    set_stat_tile_subtitle(&container, &value, &subtitle, None);
    (container, value, subtitle)
}

/// Update a dynamic statistics tile subtitle and its `DescribedBy` accessibility
/// relations. Passing `None` hides the subtitle and clears `DescribedBy`.
pub fn set_stat_tile_subtitle(
    container: &gtk::Box,
    value: &gtk::Label,
    subtitle: &gtk::Label,
    text: Option<&str>,
) {
    match text {
        Some(text) if !text.is_empty() => {
            subtitle.set_label(text);
            subtitle.set_visible(true);
            set_described_by(container, &[subtitle.upcast_ref()]);
            set_described_by(value, &[subtitle.upcast_ref()]);
        }
        _ => {
            subtitle.set_label("");
            subtitle.set_visible(false);
            container.reset_relation(gtk::AccessibleRelation::DescribedBy);
            value.reset_relation(gtk::AccessibleRelation::DescribedBy);
        }
    }
}

fn stat_tile_impl(label: &str, subtitle: Option<&str>) -> (gtk::Box, gtk::Label) {
    let container = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    container.add_css_class("stat-tile");

    let label_widget = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["stat-label"])
        .build();
    let value = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["stat-value"])
        .build();

    container.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        label_widget.upcast_ref()
    ])]);
    value.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        label_widget.upcast_ref()
    ])]);

    container.append(&label_widget);
    container.append(&value);

    if let Some(sub) = subtitle {
        let sub_widget = gtk::Label::builder()
            .label(sub)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["caption", "muted-text"])
            .build();
        container.update_relation(&[gtk::accessible::Relation::DescribedBy(&[
            sub_widget.upcast_ref()
        ])]);
        value.update_relation(&[gtk::accessible::Relation::DescribedBy(&[
            sub_widget.upcast_ref()
        ])]);
        container.append(&sub_widget);
    }

    (container, value)
}

/// Set an accessible `role` on `container` and link it to `heading` via
/// `AccessibleRelation::LabelledBy`.
pub fn label_container(
    container: &impl IsA<gtk::Accessible>,
    role: gtk::AccessibleRole,
    heading: &impl IsA<gtk::Accessible>,
) {
    container.set_property("accessible-role", role);
    container.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        heading.upcast_ref()
    ])]);
}

/// Build a status pill with a descriptive accessible label (e.g. including units).
pub fn labeled_pill(text: &str, class: &str, a11y_label: &str) -> gtk::Label {
    let label = pill(text, class);
    label.update_property(&[gtk::accessible::Property::Label(a11y_label)]);
    label
}

/// Wrap `child` in a `Navigation` landmark container so an inner `gtk::ListBox`
/// preserves its native `List` and `ListItem` semantics.
pub fn navigation_landmark(child: &impl IsA<gtk::Widget>, label: &str) -> gtk::Box {
    let landmark = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .accessible_role(gtk::AccessibleRole::Navigation)
        .build();
    landmark.update_property(&[gtk::accessible::Property::Label(label)]);
    landmark.append(child);
    landmark
}

/// Build a `Status` region container with the given `spacing` and accessible `label`.
pub fn status_region(spacing: i32, label: &str) -> gtk::Box {
    let region = gtk::Box::builder()
        .spacing(spacing)
        .accessible_role(gtk::AccessibleRole::Status)
        .build();
    region.update_property(&[gtk::accessible::Property::Label(label)]);
    region
}

/// Build a wrapping `RadioGroup` container labelled by `labelled_by`.
pub fn radio_group(spacing: i32, labelled_by: &impl IsA<gtk::Widget>) -> adw::WrapBox {
    let group = adw::WrapBox::builder()
        .child_spacing(spacing)
        .line_spacing(spacing)
        .accessible_role(gtk::AccessibleRole::RadioGroup)
        .build();
    set_labelled_by(
        group.upcast_ref::<gtk::Widget>(),
        &[labelled_by.upcast_ref::<gtk::Widget>().upcast_ref()],
    );
    group
}

/// Build a toggle button exposed as a `Radio` button with an accessible `label`
/// and matching tooltip text, keeping `AccessibleState::Checked` in sync with
/// its active state.
pub fn radio_toggle(child: &impl IsA<gtk::Widget>, label: &str) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder()
        .child(child)
        .tooltip_text(label)
        .accessible_role(gtk::AccessibleRole::Radio)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button.update_state(&[gtk::accessible::State::Checked(
        gtk::AccessibleTristate::False,
    )]);
    button.connect_toggled(|b| {
        let state = if b.is_active() {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        };
        b.update_state(&[gtk::accessible::State::Checked(state)]);
    });
    button
}

#[cfg(test)]
mod tests;

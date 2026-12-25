//! Shared GTK4 accessibility widget helpers (WCAG 2.2 SC 1.3.1).

use std::f64::consts::PI;

use adw::prelude::*;
use gtk::accessible::{Property, Relation, State};
use gtk::{AccessibleRole, Orientation, cairo, gdk};

use crate::theme::{FOCUS_RING_ALPHA, FOCUS_RING_WIDTH};
use crate::util::{hbox, pill, vbox, wrap_label};
use crate::widgets::{rounded_rect, set_source_alpha};

/// Create a keyboard-focusable `gtk::DrawingArea` with the given accessible
/// role and an `EventControllerFocus` that queues a redraw on focus enter and
/// leave so Cairo focus indicators appear and clear immediately.
///
/// In GTK4, `accessible-role` is construct-only, so custom Cairo widgets must
/// assign their role at construction time.
pub fn drawing_area(role: AccessibleRole) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .accessible_role(role)
        .focusable(true)
        .build();
    let focus = gtk::EventControllerFocus::new();
    focus.connect_enter(with!([area], move |_| area.queue_draw()));
    focus.connect_leave(with!([area], move |_| area.queue_draw()));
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
        .accessible_role(AccessibleRole::Heading)
        .build();
    if !css_class.is_empty() {
        label.add_css_class(css_class);
    }
    label.update_property(&[Property::Level(level)]);
    label
}

/// A tile with a figure of the statistics, which screen readers read together
/// with its title and the text below it.
pub struct StatTile {
    pub widget: gtk::Box,
    pub title: gtk::Label,
    pub value: gtk::Label,
    pub subtitle: gtk::Label,
}

impl StatTile {
    pub fn new(title: &str) -> Self {
        let widget = vbox(4)
            .accessible_role(AccessibleRole::Group)
            .css_classes(["stat-tile"])
            .build();
        let title = wrap_label(title).css_classes(["stat-label"]).build();
        let value = wrap_label("").css_classes(["stat-value"]).build();
        let subtitle = wrap_label("")
            .css_classes(["caption", "muted-text"])
            .visible(false)
            .build();
        for part in widgets![widget, value] {
            set_labelled_by(part, &[title.upcast_ref()]);
        }
        append!(widget; title, value, subtitle);
        Self {
            widget,
            title,
            value,
            subtitle,
        }
    }

    pub fn set_subtitle(&self, text: Option<&str>) {
        self.subtitle.set_label(text.unwrap_or_default());
        self.subtitle.set_visible(text.is_some());
        for part in widgets![self.widget, self.value] {
            match text {
                Some(_) => set_described_by(part, &[self.subtitle.upcast_ref()]),
                None => part.reset_relation(gtk::AccessibleRelation::DescribedBy),
            }
        }
    }
}

/// Set an accessible `role` on `container` and link it to `heading` via
/// `AccessibleRelation::LabelledBy`.
pub fn label_container(
    container: &impl IsA<gtk::Accessible>,
    role: AccessibleRole,
    heading: &impl IsA<gtk::Accessible>,
) {
    container.set_property("accessible-role", role);
    container.update_relation(&[Relation::LabelledBy(&[heading.upcast_ref()])]);
}

/// Build a status pill with a descriptive accessible label (e.g. including units).
pub fn labeled_pill(text: &str, class: &str, a11y_label: &str) -> gtk::Label {
    let label = pill(text, class);
    label.update_property(&[Property::Label(a11y_label)]);
    label
}

/// Wrap `child` in a `Navigation` landmark container so an inner `gtk::ListBox`
/// preserves its native `List` and `ListItem` semantics.
pub fn navigation_landmark(child: &impl IsA<gtk::Widget>, label: &str) -> gtk::Box {
    let landmark = gtk::Box::builder()
        .orientation(Orientation::Vertical)
        .accessible_role(AccessibleRole::Navigation)
        .build();
    landmark.update_property(&[Property::Label(label)]);
    landmark.append(child);
    landmark
}

/// Build a `Status` region container with the given `spacing` and accessible `label`.
pub fn status_region(spacing: i32, label: &str) -> gtk::Box {
    let region = hbox(spacing)
        .accessible_role(AccessibleRole::Status)
        .build();
    region.update_property(&[Property::Label(label)]);
    region
}

/// Build a wrapping `RadioGroup` container labelled by `labelled_by`.
pub fn radio_group(spacing: i32, labelled_by: &impl IsA<gtk::Widget>) -> adw::WrapBox {
    let group = adw::WrapBox::builder()
        .child_spacing(spacing)
        .line_spacing(spacing)
        .accessible_role(AccessibleRole::RadioGroup)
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
        .accessible_role(AccessibleRole::Radio)
        .build();
    button.update_property(&[Property::Label(label)]);
    button.update_state(&[State::Checked(gtk::AccessibleTristate::False)]);
    button.connect_toggled(|b| {
        let state = if b.is_active() {
            gtk::AccessibleTristate::True
        } else {
            gtk::AccessibleTristate::False
        };
        b.update_state(&[State::Checked(state)]);
    });
    button
}

#[cfg(test)]
mod tests;

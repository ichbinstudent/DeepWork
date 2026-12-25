//! Circular progress ring with a label in the middle.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use gtk::pango::WrapMode;
use gtk::prelude::*;
use gtk::{AccessibleRole, Align, Orientation};

use crate::a11y;
use crate::theme::{FOCUS_RING_WIDTH, RING_TRACK_ALPHA};
use crate::util::{color_rgba, vbox};

use super::{Canvas, Rect, connect_theme_redraw, on_font_change, set_draw};

const STROKE_WIDTH: f64 = 12.0;
const INNER_PADDING: f64 = 14.0;
/// Room for the focus ring and a gap to it.
const MARGIN: f64 = FOCUS_RING_WIDTH + 3.0;

/// The largest ring in a narrow window; above that, a bar takes its place. With
/// normal text the ring fits, at 200% of the size it's always a bar.
pub const COMPACT_MAX_DIAMETER: i32 = 216;

/// How much smaller than the maximum the ring has to be to replace the bar
/// again, so that they don't take turns when the text changes a little.
const HYSTERESIS: i32 = 16;

#[derive(Clone, PartialEq, Eq)]
pub enum RingColor {
    Accent,
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingMode {
    Focus,
    Break,
    Frozen,
    Idle,
}

/// The name, the percentage and the value in words for screen readers.
fn describe(mode: RingMode, fraction: f64, time: &str) -> (&'static str, u8, String) {
    let fraction = if fraction.is_finite() { fraction } else { 0.0 };
    let percent = (fraction.clamp(0.0, 1.0) * 100.0).round() as u8;
    let left = format!("{percent} percent, {time} remaining");
    match mode {
        RingMode::Focus => ("Focus session progress", percent, left),
        RingMode::Break => ("Break progress", percent, left),
        RingMode::Frozen => (
            "Computer frozen",
            percent,
            format!("Locked, {time} remaining"),
        ),
        RingMode::Idle => ("Focus time today", 0, format!("{time} focused today")),
    }
}

/// The ring around a label of this size.
fn diameter(label_w: i32, label_h: i32, min: i32) -> i32 {
    let diagonal = f64::from(label_w.max(0)).hypot(label_h.max(0).into());
    let ring = diagonal + 2.0 * (STROKE_WIDTH + INNER_PADDING + MARGIN);
    (ring.ceil() as i32).max(min)
}

/// Whether a bar has to take the place of a ring with this diameter.
fn needs_bar(diameter: i32, max: Option<i32>, is_bar: bool) -> bool {
    max.is_some_and(|max| diameter > if is_bar { max - HYSTERESIS } else { max })
}

pub struct Ring {
    pub widget: gtk::Box,
    overlay: gtk::Overlay,
    area: gtk::DrawingArea,
    center: gtk::Box,
    min_size: i32,
    progress: RefCell<(f64, RingColor)>,
    is_bar: Cell<bool>,
    max_diameter: Cell<Option<i32>>,
    described: RefCell<Option<(&'static str, u8, String)>>,
    pub time: gtk::Label,
    pub caption: gtk::Label,
}

impl Ring {
    pub fn new(min_size: i32) -> Rc<Self> {
        let area = a11y::drawing_area(AccessibleRole::ProgressBar);
        a11y::set_progress_range(&area, 0.0, 100.0);
        connect_theme_redraw(&area);
        // The area itself tells screen readers all of this.
        let [time, caption] = ["ring-time", "ring-caption"].map(|class| {
            let label = gtk::Label::builder()
                .css_classes([class])
                .wrap_mode(WrapMode::WordChar)
                .accessible_role(AccessibleRole::Presentation)
                .build();
            a11y::hide_from_screen_reader(&label);
            label
        });
        let centered = || vbox(0).halign(Align::Center).valign(Align::Center);
        let center = centered()
            .accessible_role(AccessibleRole::Presentation)
            .build();
        a11y::hide_from_screen_reader(&center);
        append!(center; time, caption);
        let overlay = gtk::Overlay::builder()
            .child(&area)
            .halign(Align::Center)
            .valign(Align::Center)
            .build();
        overlay.add_overlay(&center);
        let widget = centered().build();
        widget.append(&overlay);
        let ring = Rc::new(Self {
            widget,
            overlay,
            area,
            center,
            min_size,
            progress: RefCell::new((0.0, RingColor::Accent)),
            is_bar: Cell::default(),
            max_diameter: Cell::default(),
            described: RefCell::default(),
            time,
            caption,
        });
        ring.update_size();
        set_draw(
            &ring.area,
            weak!([ring], |canvas: &Canvas| ring.draw(canvas)),
        );
        on_font_change(&ring.area, weak!([ring], || ring.update_size()));
        ring
    }

    /// From this diameter on, a bar takes the place of the ring.
    pub fn set_max_diameter(&self, max_diameter: Option<i32>) {
        if self.max_diameter.replace(max_diameter) != max_diameter {
            self.update_size();
        }
    }

    fn show_as_bar(&self, is_bar: bool) {
        self.is_bar.set(is_bar);
        let Self {
            widget,
            overlay,
            center,
            area,
            ..
        } = self;
        if is_bar {
            overlay.remove_overlay(center);
            overlay.set_child(gtk::Widget::NONE);
            widget.remove(overlay);
            append!(widget; center, area);
        } else {
            widget.remove(center);
            widget.remove(area);
            overlay.set_child(Some(area));
            overlay.add_overlay(center);
            widget.append(overlay);
        }
        widget.set_spacing(if is_bar { 10 } else { 0 });
        for part in widgets![widget, center, area] {
            part.set_halign(if is_bar { Align::Fill } else { Align::Center });
        }
        widget.set_hexpand(is_bar);
        area.set_hexpand(is_bar);
        for label in [&self.time, &self.caption] {
            label.set_xalign(if is_bar { 0.0 } else { 0.5 });
            label.set_wrap(is_bar);
        }
        area.queue_draw();
    }

    fn update_size(&self) {
        let natural = |orientation| self.center.measure(orientation, -1).1;
        let (w, h) = (
            natural(Orientation::Horizontal),
            natural(Orientation::Vertical),
        );
        let size = diameter(w, h, self.min_size);
        let is_bar = needs_bar(size, self.max_diameter.get(), self.is_bar.get());
        if is_bar != self.is_bar.get() {
            self.show_as_bar(is_bar);
        }
        let bar_h = (STROKE_WIDTH + 2.0 * MARGIN) as i32;
        let (w, h) = if is_bar { (0, bar_h) } else { (size, size) };
        self.area.set_content_width(w);
        self.area.set_content_height(h);
    }

    pub fn set(&self, fraction: f64, color: RingColor, time: &str, caption: &str, mode: RingMode) {
        let is_changed = {
            let (shown, shown_color) = &*self.progress.borrow();
            (shown - fraction).abs() > 1e-4 || *shown_color != color
        };
        if is_changed {
            self.progress.replace((fraction, color));
            self.area.queue_draw();
        }
        self.time.set_label(time);
        self.caption.set_label(caption);
        self.update_size();

        let next = Some(describe(mode, fraction, time));
        if *self.described.borrow() != next
            && let Some((label, percent, text)) = &next
        {
            a11y::set_progress_value(&self.area, label, f64::from(*percent), text);
        }
        self.described.replace(next);
    }

    fn draw(&self, canvas: &Canvas) {
        let (fraction, color) = &*self.progress.borrow();
        let color = match color {
            RingColor::Accent => super::accent(),
            RingColor::Named(name) => color_rgba(name),
        };
        let all = Rect::new(0.0, 0.0, canvas.w, canvas.h);
        let has_focus = self.area.has_visible_focus();
        canvas.ink(RING_TRACK_ALPHA);
        if self.is_bar.get() {
            let bar = all.inset(MARGIN);
            let radius = bar.h / 2.0;
            canvas.fill(bar, radius);
            if *fraction > 0.0 {
                canvas.color(&color);
                canvas.fill(
                    Rect {
                        w: (bar.w * fraction.min(1.0)).max(bar.h),
                        ..bar
                    },
                    radius,
                );
            }
            if has_focus {
                canvas.focus_ring(all.inset(FOCUS_RING_WIDTH / 2.0), radius + MARGIN);
            }
            return;
        }
        let size = canvas.w.min(canvas.h);
        let (x, y, radius) = (
            canvas.w / 2.0,
            canvas.h / 2.0,
            ((size - STROKE_WIDTH) / 2.0 - MARGIN).max(1.0),
        );
        let arc = |fraction: f64| {
            canvas
                .cr
                .arc(x, y, radius, -PI / 2.0, (2.0 * fraction - 0.5) * PI);
            let _ = canvas.cr.stroke();
        };
        canvas.cr.set_line_width(STROKE_WIDTH);
        canvas.cr.set_line_cap(gtk::cairo::LineCap::Round);
        arc(1.0);
        if *fraction > 0.0 {
            canvas.color(&color);
            arc(fraction.clamp(0.002, 1.0));
        }
        if has_focus {
            let circle = Rect::new(x - size / 2.0, y - size / 2.0, size, size);
            canvas.focus_ring(circle.inset(FOCUS_RING_WIDTH / 2.0), size);
        }
    }
}

#[cfg(test)]
mod tests;

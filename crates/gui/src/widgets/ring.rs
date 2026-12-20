//! Circular progress ring with a label in the middle.

use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;

use crate::a11y;
use crate::theme::{FOCUS_RING_WIDTH, RING_TRACK_ALPHA};
use crate::util::color_rgba;

use super::{connect_theme_redraw, on_font_change, set_source_alpha, set_source_opaque};

const STROKE_WIDTH: f64 = 12.0;
const INNER_PADDING: f64 = 14.0;
const FOCUS_GAP: f64 = 3.0;
const FOCUS_MARGIN: f64 = FOCUS_RING_WIDTH + FOCUS_GAP;

#[derive(Clone, PartialEq, Eq)]
pub enum RingColor {
    Accent,
    Named(String),
}

impl RingColor {
    fn resolve(&self) -> gdk::RGBA {
        match self {
            Self::Accent => super::accent(),
            Self::Named(name) => color_rgba(name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingMode {
    Focus,
    Break,
    Frozen,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingA11y {
    pub label: String,
    pub percent: u8,
    pub value_text: String,
}

/// Convert a `0.0..=1.0` fraction to a rounded integer percentage (`0..=100`).
pub fn round_percent(fraction: f64) -> u8 {
    if !fraction.is_finite() {
        return 0;
    }
    (fraction.clamp(0.0, 1.0) * 100.0).round() as u8
}

/// Build the accessible label, numeric percentage, and human-readable value
/// text for the progress ring across all operational states.
pub fn format_ring_a11y(mode: RingMode, fraction: f64, time: &str) -> RingA11y {
    let percent = round_percent(fraction);
    match mode {
        RingMode::Focus => RingA11y {
            label: "Focus session progress".into(),
            percent,
            value_text: format!("{percent} percent, {time} remaining"),
        },
        RingMode::Break => RingA11y {
            label: "Break progress".into(),
            percent,
            value_text: format!("{percent} percent, {time} remaining"),
        },
        RingMode::Frozen => RingA11y {
            label: "Computer frozen".into(),
            percent,
            value_text: format!("Locked, {time} remaining"),
        },
        RingMode::Idle => RingA11y {
            label: "Focus time today".into(),
            percent: 0,
            value_text: format!("{time} focused today"),
        },
    }
}

/// Returns `true` and updates `cache` if `next` differs from the previously
/// announced accessibility snapshot.
fn update_a11y_cache(cache: &mut Option<RingA11y>, next: &RingA11y) -> bool {
    if cache.as_ref() == Some(next) {
        return false;
    }
    *cache = Some(next.clone());
    true
}

#[derive(Clone)]
pub struct Ring {
    pub widget: gtk::Overlay,
    area: gtk::DrawingArea,
    center: gtk::Box,
    min_size: i32,
    state: Rc<RefCell<(f64, RingColor)>>,
    last_a11y: Rc<RefCell<Option<RingA11y>>>,
    pub time: gtk::Label,
    pub caption: gtk::Label,
}

fn ring_diameter(center: &gtk::Box, min_size: i32) -> i32 {
    let (_, nat_w, _, _) = center.measure(gtk::Orientation::Horizontal, -1);
    let (_, nat_h, _, _) = center.measure(gtk::Orientation::Vertical, -1);
    let diagonal = (nat_w as f64).hypot(nat_h as f64);
    let needed = (diagonal + 2.0 * (STROKE_WIDTH + INNER_PADDING + FOCUS_MARGIN)).ceil() as i32;
    needed.max(min_size)
}

impl Ring {
    pub fn new(min_size: i32) -> Self {
        let area = a11y::drawing_area(gtk::AccessibleRole::ProgressBar);
        area.set_content_width(min_size);
        area.set_content_height(min_size);
        connect_theme_redraw(&area);
        a11y::set_progress_range(&area, 0.0, 100.0);
        let state = Rc::new(RefCell::new((0.0, RingColor::Accent)));
        let st = state.clone();
        area.set_draw_func(move |area, cr, w, h| {
            let (frac, color): (f64, gdk::RGBA) = {
                let s = st.borrow();
                (s.0, s.1.resolve())
            };
            let fg = area.color();
            let line = STROKE_WIDTH;
            let size = w.min(h) as f64;
            let r = ((size - line) / 2.0 - FOCUS_MARGIN).max(1.0);
            let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
            cr.set_line_width(line);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            set_source_alpha(cr, &fg, RING_TRACK_ALPHA);
            cr.arc(cx, cy, r, 0.0, 2.0 * PI);
            let _ = cr.stroke();
            if frac > 0.0 {
                set_source_opaque(cr, &color);
                let start = -PI / 2.0;
                cr.arc(cx, cy, r, start, start + 2.0 * PI * frac.clamp(0.002, 1.0));
                let _ = cr.stroke();
            }
            if area.has_visible_focus() {
                let focus_r = size / 2.0 - FOCUS_RING_WIDTH / 2.0;
                a11y::draw_focus_circle(cr, &fg, cx, cy, focus_r);
            }
        });
        let time = gtk::Label::builder()
            .css_classes(["ring-time"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let caption = gtk::Label::builder()
            .css_classes(["ring-caption"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let center = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        a11y::hide_from_screen_reader(&time);
        a11y::hide_from_screen_reader(&caption);
        a11y::hide_from_screen_reader(&center);
        center.append(&time);
        center.append(&caption);
        let widget = gtk::Overlay::builder()
            .child(&area)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        widget.add_overlay(&center);
        let ring = Self {
            widget,
            area,
            center,
            min_size,
            state,
            last_a11y: Rc::default(),
            time,
            caption,
        };
        {
            let r = ring.clone();
            on_font_change(&ring.area, move || r.update_size());
        }
        ring
    }

    pub fn update_size(&self) {
        let size = ring_diameter(&self.center, self.min_size);
        if self.area.content_width() != size || self.area.content_height() != size {
            self.area.set_content_width(size);
            self.area.set_content_height(size);
        }
    }

    pub fn set(&self, fraction: f64, color: RingColor, time: &str, caption: &str, mode: RingMode) {
        let changed = {
            let s = self.state.borrow();
            (s.0 - fraction).abs() > 1e-4 || s.1 != color
        };
        if changed {
            *self.state.borrow_mut() = (fraction, color);
            self.area.queue_draw();
        }
        self.time.set_label(time);
        self.caption.set_label(caption);
        self.update_size();

        let next = format_ring_a11y(mode, fraction, time);
        if update_a11y_cache(&mut self.last_a11y.borrow_mut(), &next) {
            a11y::set_progress_value(
                &self.area,
                &next.label,
                f64::from(next.percent),
                &next.value_text,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_rounding_and_clamping() {
        assert_eq!(round_percent(-0.5), 0);
        assert_eq!(round_percent(0.0), 0);
        assert_eq!(round_percent(0.004), 0);
        assert_eq!(round_percent(0.005), 1);
        assert_eq!(round_percent(0.654), 65);
        assert_eq!(round_percent(0.655), 66);
        assert_eq!(round_percent(1.0), 100);
        assert_eq!(round_percent(1.5), 100);
        assert_eq!(round_percent(f64::NAN), 0);
        assert_eq!(round_percent(f64::INFINITY), 0);
    }

    #[test]
    fn formats_all_ring_modes() {
        let focus = format_ring_a11y(RingMode::Focus, 0.65, "18:00");
        assert_eq!(focus.label, "Focus session progress");
        assert_eq!(focus.percent, 65);
        assert_eq!(focus.value_text, "65 percent, 18:00 remaining");

        let brk = format_ring_a11y(RingMode::Break, 0.4, "02:00");
        assert_eq!(brk.label, "Break progress");
        assert_eq!(brk.percent, 40);
        assert_eq!(brk.value_text, "40 percent, 02:00 remaining");

        let frozen = format_ring_a11y(RingMode::Frozen, 1.0, "05:00");
        assert_eq!(frozen.label, "Computer frozen");
        assert_eq!(frozen.percent, 100);
        assert_eq!(frozen.value_text, "Locked, 05:00 remaining");

        let idle = format_ring_a11y(RingMode::Idle, 0.0, "1h 20m");
        assert_eq!(idle.label, "Focus time today");
        assert_eq!(idle.percent, 0);
        assert_eq!(idle.value_text, "1h 20m focused today");
    }

    #[test]
    fn deduplicates_unchanged_a11y_updates() {
        let mut cache = None;
        let first = format_ring_a11y(RingMode::Focus, 0.651, "18:00");
        let same_rounded = format_ring_a11y(RingMode::Focus, 0.654, "18:00");
        let next_percent = format_ring_a11y(RingMode::Focus, 0.66, "18:00");
        let next_time = format_ring_a11y(RingMode::Focus, 0.66, "17:59");

        assert!(update_a11y_cache(&mut cache, &first));
        assert!(!update_a11y_cache(&mut cache, &same_rounded));
        assert!(update_a11y_cache(&mut cache, &next_percent));
        assert!(update_a11y_cache(&mut cache, &next_time));
    }
}

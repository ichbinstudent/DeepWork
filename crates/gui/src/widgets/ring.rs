//! Circular progress ring with a label in the middle.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;

use crate::a11y;
use crate::theme::{FOCUS_RING_WIDTH, RING_TRACK_ALPHA};
use crate::util::color_rgba;

use super::{
    connect_theme_redraw, on_font_change, rounded_rect, set_source_alpha, set_source_opaque,
};

const STROKE_WIDTH: f64 = 12.0;
const INNER_PADDING: f64 = 14.0;
const FOCUS_GAP: f64 = 3.0;
const FOCUS_MARGIN: f64 = FOCUS_RING_WIDTH + FOCUS_GAP;
const LINEAR_BAR_HEIGHT: i32 = 12;
const LINEAR_AREA_HEIGHT: i32 = LINEAR_BAR_HEIGHT + (2.0 * FOCUS_MARGIN) as i32;
const LINEAR_SPACING: i32 = 10;

/// Maximum circular ring diameter allowed in compact mode before switching to
/// the linear progress bar fallback. Fits standard 100% scale rings (`min_size`
/// 176px) while switching all four modes to linear at 200% text scaling inside
/// `.compact .hero` at 320px window width.
pub const COMPACT_MAX_DIAMETER: i32 = 216;

/// Hysteresis band (px) below `max_diameter` required before switching back from
/// linear to circular layout, preventing rapid toggling on minor text-width changes.
pub const LAYOUT_HYSTERESIS: i32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingLayout {
    Circular,
    Linear,
}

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

/// Compute the circular ring diameter required to enclose a label box of natural
/// pixel extents `(nat_w, nat_h)` with stroke, inner padding, and focus ring
/// margin, clamped to `min_size`.
pub fn ring_diameter_from_extents(nat_w: i32, nat_h: i32, min_size: i32) -> i32 {
    let diagonal = (nat_w.max(0) as f64).hypot(nat_h.max(0) as f64);
    let needed = (diagonal + 2.0 * (STROKE_WIDTH + INNER_PADDING + FOCUS_MARGIN)).ceil() as i32;
    needed.max(min_size)
}

/// Choose between circular and compact linear layout given the required circular
/// `diameter`, an optional `max_diameter` width budget, and the `current` layout.
pub fn select_ring_layout(
    diameter: i32,
    max_diameter: Option<i32>,
    current: RingLayout,
) -> RingLayout {
    let Some(budget) = max_diameter else {
        return RingLayout::Circular;
    };
    match current {
        RingLayout::Circular => {
            if diameter > budget {
                RingLayout::Linear
            } else {
                RingLayout::Circular
            }
        }
        RingLayout::Linear => {
            if diameter <= budget.saturating_sub(LAYOUT_HYSTERESIS) {
                RingLayout::Circular
            } else {
                RingLayout::Linear
            }
        }
    }
}

#[derive(Clone)]
pub struct Ring {
    pub widget: gtk::Box,
    overlay: gtk::Overlay,
    area: gtk::DrawingArea,
    center: gtk::Box,
    min_size: i32,
    state: Rc<RefCell<(f64, RingColor)>>,
    layout: Rc<Cell<RingLayout>>,
    max_diameter: Rc<Cell<Option<i32>>>,
    last_a11y: Rc<RefCell<Option<RingA11y>>>,
    pub time: gtk::Label,
    pub caption: gtk::Label,
}

fn ring_diameter(center: &gtk::Box, min_size: i32) -> i32 {
    let (_, nat_w, _, _) = center.measure(gtk::Orientation::Horizontal, -1);
    let (_, nat_h, _, _) = center.measure(gtk::Orientation::Vertical, -1);
    ring_diameter_from_extents(nat_w, nat_h, min_size)
}

impl Ring {
    pub fn new(min_size: i32) -> Self {
        let area = a11y::drawing_area(gtk::AccessibleRole::ProgressBar);
        area.set_content_width(min_size);
        area.set_content_height(min_size);
        connect_theme_redraw(&area);
        a11y::set_progress_range(&area, 0.0, 100.0);
        let state = Rc::new(RefCell::new((0.0, RingColor::Accent)));
        let layout = Rc::new(Cell::new(RingLayout::Circular));
        area.set_draw_func(with!(
            [st = state, draw_layout = layout],
            move |area, cr, w, h| {
                let (frac, color): (f64, gdk::RGBA) = {
                    let s = st.borrow();
                    (s.0, s.1.resolve())
                };
                let fg = area.color();
                match draw_layout.get() {
                    RingLayout::Circular => {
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
                    }
                    RingLayout::Linear => {
                        let bar_w = (w as f64 - 2.0 * FOCUS_MARGIN).max(0.0);
                        if bar_w <= 0.0 {
                            return;
                        }
                        let bar_h = ((h as f64) - 2.0 * FOCUS_MARGIN).clamp(2.0, STROKE_WIDTH);
                        let bar_x = FOCUS_MARGIN;
                        let bar_y = (h as f64 - bar_h) / 2.0;
                        let radius = bar_h / 2.0;
                        set_source_alpha(cr, &fg, RING_TRACK_ALPHA);
                        rounded_rect(cr, bar_x, bar_y, bar_w, bar_h, radius);
                        let _ = cr.fill();
                        if frac > 0.0 {
                            set_source_opaque(cr, &color);
                            let fill_w = (bar_w * frac.clamp(0.0, 1.0)).max(bar_h.min(bar_w));
                            rounded_rect(cr, bar_x, bar_y, fill_w, bar_h, radius);
                            let _ = cr.fill();
                        }
                        if area.has_visible_focus() {
                            let inset = FOCUS_RING_WIDTH / 2.0;
                            let focus_w = (w as f64 - FOCUS_RING_WIDTH).max(0.0);
                            let focus_h = (h as f64 - FOCUS_RING_WIDTH).max(0.0);
                            let focus_r =
                                (radius + FOCUS_GAP + FOCUS_RING_WIDTH / 2.0).min(focus_h / 2.0);
                            a11y::draw_focus_rect(cr, &fg, inset, inset, focus_w, focus_h, focus_r);
                        }
                    }
                }
            }
        ));
        let time = gtk::Label::builder()
            .css_classes(["ring-time"])
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let caption = gtk::Label::builder()
            .css_classes(["ring-caption"])
            .wrap_mode(gtk::pango::WrapMode::WordChar)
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
        let overlay = gtk::Overlay::builder()
            .child(&area)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        overlay.add_overlay(&center);
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        widget.append(&overlay);
        let ring = Self {
            widget,
            overlay,
            area,
            center,
            min_size,
            state,
            layout,
            max_diameter: Rc::new(Cell::new(None)),
            last_a11y: Rc::default(),
            time,
            caption,
        };
        on_font_change(&ring.area, with!([ring], move || ring.update_size()));
        ring
    }

    /// Set the maximum circular diameter budget before falling back to the
    /// compact linear progress bar layout. Passing `None` always uses circular mode.
    pub fn set_max_diameter(&self, max_diameter: Option<i32>) {
        if self.max_diameter.replace(max_diameter) != max_diameter {
            self.update_size();
        }
    }

    /// Return the currently active layout (`Circular` or `Linear`).
    #[cfg(test)]
    pub fn layout(&self) -> RingLayout {
        self.layout.get()
    }

    fn apply_layout(&self, next: RingLayout) {
        if self.layout.get() == next {
            return;
        }
        self.layout.set(next);
        match next {
            RingLayout::Linear => {
                self.overlay.remove_overlay(&self.center);
                self.overlay.set_child(gtk::Widget::NONE);
                self.widget.remove(&self.overlay);
                self.widget.set_spacing(LINEAR_SPACING);
                self.widget.set_halign(gtk::Align::Fill);
                self.widget.set_hexpand(true);
                self.center.set_halign(gtk::Align::Fill);
                self.time.set_xalign(0.0);
                self.time.set_wrap(true);
                self.caption.set_xalign(0.0);
                self.caption.set_wrap(true);
                self.area.set_hexpand(true);
                self.area.set_halign(gtk::Align::Fill);
                self.area.set_content_width(0);
                self.area.set_content_height(LINEAR_AREA_HEIGHT);
                self.widget.append(&self.center);
                self.widget.append(&self.area);
                self.area.queue_draw();
            }
            RingLayout::Circular => {
                self.widget.remove(&self.center);
                self.widget.remove(&self.area);
                self.widget.set_spacing(0);
                self.widget.set_halign(gtk::Align::Center);
                self.widget.set_hexpand(false);
                self.center.set_halign(gtk::Align::Center);
                self.time.set_xalign(0.5);
                self.time.set_wrap(false);
                self.caption.set_xalign(0.5);
                self.caption.set_wrap(false);
                self.area.set_hexpand(false);
                self.area.set_halign(gtk::Align::Center);
                self.overlay.set_child(Some(&self.area));
                self.overlay.add_overlay(&self.center);
                self.widget.append(&self.overlay);
                self.area.queue_draw();
            }
        }
    }

    pub fn update_size(&self) {
        let size = ring_diameter(&self.center, self.min_size);
        let next = select_ring_layout(size, self.max_diameter.get(), self.layout.get());
        self.apply_layout(next);
        match next {
            RingLayout::Circular => {
                if self.area.content_width() != size || self.area.content_height() != size {
                    self.area.set_content_width(size);
                    self.area.set_content_height(size);
                }
            }
            RingLayout::Linear => {
                if self.area.content_width() != 0
                    || self.area.content_height() != LINEAR_AREA_HEIGHT
                {
                    self.area.set_content_width(0);
                    self.area.set_content_height(LINEAR_AREA_HEIGHT);
                }
            }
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

    #[test]
    fn diameter_calculation_respects_min_size_and_padding() {
        // Tiny extents clamp to min_size.
        assert_eq!(ring_diameter_from_extents(40, 20, 176), 176);
        assert_eq!(ring_diameter_from_extents(-10, -5, 176), 176);
        // 3-4-5 triangle: diagonal = 250, plus 2 * (12 + 14 + 5) = 62 -> 312.
        assert_eq!(ring_diameter_from_extents(200, 150, 176), 312);
    }

    #[test]
    fn layout_threshold_switches_with_hysteresis() {
        // Without a max_diameter budget, always stays Circular even for huge diameters.
        assert_eq!(
            select_ring_layout(400, None, RingLayout::Circular),
            RingLayout::Circular
        );
        assert_eq!(
            select_ring_layout(400, None, RingLayout::Linear),
            RingLayout::Circular
        );

        let budget = Some(COMPACT_MAX_DIAMETER);
        // At or below budget stays Circular.
        assert_eq!(
            select_ring_layout(176, budget, RingLayout::Circular),
            RingLayout::Circular
        );
        assert_eq!(
            select_ring_layout(COMPACT_MAX_DIAMETER, budget, RingLayout::Circular),
            RingLayout::Circular
        );
        // Exceeding budget switches from Circular to Linear.
        assert_eq!(
            select_ring_layout(COMPACT_MAX_DIAMETER + 1, budget, RingLayout::Circular),
            RingLayout::Linear
        );
        // Inside the hysteresis band, Linear stays Linear (avoids rapid toggling).
        assert_eq!(
            select_ring_layout(COMPACT_MAX_DIAMETER, budget, RingLayout::Linear),
            RingLayout::Linear
        );
        assert_eq!(
            select_ring_layout(
                COMPACT_MAX_DIAMETER - LAYOUT_HYSTERESIS + 1,
                budget,
                RingLayout::Linear
            ),
            RingLayout::Linear
        );
        // Dropping to or below (budget - hysteresis) returns to Circular.
        assert_eq!(
            select_ring_layout(
                COMPACT_MAX_DIAMETER - LAYOUT_HYSTERESIS,
                budget,
                RingLayout::Linear
            ),
            RingLayout::Circular
        );
    }

    #[test]
    fn ring_switches_layout_and_preserves_a11y_roles() {
        crate::util::tests::run_on_gtk_thread(|| {
            let ring = Ring::new(176);
            ring.set(
                0.65,
                RingColor::Accent,
                "18:00",
                "REMAINING",
                RingMode::Focus,
            );
            assert_eq!(ring.layout(), RingLayout::Circular);
            assert_eq!(
                ring.area.accessible_role(),
                gtk::AccessibleRole::ProgressBar
            );
            assert_eq!(
                ring.time.accessible_role(),
                gtk::AccessibleRole::Presentation
            );
            assert_eq!(
                ring.caption.accessible_role(),
                gtk::AccessibleRole::Presentation
            );
            assert_eq!(ring.time.wrap_mode(), gtk::pango::WrapMode::WordChar);
            assert_eq!(ring.caption.wrap_mode(), gtk::pango::WrapMode::WordChar);

            // Tight budget smaller than min_size forces Linear mode.
            ring.set_max_diameter(Some(120));
            assert_eq!(ring.layout(), RingLayout::Linear);
            assert!(ring.time.wraps());
            assert!(ring.caption.wraps());
            assert_eq!(ring.area.content_width(), 0);
            assert_eq!(ring.area.content_height(), LINEAR_AREA_HEIGHT);
            assert_eq!(
                ring.area.accessible_role(),
                gtk::AccessibleRole::ProgressBar
            );
            assert_eq!(
                ring.time.accessible_role(),
                gtk::AccessibleRole::Presentation
            );
            assert_eq!(
                ring.caption.accessible_role(),
                gtk::AccessibleRole::Presentation
            );

            // Clearing budget returns to Circular mode and keeps roles intact.
            ring.set_max_diameter(None);
            assert_eq!(ring.layout(), RingLayout::Circular);
            assert!(!ring.time.wraps());
            assert!(!ring.caption.wraps());
            assert!(ring.area.content_width() >= 176);
            assert_eq!(
                ring.area.accessible_role(),
                gtk::AccessibleRole::ProgressBar
            );
        });
    }
}

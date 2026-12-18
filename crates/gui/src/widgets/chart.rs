//! A small bar chart of focus hours per day.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::theme::{
    BAR_HIGHLIGHT_BORDER_ALPHA, BASELINE_ALPHA, CAIRO_LABEL_ALPHA, CAIRO_LABEL_HIGHLIGHT_ALPHA,
    GRIDLINE_ALPHA,
};
use crate::util::{plural, short_duration};

use super::{
    a11y, accent, connect_theme_redraw, measure_text, on_font_change, rounded_rect,
    set_source_alpha, set_source_opaque, text,
};

const LABEL_SCALE: f64 = 7.5 / 11.0;
const MIN_PLOT_HEIGHT: f64 = 188.0;

#[derive(Clone, Default)]
pub struct Bar {
    pub label: String,
    pub value: f64,
    pub highlight: bool,
}

#[derive(Clone)]
pub struct BarChart {
    pub area: gtk::DrawingArea,
    data: Rc<RefCell<Vec<Bar>>>,
}

/// Build a concise screen-reader summary of the chart's bars, including total
/// focus time, peak day, and a pointer to the adjacent collapsible data table.
pub fn summarize_bars(bars: &[Bar]) -> String {
    if bars.is_empty() {
        return "No focus data available. Expand the daily focus table below for daily values."
            .into();
    }
    let days = plural(bars.len(), "day", "days");
    let total_hours: f64 = bars
        .iter()
        .map(|b| {
            if b.value.is_finite() {
                b.value.max(0.0)
            } else {
                0.0
            }
        })
        .sum();
    let total_secs = total_hours * 3600.0;
    if total_secs < 60.0 {
        return format!(
            "0m total across {days}. Expand the daily focus table below for daily values."
        );
    }
    let peak = bars
        .iter()
        .max_by(|a, b| {
            let av = if a.value.is_finite() {
                a.value.max(0.0)
            } else {
                0.0
            };
            let bv = if b.value.is_finite() {
                b.value.max(0.0)
            } else {
                0.0
            };
            av.total_cmp(&bv)
        })
        .expect("bars is non-empty");
    let peak_secs = if peak.value.is_finite() {
        peak.value.max(0.0) * 3600.0
    } else {
        0.0
    };
    format!(
        "{} total across {days}. Peak: {} on {}. Expand the daily focus table below for daily values.",
        short_duration(total_secs),
        short_duration(peak_secs),
        peak.label,
    )
}

fn nice_max(v: f64) -> f64 {
    for step in [0.5, 1.0, 2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0] {
        if v <= step {
            return step;
        }
    }
    v.ceil()
}

fn format_y_label(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}h")
    } else {
        format!("{v:.1}h")
    }
}

#[derive(Clone, Copy)]
struct ChartMetrics {
    left: f64,
    top: f64,
    bottom: f64,
    y_label_h: f64,
    max_x_w: f64,
    content_height: i32,
}

impl ChartMetrics {
    fn measure(area: &gtk::DrawingArea, bars: &[Bar]) -> Self {
        let max = nice_max(bars.iter().map(|b| b.value).fold(0.0, f64::max).max(0.5));
        let mut max_y_w = 0.0_f64;
        let mut max_y_h = 0.0_f64;
        for i in 0..=4 {
            let label = format_y_label(max * i as f64 / 4.0);
            let (w, h) = measure_text(area, &label, LABEL_SCALE, false);
            max_y_w = max_y_w.max(w);
            max_y_h = max_y_h.max(h);
        }
        let mut max_x_w = 0.0_f64;
        let mut max_x_h = 0.0_f64;
        if bars.is_empty() {
            let (w, h) = measure_text(area, "Today", LABEL_SCALE, true);
            max_x_w = w;
            max_x_h = h;
        } else {
            for b in bars {
                let (w, h) = measure_text(area, &b.label, LABEL_SCALE, b.highlight);
                max_x_w = max_x_w.max(w);
                max_x_h = max_x_h.max(h);
            }
        }
        let left = (max_y_w + 10.0).ceil().max(36.0);
        let top = (max_y_h / 2.0 + 2.0).ceil().max(8.0);
        let bottom = (max_x_h + 10.0).ceil().max(24.0);
        let plot_h = MIN_PLOT_HEIGHT.max((max_y_h * 7.5).ceil());
        let content_height = (top + plot_h + bottom).ceil() as i32;
        Self {
            left,
            top,
            bottom,
            y_label_h: max_y_h,
            max_x_w,
            content_height,
        }
    }
}

impl BarChart {
    pub fn new() -> Self {
        let area = a11y::drawing_area(gtk::AccessibleRole::Img);
        area.set_content_height(220);
        area.set_hexpand(true);
        connect_theme_redraw(&area);
        a11y::set_description(&area, &summarize_bars(&[]));
        let data: Rc<RefCell<Vec<Bar>>> = Rc::default();
        let d = data.clone();
        area.set_draw_func(move |area, cr, w, h| {
            let bars = d.borrow();
            if bars.is_empty() {
                return;
            }
            let fg = area.color();
            let acc = accent();
            let (w, h) = (w as f64, h as f64);
            let m = ChartMetrics::measure(area, &bars);
            let (left, bottom, top) = (m.left, m.bottom, m.top);
            let plot_h = (h - bottom - top).max(1.0);
            let max = nice_max(bars.iter().map(|b| b.value).fold(0.0, f64::max).max(0.5));

            // grid lines + y labels
            for i in 0..=4 {
                let v = max * i as f64 / 4.0;
                let y = top + plot_h - plot_h * i as f64 / 4.0;
                if i == 0 {
                    set_source_alpha(cr, &fg, BASELINE_ALPHA);
                    cr.set_dash(&[], 0.0);
                    cr.set_line_width(1.5);
                } else {
                    set_source_alpha(cr, &fg, GRIDLINE_ALPHA);
                    cr.set_dash(&[3.0, 4.0], 0.0);
                    cr.set_line_width(1.0);
                }
                cr.move_to(left, y.round() + 0.5);
                cr.line_to(w, y.round() + 0.5);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
                set_source_alpha(cr, &fg, CAIRO_LABEL_ALPHA);
                let label = format_y_label(v);
                text(
                    area,
                    cr,
                    &label,
                    left - 8.0,
                    y - m.y_label_h / 2.0,
                    1.0,
                    LABEL_SCALE,
                    false,
                );
            }

            let slot = ((w - left) / bars.len() as f64).max(1.0);
            let bar_w = (slot * 0.56).min(36.0);
            let step = ((m.max_x_w + 4.0) / slot).ceil().max(1.0) as usize;
            let last_idx = bars.len() - 1;
            for (i, b) in bars.iter().enumerate() {
                let x = left + slot * i as f64 + (slot - bar_w) / 2.0;
                let bh = (b.value / max * plot_h).max(if b.value > 0.0 { 3.0 } else { 0.0 });
                if bh > 0.0 {
                    let y = top + plot_h - bh;
                    let radius = 6.0_f64.min(bar_w / 2.0);
                    set_source_opaque(cr, &acc);
                    rounded_rect(cr, x, y, bar_w, bh, radius);
                    let _ = cr.fill();
                    if b.highlight && bar_w > 2.0 && bh > 2.0 {
                        set_source_alpha(cr, &fg, BAR_HIGHLIGHT_BORDER_ALPHA);
                        cr.set_line_width(2.0);
                        rounded_rect(
                            cr,
                            x + 1.0,
                            y + 1.0,
                            bar_w - 2.0,
                            bh - 2.0,
                            (radius - 1.0).max(0.0),
                        );
                        let _ = cr.stroke();
                    }
                }
                if (last_idx - i).is_multiple_of(step) {
                    set_source_alpha(
                        cr,
                        &fg,
                        if b.highlight {
                            CAIRO_LABEL_HIGHLIGHT_ALPHA
                        } else {
                            CAIRO_LABEL_ALPHA
                        },
                    );
                    let (lw, _) = measure_text(area, &b.label, LABEL_SCALE, b.highlight);
                    let cx = (x + bar_w / 2.0).min(w - lw / 2.0).max(left + lw / 2.0);
                    text(
                        area,
                        cr,
                        &b.label,
                        cx,
                        top + plot_h + 6.0,
                        0.5,
                        LABEL_SCALE,
                        b.highlight,
                    );
                }
            }
        });
        let chart = Self { area, data };
        {
            let c = chart.clone();
            on_font_change(&chart.area, move || c.update_height());
        }
        chart
    }

    fn update_height(&self) {
        let bars = self.data.borrow();
        let m = ChartMetrics::measure(&self.area, &bars);
        if self.area.content_height() != m.content_height {
            self.area.set_content_height(m.content_height);
        }
        self.area.queue_draw();
    }

    pub fn set(&self, bars: Vec<Bar>) {
        let summary = summarize_bars(&bars);
        a11y::set_description(&self.area, &summary);
        *self.data.borrow_mut() = bars;
        self.update_height();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(label: &str, value: f64) -> Bar {
        Bar {
            label: label.into(),
            value,
            highlight: label == "Today",
        }
    }

    #[test]
    fn summarize_empty_bars() {
        let s = summarize_bars(&[]);
        assert!(s.contains("No focus data available"));
        assert!(s.contains("daily focus table"));
    }

    #[test]
    fn summarize_all_zero_bars() {
        let bars: Vec<Bar> = (0..14)
            .map(|i| bar(if i == 13 { "Today" } else { "Mon" }, 0.0))
            .collect();
        let s = summarize_bars(&bars);
        assert_eq!(
            s,
            "0m total across 14 days. Expand the daily focus table below for daily values."
        );
    }

    #[test]
    fn summarize_partial_bars() {
        let bars = vec![bar("Mon", 0.0), bar("Tue", 1.5), bar("Today", 0.5)];
        let s = summarize_bars(&bars);
        assert_eq!(
            s,
            "2h 00m total across 3 days. Peak: 1h 30m on Tue. Expand the daily focus table below for daily values."
        );
    }

    #[test]
    fn summarize_full_14_day_dataset() {
        let labels = [
            "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed", "Thu", "Fri",
            "Sat", "Today",
        ];
        let hours = [
            1.0, 2.0, 0.5, 3.25, 1.5, 0.0, 0.0, 2.0, 1.0, 2.5, 1.0, 0.75, 0.5, 1.0,
        ];
        let bars: Vec<Bar> = labels.iter().zip(hours).map(|(l, h)| bar(l, h)).collect();
        let s = summarize_bars(&bars);
        assert_eq!(
            s,
            "17h 00m total across 14 days. Peak: 3h 15m on Thu. Expand the daily focus table below for daily values."
        );
    }
}

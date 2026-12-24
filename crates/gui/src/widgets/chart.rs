//! A small bar chart of focus hours per day.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{cairo, gdk};

use crate::a11y;
use crate::theme::{
    BAR_HIGHLIGHT_BORDER_ALPHA, BASELINE_ALPHA, CAIRO_LABEL_ALPHA, CAIRO_LABEL_HIGHLIGHT_ALPHA,
    FOCUS_RING_WIDTH, GRIDLINE_ALPHA,
};
use crate::util::{plural, short_duration};

use super::{
    CalloutRect, CalloutState, accent, clamp_callout_rect, connect_escape_dismiss,
    connect_theme_redraw, draw_callout, measure_text, on_font_change, rounded_rect,
    set_source_alpha, set_source_opaque, text,
};

const LABEL_SCALE: f64 = 7.5 / 11.0;
const CALLOUT_SCALE: f64 = 8.0 / 11.0;
const CALLOUT_PAD_X: f64 = 8.0;
const CALLOUT_PAD_Y: f64 = 4.0;
const MIN_PLOT_HEIGHT: f64 = 188.0;

#[derive(Clone, Default)]
pub struct Bar {
    pub label: String,
    /// Full human-readable date for hover callouts (falls back to `label` if empty).
    pub date: String,
    pub value: f64,
    pub highlight: bool,
}

#[derive(Clone)]
struct ChartState {
    data: Rc<RefCell<Vec<Bar>>>,
    hovered: Rc<Cell<Option<usize>>>,
    callout: Rc<RefCell<CalloutState<usize>>>,
    metrics: Rc<Cell<ChartMetrics>>,
}

#[derive(Clone)]
pub struct BarChart {
    pub area: gtk::DrawingArea,
    state: ChartState,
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

/// Minute-aligned Y-axis scale with 4 equal intervals (5 ticks: `0..=4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct YAxisScale {
    /// Interval between consecutive Y-axis ticks, in minutes.
    pub step_minutes: u32,
}

impl YAxisScale {
    /// Choose a clean minute or integer-hour step so 4 intervals cover `peak_hours`.
    pub fn from_peak_hours(peak_hours: f64) -> Self {
        let peak_minutes = if peak_hours.is_finite() && peak_hours > 0.0 {
            peak_hours * 60.0
        } else {
            0.0
        };
        if peak_minutes == 0.0 {
            // Default empty scale: 0m, 15m, 30m, 45m, 1h.
            return Self { step_minutes: 15 };
        }
        // Candidate steps (in minutes) whose 4x ceiling produces clean minute/hour ticks.
        const STEPS_MIN: &[u32] = &[5, 10, 15, 30, 60, 120, 180, 240, 360];
        for &step in STEPS_MIN {
            if peak_minutes <= (step * 4) as f64 {
                return Self { step_minutes: step };
            }
        }
        let step_hours = (peak_minutes / 240.0).ceil().max(1.0) as u32;
        Self {
            step_minutes: step_hours * 60,
        }
    }

    pub fn max_hours(self) -> f64 {
        (self.step_minutes * 4) as f64 / 60.0
    }

    pub fn tick_minutes(self, index: u32) -> u32 {
        self.step_minutes * index
    }

    pub fn format_tick(self, index: u32) -> String {
        let mins = self.tick_minutes(index);
        if mins == 0 {
            return if self.step_minutes >= 60 {
                "0h".into()
            } else {
                "0m".into()
            };
        }
        if mins < 60 {
            format!("{mins}m")
        } else if mins.is_multiple_of(60) {
            format!("{}h", mins / 60)
        } else {
            format!("{}h {}m", mins / 60, mins % 60)
        }
    }
}

fn peak_hours(bars: &[Bar]) -> f64 {
    bars.iter()
        .map(|b| {
            if b.value.is_finite() {
                b.value.max(0.0)
            } else {
                0.0
            }
        })
        .fold(0.0, f64::max)
}

pub(crate) fn format_bar_callout(bar: &Bar) -> String {
    let date = if bar.date.is_empty() {
        bar.label.as_str()
    } else {
        bar.date.as_str()
    };
    let secs = if bar.value.is_finite() {
        bar.value.max(0.0) * 3600.0
    } else {
        0.0
    };
    format!("{date} · {}", short_duration(secs))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BarLayout {
    pub slot: f64,
    pub bar_w: f64,
}

impl BarLayout {
    pub(crate) fn compute(plot_width: f64, bar_count: usize) -> Option<Self> {
        if bar_count == 0 || !plot_width.is_finite() || plot_width <= 0.0 {
            return None;
        }
        let slot = plot_width / bar_count as f64;
        // Keep non-zero bars visible on dense ranges (e.g. 365/400 days at narrow
        // widths) while ensuring bars never exceed the plot area.
        let bar_w = (slot * 0.56).clamp(1.0_f64.min(plot_width), 36.0);
        Some(Self { slot, bar_w })
    }

    pub(crate) fn bar_x(self, left: f64, right: f64, index: usize) -> f64 {
        let raw_x = left + self.slot * index as f64 + (self.slot - self.bar_w) / 2.0;
        raw_x.clamp(left, (right - self.bar_w).max(left))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlotBounds {
    pub left: f64,
    pub top: f64,
    pub bottom: f64,
    pub width: f64,
    pub height: f64,
}

impl PlotBounds {
    pub(crate) fn plot_width(self) -> f64 {
        self.width - self.left
    }

    pub(crate) fn plot_bottom(self) -> f64 {
        self.height - self.bottom
    }

    pub(crate) fn plot_height(self) -> f64 {
        (self.height - self.bottom - self.top).max(1.0)
    }
}

pub(crate) fn hit_test_bar(bounds: PlotBounds, bar_count: usize, x: f64, y: f64) -> Option<usize> {
    if !bounds.height.is_finite()
        || !bounds.top.is_finite()
        || !bounds.bottom.is_finite()
        || bounds.height <= bounds.top + bounds.bottom
    {
        return None;
    }
    let layout = BarLayout::compute(bounds.plot_width(), bar_count)?;
    let plot_bottom = bounds.plot_bottom();
    if x < bounds.left || x > bounds.width || y < bounds.top || y > plot_bottom {
        return None;
    }
    let idx = ((x - bounds.left) / layout.slot).floor() as isize;
    if idx < 0 {
        None
    } else {
        Some((idx as usize).min(bar_count - 1))
    }
}

pub(crate) fn resolve_bar_hover(
    current: Option<usize>,
    callout: &CalloutState<usize>,
    hit: Option<usize>,
    x: f64,
    y: f64,
) -> Option<usize> {
    if current.is_some() && callout.contains_pointer(x, y) {
        current
    } else {
        hit
    }
}

#[derive(Clone, Copy, Default)]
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
        let scale = YAxisScale::from_peak_hours(peak_hours(bars));
        let mut max_y_w = 0.0_f64;
        let mut max_y_h = 0.0_f64;
        for i in 0..=4 {
            let label = scale.format_tick(i);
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

    fn bounds(self, width: f64, height: f64) -> PlotBounds {
        PlotBounds {
            left: self.left,
            top: self.top,
            bottom: self.bottom,
            width,
            height,
        }
    }
}

struct DrawCtx<'a> {
    area: &'a gtk::DrawingArea,
    cr: &'a cairo::Context,
    fg: &'a gdk::RGBA,
    bounds: PlotBounds,
}

fn draw_chart(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    width: f64,
    height: f64,
    state: &ChartState,
) {
    let fg = area.color();
    let bars = state.data.borrow();
    if bars.is_empty() {
        state.callout.borrow_mut().clear_visible();
        draw_focus_ring(area, cr, &fg, width, height);
        return;
    }

    let m = ChartMetrics::measure(area, &bars);
    state.metrics.set(m);
    let bounds = m.bounds(width, height);
    let scale = YAxisScale::from_peak_hours(peak_hours(&bars));
    let ctx = DrawCtx {
        area,
        cr,
        fg: &fg,
        bounds,
    };

    draw_grid_and_y_axis(&ctx, scale, m.y_label_h);

    let Some(layout) = BarLayout::compute(bounds.plot_width(), bars.len()) else {
        state.callout.borrow_mut().clear_visible();
        draw_focus_ring(area, cr, &fg, width, height);
        return;
    };

    let hovered_idx = state.hovered.get().filter(|&idx| idx < bars.len());
    if let Some(hi) = hovered_idx {
        draw_hovered_column(&ctx, layout, hi);
    }

    let hovered_trigger = draw_bars_and_x_labels(
        &ctx,
        &bars,
        layout,
        scale.max_hours(),
        m.max_x_w,
        hovered_idx,
    );

    draw_hover_callout(&ctx, &bars, hovered_idx, hovered_trigger, &state.callout);
    draw_focus_ring(area, cr, &fg, width, height);
}

fn draw_grid_and_y_axis(ctx: &DrawCtx<'_>, scale: YAxisScale, y_label_h: f64) {
    let b = ctx.bounds;
    let plot_h = b.plot_height();
    for i in 0..=4 {
        let y = b.top + plot_h - plot_h * i as f64 / 4.0;
        if i == 0 {
            set_source_alpha(ctx.cr, ctx.fg, BASELINE_ALPHA);
            ctx.cr.set_dash(&[], 0.0);
            ctx.cr.set_line_width(1.5);
        } else {
            set_source_alpha(ctx.cr, ctx.fg, GRIDLINE_ALPHA);
            ctx.cr.set_dash(&[3.0, 4.0], 0.0);
            ctx.cr.set_line_width(1.0);
        }
        ctx.cr.move_to(b.left, y.round() + 0.5);
        ctx.cr.line_to(b.width, y.round() + 0.5);
        let _ = ctx.cr.stroke();
        ctx.cr.set_dash(&[], 0.0);
        set_source_alpha(ctx.cr, ctx.fg, CAIRO_LABEL_ALPHA);
        let label = scale.format_tick(i);
        text(
            ctx.area,
            ctx.cr,
            &label,
            b.left - 8.0,
            y - y_label_h / 2.0,
            1.0,
            LABEL_SCALE,
            false,
        );
    }
}

fn draw_hovered_column(ctx: &DrawCtx<'_>, layout: BarLayout, hovered_idx: usize) {
    let b = ctx.bounds;
    let col_w = (layout.slot - 2.0).max(1.0).min(b.plot_width());
    let col_x = (b.left + layout.slot * hovered_idx as f64 + 1.0)
        .clamp(b.left, (b.width - col_w).max(b.left));
    set_source_alpha(ctx.cr, ctx.fg, 0.08);
    rounded_rect(
        ctx.cr,
        col_x,
        b.top,
        col_w,
        b.plot_height(),
        6.0_f64.min(col_w / 2.0),
    );
    let _ = ctx.cr.fill();
}

fn draw_bars_and_x_labels(
    ctx: &DrawCtx<'_>,
    bars: &[Bar],
    layout: BarLayout,
    max_hours: f64,
    max_x_w: f64,
    hovered_idx: Option<usize>,
) -> Option<(f64, CalloutRect)> {
    let b = ctx.bounds;
    let plot_h = b.plot_height();
    let acc = accent();
    let step = ((max_x_w + 4.0) / layout.slot).ceil().max(1.0) as usize;
    let last_idx = bars.len() - 1;
    let mut hovered_trigger: Option<(f64, CalloutRect)> = None;

    for (i, bar) in bars.iter().enumerate() {
        let x = layout.bar_x(b.left, b.width, i);
        let bh = (bar.value / max_hours * plot_h).max(if bar.value > 0.0 { 3.0 } else { 0.0 });
        let is_hovered = hovered_idx == Some(i);
        if is_hovered {
            let bar_top_y = b.top + plot_h - bh;
            hovered_trigger = Some((
                x + layout.bar_w / 2.0,
                CalloutRect::new(x, bar_top_y, layout.bar_w, bh.max(1.0)),
            ));
        }
        if bh > 0.0 {
            let y = b.top + plot_h - bh;
            let radius = 6.0_f64.min(layout.bar_w / 2.0);
            set_source_opaque(ctx.cr, &acc);
            rounded_rect(ctx.cr, x, y, layout.bar_w, bh, radius);
            let _ = ctx.cr.fill();
            if (bar.highlight || is_hovered) && layout.bar_w > 2.0 && bh > 2.0 {
                set_source_alpha(ctx.cr, ctx.fg, BAR_HIGHLIGHT_BORDER_ALPHA);
                ctx.cr.set_line_width(2.0);
                rounded_rect(
                    ctx.cr,
                    x + 1.0,
                    y + 1.0,
                    layout.bar_w - 2.0,
                    bh - 2.0,
                    (radius - 1.0).max(0.0),
                );
                let _ = ctx.cr.stroke();
            }
        }
        if (last_idx - i).is_multiple_of(step) {
            let emphasized = bar.highlight || is_hovered;
            set_source_alpha(
                ctx.cr,
                ctx.fg,
                if emphasized {
                    CAIRO_LABEL_HIGHLIGHT_ALPHA
                } else {
                    CAIRO_LABEL_ALPHA
                },
            );
            let (lw, _) = measure_text(ctx.area, &bar.label, LABEL_SCALE, emphasized);
            let cx = (x + layout.bar_w / 2.0)
                .min(b.width - lw / 2.0)
                .max(b.left + lw / 2.0);
            text(
                ctx.area,
                ctx.cr,
                &bar.label,
                cx,
                b.top + plot_h + 6.0,
                0.5,
                LABEL_SCALE,
                emphasized,
            );
        }
    }

    hovered_trigger
}

fn draw_hover_callout(
    ctx: &DrawCtx<'_>,
    bars: &[Bar],
    hovered_idx: Option<usize>,
    hovered_trigger: Option<(f64, CalloutRect)>,
    callout: &RefCell<CalloutState<usize>>,
) {
    let b = ctx.bounds;
    if let (Some(hi), Some((anchor_x, trigger))) = (hovered_idx, hovered_trigger)
        && callout.borrow().should_show(hi)
    {
        let callout_text = format_bar_callout(&bars[hi]);
        let (tw, th) = measure_text(ctx.area, &callout_text, CALLOUT_SCALE, true);
        let box_w = tw + 2.0 * CALLOUT_PAD_X;
        let box_h = th + 2.0 * CALLOUT_PAD_Y;
        let preferred_y = trigger.y - box_h - 6.0;
        let fallback_y = b.top + 4.0;
        let (cx, cy) = clamp_callout_rect(
            anchor_x,
            preferred_y,
            fallback_y,
            box_w,
            box_h,
            b.left,
            (b.width - 2.0).max(b.left),
            2.0,
            (b.top + b.plot_height() - 2.0).max(2.0),
        );
        callout
            .borrow_mut()
            .set_visible(hi, CalloutRect::new(cx, cy, box_w, box_h), trigger);
        draw_callout(
            ctx.area,
            ctx.cr,
            ctx.fg,
            &callout_text,
            cx,
            cy,
            box_w,
            box_h,
            CALLOUT_PAD_X,
            CALLOUT_PAD_Y,
            CALLOUT_SCALE,
        );
    } else {
        callout.borrow_mut().clear_visible();
    }
}

fn draw_focus_ring(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    fg: &gdk::RGBA,
    width: f64,
    height: f64,
) {
    if area.has_visible_focus() && width > FOCUS_RING_WIDTH && height > FOCUS_RING_WIDTH {
        let inset = FOCUS_RING_WIDTH / 2.0;
        a11y::draw_focus_rect(
            cr,
            fg,
            inset,
            inset,
            width - FOCUS_RING_WIDTH,
            height - FOCUS_RING_WIDTH,
            8.0,
        );
    }
}

impl BarChart {
    pub fn new() -> Self {
        let area = a11y::drawing_area(gtk::AccessibleRole::Img);
        area.set_content_height(220);
        area.set_hexpand(true);
        connect_theme_redraw(&area);
        a11y::set_description(&area, &summarize_bars(&[]));
        let state = ChartState {
            data: Rc::default(),
            hovered: Rc::new(Cell::new(None)),
            callout: Rc::default(),
            metrics: Rc::new(Cell::new(ChartMetrics::default())),
        };
        {
            let draw_state = state.clone();
            area.set_draw_func(move |area, cr, w, h| {
                draw_chart(area, cr, w as f64, h as f64, &draw_state);
            });
        }
        let chart = Self { area, state };
        chart.setup_motion();
        connect_escape_dismiss(&chart.area, chart.state.callout.clone());
        {
            let c = chart.clone();
            on_font_change(&chart.area, move || c.update_height());
        }
        chart
    }

    fn setup_motion(&self) {
        let motion = gtk::EventControllerMotion::new();
        {
            let state = self.state.clone();
            let area = self.area.clone();
            motion.connect_motion(move |_, x, y| {
                let current = state.hovered.get();
                let next = {
                    let callout_state = state.callout.borrow();
                    if current.is_some() && callout_state.contains_pointer(x, y) {
                        current
                    } else {
                        let count = state.data.borrow().len();
                        let bounds = state
                            .metrics
                            .get()
                            .bounds(area.width() as f64, area.height() as f64);
                        let hit = hit_test_bar(bounds, count, x, y);
                        resolve_bar_hover(current, &callout_state, hit, x, y)
                    }
                };
                if current != next {
                    state.hovered.set(next);
                    state.callout.borrow_mut().on_target_changed(next);
                    area.queue_draw();
                }
            });
        }
        {
            let hovered = self.state.hovered.clone();
            let callout = self.state.callout.clone();
            let area = self.area.clone();
            motion.connect_leave(move |_| {
                let had_hover = hovered.take().is_some();
                let had_callout = callout.borrow().is_visible();
                callout.borrow_mut().clear();
                if had_hover || had_callout {
                    area.queue_draw();
                }
            });
        }
        self.area.add_controller(motion);
    }

    fn update_height(&self) {
        let bars = self.state.data.borrow();
        let m = ChartMetrics::measure(&self.area, &bars);
        self.state.metrics.set(m);
        if self.area.content_height() != m.content_height {
            self.area.set_content_height(m.content_height);
        }
        self.area.queue_draw();
    }

    pub fn set(&self, bars: Vec<Bar>) {
        let summary = summarize_bars(&bars);
        a11y::set_description(&self.area, &summary);
        if let Some(i) = self.state.hovered.get()
            && i >= bars.len()
        {
            self.state.hovered.set(None);
        }
        self.state.callout.borrow_mut().clear();
        *self.state.data.borrow_mut() = bars;
        self.update_height();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(label: &str, value: f64) -> Bar {
        Bar {
            label: label.into(),
            date: label.into(),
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

    #[test]
    fn y_axis_scale_produces_even_minute_ticks_for_sub_hour_peaks() {
        let ticks = |peak: f64| -> Vec<String> {
            let s = YAxisScale::from_peak_hours(peak);
            (0..=4).map(|i| s.format_tick(i)).collect()
        };

        // Zero / empty peak defaults to 0m..1h in 15m steps.
        assert_eq!(ticks(0.0), vec!["0m", "15m", "30m", "45m", "1h"]);
        // 15-minute peak -> 5m intervals up to 20m.
        assert_eq!(ticks(0.25), vec!["0m", "5m", "10m", "15m", "20m"]);
        // 30-minute peak -> 10m intervals up to 40m.
        assert_eq!(ticks(0.5), vec!["0m", "10m", "20m", "30m", "40m"]);
        // 50-minute peak -> 15m intervals up to 1h.
        assert_eq!(ticks(50.0 / 60.0), vec!["0m", "15m", "30m", "45m", "1h"]);
    }

    #[test]
    fn y_axis_scale_produces_even_hour_ticks_for_multi_hour_peaks() {
        let ticks = |peak: f64| -> Vec<String> {
            let s = YAxisScale::from_peak_hours(peak);
            (0..=4).map(|i| s.format_tick(i)).collect()
        };

        assert_eq!(ticks(1.5), vec!["0m", "30m", "1h", "1h 30m", "2h"]);
        assert_eq!(ticks(3.25), vec!["0h", "1h", "2h", "3h", "4h"]);
        assert_eq!(ticks(5.5), vec!["0h", "2h", "4h", "6h", "8h"]);
        assert_eq!(ticks(10.0), vec!["0h", "3h", "6h", "9h", "12h"]);
        assert_eq!(ticks(20.0), vec!["0h", "6h", "12h", "18h", "24h"]);
    }

    #[test]
    fn hit_test_and_callout_formatting() {
        let bounds = PlotBounds {
            left: 40.0,
            top: 10.0,
            bottom: 24.0,
            width: 320.0,
            height: 220.0,
        };
        assert_eq!(hit_test_bar(bounds, 14, 20.0, 100.0), None);
        assert_eq!(hit_test_bar(bounds, 14, 45.0, 100.0), Some(0));
        assert_eq!(hit_test_bar(bounds, 14, 319.0, 100.0), Some(13));
        assert_eq!(hit_test_bar(bounds, 14, 100.0, 210.0), None);

        let b = Bar {
            label: "Dec 16".into(),
            date: "Wed, Dec 16".into(),
            value: 1.5,
            highlight: false,
        };
        assert_eq!(format_bar_callout(&b), "Wed, Dec 16 · 1h 30m");
    }

    #[test]
    fn hit_test_rejects_degenerate_plot_bounds() {
        // Zero and negative plot heights (height <= top + bottom).
        for height in [34.0, 20.0, 0.0, f64::NAN, f64::INFINITY] {
            let bounds = PlotBounds {
                left: 40.0,
                top: 10.0,
                bottom: 24.0,
                width: 320.0,
                height,
            };
            assert_eq!(hit_test_bar(bounds, 14, 100.0, 10.0), None);
        }

        // Zero and negative plot widths (width <= left).
        for width in [40.0, 20.0, 0.0, f64::NAN, f64::INFINITY] {
            let bounds = PlotBounds {
                left: 40.0,
                top: 10.0,
                bottom: 24.0,
                width,
                height: 220.0,
            };
            assert_eq!(hit_test_bar(bounds, 14, 40.0, 100.0), None);
        }

        // Empty bar slice.
        let valid = PlotBounds {
            left: 40.0,
            top: 10.0,
            bottom: 24.0,
            width: 320.0,
            height: 220.0,
        };
        assert_eq!(hit_test_bar(valid, 0, 100.0, 100.0), None);
    }

    #[test]
    fn callout_clamps_inside_narrow_bounds() {
        // Near left edge
        let (x, y) = clamp_callout_rect(42.0, -10.0, 12.0, 140.0, 24.0, 40.0, 200.0, 2.0, 180.0);
        assert_eq!(x, 40.0);
        assert_eq!(y, 12.0);
        // Near right edge
        let (x, y) = clamp_callout_rect(198.0, 50.0, 12.0, 140.0, 24.0, 40.0, 200.0, 2.0, 180.0);
        assert_eq!(x, 60.0);
        assert_eq!(y, 50.0);
    }

    #[test]
    fn bar_hover_retains_active_bar_across_bridge_and_callout() {
        let mut callout = CalloutState::default();
        let trigger = CalloutRect::new(100.0, 60.0, 16.0, 80.0);
        let pill = CalloutRect::new(50.0, 30.0, 120.0, 24.0);
        callout.set_visible(3, pill, trigger);

        // Moving across the 6px gap above the bar retains bar 3 even if hit_test_bar returns None/another bar.
        assert_eq!(
            resolve_bar_hover(Some(3), &callout, None, 108.0, 57.0),
            Some(3)
        );
        // Moving onto the callout pill over a neighboring column retains bar 3.
        assert_eq!(
            resolve_bar_hover(Some(3), &callout, Some(1), 65.0, 40.0),
            Some(3)
        );
        // Moving outside both callout and bridge switches to the hit-tested bar.
        assert_eq!(
            resolve_bar_hover(Some(3), &callout, Some(5), 200.0, 100.0),
            Some(5)
        );

        // After Escape dismissal, pointer is no longer retained by the hidden callout.
        assert!(callout.dismiss());
        assert_eq!(
            resolve_bar_hover(Some(3), &callout, Some(1), 65.0, 40.0),
            Some(1)
        );
    }

    #[test]
    fn dense_365_and_400_day_bars_stay_in_bounds_and_hit_test_final_bar() {
        let left = 40.0;
        let plot_width = 300.0;
        let width = left + plot_width;

        for bar_count in [365usize, 400usize] {
            let layout = BarLayout::compute(plot_width, bar_count).unwrap();
            assert!(
                layout.slot < 1.0,
                "slot must scale proportionally below 1px for {bar_count} bars in {plot_width}px"
            );
            assert!(
                layout.bar_w >= 1.0,
                "non-zero bars must retain at least 1px visible width"
            );
            for i in 0..bar_count {
                let x = layout.bar_x(left, width, i);
                assert!(
                    x >= left && x + layout.bar_w <= width + 1e-9,
                    "bar {i}/{bar_count} ({x}..{}) must stay inside [{left}, {width}]",
                    x + layout.bar_w
                );
            }
            let bounds = PlotBounds {
                left,
                top: 10.0,
                bottom: 24.0,
                width,
                height: 220.0,
            };
            assert_eq!(hit_test_bar(bounds, bar_count, left, 100.0), Some(0));
            assert_eq!(
                hit_test_bar(bounds, bar_count, width - 0.5, 100.0),
                Some(bar_count - 1)
            );
            assert_eq!(
                hit_test_bar(bounds, bar_count, width, 100.0),
                Some(bar_count - 1)
            );
        }
    }
}

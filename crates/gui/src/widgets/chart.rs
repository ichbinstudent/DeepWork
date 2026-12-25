//! A small bar chart of focus hours per day.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;

use crate::a11y;
use crate::theme::{
    BAR_HIGHLIGHT_BORDER_ALPHA, BASELINE_ALPHA, CAIRO_LABEL_ALPHA, CAIRO_LABEL_HIGHLIGHT_ALPHA,
    FOCUS_RING_WIDTH, GRIDLINE_ALPHA,
};
use crate::util::{focus_total, plural};

use super::{
    CalloutState, Canvas, Rect, accent, connect_escape_dismiss, connect_theme_redraw,
    on_font_change, set_draw, text_size,
};

const LABEL_SCALE: f64 = 7.5 / 11.0;
const DASHES: [f64; 2] = [3.0, 4.0];
const RADIUS: f64 = 6.0;

pub struct Bar {
    pub label: String,
    /// The full date for the callout.
    pub date: String,
    pub hours: f64,
    pub highlight: bool,
}

/// The total and the best day for screen readers, which find each day in the
/// table below the chart.
fn summarize(bars: &[Bar]) -> String {
    let table = "Expand the daily focus table below for daily values.";
    let total = 3600.0 * bars.iter().map(|b| b.hours).sum::<f64>();
    let Some(peak) = bars.iter().max_by(|a, b| a.hours.total_cmp(&b.hours)) else {
        return format!("No focus data available. {table}");
    };
    let mut text = format!(
        "{} total across {}.",
        focus_total(total),
        plural(bars.len(), "day", "days")
    );
    if total >= 60.0 {
        text += &format!(
            " Peak: {} on {}.",
            focus_total(peak.hours * 3600.0),
            peak.label
        );
    }
    format!("{text} {table}")
}

/// The minutes between two ticks of the axis, which has four such steps.
fn tick_step(bars: &[Bar]) -> u32 {
    let peak = 60.0 * bars.iter().map(|b| b.hours).fold(0.0, f64::max);
    if peak == 0.0 {
        return 15;
    }
    let steps = [5, 10, 15, 30, 60, 120, 180, 240, 360];
    let step = steps.into_iter().find(|step| peak <= f64::from(step * 4));
    step.unwrap_or_else(|| (peak / 240.0).ceil() as u32 * 60)
}

fn tick_label(step: u32, index: u32) -> String {
    if index == 0 && step >= 60 {
        return "0h".into();
    }
    focus_total(f64::from(step * index * 60))
}

/// The part of the chart with the bars, and how many there are.
#[derive(Clone, Copy)]
struct Plot {
    area: Rect,
    count: usize,
}

impl Plot {
    fn slot(self) -> f64 {
        self.area.w / self.count as f64
    }

    /// Bars stay visible also if there are more of them than pixels.
    fn bar_width(self) -> f64 {
        (self.slot() * 0.56).clamp(1.0, 36.0)
    }

    fn bar_x(self, index: usize) -> f64 {
        let x = self.area.x + self.slot() * index as f64 + (self.slot() - self.bar_width()) / 2.0;
        x.min(self.area.right() - self.bar_width()).max(self.area.x)
    }

    fn bar_at(self, x: f64, y: f64) -> Option<usize> {
        let Self { area, count } = self;
        let is_empty = count == 0 || area.w == 0.0 || area.h == 0.0;
        let index = ((x - area.x) / self.slot()) as usize;
        (!is_empty && area.contains(x, y)).then(|| index.min(count - 1))
    }
}

/// The room around the bars for the labels.
#[derive(Clone, Copy, Default)]
struct Margins {
    left: f64,
    top: f64,
    bottom: f64,
}

pub struct BarChart {
    pub area: gtk::DrawingArea,
    bars: RefCell<Vec<Bar>>,
    margins: Cell<Margins>,
    hovered: Cell<Option<usize>>,
    callout: RefCell<CalloutState<usize>>,
}

impl BarChart {
    pub fn new() -> Rc<Self> {
        let area = a11y::drawing_area(gtk::AccessibleRole::Img);
        area.set_hexpand(true);
        let chart = Rc::new(Self {
            area,
            bars: RefCell::default(),
            margins: Cell::default(),
            hovered: Cell::default(),
            callout: RefCell::default(),
        });
        chart.set(vec![]);
        set_draw(
            &chart.area,
            weak!([chart], |canvas: &Canvas| chart.draw(canvas)),
        );
        connect_theme_redraw(&chart.area);
        on_font_change(&chart.area, weak!([chart], || chart.measure()));
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(weak!([chart], |_, x, y| chart.point_at(x, y)));
        motion.connect_leave(weak!([chart], |_| chart.hover(None)));
        chart.area.add_controller(motion);
        let weak = Rc::downgrade(&chart);
        connect_escape_dismiss(&chart.area, move || {
            weak.upgrade()
                .is_some_and(|chart| chart.callout.borrow_mut().dismiss())
        });
        chart
    }

    pub fn set(&self, bars: Vec<Bar>) {
        a11y::set_description(&self.area, &summarize(&bars));
        self.hover(self.hovered.get().filter(|i| *i < bars.len()));
        self.bars.replace(bars);
        self.measure();
    }

    fn measure(&self) {
        let bars = self.bars.borrow();
        let step = tick_step(&bars);
        let ticks = (0..=4).map(|i| (tick_label(step, i), (LABEL_SCALE, false)));
        let (tick_w, tick_h) = text_size(&self.area, ticks);
        let (_, label_h) = self.label_size(&bars);
        let margins = Margins {
            left: (tick_w + 10.0).ceil().max(36.0),
            top: (tick_h / 2.0 + 2.0).ceil().max(8.0),
            bottom: (label_h + 10.0).ceil().max(24.0),
        };
        self.margins.set(margins);
        let height = margins.top + (tick_h * 7.5).ceil().max(188.0) + margins.bottom;
        self.area.set_content_height(height as i32);
        self.area.queue_draw();
    }

    fn label_size(&self, bars: &[Bar]) -> (f64, f64) {
        let labels = bars
            .iter()
            .map(|b| (b.label.as_str(), (LABEL_SCALE, b.highlight)));
        text_size(&self.area, labels.chain([("Today", (LABEL_SCALE, true))]))
    }

    fn plot(&self, w: f64, h: f64) -> Plot {
        let Margins { left, top, bottom } = self.margins.get();
        let area = Rect::new(left, top, w - left, h - bottom - top);
        Plot {
            area,
            count: self.bars.borrow().len(),
        }
    }

    fn point_at(&self, x: f64, y: f64) {
        if self.hovered.get().is_some() && self.callout.borrow().contains(x, y) {
            return;
        }
        let hit = self
            .plot(self.area.width().into(), self.area.height().into())
            .bar_at(x, y);
        if hit != self.hovered.get() {
            self.hover(hit);
        }
    }

    fn hover(&self, bar: Option<usize>) {
        self.hovered.set(bar);
        self.callout.borrow_mut().change_to(bar);
        self.area.queue_draw();
    }

    fn draw(&self, canvas: &Canvas) {
        let bars = self.bars.borrow();
        if !bars.is_empty() {
            self.draw_bars(canvas, &bars);
        }
        if self.area.has_visible_focus() {
            let all = Rect::new(0.0, 0.0, canvas.w, canvas.h);
            canvas.focus_ring(all.inset(FOCUS_RING_WIDTH / 2.0), 8.0);
        }
    }

    fn draw_bars(&self, canvas: &Canvas, bars: &[Bar]) {
        let plot = self.plot(canvas.w, canvas.h);
        let (area, slot, bar_w) = (plot.area, plot.slot(), plot.bar_width());
        let step = tick_step(bars);
        for i in 0..=4 {
            let y = area.bottom() - area.h * f64::from(i) / 4.0;
            let line_y = y.round() + 0.5;
            let line = |width| canvas.line((area.x, line_y), (area.right(), line_y), width);
            if i == 0 {
                canvas.ink(BASELINE_ALPHA);
                line(1.5);
            } else {
                canvas.ink(GRIDLINE_ALPHA);
                canvas.dashed(DASHES, || line(1.0));
            }
            canvas.ink(CAIRO_LABEL_ALPHA);
            let (label, font) = (tick_label(step, i), (LABEL_SCALE, false));
            let (_, h) = text_size(canvas.area, [(&label, font)]);
            canvas.text(&label, (area.x - 8.0, y - h / 2.0), 1.0, font);
        }

        let hovered = self.hovered.get();
        if let Some(i) = hovered {
            let x = area.x + slot * i as f64 + 1.0;
            let column = Rect::new(x, area.y, (slot - 2.0).max(1.0), area.h);
            canvas.ink(0.08);
            canvas.fill(column, RADIUS);
        }
        // Only as many labels as fit, always with the last one.
        let (label_w, _) = self.label_size(bars);
        let every = ((label_w + 4.0) / slot).ceil() as usize;
        let max_hours = f64::from(step * 4) / 60.0;
        let rect = |i: usize| {
            let h = bars[i].hours / max_hours * area.h;
            let h = if h > 0.0 { h.max(3.0) } else { 0.0 };
            Rect::new(plot.bar_x(i), area.bottom() - h, bar_w, h)
        };
        for (i, bar) in bars.iter().enumerate() {
            let is_marked = bar.highlight || hovered == Some(i);
            let rect = rect(i);
            canvas.color(&accent());
            canvas.fill(rect, RADIUS);
            if is_marked && bar_w > 2.0 && rect.h > 2.0 {
                canvas.ink(BAR_HIGHLIGHT_BORDER_ALPHA);
                canvas.outline(rect.inset(1.0), RADIUS - 1.0, 2.0);
            }
            if (bars.len() - 1 - i).is_multiple_of(every) {
                let font = (LABEL_SCALE, is_marked);
                let half = text_size(canvas.area, [(&bar.label, font)]).0 / 2.0;
                let middle = rect.x + bar_w / 2.0;
                let x = middle.min(area.right() - half).max(area.x + half);
                canvas.ink(if is_marked {
                    CAIRO_LABEL_HIGHLIGHT_ALPHA
                } else {
                    CAIRO_LABEL_ALPHA
                });
                canvas.text(&bar.label, (x, area.bottom() + 6.0), 0.5, font);
            }
        }
        if let Some(i) = hovered {
            let label = format!("{} · {}", bars[i].date, focus_total(bars[i].hours * 3600.0));
            let within = Rect::new(area.x, 2.0, area.w - 2.0, area.bottom() - 4.0);
            canvas.callout(&self.callout, (i, &label), rect(i), area.y + 4.0, within);
        }
    }
}

#[cfg(test)]
mod tests;

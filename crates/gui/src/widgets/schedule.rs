//! Weekly schedule painter: drag across the grid to select times.
//!
//! Rows are days (Mon–Sun), columns are half hours. Dragging paints a
//! rectangle; starting on a filled cell erases instead.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use deepwork_core::DAY_NAMES;
use deepwork_core::model::minute_of_week;
use gtk::prelude::*;

use crate::theme::{
    CAIRO_LABEL_ALPHA, CAIRO_LABEL_HIGHLIGHT_ALPHA, CELL_BORDER_ALPHA, ERASE_BORDER_ALPHA,
    PREVIEW_BORDER_ALPHA, now_marker_colors,
};

use super::{
    accent, connect_theme_redraw, is_dark, measure_text, on_font_change, rounded_rect,
    set_source_alpha, set_source_opaque, text,
};

pub const SLOT_MIN: u32 = 30;
pub const SLOTS_PER_DAY: usize = (24 * 60 / SLOT_MIN) as usize;
pub const SLOTS: usize = 7 * SLOTS_PER_DAY;

const HOUR_SCALE: f64 = 7.5 / 11.0;
const DAY_SCALE: f64 = 8.5 / 11.0;
const MIN_LEFT: f64 = 40.0;
const MIN_TOP: f64 = 20.0;
const MIN_ROW_H: f64 = 26.0;
const GAP: f64 = 2.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct GridMetrics {
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) row_h: f64,
    pub(crate) gap: f64,
    pub(crate) day_h: f64,
    pub(crate) min_width: f64,
}

impl GridMetrics {
    pub(crate) fn from_label_extents(
        max_day_w: f64,
        max_day_h: f64,
        max_hour_w: f64,
        max_hour_h: f64,
    ) -> Self {
        let left = (max_day_w + 8.0).ceil().max(MIN_LEFT);
        let top = (max_hour_h + 6.0).ceil().max(MIN_TOP);
        let row_h = (max_day_h + 10.0).ceil().max(MIN_ROW_H);
        let min_cell_w = ((max_hour_w + 6.0) / 6.0).max(8.0);
        let min_width = (left + min_cell_w * SLOTS_PER_DAY as f64).ceil();
        Self {
            left,
            top,
            row_h,
            gap: GAP,
            day_h: max_day_h,
            min_width,
        }
    }

    fn measure(widget: &impl IsA<gtk::Widget>) -> Self {
        let mut max_day_w = 0.0_f64;
        let mut max_day_h = 0.0_f64;
        for name in DAY_NAMES {
            let (w, h) = measure_text(widget, name, DAY_SCALE, true);
            max_day_w = max_day_w.max(w);
            max_day_h = max_day_h.max(h);
        }
        let mut max_hour_w = 0.0_f64;
        let mut max_hour_h = 0.0_f64;
        for h in (0..24).step_by(3) {
            let (w, hh) = measure_text(widget, &format!("{h:02}"), HOUR_SCALE, false);
            max_hour_w = max_hour_w.max(w);
            max_hour_h = max_hour_h.max(hh);
        }
        Self::from_label_extents(max_day_w, max_day_h, max_hour_w, max_hour_h)
    }

    pub(crate) fn content_height(&self) -> i32 {
        (self.top + 7.0 * (self.row_h + self.gap)).ceil() as i32
    }

    pub(crate) fn cell_width(&self, total_w: f64) -> f64 {
        (total_w - self.left).max(1.0) / SLOTS_PER_DAY as f64
    }

    pub(crate) fn cell_at(&self, total_w: f64, x: f64, y: f64) -> (usize, usize) {
        let cw = self.cell_width(total_w);
        let col = ((x - self.left) / cw)
            .floor()
            .clamp(0.0, SLOTS_PER_DAY as f64 - 1.0) as usize;
        let row = ((y - self.top) / (self.row_h + self.gap))
            .floor()
            .clamp(0.0, 6.0) as usize;
        (row, col)
    }
}

pub type Slots = [bool; SLOTS];

pub fn slots_from_ranges(ranges: &[[u32; 2]]) -> Slots {
    let mut s = [false; SLOTS];
    for r in ranges {
        for (i, slot) in s.iter_mut().enumerate() {
            let (a, b) = (i as u32 * SLOT_MIN, (i as u32 + 1) * SLOT_MIN);
            if a < r[1] && b > r[0] {
                *slot = true;
            }
        }
    }
    s
}

pub fn ranges_from_slots(s: &Slots) -> Vec<[u32; 2]> {
    let mut out: Vec<[u32; 2]> = vec![];
    for (i, on) in s.iter().enumerate() {
        if !on {
            continue;
        }
        let (a, b) = (i as u32 * SLOT_MIN, (i as u32 + 1) * SLOT_MIN);
        match out.last_mut() {
            Some(last) if last[1] == a => last[1] = b,
            _ => out.push([a, b]),
        }
    }
    out
}

#[derive(Clone, Copy)]
struct Drag {
    start: (usize, usize),
    current: (usize, usize),
    paint: bool,
}

type ChangeFn = Box<dyn Fn(Vec<[u32; 2]>)>;

#[derive(Clone)]
pub struct ScheduleGrid {
    pub widget: gtk::ScrolledWindow,
    area: gtk::DrawingArea,
    metrics: Rc<Cell<GridMetrics>>,
    slots: Rc<RefCell<Slots>>,
    /// Slots that can't be removed (block is locked).
    fixed: Rc<RefCell<Slots>>,
    drag: Rc<Cell<Option<Drag>>>,
    on_change: Rc<RefCell<Option<ChangeFn>>>,
}

fn in_rect(d: &Drag, row: usize, col: usize) -> bool {
    let (r0, r1) = (d.start.0.min(d.current.0), d.start.0.max(d.current.0));
    let (c0, c1) = (d.start.1.min(d.current.1), d.start.1.max(d.current.1));
    (r0..=r1).contains(&row) && (c0..=c1).contains(&col)
}

impl ScheduleGrid {
    pub fn new() -> Self {
        let initial = GridMetrics::from_label_extents(0.0, 0.0, 0.0, 0.0);
        let area = gtk::DrawingArea::builder()
            .content_width(initial.min_width as i32)
            .content_height(initial.content_height())
            .hexpand(true)
            .cursor(&gtk::gdk::Cursor::from_name("crosshair", None).unwrap())
            .build();
        let widget = gtk::ScrolledWindow::builder()
            .child(&area)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .hexpand(true)
            .build();
        let grid = Self {
            widget,
            area,
            metrics: Rc::new(Cell::new(initial)),
            slots: Rc::new(RefCell::new([false; SLOTS])),
            fixed: Rc::new(RefCell::new([false; SLOTS])),
            drag: Rc::new(Cell::new(None)),
            on_change: Rc::default(),
        };
        grid.update_metrics();
        connect_theme_redraw(&grid.area);
        grid.setup_draw();
        grid.setup_drag();
        {
            let g = grid.clone();
            on_font_change(&grid.area, move || g.update_metrics());
        }
        grid
    }

    fn update_metrics(&self) {
        let m = GridMetrics::measure(&self.area);
        self.metrics.set(m);
        let min_w = m.min_width as i32;
        let h = m.content_height();
        if self.area.content_width() != min_w {
            self.area.set_content_width(min_w);
        }
        if self.area.content_height() != h {
            self.area.set_content_height(h);
        }
        self.area.queue_draw();
    }

    pub fn set_ranges(&self, ranges: &[[u32; 2]]) {
        *self.slots.borrow_mut() = slots_from_ranges(ranges);
        self.area.queue_draw();
    }

    pub fn set_fixed(&self, ranges: &[[u32; 2]]) {
        *self.fixed.borrow_mut() = slots_from_ranges(ranges);
    }

    pub fn connect_changed(&self, f: impl Fn(Vec<[u32; 2]>) + 'static) {
        *self.on_change.borrow_mut() = Some(Box::new(f));
    }

    fn setup_draw(&self) {
        let slots = self.slots.clone();
        let drag = self.drag.clone();
        let metrics = self.metrics.clone();
        self.area.set_draw_func(move |area, cr, w, _h| {
            let m = GridMetrics::measure(area);
            metrics.set(m);
            let w = w as f64;
            let fg = area.color();
            let acc = accent();
            let cw = m.cell_width(w);
            let slots = slots.borrow();
            let drag = drag.get();
            let now_mow = minute_of_week(deepwork_core::now());
            let today = (now_mow / 1440.0) as usize;

            // hour labels
            for h in (0..24).step_by(3) {
                let x = m.left + (h * 2) as f64 * cw;
                set_source_alpha(cr, &fg, CAIRO_LABEL_ALPHA);
                text(area, cr, &format!("{h:02}"), x, 0.0, 0.0, HOUR_SCALE, false);
            }
            for (d, name) in DAY_NAMES.iter().enumerate() {
                let y = m.top + d as f64 * (m.row_h + m.gap);
                set_source_alpha(
                    cr,
                    &fg,
                    if d == today {
                        CAIRO_LABEL_HIGHLIGHT_ALPHA
                    } else {
                        CAIRO_LABEL_ALPHA
                    },
                );
                text(
                    area,
                    cr,
                    name,
                    0.0,
                    y + (m.row_h - m.day_h) / 2.0,
                    0.0,
                    DAY_SCALE,
                    d == today,
                );
                for c in 0..SLOTS_PER_DAY {
                    let mut on = slots[d * SLOTS_PER_DAY + c];
                    let mut preview = false;
                    if let Some(dr) = drag.filter(|dr| in_rect(dr, d, c)) {
                        preview = on != dr.paint;
                        on = dr.paint;
                    }
                    // extra gap between hours for readability
                    let x = m.left + c as f64 * cw + if c % 2 == 0 { 1.0 } else { 0.0 };
                    let cell_w = (cw - 1.5).max(1.0);
                    if on {
                        set_source_opaque(cr, &acc);
                        rounded_rect(cr, x, y, cell_w, m.row_h, 3.0);
                        let _ = cr.fill();
                        if preview && cell_w > 2.0 {
                            set_source_alpha(cr, &fg, PREVIEW_BORDER_ALPHA);
                            cr.set_line_width(1.5);
                            rounded_rect(cr, x + 0.75, y + 0.75, cell_w - 1.5, m.row_h - 1.5, 2.5);
                            let _ = cr.stroke();
                        }
                    } else if preview {
                        set_source_alpha(cr, &fg, ERASE_BORDER_ALPHA);
                        cr.set_dash(&[3.0, 2.0], 0.0);
                        cr.set_line_width(1.5);
                        rounded_rect(
                            cr,
                            x + 0.75,
                            y + 0.75,
                            (cell_w - 1.5).max(1.0),
                            m.row_h - 1.5,
                            2.5,
                        );
                        let _ = cr.stroke();
                        cr.set_dash(&[], 0.0);
                    } else {
                        set_source_alpha(cr, &fg, CELL_BORDER_ALPHA);
                        cr.set_line_width(1.0);
                        rounded_rect(
                            cr,
                            x + 0.5,
                            y + 0.5,
                            (cell_w - 1.0).max(1.0),
                            m.row_h - 1.0,
                            3.0,
                        );
                        let _ = cr.stroke();
                    }
                }
            }
            // halo-cased "now" marker
            let y = m.top + today as f64 * (m.row_h + m.gap);
            let x = m.left + (now_mow % 1440.0) / SLOT_MIN as f64 * cw;
            let ((hr, hg, hb), (cr_r, cr_g, cr_b)) = now_marker_colors(is_dark());
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.set_source_rgb(hr, hg, hb);
            cr.set_line_width(5.0);
            cr.move_to(x, y - 2.0);
            cr.line_to(x, y + m.row_h + 2.0);
            let _ = cr.stroke();
            cr.set_source_rgb(cr_r, cr_g, cr_b);
            cr.set_line_width(2.0);
            cr.move_to(x, y - 2.0);
            cr.line_to(x, y + m.row_h + 2.0);
            let _ = cr.stroke();
        });
    }

    fn setup_drag(&self) {
        let gesture = gtk::GestureDrag::new();
        let origin = Rc::new(Cell::new((0.0, 0.0)));
        {
            let (slots, drag, origin, area, metrics) = (
                self.slots.clone(),
                self.drag.clone(),
                origin.clone(),
                self.area.clone(),
                self.metrics.clone(),
            );
            gesture.connect_drag_begin(move |_, x, y| {
                origin.set((x, y));
                let cell = metrics.get().cell_at(area.width() as f64, x, y);
                let paint = !slots.borrow()[cell.0 * SLOTS_PER_DAY + cell.1];
                drag.set(Some(Drag {
                    start: cell,
                    current: cell,
                    paint,
                }));
                area.queue_draw();
            });
        }
        {
            let (drag, origin, area, metrics) = (
                self.drag.clone(),
                origin.clone(),
                self.area.clone(),
                self.metrics.clone(),
            );
            gesture.connect_drag_update(move |_, dx, dy| {
                if let Some(mut d) = drag.get() {
                    let (x, y) = origin.get();
                    d.current = metrics.get().cell_at(area.width() as f64, x + dx, y + dy);
                    drag.set(Some(d));
                    area.queue_draw();
                }
            });
        }
        {
            let (slots, fixed, drag, area, cb) = (
                self.slots.clone(),
                self.fixed.clone(),
                self.drag.clone(),
                self.area.clone(),
                self.on_change.clone(),
            );
            gesture.connect_drag_end(move |_, _, _| {
                let Some(d) = drag.take() else { return };
                {
                    let mut s = slots.borrow_mut();
                    let fixed = fixed.borrow();
                    for row in 0..7 {
                        for col in 0..SLOTS_PER_DAY {
                            if in_rect(&d, row, col) {
                                let i = row * SLOTS_PER_DAY + col;
                                s[i] = d.paint || fixed[i];
                            }
                        }
                    }
                }
                area.queue_draw();
                let ranges = ranges_from_slots(&slots.borrow());
                if let Some(f) = cb.borrow().as_ref() {
                    f(ranges);
                }
            });
        }
        self.area.add_controller(gesture);
    }
}

#[cfg(test)]
mod tests;

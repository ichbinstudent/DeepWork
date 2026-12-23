//! Weekly schedule painter: drag, click, or use the keyboard to select times.
//!
//! Rows are days (Mon–Sun), columns are half hours. Dragging paints a
//! rectangle; starting on a filled cell erases instead. Arrow keys move the
//! cell cursor, Space or Enter toggles a slot, and Shift+Arrow extends a range.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use deepwork_core::model::{minute_of_week, normalize_schedule};
use deepwork_core::{DAY_NAMES, describe_schedule};
use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::a11y;
use crate::theme::{
    CAIRO_LABEL_ALPHA, CAIRO_LABEL_HIGHLIGHT_ALPHA, CELL_BORDER_ALPHA, ERASE_BORDER_ALPHA,
    FILLED_CELL_STROKE_ALPHA, FOCUS_RING_WIDTH, PREVIEW_BORDER_ALPHA, now_marker_colors,
};

use super::{
    CalloutRect, CalloutState, accent, clamp_callout_rect, connect_escape_dismiss,
    connect_theme_redraw, draw_callout, is_dark, is_unmodified_escape, measure_text,
    on_font_change, rounded_rect, set_source_alpha, set_source_opaque, text,
};

pub const SLOT_MIN: u32 = 30;
pub const SLOTS_PER_DAY: usize = (24 * 60 / SLOT_MIN) as usize;
pub const SLOTS: usize = 7 * SLOTS_PER_DAY;

const HOUR_SCALE: f64 = 7.5 / 11.0;
const DAY_SCALE: f64 = 8.5 / 11.0;
const CALLOUT_SCALE: f64 = 8.0 / 11.0;
const CALLOUT_PAD_X: f64 = 8.0;
const CALLOUT_PAD_Y: f64 = 4.0;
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

    pub(crate) fn row_y(&self, row: usize) -> f64 {
        self.top + row as f64 * (self.row_h + self.gap)
    }

    /// Bounding rectangle `(x, y, width, height)` for the `(row, col)` half-hour cell,
    /// including the 1px hour-boundary offset on even columns and narrow width clamping.
    pub(crate) fn cell_rect(&self, total_w: f64, row: usize, col: usize) -> (f64, f64, f64, f64) {
        let cw = self.cell_width(total_w);
        let x = self.left + col as f64 * cw + if col.is_multiple_of(2) { 1.0 } else { 0.0 };
        let y = self.row_y(row);
        let w = (cw - 1.5).max(1.0);
        (x, y, w, self.row_h)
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

    pub(crate) fn cell_at_in_grid(&self, total_w: f64, x: f64, y: f64) -> Option<GridCell> {
        let grid_bottom = self.top + 7.0 * (self.row_h + self.gap) - self.gap;
        if x < self.left || x > total_w || y < self.top || y > grid_bottom {
            return None;
        }
        let cw = self.cell_width(total_w);
        let col = ((x - self.left) / cw).floor() as isize;
        let row = ((y - self.top) / (self.row_h + self.gap)).floor() as isize;
        if !(0..SLOTS_PER_DAY as isize).contains(&col) || !(0..7).contains(&row) {
            return None;
        }
        Some((row as usize, col as usize))
    }
}

pub type Slots = [bool; SLOTS];
pub(crate) type GridCell = (usize, usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShiftAnchor {
    pub pos: GridCell,
    pub paint: bool,
}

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

#[cfg(test)]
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

pub(crate) fn slot_index(row: usize, col: usize) -> usize {
    row * SLOTS_PER_DAY + col
}

pub(crate) fn move_cursor(cursor: (usize, usize), dr: isize, dc: isize) -> (usize, usize) {
    let row = (cursor.0 as isize + dr).clamp(0, 6) as usize;
    let col = (cursor.1 as isize + dc).clamp(0, SLOTS_PER_DAY as isize - 1) as usize;
    (row, col)
}

/// Compute the target horizontal scroll offset (`hadjustment` value) needed to
/// keep `col` and its 2px focus outline fully inside the horizontal viewport.
/// Returns the clamped current offset unchanged when the cell is already in view.
pub(crate) fn horizontal_scroll_for_col(
    metrics: GridMetrics,
    total_w: f64,
    col: usize,
    current_scroll: f64,
    page_size: f64,
) -> f64 {
    let max_scroll = (total_w - page_size).max(0.0);
    if page_size <= 0.0 || max_scroll <= 0.0 {
        return 0.0;
    }
    let col = col.min(SLOTS_PER_DAY - 1);
    let (fx, _, fw, _) = metrics.cell_rect(total_w, 0, col);
    // Focus outline rect is expanded by 1px around the cell and stroked with FOCUS_RING_WIDTH.
    let outline_pad = 1.0 + FOCUS_RING_WIDTH / 2.0;
    let target_left = if col == 0 {
        0.0
    } else {
        (fx - outline_pad).max(0.0)
    };
    let target_right = if col == SLOTS_PER_DAY - 1 {
        total_w
    } else {
        (fx + fw + outline_pad).min(total_w)
    };

    let current = current_scroll.clamp(0.0, max_scroll);
    if target_left < current {
        target_left.clamp(0.0, max_scroll)
    } else if target_right > current + page_size {
        (target_right - page_size).clamp(0.0, max_scroll)
    } else {
        current
    }
}

#[cfg(test)]
pub(crate) fn toggle_slot(slots: &mut Slots, fixed: &Slots, cursor: (usize, usize)) -> bool {
    let i = slot_index(cursor.0, cursor.1);
    if fixed[i] {
        slots[i] = true;
        return false;
    }
    slots[i] = !slots[i];
    true
}

#[cfg(test)]
pub(crate) fn apply_rect(
    slots: &mut Slots,
    fixed: &Slots,
    a: (usize, usize),
    b: (usize, usize),
    paint: bool,
) -> bool {
    let (r0, r1) = (a.0.min(b.0), a.0.max(b.0));
    let (c0, c1) = (a.1.min(b.1), a.1.max(b.1));
    let mut changed = false;
    for row in r0..=r1 {
        for col in c0..=c1 {
            let i = slot_index(row, col);
            let next = paint || fixed[i];
            if slots[i] != next {
                slots[i] = next;
                changed = true;
            }
        }
    }
    changed
}

#[cfg(test)]
pub(crate) fn apply_shift_move(
    slots: &mut Slots,
    fixed: &Slots,
    cursor: GridCell,
    anchor: Option<ShiftAnchor>,
    dr: isize,
    dc: isize,
) -> (GridCell, ShiftAnchor, bool) {
    let next = move_cursor(cursor, dr, dc);
    let anchor = anchor.unwrap_or_else(|| ShiftAnchor {
        pos: cursor,
        paint: !slots[slot_index(cursor.0, cursor.1)],
    });
    let changed = apply_rect(slots, fixed, anchor.pos, next, anchor.paint);
    (next, anchor, changed)
}

fn rect_intervals(a: GridCell, b: GridCell) -> Vec<[u32; 2]> {
    let (r0, r1) = (a.0.min(b.0), a.0.max(b.0));
    let (c0, c1) = (a.1.min(b.1), a.1.max(b.1));
    let mut intervals = Vec::with_capacity(r1 - r0 + 1);
    for row in r0..=r1 {
        let day_start = row as u32 * 24 * 60;
        let start = day_start + c0 as u32 * SLOT_MIN;
        let end = day_start + (c1 as u32 + 1) * SLOT_MIN;
        intervals.push([start, end]);
    }
    intervals
}

fn subtract_ranges(ranges: &[[u32; 2]], remove: &[[u32; 2]]) -> Vec<[u32; 2]> {
    let mut current = normalize_schedule(ranges);
    for rem in normalize_schedule(remove) {
        let mut next = Vec::with_capacity(current.len());
        for r in current {
            if r[1] <= rem[0] || r[0] >= rem[1] {
                next.push(r);
            } else {
                if r[0] < rem[0] {
                    next.push([r[0], rem[0]]);
                }
                if r[1] > rem[1] {
                    next.push([rem[1], r[1]]);
                }
            }
        }
        current = next;
    }
    normalize_schedule(&current)
}

pub(crate) fn apply_rect_ranges(
    ranges: &mut Vec<[u32; 2]>,
    fixed_ranges: &[[u32; 2]],
    a: GridCell,
    b: GridCell,
    paint: bool,
) -> bool {
    let delta = rect_intervals(a, b);
    let mut next = if paint {
        let mut merged = ranges.clone();
        merged.extend(delta);
        merged
    } else {
        subtract_ranges(ranges, &delta)
    };
    next.extend(fixed_ranges.iter().copied());
    let next = normalize_schedule(&next);
    if *ranges == next {
        return false;
    }
    *ranges = next;
    true
}

pub(crate) fn toggle_slot_ranges(
    ranges: &mut Vec<[u32; 2]>,
    fixed_ranges: &[[u32; 2]],
    cursor: GridCell,
) -> bool {
    let slots = slots_from_ranges(ranges);
    let paint = !slots[slot_index(cursor.0, cursor.1)];
    apply_rect_ranges(ranges, fixed_ranges, cursor, cursor, paint)
}

pub(crate) fn apply_shift_move_ranges(
    ranges: &mut Vec<[u32; 2]>,
    fixed_ranges: &[[u32; 2]],
    cursor: GridCell,
    anchor: Option<ShiftAnchor>,
    dr: isize,
    dc: isize,
) -> (GridCell, ShiftAnchor, bool) {
    let next = move_cursor(cursor, dr, dc);
    let anchor = anchor.unwrap_or_else(|| {
        let slots = slots_from_ranges(ranges);
        ShiftAnchor {
            pos: cursor,
            paint: !slots[slot_index(cursor.0, cursor.1)],
        }
    });
    let changed = apply_rect_ranges(ranges, fixed_ranges, anchor.pos, next, anchor.paint);
    (next, anchor, changed)
}

pub(crate) fn format_slot_time(col: usize) -> String {
    let start = col as u32 * SLOT_MIN;
    let end = start + SLOT_MIN;
    format!(
        "{:02}:{:02}–{:02}:{:02}",
        start / 60,
        start % 60,
        end / 60,
        end % 60
    )
}

pub(crate) fn format_slot_range(col_start: usize, col_end: usize) -> String {
    let (c0, c1) = (col_start.min(col_end), col_start.max(col_end));
    if c0 == c1 {
        return format_slot_time(c0);
    }
    let start = c0 as u32 * SLOT_MIN;
    let end = (c1 as u32 + 1) * SLOT_MIN;
    format!(
        "{:02}:{:02}–{:02}:{:02}",
        start / 60,
        start % 60,
        end / 60,
        end % 60
    )
}

pub(crate) fn format_hover_readout(cell: GridCell) -> String {
    format!("{} {}", DAY_NAMES[cell.0], format_slot_time(cell.1))
}

pub(crate) fn format_drag_readout(start: GridCell, current: GridCell, paint: bool) -> String {
    let (r0, r1) = (start.0.min(current.0), start.0.max(current.0));
    let days = if r0 == r1 {
        DAY_NAMES[r0].to_string()
    } else {
        format!("{}–{}", DAY_NAMES[r0], DAY_NAMES[r1])
    };
    let time = format_slot_range(start.1, current.1);
    let action = if paint { "Paint" } else { "Erase" };
    format!("{action}: {days} {time}")
}

pub(crate) fn describe_slot(row: usize, col: usize, active: bool, locked: bool) -> String {
    let day = DAY_NAMES[row];
    let time = format_slot_time(col);
    let state = if active { "active" } else { "inactive" };
    if locked {
        format!("{day} {time}, {state}, locked")
    } else {
        format!("{day} {time}, {state}")
    }
}

pub(crate) fn grid_accessible_label(ranges: &[[u32; 2]]) -> String {
    format!("Weekly schedule: {}", describe_schedule(ranges))
}

#[derive(Clone, Copy)]
struct Drag {
    start: (usize, usize),
    current: (usize, usize),
    paint: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScheduleCalloutTarget {
    Drag(GridCell, GridCell, bool),
    Hover(GridCell),
    Focus(GridCell),
}

pub(crate) fn resolve_schedule_callout(
    drag: Option<(GridCell, GridCell, bool)>,
    hover: Option<GridCell>,
    has_focus: bool,
    cursor: GridCell,
) -> Option<(ScheduleCalloutTarget, String, GridCell)> {
    if let Some((start, current, paint)) = drag {
        Some((
            ScheduleCalloutTarget::Drag(start, current, paint),
            format_drag_readout(start, current, paint),
            current,
        ))
    } else if let Some(cell) = hover {
        Some((
            ScheduleCalloutTarget::Hover(cell),
            format_hover_readout(cell),
            cell,
        ))
    } else if has_focus {
        Some((
            ScheduleCalloutTarget::Focus(cursor),
            format_hover_readout(cursor),
            cursor,
        ))
    } else {
        None
    }
}

pub(crate) fn resolve_schedule_hover(
    current: Option<GridCell>,
    is_dragging: bool,
    callout: &CalloutState<ScheduleCalloutTarget>,
    hit: Option<GridCell>,
    x: f64,
    y: f64,
) -> Option<GridCell> {
    if !is_dragging && current.is_some() && callout.contains_pointer(x, y) {
        current
    } else {
        hit
    }
}

type ChangeFn = Box<dyn Fn(Vec<[u32; 2]>)>;

#[derive(Clone)]
pub struct ScheduleGrid {
    pub widget: gtk::ScrolledWindow,
    area: gtk::DrawingArea,
    metrics: Rc<Cell<GridMetrics>>,
    ranges: Rc<RefCell<Vec<[u32; 2]>>>,
    /// Exact minute ranges that can't be removed (block is locked).
    fixed_ranges: Rc<RefCell<Vec<[u32; 2]>>>,
    slots: Rc<RefCell<Slots>>,
    /// Slots that can't be removed (block is locked).
    fixed: Rc<RefCell<Slots>>,
    drag: Rc<Cell<Option<Drag>>>,
    hover: Rc<Cell<Option<GridCell>>>,
    callout: Rc<RefCell<CalloutState<ScheduleCalloutTarget>>>,
    cursor: Rc<Cell<GridCell>>,
    shift_anchor: Rc<Cell<Option<ShiftAnchor>>>,
    on_change: Rc<RefCell<Option<ChangeFn>>>,
}

fn in_rect(d: &Drag, row: usize, col: usize) -> bool {
    let (r0, r1) = (d.start.0.min(d.current.0), d.start.0.max(d.current.0));
    let (c0, c1) = (d.start.1.min(d.current.1), d.start.1.max(d.current.1));
    (r0..=r1).contains(&row) && (c0..=c1).contains(&col)
}

fn update_accessible_label(widget: &gtk::DrawingArea, ranges: &[[u32; 2]]) {
    let label = grid_accessible_label(ranges);
    widget.update_property(&[gtk::accessible::Property::Label(&label)]);
}

fn ensure_cursor_visible(
    scrolled: &gtk::ScrolledWindow,
    area: &gtk::DrawingArea,
    metrics: GridMetrics,
    col: usize,
) {
    let adj = scrolled.hadjustment();
    let page_size = adj.page_size();
    if page_size <= 0.0 {
        return;
    }
    let total_w = (area.width() as f64)
        .max(adj.upper())
        .max(metrics.min_width);
    let current = adj.value();
    let target = horizontal_scroll_for_col(metrics, total_w, col, current, page_size);
    if (target - current).abs() > 1e-6 {
        adj.set_value(target);
    }
}

fn announce_slot(
    widget: &gtk::DrawingArea,
    slots: &Slots,
    fixed: &Slots,
    cursor: (usize, usize),
    suffix: Option<&str>,
) {
    let idx = slot_index(cursor.0, cursor.1);
    let mut msg = describe_slot(cursor.0, cursor.1, slots[idx], fixed[idx]);
    if let Some(extra) = suffix {
        msg.push_str(", ");
        msg.push_str(extra);
    }
    crate::announce::announce_widget(widget, &msg, gtk::AccessibleAnnouncementPriority::Medium);
}

struct DrawContext<'a> {
    area: &'a gtk::DrawingArea,
    cr: &'a gtk::cairo::Context,
    metrics: GridMetrics,
    width: f64,
    height: f64,
    fg: gdk::RGBA,
    accent: gdk::RGBA,
}

fn draw_hour_labels(ctx: &DrawContext<'_>) {
    let cw = ctx.metrics.cell_width(ctx.width);
    for h in (0..24).step_by(3) {
        let x = ctx.metrics.left + (h * 2) as f64 * cw;
        set_source_alpha(ctx.cr, &ctx.fg, CAIRO_LABEL_ALPHA);
        text(
            ctx.area,
            ctx.cr,
            &format!("{h:02}"),
            x,
            0.0,
            0.0,
            HOUR_SCALE,
            false,
        );
    }
}

fn draw_slot_cell(
    ctx: &DrawContext<'_>,
    rect: (f64, f64, f64, f64),
    on: bool,
    is_fixed: bool,
    preview: bool,
) {
    let (x, y, cell_w, cell_h) = rect;
    let cr = ctx.cr;
    if on {
        set_source_opaque(cr, &ctx.accent);
        rounded_rect(cr, x, y, cell_w, cell_h, 3.0);
        let _ = cr.fill();

        // Diagonal hatching distinguishes locked slots without relying on color alone.
        if is_fixed {
            let _ = cr.save();
            rounded_rect(cr, x, y, cell_w, cell_h, 3.0);
            cr.clip();
            set_source_alpha(cr, &ctx.fg, FILLED_CELL_STROKE_ALPHA);
            cr.set_line_width(1.25);
            let step = 5.0;
            let mut offset = -cell_h;
            while offset < cell_w + cell_h {
                cr.move_to(x + offset, y + cell_h);
                cr.line_to(x + offset + cell_h, y);
                offset += step;
            }
            let _ = cr.stroke();
            let _ = cr.restore();
        }

        if preview && cell_w > 2.0 {
            set_source_alpha(cr, &ctx.fg, PREVIEW_BORDER_ALPHA);
            cr.set_dash(&[3.0, 2.0], 0.0);
            cr.set_line_width(1.5);
            rounded_rect(cr, x + 0.75, y + 0.75, cell_w - 1.5, cell_h - 1.5, 2.5);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        } else if cell_w > 1.5 {
            set_source_alpha(cr, &ctx.fg, FILLED_CELL_STROKE_ALPHA);
            cr.set_line_width(1.25);
            rounded_rect(
                cr,
                x + 0.5,
                y + 0.5,
                (cell_w - 1.0).max(0.5),
                cell_h - 1.0,
                2.5,
            );
            let _ = cr.stroke();
        }
    } else if preview {
        set_source_alpha(cr, &ctx.fg, ERASE_BORDER_ALPHA);
        cr.set_dash(&[3.0, 2.0], 0.0);
        cr.set_line_width(1.5);
        rounded_rect(
            cr,
            x + 0.75,
            y + 0.75,
            (cell_w - 1.5).max(1.0),
            cell_h - 1.5,
            2.5,
        );
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
    } else {
        set_source_alpha(cr, &ctx.fg, CELL_BORDER_ALPHA);
        cr.set_line_width(1.0);
        rounded_rect(
            cr,
            x + 0.5,
            y + 0.5,
            (cell_w - 1.0).max(1.0),
            cell_h - 1.0,
            3.0,
        );
        let _ = cr.stroke();
    }
}

fn draw_day_rows(
    ctx: &DrawContext<'_>,
    slots: &Slots,
    fixed: &Slots,
    drag: Option<Drag>,
    today: usize,
) {
    let m = ctx.metrics;
    for (d, name) in DAY_NAMES.iter().enumerate() {
        let y = m.row_y(d);
        set_source_alpha(
            ctx.cr,
            &ctx.fg,
            if d == today {
                CAIRO_LABEL_HIGHLIGHT_ALPHA
            } else {
                CAIRO_LABEL_ALPHA
            },
        );
        text(
            ctx.area,
            ctx.cr,
            name,
            0.0,
            y + (m.row_h - m.day_h) / 2.0,
            0.0,
            DAY_SCALE,
            d == today,
        );
        for c in 0..SLOTS_PER_DAY {
            let idx = slot_index(d, c);
            let is_fixed = fixed[idx];
            let mut on = slots[idx];
            let mut preview = false;
            if let Some(dr) = drag.filter(|dr| in_rect(dr, d, c)) {
                let target = dr.paint || is_fixed;
                preview = on != target;
                on = target;
            }
            let rect = m.cell_rect(ctx.width, d, c);
            draw_slot_cell(ctx, rect, on, is_fixed, preview);
        }
    }
}

fn draw_now_marker(ctx: &DrawContext<'_>, now_mow: f64, today: usize) {
    let m = ctx.metrics;
    let cw = m.cell_width(ctx.width);
    let y = m.row_y(today);
    let x = m.left + (now_mow % 1440.0) / SLOT_MIN as f64 * cw;
    let ((hr, hg, hb), (cr_r, cr_g, cr_b)) = now_marker_colors(is_dark());
    let cr = ctx.cr;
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
}

fn draw_cell_outlines(
    ctx: &DrawContext<'_>,
    cursor: GridCell,
    drag: Option<Drag>,
    hover_cell: Option<GridCell>,
) {
    // High-contrast 2px focus outline around the keyboard cursor cell.
    if ctx.area.has_focus() {
        let (fx, fy, fw, fh) = ctx.metrics.cell_rect(ctx.width, cursor.0, cursor.1);
        a11y::draw_focus_rect(ctx.cr, &ctx.fg, fx - 1.0, fy - 1.0, fw + 2.0, fh + 2.0, 4.0);
    }

    // Subtle outline around the hovered cell when not dragging.
    if drag.is_none()
        && let Some((hr, hc)) = hover_cell
    {
        let (hx, hy, hw, hh) = ctx.metrics.cell_rect(ctx.width, hr, hc);
        ctx.cr.set_line_width(1.5);
        set_source_alpha(ctx.cr, &ctx.fg, PREVIEW_BORDER_ALPHA);
        rounded_rect(ctx.cr, hx, hy, hw, hh, 3.0);
        let _ = ctx.cr.stroke();
    }
}

pub(super) fn visible_callout_x_bounds(
    min_canvas_x: f64,
    canvas_width: f64,
    scroll_value: f64,
    page_size: f64,
) -> (f64, f64) {
    let canvas_max = (canvas_width - 2.0).max(min_canvas_x);
    if page_size <= 0.0 {
        return (min_canvas_x, canvas_max);
    }
    let vis_min = (scroll_value + 2.0).max(min_canvas_x);
    let vis_max = (scroll_value + page_size - 2.0).min(canvas_max);
    if vis_max < vis_min {
        let fallback_min = scroll_value.max(min_canvas_x).min(canvas_max);
        let fallback_max = (scroll_value + page_size).min(canvas_max).max(fallback_min);
        (fallback_min, fallback_max)
    } else {
        (vis_min, vis_max)
    }
}

fn draw_callout_pill(
    ctx: &DrawContext<'_>,
    callout: &RefCell<CalloutState<ScheduleCalloutTarget>>,
    drag: Option<Drag>,
    hover_cell: Option<GridCell>,
    cursor: GridCell,
    scroll_value: f64,
    page_size: f64,
) {
    // Live hover, drag, or keyboard-focus time readout pill, clamped strictly inside the visible viewport.
    let readout = resolve_schedule_callout(
        drag.map(|d| (d.start, d.current, d.paint)),
        hover_cell,
        ctx.area.has_focus(),
        cursor,
    );
    if let Some((target, label, (ar, ac))) = readout
        && callout.borrow().should_show(target)
    {
        let m = ctx.metrics;
        let cw = m.cell_width(ctx.width);
        let (tw, th) = measure_text(ctx.area, &label, CALLOUT_SCALE, true);
        let box_w = tw + 2.0 * CALLOUT_PAD_X;
        let box_h = th + 2.0 * CALLOUT_PAD_Y;
        let anchor_x = m.left + (ac as f64 + 0.5) * cw;
        let (cell_x, cell_y, cell_w, cell_h) = m.cell_rect(ctx.width, ar, ac);
        let preferred_y = cell_y - box_h - 6.0;
        let fallback_y = cell_y + cell_h + 6.0;
        let max_y = ctx.height.max(m.content_height() as f64);
        let (min_x, max_x) = visible_callout_x_bounds(m.left, ctx.width, scroll_value, page_size);
        let (cx, cy) = clamp_callout_rect(
            anchor_x,
            preferred_y,
            fallback_y,
            box_w,
            box_h,
            min_x,
            max_x,
            2.0,
            (max_y - 2.0).max(2.0),
        );
        let trigger = CalloutRect::new(cell_x, cell_y, cell_w, cell_h);
        callout
            .borrow_mut()
            .set_visible(target, CalloutRect::new(cx, cy, box_w, box_h), trigger);
        draw_callout(
            ctx.area,
            ctx.cr,
            &ctx.fg,
            &label,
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

struct KeyboardContext {
    ranges: Rc<RefCell<Vec<[u32; 2]>>>,
    fixed_ranges: Rc<RefCell<Vec<[u32; 2]>>>,
    slots: Rc<RefCell<Slots>>,
    fixed: Rc<RefCell<Slots>>,
    cursor: Rc<Cell<GridCell>>,
    shift_anchor: Rc<Cell<Option<ShiftAnchor>>>,
    callout: Rc<RefCell<CalloutState<ScheduleCalloutTarget>>>,
    widget: gtk::ScrolledWindow,
    area: gtk::DrawingArea,
    metrics: Rc<Cell<GridMetrics>>,
    on_change: Rc<RefCell<Option<ChangeFn>>>,
}

impl KeyboardContext {
    fn from_grid(grid: &ScheduleGrid) -> Self {
        Self {
            ranges: grid.ranges.clone(),
            fixed_ranges: grid.fixed_ranges.clone(),
            slots: grid.slots.clone(),
            fixed: grid.fixed.clone(),
            cursor: grid.cursor.clone(),
            shift_anchor: grid.shift_anchor.clone(),
            callout: grid.callout.clone(),
            widget: grid.widget.clone(),
            area: grid.area.clone(),
            metrics: grid.metrics.clone(),
            on_change: grid.on_change.clone(),
        }
    }

    fn announce(&self, pos: GridCell, suffix: Option<&str>) {
        announce_slot(
            &self.area,
            &self.slots.borrow(),
            &self.fixed.borrow(),
            pos,
            suffix,
        );
    }

    fn commit_ranges(&self, next_ranges: Vec<[u32; 2]>, announce_before_cb: Option<GridCell>) {
        update_accessible_label(&self.area, &next_ranges);
        if let Some(pos) = announce_before_cb {
            self.announce(pos, None);
        }
        if let Some(f) = self.on_change.borrow().as_ref() {
            f(next_ranges);
        }
    }

    fn commit_cursor(
        &self,
        prev: GridCell,
        next: GridCell,
        anchor: Option<ShiftAnchor>,
        changed_ranges: Option<Vec<[u32; 2]>>,
    ) {
        self.cursor.set(next);
        self.shift_anchor.set(anchor);
        if next != prev {
            self.callout
                .borrow_mut()
                .on_target_changed(Some(ScheduleCalloutTarget::Focus(next)));
        }
        ensure_cursor_visible(&self.widget, &self.area, self.metrics.get(), next.1);
        self.area.queue_draw();
        if let Some(next_ranges) = changed_ranges {
            self.commit_ranges(next_ranges, None);
        }
        self.announce(next, None);
    }

    fn handle_arrow(&self, dr: isize, dc: isize, shift: bool) {
        let prev = self.cursor.get();
        if shift {
            let (next, anchor, changed, next_ranges) = {
                let mut r = self.ranges.borrow_mut();
                let (next, anchor, changed) = apply_shift_move_ranges(
                    &mut r,
                    &self.fixed_ranges.borrow(),
                    prev,
                    self.shift_anchor.get(),
                    dr,
                    dc,
                );
                (next, anchor, changed, r.clone())
            };
            if changed {
                *self.slots.borrow_mut() = slots_from_ranges(&next_ranges);
            }
            self.commit_cursor(prev, next, Some(anchor), changed.then_some(next_ranges));
        } else {
            let next = move_cursor(prev, dr, dc);
            self.commit_cursor(prev, next, None, None);
        }
    }

    fn handle_home_end(&self, keyval: gdk::Key) {
        let prev = self.cursor.get();
        let col = if keyval == gdk::Key::Home {
            0
        } else {
            SLOTS_PER_DAY - 1
        };
        self.commit_cursor(prev, (prev.0, col), None, None);
    }

    fn toggle_current_slot(&self) {
        let pos = self.cursor.get();
        let (changed, next_ranges) = {
            let mut r = self.ranges.borrow_mut();
            let changed = toggle_slot_ranges(&mut r, &self.fixed_ranges.borrow(), pos);
            (changed, r.clone())
        };
        if changed {
            *self.slots.borrow_mut() = slots_from_ranges(&next_ranges);
        }
        let active = self.slots.borrow()[slot_index(pos.0, pos.1)];
        self.shift_anchor
            .set(Some(ShiftAnchor { pos, paint: active }));
        self.area.queue_draw();
        if changed {
            self.commit_ranges(next_ranges, Some(pos));
        } else {
            self.announce(pos, Some("cannot remove"));
        }
    }

    fn handle_key_pressed(&self, keyval: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        if is_unmodified_escape(keyval, state) {
            if self.callout.borrow_mut().dismiss() {
                self.area.queue_draw();
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let arrow = match keyval {
            gdk::Key::Up => Some((-1isize, 0isize)),
            gdk::Key::Down => Some((1, 0)),
            gdk::Key::Left => Some((0, -1)),
            gdk::Key::Right => Some((0, 1)),
            _ => None,
        };
        if let Some((dr, dc)) = arrow {
            self.handle_arrow(dr, dc, shift);
            return glib::Propagation::Stop;
        }
        match keyval {
            gdk::Key::Home | gdk::Key::End => {
                self.handle_home_end(keyval);
                glib::Propagation::Stop
            }
            gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter => {
                self.toggle_current_slot();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }
}

impl ScheduleGrid {
    pub fn new() -> Self {
        let initial = GridMetrics::from_label_extents(0.0, 0.0, 0.0, 0.0);
        let area = gtk::DrawingArea::builder()
            .content_width(initial.min_width as i32)
            .content_height(initial.content_height())
            .hexpand(true)
            .focusable(true)
            .accessible_role(gtk::AccessibleRole::Grid)
            .cursor(&gdk::Cursor::from_name("crosshair", None).unwrap())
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
            ranges: Rc::new(RefCell::new(Vec::new())),
            fixed_ranges: Rc::new(RefCell::new(Vec::new())),
            slots: Rc::new(RefCell::new([false; SLOTS])),
            fixed: Rc::new(RefCell::new([false; SLOTS])),
            drag: Rc::new(Cell::new(None)),
            hover: Rc::new(Cell::new(None)),
            callout: Rc::default(),
            cursor: Rc::new(Cell::new((0, 0))),
            shift_anchor: Rc::new(Cell::new(None)),
            on_change: Rc::default(),
        };
        grid.update_metrics();
        update_accessible_label(&grid.area, &[]);
        connect_theme_redraw(&grid.area);
        grid.setup_draw();
        grid.setup_drag();
        grid.setup_motion();
        grid.setup_keyboard();
        grid.setup_focus();
        connect_escape_dismiss(&grid.area, grid.callout.clone());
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
        let normalized = normalize_schedule(ranges);
        *self.slots.borrow_mut() = slots_from_ranges(&normalized);
        update_accessible_label(&self.area, &normalized);
        *self.ranges.borrow_mut() = normalized;
        self.area.queue_draw();
    }

    pub fn set_fixed(&self, ranges: &[[u32; 2]]) {
        let normalized = normalize_schedule(ranges);
        *self.fixed.borrow_mut() = slots_from_ranges(&normalized);
        *self.fixed_ranges.borrow_mut() = normalized;
        self.area.queue_draw();
    }

    pub fn connect_changed(&self, f: impl Fn(Vec<[u32; 2]>) + 'static) {
        *self.on_change.borrow_mut() = Some(Box::new(f));
    }

    fn setup_draw(&self) {
        let slots = self.slots.clone();
        let fixed = self.fixed.clone();
        let drag = self.drag.clone();
        let hover = self.hover.clone();
        let callout = self.callout.clone();
        let metrics = self.metrics.clone();
        let cursor = self.cursor.clone();
        let widget = self.widget.clone();
        let hadj = self.widget.hadjustment();
        {
            let area_weak = self.area.downgrade();
            hadj.connect_value_changed(move |_| {
                if let Some(area) = area_weak.upgrade() {
                    area.queue_draw();
                }
            });
        }
        {
            let area_weak = self.area.downgrade();
            hadj.connect_changed(move |_| {
                if let Some(area) = area_weak.upgrade() {
                    area.queue_draw();
                }
            });
        }
        self.area.set_draw_func(move |area, cr, w, h| {
            let m = GridMetrics::measure(area);
            metrics.set(m);
            let ctx = DrawContext {
                area,
                cr,
                metrics: m,
                width: w as f64,
                height: h as f64,
                fg: area.color(),
                accent: accent(),
            };
            let slots = slots.borrow();
            let fixed = fixed.borrow();
            let drag = drag.get();
            let hover_cell = hover.get();
            let cursor_pos = cursor.get();
            let hadj = widget.hadjustment();
            let now_mow = minute_of_week(deepwork_core::now());
            let today = (now_mow / 1440.0) as usize;

            draw_hour_labels(&ctx);
            draw_day_rows(&ctx, &slots, &fixed, drag, today);
            draw_now_marker(&ctx, now_mow, today);
            draw_cell_outlines(&ctx, cursor_pos, drag, hover_cell);
            draw_callout_pill(
                &ctx,
                &callout,
                drag,
                hover_cell,
                cursor_pos,
                hadj.value(),
                hadj.page_size(),
            );
        });
    }

    fn setup_drag(&self) {
        let gesture = gtk::GestureDrag::new();
        let origin = Rc::new(Cell::new((0.0, 0.0)));
        {
            let (slots, drag, callout, origin, cursor, shift_anchor, area, metrics) = (
                self.slots.clone(),
                self.drag.clone(),
                self.callout.clone(),
                origin.clone(),
                self.cursor.clone(),
                self.shift_anchor.clone(),
                self.area.clone(),
                self.metrics.clone(),
            );
            gesture.connect_drag_begin(move |_, x, y| {
                origin.set((x, y));
                let cell = metrics.get().cell_at(area.width() as f64, x, y);
                cursor.set(cell);
                shift_anchor.set(None);
                area.grab_focus();
                let paint = !slots.borrow()[slot_index(cell.0, cell.1)];
                drag.set(Some(Drag {
                    start: cell,
                    current: cell,
                    paint,
                }));
                callout.borrow_mut().reset_dismissed();
                area.queue_draw();
            });
        }
        {
            let (drag, callout, origin, cursor, area, metrics) = (
                self.drag.clone(),
                self.callout.clone(),
                origin.clone(),
                self.cursor.clone(),
                self.area.clone(),
                self.metrics.clone(),
            );
            gesture.connect_drag_update(move |_, dx, dy| {
                if let Some(mut d) = drag.get() {
                    let prev = d.current;
                    let (x, y) = origin.get();
                    d.current = metrics.get().cell_at(area.width() as f64, x + dx, y + dy);
                    cursor.set(d.current);
                    drag.set(Some(d));
                    if d.current != prev {
                        callout
                            .borrow_mut()
                            .on_target_changed(Some(ScheduleCalloutTarget::Drag(
                                d.start, d.current, d.paint,
                            )));
                    }
                    area.queue_draw();
                }
            });
        }
        {
            let (drag, callout, area) =
                (self.drag.clone(), self.callout.clone(), self.area.clone());
            gesture.connect_cancel(move |_, _| {
                drag.set(None);
                callout.borrow_mut().clear_visible();
                area.queue_draw();
            });
        }
        {
            let (ranges, fixed_ranges, slots, drag, callout, area, cb) = (
                self.ranges.clone(),
                self.fixed_ranges.clone(),
                self.slots.clone(),
                self.drag.clone(),
                self.callout.clone(),
                self.area.clone(),
                self.on_change.clone(),
            );
            gesture.connect_drag_end(move |_, _, _| {
                let Some(d) = drag.take() else { return };
                let next_ranges = {
                    let mut r = ranges.borrow_mut();
                    apply_rect_ranges(&mut r, &fixed_ranges.borrow(), d.start, d.current, d.paint);
                    r.clone()
                };
                *slots.borrow_mut() = slots_from_ranges(&next_ranges);
                callout.borrow_mut().clear_visible();
                update_accessible_label(&area, &next_ranges);
                area.queue_draw();
                if let Some(f) = cb.borrow().as_ref() {
                    f(next_ranges);
                }
            });
        }
        self.area.add_controller(gesture);
    }

    fn setup_motion(&self) {
        let motion = gtk::EventControllerMotion::new();
        {
            let drag = self.drag.clone();
            let hover = self.hover.clone();
            let callout = self.callout.clone();
            let area = self.area.clone();
            let metrics = self.metrics.clone();
            motion.connect_motion(move |_, x, y| {
                let current = hover.get();
                let is_dragging = drag.get().is_some();
                let next = {
                    let callout_state = callout.borrow();
                    if !is_dragging && current.is_some() && callout_state.contains_pointer(x, y) {
                        current
                    } else {
                        let hit = metrics.get().cell_at_in_grid(area.width() as f64, x, y);
                        resolve_schedule_hover(current, is_dragging, &callout_state, hit, x, y)
                    }
                };
                if current != next {
                    hover.set(next);
                    callout
                        .borrow_mut()
                        .on_target_changed(next.map(ScheduleCalloutTarget::Hover));
                    area.queue_draw();
                }
            });
        }
        {
            let hover = self.hover.clone();
            let callout = self.callout.clone();
            let area = self.area.clone();
            motion.connect_leave(move |_| {
                if hover.take().is_some() {
                    callout.borrow_mut().clear();
                    area.queue_draw();
                }
            });
        }
        self.area.add_controller(motion);
    }

    fn setup_keyboard(&self) {
        let controller = gtk::EventControllerKey::new();
        let kb = KeyboardContext::from_grid(self);
        controller
            .connect_key_pressed(move |_, keyval, _, state| kb.handle_key_pressed(keyval, state));
        self.area.add_controller(controller);
    }

    fn setup_focus(&self) {
        let controller = gtk::EventControllerFocus::new();
        {
            let (slots, fixed, cursor, callout, widget, area, metrics) = (
                self.slots.clone(),
                self.fixed.clone(),
                self.cursor.clone(),
                self.callout.clone(),
                self.widget.clone(),
                self.area.clone(),
                self.metrics.clone(),
            );
            controller.connect_enter(move |_| {
                let pos = cursor.get();
                callout.borrow_mut().reset_dismissed();
                ensure_cursor_visible(&widget, &area, metrics.get(), pos.1);
                area.queue_draw();
                announce_slot(&area, &slots.borrow(), &fixed.borrow(), pos, None);
            });
        }
        {
            let (hover, drag, callout, area) = (
                self.hover.clone(),
                self.drag.clone(),
                self.callout.clone(),
                self.area.clone(),
            );
            controller.connect_leave(move |_| {
                if hover.get().is_none() && drag.get().is_none() {
                    callout.borrow_mut().clear();
                }
                area.queue_draw();
            });
        }
        self.area.add_controller(controller);
    }
}

#[cfg(test)]
mod tests;

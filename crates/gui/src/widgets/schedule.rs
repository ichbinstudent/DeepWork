//! Weekly schedule painter: drag, click, or use the keyboard to select times.
//!
//! Rows are days (Mon–Sun), columns are half hours. Dragging paints a
//! rectangle; starting on a filled cell erases instead. Arrow keys move the
//! cell cursor, Space or Enter toggles a slot, and Shift+Arrow extends a range.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use deepwork_core::model::minute_of_week;
use deepwork_core::{DAY_NAMES, describe_schedule};
use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::theme::{
    CAIRO_LABEL_ALPHA, CAIRO_LABEL_HIGHLIGHT_ALPHA, CELL_BORDER_ALPHA, ERASE_BORDER_ALPHA,
    PREVIEW_BORDER_ALPHA, now_marker_colors,
};

use super::{
    accent, connect_theme_redraw, is_dark, rounded_rect, set_source_alpha, set_source_opaque, text,
};

pub const SLOT_MIN: u32 = 30;
pub const SLOTS_PER_DAY: usize = (24 * 60 / SLOT_MIN) as usize;
pub const SLOTS: usize = 7 * SLOTS_PER_DAY;

const LEFT: f64 = 40.0;
const TOP: f64 = 20.0;
const ROW_H: f64 = 26.0;
const GAP: f64 = 2.0;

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

pub(crate) fn toggle_slot(slots: &mut Slots, fixed: &Slots, cursor: (usize, usize)) -> bool {
    let i = slot_index(cursor.0, cursor.1);
    if fixed[i] {
        slots[i] = true;
        return false;
    }
    slots[i] = !slots[i];
    true
}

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

type ChangeFn = Box<dyn Fn(Vec<[u32; 2]>)>;

#[derive(Clone)]
pub struct ScheduleGrid {
    pub widget: gtk::DrawingArea,
    slots: Rc<RefCell<Slots>>,
    /// Slots that can't be removed (block is locked).
    fixed: Rc<RefCell<Slots>>,
    drag: Rc<Cell<Option<Drag>>>,
    cursor: Rc<Cell<GridCell>>,
    shift_anchor: Rc<Cell<Option<ShiftAnchor>>>,
    on_change: Rc<RefCell<Option<ChangeFn>>>,
}

fn cell_at(w: f64, x: f64, y: f64) -> (usize, usize) {
    let cw = (w - LEFT) / SLOTS_PER_DAY as f64;
    let col = ((x - LEFT) / cw)
        .floor()
        .clamp(0.0, SLOTS_PER_DAY as f64 - 1.0) as usize;
    let row = ((y - TOP) / (ROW_H + GAP)).floor().clamp(0.0, 6.0) as usize;
    (row, col)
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
    widget.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
}

impl ScheduleGrid {
    pub fn new() -> Self {
        let widget = gtk::DrawingArea::builder()
            .content_height((TOP + 7.0 * (ROW_H + GAP)) as i32)
            .hexpand(true)
            .focusable(true)
            .accessible_role(gtk::AccessibleRole::Grid)
            .cursor(&gdk::Cursor::from_name("crosshair", None).unwrap())
            .build();
        let grid = Self {
            widget,
            slots: Rc::new(RefCell::new([false; SLOTS])),
            fixed: Rc::new(RefCell::new([false; SLOTS])),
            drag: Rc::new(Cell::new(None)),
            cursor: Rc::new(Cell::new((0, 0))),
            shift_anchor: Rc::new(Cell::new(None)),
            on_change: Rc::default(),
        };
        update_accessible_label(&grid.widget, &[]);
        connect_theme_redraw(&grid.widget);
        grid.setup_draw();
        grid.setup_drag();
        grid.setup_keyboard();
        grid.setup_focus();
        grid
    }

    pub fn set_ranges(&self, ranges: &[[u32; 2]]) {
        *self.slots.borrow_mut() = slots_from_ranges(ranges);
        update_accessible_label(&self.widget, ranges);
        self.widget.queue_draw();
    }

    pub fn set_fixed(&self, ranges: &[[u32; 2]]) {
        *self.fixed.borrow_mut() = slots_from_ranges(ranges);
        self.widget.queue_draw();
    }

    pub fn connect_changed(&self, f: impl Fn(Vec<[u32; 2]>) + 'static) {
        *self.on_change.borrow_mut() = Some(Box::new(f));
    }

    fn setup_draw(&self) {
        let slots = self.slots.clone();
        let fixed = self.fixed.clone();
        let drag = self.drag.clone();
        let cursor = self.cursor.clone();
        self.widget.set_draw_func(move |area, cr, w, _h| {
            let w = w as f64;
            let fg = area.color();
            let acc = accent();
            let cw = (w - LEFT) / SLOTS_PER_DAY as f64;
            let slots = slots.borrow();
            let fixed = fixed.borrow();
            let drag = drag.get();
            let now_mow = minute_of_week(deepwork_core::now());
            let today = (now_mow / 1440.0) as usize;

            // hour labels
            for h in (0..24).step_by(3) {
                let x = LEFT + (h * 2) as f64 * cw;
                set_source_alpha(cr, &fg, CAIRO_LABEL_ALPHA);
                text(area, cr, &format!("{h:02}"), x, 0.0, 0.0, 7.5, false);
            }
            for (d, name) in DAY_NAMES.iter().enumerate() {
                let y = TOP + d as f64 * (ROW_H + GAP);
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
                    y + ROW_H / 2.0 - 8.0,
                    0.0,
                    8.5,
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
                    // extra gap between hours for readability
                    let x = LEFT + c as f64 * cw + if c % 2 == 0 { 1.0 } else { 0.0 };
                    let cell_w = (cw - 1.5).max(1.0);
                    if on {
                        set_source_opaque(cr, &acc);
                        rounded_rect(cr, x, y, cell_w, ROW_H, 3.0);
                        let _ = cr.fill();

                        // Diagonal hatching distinguishes locked slots without relying on color alone.
                        if is_fixed {
                            let _ = cr.save();
                            rounded_rect(cr, x, y, cell_w, ROW_H, 3.0);
                            cr.clip();
                            set_source_alpha(cr, &fg, CELL_BORDER_ALPHA);
                            cr.set_line_width(1.25);
                            let step = 5.0;
                            let mut offset = -ROW_H;
                            while offset < cell_w + ROW_H {
                                cr.move_to(x + offset, y + ROW_H);
                                cr.line_to(x + offset + ROW_H, y);
                                offset += step;
                            }
                            let _ = cr.stroke();
                            let _ = cr.restore();
                        }

                        if preview && cell_w > 2.0 {
                            set_source_alpha(cr, &fg, PREVIEW_BORDER_ALPHA);
                            cr.set_dash(&[3.0, 2.0], 0.0);
                            cr.set_line_width(1.5);
                            rounded_rect(cr, x + 0.75, y + 0.75, cell_w - 1.5, ROW_H - 1.5, 2.5);
                            let _ = cr.stroke();
                            cr.set_dash(&[], 0.0);
                        } else if cell_w > 1.5 {
                            set_source_alpha(cr, &fg, CELL_BORDER_ALPHA);
                            cr.set_line_width(1.25);
                            rounded_rect(
                                cr,
                                x + 0.5,
                                y + 0.5,
                                (cell_w - 1.0).max(0.5),
                                ROW_H - 1.0,
                                2.5,
                            );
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
                            ROW_H - 1.5,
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
                            ROW_H - 1.0,
                            3.0,
                        );
                        let _ = cr.stroke();
                    }
                }
            }
            // halo-cased "now" marker
            let y = TOP + today as f64 * (ROW_H + GAP);
            let x = LEFT + (now_mow % 1440.0) / SLOT_MIN as f64 * cw;
            let ((hr, hg, hb), (cr_r, cr_g, cr_b)) = now_marker_colors(is_dark());
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.set_source_rgb(hr, hg, hb);
            cr.set_line_width(5.0);
            cr.move_to(x, y - 2.0);
            cr.line_to(x, y + ROW_H + 2.0);
            let _ = cr.stroke();
            cr.set_source_rgb(cr_r, cr_g, cr_b);
            cr.set_line_width(2.0);
            cr.move_to(x, y - 2.0);
            cr.line_to(x, y + ROW_H + 2.0);
            let _ = cr.stroke();

            // High-contrast 2px focus outline around the keyboard cursor cell.
            if area.has_focus() {
                let (fr, fc) = cursor.get();
                let fx = LEFT + fc as f64 * cw + if fc % 2 == 0 { 1.0 } else { 0.0 };
                let fy = TOP + fr as f64 * (ROW_H + GAP);
                let fw = (cw - 1.5).max(1.0);
                cr.set_line_width(2.0);
                set_source_alpha(cr, &fg, 0.95);
                rounded_rect(cr, fx - 1.0, fy - 1.0, fw + 2.0, ROW_H + 2.0, 4.0);
                let _ = cr.stroke();
            }
        });
    }

    fn setup_drag(&self) {
        let gesture = gtk::GestureDrag::new();
        let origin = Rc::new(Cell::new((0.0, 0.0)));
        {
            let (slots, drag, origin, cursor, shift_anchor, area) = (
                self.slots.clone(),
                self.drag.clone(),
                origin.clone(),
                self.cursor.clone(),
                self.shift_anchor.clone(),
                self.widget.clone(),
            );
            gesture.connect_drag_begin(move |_, x, y| {
                origin.set((x, y));
                let cell = cell_at(area.width() as f64, x, y);
                cursor.set(cell);
                shift_anchor.set(None);
                area.grab_focus();
                let paint = !slots.borrow()[slot_index(cell.0, cell.1)];
                drag.set(Some(Drag {
                    start: cell,
                    current: cell,
                    paint,
                }));
                area.queue_draw();
            });
        }
        {
            let (drag, origin, cursor, area) = (
                self.drag.clone(),
                origin.clone(),
                self.cursor.clone(),
                self.widget.clone(),
            );
            gesture.connect_drag_update(move |_, dx, dy| {
                if let Some(mut d) = drag.get() {
                    let (x, y) = origin.get();
                    d.current = cell_at(area.width() as f64, x + dx, y + dy);
                    cursor.set(d.current);
                    drag.set(Some(d));
                    area.queue_draw();
                }
            });
        }
        {
            let (drag, area) = (self.drag.clone(), self.widget.clone());
            gesture.connect_cancel(move |_, _| {
                drag.set(None);
                area.queue_draw();
            });
        }
        {
            let (slots, fixed, drag, area, cb) = (
                self.slots.clone(),
                self.fixed.clone(),
                self.drag.clone(),
                self.widget.clone(),
                self.on_change.clone(),
            );
            gesture.connect_drag_end(move |_, _, _| {
                let Some(d) = drag.take() else { return };
                apply_rect(
                    &mut slots.borrow_mut(),
                    &fixed.borrow(),
                    d.start,
                    d.current,
                    d.paint,
                );
                let ranges = ranges_from_slots(&slots.borrow());
                update_accessible_label(&area, &ranges);
                area.queue_draw();
                if let Some(f) = cb.borrow().as_ref() {
                    f(ranges);
                }
            });
        }
        self.widget.add_controller(gesture);
    }

    fn setup_keyboard(&self) {
        let controller = gtk::EventControllerKey::new();
        let (slots, fixed, cursor, shift_anchor, area, cb) = (
            self.slots.clone(),
            self.fixed.clone(),
            self.cursor.clone(),
            self.shift_anchor.clone(),
            self.widget.clone(),
            self.on_change.clone(),
        );
        controller.connect_key_pressed(move |_, keyval, _, state| {
            let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
            let arrow = match keyval {
                gdk::Key::Up => Some((-1isize, 0isize)),
                gdk::Key::Down => Some((1, 0)),
                gdk::Key::Left => Some((0, -1)),
                gdk::Key::Right => Some((0, 1)),
                _ => None,
            };
            if let Some((dr, dc)) = arrow {
                if shift {
                    let (next, anchor, changed) = apply_shift_move(
                        &mut slots.borrow_mut(),
                        &fixed.borrow(),
                        cursor.get(),
                        shift_anchor.get(),
                        dr,
                        dc,
                    );
                    cursor.set(next);
                    shift_anchor.set(Some(anchor));
                    area.queue_draw();
                    if changed {
                        let ranges = ranges_from_slots(&slots.borrow());
                        update_accessible_label(&area, &ranges);
                        if let Some(f) = cb.borrow().as_ref() {
                            f(ranges);
                        }
                    }
                    announce_slot(&area, &slots.borrow(), &fixed.borrow(), next, None);
                } else {
                    let next = move_cursor(cursor.get(), dr, dc);
                    cursor.set(next);
                    shift_anchor.set(None);
                    area.queue_draw();
                    announce_slot(&area, &slots.borrow(), &fixed.borrow(), next, None);
                }
                return glib::Propagation::Stop;
            }
            match keyval {
                gdk::Key::Home | gdk::Key::End => {
                    let (row, _) = cursor.get();
                    let col = if keyval == gdk::Key::Home {
                        0
                    } else {
                        SLOTS_PER_DAY - 1
                    };
                    let next = (row, col);
                    cursor.set(next);
                    shift_anchor.set(None);
                    area.queue_draw();
                    announce_slot(&area, &slots.borrow(), &fixed.borrow(), next, None);
                    glib::Propagation::Stop
                }
                gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter => {
                    let pos = cursor.get();
                    let changed = toggle_slot(&mut slots.borrow_mut(), &fixed.borrow(), pos);
                    let active = slots.borrow()[slot_index(pos.0, pos.1)];
                    shift_anchor.set(Some(ShiftAnchor { pos, paint: active }));
                    area.queue_draw();
                    if changed {
                        let ranges = ranges_from_slots(&slots.borrow());
                        update_accessible_label(&area, &ranges);
                        announce_slot(&area, &slots.borrow(), &fixed.borrow(), pos, None);
                        if let Some(f) = cb.borrow().as_ref() {
                            f(ranges);
                        }
                    } else {
                        announce_slot(
                            &area,
                            &slots.borrow(),
                            &fixed.borrow(),
                            pos,
                            Some("cannot remove"),
                        );
                    }
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.widget.add_controller(controller);
    }

    fn setup_focus(&self) {
        let controller = gtk::EventControllerFocus::new();
        {
            let (slots, fixed, cursor, area) = (
                self.slots.clone(),
                self.fixed.clone(),
                self.cursor.clone(),
                self.widget.clone(),
            );
            controller.connect_enter(move |_| {
                area.queue_draw();
                announce_slot(&area, &slots.borrow(), &fixed.borrow(), cursor.get(), None);
            });
        }
        {
            let area = self.widget.clone();
            controller.connect_leave(move |_| {
                area.queue_draw();
            });
        }
        self.widget.add_controller(controller);
    }
}

#[cfg(test)]
mod tests;

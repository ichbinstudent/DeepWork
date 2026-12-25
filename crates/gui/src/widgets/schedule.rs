//! Weekly schedule painter: drag, click, or use the keyboard to select times.
//!
//! Rows are days (Mon–Sun), columns are half hours. Dragging paints a
//! rectangle; starting on a filled cell erases instead. Arrow keys move the
//! cell cursor, Space or Enter toggles a slot, and Shift+Arrow extends a range.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use deepwork_core::model::{minute_of_week, normalize_schedule, subtract_schedule};
use deepwork_core::{DAY_NAMES, describe_schedule, format_hm};
use gdk::{Key, ModifierType};
use gtk::AccessibleAnnouncementPriority as Priority;
use gtk::prelude::*;
use gtk::{PolicyType, gdk, glib};

use crate::a11y;
use crate::theme::{
    CAIRO_LABEL_ALPHA, CAIRO_LABEL_HIGHLIGHT_ALPHA, CELL_BORDER_ALPHA, ERASE_BORDER_ALPHA,
    FILLED_CELL_STROKE_ALPHA, HALF_HOUR_MARK_ALPHA, PREVIEW_BORDER_ALPHA, now_marker_colors,
};
use crate::window::Ctx;

use super::{
    CalloutState, Canvas, Font, Rect, accent, connect_escape_dismiss, connect_theme_redraw,
    is_dark, on_font_change, set_draw, text_size,
};

const SLOTS_PER_DAY: usize = 48;
const HOUR_FONT: Font = (7.5 / 11.0, false);
const DAY_SCALE: f64 = 8.5 / 11.0;
/// Between two rows.
const GAP: f64 = 2.0;
const RADIUS: f64 = 3.0;
const DASHES: [f64; 2] = [3.0, 2.0];

/// Minutes of the week.
type Range = [u32; 2];
/// A day and one of its half hours.
type GridCell = (usize, usize);

/// The sizes that depend on the font.
#[derive(Clone, Copy, Debug)]
struct Metrics {
    left: f64,
    top: f64,
    row_h: f64,
    day_h: f64,
    min_width: f64,
}

impl Metrics {
    /// For the largest name of a day and the largest hour.
    fn new((day_w, day_h): (f64, f64), (hour_w, hour_h): (f64, f64)) -> Self {
        let left = (day_w + 8.0).ceil().max(40.0);
        let slot_w = ((hour_w + 6.0) / 6.0).max(8.0);
        Self {
            left,
            top: (hour_h + 6.0).ceil().max(20.0),
            row_h: (day_h + 10.0).ceil().max(26.0),
            day_h,
            min_width: (left + slot_w * SLOTS_PER_DAY as f64).ceil(),
        }
    }

    fn row_y(&self, row: usize) -> f64 {
        self.top + row as f64 * (self.row_h + GAP)
    }

    fn slot_width(&self, total_w: f64) -> f64 {
        (total_w - self.left).max(1.0) / SLOTS_PER_DAY as f64
    }

    /// Between two hours there is a little more room than between their halves.
    fn rect(&self, total_w: f64, (row, col): GridCell) -> Rect {
        let slot_w = self.slot_width(total_w);
        let gap = if col.is_multiple_of(2) { 1.0 } else { 0.0 };
        let x = self.left + col as f64 * slot_w + gap;
        Rect::new(x, self.row_y(row), (slot_w - 1.5).max(1.0), self.row_h)
    }

    /// The cell at this point, or the one that is next to it.
    fn nearest(&self, total_w: f64, x: f64, y: f64) -> GridCell {
        let row = (y - self.top) / (self.row_h + GAP);
        let col = (x - self.left) / self.slot_width(total_w);
        (
            row.clamp(0.0, 6.0) as usize,
            (col.max(0.0) as usize).min(SLOTS_PER_DAY - 1),
        )
    }

    fn cell_at(&self, total_w: f64, x: f64, y: f64) -> Option<GridCell> {
        let height = self.row_y(7) - GAP - self.top;
        let grid = Rect::new(self.left, self.top, total_w - self.left, height);
        grid.contains(x, y).then(|| self.nearest(total_w, x, y))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Coverage {
    Empty,
    Partial,
    Full,
}

fn bounds((row, col): GridCell) -> Range {
    let start = (row * SLOTS_PER_DAY + col) as u32 * 30;
    [start, start + 30]
}

/// The parts of `ranges` that are in a cell.
fn parts(ranges: &[Range], cell: GridCell) -> Vec<Range> {
    let [start, end] = bounds(cell);
    let clipped = ranges
        .iter()
        .map(|[from, to]| [*from.max(&start), *to.min(&end)]);
    clipped.filter(|[from, to]| from < to).collect()
}

fn coverage(ranges: &[Range], cell: GridCell) -> Coverage {
    match parts(ranges, cell).as_slice() {
        [] => Coverage::Empty,
        [all] if *all == bounds(cell) => Coverage::Full,
        _ => Coverage::Partial,
    }
}

fn moved((row, col): GridCell, rows: isize, cols: isize) -> GridCell {
    let step = |at: usize, by, count| at.saturating_add_signed(by).min(count - 1);
    (step(row, rows, 7), step(col, cols, SLOTS_PER_DAY))
}

/// Paints or erases the cells of the rectangle between two.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    start: GridCell,
    current: GridCell,
    paint: bool,
}

impl Drag {
    /// Paints an empty cell, and erases any other.
    fn toggle(ranges: &[Range], cell: GridCell) -> Self {
        let paint = coverage(ranges, cell) == Coverage::Empty;
        Self {
            start: cell,
            current: cell,
            paint,
        }
    }

    fn cells(self) -> impl Iterator<Item = GridCell> {
        let sorted = |a: usize, b: usize| a.min(b)..=a.max(b);
        let cols = sorted(self.start.1, self.current.1);
        let rows = sorted(self.start.0, self.current.0);
        rows.flat_map(move |row| cols.clone().map(move |col| (row, col)))
    }

    /// Whether this is about one cell with a time chosen to the minute. Such
    /// cells are only changed on their own.
    fn is_exact_time(self, ranges: &[Range]) -> bool {
        self.start == self.current && coverage(ranges, self.start) == Coverage::Partial
    }

    fn apply(self, ranges: &[Range], fixed: &[Range]) -> Vec<Range> {
        let is_changed = |cell: &GridCell| {
            self.start == self.current || coverage(ranges, *cell) != Coverage::Partial
        };
        let cells: Vec<Range> = self.cells().filter(is_changed).map(bounds).collect();
        let rest = if self.paint {
            ranges.to_vec()
        } else {
            subtract_schedule(ranges, &cells)
        };
        let painted = if self.paint { cells } else { vec![] };
        normalize_schedule(&[&rest[..], &painted, fixed].concat())
    }

    fn describe(self, ranges: &[Range]) -> String {
        let action = if self.paint { "Paint" } else { "Erase" };
        let cells: Vec<GridCell> = self.cells().collect();
        let (first, last) = (cells[0], cells[cells.len() - 1]);
        let mut days = DAY_NAMES[first.0].to_string();
        if first.0 != last.0 {
            days += &format!("–{}", DAY_NAMES[last.0]);
        }
        let time = times(&[[bounds(first)[0], bounds((first.0, last.1))[1]]]);
        if self.is_exact_time(ranges) {
            let exact = times(&parts(ranges, first));
            return match self.paint {
                true => format!("{action}: {days} {time} (replaces {exact})"),
                false => format!("{action}: {days} {exact}"),
            };
        }
        let is_kept = cells
            .iter()
            .any(|cell| coverage(ranges, *cell) == Coverage::Partial);
        let kept = if is_kept {
            " · partial cells kept"
        } else {
            ""
        };
        format!("{action}: {days} {time}{kept}")
    }
}

/// "09:05–09:20, 09:25–09:30" for ranges that each are within a day.
fn times(ranges: &[Range]) -> String {
    let time = |[start, end]: &Range| {
        let midnight = start / 1440 * 1440;
        format!(
            "{}–{}",
            format_hm(start - midnight),
            format_hm(end - midnight)
        )
    };
    ranges.iter().map(time).collect::<Vec<_>>().join(", ")
}

/// The day and the time of a cell and what is locked; `spoken` also says how
/// much is active.
fn describe_cell(cell: GridCell, ranges: &[Range], fixed: &[Range], spoken: bool) -> String {
    let (active, locked) = (parts(ranges, cell), parts(fixed, cell));
    let (state, shown) = match coverage(ranges, cell) {
        Coverage::Empty => ("inactive", vec![bounds(cell)]),
        Coverage::Partial => ("partial", active.clone()),
        Coverage::Full => ("active", active.clone()),
    };
    let time = format!("{} {}", DAY_NAMES[cell.0], times(&shown));
    let lock = if locked == active {
        String::new()
    } else {
        format!(" {}", times(&locked))
    };
    match (spoken, locked.is_empty()) {
        (true, true) => format!("{time}, {state}"),
        (true, false) => format!("{time}, {state}, locked{lock}"),
        (false, true) => time,
        (false, false) => format!("{time} (locked{lock})"),
    }
}

/// What the callout is about.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    Drag(Drag),
    Hover(GridCell),
    Focus(GridCell),
}

type OnChange = RefCell<Option<Box<dyn Fn(Vec<Range>)>>>;

pub struct ScheduleGrid {
    pub widget: gtk::ScrolledWindow,
    area: gtk::DrawingArea,
    metrics: Cell<Metrics>,
    ranges: RefCell<Vec<Range>>,
    /// What can't be removed, because the block is locked.
    fixed: RefCell<Vec<Range>>,
    drag: Cell<Option<Drag>>,
    hover: Cell<Option<GridCell>>,
    cursor: Cell<GridCell>,
    /// Where the selection with Shift began, and whether it paints.
    anchor: Cell<Option<(GridCell, bool)>>,
    callout: RefCell<CalloutState<Target>>,
    on_change: OnChange,
    on_exact_change: OnChange,
    undo: RefCell<glib::WeakRef<adw::Toast>>,
}

impl ScheduleGrid {
    pub fn new() -> Rc<Self> {
        let area = a11y::drawing_area(gtk::AccessibleRole::Grid);
        area.set_hexpand(true);
        area.set_cursor_from_name(Some("crosshair"));
        let widget = gtk::ScrolledWindow::builder()
            .child(&area)
            .vscrollbar_policy(PolicyType::Never)
            .propagate_natural_height(true)
            .hexpand(true)
            .build();
        crate::util::pass_on_vertical_scroll(&widget);
        let grid = Rc::new(Self {
            widget,
            area,
            metrics: Cell::new(Metrics::new((0.0, 0.0), (0.0, 0.0))),
            ranges: RefCell::default(),
            fixed: RefCell::default(),
            drag: Cell::default(),
            hover: Cell::default(),
            cursor: Cell::default(),
            anchor: Cell::default(),
            callout: RefCell::default(),
            on_change: RefCell::default(),
            on_exact_change: RefCell::default(),
            undo: RefCell::default(),
        });
        grid.measure();
        grid.set_ranges(&[]);
        set_draw(
            &grid.area,
            weak!([grid], |canvas: &Canvas| grid.draw(canvas)),
        );
        connect_theme_redraw(&grid.area);
        on_font_change(&grid.area, weak!([grid], || grid.measure()));
        // The callout stays in the visible part.
        let redraw = with!([area = grid.area], move |_: &gtk::Adjustment| area
            .queue_draw());
        grid.widget
            .hadjustment()
            .connect_value_changed(redraw.clone());
        grid.widget.hadjustment().connect_changed(redraw);
        grid.widget
            .connect_unmap(weak!([grid], |_| grid.dismiss_undo()));
        grid.connect_pointer();
        grid.connect_keyboard();
        grid
    }

    fn measure(&self) {
        let days = text_size(&self.area, DAY_NAMES.map(|day| (day, (DAY_SCALE, true))));
        let hours = (0..24)
            .step_by(3)
            .map(|hour| (format!("{hour:02}"), HOUR_FONT));
        let metrics = Metrics::new(days, text_size(&self.area, hours));
        self.metrics.set(metrics);
        self.area.set_content_width(metrics.min_width as i32);
        self.area.set_content_height(metrics.row_y(7).ceil() as i32);
        self.area.queue_draw();
    }

    pub fn ranges(&self) -> Vec<Range> {
        self.ranges.borrow().clone()
    }

    pub fn set_ranges(&self, ranges: &[Range]) {
        self.dismiss_undo();
        let ranges = normalize_schedule(ranges);
        a11y::set_label(
            &self.area,
            &format!("Weekly schedule: {}", describe_schedule(&ranges)),
        );
        self.ranges.replace(ranges);
        self.area.queue_draw();
    }

    pub fn set_fixed(&self, ranges: &[Range]) {
        self.fixed.replace(normalize_schedule(ranges));
        self.area.queue_draw();
    }

    pub fn connect_changed(&self, f: impl Fn(Vec<Range>) + 'static) {
        self.on_change.replace(Some(Box::new(f)));
    }

    /// Offers to undo a change that replaced a time chosen to the minute, by
    /// calling `restore` with the ranges from before.
    pub fn offer_undo(self: &Rc<Self>, ctx: &Rc<Ctx>, restore: impl Fn(Vec<Range>) + 'static) {
        let restore = Rc::new(restore);
        let offer = with!(
            [ctx],
            weak!([grid = self], |before: Vec<Range>| {
                let restore = with!([ctx, restore], move || {
                    restore(before.clone());
                    ctx.announce("Restored previous schedule", Priority::Medium);
                });
                let toast = ctx.toast_with_action("Updated exact time span", "Undo", restore);
                grid.undo.replace(toast.downgrade());
            })
        );
        self.on_exact_change.replace(Some(Box::new(offer)));
    }

    fn dismiss_undo(&self) {
        if let Some(toast) = self.undo.take().upgrade() {
            toast.dismiss();
        }
    }

    /// Changes the schedule as dragging does and tells the page. `announce`
    /// gets whether there was anything to change.
    fn edit(&self, drag: Drag, announce: impl FnOnce(bool)) {
        let before = self.ranges();
        let after = drag.apply(&before, &self.fixed.borrow());
        let is_changed = before != after;
        if is_changed {
            self.set_ranges(&after);
        }
        announce(is_changed);
        if !is_changed {
            return;
        }
        if let Some(on_change) = &*self.on_change.borrow() {
            on_change(after);
        }
        if drag.is_exact_time(&before)
            && let Some(on_exact_change) = &*self.on_exact_change.borrow()
        {
            on_exact_change(before);
        }
    }

    fn announce(&self, note: &str) {
        let (ranges, fixed) = (self.ranges.borrow(), self.fixed.borrow());
        let text = describe_cell(self.cursor.get(), &ranges, &fixed, true) + note;
        crate::announce::announce_widget(&self.area, &text, Priority::Medium);
    }

    fn show_callout_for(&self, target: Option<Target>) {
        self.callout.borrow_mut().change_to(target);
        self.area.queue_draw();
    }

    fn connect_pointer(self: &Rc<Self>) {
        let gesture = gtk::GestureDrag::new();
        gesture.connect_drag_begin(weak!([grid = self], |_, x, y| {
            let cell = grid.metrics.get().nearest(grid.area.width().into(), x, y);
            grid.cursor.set(cell);
            grid.anchor.set(None);
            grid.area.grab_focus();
            let drag = Drag::toggle(&grid.ranges.borrow(), cell);
            grid.drag.set(Some(drag));
            grid.show_callout_for(Some(Target::Drag(drag)));
        }));
        gesture.connect_drag_update(weak!([grid = self], |gesture, dx, dy| {
            if let (Some(drag), Some((x, y))) = (grid.drag.get(), gesture.start_point()) {
                let width = grid.area.width().into();
                let current = grid.metrics.get().nearest(width, x + dx, y + dy);
                if current != drag.current {
                    let drag = Drag { current, ..drag };
                    grid.cursor.set(current);
                    grid.drag.set(Some(drag));
                    grid.show_callout_for(Some(Target::Drag(drag)));
                }
            }
        }));
        gesture.connect_cancel(weak!([grid = self], |_, _| {
            grid.drag.set(None);
            grid.show_callout_for(None);
        }));
        gesture.connect_drag_end(weak!([grid = self], |_, _, _| {
            if let Some(drag) = grid.drag.take() {
                grid.show_callout_for(None);
                grid.edit(drag, |_| {});
            }
        }));
        self.area.add_controller(gesture);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(weak!([grid = self], |_, x, y| grid.point_at(x, y)));
        motion.connect_leave(weak!([grid = self], |_| {
            if grid.hover.take().is_some() {
                grid.show_callout_for(None);
            }
        }));
        self.area.add_controller(motion);
    }

    fn point_at(&self, x: f64, y: f64) {
        let is_hovering = self.hover.get().is_some() && self.drag.get().is_none();
        if is_hovering && self.callout.borrow().contains(x, y) {
            return;
        }
        let cell = self.metrics.get().cell_at(self.area.width().into(), x, y);
        if self.hover.replace(cell) != cell {
            self.show_callout_for(cell.map(Target::Hover));
        }
    }

    fn connect_keyboard(self: &Rc<Self>) {
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(weak!([grid = self], |_| {
            grid.scroll_to_cursor();
            grid.show_callout_for(Some(Target::Focus(grid.cursor.get())));
            grid.announce("");
        }));
        focus.connect_leave(weak!([grid = self], |_| {
            if grid.hover.get().is_none() && grid.drag.get().is_none() {
                grid.show_callout_for(None);
            }
        }));
        self.area.add_controller(focus);

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let is_shift = mods.contains(ModifierType::SHIFT_MASK);
            weak.upgrade()
                .is_some_and(|grid| grid.press(key, is_shift))
                .into()
        });
        self.area.add_controller(keys);

        let weak = Rc::downgrade(self);
        connect_escape_dismiss(&self.area, move || {
            weak.upgrade()
                .is_some_and(|grid| grid.callout.borrow_mut().dismiss())
        });
    }

    /// Whether the grid uses this key.
    fn press(&self, key: Key, is_shift: bool) -> bool {
        const DAY: isize = SLOTS_PER_DAY as isize;
        match key {
            Key::Up => self.move_cursor(-1, 0, is_shift),
            Key::Down => self.move_cursor(1, 0, is_shift),
            Key::Left => self.move_cursor(0, -1, is_shift),
            Key::Right => self.move_cursor(0, 1, is_shift),
            Key::Home => self.move_cursor(0, -DAY, false),
            Key::End => self.move_cursor(0, DAY, false),
            Key::space | Key::Return | Key::KP_Enter => {
                let cell = self.cursor.get();
                let toggle = Drag::toggle(&self.ranges.borrow(), cell);
                self.edit(toggle, |is_changed| {
                    self.announce(if is_changed { "" } else { ", cannot remove" });
                });
                let is_active = coverage(&self.ranges.borrow(), cell) != Coverage::Empty;
                self.anchor.set(Some((cell, is_active)));
            }
            _ => return false,
        }
        true
    }

    fn move_cursor(&self, rows: isize, cols: isize, select: bool) {
        let from = self.cursor.get();
        let to = moved(from, rows, cols);
        self.cursor.set(to);
        if to != from {
            self.show_callout_for(Some(Target::Focus(to)));
        }
        self.scroll_to_cursor();
        if !select {
            self.anchor.set(None);
            return self.announce("");
        }
        let toggle = Drag::toggle(&self.ranges.borrow(), from);
        let (start, paint) = self.anchor.get().unwrap_or((from, toggle.paint));
        self.anchor.set(Some((start, paint)));
        self.edit(
            Drag {
                start,
                current: to,
                paint,
            },
            |_| self.announce(""),
        );
    }

    /// Keeps the cell and its focus ring visible, and the names of the days
    /// next to the first one.
    fn scroll_to_cursor(&self) {
        let (adjustment, col) = (self.widget.hadjustment(), self.cursor.get().1);
        let width = adjustment.upper();
        let cell = self.metrics.get().rect(width, (0, col)).inset(-2.0);
        let left = if col == 0 { 0.0 } else { cell.x };
        let right = if col == SLOTS_PER_DAY - 1 {
            width
        } else {
            cell.right()
        };
        adjustment.clamp_page(left, right);
    }

    fn target(&self, has_focus: bool) -> Option<Target> {
        let hover = self.hover.get().map(Target::Hover);
        let focus = has_focus.then(|| Target::Focus(self.cursor.get()));
        self.drag.get().map(Target::Drag).or(hover).or(focus)
    }

    fn draw(&self, canvas: &Canvas) {
        let metrics = self.metrics.get();
        let (ranges, fixed) = (self.ranges.borrow(), self.fixed.borrow());
        let drag = self.drag.get();
        let shown = drag.map_or_else(|| ranges.clone(), |drag| drag.apply(&ranges, &fixed));
        let now = minute_of_week(deepwork_core::now());
        let (today, slot_w) = ((now / 1440.0) as usize, metrics.slot_width(canvas.w));

        canvas.ink(CAIRO_LABEL_ALPHA);
        for hour in (0..24).step_by(3) {
            let x = metrics.left + (hour * 2) as f64 * slot_w;
            canvas.text(&format!("{hour:02}"), (x, 0.0), 0.0, HOUR_FONT);
        }
        for (day, name) in DAY_NAMES.iter().enumerate() {
            let is_today = day == today;
            canvas.ink(if is_today {
                CAIRO_LABEL_HIGHLIGHT_ALPHA
            } else {
                CAIRO_LABEL_ALPHA
            });
            let y = metrics.row_y(day) + (metrics.row_h - metrics.day_h) / 2.0;
            canvas.text(name, (0.0, y), 0.0, (DAY_SCALE, is_today));
            for hour in 0..24 {
                let halves = [(day, hour * 2), (day, hour * 2 + 1)];
                let is_empty = |cell| {
                    let coverage = [&shown, &ranges].map(|ranges| coverage(ranges, cell));
                    coverage == [Coverage::Empty; 2]
                };
                if halves.into_iter().all(is_empty) {
                    draw_empty_hour(canvas, halves.map(|cell| metrics.rect(canvas.w, cell)));
                    continue;
                }
                for cell in halves {
                    let rect = metrics.rect(canvas.w, cell);
                    let is_preview = parts(&shown, cell) != parts(&ranges, cell);
                    draw_cell(canvas, rect, cell, [&shown, &fixed], is_preview);
                }
            }
        }

        let x = metrics.left + now % 1440.0 / 30.0 * slot_w;
        let (top, bottom) = (
            metrics.row_y(today) - 2.0,
            metrics.row_y(today) + metrics.row_h + 2.0,
        );
        let (halo, core) = now_marker_colors(is_dark());
        canvas.cr.set_line_cap(gtk::cairo::LineCap::Round);
        for ((r, g, b), width) in [(halo, 5.0), (core, 2.0)] {
            canvas.cr.set_source_rgb(r, g, b);
            canvas.line((x, top), (x, bottom), width);
        }

        let has_focus = self.area.has_focus();
        if has_focus {
            canvas.focus_ring(metrics.rect(canvas.w, self.cursor.get()).inset(-1.0), 4.0);
        }
        if let (None, Some(cell)) = (drag, self.hover.get()) {
            canvas.ink(PREVIEW_BORDER_ALPHA);
            canvas.outline(metrics.rect(canvas.w, cell), RADIUS, 1.5);
        }
        let Some(target) = self.target(has_focus) else {
            return;
        };
        let (cell, label) = match target {
            Target::Drag(drag) => (drag.current, drag.describe(&ranges)),
            Target::Hover(cell) | Target::Focus(cell) => {
                (cell, describe_cell(cell, &ranges, &fixed, false))
            }
        };
        let trigger = metrics.rect(canvas.w, cell);
        let visible = self.widget.hadjustment();
        let left = (visible.value() + 2.0).max(metrics.left);
        let right = (visible.value() + visible.page_size()).min(canvas.w) - 2.0;
        let within = Rect::new(left, 2.0, right - left, canvas.h - 4.0);
        canvas.callout(
            &self.callout,
            (target, &label),
            trigger,
            trigger.bottom() + 6.0,
            within,
        );
    }
}

fn draw_frame(canvas: &Canvas, rect: Rect) {
    canvas.ink(CELL_BORDER_ALPHA);
    canvas.outline(rect.inset(0.5), RADIUS, 1.0);
}

/// An hour with nothing selected: one frame with a light mark at the half hour,
/// which keeps a mostly empty week calm.
fn draw_empty_hour(canvas: &Canvas, [first, second]: [Rect; 2]) {
    draw_frame(
        canvas,
        Rect {
            w: second.right() - first.x,
            ..first
        },
    );
    let middle = (second.x - 1.0).round() + 0.5;
    canvas.ink(HALF_HOUR_MARK_ALPHA);
    canvas.line(
        (middle, first.y + first.h * 0.7),
        (middle, first.bottom() - 1.0),
        1.0,
    );
}

/// The part of a cell that a range takes up, which is always wide enough to be seen.
fn part_rect(rect: Rect, cell: GridCell, part: Range) -> Rect {
    let x = |minute: u32| rect.x + f64::from(minute - bounds(cell)[0]) / 30.0 * rect.w;
    let w = (x(part[1]) - x(part[0])).max(rect.w.min(2.5));
    Rect {
        x: x(part[0]).min(rect.right() - w),
        w,
        ..rect
    }
}

fn draw_cell(
    canvas: &Canvas,
    rect: Rect,
    cell: GridCell,
    [ranges, fixed]: [&Vec<Range>; 2],
    is_preview: bool,
) {
    let coverage = coverage(ranges, cell);
    if coverage == Coverage::Partial || (coverage == Coverage::Empty && !is_preview) {
        draw_frame(canvas, rect);
    }
    canvas.clipped(rect, RADIUS, || {
        canvas.color(&accent());
        for part in parts(ranges, cell) {
            canvas.fill(part_rect(rect, cell, part), 1.5);
        }
        // Hatching shows what is locked without relying on the color.
        canvas.ink(FILLED_CELL_STROKE_ALPHA);
        for part in parts(fixed, cell) {
            canvas.clipped(part_rect(rect, cell, part), 0.0, || {
                let mut x = rect.x - rect.h;
                while x < rect.right() + rect.h {
                    canvas.line((x, rect.bottom()), (x + rect.h, rect.y), 1.25);
                    x += 5.0;
                }
            });
        }
    });
    if is_preview {
        let is_full = coverage == Coverage::Full;
        canvas.ink(if is_full {
            PREVIEW_BORDER_ALPHA
        } else {
            ERASE_BORDER_ALPHA
        });
        canvas.dashed(DASHES, || canvas.outline(rect.inset(0.75), 2.5, 1.5));
    }
}

#[cfg(test)]
mod tests;

use super::*;
use crate::announce::capture_announcements;
use crate::util::tests::{pump_events, run_on_gtk_thread};
use crate::window::tests::test_ctx;
use adw::prelude::*;
use deepwork_core::testing::rows;

/// The minute of the week for "Tue 13:10".
fn minute(text: &str) -> u32 {
    let (day, time) = text.split_once(' ').unwrap();
    let day = DAY_NAMES.iter().position(|name| *name == day).unwrap();
    let (hour, minute) = time.split_once(':').unwrap();
    day as u32 * 1440 + hour.parse::<u32>().unwrap() * 60 + minute.parse::<u32>().unwrap()
}

/// The ranges for "Mon 09:05–09:20, Tue 13:10–14:45".
fn ranges(text: &str) -> Vec<Range> {
    let range = |text: &str| {
        let (start, end) = text.split_once('–').unwrap();
        [minute(start), minute(&format!("{} {end}", &start[..3]))]
    };
    text.split(", ")
        .filter(|text| !text.is_empty())
        .map(range)
        .collect()
}

fn written(ranges: &[Range]) -> String {
    let day = |range: &Range| DAY_NAMES[range[0] as usize / 1440];
    let written = ranges
        .iter()
        .map(|range| format!("{} {}", day(range), times(&[*range])));
    written.collect::<Vec<_>>().join(", ")
}

/// The cell that starts at "Mon 09:00".
fn cell(text: &str) -> GridCell {
    let slot = minute(text) as usize / 30;
    (slot / SLOTS_PER_DAY, slot % SLOTS_PER_DAY)
}

/// With normal text, and with text of twice the size.
type Size = (f64, f64);
const SIZES: [(Size, Size, f64); 2] = [
    ((28.0, 14.0), (16.0, 12.0), 520.0),
    ((56.0, 28.0), (32.0, 24.0), 640.0),
];

#[test]
fn finds_the_cell_at_the_pointer() {
    let [normal, large] = SIZES.map(|(day, hour, _)| Metrics::new(day, hour));
    assert_eq!((normal.left, normal.top, normal.row_h), (40.0, 20.0, 26.0));
    assert!(large.left > normal.left && large.row_y(7) > normal.row_y(7));
    for (day, hour, width) in SIZES {
        let metrics = Metrics::new(day, hour);
        for cell in (Drag {
            start: (0, 0),
            current: (6, 47),
            paint: true,
        })
        .cells()
        {
            let rect = metrics.rect(width, cell);
            let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            assert_eq!(metrics.cell_at(width, x, y), Some(cell));
            assert_eq!(metrics.nearest(width, x, y), cell);
        }
        // Outside there is only a nearest cell, for a drag that goes on there.
        let bottom = metrics.row_y(7);
        for (x, y, nearest) in [
            (metrics.left - 2.0, metrics.top + 5.0, (0, 0)),
            (metrics.left + 5.0, metrics.top - 2.0, (0, 0)),
            (width - 1.0, bottom + 2.0, (6, 47)),
            (width + 50.0, bottom + 50.0, (6, 47)),
        ] {
            assert_eq!(metrics.cell_at(width, x, y), None);
            assert_eq!(metrics.nearest(width, x, y), nearest);
        }
    }
    // Hours are a little further apart than their halves.
    let slot = normal.slot_width(520.0);
    for (col, gap) in [(18, 1.0), (19, 0.0)] {
        let x = normal.left + col as f64 * slot + gap;
        assert_eq!(
            normal.rect(520.0, (2, col)),
            Rect::new(x, normal.row_y(2), slot - 1.5, 26.0)
        );
    }
    assert_eq!(normal.rect(0.0, (6, 47)).w, 1.0);
}

#[test]
fn dragging_paints_or_erases_and_keeps_exact_times() {
    for [before, locked, drag, after, text] in rows(
        "Mon 09:05–09:20, Tue 13:10–14:45 | | paint Mon 11:00 to Mon 11:00 | Mon 09:05–09:20, Mon 11:00–11:30, Tue 13:10–14:45 | Paint: Mon 11:00–11:30
         Mon 09:05–10:15, Tue 13:10–13:25 | | erase Mon 09:30 to Mon 09:30 | Mon 09:05–09:30, Mon 10:00–10:15, Tue 13:10–13:25 | Erase: Mon 09:30–10:00
          | | paint Sun 23:30 to Sun 23:30 | Sun 23:30–24:00 | Paint: Sun 23:30–24:00
          | | paint Tue 09:00 to Mon 10:00 | Mon 09:00–10:30, Tue 09:00–10:30 | Paint: Mon–Tue 09:00–10:30
         Wed 09:00–18:00, Fri 08:00–17:00 | | erase Fri 16:30 to Wed 09:00 | Wed 17:00–18:00, Fri 08:00–09:00 | Erase: Wed–Fri 09:00–17:00
         # Locked times stay.
         Mon 09:00–12:00 | Mon 09:00–10:00 | erase Mon 09:00 to Mon 11:30 | Mon 09:00–10:00 | Erase: Mon 09:00–12:00
         Mon 09:05–09:20 | Mon 09:05–09:20 | erase Mon 09:00 to Mon 09:00 | Mon 09:05–09:20 | Erase: Mon 09:05–09:20
         Mon 09:05–09:30 | Mon 09:15–09:30 | erase Mon 09:00 to Mon 09:00 | Mon 09:15–09:30 | Erase: Mon 09:05–09:30
         # Exact times only change on their own.
         Mon 09:05–09:30 | | paint Mon 09:00 to Mon 09:00 | Mon 09:00–09:30 | Paint: Mon 09:00–09:30 (replaces 09:05–09:30)
         Mon 09:15–09:45 | | paint Mon 08:00 to Mon 09:00 | Mon 08:00–09:00, Mon 09:15–09:45 | Paint: Mon 08:00–09:30 · partial cells kept
         Mon 08:00–09:00, Mon 09:15–09:45 | | erase Mon 08:00 to Mon 09:30 | Mon 09:15–09:45 | Erase: Mon 08:00–10:00 · partial cells kept
         Mon 09:00–09:45 | Mon 09:05–09:20 | erase Mon 09:00 to Mon 09:30 | Mon 09:05–09:20, Mon 09:30–09:45 | Erase: Mon 09:00–10:00 · partial cells kept",
    ) {
        let (action, cells) = drag.split_once(' ').unwrap();
        let (start, current) = cells.split_once(" to ").unwrap();
        let drag = Drag { start: cell(start), current: cell(current), paint: action == "paint" };
        let before = ranges(before);
        assert_eq!(written(&drag.apply(&before, &ranges(locked))), after, "{drag:?}");
        assert_eq!(drag.describe(&before), text);
    }
}

#[test]
fn describes_cells_for_the_callout_and_for_screen_readers() {
    for [active, locked, at, callout, spoken] in rows(
        " | | Mon 09:00 | Mon 09:00–09:30 | Mon 09:00–09:30, inactive
         | | Sun 23:30 | Sun 23:30–24:00 | Sun 23:30–24:00, inactive
         Mon 09:00–09:30 | | Mon 09:00 | Mon 09:00–09:30 | Mon 09:00–09:30, active
         Fri 16:30–17:00 | Fri 16:30–17:00 | Fri 16:30 | Fri 16:30–17:00 (locked) | Fri 16:30–17:00, active, locked
         Mon 09:00–09:30 | Mon 09:15–09:30 | Mon 09:00 | Mon 09:00–09:30 (locked 09:15–09:30) | Mon 09:00–09:30, active, locked 09:15–09:30
         Mon 09:05–09:45 | | Mon 09:00 | Mon 09:05–09:30 | Mon 09:05–09:30, partial
         Mon 09:05–09:45 | | Mon 09:30 | Mon 09:30–09:45 | Mon 09:30–09:45, partial
         Mon 09:05–09:10, Mon 09:20–09:25 | | Mon 09:00 | Mon 09:05–09:10, 09:20–09:25 | Mon 09:05–09:10, 09:20–09:25, partial
         Mon 09:15–09:30 | Mon 09:15–09:30 | Mon 09:00 | Mon 09:15–09:30 (locked) | Mon 09:15–09:30, partial, locked
         Mon 09:05–09:30 | Mon 09:15–09:30 | Mon 09:00 | Mon 09:05–09:30 (locked 09:15–09:30) | Mon 09:05–09:30, partial, locked 09:15–09:30",
    ) {
        let describe = |is_spoken| describe_cell(cell(at), &ranges(active), &ranges(locked), is_spoken);
        assert_eq!(describe(false), callout);
        assert_eq!(describe(true), spoken);
    }
}

#[test]
fn even_a_minute_is_wide_enough_to_be_seen() {
    let rect = Rect::new(100.0, 0.0, 20.0, 26.0);
    let part = |start, end| {
        let part = part_rect(rect, (0, 18), [start, end]);
        assert!(part.x >= rect.x && part.right() <= rect.right() + 1e-6);
        (part.x, part.w)
    };
    assert_eq!(part(540, 570), (100.0, 20.0));
    assert_eq!(part(555, 570), (110.0, 10.0));
    for start in [540, 555, 569] {
        assert_eq!(part(start, start + 1).1, 2.5);
    }
}

#[test]
fn the_keyboard_can_change_the_schedule() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let grid = ScheduleGrid::new();
        ctx.window.set_content(Some(&grid.widget));
        ctx.window.present();
        pump_events();
        let told = Rc::new(RefCell::new(vec![]));
        grid.connect_changed(with!([told], move |ranges| told.borrow_mut().push(ranges)));
        grid.set_fixed(&ranges("Mon 01:05–01:20"));
        grid.set_ranges(&ranges("Mon 01:05–01:20, Mon 14:12–14:27"));
        for [keys, schedule, spoken] in rows(
            // The cursor stays within the week.
            "Up Left | Mon 01:05–01:20, Mon 14:12–14:27 | Mon 00:00–00:30, inactive
             Down Down End | Mon 01:05–01:20, Mon 14:12–14:27 | Wed 23:30–24:00, inactive
             Right Down Down Down Down Down | Mon 01:05–01:20, Mon 14:12–14:27 | Sun 23:30–24:00, inactive
             Up Up Up Up Up Up Shift+Home | Mon 01:05–01:20, Mon 14:12–14:27 | Mon 00:00–00:30, inactive
             # Shift paints from an empty cell, and erases from any other.
             Right Shift+Right Shift+Right | Mon 00:30–01:00, Mon 01:05–01:20, Mon 01:30–02:00, Mon 14:12–14:27 | Mon 01:30–02:00, active
             Left Left Shift+Right Shift+Right | Mon 01:05–01:20, Mon 14:12–14:27 | Mon 01:30–02:00, inactive
             space Shift+Down | Mon 01:05–01:20, Mon 01:30–02:00, Mon 14:12–14:27, Tue 01:30–02:00 | Tue 01:30–02:00, active
             Return Shift+Up | Mon 01:05–01:20, Mon 14:12–14:27 | Mon 01:30–02:00, inactive
             KP_Enter | Mon 01:05–01:20, Mon 01:30–02:00, Mon 14:12–14:27 | Mon 01:30–02:00, active
             Left space | Mon 01:05–01:20, Mon 01:30–02:00, Mon 14:12–14:27 | Mon 01:05–01:20, partial, locked, cannot remove",
        ) {
            told.borrow_mut().clear();
            let before = grid.ranges();
            let heard = capture_announcements(|| {
                for key in keys.split(' ') {
                    let name = key.trim_start_matches("Shift+");
                    assert!(grid.press(Key::from_name(name).unwrap(), name != key), "{key}");
                }
            });
            assert_eq!(written(&grid.ranges()), schedule, "{keys}");
            assert_eq!(heard.last().unwrap().message, spoken, "{keys}");
            assert_eq!(heard.last().unwrap().priority, Priority::Medium);
            // The page hears of changes, and only of those.
            let told = told.borrow();
            assert_eq!(told.last().unwrap_or(&before), &grid.ranges(), "{keys}");
            assert!(told.is_empty() || told[0] != before, "{keys}");
        }
        assert!(!grid.press(Key::a, false));
        ctx.window.close();
    });
}

#[test]
fn replacing_an_exact_time_can_be_undone() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let grid = ScheduleGrid::new();
        let page = crate::util::vbox(0).build();
        page.append(&grid.widget);
        ctx.window.set_content(Some(&page));
        ctx.window.present();
        let restored = Rc::new(RefCell::new(vec![]));
        let restore = with!([restored], move |ranges| restored.borrow_mut().push(ranges));
        grid.offer_undo(&ctx, restore);
        let before = ranges("Mon 00:05–00:30");
        grid.set_ranges(&before);
        let undo = || grid.undo.borrow().upgrade();
        // Another cell, then the exact time.
        grid.press(Key::Down, false);
        grid.press(Key::space, false);
        assert!(undo().is_none());
        grid.press(Key::Up, false);
        grid.press(Key::space, false);
        assert_eq!(written(&grid.ranges()), "Tue 00:00–00:30");
        let toast = undo().unwrap();
        assert_eq!(toast.title().as_deref(), Some("Updated exact time span"));
        assert_eq!(toast.button_label().unwrap(), "Undo");
        let heard = capture_announcements(|| toast.emit_by_name::<()>("button-clicked", &[]));
        assert_eq!(heard[0].message, "Restored previous schedule");
        assert_eq!(
            *restored.borrow(),
            [ranges("Mon 00:05–00:30, Tue 00:00–00:30")]
        );
        ctx.window.close();
    });
}

#[test]
fn the_callout_follows_the_drag_then_the_pointer_then_the_focus() {
    run_on_gtk_thread(|| {
        let grid = ScheduleGrid::new();
        let (wed, fri) = (cell("Wed 09:00"), cell("Fri 10:00"));
        grid.cursor.set(wed);
        assert_eq!(grid.target(false), None);
        assert_eq!(grid.target(true), Some(Target::Focus(wed)));
        grid.hover.set(Some(fri));
        assert_eq!(grid.target(true), Some(Target::Hover(fri)));
        let drag = Drag {
            start: (0, 18),
            current: (0, 20),
            paint: true,
        };
        grid.drag.set(Some(drag));
        assert_eq!(grid.target(true), Some(Target::Drag(drag)));
        grid.drag.set(None);

        // The callout above Wednesday covers the row before it.
        grid.area.allocate(520, 300, -1, None);
        let at = |cell| {
            let rect = grid.metrics.get().rect(520.0, cell);
            (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
        };
        let (x, y) = at(wed);
        grid.point_at(x, y);
        assert_eq!(grid.hover.get(), Some(wed));
        let show = |cell| {
            let item = grid.metrics.get().rect(520.0, cell);
            let callout = Rect::new(item.x - 50.0, item.y - 30.0, 110.0, 24.0);
            grid.callout
                .borrow_mut()
                .set_visible(Target::Hover(cell), callout, item);
        };
        let (tue_early, tue) = (cell("Tue 07:30"), cell("Tue 09:00"));
        show(wed);
        for (x, y) in [(x, y - 15.0), at(tue_early)] {
            grid.point_at(x, y);
            assert_eq!(grid.hover.get(), Some(wed));
        }
        let far = at(cell("Tue 02:30"));
        grid.point_at(far.0, far.1);
        assert_eq!(grid.hover.get(), Some(cell("Tue 02:30")));
        // Not after Escape, and not during a drag.
        for is_dragging in [false, true] {
            grid.hover.set(Some(wed));
            show(wed);
            grid.drag.set(is_dragging.then_some(drag));
            assert!(is_dragging || grid.callout.borrow_mut().dismiss());
            let (x, y) = at(tue);
            grid.point_at(x, y);
            assert_eq!(grid.hover.get(), Some(tue));
        }
    });
}

#[test]
fn a_narrow_window_scrolls_to_the_cursor() {
    run_on_gtk_thread(|| {
        let grid = ScheduleGrid::new();
        let window = gtk::Window::builder()
            .child(&grid.widget)
            .default_width(300)
            .build();
        window.present();
        crate::util::tests::wait_for(|| grid.widget.hadjustment().page_size() > 0.0);
        let view = grid.widget.hadjustment();
        let last = view.upper() - view.page_size();
        assert!(last > 0.0);
        let is_visible = || {
            let cell = grid
                .metrics
                .get()
                .rect(view.upper(), grid.cursor.get())
                .inset(-2.0);
            let right = cell.right().min(view.upper());
            cell.x >= view.value() - 1e-6 && right <= view.value() + view.page_size() + 1e-6
        };
        for (key, end) in [(Key::Right, last), (Key::Left, 0.0)] {
            // Nothing moves while the cell is in view.
            let start = view.value();
            for _ in 0..3 {
                grid.press(key, false);
            }
            assert_eq!(view.value(), start);
            for _ in 0..50 {
                grid.press(key, false);
                assert!(is_visible(), "{:?} at {}", grid.cursor.get(), view.value());
            }
            assert_eq!(view.value(), end);
        }
        for (key, end) in [(Key::End, last), (Key::Home, 0.0)] {
            grid.press(key, false);
            assert_eq!(view.value(), end);
        }
        window.close();
    });
}

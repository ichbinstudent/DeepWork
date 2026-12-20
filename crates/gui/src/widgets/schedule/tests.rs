use super::*;

#[test]
fn roundtrip() {
    let ranges = vec![[540, 1020], [1440 + 540, 1440 + 1020], [10_050, 10_080]];
    assert_eq!(ranges_from_slots(&slots_from_ranges(&ranges)), ranges);
}

#[test]
fn cell_at_matches_100_and_200_percent_metrics() {
    let m100 = GridMetrics::from_label_extents(28.0, 14.0, 16.0, 12.0);
    assert_eq!(m100.left, 40.0);
    assert_eq!(m100.top, 20.0);
    assert_eq!(m100.row_h, 26.0);
    let total_w = 520.0;
    let cw = m100.cell_width(total_w);
    // Row 2 (Wed), col 18 (09:00)
    let x = m100.left + 18.5 * cw;
    let y = m100.top + 2.0 * (m100.row_h + m100.gap) + m100.row_h / 2.0;
    assert_eq!(m100.cell_at(total_w, x, y), (2, 18));

    // Simulated 200% text scale extents
    let m200 = GridMetrics::from_label_extents(56.0, 28.0, 32.0, 24.0);
    assert!(m200.left > m100.left);
    assert!(m200.top > m100.top);
    assert!(m200.row_h > m100.row_h);
    assert!(m200.content_height() > m100.content_height());
    let total_w2 = 640.0;
    let cw2 = m200.cell_width(total_w2);
    // Row 6 (Sun), col 47 (23:30)
    let x2 = m200.left + 47.5 * cw2;
    let y2 = m200.top + 6.0 * (m200.row_h + m200.gap) + m200.row_h / 2.0;
    assert_eq!(m200.cell_at(total_w2, x2, y2), (6, 47));
}

#[test]
fn cursor_movement_clamps_to_grid_bounds() {
    assert_eq!(move_cursor((0, 0), -1, 0), (0, 0));
    assert_eq!(move_cursor((0, 0), 0, -1), (0, 0));
    assert_eq!(move_cursor((0, 0), 1, 1), (1, 1));
    assert_eq!(
        move_cursor((6, SLOTS_PER_DAY - 1), 1, 0),
        (6, SLOTS_PER_DAY - 1)
    );
    assert_eq!(
        move_cursor((6, SLOTS_PER_DAY - 1), 0, 1),
        (6, SLOTS_PER_DAY - 1)
    );
    assert_eq!(move_cursor((3, 18), -1, 2), (2, 20));
}

#[test]
fn toggle_slot_flips_unlocked_and_preserves_locked() {
    let mut slots = [false; SLOTS];
    let mut fixed = [false; SLOTS];
    let pos = (0, 18); // Mon 09:00–09:30

    assert!(toggle_slot(&mut slots, &fixed, pos));
    assert!(slots[slot_index(0, 18)]);
    assert!(toggle_slot(&mut slots, &fixed, pos));
    assert!(!slots[slot_index(0, 18)]);

    // Locked slot cannot be toggled off.
    fixed[slot_index(0, 18)] = true;
    slots[slot_index(0, 18)] = true;
    assert!(!toggle_slot(&mut slots, &fixed, pos));
    assert!(slots[slot_index(0, 18)]);
}

#[test]
fn shift_range_toggling_extends_and_preserves_locked_slots() {
    let mut slots = [false; SLOTS];
    let fixed = slots_from_ranges(&[[570, 600]]); // Mon 09:30–10:00 locked
    slots[slot_index(0, 19)] = true;

    // Start on Mon 09:00 (inactive) and Shift+Right twice to paint 09:00–10:30.
    let (cursor, anchor, changed) = apply_shift_move(&mut slots, &fixed, (0, 18), None, 0, 1);
    assert_eq!(cursor, (0, 19));
    assert_eq!(
        anchor,
        ShiftAnchor {
            pos: (0, 18),
            paint: true
        }
    );
    assert!(changed);
    let (cursor, _anchor, changed) =
        apply_shift_move(&mut slots, &fixed, cursor, Some(anchor), 0, 1);
    assert_eq!(cursor, (0, 20));
    assert!(changed);
    assert_eq!(ranges_from_slots(&slots), vec![[540, 630]]);

    // Now start an erase Shift-range from Mon 09:00 (active) across 09:00–10:30:
    // unlocked 09:00–09:30 and 10:00–10:30 are removed, locked 09:30–10:00 stays.
    let (cursor, anchor, changed) = apply_shift_move(&mut slots, &fixed, (0, 18), None, 0, 1);
    assert_eq!(
        anchor,
        ShiftAnchor {
            pos: (0, 18),
            paint: false
        }
    );
    assert!(changed);
    let (cursor, _, changed) = apply_shift_move(&mut slots, &fixed, cursor, Some(anchor), 0, 1);
    assert_eq!(cursor, (0, 20));
    assert!(changed);
    assert_eq!(ranges_from_slots(&slots), vec![[570, 600]]);
}

#[test]
fn drag_erase_preserves_locked_slots() {
    let fixed = slots_from_ranges(&[[540, 600]]); // Mon 09:00–10:00 locked
    let mut slots = slots_from_ranges(&[[540, 720]]); // Mon 09:00–12:00 active
    let changed = apply_rect(&mut slots, &fixed, (0, 18), (0, 23), false);
    assert!(changed);
    assert_eq!(ranges_from_slots(&slots), vec![[540, 600]]);
}

#[test]
fn normalized_ranges_roundtrip_through_slots() {
    let raw = vec![
        [1440 + 600, 1440 + 720],
        [540, 660],
        [600, 780],
        [10_050, 10_080],
    ];
    let normalized = deepwork_core::model::normalize_schedule(&raw);
    assert_eq!(
        ranges_from_slots(&slots_from_ranges(&normalized)),
        normalized
    );
    assert_eq!(
        normalized,
        vec![[540, 780], [1440 + 600, 1440 + 720], [10_050, 10_080]]
    );
}

#[test]
fn slot_descriptions_include_day_time_state_and_lock() {
    assert_eq!(describe_slot(0, 18, true, false), "Mon 09:00–09:30, active");
    assert_eq!(
        describe_slot(0, 18, false, false),
        "Mon 09:00–09:30, inactive"
    );
    assert_eq!(
        describe_slot(4, 33, true, true),
        "Fri 16:30–17:00, active, locked"
    );
    assert_eq!(
        grid_accessible_label(&[[540, 1020]]),
        "Weekly schedule: Mon 09:00–17:00"
    );
}

#[test]
fn cell_at_in_grid_returns_none_outside_grid_cells() {
    let m = GridMetrics::from_label_extents(28.0, 14.0, 16.0, 12.0);
    let total_w = 520.0;
    let cw = m.cell_width(total_w);
    // In day label margin
    assert_eq!(m.cell_at_in_grid(total_w, m.left - 2.0, m.top + 5.0), None);
    // Above hour header
    assert_eq!(m.cell_at_in_grid(total_w, m.left + cw, m.top - 2.0), None);
    // Below Sunday row
    let bottom = m.top + 7.0 * (m.row_h + m.gap);
    assert_eq!(m.cell_at_in_grid(total_w, m.left + cw, bottom + 2.0), None);
    // Valid cell (Wed 09:00)
    assert_eq!(
        m.cell_at_in_grid(
            total_w,
            m.left + 18.5 * cw,
            m.top + 2.0 * (m.row_h + m.gap) + m.row_h / 2.0
        ),
        Some((2, 18))
    );
}

#[test]
fn hover_and_drag_readouts_format_days_times_and_mode() {
    assert_eq!(format_hover_readout((2, 18)), "Wed 09:00–09:30");
    assert_eq!(format_hover_readout((6, 47)), "Sun 23:30–24:00");

    // Single-day paint drag
    assert_eq!(
        format_drag_readout((0, 18), (0, 22), true),
        "Paint: Mon 09:00–11:30"
    );
    // Multi-day erase drag in reverse direction
    assert_eq!(
        format_drag_readout((4, 33), (2, 18), false),
        "Erase: Wed–Fri 09:00–17:00"
    );
    // Single-cell drag
    assert_eq!(
        format_drag_readout((1, 20), (1, 20), true),
        "Paint: Tue 10:00–10:30"
    );
}

#[test]
fn horizontal_scroll_keeps_focused_cell_and_outline_in_viewport() {
    let m = GridMetrics::from_label_extents(28.0, 14.0, 16.0, 12.0);
    let total_w = 520.0; // left = 40.0, cw = 10.0
    let page_size = 280.0; // narrow 320px window viewport
    let max_scroll = total_w - page_size; // 240.0
    let cw = m.cell_width(total_w);
    let outline_pad = 1.0 + FOCUS_RING_WIDTH / 2.0;

    // No-op when cursor and its 2px focus outline are already inside the viewport.
    assert_eq!(
        horizontal_scroll_for_col(m, total_w, 10, 0.0, page_size),
        0.0
    );
    assert_eq!(
        horizontal_scroll_for_col(m, total_w, 20, 100.0, page_size),
        100.0
    );

    // Moving right past the viewport right edge scrolls just enough to include the 2px outline.
    let col_right = 25;
    let fx_right = m.left + col_right as f64 * cw;
    let fw = (cw - 1.5).max(1.0);
    let scroll_right = horizontal_scroll_for_col(m, total_w, col_right, 0.0, page_size);
    assert!(scroll_right > 0.0);
    assert!(fx_right + fw + outline_pad <= scroll_right + page_size + 1e-6);
    assert!(fx_right - outline_pad >= scroll_right - 1e-6);

    // Moving left past the viewport left edge scrolls back to show the cell and its 2px outline.
    let col_left = 15;
    let fx_left = m.left + col_left as f64 * cw;
    let scroll_left = horizontal_scroll_for_col(m, total_w, col_left, 200.0, page_size);
    assert!(scroll_left < 200.0);
    assert!(fx_left - outline_pad >= scroll_left - 1e-6);
    assert!(fx_left + fw + outline_pad <= scroll_left + page_size + 1e-6);

    // End (last column) scrolls to the right edge.
    assert_eq!(
        horizontal_scroll_for_col(m, total_w, SLOTS_PER_DAY - 1, 0.0, page_size),
        max_scroll
    );

    // Home (first column) scrolls to the left edge (showing day labels and col 0).
    assert_eq!(
        horizontal_scroll_for_col(m, total_w, 0, max_scroll, page_size),
        0.0
    );

    // No scrolling when the entire canvas fits inside the viewport.
    assert_eq!(
        horizontal_scroll_for_col(m, total_w, SLOTS_PER_DAY - 1, 0.0, 600.0),
        0.0
    );
}

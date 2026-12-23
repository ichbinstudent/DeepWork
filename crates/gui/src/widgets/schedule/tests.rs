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
    assert_eq!(
        describe_slot(0, 18, &[[540, 570]], &[]),
        "Mon 09:00–09:30, active"
    );
    assert_eq!(describe_slot(0, 18, &[], &[]), "Mon 09:00–09:30, inactive");
    let fri_1630 = 4 * 1440 + 33 * SLOT_MIN;
    assert_eq!(
        describe_slot(
            4,
            33,
            &[[fri_1630, fri_1630 + 30]],
            &[[fri_1630, fri_1630 + 30]]
        ),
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
    assert_eq!(format_hover_readout((2, 18), &[], &[]), "Wed 09:00–09:30");
    assert_eq!(format_hover_readout((6, 47), &[], &[]), "Sun 23:30–24:00");

    // Single-day paint drag
    assert_eq!(
        format_drag_readout((0, 18), (0, 22), true, &[]),
        "Paint: Mon 09:00–11:30"
    );
    // Multi-day erase drag in reverse direction
    assert_eq!(
        format_drag_readout((4, 33), (2, 18), false, &[]),
        "Erase: Wed–Fri 09:00–17:00"
    );
    // Single-cell drag
    assert_eq!(
        format_drag_readout((1, 20), (1, 20), true, &[]),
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

#[test]
fn schedule_callout_shows_focus_cursor_when_no_drag_or_hover() {
    let cursor = (2, 18); // Wed 09:00–09:30
    assert_eq!(
        resolve_schedule_callout(None, None, false, cursor, &[], &[]),
        None
    );

    let (target, label, anchor) =
        resolve_schedule_callout(None, None, true, cursor, &[], &[]).expect("focus callout");
    assert_eq!(target, ScheduleCalloutTarget::Focus(cursor));
    assert_eq!(label, "Wed 09:00–09:30");
    assert_eq!(anchor, cursor);

    // Hover takes priority over keyboard focus.
    let hover = (4, 20);
    let (target, label, anchor) =
        resolve_schedule_callout(None, Some(hover), true, cursor, &[], &[]).expect("hover callout");
    assert_eq!(target, ScheduleCalloutTarget::Hover(hover));
    assert_eq!(label, "Fri 10:00–10:30");
    assert_eq!(anchor, hover);

    // Active drag takes priority over both hover and focus.
    let (target, label, anchor) = resolve_schedule_callout(
        Some(((0, 18), (0, 20), true)),
        Some(hover),
        true,
        cursor,
        &[],
        &[],
    )
    .expect("drag callout");
    assert_eq!(target, ScheduleCalloutTarget::Drag((0, 18), (0, 20), true));
    assert_eq!(label, "Paint: Mon 09:00–10:30");
    assert_eq!(anchor, (0, 20));
}

#[test]
fn schedule_hover_retains_cell_over_bridge_and_callout_until_dismissed() {
    let cell = (2, 18);
    let adjacent_row_cell = (1, 18);
    let mut callout: CalloutState<ScheduleCalloutTarget> = CalloutState::default();
    let trigger = CalloutRect::new(220.0, 76.0, 10.0, 26.0);
    let pill = CalloutRect::new(170.0, 46.0, 110.0, 24.0);
    callout.set_visible(ScheduleCalloutTarget::Hover(cell), pill, trigger);

    // Pointer crossing the 6px gap above the cell stays on `cell` instead of switching to row 1.
    assert_eq!(
        resolve_schedule_hover(
            Some(cell),
            false,
            &callout,
            Some(adjacent_row_cell),
            225.0,
            73.0
        ),
        Some(cell)
    );
    // Pointer on the callout pill itself stays on `cell` even though the pill covers row 1.
    assert_eq!(
        resolve_schedule_hover(Some(cell), false, &callout, Some((1, 15)), 190.0, 56.0),
        Some(cell)
    );
    // Pointer outside the pill and bridge switches to the hit-tested cell.
    assert_eq!(
        resolve_schedule_hover(Some(cell), false, &callout, Some((1, 5)), 90.0, 56.0),
        Some((1, 5))
    );
    // Focus-only callout (when hover is None) does not block hover from starting.
    assert_eq!(
        resolve_schedule_hover(None, false, &callout, Some((1, 15)), 190.0, 56.0),
        Some((1, 15))
    );
    // Escape dismisses the callout and stops retaining pointer over the old pill area.
    assert!(callout.dismiss());
    assert!(!callout.should_show(ScheduleCalloutTarget::Hover(cell)));
    assert_eq!(
        resolve_schedule_hover(Some(cell), false, &callout, Some((1, 15)), 190.0, 56.0),
        Some((1, 15))
    );
    // Moving to a new target resets dismissal.
    callout.on_target_changed(Some(ScheduleCalloutTarget::Hover((1, 15))));
    assert!(callout.should_show(ScheduleCalloutTarget::Hover((1, 15))));
    assert!(callout.should_show(ScheduleCalloutTarget::Hover(cell)));
}

#[test]
fn painting_grid_cells_preserves_untouched_sub_30_minute_ranges() {
    // Mon 09:05–09:20 and Tue 13:10–14:45
    let mut ranges = vec![[545, 560], [1440 + 790, 1440 + 885]];
    let fixed: Vec<[u32; 2]> = vec![];

    // Paint Mon 11:00–11:30 (row 0, col 22)
    let changed = apply_rect_ranges(&mut ranges, &fixed, (0, 22), (0, 22), true);
    assert!(changed);
    assert_eq!(
        ranges,
        vec![[545, 560], [660, 690], [1440 + 790, 1440 + 885]]
    );

    // Paint via Space/Enter toggle on Wed 08:00–08:30 (row 2, col 16)
    assert!(toggle_slot_ranges(&mut ranges, &fixed, (2, 16)));
    assert_eq!(
        ranges,
        vec![
            [545, 560],
            [660, 690],
            [1440 + 790, 1440 + 885],
            [2 * 1440 + 480, 2 * 1440 + 510],
        ]
    );
}

#[test]
fn erasing_grid_cells_preserves_untouched_and_partial_sub_30_minute_ranges() {
    // Mon 09:05–10:15 (spans cols 18, 19, 20) and Tue 13:10–13:25
    let mut ranges = vec![[545, 615], [1440 + 790, 1440 + 805]];
    let fixed: Vec<[u32; 2]> = vec![];

    // Erase Mon 09:30–10:00 (row 0, col 19) -> splits Mon into 09:05–09:30 and 10:00–10:15,
    // leaving Tue 13:10–13:25 untouched.
    assert!(toggle_slot_ranges(&mut ranges, &fixed, (0, 19)));
    assert_eq!(
        ranges,
        vec![[545, 570], [600, 615], [1440 + 790, 1440 + 805]]
    );
}

#[test]
fn erasing_cell_overlapping_locked_sub_30_minute_range_keeps_locked_minutes() {
    // Mon 09:05–09:20 is locked; Mon 09:00–09:45 is active:
    // col 18 (09:00–09:30) is full, col 19 (09:30–10:00) is partial (09:30–09:45).
    let fixed = vec![[545, 560]];
    let mut ranges = vec![[540, 585]];

    // Multi-cell drag-erase across cols 18..=19 removes unlocked minutes from full col 18
    // (keeping locked 09:05–09:20) while preserving partial col 19 (09:30–09:45).
    assert!(apply_rect_ranges(
        &mut ranges,
        &fixed,
        (0, 18),
        (0, 19),
        false
    ));
    assert_eq!(ranges, vec![[545, 560], [570, 585]]);

    // Explicitly toggling partial col 19 removes 09:30–09:45.
    assert!(toggle_slot_ranges(&mut ranges, &fixed, (0, 19)));
    assert_eq!(ranges, vec![[545, 560]]);

    // Toggling col 18 again is a no-op because only locked minutes remain.
    assert!(!toggle_slot_ranges(&mut ranges, &fixed, (0, 18)));
    assert_eq!(ranges, vec![[545, 560]]);
}

#[test]
fn shift_move_ranges_preserves_untouched_and_locked_sub_30_minute_ranges() {
    // Locked Mon 09:35–09:50 (partial col 19); active also has untouched Mon 14:12–14:27.
    let fixed = vec![[575, 590]];
    let mut ranges = vec![[575, 590], [852, 867]];

    // Start on Mon 09:00 (empty col 18) and Shift+Right twice across 09:00–10:30:
    // empty cols 18 and 20 are painted while partial col 19 (09:35–09:50) is preserved.
    let (cursor, anchor, changed) =
        apply_shift_move_ranges(&mut ranges, &fixed, (0, 18), None, 0, 1);
    assert_eq!(cursor, (0, 19));
    assert_eq!(
        anchor,
        ShiftAnchor {
            pos: (0, 18),
            paint: true
        }
    );
    assert!(changed);
    let (cursor, _, changed) =
        apply_shift_move_ranges(&mut ranges, &fixed, cursor, Some(anchor), 0, 1);
    assert_eq!(cursor, (0, 20));
    assert!(changed);
    assert_eq!(ranges, vec![[540, 570], [575, 590], [600, 630], [852, 867]]);

    // Now Shift+Right erase from Mon 09:00 across 09:00–10:30:
    // full cols 18 and 20 are removed, partial locked 09:35–09:50 and untouched 14:12–14:27 stay.
    let (cursor, anchor, changed) =
        apply_shift_move_ranges(&mut ranges, &fixed, (0, 18), None, 0, 1);
    assert_eq!(
        anchor,
        ShiftAnchor {
            pos: (0, 18),
            paint: false
        }
    );
    assert!(changed);
    let (cursor, _, changed) =
        apply_shift_move_ranges(&mut ranges, &fixed, cursor, Some(anchor), 0, 1);
    assert_eq!(cursor, (0, 20));
    assert!(changed);
    assert_eq!(ranges, vec![[575, 590], [852, 867]]);
}

#[test]
fn cell_rect_applies_hour_gap_and_row_y_offsets() {
    let m = GridMetrics::from_label_extents(28.0, 14.0, 16.0, 12.0);
    let total_w = 520.0; // left = 40.0, cw = 10.0
    let cw = m.cell_width(total_w);

    for row in 0..7 {
        let expected_y = m.top + row as f64 * (m.row_h + m.gap);
        assert_eq!(m.row_y(row), expected_y);
    }

    // Even columns include the +1px hour-boundary offset.
    let (even_x, even_y, even_w, even_h) = m.cell_rect(total_w, 2, 18);
    assert_eq!(even_x, m.left + 18.0 * cw + 1.0);
    assert_eq!(even_y, m.row_y(2));
    assert_eq!(even_w, cw - 1.5);
    assert_eq!(even_h, m.row_h);

    // Odd columns sit directly on their half-hour boundary without the +1px offset.
    let (odd_x, odd_y, odd_w, odd_h) = m.cell_rect(total_w, 2, 19);
    assert_eq!(odd_x, m.left + 19.0 * cw);
    assert_eq!(odd_y, m.row_y(2));
    assert_eq!(odd_w, cw - 1.5);
    assert_eq!(odd_h, m.row_h);
}

#[test]
fn cell_rect_clamps_width_for_narrow_allocations() {
    let m = GridMetrics::from_label_extents(28.0, 14.0, 16.0, 12.0);
    for total_w in [0.0, m.left, m.left + 24.0, m.left + 96.0] {
        let (_, _, even_w, even_h) = m.cell_rect(total_w, 0, 0);
        let (_, _, odd_w, odd_h) = m.cell_rect(total_w, 6, 47);
        assert_eq!(even_w, 1.0);
        assert_eq!(odd_w, 1.0);
        assert_eq!(even_h, m.row_h);
        assert_eq!(odd_h, m.row_h);
    }
}

#[test]
fn cell_rect_agrees_with_cell_at_in_grid_and_horizontal_scroll() {
    let cases = [
        (
            GridMetrics::from_label_extents(28.0, 14.0, 16.0, 12.0),
            520.0,
        ),
        (
            GridMetrics::from_label_extents(56.0, 28.0, 32.0, 24.0),
            640.0,
        ),
    ];

    for (m, total_w) in cases {
        for row in 0..7 {
            for col in 0..SLOTS_PER_DAY {
                let (x, y, w, h) = m.cell_rect(total_w, row, col);
                let center_x = x + w / 2.0;
                let center_y = y + h / 2.0;
                assert_eq!(
                    m.cell_at_in_grid(total_w, center_x, center_y),
                    Some((row, col))
                );
            }
        }
    }

    // Verify horizontal_scroll_for_col keeps cell_rect + focus outline inside the viewport
    // for both even and odd columns when scrolling right and left.
    let m = GridMetrics::from_label_extents(28.0, 14.0, 16.0, 12.0);
    let total_w = 520.0;
    let page_size = 280.0;
    let outline_pad = 1.0 + FOCUS_RING_WIDTH / 2.0;

    for col in [24, 25] {
        let (fx, _, fw, _) = m.cell_rect(total_w, 0, col);
        let scroll = horizontal_scroll_for_col(m, total_w, col, 0.0, page_size);
        assert!(fx - outline_pad >= scroll - 1e-6);
        assert!(fx + fw + outline_pad <= scroll + page_size + 1e-6);
    }

    for col in [14, 15] {
        let (fx, _, fw, _) = m.cell_rect(total_w, 0, col);
        let scroll = horizontal_scroll_for_col(m, total_w, col, 200.0, page_size);
        assert!(fx - outline_pad >= scroll - 1e-6);
        assert!(fx + fw + outline_pad <= scroll + page_size + 1e-6);
    }
}

#[test]
fn sub_cell_interval_clipping_and_proportional_span_geometry() {
    // Mon 09:15–09:45 spans the right half of col 18 and the left half of col 19.
    let ranges = vec![[555, 585]];
    assert_eq!(cell_intervals(&ranges, 0, 17), Vec::<[u32; 2]>::new());
    assert_eq!(cell_coverage(&ranges, 0, 17), CellCoverage::Empty);

    let col18 = cell_intervals(&ranges, 0, 18);
    assert_eq!(col18, vec![[555, 570]]);
    assert_eq!(
        cell_coverage_from_intervals(&col18, 0, 18),
        CellCoverage::Partial
    );
    let (x18, w18) = sub_interval_span(100.0, 20.0, 540, col18[0]);
    assert!((x18 - 110.0).abs() < 1e-6);
    assert!((w18 - 10.0).abs() < 1e-6);

    let col19 = cell_intervals(&ranges, 0, 19);
    assert_eq!(col19, vec![[570, 585]]);
    assert_eq!(
        cell_coverage_from_intervals(&col19, 0, 19),
        CellCoverage::Partial
    );
    let (x19, w19) = sub_interval_span(120.0, 20.0, 570, col19[0]);
    assert!((x19 - 120.0).abs() < 1e-6);
    assert!((w19 - 10.0).abs() < 1e-6);

    // Very short 1-minute intervals render with at least MIN_SUB_INTERVAL_WIDTH
    // and stay strictly within [cell_x, cell_x + cell_w].
    for iv in [[540, 541], [555, 556], [569, 570]] {
        let (sx, sw) = sub_interval_span(100.0, 12.0, 540, iv);
        assert!(sw >= MIN_SUB_INTERVAL_WIDTH - 1e-6);
        assert!(sx >= 100.0 - 1e-6);
        assert!(sx + sw <= 112.0 + 1e-6);
    }

    // Multiple sub-intervals in a single 30-minute cell stay sorted and distinct.
    let multi = vec![[560, 565], [545, 550]];
    assert_eq!(cell_intervals(&multi, 0, 18), vec![[545, 550], [560, 565]]);
    assert_eq!(cell_coverage(&multi, 0, 18), CellCoverage::Partial);
}

#[test]
fn partial_cell_callouts_and_screen_reader_readouts() {
    // Mon 09:05–09:30 unlocked partial cell.
    let ranges = vec![[545, 570]];
    assert_eq!(
        format_hover_readout((0, 18), &ranges, &[]),
        "Mon 09:05–09:30"
    );
    assert_eq!(
        describe_slot(0, 18, &ranges, &[]),
        "Mon 09:05–09:30, partial"
    );
    let (_, focus_label, _) =
        resolve_schedule_callout(None, None, true, (0, 18), &ranges, &[]).expect("focus callout");
    assert_eq!(focus_label, "Mon 09:05–09:30");

    // Mon 09:15–09:30 locked inside full 09:00–09:30 active cell.
    let full_ranges = vec![[540, 570]];
    let locked_right_half = vec![[555, 570]];
    assert_eq!(
        format_hover_readout((0, 18), &full_ranges, &locked_right_half),
        "Mon 09:00–09:30 (locked 09:15–09:30)"
    );
    assert_eq!(
        describe_slot(0, 18, &full_ranges, &locked_right_half),
        "Mon 09:00–09:30, active, locked 09:15–09:30"
    );

    // Mon 09:15–09:30 active and fully locked.
    assert_eq!(
        format_hover_readout((0, 18), &locked_right_half, &locked_right_half),
        "Mon 09:15–09:30 (locked)"
    );
    assert_eq!(
        describe_slot(0, 18, &locked_right_half, &locked_right_half),
        "Mon 09:15–09:30, partial, locked"
    );

    // Mon 09:05–09:30 active with 09:15–09:30 locked.
    assert_eq!(
        format_hover_readout((0, 18), &ranges, &locked_right_half),
        "Mon 09:05–09:30 (locked 09:15–09:30)"
    );
    assert_eq!(
        describe_slot(0, 18, &ranges, &locked_right_half),
        "Mon 09:05–09:30, partial, locked 09:15–09:30"
    );

    // Single-cell erase drag on a partial cell shows exact span; multi-cell drag notes kept partials.
    assert_eq!(
        format_drag_readout((0, 18), (0, 18), false, &ranges),
        "Erase: Mon 09:05–09:30"
    );
    assert_eq!(
        format_drag_readout((0, 16), (0, 18), true, &ranges),
        "Paint: Mon 08:00–09:30 · partial cells kept"
    );
}

#[test]
fn multi_cell_drag_preserves_partial_cells_for_paint_and_erase() {
    // Mon 09:15–09:45 (col 18 partial 09:15–09:30, col 19 partial 09:30–09:45).
    let mut ranges = vec![[555, 585]];
    let fixed: Vec<[u32; 2]> = vec![];

    // Drag-paint Mon 08:00–09:30 (cols 16..=18): paints empty cols 16–17 and preserves col 18.
    let before = ranges.clone();
    assert!(apply_rect_ranges(
        &mut ranges,
        &fixed,
        (0, 16),
        (0, 18),
        true
    ));
    assert_eq!(ranges, vec![[480, 540], [555, 585]]);
    assert!(!edit_modified_partial_boundary(&before, &ranges));

    // Drag-erase Mon 08:00–10:00 (cols 16..=19): erases full cols 16–17 and preserves partial cols 18–19.
    let before = ranges.clone();
    assert!(apply_rect_ranges(
        &mut ranges,
        &fixed,
        (0, 16),
        (0, 19),
        false
    ));
    assert_eq!(ranges, vec![[555, 585]]);
    assert!(!edit_modified_partial_boundary(&before, &ranges));
}

#[test]
fn single_cell_toggle_on_partial_cell_triggers_undo_and_retains_locked_sub_range() {
    // Mon 09:05–09:30 active, with 09:15–09:30 locked.
    let fixed = vec![[555, 570]];
    let mut ranges = vec![[545, 570]];

    // Explicit single-cell toggle removes unlocked 09:05–09:15, retains locked 09:15–09:30,
    // and flags that a partial boundary was modified so an Undo toast is offered.
    let before = ranges.clone();
    assert!(toggle_slot_ranges(&mut ranges, &fixed, (0, 18)));
    assert_eq!(ranges, vec![[555, 570]]);
    assert!(edit_modified_partial_boundary(&before, &ranges));

    // Restoring `before` merged with `fixed` recovers exact prior ranges while keeping locks.
    let mut restored = before.clone();
    restored.extend(fixed.iter().copied());
    let restored = normalize_schedule(&restored);
    assert_eq!(restored, vec![[545, 570]]);

    // Toggling an unrelated empty cell does not flag partial-boundary modification.
    let before_paint = ranges.clone();
    assert!(toggle_slot_ranges(&mut ranges, &fixed, (0, 16)));
    assert!(!edit_modified_partial_boundary(&before_paint, &ranges));
}

#[test]
fn visible_callout_x_bounds_keeps_callout_inside_scrolled_viewport() {
    let m = GridMetrics::from_label_extents(28.0, 14.0, 16.0, 12.0);
    let total_w = 520.0; // m.left = 40.0
    let page_size = 280.0;
    let box_w = 130.0;
    let box_h = 24.0;

    // Unallocated / zero page_size falls back to full canvas bounds.
    assert_eq!(
        visible_callout_x_bounds(m.left, total_w, 0.0, 0.0),
        (m.left, total_w - 2.0)
    );

    // Unscrolled: callout near the right edge of the 280px viewport clamps inside [40, 278].
    let (min_x, max_x) = visible_callout_x_bounds(m.left, total_w, 0.0, page_size);
    assert_eq!((min_x, max_x), (m.left, 278.0));
    let (cx, _) = clamp_callout_rect(260.0, 40.0, 80.0, box_w, box_h, min_x, max_x, 2.0, 200.0);
    assert!(cx >= 0.0 && cx + box_w <= page_size);

    // Mid-scroll (scroll_value = 120, viewport = [120, 400]):
    // callout near left edge and right edge of visible viewport stays inside [122, 398].
    let scroll_mid = 120.0;
    let (min_x, max_x) = visible_callout_x_bounds(m.left, total_w, scroll_mid, page_size);
    assert_eq!((min_x, max_x), (122.0, 398.0));
    let (cx_left, _) =
        clamp_callout_rect(130.0, 40.0, 80.0, box_w, box_h, min_x, max_x, 2.0, 200.0);
    assert!(cx_left >= scroll_mid && cx_left + box_w <= scroll_mid + page_size);
    let (cx_right, _) =
        clamp_callout_rect(390.0, 40.0, 80.0, box_w, box_h, min_x, max_x, 2.0, 200.0);
    assert!(cx_right >= scroll_mid && cx_right + box_w <= scroll_mid + page_size);

    // Fully scrolled right (scroll_value = 240, viewport = [240, 520]):
    let scroll_right = 240.0;
    let (min_x, max_x) = visible_callout_x_bounds(m.left, total_w, scroll_right, page_size);
    assert_eq!((min_x, max_x), (242.0, 518.0));
    let (cx, _) = clamp_callout_rect(510.0, 40.0, 80.0, box_w, box_h, min_x, max_x, 2.0, 200.0);
    assert!(cx >= scroll_right && cx + box_w <= scroll_right + page_size);

    // Viewport wider than canvas keeps [m.left, total_w - 2.0].
    assert_eq!(
        visible_callout_x_bounds(m.left, total_w, 0.0, 700.0),
        (m.left, total_w - 2.0)
    );
}

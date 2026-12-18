use super::*;

#[test]
fn roundtrip() {
    let ranges = vec![[540, 1020], [1440 + 540, 1440 + 1020], [10_050, 10_080]];
    assert_eq!(ranges_from_slots(&slots_from_ranges(&ranges)), ranges);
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

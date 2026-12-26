use super::*;

#[test]
fn minutes_in_a_row_are_one_time() {
    let mut times = vec![];
    for minute in [540, 540, 541, 542, 542, 600, 601] {
        add_minute(&mut times, minute);
    }
    assert_eq!(times, [[540, 543], [600, 602]]);
    // The clock went back, and closes the gap.
    for minute in (543..=600).chain([541, 60]) {
        add_minute(&mut times, minute);
    }
    assert_eq!(times, [[60, 61], [540, 602]]);
    // The day ends.
    for minute in [1439, 1440, u32::MAX] {
        add_minute(&mut times, minute);
    }
    assert_eq!(times, [[60, 61], [540, 602], [1439, 1440]]);
}

#[test]
fn times_are_put_in_order() {
    let mut times = vec![[600, 660], [540, 570]];
    add_times(&mut times, &[[570, 580], [650, 9999], [700, 650], [20, 20]]);
    assert_eq!(times, [[540, 580], [600, 1440]]);
}

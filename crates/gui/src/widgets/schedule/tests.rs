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

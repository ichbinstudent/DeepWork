use super::*;
use gdk::SurfaceEdge as Edge;

#[test]
fn only_the_rim_of_the_window_resizes_it() {
    let at = |x, y| edge_at(x, y, 400.0, 300.0);
    assert_eq!(at(200.0, 150.0), None);
    assert_eq!(at(GRIP, 150.0), None);
    assert_eq!(at(200.0, 300.0 - GRIP), None);

    assert_eq!(at(1.0, 150.0), Some(Edge::West));
    assert_eq!(at(399.0, 150.0), Some(Edge::East));
    assert_eq!(at(200.0, 1.0), Some(Edge::North));
    assert_eq!(at(200.0, 299.0), Some(Edge::South));
}

#[test]
fn corners_reach_along_both_of_their_edges() {
    let at = |x, y| edge_at(x, y, 400.0, 300.0);
    assert_eq!(at(1.0, 1.0), Some(Edge::NorthWest));
    assert_eq!(at(12.0, 1.0), Some(Edge::NorthWest));
    assert_eq!(at(1.0, 12.0), Some(Edge::NorthWest));
    assert_eq!(at(399.0, 12.0), Some(Edge::NorthEast));
    assert_eq!(at(12.0, 299.0), Some(Edge::SouthWest));
    assert_eq!(at(390.0, 299.0), Some(Edge::SouthEast));
    // Near a corner, but not on the rim: that's content.
    assert_eq!(at(12.0, 12.0), None);
}

#[test]
fn points_outside_the_window_have_no_edge() {
    let at = |x, y| edge_at(x, y, 400.0, 300.0);
    assert_eq!(at(-1.0, 150.0), None);
    assert_eq!(at(401.0, 150.0), None);
    assert_eq!(at(200.0, -1.0), None);
    assert_eq!(at(200.0, 301.0), None);
}

#[test]
fn every_edge_has_its_own_cursor() {
    let edges = [
        Edge::NorthWest,
        Edge::North,
        Edge::NorthEast,
        Edge::West,
        Edge::East,
        Edge::SouthWest,
        Edge::South,
        Edge::SouthEast,
    ];
    let names: std::collections::HashSet<_> = edges.into_iter().map(cursor_name).collect();
    assert_eq!(names.len(), edges.len());
}

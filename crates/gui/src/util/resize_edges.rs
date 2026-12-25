//! Edge and corner resize grips inside a window's own bounds.
//!
//! GTK's grips sit in the invisible margin that comes with its window shadow.
//! DeepWork's windows have neither, so this gives them grips along the inside
//! of their edges instead.

use gtk::prelude::*;
use gtk::{PropagationPhase, gdk};

/// How far from the edge a grip reaches, in pixels.
const GRIP: f64 = 5.0;
/// How far from a corner an edge resizes both ways.
const CORNER: f64 = 16.0;

/// The edge or corner to resize for a pointer at `(x, y)` in a window of
/// `width` × `height`.
pub(super) fn edge_at(x: f64, y: f64, width: f64, height: f64) -> Option<gdk::SurfaceEdge> {
    use gdk::SurfaceEdge as Edge;
    if x < 0.0 || y < 0.0 || x > width || y > height {
        return None;
    }
    let on_edge = x < GRIP || y < GRIP || x > width - GRIP || y > height - GRIP;
    if !on_edge {
        return None;
    }
    let (left, right) = (x < CORNER, x > width - CORNER);
    let (top, bottom) = (y < CORNER, y > height - CORNER);
    Some(match (top, bottom, left, right) {
        (true, _, true, _) => Edge::NorthWest,
        (true, _, _, true) => Edge::NorthEast,
        (_, true, true, _) => Edge::SouthWest,
        (_, true, _, true) => Edge::SouthEast,
        (true, ..) => Edge::North,
        (_, true, ..) => Edge::South,
        (_, _, true, _) => Edge::West,
        _ => Edge::East,
    })
}

fn cursor_name(edge: gdk::SurfaceEdge) -> &'static str {
    use gdk::SurfaceEdge as Edge;
    match edge {
        Edge::NorthWest => "nw-resize",
        Edge::North => "n-resize",
        Edge::NorthEast => "ne-resize",
        Edge::West => "w-resize",
        Edge::SouthWest => "sw-resize",
        Edge::South => "s-resize",
        Edge::SouthEast => "se-resize",
        _ => "e-resize",
    }
}

fn window_edge_at(window: &gtk::Window, x: f64, y: f64) -> Option<gdk::SurfaceEdge> {
    if !window.is_resizable() || window.is_maximized() || window.is_fullscreen() {
        return None;
    }
    edge_at(x, y, f64::from(window.width()), f64::from(window.height()))
}

/// Let the user resize `window` by dragging its edges and corners.
pub(super) fn add_resize_edges(window: &gtk::Window) {
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(PropagationPhase::Capture);
    let win = window.downgrade();
    motion.connect_motion(move |_, x, y| {
        if let Some(win) = win.upgrade() {
            win.set_cursor_from_name(window_edge_at(&win, x, y).map(cursor_name));
        }
    });
    let win = window.downgrade();
    motion.connect_leave(move |_| {
        if let Some(win) = win.upgrade() {
            win.set_cursor(None);
        }
    });
    window.add_controller(motion);

    let press = gtk::GestureClick::builder()
        .button(gdk::BUTTON_PRIMARY)
        .propagation_phase(PropagationPhase::Capture)
        .build();
    let win = window.downgrade();
    press.connect_pressed(move |gesture, _, x, y| {
        let Some(win) = win.upgrade() else { return };
        let Some(edge) = window_edge_at(&win, x, y) else {
            gesture.set_state(gtk::EventSequenceState::Denied);
            return;
        };
        let Some(toplevel) = win.surface().and_downcast::<gdk::Toplevel>() else {
            return;
        };
        gesture.set_state(gtk::EventSequenceState::Claimed);
        toplevel.begin_resize(
            edge,
            gesture.device().as_ref(),
            gdk::BUTTON_PRIMARY as i32,
            x,
            y,
            gesture.current_event_time(),
        );
        // The window system takes the pointer from here.
        gesture.reset();
    });
    window.add_controller(press);
}

#[cfg(test)]
mod tests;

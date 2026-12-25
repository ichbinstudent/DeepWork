use super::*;
use crate::util::tests::run_on_gtk_thread;

#[test]
fn describes_the_progress_in_every_mode() {
    use RingMode::{Break, Focus, Frozen, Idle};
    for (mode, fraction, time, expected) in [
        (
            Focus,
            0.65,
            "18:00",
            ("Focus session progress", 65, "65 percent, 18:00 remaining"),
        ),
        (
            Break,
            0.4,
            "02:00",
            ("Break progress", 40, "40 percent, 02:00 remaining"),
        ),
        (
            Frozen,
            1.0,
            "05:00",
            ("Computer frozen", 100, "Locked, 05:00 remaining"),
        ),
        (
            Idle,
            0.0,
            "1h 20m",
            ("Focus time today", 0, "1h 20m focused today"),
        ),
    ] {
        let (label, percent, text) = describe(mode, fraction, time);
        assert_eq!((label, percent, text.as_str()), expected);
    }
    for (fraction, percent) in [
        (-0.5, 0),
        (0.004, 0),
        (0.005, 1),
        (0.654, 65),
        (0.655, 66),
        (1.5, 100),
        (f64::NAN, 0),
        (f64::INFINITY, 0),
    ] {
        assert_eq!(describe(Focus, fraction, "").1, percent, "{fraction}");
    }
}

#[test]
fn the_ring_fits_around_its_label() {
    // Small labels, and a diagonal of 250 px with 31 px on each side.
    for (w, h, expected) in [(40, 20, 176), (-10, -5, 176), (200, 150, 312)] {
        assert_eq!(diameter(w, h, 176), expected);
    }
}

#[test]
fn a_bar_replaces_a_ring_that_is_too_large() {
    let max = Some(COMPACT_MAX_DIAMETER);
    for (diameter, max, is_bar, expected) in [
        (400, None, false, false),
        (400, None, true, false),
        (176, max, false, false),
        (216, max, false, false),
        (217, max, false, true),
        (216, max, true, true),
        (201, max, true, true),
        (200, max, true, false),
    ] {
        assert_eq!(
            needs_bar(diameter, max, is_bar),
            expected,
            "{diameter} {max:?} {is_bar}"
        );
    }
}

#[test]
fn the_ring_becomes_a_bar_and_a_ring_again() {
    run_on_gtk_thread(|| {
        let ring = Ring::new(176);
        ring.set(
            0.65,
            RingColor::Accent,
            "18:00",
            "REMAINING",
            RingMode::Focus,
        );
        for (max, is_bar) in [(None, false), (Some(120), true), (None, false)] {
            ring.set_max_diameter(max);
            assert_eq!(ring.is_bar.get(), is_bar);
            assert_eq!(ring.area.accessible_role(), AccessibleRole::ProgressBar);
            let (w, h) = (ring.area.content_width(), ring.area.content_height());
            assert!(if is_bar {
                (w, h) == (0, 22)
            } else {
                w >= 176 && h == w
            });
            for label in [&ring.time, &ring.caption] {
                assert_eq!(label.accessible_role(), AccessibleRole::Presentation);
                assert_eq!(label.wrap_mode(), WrapMode::WordChar);
                assert_eq!(label.wraps(), is_bar);
            }
        }
    });
}

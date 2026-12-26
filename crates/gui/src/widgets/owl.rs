//! The face of the coach: an owl that looks as the session goes.

use std::cell::{Cell, RefCell};
use std::f64::consts::{PI, TAU};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::coach::CoachMood;
use gtk::{AccessibleRole, Align, gdk, glib};

use super::{Canvas, accent, connect_theme_redraw, set_draw};

/// The owl is drawn on a square with sides of this length, and scaled then.
const SIDE: f64 = 100.0;
const EYES: [f64; 2] = [32.0, 68.0];
const EYE_Y: f64 = 42.0;
const EYE_RADIUS: f64 = 15.0;
const EYES_SHUT: Duration = Duration::from_millis(140);
/// Seconds between two blinks. The same time in between would look mechanical.
const BLINKS: [u64; 4] = [4, 6, 3, 7];

type Color = (f64, f64, f64);
const WHITE: Color = (1.0, 1.0, 1.0);
const INK: Color = (0.13, 0.12, 0.18);
const ORANGE: Color = (0.98, 0.66, 0.2);

fn mix(color: Color, other: Color, part: f64) -> Color {
    let mix = |a: f64, b: f64| a + (b - a) * part;
    (
        mix(color.0, other.0),
        mix(color.1, other.1),
        mix(color.2, other.2),
    )
}

/// How the owl looks. It says nothing that isn't in the text next to it.
#[derive(Clone)]
pub struct Owl {
    pub area: gtk::DrawingArea,
    mood: Rc<Cell<CoachMood>>,
}

impl Owl {
    pub fn new(size: i32) -> Self {
        let area = gtk::DrawingArea::builder()
            .accessible_role(AccessibleRole::Presentation)
            .width_request(size)
            .height_request(size)
            .halign(Align::Center)
            .valign(Align::Center)
            .can_target(false)
            .build();
        crate::a11y::hide_from_screen_reader(&area);
        connect_theme_redraw(&area);
        let mood = Rc::new(Cell::new(CoachMood::default()));
        let blinks = Rc::new(Cell::new(false));
        set_draw(
            &area,
            with!([mood, blinks], move |canvas| {
                draw(canvas, mood.get(), blinks.get());
            }),
        );
        blink_while_shown(&area, &blinks);
        Self { area, mood }
    }

    pub fn set(&self, mood: CoachMood) {
        if self.mood.replace(mood) != mood {
            self.area.queue_draw();
        }
    }

    #[cfg(test)]
    pub fn mood(&self) -> CoachMood {
        self.mood.get()
    }
}

/// Shuts the eyes from time to time, unless the user doesn't want animations.
fn blink_while_shown(area: &gtk::DrawingArea, blinks: &Rc<Cell<bool>>) {
    let blinking: Rc<RefCell<Option<glib::JoinHandle<()>>>> = Rc::default();
    area.connect_map(with!([blinks, blinking], move |area| {
        let area = area.downgrade();
        let task = glib::spawn_future_local(with!([blinks], async move {
            for pause in BLINKS.into_iter().cycle() {
                glib::timeout_future_seconds(pause as u32).await;
                let Some(area) = area.upgrade() else { return };
                if !area.settings().is_gtk_enable_animations() {
                    continue;
                }
                blinks.set(true);
                area.queue_draw();
                glib::timeout_future(EYES_SHUT).await;
                blinks.set(false);
                area.queue_draw();
            }
        }));
        blinking.replace(Some(task));
    }));
    area.connect_unmap(with!([blinks], move |_| {
        blinks.set(false);
        if let Some(task) = blinking.take() {
            task.abort();
        }
    }));
}

fn draw(canvas: &Canvas, mood: CoachMood, blinks: bool) {
    let cr = canvas.cr;
    let size = canvas.w.min(canvas.h);
    cr.translate((canvas.w - size) / 2.0, (canvas.h - size) / 2.0);
    cr.scale(size / SIDE, size / SIDE);
    if mood == CoachMood::Asking {
        // It tilts its head.
        cr.translate(50.0, 60.0);
        cr.rotate(0.12);
        cr.translate(-50.0, -60.0);
    }
    let set = |(r, g, b): Color| cr.set_source_rgb(r, g, b);
    let fill = |color| {
        set(color);
        let _ = cr.fill();
    };
    let oval = |x: f64, y: f64, rx: f64, ry: f64| {
        let _ = cr.save();
        cr.translate(x, y);
        cr.scale(rx, ry);
        cr.new_path();
        cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
        let _ = cr.restore();
    };

    let accent: gdk::RGBA = accent();
    let accent = (
        accent.red().into(),
        accent.green().into(),
        accent.blue().into(),
    );
    let body = mix(accent, INK, 0.12);
    let wing = mix(accent, INK, 0.38);
    let light = mix(accent, WHITE, 0.72);

    for x in [39.0, 61.0] {
        oval(x, 95.0, 7.0, 4.0);
        fill(ORANGE);
    }
    // The body with the two tufts.
    cr.move_to(17.0, 7.0);
    cr.curve_to(26.0, 17.0, 39.0, 18.0, 50.0, 18.0);
    cr.curve_to(61.0, 18.0, 74.0, 17.0, 83.0, 7.0);
    cr.curve_to(91.0, 22.0, 93.0, 44.0, 91.0, 60.0);
    cr.curve_to(88.0, 84.0, 71.0, 95.0, 50.0, 95.0);
    cr.curve_to(29.0, 95.0, 12.0, 84.0, 9.0, 60.0);
    cr.curve_to(7.0, 44.0, 9.0, 22.0, 17.0, 7.0);
    fill(body);

    oval(50.0, 78.0, 24.0, 15.0);
    fill(light);
    set(mix(light, accent, 0.45));
    cr.set_line_width(1.8);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    for (x, y) in [
        (41.0, 74.0),
        (50.0, 74.0),
        (59.0, 74.0),
        (45.5, 82.0),
        (54.5, 82.0),
    ] {
        cr.new_sub_path();
        cr.arc(x, y, 2.8, 0.15 * PI, 0.85 * PI);
        let _ = cr.stroke();
    }

    for (x, lean) in [(13.0, 0.18), (87.0, -0.18)] {
        let _ = cr.save();
        cr.translate(x, 66.0);
        // It waves when it wants to know something.
        cr.rotate(if mood == CoachMood::Asking && x > 50.0 {
            -2.2
        } else {
            lean
        });
        if mood == CoachMood::Asking && x > 50.0 {
            cr.translate(0.0, 10.0);
        }
        oval(0.0, 0.0, 7.0, 18.0);
        fill(wing);
        let _ = cr.restore();
    }

    for x in EYES {
        oval(x, EYE_Y, EYE_RADIUS + 4.0, EYE_RADIUS + 4.0);
        fill(light);
    }
    let is_shut = blinks || mood == CoachMood::Asleep;
    for x in EYES {
        if is_shut {
            set(INK);
            cr.set_line_width(2.6);
            cr.new_sub_path();
            cr.arc(x, EYE_Y - 3.0, 10.0, 0.18 * PI, 0.82 * PI);
            let _ = cr.stroke();
        } else {
            draw_eye(canvas, x, mood, light);
        }
    }

    cr.move_to(44.5, 51.0);
    cr.curve_to(47.0, 48.0, 53.0, 48.0, 55.5, 51.0);
    cr.curve_to(55.0, 56.0, 52.0, 60.0, 50.0, 62.0);
    cr.curve_to(48.0, 60.0, 45.0, 56.0, 44.5, 51.0);
    fill(ORANGE);

    if mood == CoachMood::Happy {
        for x in [17.5, 82.5] {
            oval(x, 57.0, 5.0, 3.2);
            cr.set_source_rgba(0.96, 0.45, 0.5, 0.55);
            let _ = cr.fill();
        }
    }
    if mood == CoachMood::Asleep {
        set(mix(accent, WHITE, 0.25));
        cr.set_line_width(2.4);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        for (x, y, z) in [(80.0, 9.0, 6.0), (90.0, 0.0, 8.0)] {
            cr.move_to(x, y + 1.5);
            cr.line_to(x + z, y + 1.5);
            cr.line_to(x, y + z + 1.5);
            cr.line_to(x + z, y + z + 1.5);
            let _ = cr.stroke();
        }
    }
}

fn draw_eye(canvas: &Canvas, x: f64, mood: CoachMood, lid: Color) {
    let cr = canvas.cr;
    let is_left = x < 50.0;
    let disc = |x: f64, y: f64, radius: f64, (r, g, b): Color| {
        cr.new_path();
        cr.arc(x, y, radius, 0.0, TAU);
        cr.set_source_rgb(r, g, b);
        let _ = cr.fill();
    };
    let _ = cr.save();
    cr.new_path();
    cr.arc(x, EYE_Y, EYE_RADIUS, 0.0, TAU);
    cr.clip();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    let _ = cr.paint();
    let inwards = if is_left { 1.0 } else { -1.0 };
    let (dx, dy, pupil) = match mood {
        CoachMood::Happy => (2.0 * inwards, -1.0, 8.5),
        // Over the user's shoulder.
        CoachMood::Watching | CoachMood::Asleep => (4.0, 2.5, 7.5),
        CoachMood::Concerned => (2.0 * inwards, 2.0, 6.5),
        CoachMood::Asking => (2.0 * inwards, -2.5, 8.5),
    };
    disc(x + dx, EYE_Y + dy, pupil, INK);
    disc(x + dx + 2.6, EYE_Y + dy - 2.8, 2.4, WHITE);
    match mood {
        // The cheeks push the lower lids up.
        CoachMood::Happy => disc(x, EYE_Y + 30.0, 20.0, lid),
        // Worried lids: higher in the middle.
        CoachMood::Concerned => {
            let (outer, inner) = (x - EYE_RADIUS * inwards, x + EYE_RADIUS * inwards);
            cr.move_to(outer - inwards, EYE_Y - 1.0);
            cr.line_to(inner + inwards, EYE_Y - 12.0);
            cr.line_to(inner + inwards, EYE_Y - 20.0);
            cr.line_to(outer - inwards, EYE_Y - 20.0);
            cr.close_path();
            cr.set_source_rgb(lid.0, lid.1, lid.2);
            let _ = cr.fill();
        }
        _ => {}
    }
    let _ = cr.restore();
}

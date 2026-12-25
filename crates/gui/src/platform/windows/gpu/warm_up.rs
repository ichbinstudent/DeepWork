//! Draws each effect of the app once, right after the window opens.
//!
//! The driver builds a small program the first time an effect is drawn with a
//! certain kind of edge. That takes 0.1 to 0.6 seconds each and holds up the
//! app; Windows forgets part of it with every new version of DeepWork.
//! Without this, the start dialog stood still when it opened, and again when
//! the block started. Nothing of it is visible: the spot is a few pixels
//! large and nearly transparent.

use glib::ControlFlow;
use std::cell::Cell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{Align, gdk, glib, graphene, gsk};

/// Less than one step of a colour, but not so little that GTK leaves it out.
const FAINT: gdk::RGBA = gdk::RGBA::new(0.5, 0.5, 0.5, 0.005);
const SIZE: f32 = 16.0;

type Effect = fn(&gtk::Snapshot);

/// One per frame, so that clicks get through in between. The first frame has
/// none: the window should show up soon.
const EFFECTS: [Effect; 5] = [
    |s| {
        // A dialog that fades in: drawn into a picture first.
        rounded(s, |s| {
            s.push_opacity(0.5);
            rounded(s, |s| {
                s.append_color(&FAINT, &whole());
                border(s);
            });
            shadow(s);
            s.pop();
        });
    },
    |s| rounded(s, shadow),
    |s| rounded(s, border),
    |s| rounded(s, gradient),
    gradient,
];

fn whole() -> graphene::Rect {
    graphene::Rect::new(0.0, 0.0, SIZE, SIZE)
}

fn rounded(s: &gtk::Snapshot, draw: impl FnOnce(&gtk::Snapshot)) {
    s.push_rounded_clip(&gsk::RoundedRect::from_rect(whole(), SIZE / 2.0));
    draw(s);
    s.pop();
}

fn shadow(s: &gtk::Snapshot) {
    let shape = gsk::RoundedRect::from_rect(whole().inset_r(4.0, 4.0), 2.0);
    s.append_outset_shadow(&shape, &FAINT, 0.0, 1.0, 1.0, 3.0);
}

fn border(s: &gtk::Snapshot) {
    let shape = gsk::RoundedRect::from_rect(whole(), 2.0);
    s.append_border(&shape, &[1.0; 4], &[FAINT; 4]);
}

fn gradient(s: &gtk::Snapshot) {
    let clear = gdk::RGBA::new(0.5, 0.5, 0.5, 0.0);
    s.append_linear_gradient(
        &whole(),
        &graphene::Point::new(0.0, 0.0),
        &graphene::Point::new(SIZE, SIZE),
        &[
            gsk::ColorStop::new(0.0, FAINT),
            gsk::ColorStop::new(1.0, clear),
        ],
    );
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct WarmUp {
        pub step: Cell<usize>,
        pub drawn: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WarmUp {
        const NAME: &'static str = "DeepWorkWarmUp";
        type Type = super::WarmUp;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for WarmUp {}

    impl WidgetImpl for WarmUp {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(effect) = self.step.get().checked_sub(1).and_then(|i| EFFECTS.get(i)) {
                effect(snapshot);
            }
            self.drawn.set(true);
        }
    }
}

glib::wrapper! {
    pub struct WarmUp(ObjectSubclass<imp::WarmUp>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub(super) fn add_to(content: &impl IsA<gtk::Widget>) -> gtk::Widget {
    let spot: WarmUp = glib::Object::builder()
        .property("halign", Align::Center)
        .property("valign", Align::Start)
        .property("width-request", SIZE as i32)
        .property("height-request", SIZE as i32)
        .property("can-target", false)
        .property("accessible-role", gtk::AccessibleRole::Presentation)
        .build();
    let overlay = gtk::Overlay::builder().child(content).build();
    overlay.add_overlay(&spot);
    let holder = overlay.downgrade();
    spot.add_tick_callback(move |spot, _| {
        let imp::WarmUp { step, drawn } = spot.imp();
        if !drawn.take() {
            return ControlFlow::Continue;
        }
        step.set(step.get() + 1);
        spot.queue_draw();
        if step.get() <= EFFECTS.len() {
            return ControlFlow::Continue;
        }
        let (holder, spot) = (holder.clone(), spot.clone());
        glib::idle_add_local_once(move || {
            if let Some(overlay) = holder.upgrade() {
                overlay.remove_overlay(&spot);
            }
        });
        ControlFlow::Break
    });
    overlay.upcast()
}

//! The coach talking: the owl, and what it says in a speech bubble.

use adw::prelude::*;
use deepwork_core::coach::{CoachMood, CoachWords};
use deepwork_core::protocol::Event;
use gtk::Align;

use crate::a11y;
use crate::util::{hbox, vbox, wrap_label};
use crate::widgets::owl::Owl;
use crate::widgets::{connect_theme_redraw, set_draw};

/// What the coach has to say to someone who may be busy with something else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    pub words: CoachWords,
    /// The session is over, and there is a review of it.
    pub has_review: bool,
}

impl News {
    /// What the coach says in an event of the service.
    pub fn of(event: &Event) -> Option<Self> {
        let mood = match event.kind.as_str() {
            "coach_ambient_drift" | "coach_high_switching" | "coach_hard_block" => {
                CoachMood::Concerned
            }
            "coach_break" => CoachMood::Watching,
            "coach_welcome_back" | "coach_last_minutes" => CoachMood::Happy,
            "coach_session_ended" => {
                let goal = event.body.split_once('|').map_or("", |(_, goal)| goal);
                let words = CoachWords {
                    mood: CoachMood::Happy,
                    line: format!("That's it for “{goal}”."),
                    tip: Some("Let's have a look at how it went.".into()),
                };
                return Some(Self {
                    words,
                    has_review: true,
                });
            }
            _ => return None,
        };
        // The goal is on the screen anyway.
        let tip = event.body.split(" Your goal: ").next().unwrap_or_default();
        let words = CoachWords {
            mood,
            line: event.title.clone(),
            tip: Some(tip.to_string()).filter(|tip| !tip.is_empty()),
        };
        Some(Self {
            words,
            has_review: false,
        })
    }
}

/// The owl, and next to it a bubble with a tail that points to it.
pub fn speech(owl: &Owl, bubble: &gtk::Box, spacing: i32) -> gtk::Box {
    let tail = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .valign(Align::Center)
        .margin_start(spacing)
        .width_request(10)
        .height_request(14)
        .css_classes(["coach-tail"])
        .build();
    a11y::hide_from_screen_reader(&tail);
    connect_theme_redraw(&tail);
    set_draw(&tail, |canvas| {
        let (cr, w, h) = (canvas.cr, canvas.w, canvas.h);
        // The color of the bubble can be translucent.
        let color = canvas.area.color();
        let [r, g, b, a] = [color.red(), color.green(), color.blue(), color.alpha()];
        cr.set_source_rgba(r.into(), g.into(), b.into(), a.into());
        cr.move_to(w, 0.0);
        cr.curve_to(w * 0.7, h * 0.25, w * 0.4, h * 0.35, 0.0, h * 0.35);
        cr.curve_to(w * 0.4, h * 0.6, w * 0.8, h * 0.85, w, h);
        let _ = cr.fill();
    });
    let speech = hbox(0).build();
    append!(speech; owl.area, tail, bubble);
    speech
}

pub struct Talk {
    pub widget: gtk::Box,
    pub owl: Owl,
    /// A heading.
    pub line: gtk::Label,
    pub tip: gtk::Label,
}

impl Talk {
    pub fn new(owl_size: i32, class: &str) -> Self {
        let owl = Owl::new(owl_size);
        owl.area.set_valign(Align::End);
        let line = a11y::heading_label("", 2, class);
        line.set_wrap(true);
        line.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        line.set_xalign(0.0);
        let tip = wrap_label("")
            .css_classes(["muted-text"])
            .visible(false)
            .build();
        let bubble = vbox(4)
            .hexpand(true)
            .valign(Align::Center)
            .css_classes(["coach-bubble"])
            .build();
        append!(bubble; line, tip);
        Self {
            widget: speech(&owl, &bubble, 6),
            owl,
            line,
            tip,
        }
    }

    pub fn say(&self, words: &CoachWords) {
        self.owl.set(words.mood);
        self.line.set_label(&words.line);
        let tip = words.tip.as_deref();
        self.tip.set_visible(tip.is_some());
        self.tip.set_label(tip.unwrap_or_default());
    }
}

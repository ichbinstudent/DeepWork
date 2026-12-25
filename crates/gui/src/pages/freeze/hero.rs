//! What the Freeze page says at its top.

use adw::prelude::*;
use deepwork_core::protocol::Capabilities;
use deepwork_core::{format_clock, format_time};
use gtk::{AccessibleAnnouncementPriority as Priority, Align, Justification};

use super::state::DESCRIPTION;
use crate::a11y;
use crate::util::{decorative_icon, vbox};
use crate::window::Ctx;

pub(super) struct HeroSection {
    pub(super) root: gtk::Box,
    title: gtk::Label,
    description: gtk::Label,
    countdown: gtk::Label,
}

impl HeroSection {
    pub(super) fn new() -> Self {
        let icon = decorative_icon("dw-snowflake-symbolic");
        icon.set_pixel_size(64);
        icon.set_halign(Align::Center);
        let title = a11y::heading_label("Freeze", 1, "title-1");
        let label = |class| gtk::Label::builder().css_classes([class]).build();
        let (description, countdown) = (label("muted-text"), label("duration-big"));
        countdown.set_visible(false);
        let root = vbox(10).margin_top(12).margin_bottom(6).build();
        root.append(&icon);
        for label in [&title, &description, &countdown] {
            label.set_wrap(true);
            label.set_justify(Justification::Center);
            label.set_halign(Align::Center);
            root.append(label);
        }
        Self {
            root,
            title,
            description,
            countdown,
        }
    }

    pub(super) fn update(&self, ctx: &Ctx, caps: &Capabilities, frozen_until: f64, now: f64) {
        self.description.set_label(&if caps.freeze {
            DESCRIPTION.to_string()
        } else {
            format!("Freeze isn't available on {} yet.", caps.os)
        });
        let is_frozen = frozen_until > now;
        self.countdown.set_visible(is_frozen);
        let (title, state, news) = if is_frozen {
            self.countdown.set_label(&format_clock(frozen_until - now));
            let until = format_time(frozen_until);
            let title = format!("Frozen until {until}");
            let news = format!("{title}. Your computer stays locked.");
            (title, format!("frozen:{until}"), news)
        } else {
            ("Freeze".into(), "not_frozen".into(), "Freeze ended.".into())
        };
        self.title.set_label(&title);
        // The Focus page says the same.
        ctx.announce_change("freeze_state", &state, Some(&news), Priority::Medium);
    }
}

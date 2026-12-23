//! Hero section and active-freeze announcements for the Freeze page.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::Capabilities;
use deepwork_core::{format_clock, format_time};

use crate::a11y;
use crate::util::decorative_icon;
use crate::window::Ctx;

use super::state::DESCRIPTION;

pub(super) struct HeroSection {
    pub(super) root: gtk::Box,
    title: gtk::Label,
    desc: gtk::Label,
    countdown: gtk::Label,
}

impl HeroSection {
    pub(super) fn new() -> Self {
        let icon = decorative_icon("weather-snow-symbolic");
        icon.set_pixel_size(64);
        icon.set_halign(gtk::Align::Center);
        let title = a11y::heading_label("Freeze", 1, "title-1");
        title.set_wrap(true);
        title.set_justify(gtk::Justification::Center);
        title.set_halign(gtk::Align::Center);
        let desc = gtk::Label::builder()
            .label(DESCRIPTION)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["muted-text"])
            .halign(gtk::Align::Center)
            .build();
        let countdown = gtk::Label::builder()
            .css_classes(["duration-big"])
            .wrap(true)
            .justify(gtk::Justification::Center)
            .halign(gtk::Align::Center)
            .visible(false)
            .build();

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_top(12)
            .margin_bottom(6)
            .build();
        root.append(&icon);
        root.append(&title);
        root.append(&desc);
        root.append(&countdown);

        Self {
            root,
            title,
            desc,
            countdown,
        }
    }

    pub(super) fn update(&self, ctx: &Rc<Ctx>, caps: &Capabilities, frozen_until: f64, now: f64) {
        let frozen = frozen_until > now;
        self.desc.set_label(&if caps.freeze {
            DESCRIPTION.to_string()
        } else {
            format!("Freeze isn't available on {} yet.", caps.os)
        });
        self.countdown.set_visible(frozen);

        if frozen {
            let until = format_time(frozen_until);
            self.title.set_label(&format!("Frozen until {until}"));
            self.countdown.set_label(&format_clock(frozen_until - now));
            ctx.announce_change(
                "freeze_state",
                &format!("frozen:{until}"),
                Some(&format!(
                    "Frozen until {until}. Your computer stays locked."
                )),
                gtk::AccessibleAnnouncementPriority::Medium,
            );
        } else {
            self.title.set_label("Freeze");
            ctx.announce_change(
                "freeze_state",
                "not_frozen",
                Some("Freeze ended."),
                gtk::AccessibleAnnouncementPriority::Medium,
            );
        }
    }
}

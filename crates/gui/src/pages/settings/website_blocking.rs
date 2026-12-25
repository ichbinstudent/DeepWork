//! "Website blocking" firewall preference section.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::Settings;
use deepwork_core::protocol::{Capabilities, Status};

use crate::util::{FormError, decorative_image, set_visible_with_fallback};
use crate::window::Ctx;

use super::display::{
    firewall_status_display, should_clear_settings_error, website_blocking_visible,
};
use super::save::save_settings;

pub(super) struct WebsiteBlockingSection {
    group: adw::PreferencesGroup,
    doh: adw::SwitchRow,
    filter: adw::SwitchRow,
    status: adw::ActionRow,
    status_icon: gtk::Image,
    settings_error: FormError,
    syncing: Rc<Cell<bool>>,
    in_flight: Rc<Cell<bool>>,
    prev_settings: Cell<Option<Settings>>,
    prev_locked: Cell<bool>,
    prev_net_error: RefCell<Option<String>>,
    fallback: gtk::Widget,
}

impl WebsiteBlockingSection {
    pub(super) fn new(ctx: &Rc<Ctx>, fallback: gtk::Widget) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Website blocking")
            .description(
                "Extra protection that kicks in while a block with websites is running. \
                 Nothing changes while no websites are blocked.",
            )
            .build();
        let doh = adw::SwitchRow::builder()
            .title("Block encrypted DNS")
            .subtitle(
                "Stops browsers and apps from using DNS over HTTPS or TLS servers (Cloudflare, \
                 Google, Quad9, NextDNS…) to look up blocked sites. Recommended.",
            )
            .build();
        let filter = adw::SwitchRow::builder()
            .title("Filter all web traffic")
            .subtitle(
                "Checks the site name of every web connection, so blocks also work in Flatpak \
                 browsers, with custom DNS or direct IP addresses. Nothing is decrypted. \
                 Connections that don't name their site are refused, and HTTP/3 is turned off \
                 while filtering, so browsers use regular HTTPS.",
            )
            .build();
        let status = adw::ActionRow::builder().title("Status").build();
        status.add_css_class("property");
        let status_icon = decorative_image();
        status.add_prefix(&status_icon);
        let settings_error = FormError::unbound();
        group.add(&doh);
        group.add(&filter);
        group.add(&status);
        group.add(settings_error.widget());

        // Programmatic updates must not be sent back to the daemon.
        let syncing = Rc::new(Cell::new(false));
        let in_flight = Rc::new(Cell::new(false));
        let send = {
            let (ctx, doh, filter, syncing, in_flight, settings_error) = (
                ctx.clone(),
                doh.clone(),
                filter.clone(),
                syncing.clone(),
                in_flight.clone(),
                settings_error.clone(),
            );
            move |target: &adw::SwitchRow| {
                if syncing.get() {
                    return;
                }
                let block_doh = doh.is_active();
                let https_filter = filter.is_active();
                let (doh_pre, filter_pre) = (doh.clone(), filter.clone());
                let (doh_post, filter_post, syncing_post) =
                    (doh.clone(), filter.clone(), syncing.clone());
                save_settings(
                    &ctx,
                    &in_flight,
                    target,
                    &settings_error,
                    move || {
                        doh_pre.set_sensitive(false);
                        filter_pre.set_sensitive(false);
                    },
                    move |settings| {
                        settings.block_doh = block_doh;
                        settings.https_filter = https_filter;
                    },
                    move |ctx, status| {
                        let caps = ctx.store.capabilities();
                        doh_post.set_sensitive(caps.encrypted_dns);
                        filter_post.set_sensitive(caps.https_filter);
                        // Sync with the real daemon state (rolls back on refusal).
                        if let Some(s) = status {
                            syncing_post.set(true);
                            doh_post.set_active(s.settings.block_doh);
                            filter_post.set_active(s.settings.https_filter);
                            syncing_post.set(false);
                        }
                    },
                );
            }
        };
        {
            let send = send.clone();
            doh.connect_active_notify(move |row| send(row));
        }
        filter.connect_active_notify(move |row| send(row));

        Self {
            group,
            doh,
            filter,
            status,
            status_icon,
            settings_error,
            syncing,
            in_flight,
            prev_settings: Cell::new(None),
            prev_locked: Cell::new(false),
            prev_net_error: RefCell::new(None),
            fallback,
        }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn focus_fallback(&self) -> gtk::Widget {
        self.doh.clone().upcast()
    }

    pub(super) fn update(&self, ctx: &Rc<Ctx>, status: &Status, caps: &Capabilities) {
        if !self.in_flight.get() {
            self.syncing.set(true);
            self.doh.set_active(status.settings.block_doh);
            self.filter.set_active(status.settings.https_filter);
            self.syncing.set(false);
            self.doh.set_sensitive(caps.encrypted_dns);
            self.filter.set_sensitive(caps.https_filter);
        }
        let last_settings = self.prev_settings.replace(Some(status.settings.clone()));
        let had_locked = self
            .prev_locked
            .replace(status.blocks.iter().any(|b| b.locked));
        if self.settings_error.widget().is_visible()
            && should_clear_settings_error(status, last_settings, had_locked)
        {
            self.settings_error.clear();
        }
        let net = &status.net;
        if *self.prev_net_error.borrow() != net.error {
            if let Some(err) = &net.error {
                eprintln!("deepwork: firewall error: {err}");
            }
            *self.prev_net_error.borrow_mut() = net.error.clone();
        }
        // Nothing to switch on this OS: leave the section out. (On Linux
        // it stays, to explain what's missing, e.g. system firewall support.)
        let show_website_blocking = website_blocking_visible(caps);
        set_visible_with_fallback(&self.group, show_website_blocking, &[&self.fallback]);
        self.filter
            .set_visible(caps.https_filter || caps.os == "Linux");
        if show_website_blocking {
            let fw = firewall_status_display(net, &status.settings, &caps.os);
            self.status_icon.set_icon_name(Some(fw.icon));
            self.status.set_subtitle(&fw.text);
            if fw.alert {
                ctx.announce_alert("firewall", &fw.state_key, Some(&fw.spoken), fw.priority);
            } else {
                ctx.announce_change("firewall", &fw.state_key, Some(&fw.spoken), fw.priority);
            }
        } else {
            ctx.clear_announcement_state("firewall");
        }
    }
}

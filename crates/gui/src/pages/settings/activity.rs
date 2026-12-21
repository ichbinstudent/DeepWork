//! "Activity & usage metering" preference section: OS idle pause and
//! foreground-only app usage metering.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::MAX_IDLE_TIMEOUT_MINUTES;
use deepwork_core::protocol::{Capabilities, Status};

use crate::util::{FormError, has_focus_within};
use crate::window::Ctx;

use super::display::activity_settings_display;
use super::save::save_settings;

pub(super) struct ActivitySection {
    group: adw::PreferencesGroup,
    idle_timeout: adw::SpinRow,
    foreground_apps: adw::SwitchRow,
    syncing: Rc<Cell<bool>>,
    in_flight: Rc<Cell<bool>>,
    synced_once: Cell<bool>,
}

impl ActivitySection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Activity & usage metering")
            .description(
                "Controls how focus statistics and daily usage limits pause when you step away \
                 or switch windows.",
            )
            .build();
        let idle_timeout = adw::SpinRow::with_range(0.0, f64::from(MAX_IDLE_TIMEOUT_MINUTES), 1.0);
        idle_timeout.set_title("Pause when idle (minutes)");
        idle_timeout.set_numeric(true);
        let foreground_apps = adw::SwitchRow::builder()
            .title("Meter foreground apps only")
            .build();
        let error = FormError::unbound();
        group.add(&idle_timeout);
        group.add(&foreground_apps);
        group.add(error.widget());

        let syncing = Rc::new(Cell::new(false));
        let in_flight = Rc::new(Cell::new(false));

        let send = {
            let (ctx, idle_timeout, foreground_apps, syncing, in_flight, error) = (
                ctx.clone(),
                idle_timeout.clone(),
                foreground_apps.clone(),
                syncing.clone(),
                in_flight.clone(),
                error.clone(),
            );
            move |target: &gtk::Widget| {
                if syncing.get() {
                    return;
                }
                let idle_mins = idle_timeout
                    .value()
                    .round()
                    .clamp(0.0, f64::from(MAX_IDLE_TIMEOUT_MINUTES))
                    as u32;
                let fg_only = foreground_apps.is_active();
                if ctx.store.status().is_some_and(|s| {
                    s.settings.idle_timeout_minutes == idle_mins
                        && s.settings.foreground_app_metering == fg_only
                }) {
                    return;
                }
                let (idle_pre, fg_pre) = (idle_timeout.clone(), foreground_apps.clone());
                let (idle_post, fg_post, syncing_post) = (
                    idle_timeout.clone(),
                    foreground_apps.clone(),
                    syncing.clone(),
                );
                save_settings(
                    &ctx,
                    &in_flight,
                    target,
                    &error,
                    move || {
                        idle_pre.set_sensitive(false);
                        fg_pre.set_sensitive(false);
                    },
                    move |settings| {
                        settings.idle_timeout_minutes = idle_mins;
                        settings.foreground_app_metering = fg_only;
                    },
                    move |ctx, status| {
                        let caps = ctx.store.capabilities();
                        let display = activity_settings_display(&caps);
                        idle_post.set_sensitive(display.idle_sensitive);
                        fg_post.set_sensitive(display.foreground_sensitive);
                        if let Some(s) = status {
                            syncing_post.set(true);
                            idle_post.set_value(f64::from(s.settings.idle_timeout_minutes));
                            fg_post.set_active(s.settings.foreground_app_metering);
                            syncing_post.set(false);
                        }
                    },
                );
            }
        };

        {
            let send = send.clone();
            idle_timeout.connect_value_notify(move |row| send(row.upcast_ref()));
        }
        foreground_apps.connect_active_notify(move |row| send(row.upcast_ref()));

        Self {
            group,
            idle_timeout,
            foreground_apps,
            syncing,
            in_flight,
            synced_once: Cell::new(false),
        }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn update(&self, status: &Status, caps: &Capabilities) {
        let display = activity_settings_display(caps);
        self.idle_timeout.set_subtitle(display.idle_subtitle);
        self.foreground_apps
            .set_subtitle(display.foreground_subtitle);

        if !self.in_flight.get() {
            self.syncing.set(true);
            if !self.synced_once.get() || !has_focus_within(&self.idle_timeout) {
                self.idle_timeout
                    .set_value(f64::from(status.settings.idle_timeout_minutes));
            }
            self.foreground_apps
                .set_active(status.settings.foreground_app_metering);
            self.syncing.set(false);
            self.synced_once.set(true);
            self.idle_timeout.set_sensitive(display.idle_sensitive);
            self.foreground_apps
                .set_sensitive(display.foreground_sensitive);
        }
    }
}

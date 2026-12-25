//! Freezing the computer now, for some time or until a time.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::MAX_FREEZE_MINUTES;
use deepwork_core::until::{default_until_target, target_to_minutes};
use deepwork_core::{format_duration, format_time, now};
use gtk::{Align, Justification};

use super::state::CHOICES;
use crate::a11y;
use crate::dialogs::confirm_freeze;
use crate::util::{
    AsyncFocusGuard, MODE_CHOICES, MODE_UNTIL, ModeSwitch, UntilPicker, WrapToggleGroup,
    number_row, set_visible_with_fallback, spawn, text_button, vbox,
};
use crate::window::Ctx;

pub(super) struct ImmediateSection {
    pub(super) root: gtk::Box,
    ctx: Rc<Ctx>,
    is_until: Cell<bool>,
    minutes: adw::SpinRow,
    until: Rc<UntilPicker>,
    preview: gtk::Label,
    go: gtk::Button,
}

impl ImmediateSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let modes = ModeSwitch::new("Freeze mode", MODE_CHOICES);
        let choices = WrapToggleGroup::new(CHOICES);
        a11y::set_label(
            choices.widget.upcast_ref::<gtk::Widget>(),
            "Freeze duration presets",
        );
        let minutes = number_row(1.0, f64::from(MAX_FREEZE_MINUTES), 5.0);
        minutes.set_title("Minutes");
        let group = adw::PreferencesGroup::new();
        group.add(&minutes);
        let now = now();
        let until = default_until_target(now, 30, None);
        let until = UntilPicker::new("Freeze until date", "", now, until);
        let preview = gtk::Label::builder()
            .css_classes(["muted-text"])
            .wrap(true)
            .justify(Justification::Center)
            .build();
        until.widget.prepend(&preview);
        let go = text_button("", &["pill", "destructive-action"]);
        go.set_halign(Align::Center);
        let root = vbox(14).build();
        append!(root; modes.widget, choices.widget, group, until.widget, go);

        let (ctx, is_until) = (ctx.clone(), Cell::new(false));
        let section = Rc::new(Self {
            root,
            ctx,
            is_until,
            minutes,
            until,
            preview,
            go,
        });
        let widgets = (choices.widget.clone(), group);
        modes.connect_changed(weak!([section], |mode| {
            let is_until = mode == MODE_UNTIL;
            section.is_until.set(is_until);
            widgets.0.set_visible(!is_until);
            widgets.1.set_visible(!is_until);
            section.until.widget.set_visible(is_until);
            if is_until {
                let minutes = section.minutes.value() as u32;
                section.until.suggest(deepwork_core::now(), minutes, None);
            }
            section.refresh();
        }));
        choices.connect_changed(with!([minutes = section.minutes], move |chosen| {
            minutes.set_value(chosen.into());
        }));
        section
            .minutes
            .connect_value_notify(weak!([section], |row| {
                section.refresh();
                choices.set_active(Some(row.value() as u32));
            }));
        section
            .until
            .connect_changed(weak!([section], || section.refresh()));
        section
            .go
            .connect_clicked(weak!([section], |_| spawn(section.freeze())));
        section.minutes.set_value(30.0);
        section
    }

    pub(super) fn update(&self, is_available: bool, frozen: bool, fallbacks: &[&gtk::Widget]) {
        self.root.set_sensitive(is_available);
        set_visible_with_fallback(&self.root, !frozen, fallbacks);
    }

    fn chosen_minutes(&self, now: f64) -> Result<u32, String> {
        if !self.is_until.get() {
            return Ok(self.minutes.value() as u32);
        }
        let end = self.until.target().resolve()?;
        target_to_minutes(end, now, MAX_FREEZE_MINUTES, None, "12 hours")
    }

    fn refresh(&self) {
        let now = now();
        let minutes = self.chosen_minutes(now);
        self.until.sync_date_label(now);
        self.until
            .error
            .show(minutes.as_ref().err().map(String::as_str));
        self.go.set_sensitive(minutes.is_ok());
        let (preview, label) = match minutes {
            Err(_) => (String::new(), "Freeze".to_string()),
            Ok(minutes) => {
                let seconds = f64::from(minutes) * 60.0;
                let (until, duration) = (format_time(now + seconds), format_duration(seconds));
                let end = if self.is_until.get() { "until" } else { "for" };
                let amount = if self.is_until.get() {
                    &until
                } else {
                    &duration
                };
                (
                    format!("Until {until} ({duration})"),
                    format!("Freeze {end} {amount}"),
                )
            }
        };
        self.preview.set_label(&preview);
        self.go.set_label(&label);
    }

    async fn freeze(self: Rc<Self>) {
        let focus = AsyncFocusGuard::capture(&self.go);
        if let Ok(minutes) = self.chosen_minutes(now()) {
            if !confirm_freeze(&self.ctx, minutes, self.is_until.get()).await {
                return;
            }
            self.go.set_sensitive(false);
            self.ctx.act(move |c| c.freeze(minutes)).await;
        }
        self.refresh();
        focus.restore();
    }
}

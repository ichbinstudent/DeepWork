//! How long a session is, for the dialogs that start one: a duration, or until
//! a time.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::MAX_SESSION_MINUTES;
use deepwork_core::protocol::BlockStatus;
use deepwork_core::until::{default_until_target, target_to_minutes};
use deepwork_core::{format_duration, format_time};
use gtk::{Justification, Orientation};

use crate::a11y;
use crate::dialogs::{DEBOUNCE, bind_spin_activate, presses};
use crate::util::{
    AsyncFocusGuard, Debounce, FormError, MODE_DURATION, ModeSwitch, UntilPicker, WrapToggleGroup,
    close_if_open, vbox,
};
use crate::window::Ctx;

const PRESETS: &[(u32, &str)] = &[
    (15, "15m"),
    (25, "25m"),
    (45, "45m"),
    (60, "1h"),
    (120, "2h"),
    (240, "4h"),
    (480, "8h"),
];

/// When a running block ends, if nothing is changed.
fn running_until(block: &BlockStatus, now: f64) -> Option<f64> {
    let end = block.session_until.max(block.window_end.unwrap_or(0.0));
    (block.active && end > now).then_some(end)
}

/// Minutes from now so that "add time" extends a running session by `m`.
pub fn effective_minutes(block: &BlockStatus, m: u32) -> u32 {
    let left = block.session_until - deepwork_core::now();
    (left / 60.0).ceil().max(0.0) as u32 + m
}

/// How a time is shown that can't be used.
pub(super) fn format_unusable(time: Result<f64, String>) -> Option<String> {
    time.ok().map(format_time).filter(|time| !time.is_empty())
}

pub(super) struct Timer {
    ctx: Rc<Ctx>,
    pub(super) modes: ModeSwitch,
    /// What's chosen in `modes`.
    pub(super) mode: Cell<u32>,
    big: gtk::Label,
    small: gtk::Label,
    preview: gtk::Box,
    presets: WrapToggleGroup,
    pub(super) hours: adw::SpinRow,
    minutes: adw::SpinRow,
    duration: gtk::Box,
    duration_error: FormError,
    pub(super) until: Rc<UntilPicker>,
    pub(super) total: Cell<u32>,
    /// Changes don't come from the user.
    quiet: Cell<bool>,
    announcements: Debounce,
    pub(super) go: gtk::Button,
    busy: Cell<bool>,
}

impl Timer {
    /// `total` minutes for `block`, which may be running. `go` starts it.
    pub(super) fn new(
        ctx: &Rc<Ctx>,
        modes: &[(u32, &str)],
        total: u32,
        block: &BlockStatus,
        go: &gtk::Button,
    ) -> Rc<Self> {
        let [big, small] = ["duration-big", "muted-text"].map(|class| {
            let label = gtk::Label::builder().css_classes([class]).wrap(true);
            label.justify(Justification::Center).build()
        });
        let preview = gtk::Box::new(Orientation::Vertical, 0);
        append!(preview; big, small);
        let presets = WrapToggleGroup::new(PRESETS);
        a11y::set_label(
            presets.widget.upcast_ref::<gtk::Widget>(),
            "Duration presets",
        );
        let group = adw::PreferencesGroup::new();
        let [hours, minutes] =
            [("Hours", 24.0 * 30.0, 1.0), ("Minutes", 59.0, 5.0)].map(|(title, max, step)| {
                let row = crate::util::number_row(0.0, max, step);
                row.set_title(title);
                group.add(&row);
                row
            });
        let duration_error = FormError::new(&group);
        let duration = vbox(8).build();
        append!(duration; group, duration_error.widget());
        let now = deepwork_core::now();
        let until = default_until_target(now, total, running_until(block, now));
        let until = UntilPicker::new("Target date", "", now, until);
        for row in [&hours, &minutes, &until.hour, &until.minute] {
            bind_spin_activate(row, go);
        }
        let timer = Self {
            ctx: ctx.clone(),
            modes: ModeSwitch::new("Timer mode", modes),
            mode: Cell::new(MODE_DURATION),
            big,
            small,
            preview,
            presets,
            hours,
            minutes,
            duration,
            duration_error,
            until,
            total: Cell::default(),
            quiet: Cell::default(),
            announcements: Debounce::new(DEBOUNCE),
            go: go.clone(),
            busy: Cell::default(),
        };
        timer.set_total(total);
        Rc::new(timer)
    }

    /// Adds the controls to a dialog, with `extra` between them.
    pub(super) fn append_to(&self, content: &gtk::Box, extra: Option<&gtk::Box>) {
        append!(content; self.modes.widget, self.preview);
        extra.iter().for_each(|extra| content.append(*extra));
        append!(content; self.presets.widget, self.duration, self.until.widget);
    }

    pub(super) fn is_quiet(&self) -> bool {
        self.quiet.get()
    }

    pub(super) fn quietly(&self, change: impl FnOnce()) {
        let before = self.quiet.replace(true);
        change();
        self.quiet.set(before);
    }

    pub(super) fn set_total(&self, minutes: u32) {
        self.total.set(minutes);
        self.quietly(|| {
            self.hours.set_value((minutes / 60).into());
            self.minutes.set_value((minutes % 60).into());
        });
        self.presets
            .set_active(PRESETS.iter().map(|p| p.0).find(|p| *p == minutes));
    }

    /// `edited` runs when the user changes the duration here, and `changed`
    /// after that and when they choose another end.
    pub(super) fn connect(
        self: &Rc<Self>,
        edited: impl Fn() + 'static,
        changed: impl Fn() + 'static,
    ) {
        let changed = Rc::new(changed);
        self.until
            .connect_changed(with!([changed], move || changed()));
        let set = Rc::new(weak!([timer = self], |minutes: u32| {
            if !timer.is_quiet() {
                timer.quietly(&edited);
                timer.set_total(minutes);
                changed();
            }
        }));
        for row in [&self.hours, &self.minutes] {
            let set = set.clone();
            row.connect_value_notify(weak!([timer = self], |_| {
                set(timer.hours.value() as u32 * 60 + timer.minutes.value() as u32)
            }));
        }
        self.presets.connect_changed(move |minutes| set(minutes));
    }

    /// Asks for the end instead of the duration, or the other way round. The end
    /// is first set to `total` after `start`, if that's given.
    pub(super) fn ask_for(&self, end: bool, start: Option<f64>, block: &BlockStatus) {
        self.presets.widget.set_visible(!end);
        self.duration.set_visible(!end);
        self.until.widget.set_visible(end);
        if let Some(start) = start.filter(|_| end) {
            self.until
                .suggest(start, self.total.get(), running_until(block, start));
        }
    }

    /// For how many minutes from now `block` is to run.
    pub(super) fn minutes(&self, block: &BlockStatus) -> Result<u32, String> {
        if self.mode.get() == MODE_DURATION {
            return match self.total.get() {
                0 => Err("Pick a duration of at least 1 minute".into()),
                minutes => Ok(effective_minutes(block, minutes)),
            };
        }
        let now = deepwork_core::now();
        let (end, min) = (self.until.target().resolve()?, running_until(block, now));
        target_to_minutes(end, now, MAX_SESSION_MINUTES, min, "30 days")
    }

    /// Shows how long it takes and when it ends, or what's wrong. `possible`:
    /// whether it can start otherwise.
    pub(super) fn refresh(&self, block: &BlockStatus, possible: bool, announce: bool) {
        let now = deepwork_core::now();
        let minutes = self.minutes(block);
        // It may stay on for longer because of its schedule.
        let end = |minutes: u32| {
            let end = now + f64::from(minutes) * 60.0;
            format_time(end.max(block.window_end.unwrap_or(0.0)))
        };
        let length = |minutes: u32| format_duration(f64::from(minutes) * 60.0);
        let error = minutes.as_ref().err().map(String::as_str);
        self.until.sync_date_label(now);
        let (big, small, said);
        if self.mode.get() == MODE_DURATION {
            let from_now = minutes
                .as_ref()
                .map_or_else(|_| effective_minutes(block, 0), |m| *m);
            (big, small) = (length(self.total.get()), format!("until {}", end(from_now)));
            said = format!("{big}, {small}");
            self.show_errors(error, None);
        } else {
            (big, small) = match minutes {
                Ok(minutes) => (end(minutes), format!("for {}", length(minutes))),
                Err(_) => {
                    let end = format_unusable(self.until.target().resolve());
                    (end.unwrap_or("—".into()), String::new())
                }
            };
            said = format!("{small}, until {big}");
            self.show_errors(None, error);
        }
        let said = (announce && error.is_none()).then_some(said);
        self.show([&big, &small], error.is_none() && possible, said);
    }

    /// What's wrong with the duration and with the end.
    pub(super) fn show_errors(&self, duration: Option<&str>, end: Option<&str>) {
        self.duration_error.show(duration);
        self.until.error.show(end);
    }

    /// `said` is announced if nothing else changes for a moment.
    pub(super) fn show(&self, [big, small]: [&str; 2], possible: bool, said: Option<String>) {
        self.big.set_label(big);
        self.small.set_label(small);
        self.go.set_sensitive(possible && !self.busy.get());
        if let Some(said) = said {
            let ctx = self.ctx.clone();
            let priority = gtk::AccessibleAnnouncementPriority::Medium;
            self.announcements
                .run(move || ctx.announce(&said, priority));
        }
    }

    /// Runs `submit` when `go` is pressed. When that has worked, it returns what
    /// to say, and the dialog is closed; otherwise `refresh` runs.
    pub(super) async fn run(
        &self,
        dialog: &adw::Dialog,
        submit: impl AsyncFn() -> Option<String>,
        refresh: impl Fn(),
    ) {
        let pressed = presses(dialog, &[&self.go]);
        while pressed.recv().await.is_ok() {
            let focus = AsyncFocusGuard::capture(&self.go);
            self.busy.set(true);
            self.go.set_sensitive(false);
            let done = submit().await;
            self.busy.set(false);
            if let Some(done) = done {
                close_if_open(dialog);
                self.ctx.toast(&done);
            } else {
                refresh();
                focus.restore();
            }
        }
        self.announcements.cancel();
    }
}

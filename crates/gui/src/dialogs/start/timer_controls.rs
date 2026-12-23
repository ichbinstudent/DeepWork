//! Shared duration and target-time ("Until") controls for start dialogs.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_duration;
use deepwork_core::format_time;
use deepwork_core::model::MAX_SESSION_MINUTES;
use deepwork_core::until::{default_until_target, target_to_minutes};

use crate::a11y;
use crate::announce::format_duration_announcement;
use crate::dialogs::bind_spin_activate;
use crate::dialogs::timers::DebounceTimer;
use crate::util::{FormError, MODE_DURATION, MODE_UNTIL, UntilPicker, WrapToggleGroup};
use crate::window::Ctx;

pub(super) const PRESETS: &[(u32, &str)] = &[
    (15, "15m"),
    (25, "25m"),
    (45, "45m"),
    (60, "1h"),
    (120, "2h"),
    (240, "4h"),
    (480, "8h"),
];

const ZERO_DURATION_ERROR: &str = "Pick a duration of at least 1 minute";

pub(super) struct PreviewOptions {
    pub now: f64,
    pub min_after: Option<f64>,
    pub window_end: Option<f64>,
    pub announce: bool,
}

#[derive(Clone)]
pub(super) struct TimerControls {
    mode_toggles: WrapToggleGroup,
    big: gtk::Label,
    ends: gtk::Label,
    big_box: gtk::Box,
    toggles: WrapToggleGroup,
    hours: adw::SpinRow,
    minutes: adw::SpinRow,
    duration_error: FormError,
    duration_box: gtk::Box,
    until: UntilPicker,
    mode: Rc<Cell<u32>>,
    total: Rc<Cell<u32>>,
    updating: Rc<Cell<bool>>,
}

impl TimerControls {
    pub(super) fn new(
        mode_choices: &[(u32, &str)],
        initial: u32,
        init_now: f64,
        min_end: Option<f64>,
    ) -> Self {
        let mode_toggles = WrapToggleGroup::new(mode_choices);
        a11y::set_label(
            mode_toggles.widget.upcast_ref::<gtk::Widget>(),
            "Timer mode",
        );
        mode_toggles.set_active(Some(MODE_DURATION));

        let big = gtk::Label::builder()
            .css_classes(["duration-big"])
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        let ends = gtk::Label::builder()
            .css_classes(["muted-text"])
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        let big_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        big_box.append(&big);
        big_box.append(&ends);

        let toggles = WrapToggleGroup::new(PRESETS);
        a11y::set_label(
            toggles.widget.upcast_ref::<gtk::Widget>(),
            "Duration presets",
        );

        let hours = adw::SpinRow::with_range(0.0, 24.0 * 30.0, 1.0);
        hours.set_title("Hours");
        let minutes = adw::SpinRow::with_range(0.0, 59.0, 5.0);
        minutes.set_title("Minutes");
        let group = adw::PreferencesGroup::new();
        group.add(&hours);
        group.add(&minutes);
        let duration_error = FormError::new(&group);
        let duration_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();
        duration_box.append(&group);
        duration_box.append(duration_error.widget());

        let init_target = default_until_target(init_now, initial, min_end);
        let until = UntilPicker::new("Target date", None, init_now, init_target);

        Self {
            mode_toggles,
            big,
            ends,
            big_box,
            toggles,
            hours,
            minutes,
            duration_error,
            duration_box,
            until,
            mode: Rc::new(Cell::new(MODE_DURATION)),
            total: Rc::new(Cell::new(initial)),
            updating: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn append_to(&self, content: &gtk::Box, after_preview: Option<&gtk::Widget>) {
        content.append(&self.mode_toggles.widget);
        content.append(&self.big_box);
        if let Some(extra) = after_preview {
            content.append(extra);
        }
        content.append(&self.toggles.widget);
        content.append(&self.duration_box);
        content.append(self.until.widget());
    }

    pub(super) fn bind_activate(&self, go: &gtk::Button) {
        bind_spin_activate(&self.hours, go);
        bind_spin_activate(&self.minutes, go);
        bind_spin_activate(self.until.hour_row(), go);
        bind_spin_activate(self.until.minute_row(), go);
    }

    pub(super) fn mode(&self) -> u32 {
        self.mode.get()
    }

    pub(super) fn set_mode(&self, next_mode: u32) {
        self.mode.set(next_mode);
    }

    pub(super) fn total(&self) -> u32 {
        self.total.get()
    }

    pub(super) fn hours_row(&self) -> &adw::SpinRow {
        &self.hours
    }

    pub(super) fn until(&self) -> &UntilPicker {
        &self.until
    }

    pub(super) fn is_updating(&self) -> bool {
        self.updating.get()
    }

    pub(super) fn with_updating(&self, f: impl FnOnce()) {
        self.updating.set(true);
        f();
        self.updating.set(false);
    }

    pub(super) fn set_duration_visible(&self, visible: bool) {
        self.toggles.widget.set_visible(visible);
        self.duration_box.set_visible(visible);
    }

    pub(super) fn clear_duration_error(&self) {
        self.duration_error.clear();
    }

    pub(super) fn set_until_visible(&self, visible: bool) {
        self.until.set_visible(visible);
    }

    pub(super) fn set_preview(&self, big: &str, ends: &str) {
        self.big.set_label(big);
        self.ends.set_label(ends);
    }

    pub(super) fn set_total(&self, m: u32, from_toggle: bool) {
        self.total.set(m);
        self.updating.set(true);
        self.hours.set_value((m / 60) as f64);
        self.minutes.set_value((m % 60) as f64);
        if !from_toggle {
            let matched = PRESETS.iter().find(|(p, _)| *p == m).map(|(p, _)| *p);
            self.toggles.set_active(matched);
        }
        self.updating.set(false);
    }

    pub(super) fn connect_mode_changed(&self, f: impl Fn(u32) + 'static) {
        self.mode_toggles.connect_changed(f);
    }

    pub(super) fn connect_inputs(
        &self,
        on_duration_edit: Option<Rc<dyn Fn()>>,
        on_refresh: Rc<dyn Fn(bool)>,
    ) {
        {
            let timer = self.clone();
            let on_edit = on_duration_edit.clone();
            let on_refresh = on_refresh.clone();
            self.toggles.connect_changed(move |m| {
                if !timer.updating.get() {
                    if let Some(cb) = &on_edit {
                        timer.with_updating(|| cb());
                    }
                    timer.set_total(m, true);
                    on_refresh(true);
                }
            });
        }
        for row in [&self.hours, &self.minutes] {
            let timer = self.clone();
            let on_edit = on_duration_edit.clone();
            let on_refresh = on_refresh.clone();
            row.connect_value_notify(move |_| {
                if !timer.updating.get() {
                    if let Some(cb) = &on_edit {
                        timer.with_updating(|| cb());
                    }
                    let m = timer.hours.value() as u32 * 60 + timer.minutes.value() as u32;
                    timer.set_total(m, false);
                    on_refresh(true);
                }
            });
        }
        {
            let on_refresh = on_refresh.clone();
            self.until.connect_changed(move || {
                on_refresh(true);
            });
        }
    }

    pub(super) fn connect_signals(
        &self,
        min_end_fn: Rc<dyn Fn(f64) -> Option<f64>>,
        on_refresh: Rc<dyn Fn(bool)>,
    ) {
        {
            let timer = self.clone();
            let on_refresh = on_refresh.clone();
            self.mode_toggles.connect_changed(move |next_mode| {
                timer.set_mode(next_mode);
                let is_until = next_mode == MODE_UNTIL;
                timer.set_duration_visible(!is_until);
                timer.set_until_visible(is_until);
                if is_until {
                    let now = deepwork_core::now();
                    timer
                        .until
                        .reset_if_unpinned(now, timer.total.get(), min_end_fn(now));
                }
                on_refresh(true);
            });
        }
        self.connect_inputs(None, on_refresh);
    }

    pub(super) fn update_preview(
        &self,
        ctx: &Rc<Ctx>,
        debounce: &DebounceTimer,
        opts: PreviewOptions,
        duration_end: impl FnOnce(u32) -> f64,
    ) -> bool {
        if self.mode.get() == MODE_DURATION {
            self.until.clear_error();
            let m = self.total.get();
            let duration = format_duration(m as f64 * 60.0);
            let end = duration_end(m);
            let ends_text = format!("until {}", format_time(end));
            self.set_preview(&duration, &ends_text);
            if m == 0 {
                if !self.duration_error.is_showing(ZERO_DURATION_ERROR) {
                    self.duration_error.set(ZERO_DURATION_ERROR);
                }
                false
            } else {
                self.duration_error.clear();
                if opts.announce {
                    let msg = format_duration_announcement(&duration, &ends_text);
                    let ctx = ctx.clone();
                    debounce.schedule(move || {
                        ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                    });
                }
                true
            }
        } else {
            self.duration_error.clear();
            let target = self.until.target();
            self.until.sync_date_label(opts.now);
            let resolved = target.resolve().and_then(|ts| {
                target_to_minutes(ts, opts.now, MAX_SESSION_MINUTES, opts.min_after, "30 days")
            });
            match resolved {
                Ok(m) => {
                    self.until.clear_error();
                    let end = (opts.now + m as f64 * 60.0).max(opts.window_end.unwrap_or(0.0));
                    let until_text = format_time(end);
                    let dur_text = format!("for {}", format_duration(m as f64 * 60.0));
                    self.set_preview(&until_text, &dur_text);
                    if opts.announce {
                        let msg =
                            format_duration_announcement(&dur_text, &format!("until {until_text}"));
                        let ctx = ctx.clone();
                        debounce.schedule(move || {
                            ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                        });
                    }
                    true
                }
                Err(msg) => {
                    self.until.set_error(&msg);
                    let preview = target
                        .resolve()
                        .ok()
                        .map(format_time)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "—".into());
                    self.set_preview(&preview, "");
                    false
                }
            }
        }
    }

    pub(super) fn resolve_minutes(
        &self,
        now: f64,
        effective_duration: impl FnOnce(u32) -> u32,
        min_after: Option<f64>,
        save_pref: bool,
    ) -> Result<(u32, Option<u32>), Option<String>> {
        if self.mode.get() == MODE_DURATION {
            let chosen = self.total.get();
            if chosen == 0 {
                return Err(None);
            }
            Ok((effective_duration(chosen), save_pref.then_some(chosen)))
        } else {
            let target = self.until.target();
            target
                .resolve()
                .and_then(|ts| {
                    target_to_minutes(ts, now, MAX_SESSION_MINUTES, min_after, "30 days")
                })
                .map(|m| (m, None))
                .map_err(Some)
        }
    }
}

//! A picker for the time until which something lasts, or at which it starts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::until::{LocalDateTimeTarget, default_until_target, next_local_occurrence};
use gdk::{Key, ModifierType};
use glib::Propagation;
use gtk::{Align, gdk, glib};

use super::focus::{can_focus, has_focus_within};
use super::forms::FormError;
use super::widgets::{number_row, text_button, vbox};
use crate::a11y;

pub const MODE_DURATION: u32 = 0;
pub const MODE_UNTIL: u32 = 1;
pub const MODE_CHOICES: &[(u32, &str)] = &[(MODE_DURATION, "Duration"), (MODE_UNTIL, "Until")];

/// Rows for the hour, the minute and the day, which is chosen in a calendar.
pub struct UntilPicker {
    pub widget: gtk::Box,
    pub hour: adw::SpinRow,
    pub minute: adw::SpinRow,
    pub error: FormError,
    day: adw::ActionRow,
    choose_day: gtk::MenuButton,
    calendar: gtk::Calendar,
    date: Cell<(i16, i8, i8)>,
    /// The user chose the day. Otherwise it's the next one with that time.
    pinned: Cell<bool>,
    /// What changes now doesn't come from the user.
    quiet: Cell<bool>,
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
}

impl UntilPicker {
    /// `calendar` is what screen readers call the calendar. In a dialog with two
    /// of these, the names of the rows start with `prefix`, such as "Start".
    pub fn new(calendar: &str, prefix: &str, now: f64, target: LocalDateTimeTarget) -> Rc<Self> {
        let title = |name: &str| match prefix {
            "" => name.to_string(),
            prefix => format!("{prefix} {}", name.to_lowercase()),
        };
        let [hour, minute] =
            [("Hour", 23.0, 1.0), ("Minute", 59.0, 5.0)].map(|(name, max, step)| {
                let row = number_row(0.0, max, step);
                row.set_title(&title(name));
                row
            });
        // Read like a clock: 18:04, not 18:4.
        minute.connect_output(|row| {
            row.set_text(&format!("{:02}", row.value() as u32));
            true
        });
        let day = adw::ActionRow::builder().title(title("Date")).build();
        let label = format!("Choose {}", title("Date").to_lowercase());
        let calendar_label = calendar;
        let calendar = gtk::Calendar::new();
        a11y::set_label(&calendar, calendar_label);
        let done = text_button("Done", &["suggested-action"]);
        done.set_halign(Align::End);
        let content = vbox(6).build();
        append!(content; calendar, done);
        let popover = gtk::Popover::builder()
            .child(&content)
            .default_widget(&done)
            .build();
        let choose_day = gtk::MenuButton::builder()
            .icon_name("dw-calendar-symbolic")
            .tooltip_text(&label)
            .popover(&popover)
            .valign(Align::Center)
            .build();
        choose_day.add_css_class("flat");
        a11y::set_label(&choose_day, &label);
        day.add_suffix(&choose_day);
        let group = adw::PreferencesGroup::new();
        if !prefix.is_empty() {
            group.set_title(&format!("{prefix}s at"));
        }
        for row in widgets![hour, minute, day] {
            group.add(row);
        }
        let error = FormError::new(&group);
        let widget = vbox(8).visible(false).build();
        append!(widget; group, error.widget());
        let picker = Rc::new(Self {
            widget,
            hour,
            minute,
            error,
            day,
            choose_day,
            calendar,
            date: Cell::default(),
            pinned: Cell::default(),
            quiet: Cell::default(),
            on_change: RefCell::default(),
        });
        picker.set(target);
        picker.sync_date_label(now);
        picker.connect(&popover, &done);
        picker
    }

    fn connect(self: &Rc<Self>, popover: &gtk::Popover, done: &gtk::Button) {
        for row in [&self.hour, &self.minute] {
            row.connect_value_notify(weak!([this = self], |_| this.on_time_changed()));
        }
        popover.connect_show(weak!([this = self], |_| {
            let (year, month, day) = this.date.get();
            let (year, month, day) = (year.into(), month.into(), day.into());
            if let Ok(date) = glib::DateTime::from_local(year, month, day, 12, 0, 0.0) {
                this.quiet.set(true);
                this.calendar.select_day(&date);
                this.quiet.set(false);
            }
            this.calendar.grab_focus();
        }));
        self.calendar
            .connect_day_selected(weak!([this = self], |_| if !this.quiet.get() {
                this.pick();
            }));
        let confirm = Rc::new(weak!([this = self], || {
            if this.calendar_date() != this.date.get() {
                this.pick();
            }
            this.choose_day.popdown();
        }));
        done.connect_clicked(with!([confirm], move |_| confirm()));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let others =
                ModifierType::CONTROL_MASK | ModifierType::ALT_MASK | ModifierType::SUPER_MASK;
            if !matches!(key, Key::Return | Key::KP_Enter) || mods.intersects(others) {
                return Propagation::Proceed;
            }
            confirm();
            Propagation::Stop
        });
        self.calendar.add_controller(keys);
        popover.connect_closed(weak!([this = self], |_| {
            let button = this.choose_day.clone();
            glib::idle_add_local_once(move || {
                let is_free = button.root().and_then(|r| r.focus()).is_none();
                if can_focus(button.upcast_ref()) && (is_free || has_focus_within(&button)) {
                    button.grab_focus();
                }
            });
        }));
    }

    fn calendar_date(&self) -> (i16, i8, i8) {
        let date = self.calendar.date();
        (
            date.year() as i16,
            date.month() as i8,
            date.day_of_month() as i8,
        )
    }

    fn pick(&self) {
        self.date.set(self.calendar_date());
        self.pinned.set(true);
        self.changed();
    }

    fn on_time_changed(&self) {
        if self.quiet.get() {
            return;
        }
        let LocalDateTimeTarget { hour, minute, .. } = self.target();
        if !self.pinned.get()
            && let Ok((next, _)) = next_local_occurrence(deepwork_core::now(), hour, minute)
        {
            self.date.set((next.year, next.month, next.day));
        }
        self.changed();
    }

    fn changed(&self) {
        let on_change = self.on_change.borrow().clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// Runs `f` when the user changes the time.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.on_change.replace(Some(Rc::new(f)));
    }

    fn set(&self, target: LocalDateTimeTarget) {
        self.quiet.set(true);
        self.hour.set_value(target.hour.into());
        self.minute.set_value(target.minute.into());
        self.date.set((target.year, target.month, target.day));
        self.quiet.set(false);
    }

    pub fn target(&self) -> LocalDateTimeTarget {
        let (year, month, day) = self.date.get();
        let (hour, minute) = (self.hour.value() as u8, self.minute.value() as u8);
        LocalDateTimeTarget {
            year,
            month,
            day,
            hour,
            minute,
        }
    }

    pub fn sync_date_label(&self, now: f64) {
        self.day.set_subtitle(&self.target().format_date_label(now));
    }

    /// Suggests a new time (see [`default_until_target`]), unless the user chose
    /// a day. Returns it.
    pub fn suggest(
        &self,
        now: f64,
        minutes: u32,
        after: Option<f64>,
    ) -> Option<LocalDateTimeTarget> {
        let target = default_until_target(now, minutes, after);
        (!self.pinned.get())
            .then(|| self.set(target))
            .map(|()| target)
    }
}

#[cfg(test)]
mod tests;

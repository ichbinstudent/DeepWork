//! Shared target-time ("Until") picker widget and duration/until mode constants.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::until::{LocalDateTimeTarget, default_until_target, next_local_occurrence};
use gtk::{gdk, glib};

use crate::a11y;

use super::forms::FormError;
use super::widgets::text_button;

pub const MODE_DURATION: u32 = 0;
pub const MODE_UNTIL: u32 = 1;
pub const MODE_CHOICES: &[(u32, &str)] = &[(MODE_DURATION, "Duration"), (MODE_UNTIL, "Until")];

fn select_calendar_date(cal: &gtk::Calendar, date: (i16, i8, i8)) {
    if let Ok(dt) = gtk::glib::DateTime::from_local(
        i32::from(date.0),
        i32::from(date.1),
        i32::from(date.2),
        12,
        0,
        0.0,
    ) {
        cal.select_day(&dt);
    }
}

/// Configuration for [`UntilPicker`] labels, optional group title, and optional leading widget.
pub struct UntilPickerConfig<'a> {
    pub hour_title: &'a str,
    pub minute_title: &'a str,
    pub date_title: &'a str,
    pub calendar_label: &'a str,
    pub date_button_label: &'a str,
    pub group_title: Option<&'a str>,
    pub leading: Option<&'a gtk::Widget>,
}

type ChangeCallbacks = Rc<RefCell<Vec<Rc<dyn Fn()>>>>;

/// Reusable target-time picker combining Hour/Minute spin rows, a Date action row
/// with a calendar popover, an inline [`FormError`], and internal rollover/pinning state.
#[derive(Clone)]
pub struct UntilPicker {
    container: gtk::Box,
    hour: adw::SpinRow,
    minute: adw::SpinRow,
    date_row: adw::ActionRow,
    #[cfg(test)]
    calendar: gtk::Calendar,
    #[cfg(test)]
    calendar_key_ctrl: gtk::EventControllerKey,
    #[cfg(test)]
    popover: gtk::Popover,
    #[cfg(test)]
    done_button: gtk::Button,
    #[cfg(test)]
    date_button: gtk::MenuButton,
    error: FormError,
    date: Rc<Cell<(i16, i8, i8)>>,
    date_pinned: Rc<Cell<bool>>,
    updating: Rc<Cell<bool>>,
    callbacks: ChangeCallbacks,
}

impl UntilPicker {
    /// Construct a standard Until picker (`Hour`, `Minute`, `Date`, `"Choose date"`),
    /// with a surface-specific accessible `calendar_label` and an optional `leading` widget.
    pub fn new(
        calendar_label: &str,
        leading: Option<&gtk::Widget>,
        init_now: f64,
        init_target: LocalDateTimeTarget,
    ) -> Self {
        Self::with_config(
            UntilPickerConfig {
                hour_title: "Hour",
                minute_title: "Minute",
                date_title: "Date",
                calendar_label,
                date_button_label: "Choose date",
                group_title: None,
                leading,
            },
            init_now,
            init_target,
        )
    }

    /// Construct an [`UntilPicker`] with custom row titles, group title, or accessible labels.
    pub fn with_config(
        config: UntilPickerConfig<'_>,
        init_now: f64,
        init_target: LocalDateTimeTarget,
    ) -> Self {
        let hour = adw::SpinRow::with_range(0.0, 23.0, 1.0);
        hour.set_title(config.hour_title);
        let minute = adw::SpinRow::with_range(0.0, 59.0, 5.0);
        minute.set_title(config.minute_title);
        // Read like a clock: 18:04, not 18:4.
        minute.connect_output(|row| {
            row.set_text(&format!("{:02}", row.value() as u32));
            true
        });
        let date_row = adw::ActionRow::builder().title(config.date_title).build();
        let calendar = gtk::Calendar::new();
        a11y::set_label(&calendar, config.calendar_label);
        let done_button = text_button("Done", &["suggested-action"]);
        done_button.set_halign(gtk::Align::End);
        let pop_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        pop_box.append(&calendar);
        pop_box.append(&done_button);
        let popover = gtk::Popover::builder().child(&pop_box).build();
        popover.set_default_widget(Some(&done_button));
        let date_button = gtk::MenuButton::builder()
            .icon_name("x-office-calendar-symbolic")
            .tooltip_text(config.date_button_label)
            .popover(&popover)
            .valign(gtk::Align::Center)
            .build();
        a11y::set_label(&date_button, config.date_button_label);
        date_button.add_css_class("flat");
        date_row.add_suffix(&date_button);

        let group = match config.group_title {
            Some(title) => adw::PreferencesGroup::builder().title(title).build(),
            None => adw::PreferencesGroup::new(),
        };
        group.add(&hour);
        group.add(&minute);
        group.add(&date_row);
        let error = FormError::new(&group);

        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .visible(false)
            .build();
        if let Some(leading) = config.leading {
            container.append(leading);
        }
        container.append(&group);
        container.append(error.widget());

        let updating = Rc::new(Cell::new(true));
        hour.set_value(f64::from(init_target.hour));
        minute.set_value(f64::from(init_target.minute));
        date_row.set_subtitle(&init_target.format_date_label(init_now));
        updating.set(false);

        let date = Rc::new(Cell::new((
            init_target.year,
            init_target.month,
            init_target.day,
        )));
        let date_pinned = Rc::new(Cell::new(false));
        let cal_syncing = Rc::new(Cell::new(false));
        let callbacks: ChangeCallbacks = Rc::new(RefCell::new(Vec::new()));

        for row in [&hour, &minute] {
            let (hour_ref, minute_ref, date, date_pinned, updating, callbacks) = (
                hour.clone(),
                minute.clone(),
                date.clone(),
                date_pinned.clone(),
                updating.clone(),
                callbacks.clone(),
            );
            row.connect_value_notify(move |_| {
                if !updating.get() {
                    if !date_pinned.get()
                        && let Ok((next, _)) = next_local_occurrence(
                            deepwork_core::now(),
                            hour_ref.value() as u8,
                            minute_ref.value() as u8,
                        )
                    {
                        date.set((next.year, next.month, next.day));
                    }
                    notify_callbacks(&callbacks);
                }
            });
        }

        {
            let (calendar, date, cal_syncing) =
                (calendar.clone(), date.clone(), cal_syncing.clone());
            popover.connect_show(move |_| {
                cal_syncing.set(true);
                select_calendar_date(&calendar, date.get());
                cal_syncing.set(false);
                calendar.grab_focus();
            });
        }

        {
            let (date, date_pinned, cal_syncing, callbacks) = (
                date.clone(),
                date_pinned.clone(),
                cal_syncing.clone(),
                callbacks.clone(),
            );
            calendar.connect_day_selected(move |cal| {
                if cal_syncing.get() {
                    return;
                }
                let d = cal.date();
                date.set((d.year() as i16, d.month() as i8, d.day_of_month() as i8));
                date_pinned.set(true);
                notify_callbacks(&callbacks);
            });
        }

        let confirm: Rc<dyn Fn()> = {
            let (calendar, date, date_pinned, popover, date_button, callbacks) = (
                calendar.clone(),
                date.clone(),
                date_pinned.clone(),
                popover.clone(),
                date_button.clone(),
                callbacks.clone(),
            );
            Rc::new(move || {
                let d = calendar.date();
                let picked = (d.year() as i16, d.month() as i8, d.day_of_month() as i8);
                if picked != date.get() {
                    date.set(picked);
                    date_pinned.set(true);
                    notify_callbacks(&callbacks);
                }
                popover.popdown();
                restore_date_button_focus(&date_button);
            })
        };

        {
            let confirm = confirm.clone();
            done_button.connect_clicked(move |_| confirm());
        }

        let calendar_key_ctrl = gtk::EventControllerKey::new();
        {
            let confirm = confirm.clone();
            calendar_key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                let blocked_mods = gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK;
                if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                    && !mods.intersects(blocked_mods)
                {
                    confirm();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            calendar.add_controller(calendar_key_ctrl.clone());
        }

        {
            let date_button = date_button.clone();
            popover.connect_closed(move |_| {
                let btn_weak = date_button.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(btn) = btn_weak.upgrade() {
                        restore_date_button_focus_if_unclaimed(&btn);
                    }
                });
            });
        }

        Self {
            container,
            hour,
            minute,
            date_row,
            #[cfg(test)]
            calendar,
            #[cfg(test)]
            calendar_key_ctrl,
            #[cfg(test)]
            popover,
            #[cfg(test)]
            done_button,
            #[cfg(test)]
            date_button,
            error,
            date,
            date_pinned,
            updating,
            callbacks,
        }
    }

    /// The outer container widget to pack into a dialog or page.
    pub fn widget(&self) -> &gtk::Box {
        &self.container
    }

    /// Show or hide the picker container.
    pub fn set_visible(&self, visible: bool) {
        self.container.set_visible(visible);
    }

    /// The Hour spin row (for binding Enter activation via `bind_spin_activate`).
    pub fn hour_row(&self) -> &adw::SpinRow {
        &self.hour
    }

    /// The Minute spin row (for binding Enter activation via `bind_spin_activate`).
    pub fn minute_row(&self) -> &adw::SpinRow {
        &self.minute
    }

    /// Read the currently selected local date/time target.
    pub fn target(&self) -> LocalDateTimeTarget {
        let (year, month, day) = self.date.get();
        LocalDateTimeTarget {
            year,
            month,
            day,
            hour: self.hour.value() as u8,
            minute: self.minute.value() as u8,
        }
    }

    /// Update the Date row subtitle using [`LocalDateTimeTarget::format_date_label`].
    pub fn sync_date_label(&self, now: f64) {
        self.date_row
            .set_subtitle(&self.target().format_date_label(now));
    }

    /// Reset the target to `default_until_target(now, minutes, min_end)` if the user
    /// has not pinned a specific calendar date. Returns the new target when reset.
    pub fn reset_if_unpinned(
        &self,
        now: f64,
        minutes: u32,
        min_end: Option<f64>,
    ) -> Option<LocalDateTimeTarget> {
        if self.date_pinned.get() {
            return None;
        }
        let def = default_until_target(now, minutes, min_end);
        self.updating.set(true);
        self.hour.set_value(f64::from(def.hour));
        self.minute.set_value(f64::from(def.minute));
        self.date.set((def.year, def.month, def.day));
        self.updating.set(false);
        Some(def)
    }

    /// Show an inline validation error without re-announcing if the same message is already shown.
    pub fn set_error(&self, message: &str) {
        if !self.error.is_showing(message) {
            self.error.set(message);
        }
    }

    /// Clear any inline validation error.
    pub fn clear_error(&self) {
        self.error.clear();
    }

    /// Register a callback invoked whenever the user changes the hour, minute, or calendar date.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.callbacks.borrow_mut().push(Rc::new(f));
    }
}

fn restore_date_button_focus(btn: &gtk::MenuButton) {
    if btn.is_visible() && btn.is_sensitive() && btn.is_mapped() {
        let _ = btn.grab_focus();
    }
}

fn restore_date_button_focus_if_unclaimed(btn: &gtk::MenuButton) {
    if !btn.is_visible() || !btn.is_sensitive() || !btn.is_mapped() {
        return;
    }
    let can_restore = match btn.root().and_then(|r| r.focus()) {
        None => true,
        Some(focused) => focused == *btn || focused.is_ancestor(btn),
    };
    if can_restore {
        let _ = btn.grab_focus();
    }
}

fn notify_callbacks(callbacks: &ChangeCallbacks) {
    let list: Vec<Rc<dyn Fn()>> = callbacks.borrow().clone();
    for cb in list {
        cb();
    }
}

#[cfg(test)]
mod tests;

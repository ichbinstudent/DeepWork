//! Immediate-freeze controls, calendar popover handling, and confirmation dialog.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::MAX_FREEZE_MINUTES;
use deepwork_core::until::{
    LocalDateTimeTarget, default_until_target, next_local_occurrence, target_to_minutes,
};
use deepwork_core::{format_duration, format_time};

use crate::a11y;
use crate::util::{AsyncFocusGuard, FormError, WrapToggleGroup};
use crate::window::Ctx;

use super::state::{CHOICES, ImmediateFreezeState, MODE_CHOICES, MODE_DURATION, MODE_UNTIL};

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

#[derive(Clone)]
pub(super) struct ImmediateSection {
    pub(super) root: gtk::Box,
    state: Rc<RefCell<ImmediateFreezeState>>,
    mode_toggles: WrapToggleGroup,
    toggles: WrapToggleGroup,
    custom: adw::SpinRow,
    immediate_group: adw::PreferencesGroup,
    until_box: gtk::Box,
    until_preview: gtk::Label,
    until_hour: adw::SpinRow,
    until_minute: adw::SpinRow,
    date_row: adw::ActionRow,
    cal: gtk::Calendar,
    pop: gtk::Popover,
    until_error: FormError,
    go: gtk::Button,
}

impl ImmediateSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let init_now = deepwork_core::now();
        let init_target = default_until_target(init_now, 30, None);
        let state = Rc::new(RefCell::new(ImmediateFreezeState::new(init_target)));

        let mode_toggles = WrapToggleGroup::new(MODE_CHOICES);
        a11y::set_label(
            mode_toggles.widget.upcast_ref::<gtk::Widget>(),
            "Freeze mode",
        );
        mode_toggles.set_active(Some(MODE_DURATION));

        let toggles = WrapToggleGroup::new(CHOICES);
        a11y::set_label(
            toggles.widget.upcast_ref::<gtk::Widget>(),
            "Freeze duration presets",
        );
        toggles.set_active(Some(30));

        let custom = adw::SpinRow::with_range(1.0, f64::from(MAX_FREEZE_MINUTES), 5.0);
        custom.set_title("Minutes");
        custom.set_value(30.0);
        let immediate_group = adw::PreferencesGroup::builder().title("Freeze now").build();
        immediate_group.add(&custom);

        let until_preview = gtk::Label::builder().css_classes(["muted-text"]).build();
        let until_hour = adw::SpinRow::with_range(0.0, 23.0, 1.0);
        until_hour.set_title("Hour");
        let until_minute = adw::SpinRow::with_range(0.0, 59.0, 5.0);
        until_minute.set_title("Minute");
        let date_row = adw::ActionRow::builder().title("Date").build();
        let cal = gtk::Calendar::new();
        a11y::set_label(&cal, "Freeze until date");
        let pop = gtk::Popover::builder().child(&cal).build();
        let date_btn = gtk::MenuButton::builder()
            .icon_name("x-office-calendar-symbolic")
            .tooltip_text("Choose date")
            .popover(&pop)
            .valign(gtk::Align::Center)
            .build();
        a11y::set_label(&date_btn, "Choose date");
        date_btn.add_css_class("flat");
        date_row.add_suffix(&date_btn);

        let until_group = adw::PreferencesGroup::new();
        until_group.add(&until_hour);
        until_group.add(&until_minute);
        until_group.add(&date_row);
        let until_error = FormError::new(&until_group);

        let until_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .visible(false)
            .build();
        until_box.append(&until_preview);
        until_box.append(&until_group);
        until_box.append(until_error.widget());

        state.borrow_mut().updating = true;
        until_hour.set_value(f64::from(init_target.hour));
        until_minute.set_value(f64::from(init_target.minute));
        date_row.set_subtitle(&init_target.format_date_label(init_now));
        state.borrow_mut().updating = false;

        let go = gtk::Button::builder()
            .label("Freeze for 30 min")
            .halign(gtk::Align::Center)
            .build();
        go.add_css_class("pill");
        go.add_css_class("destructive-action");

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .build();
        root.append(&mode_toggles.widget);
        root.append(&toggles.widget);
        root.append(&immediate_group);
        root.append(&until_box);
        root.append(&go);

        let section = Self {
            root,
            state,
            mode_toggles,
            toggles,
            custom,
            immediate_group,
            until_box,
            until_preview,
            until_hour,
            until_minute,
            date_row,
            cal,
            pop,
            until_error,
            go,
        };
        section.connect_signals(ctx);
        section
    }

    pub(super) fn update(&self, freeze_supported: bool, frozen: bool) {
        self.root.set_sensitive(freeze_supported);
        self.root.set_visible(!frozen);
    }

    fn current_until_target(&self) -> LocalDateTimeTarget {
        self.state.borrow().until_target(
            self.until_hour.value() as u8,
            self.until_minute.value() as u8,
        )
    }

    fn refresh(&self) {
        let (mode, minutes) = {
            let st = self.state.borrow();
            (st.mode, st.minutes)
        };
        if mode == MODE_DURATION {
            self.until_error.clear();
            self.go.set_label(&format!(
                "Freeze for {}",
                format_duration(minutes as f64 * 60.0)
            ));
            self.go
                .set_sensitive((1..=MAX_FREEZE_MINUTES).contains(&minutes));
            return;
        }
        let now = deepwork_core::now();
        let target = self.current_until_target();
        self.date_row.set_subtitle(&target.format_date_label(now));
        let resolved = target
            .resolve()
            .and_then(|ts| target_to_minutes(ts, now, MAX_FREEZE_MINUTES, None, "12 hours"));
        match resolved {
            Ok(m) => {
                self.until_error.clear();
                let until = format_time(now + m as f64 * 60.0);
                let dur = format_duration(m as f64 * 60.0);
                self.until_preview
                    .set_label(&format!("Until {until} ({dur})"));
                self.go.set_label(&format!("Freeze until {until}"));
                self.go.set_sensitive(true);
            }
            Err(msg) => {
                if !self.until_error.is_showing(&msg) {
                    self.until_error.set(&msg);
                }
                self.until_preview.set_label("");
                self.go.set_label("Freeze");
                self.go.set_sensitive(false);
            }
        }
    }

    fn set_minutes(&self, m: u32) {
        self.state.borrow_mut().minutes = m;
        self.refresh();
    }

    fn on_mode_changed(&self, next_mode: u32) {
        let default_target = {
            let mut st = self.state.borrow_mut();
            st.mode = next_mode;
            if next_mode == MODE_UNTIL && !st.date_pinned {
                let def = default_until_target(deepwork_core::now(), st.minutes, None);
                st.set_until_date(def.year, def.month, def.day);
                st.updating = true;
                Some(def)
            } else {
                None
            }
        };
        let is_until = next_mode == MODE_UNTIL;
        self.toggles.widget.set_visible(!is_until);
        self.immediate_group.set_visible(!is_until);
        self.until_box.set_visible(is_until);
        if let Some(def) = default_target {
            self.until_hour.set_value(f64::from(def.hour));
            self.until_minute.set_value(f64::from(def.minute));
            self.state.borrow_mut().updating = false;
        }
        self.refresh();
    }

    fn on_until_time_changed(&self) {
        let (updating, date_pinned) = {
            let st = self.state.borrow();
            (st.updating, st.date_pinned)
        };
        if updating {
            return;
        }
        if !date_pinned
            && let Ok((next, _)) = next_local_occurrence(
                deepwork_core::now(),
                self.until_hour.value() as u8,
                self.until_minute.value() as u8,
            )
        {
            self.state
                .borrow_mut()
                .set_until_date(next.year, next.month, next.day);
        }
        self.refresh();
    }

    fn on_calendar_show(&self) {
        let date = {
            let mut st = self.state.borrow_mut();
            st.cal_syncing = true;
            st.until_date
        };
        select_calendar_date(&self.cal, date);
        self.state.borrow_mut().cal_syncing = false;
        self.cal.grab_focus();
    }

    fn on_calendar_day_selected(&self) {
        if self.state.borrow().cal_syncing {
            return;
        }
        let d = self.cal.date();
        self.state
            .borrow_mut()
            .pin_date(d.year() as i16, d.month() as i8, d.day_of_month() as i8);
        self.pop.popdown();
        self.refresh();
    }

    fn resolve_freeze_minutes(&self, mode: u32, minutes: u32, now: f64) -> Result<u32, String> {
        if mode == MODE_DURATION {
            return Ok(minutes);
        }
        self.current_until_target()
            .resolve()
            .and_then(|ts| target_to_minutes(ts, now, MAX_FREEZE_MINUTES, None, "12 hours"))
    }

    fn on_go_clicked(&self, ctx: &Rc<Ctx>, btn: &gtk::Button) {
        let focus_guard = AsyncFocusGuard::capture(btn);
        let now = deepwork_core::now();
        let (mode, minutes) = {
            let st = self.state.borrow();
            (st.mode, st.minutes)
        };
        let resolved_minutes = match self.resolve_freeze_minutes(mode, minutes, now) {
            Ok(m) => m,
            Err(msg) => {
                if !self.until_error.is_showing(&msg) {
                    self.until_error.set(&msg);
                }
                self.refresh();
                focus_guard.restore();
                return;
            }
        };
        self.present_confirm_dialog(ctx, mode, resolved_minutes, now, focus_guard);
    }

    fn present_confirm_dialog(
        &self,
        ctx: &Rc<Ctx>,
        mode: u32,
        minutes: u32,
        now: f64,
        focus_guard: AsyncFocusGuard,
    ) {
        let until = format_time(now + minutes as f64 * 60.0);
        let duration = format_duration(minutes as f64 * 60.0);
        let heading = if mode == MODE_UNTIL {
            format!("Freeze until {until}?")
        } else {
            format!("Freeze for {duration}?")
        };
        let body = format!(
            "Save your work first. Your screen will lock now for {duration} and keep locking until {until}. This can't be cancelled."
        );
        let d = adw::AlertDialog::new(Some(&heading), Some(&body));
        d.add_response("cancel", "Cancel");
        d.add_response("freeze", "Freeze");
        d.set_response_appearance("freeze", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));

        let (ctx2, section) = (ctx.clone(), self.clone());
        d.connect_response(None, move |_, r| {
            if r != "freeze" {
                return;
            }
            section.go.set_sensitive(false);
            let (section2, focus_guard) = (section.clone(), focus_guard.clone());
            ctx2.act(
                move |c| c.freeze(minutes),
                move |_| {
                    section2.refresh();
                    focus_guard.restore();
                },
            );
        });
        d.present(Some(&ctx.window));
    }

    fn connect_signals(&self, ctx: &Rc<Ctx>) {
        let s = self.clone();
        self.mode_toggles.connect_changed(move |next_mode| {
            s.on_mode_changed(next_mode);
        });

        let s = self.clone();
        self.toggles.connect_changed(move |m| {
            s.custom.set_value(m as f64);
            s.set_minutes(m);
        });

        let s = self.clone();
        self.custom.connect_value_notify(move |c| {
            let m = c.value() as u32;
            s.set_minutes(m);
            let matched = CHOICES.iter().find(|(x, _)| *x == m).map(|(x, _)| *x);
            s.toggles.set_active(matched);
        });

        for row in [&self.until_hour, &self.until_minute] {
            let s = self.clone();
            row.connect_value_notify(move |_| {
                s.on_until_time_changed();
            });
        }

        let s = self.clone();
        self.pop.connect_show(move |_| {
            s.on_calendar_show();
        });

        let s = self.clone();
        self.cal.connect_day_selected(move |_| {
            s.on_calendar_day_selected();
        });

        let (s, ctx) = (self.clone(), ctx.clone());
        self.go.connect_clicked(move |btn| {
            s.on_go_clicked(&ctx, btn);
        });
    }
}

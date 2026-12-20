//! "Freeze" page: lock the whole computer for a while.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::MAX_FREEZE_MINUTES;
use deepwork_core::until::{
    LocalDateTimeTarget, default_until_target, next_local_occurrence, target_to_minutes,
};
use deepwork_core::{format_clock, format_duration, format_time};

use crate::a11y;
use crate::util::{AsyncFocusGuard, FormError, WrapToggleGroup};
use crate::window::Ctx;

const MODE_DURATION: u32 = 0;
const MODE_UNTIL: u32 = 1;
const MODE_CHOICES: &[(u32, &str)] = &[(MODE_DURATION, "Duration"), (MODE_UNTIL, "Until")];

const CHOICES: &[(u32, &str)] = &[
    (15, "15 min"),
    (30, "30 min"),
    (60, "1 hour"),
    (120, "2 hours"),
    (240, "4 hours"),
];

const DESCRIPTION: &str = "Lock your whole computer for a while. The screen locks right away and \
     locks again every time it's unlocked, until the timer runs out. There's no way to end it early.";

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

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let mode = Rc::new(Cell::new(MODE_DURATION));
    let minutes = Rc::new(Cell::new(30u32));
    let init_now = deepwork_core::now();
    let init_target = default_until_target(init_now, 30, None);
    let until_date = Rc::new(Cell::new((
        init_target.year,
        init_target.month,
        init_target.day,
    )));
    let date_pinned = Rc::new(Cell::new(false));
    let updating = Rc::new(Cell::new(false));
    let cal_syncing = Rc::new(Cell::new(false));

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
    let group = adw::PreferencesGroup::new();
    group.add(&custom);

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

    updating.set(true);
    until_hour.set_value(f64::from(init_target.hour));
    until_minute.set_value(f64::from(init_target.minute));
    date_row.set_subtitle(&init_target.format_date_label(init_now));
    updating.set(false);

    let go = gtk::Button::builder()
        .label("Freeze for 30 min")
        .halign(gtk::Align::Center)
        .build();
    go.add_css_class("pill");
    go.add_css_class("destructive-action");

    let controls = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .build();
    controls.append(&mode_toggles.widget);
    controls.append(&toggles.widget);
    controls.append(&group);
    controls.append(&until_box);
    controls.append(&go);

    let countdown = gtk::Label::builder()
        .css_classes(["duration-big"])
        .visible(false)
        .build();
    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .build();
    inner.append(&countdown);
    inner.append(&controls);
    let clamp = adw::Clamp::builder()
        .maximum_size(480)
        .child(&inner)
        .build();

    let status = adw::StatusPage::builder()
        .icon_name("weather-snow-symbolic")
        .title("Freeze")
        .description(DESCRIPTION)
        .child(&clamp)
        .vexpand(true)
        .build();

    let current_until_target = {
        let (until_date, until_hour, until_minute) =
            (until_date.clone(), until_hour.clone(), until_minute.clone());
        move || {
            let (year, month, day) = until_date.get();
            LocalDateTimeTarget {
                year,
                month,
                day,
                hour: until_hour.value() as u8,
                minute: until_minute.value() as u8,
            }
        }
    };

    let refresh = {
        let (mode, minutes, go, date_row, until_preview, until_error, current_until_target) = (
            mode.clone(),
            minutes.clone(),
            go.clone(),
            date_row.clone(),
            until_preview.clone(),
            until_error.clone(),
            current_until_target.clone(),
        );
        move || {
            if mode.get() == MODE_DURATION {
                until_error.clear();
                let m = minutes.get();
                go.set_label(&format!("Freeze for {}", format_duration(m as f64 * 60.0)));
                go.set_sensitive((1..=MAX_FREEZE_MINUTES).contains(&m));
            } else {
                let now = deepwork_core::now();
                let target = current_until_target();
                date_row.set_subtitle(&target.format_date_label(now));
                let resolved = target.resolve().and_then(|ts| {
                    target_to_minutes(ts, now, MAX_FREEZE_MINUTES, None, "12 hours")
                });
                match resolved {
                    Ok(m) => {
                        until_error.clear();
                        let until = format_time(now + m as f64 * 60.0);
                        let dur = format_duration(m as f64 * 60.0);
                        until_preview.set_label(&format!("Until {until} ({dur})"));
                        go.set_label(&format!("Freeze until {until}"));
                        go.set_sensitive(true);
                    }
                    Err(msg) => {
                        if !until_error.is_showing(&msg) {
                            until_error.set(&msg);
                        }
                        until_preview.set_label("");
                        go.set_label("Freeze");
                        go.set_sensitive(false);
                    }
                }
            }
        }
    };

    let set_minutes = {
        let (minutes, refresh) = (minutes.clone(), refresh.clone());
        move |m: u32| {
            minutes.set(m);
            refresh();
        }
    };
    {
        let (
            mode,
            minutes,
            toggles_w,
            group,
            until_box,
            until_hour,
            until_minute,
            until_date,
            date_pinned,
            updating,
            refresh,
        ) = (
            mode.clone(),
            minutes.clone(),
            toggles.widget.clone(),
            group.clone(),
            until_box.clone(),
            until_hour.clone(),
            until_minute.clone(),
            until_date.clone(),
            date_pinned.clone(),
            updating.clone(),
            refresh.clone(),
        );
        mode_toggles.connect_changed(move |next_mode| {
            mode.set(next_mode);
            let is_until = next_mode == MODE_UNTIL;
            toggles_w.set_visible(!is_until);
            group.set_visible(!is_until);
            until_box.set_visible(is_until);
            if is_until && !date_pinned.get() {
                let def = default_until_target(deepwork_core::now(), minutes.get(), None);
                updating.set(true);
                until_hour.set_value(f64::from(def.hour));
                until_minute.set_value(f64::from(def.minute));
                until_date.set((def.year, def.month, def.day));
                updating.set(false);
            }
            refresh();
        });
    }
    {
        let (set_minutes, custom) = (set_minutes.clone(), custom.clone());
        toggles.connect_changed(move |m| {
            custom.set_value(m as f64);
            set_minutes(m);
        });
    }
    {
        let toggles = toggles.clone();
        custom.connect_value_notify(move |c| {
            let m = c.value() as u32;
            set_minutes(m);
            let matched = CHOICES.iter().find(|(x, _)| *x == m).map(|(x, _)| *x);
            toggles.set_active(matched);
        });
    }
    for row in [&until_hour, &until_minute] {
        let (until_hour, until_minute, until_date, date_pinned, updating, refresh) = (
            until_hour.clone(),
            until_minute.clone(),
            until_date.clone(),
            date_pinned.clone(),
            updating.clone(),
            refresh.clone(),
        );
        row.connect_value_notify(move |_| {
            if !updating.get() {
                if !date_pinned.get()
                    && let Ok((next, _)) = next_local_occurrence(
                        deepwork_core::now(),
                        until_hour.value() as u8,
                        until_minute.value() as u8,
                    )
                {
                    until_date.set((next.year, next.month, next.day));
                }
                refresh();
            }
        });
    }
    {
        let (cal, until_date, cal_syncing) = (cal.clone(), until_date.clone(), cal_syncing.clone());
        pop.connect_show(move |_| {
            cal_syncing.set(true);
            select_calendar_date(&cal, until_date.get());
            cal_syncing.set(false);
            cal.grab_focus();
        });
    }
    {
        let (until_date, date_pinned, cal_syncing, pop, refresh) = (
            until_date.clone(),
            date_pinned.clone(),
            cal_syncing.clone(),
            pop.clone(),
            refresh.clone(),
        );
        cal.connect_day_selected(move |cal| {
            if cal_syncing.get() {
                return;
            }
            let d = cal.date();
            until_date.set((d.year() as i16, d.month() as i8, d.day_of_month() as i8));
            date_pinned.set(true);
            pop.popdown();
            refresh();
        });
    }
    {
        let (ctx, mode, minutes, current_until_target, until_error, refresh) = (
            ctx.clone(),
            mode.clone(),
            minutes.clone(),
            current_until_target.clone(),
            until_error.clone(),
            refresh.clone(),
        );
        go.connect_clicked(move |btn| {
            let focus_guard = AsyncFocusGuard::capture(btn);
            let now = deepwork_core::now();
            let m = if mode.get() == MODE_DURATION {
                minutes.get()
            } else {
                let target = current_until_target();
                match target.resolve().and_then(|ts| {
                    target_to_minutes(ts, now, MAX_FREEZE_MINUTES, None, "12 hours")
                }) {
                    Ok(m) => m,
                    Err(msg) => {
                        if !until_error.is_showing(&msg) {
                            until_error.set(&msg);
                        }
                        refresh();
                        focus_guard.restore();
                        return;
                    }
                }
            };
            let until = format_time(now + m as f64 * 60.0);
            let duration = format_duration(m as f64 * 60.0);
            let d = adw::AlertDialog::new(
                Some(&if mode.get() == MODE_UNTIL {
                    format!("Freeze until {until}?")
                } else {
                    format!("Freeze for {duration}?")
                }),
                Some(&format!(
                    "Save your work first. Your screen will lock now for {duration} and keep locking until {until}. This can't be cancelled."
                )),
            );
            d.add_response("cancel", "Cancel");
            d.add_response("freeze", "Freeze");
            d.set_response_appearance("freeze", adw::ResponseAppearance::Destructive);
            d.set_default_response(Some("cancel"));
            let (ctx2, btn, refresh2) = (ctx.clone(), btn.clone(), refresh.clone());
            d.connect_response(None, move |_, r| {
                if r == "freeze" {
                    btn.set_sensitive(false);
                    let (refresh3, focus_guard) = (refresh2.clone(), focus_guard.clone());
                    ctx2.act(
                        move |c| c.freeze(m),
                        move |_| {
                            refresh3();
                            focus_guard.restore();
                        },
                    );
                }
            });
            d.present(Some(&ctx.window));
        });
    }

    let update = {
        let ctx = ctx.clone();
        let status = status.clone();
        move || {
            let Some(s) = ctx.store.status() else { return };
            let now = deepwork_core::now();
            let frozen = s.frozen_until > now;
            let caps = ctx.store.capabilities();
            controls.set_sensitive(caps.freeze);
            status.set_description(Some(&if caps.freeze {
                DESCRIPTION.to_string()
            } else {
                format!("Freeze isn't available on {} yet.", caps.os)
            }));
            controls.set_visible(!frozen);
            countdown.set_visible(frozen);
            if frozen {
                let until = format_time(s.frozen_until);
                status.set_title(&format!("Frozen until {until}"));
                countdown.set_label(&format_clock(s.frozen_until - now));
                ctx.announce_change(
                    "freeze_state",
                    &format!("frozen:{until}"),
                    Some(&format!(
                        "Frozen until {until}. Your computer stays locked."
                    )),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            } else {
                status.set_title("Freeze");
                ctx.announce_change(
                    "freeze_state",
                    "not_frozen",
                    Some("Freeze ended."),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&status));
    tv.upcast()
}

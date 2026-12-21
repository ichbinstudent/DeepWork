use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{LockKind, MAX_SESSION_MINUTES, PomodoroOverride};
use deepwork_core::protocol::BlockStatus;
use deepwork_core::until::{
    LocalDateTimeTarget, default_until_target, next_local_occurrence, target_to_minutes,
};
use deepwork_core::{format_duration, format_time};

use super::timers::DebounceTimer;
use super::{DEBOUNCE, big_button, bind_spin_activate, dialog_shell, vbox};
use crate::a11y;
use crate::announce::format_duration_announcement;
use crate::util::{
    AsyncFocusGuard, FormError, WrapToggleGroup, decorative_icon, present_dialog_with_focus,
};
use crate::window::Ctx;

const MODE_DURATION: u32 = 0;
const MODE_UNTIL: u32 = 1;
const MODE_LATER: u32 = 2;
const MODE_CHOICES: &[(u32, &str)] = &[
    (MODE_DURATION, "Duration"),
    (MODE_UNTIL, "Until"),
    (MODE_LATER, "Start Later"),
];

const LATER_END_DURATION: u32 = 0;
const LATER_END_UNTIL: u32 = 1;
const LATER_END_CHOICES: &[(u32, &str)] = &[
    (LATER_END_DURATION, "Duration"),
    (LATER_END_UNTIL, "End time"),
];

const PRESETS: &[(u32, &str)] = &[
    (15, "15m"),
    (25, "25m"),
    (45, "45m"),
    (60, "1h"),
    (120, "2h"),
    (240, "4h"),
    (480, "8h"),
];

pub(super) const DEFAULT_SESSION_POMODORO: PomodoroOverride = PomodoroOverride {
    break_every: 25,
    break_length: 5,
    long_break_length: 15,
    long_break_every: 4,
};

/// Total session minutes needed for `rounds` focus intervals under `pomo`
/// (including the `rounds - 1` short/long breaks between focus intervals).
pub(super) fn pomodoro_rounds_minutes(pomo: PomodoroOverride, rounds: u32) -> u32 {
    if rounds == 0 || pomo.break_every == 0 {
        return 0;
    }
    let focus = rounds.saturating_mul(pomo.break_every);
    let breaks_count = rounds - 1;
    let breaks = if pomo.has_long_breaks() {
        let long_breaks = breaks_count / pomo.long_break_every;
        let short_breaks = breaks_count - long_breaks;
        short_breaks
            .saturating_mul(pomo.break_length)
            .saturating_add(long_breaks.saturating_mul(pomo.long_break_length))
    } else {
        breaks_count.saturating_mul(pomo.break_length)
    };
    focus.saturating_add(breaks).min(MAX_SESSION_MINUTES)
}

pub(super) fn format_pomodoro_rhythm(pomo: PomodoroOverride) -> String {
    if pomo.has_long_breaks() {
        format!(
            "{}m focus · {}m break · {}m long every {}",
            pomo.break_every, pomo.break_length, pomo.long_break_length, pomo.long_break_every
        )
    } else {
        format!("{}m focus · {}m break", pomo.break_every, pomo.break_length)
    }
}

/// Compute the `Request::StartBlock` Pomodoro override for a session launch.
pub(super) fn start_pomodoro_override(
    current: &BlockStatus,
    want_on: bool,
    session_pomo: PomodoroOverride,
) -> Option<PomodoroOverride> {
    let config_on = current.config.pomodoro_config().is_enabled();
    if want_on {
        if config_on || current.pomodoro.is_some() {
            None
        } else {
            Some(session_pomo)
        }
    } else if config_on || current.pomodoro.is_some() {
        Some(PomodoroOverride::disabled())
    } else {
        None
    }
}

fn active_min_end(block: &BlockStatus, now: f64) -> Option<f64> {
    block
        .active
        .then(|| block.session_until.max(block.window_end.unwrap_or(0.0)))
        .filter(|&end| end > now)
}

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

/// Minutes from now so that "add time" extends a running session by `m`.
pub fn effective_minutes(block: &BlockStatus, m: u32) -> u32 {
    let left = block.session_until - deepwork_core::now();
    if left > 0.0 {
        (left / 60.0).ceil() as u32 + m
    } else {
        m
    }
}

/// Ask for explicit confirmation showing the exact unlock timestamp and
/// equivalent duration before starting or extending a Strict or Hardcore block.
pub fn confirm_strict_start(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    minutes: u32,
    extending: bool,
    on_confirm: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    let end = (deepwork_core::now() + minutes as f64 * 60.0).max(block.window_end.unwrap_or(0.0));
    let until = format_time(end);
    let duration = format_duration(minutes as f64 * 60.0);
    let is_hardcore = block.config.lock == LockKind::Hardcore;
    let heading = match (extending, is_hardcore) {
        (true, true) => "Extend hardcore block?",
        (true, false) => "Extend strict block?",
        (false, true) => "Start hardcore block?",
        (false, false) => "Start strict block?",
    };
    let body = if extending {
        format!(
            "“{}” uses {} lock and will stay locked for {duration}, until {until}.\n\n\
             Time added to a running strict block cannot be taken away.",
            block.config.name,
            block.config.lock.label(),
        )
    } else {
        format!(
            "“{}” uses {} lock and will stay locked for {duration}, until {until}.\n\n{}\n\n\
             You will have 60 seconds after starting to undo it before the lock activates.",
            block.config.name,
            block.config.lock.label(),
            block.config.lock.description(),
        )
    };
    let d = adw::AlertDialog::new(Some(heading), Some(&body));
    d.add_response("cancel", "Cancel");
    d.add_response(
        "confirm",
        if extending { "Add Time" } else { "Start Block" },
    );
    d.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(None, move |_, resp| {
        if resp == "confirm" {
            on_confirm();
        } else {
            on_cancel();
        }
    });
    d.present(Some(&ctx.window));
}

/// Ask for explicit confirmation showing the exact scheduled window and
/// equivalent duration before scheduling a Strict or Hardcore one-off session.
pub fn confirm_strict_schedule(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    start_ts: f64,
    end_ts: f64,
    on_confirm: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    let start = format_time(start_ts);
    let end = format_time(end_ts);
    let duration = format_duration((end_ts - start_ts).max(0.0));
    let is_hardcore = block.config.lock == LockKind::Hardcore;
    let heading = if is_hardcore {
        "Schedule hardcore block?"
    } else {
        "Schedule strict block?"
    };
    let body = format!(
        "“{}” uses {} lock and will run for {duration}, from {start} to {end}.\n\n{}\n\n\
         Once it starts, it cannot be stopped until {end}.",
        block.config.name,
        block.config.lock.label(),
        block.config.lock.description(),
    );
    let d = adw::AlertDialog::new(Some(heading), Some(&body));
    d.add_response("cancel", "Cancel");
    d.add_response("confirm", "Schedule Block");
    d.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(None, move |_, resp| {
        if resp == "confirm" {
            on_confirm();
        } else {
            on_cancel();
        }
    });
    d.present(Some(&ctx.window));
}

pub fn start(ctx: &Rc<Ctx>, block: &BlockStatus, initial_minutes: Option<u32>) {
    let extending = block.active;
    let title = if extending { "Add time" } else { "Start block" };
    let content = vbox(18);

    let prompt = if extending {
        format!("Keep “{}” on for longer", block.config.name)
    } else {
        format!("How long should “{}” run?", block.config.name)
    };
    let heading = a11y::heading_label(&prompt, 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let mode_toggles = WrapToggleGroup::new(MODE_CHOICES);
    a11y::set_label(
        mode_toggles.widget.upcast_ref::<gtk::Widget>(),
        "Timer mode",
    );
    mode_toggles.set_active(Some(MODE_DURATION));
    content.append(&mode_toggles.widget);

    let big = gtk::Label::builder().css_classes(["duration-big"]).build();
    let ends = gtk::Label::builder().css_classes(["muted-text"]).build();
    let big_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    big_box.append(&big);
    big_box.append(&ends);
    content.append(&big_box);

    let later_hour = adw::SpinRow::with_range(0.0, 23.0, 1.0);
    later_hour.set_title("Start hour");
    let later_minute = adw::SpinRow::with_range(0.0, 59.0, 5.0);
    later_minute.set_title("Start minute");
    let later_date_row = adw::ActionRow::builder().title("Start date").build();
    let later_cal = gtk::Calendar::new();
    a11y::set_label(&later_cal, "Start date");
    let later_pop = gtk::Popover::builder().child(&later_cal).build();
    let later_date_btn = gtk::MenuButton::builder()
        .icon_name("x-office-calendar-symbolic")
        .tooltip_text("Choose start date")
        .popover(&later_pop)
        .valign(gtk::Align::Center)
        .build();
    a11y::set_label(&later_date_btn, "Choose start date");
    later_date_btn.add_css_class("flat");
    later_date_row.add_suffix(&later_date_btn);

    let later_start_group = adw::PreferencesGroup::builder().title("Starts at").build();
    later_start_group.add(&later_hour);
    later_start_group.add(&later_minute);
    later_start_group.add(&later_date_row);
    let later_error = FormError::new(&later_start_group);

    let later_end_toggles = WrapToggleGroup::new(LATER_END_CHOICES);
    a11y::set_label(
        later_end_toggles.widget.upcast_ref::<gtk::Widget>(),
        "Scheduled session length mode",
    );
    later_end_toggles.set_active(Some(LATER_END_DURATION));

    let later_start_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .visible(false)
        .build();
    later_start_box.append(&later_start_group);
    later_start_box.append(later_error.widget());
    later_start_box.append(&later_end_toggles.widget);
    content.append(&later_start_box);

    let toggles = WrapToggleGroup::new(PRESETS);
    a11y::set_label(
        toggles.widget.upcast_ref::<gtk::Widget>(),
        "Duration presets",
    );
    content.append(&toggles.widget);

    let hours = adw::SpinRow::with_range(0.0, 24.0 * 30.0, 1.0);
    hours.set_title("Hours");
    let minutes = adw::SpinRow::with_range(0.0, 59.0, 5.0);
    minutes.set_title("Minutes");
    let group = adw::PreferencesGroup::new();
    group.add(&hours);
    group.add(&minutes);
    content.append(&group);

    let until_hour = adw::SpinRow::with_range(0.0, 23.0, 1.0);
    until_hour.set_title("Hour");
    let until_minute = adw::SpinRow::with_range(0.0, 59.0, 5.0);
    until_minute.set_title("Minute");
    let date_row = adw::ActionRow::builder().title("Date").build();
    let cal = gtk::Calendar::new();
    a11y::set_label(&cal, "Target date");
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
    until_box.append(&until_group);
    until_box.append(until_error.widget());
    content.append(&until_box);

    let saved_pomo = block.config.pomodoro_config();
    let session_pomo = if saved_pomo.is_enabled() {
        saved_pomo
    } else {
        DEFAULT_SESSION_POMODORO
    };
    let initial_pomo_on = if extending {
        block.pomodoro.is_some()
    } else {
        saved_pomo.is_enabled()
    };
    let pomo_switch = adw::SwitchRow::builder()
        .title("Pomodoro breaks")
        .subtitle(format_pomodoro_rhythm(session_pomo))
        .active(initial_pomo_on)
        .build();
    if extending && block.locked && !initial_pomo_on {
        pomo_switch.set_sensitive(false);
        pomo_switch.set_subtitle("Locked: Pomodoro breaks can't be added while running");
    }
    let rounds_row = adw::SpinRow::with_range(0.0, 24.0, 1.0);
    rounds_row.set_title("Work rounds");
    rounds_row.set_subtitle("0 to set duration manually");
    rounds_row.set_value(0.0);
    rounds_row.set_visible(initial_pomo_on);
    let pomo_group = adw::PreferencesGroup::new();
    pomo_group.add(&pomo_switch);
    pomo_group.add(&rounds_row);
    content.append(&pomo_group);

    let lock = block.config.lock;
    let lock_row = adw::ActionRow::builder()
        .title(lock.label())
        .subtitle(if lock == LockKind::None {
            "No lock: you can stop this block whenever you want. Pick a lock in the block's settings."
        } else {
            lock.description()
        })
        .build();
    lock_row.add_prefix(&decorative_icon(if lock == LockKind::None {
        "changes-allow-symbolic"
    } else {
        "changes-prevent-symbolic"
    }));
    let lock_group = adw::PreferencesGroup::new();
    lock_group.add(&lock_row);
    if extending {
        lock_group.set_description(Some(
            "Time can be added to a running block but never taken away.",
        ));
    }
    content.append(&lock_group);

    let go = big_button(
        if extending {
            "Add time"
        } else {
            "Start blocking"
        },
        "suggested-action",
    );
    content.append(&go);

    let dialog = dialog_shell(title, 460, &content);

    let initial = initial_minutes.unwrap_or_else(|| {
        if extending {
            crate::prefs::DEFAULT_DURATION_MINUTES
        } else {
            crate::prefs::last_duration_minutes()
        }
    });
    let init_now = deepwork_core::now();
    let init_target = default_until_target(init_now, initial, active_min_end(block, init_now));
    let init_later_start = default_until_target(init_now, 60, None);
    let mode = Rc::new(Cell::new(MODE_DURATION));
    let later_end_mode = Rc::new(Cell::new(LATER_END_DURATION));
    let total = Rc::new(Cell::new(initial));
    let until_date = Rc::new(Cell::new((
        init_target.year,
        init_target.month,
        init_target.day,
    )));
    let date_pinned = Rc::new(Cell::new(false));
    let later_start_date = Rc::new(Cell::new((
        init_later_start.year,
        init_later_start.month,
        init_later_start.day,
    )));
    let later_date_pinned = Rc::new(Cell::new(false));
    let updating = Rc::new(Cell::new(false));
    let cal_syncing = Rc::new(Cell::new(false));
    let later_cal_syncing = Rc::new(Cell::new(false));
    let debounce = DebounceTimer::new(&dialog, DEBOUNCE);
    let in_flight = Rc::new(Cell::new(false));

    updating.set(true);
    until_hour.set_value(f64::from(init_target.hour));
    until_minute.set_value(f64::from(init_target.minute));
    date_row.set_subtitle(&init_target.format_date_label(init_now));
    later_hour.set_value(f64::from(init_later_start.hour));
    later_minute.set_value(f64::from(init_later_start.minute));
    later_date_row.set_subtitle(&init_later_start.format_date_label(init_now));
    updating.set(false);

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

    let current_later_start_target = {
        let (later_start_date, later_hour, later_minute) = (
            later_start_date.clone(),
            later_hour.clone(),
            later_minute.clone(),
        );
        move || {
            let (year, month, day) = later_start_date.get();
            LocalDateTimeTarget {
                year,
                month,
                day,
                hour: later_hour.value() as u8,
                minute: later_minute.value() as u8,
            }
        }
    };

    let resolve_later_window = {
        let (later_end_mode, total, current_later_start_target, current_until_target) = (
            later_end_mode.clone(),
            total.clone(),
            current_later_start_target.clone(),
            current_until_target.clone(),
        );
        move |now: f64| -> Result<(f64, f64), (bool, String)> {
            let start_target = current_later_start_target();
            let start_ts = start_target.resolve().map_err(|e| (true, e))?;
            if !start_ts.is_finite() || start_ts <= now {
                return Err((true, "Choose a start time in the future".into()));
            }
            if later_end_mode.get() == LATER_END_DURATION {
                let m = total.get();
                if m == 0 || m > MAX_SESSION_MINUTES {
                    return Err((true, "Pick a duration between 1 minute and 30 days".into()));
                }
                Ok((start_ts, start_ts + m as f64 * 60.0))
            } else {
                let end_target = current_until_target();
                let end_ts = end_target.resolve().map_err(|e| (false, e))?;
                target_to_minutes(end_ts, start_ts, MAX_SESSION_MINUTES, None, "30 days")
                    .map_err(|e| (false, e))?;
                Ok((start_ts, end_ts))
            }
        }
    };

    let refresh = {
        let (
            ctx,
            big,
            ends,
            mode,
            later_end_mode,
            total,
            go,
            block,
            debounce,
            in_flight,
            date_row,
            later_date_row,
            until_error,
            later_error,
            current_until_target,
            current_later_start_target,
            resolve_later_window,
        ) = (
            ctx.clone(),
            big.clone(),
            ends.clone(),
            mode.clone(),
            later_end_mode.clone(),
            total.clone(),
            go.clone(),
            block.clone(),
            debounce,
            in_flight.clone(),
            date_row.clone(),
            later_date_row.clone(),
            until_error.clone(),
            later_error.clone(),
            current_until_target.clone(),
            current_later_start_target.clone(),
            resolve_later_window.clone(),
        );
        move |announce: bool| {
            let now = deepwork_core::now();
            let current = ctx.store.block(&block.id).unwrap_or_else(|| block.clone());
            let active_mode = mode.get();
            go.set_label(if active_mode == MODE_LATER {
                "Schedule block"
            } else if extending {
                "Add time"
            } else {
                "Start blocking"
            });
            if active_mode == MODE_DURATION {
                until_error.clear();
                later_error.clear();
                let m = total.get();
                let duration = format_duration(m as f64 * 60.0);
                big.set_label(&duration);
                // The block may stay on longer anyway because of its schedule.
                let end = (now + effective_minutes(&current, m) as f64 * 60.0)
                    .max(current.window_end.unwrap_or(0.0));
                let ends_text = format!("until {}", format_time(end));
                ends.set_label(&ends_text);
                go.set_sensitive(!in_flight.get() && m > 0);
                if announce {
                    let msg = format_duration_announcement(&duration, &ends_text);
                    let ctx = ctx.clone();
                    debounce.schedule(move || {
                        ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                    });
                }
            } else if active_mode == MODE_UNTIL {
                later_error.clear();
                let target = current_until_target();
                date_row.set_subtitle(&target.format_date_label(now));
                let min_after = active_min_end(&current, now);
                let resolved = target.resolve().and_then(|ts| {
                    target_to_minutes(ts, now, MAX_SESSION_MINUTES, min_after, "30 days")
                });
                match resolved {
                    Ok(m) => {
                        until_error.clear();
                        let end = (now + m as f64 * 60.0).max(current.window_end.unwrap_or(0.0));
                        let until_text = format_time(end);
                        let dur_text = format!("for {}", format_duration(m as f64 * 60.0));
                        big.set_label(&until_text);
                        ends.set_label(&dur_text);
                        go.set_sensitive(!in_flight.get());
                        if announce {
                            let msg = format_duration_announcement(
                                &dur_text,
                                &format!("until {until_text}"),
                            );
                            let ctx = ctx.clone();
                            debounce.schedule(move || {
                                ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                            });
                        }
                    }
                    Err(msg) => {
                        if !until_error.is_showing(&msg) {
                            until_error.set(&msg);
                        }
                        let preview = target
                            .resolve()
                            .ok()
                            .map(format_time)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "—".into());
                        big.set_label(&preview);
                        ends.set_label("");
                        go.set_sensitive(false);
                    }
                }
            } else {
                let start_target = current_later_start_target();
                later_date_row.set_subtitle(&start_target.format_date_label(now));
                if later_end_mode.get() == LATER_END_UNTIL {
                    let end_target = current_until_target();
                    date_row.set_subtitle(&end_target.format_date_label(now));
                }
                match resolve_later_window(now) {
                    Ok((start_ts, end_ts)) => {
                        later_error.clear();
                        until_error.clear();
                        let start_text = format_time(start_ts);
                        let end_text = format_time(end_ts);
                        let dur_text = format_duration((end_ts - start_ts).max(0.0));
                        let big_text = format!("Starts {start_text}");
                        let sub_text = format!("for {dur_text} · until {end_text}");
                        big.set_label(&big_text);
                        ends.set_label(&sub_text);
                        go.set_sensitive(!in_flight.get());
                        if announce {
                            let msg = format_duration_announcement(
                                &format!("for {dur_text}"),
                                &format!("from {start_text} to {end_text}"),
                            );
                            let ctx = ctx.clone();
                            debounce.schedule(move || {
                                ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                            });
                        }
                    }
                    Err((is_start_err, msg)) => {
                        if is_start_err {
                            until_error.clear();
                            if !later_error.is_showing(&msg) {
                                later_error.set(&msg);
                            }
                        } else {
                            later_error.clear();
                            if !until_error.is_showing(&msg) {
                                until_error.set(&msg);
                            }
                        }
                        let preview = start_target
                            .resolve()
                            .ok()
                            .map(format_time)
                            .filter(|s| !s.is_empty())
                            .map(|t| format!("Starts {t}"))
                            .unwrap_or_else(|| "—".into());
                        big.set_label(&preview);
                        ends.set_label("");
                        go.set_sensitive(false);
                    }
                }
            }
        }
    };
    let set_total = {
        let (hours, minutes, toggles, total, updating, refresh) = (
            hours.clone(),
            minutes.clone(),
            toggles.clone(),
            total.clone(),
            updating.clone(),
            refresh.clone(),
        );
        move |m: u32, from_toggle: bool, announce: bool| {
            total.set(m);
            updating.set(true);
            hours.set_value((m / 60) as f64);
            minutes.set_value((m % 60) as f64);
            if !from_toggle {
                let matched = PRESETS.iter().find(|(p, _)| *p == m).map(|(p, _)| *p);
                toggles.set_active(matched);
            }
            updating.set(false);
            refresh(announce);
        }
    };
    let sync_mode_visibility = {
        let (
            mode,
            later_end_mode,
            toggles_w,
            group,
            until_box,
            later_start_box,
            pomo_group,
            pomo_switch,
            rounds_row,
        ) = (
            mode.clone(),
            later_end_mode.clone(),
            toggles.widget.clone(),
            group.clone(),
            until_box.clone(),
            later_start_box.clone(),
            pomo_group.clone(),
            pomo_switch.clone(),
            rounds_row.clone(),
        );
        move || {
            let m = mode.get();
            let is_later = m == MODE_LATER;
            let show_duration =
                m == MODE_DURATION || (is_later && later_end_mode.get() == LATER_END_DURATION);
            let show_until =
                m == MODE_UNTIL || (is_later && later_end_mode.get() == LATER_END_UNTIL);
            later_start_box.set_visible(is_later);
            toggles_w.set_visible(show_duration);
            group.set_visible(show_duration);
            until_box.set_visible(show_until);
            pomo_group.set_visible(!is_later);
            rounds_row.set_visible(pomo_switch.is_active() && m == MODE_DURATION);
        }
    };
    {
        let (
            ctx,
            block,
            mode,
            total,
            until_hour,
            until_minute,
            until_date,
            date_pinned,
            later_hour,
            later_minute,
            later_start_date,
            later_date_pinned,
            updating,
            sync_mode_visibility,
            refresh,
        ) = (
            ctx.clone(),
            block.clone(),
            mode.clone(),
            total.clone(),
            until_hour.clone(),
            until_minute.clone(),
            until_date.clone(),
            date_pinned.clone(),
            later_hour.clone(),
            later_minute.clone(),
            later_start_date.clone(),
            later_date_pinned.clone(),
            updating.clone(),
            sync_mode_visibility.clone(),
            refresh.clone(),
        );
        mode_toggles.connect_changed(move |next_mode| {
            mode.set(next_mode);
            sync_mode_visibility();
            let now = deepwork_core::now();
            if next_mode == MODE_UNTIL && !date_pinned.get() {
                let current = ctx.store.block(&block.id).unwrap_or_else(|| block.clone());
                let def = default_until_target(now, total.get(), active_min_end(&current, now));
                updating.set(true);
                until_hour.set_value(f64::from(def.hour));
                until_minute.set_value(f64::from(def.minute));
                until_date.set((def.year, def.month, def.day));
                updating.set(false);
            } else if next_mode == MODE_LATER && !later_date_pinned.get() {
                let def_start = default_until_target(now, 60, None);
                updating.set(true);
                later_hour.set_value(f64::from(def_start.hour));
                later_minute.set_value(f64::from(def_start.minute));
                later_start_date.set((def_start.year, def_start.month, def_start.day));
                if !date_pinned.get()
                    && let Ok(start_ts) = def_start.resolve()
                {
                    let def_end = default_until_target(start_ts, total.get(), None);
                    until_hour.set_value(f64::from(def_end.hour));
                    until_minute.set_value(f64::from(def_end.minute));
                    until_date.set((def_end.year, def_end.month, def_end.day));
                }
                updating.set(false);
            }
            refresh(true);
        });
    }
    {
        let (
            later_end_mode,
            total,
            until_hour,
            until_minute,
            until_date,
            date_pinned,
            updating,
            current_later_start_target,
            sync_mode_visibility,
            refresh,
        ) = (
            later_end_mode.clone(),
            total.clone(),
            until_hour.clone(),
            until_minute.clone(),
            until_date.clone(),
            date_pinned.clone(),
            updating.clone(),
            current_later_start_target.clone(),
            sync_mode_visibility,
            refresh.clone(),
        );
        later_end_toggles.connect_changed(move |next_end_mode| {
            later_end_mode.set(next_end_mode);
            sync_mode_visibility();
            if next_end_mode == LATER_END_UNTIL
                && !date_pinned.get()
                && let Ok(start_ts) = current_later_start_target().resolve()
            {
                let def_end = default_until_target(start_ts, total.get(), None);
                updating.set(true);
                until_hour.set_value(f64::from(def_end.hour));
                until_minute.set_value(f64::from(def_end.minute));
                until_date.set((def_end.year, def_end.month, def_end.day));
                updating.set(false);
            }
            refresh(true);
        });
    }
    {
        let (updating, rounds_row, set_total) =
            (updating.clone(), rounds_row.clone(), set_total.clone());
        toggles.connect_changed(move |m| {
            if !updating.get() {
                updating.set(true);
                rounds_row.set_value(0.0);
                updating.set(false);
                set_total(m, true, true);
            }
        });
    }
    for row in [&hours, &minutes] {
        let (hours, minutes, updating, rounds_row, set_total) = (
            hours.clone(),
            minutes.clone(),
            updating.clone(),
            rounds_row.clone(),
            set_total.clone(),
        );
        row.connect_value_notify(move |_| {
            if !updating.get() {
                updating.set(true);
                rounds_row.set_value(0.0);
                updating.set(false);
                set_total(
                    hours.value() as u32 * 60 + minutes.value() as u32,
                    false,
                    true,
                );
            }
        });
    }
    {
        let (mode, updating, rounds_row, set_total) = (
            mode.clone(),
            updating.clone(),
            rounds_row.clone(),
            set_total.clone(),
        );
        pomo_switch.connect_active_notify(move |sw| {
            let active = sw.is_active();
            rounds_row.set_visible(active && mode.get() == MODE_DURATION);
            if !active {
                updating.set(true);
                rounds_row.set_value(0.0);
                updating.set(false);
            } else {
                let r = rounds_row.value() as u32;
                if r > 0 {
                    set_total(pomodoro_rounds_minutes(session_pomo, r), false, true);
                }
            }
        });
    }
    {
        let (updating, set_total) = (updating.clone(), set_total.clone());
        rounds_row.connect_value_notify(move |row| {
            if !updating.get() {
                let r = row.value() as u32;
                if r > 0 {
                    set_total(pomodoro_rounds_minutes(session_pomo, r), false, true);
                }
            }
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
                refresh(true);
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
            refresh(true);
        });
    }
    for row in [&later_hour, &later_minute] {
        let (later_hour, later_minute, later_start_date, later_date_pinned, updating, refresh) = (
            later_hour.clone(),
            later_minute.clone(),
            later_start_date.clone(),
            later_date_pinned.clone(),
            updating.clone(),
            refresh.clone(),
        );
        row.connect_value_notify(move |_| {
            if !updating.get() {
                if !later_date_pinned.get()
                    && let Ok((next, _)) = next_local_occurrence(
                        deepwork_core::now(),
                        later_hour.value() as u8,
                        later_minute.value() as u8,
                    )
                {
                    later_start_date.set((next.year, next.month, next.day));
                }
                refresh(true);
            }
        });
    }
    {
        let (later_cal, later_start_date, later_cal_syncing) = (
            later_cal.clone(),
            later_start_date.clone(),
            later_cal_syncing.clone(),
        );
        later_pop.connect_show(move |_| {
            later_cal_syncing.set(true);
            select_calendar_date(&later_cal, later_start_date.get());
            later_cal_syncing.set(false);
            later_cal.grab_focus();
        });
    }
    {
        let (later_start_date, later_date_pinned, later_cal_syncing, later_pop, refresh) = (
            later_start_date.clone(),
            later_date_pinned.clone(),
            later_cal_syncing.clone(),
            later_pop.clone(),
            refresh.clone(),
        );
        later_cal.connect_day_selected(move |cal| {
            if later_cal_syncing.get() {
                return;
            }
            let d = cal.date();
            later_start_date.set((d.year() as i16, d.month() as i8, d.day_of_month() as i8));
            later_date_pinned.set(true);
            later_pop.popdown();
            refresh(true);
        });
    }
    set_total(initial, false, false);

    {
        let (
            ctx,
            dialog,
            id,
            name,
            mode,
            total,
            in_flight,
            block_snapshot,
            current_until_target,
            resolve_later_window,
            until_error,
            later_error,
            pomo_switch,
            refresh,
        ) = (
            ctx.clone(),
            dialog.clone(),
            block.id.clone(),
            block.config.name.clone(),
            mode.clone(),
            total.clone(),
            in_flight.clone(),
            block.clone(),
            current_until_target.clone(),
            resolve_later_window,
            until_error.clone(),
            later_error.clone(),
            pomo_switch.clone(),
            refresh.clone(),
        );
        go.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            let current = ctx
                .store
                .block(&id)
                .unwrap_or_else(|| block_snapshot.clone());
            if mode.get() == MODE_LATER {
                let now = deepwork_core::now();
                let (start_ts, end_ts) = match resolve_later_window(now) {
                    Ok(window) => window,
                    Err((is_start_err, msg)) => {
                        if is_start_err {
                            if !later_error.is_showing(&msg) {
                                later_error.set(&msg);
                            }
                        } else if !until_error.is_showing(&msg) {
                            until_error.set(&msg);
                        }
                        refresh(false);
                        focus_guard.restore();
                        return;
                    }
                };
                in_flight.set(true);
                btn.set_sensitive(false);
                let run_schedule = {
                    let (ctx2, dialog, id_rpc, name, in_flight, refresh, focus_guard) = (
                        ctx.clone(),
                        dialog.clone(),
                        id.clone(),
                        name.clone(),
                        in_flight.clone(),
                        refresh.clone(),
                        focus_guard.clone(),
                    );
                    move || {
                        let (ctx3, dialog, id_rpc, name, in_flight, refresh, focus_guard) = (
                            ctx2.clone(),
                            dialog.clone(),
                            id_rpc.clone(),
                            name.clone(),
                            in_flight.clone(),
                            refresh.clone(),
                            focus_guard.clone(),
                        );
                        ctx2.act(
                            move |c| c.schedule_session(&id_rpc, start_ts, end_ts),
                            move |res| {
                                in_flight.set(false);
                                if res.is_some() {
                                    dialog.close();
                                    ctx3.toast(&format!(
                                        "Scheduled “{name}” for {} – {}",
                                        format_time(start_ts),
                                        format_time(end_ts)
                                    ));
                                } else {
                                    refresh(false);
                                    focus_guard.restore();
                                }
                            },
                        );
                    }
                };
                if current.config.lock.is_strict() {
                    let (in_flight_cancel, refresh_cancel, focus_guard_cancel) =
                        (in_flight.clone(), refresh.clone(), focus_guard.clone());
                    confirm_strict_schedule(
                        &ctx,
                        &current,
                        start_ts,
                        end_ts,
                        run_schedule,
                        move || {
                            in_flight_cancel.set(false);
                            refresh_cancel(false);
                            focus_guard_cancel.restore();
                        },
                    );
                } else {
                    run_schedule();
                }
                return;
            }
            let pomo_override =
                start_pomodoro_override(&current, pomo_switch.is_active(), session_pomo);
            let (minutes, pref_minutes) = if mode.get() == MODE_DURATION {
                let chosen = total.get();
                if chosen == 0 {
                    return;
                }
                (
                    effective_minutes(&current, chosen),
                    (!extending).then_some(chosen),
                )
            } else {
                let now = deepwork_core::now();
                let target = current_until_target();
                let min_after = active_min_end(&current, now);
                match target.resolve().and_then(|ts| {
                    target_to_minutes(ts, now, MAX_SESSION_MINUTES, min_after, "30 days")
                }) {
                    Ok(m) => (m, None),
                    Err(msg) => {
                        if !until_error.is_showing(&msg) {
                            until_error.set(&msg);
                        }
                        refresh(false);
                        focus_guard.restore();
                        return;
                    }
                }
            };
            in_flight.set(true);
            btn.set_sensitive(false);
            let run_start = {
                let (ctx2, dialog, id_rpc, id_done, name, in_flight, refresh, focus_guard) = (
                    ctx.clone(),
                    dialog.clone(),
                    id.clone(),
                    id.clone(),
                    name.clone(),
                    in_flight.clone(),
                    refresh.clone(),
                    focus_guard.clone(),
                );
                move || {
                    let (ctx3, dialog, id_rpc, id_done, name, in_flight, refresh, focus_guard) = (
                        ctx2.clone(),
                        dialog.clone(),
                        id_rpc.clone(),
                        id_done.clone(),
                        name.clone(),
                        in_flight.clone(),
                        refresh.clone(),
                        focus_guard.clone(),
                    );
                    ctx2.act(
                        move |c| c.start_block(&id_rpc, minutes, pomo_override),
                        move |res| {
                            in_flight.set(false);
                            if res.is_some() {
                                if let Some(chosen) = pref_minutes {
                                    crate::prefs::save_last_start(&id_done, chosen);
                                }
                                dialog.close();
                                let until = ctx3
                                    .store
                                    .block(&id_done)
                                    .and_then(|b| b.window_end)
                                    .map(format_time)
                                    .unwrap_or_default();
                                ctx3.toast(&format!("“{name}” is on until {until}"));
                            } else {
                                refresh(false);
                                focus_guard.restore();
                            }
                        },
                    );
                }
            };
            if current.config.lock.is_strict() {
                let (in_flight_cancel, refresh_cancel, focus_guard_cancel) =
                    (in_flight.clone(), refresh.clone(), focus_guard.clone());
                confirm_strict_start(&ctx, &current, minutes, extending, run_start, move || {
                    in_flight_cancel.set(false);
                    refresh_cancel(false);
                    focus_guard_cancel.restore();
                });
            } else {
                run_start();
            }
        });
    }
    bind_spin_activate(&hours, &go);
    bind_spin_activate(&minutes, &go);
    bind_spin_activate(&until_hour, &go);
    bind_spin_activate(&until_minute, &go);
    bind_spin_activate(&later_hour, &go);
    bind_spin_activate(&later_minute, &go);
    dialog.set_default_widget(Some(&go));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&hours));
}

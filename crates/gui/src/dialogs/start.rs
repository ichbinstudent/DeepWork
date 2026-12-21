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
const MODE_CHOICES: &[(u32, &str)] = &[(MODE_DURATION, "Duration"), (MODE_UNTIL, "Until")];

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
    let mode = Rc::new(Cell::new(MODE_DURATION));
    let total = Rc::new(Cell::new(initial));
    let until_date = Rc::new(Cell::new((
        init_target.year,
        init_target.month,
        init_target.day,
    )));
    let date_pinned = Rc::new(Cell::new(false));
    let updating = Rc::new(Cell::new(false));
    let cal_syncing = Rc::new(Cell::new(false));
    let debounce = DebounceTimer::new(&dialog, DEBOUNCE);
    let in_flight = Rc::new(Cell::new(false));

    updating.set(true);
    until_hour.set_value(f64::from(init_target.hour));
    until_minute.set_value(f64::from(init_target.minute));
    date_row.set_subtitle(&init_target.format_date_label(init_now));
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

    let refresh = {
        let (
            ctx,
            big,
            ends,
            mode,
            total,
            go,
            block,
            debounce,
            in_flight,
            date_row,
            until_error,
            current_until_target,
        ) = (
            ctx.clone(),
            big.clone(),
            ends.clone(),
            mode.clone(),
            total.clone(),
            go.clone(),
            block.clone(),
            debounce,
            in_flight.clone(),
            date_row.clone(),
            until_error.clone(),
            current_until_target.clone(),
        );
        move |announce: bool| {
            let now = deepwork_core::now();
            let current = ctx.store.block(&block.id).unwrap_or_else(|| block.clone());
            if mode.get() == MODE_DURATION {
                until_error.clear();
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
            } else {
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
    {
        let (
            ctx,
            block,
            mode,
            total,
            toggles_w,
            group,
            until_box,
            until_hour,
            until_minute,
            until_date,
            date_pinned,
            updating,
            pomo_switch,
            rounds_row,
            refresh,
        ) = (
            ctx.clone(),
            block.clone(),
            mode.clone(),
            total.clone(),
            toggles.widget.clone(),
            group.clone(),
            until_box.clone(),
            until_hour.clone(),
            until_minute.clone(),
            until_date.clone(),
            date_pinned.clone(),
            updating.clone(),
            pomo_switch.clone(),
            rounds_row.clone(),
            refresh.clone(),
        );
        mode_toggles.connect_changed(move |next_mode| {
            mode.set(next_mode);
            let is_until = next_mode == MODE_UNTIL;
            toggles_w.set_visible(!is_until);
            group.set_visible(!is_until);
            until_box.set_visible(is_until);
            rounds_row.set_visible(pomo_switch.is_active() && !is_until);
            if is_until && !date_pinned.get() {
                let now = deepwork_core::now();
                let current = ctx.store.block(&block.id).unwrap_or_else(|| block.clone());
                let def = default_until_target(now, total.get(), active_min_end(&current, now));
                updating.set(true);
                until_hour.set_value(f64::from(def.hour));
                until_minute.set_value(f64::from(def.minute));
                until_date.set((def.year, def.month, def.day));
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
            until_error,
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
            until_error.clone(),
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
    dialog.set_default_widget(Some(&go));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&hours));
}

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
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
use crate::pages::dashboard::block_matches_search;
use crate::util::{
    AsyncFocusGuard, FormError, WrapToggleGroup, decorative_icon, decorative_lock_icon, dot,
    glib_escape, idle_block_summary, plural, present_dialog_with_focus, row_key, set_row_key,
    text_button,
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
const SESSION_MODE_CHOICES: &[(u32, &str)] = &[(MODE_DURATION, "Duration"), (MODE_UNTIL, "Until")];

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StrictStartConfirmation {
    pub heading: String,
    pub body: String,
    pub confirm_label: String,
}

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

/// Build the consolidated confirmation alert copy when starting or extending one
/// or more blocks where at least one uses a Strict or Hardcore lock.
pub(crate) fn build_strict_start_confirmation(
    blocks: &[&BlockStatus],
    minutes: u32,
    extending: bool,
    now: f64,
) -> Option<StrictStartConfirmation> {
    let locked: Vec<&BlockStatus> = blocks
        .iter()
        .copied()
        .filter(|b| b.config.lock.is_strict())
        .collect();
    if locked.is_empty() {
        return None;
    }
    let duration = format_duration(minutes as f64 * 60.0);
    if blocks.len() == 1 {
        let block = locked[0];
        let end = (now + minutes as f64 * 60.0).max(block.window_end.unwrap_or(0.0));
        let until = format_time(end);
        let is_hardcore = block.config.lock == LockKind::Hardcore;
        let heading = match (extending, is_hardcore) {
            (true, true) => "Extend hardcore block?",
            (true, false) => "Extend strict block?",
            (false, true) => "Start hardcore block?",
            (false, false) => "Start strict block?",
        }
        .to_string();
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
        let confirm_label = if extending { "Add Time" } else { "Start Block" }.to_string();
        return Some(StrictStartConfirmation {
            heading,
            body,
            confirm_label,
        });
    }

    let has_hardcore = locked.iter().any(|b| b.config.lock == LockKind::Hardcore);
    let end = locked.iter().fold(now + minutes as f64 * 60.0, |acc, b| {
        acc.max(b.window_end.unwrap_or(0.0))
    });
    let until = format_time(end);
    let heading = match (locked.len() > 1, has_hardcore) {
        (true, true) => "Start session with hardcore blocks?",
        (true, false) => "Start session with strict blocks?",
        (false, true) => "Start session with hardcore block?",
        (false, false) => "Start session with strict block?",
    }
    .to_string();
    let list_lines: Vec<String> = locked
        .iter()
        .map(|b| format!("• “{}” ({})", b.config.name, b.config.lock.label()))
        .collect();
    let detail = if has_hardcore {
        LockKind::Hardcore.description()
    } else {
        LockKind::Strict.description()
    };
    let intro = if locked.len() == 1 {
        format!(
            "This session includes a locked block that will stay locked for {duration}, until {until}:"
        )
    } else {
        format!(
            "This session includes {} locked blocks that will stay locked for {duration}, until {until}:",
            locked.len()
        )
    };
    let body = format!(
        "{intro}\n\n{}\n\n{detail}\n\n\
         You will have 60 seconds after starting to undo before the lock activates.",
        list_lines.join("\n"),
    );
    Some(StrictStartConfirmation {
        heading,
        body,
        confirm_label: "Start Session".to_string(),
    })
}

/// Ask for explicit confirmation showing the exact unlock timestamp and
/// equivalent duration before starting or extending one or more blocks that
/// include Strict or Hardcore locks.
pub fn confirm_strict_start_blocks(
    ctx: &Rc<Ctx>,
    blocks: &[&BlockStatus],
    minutes: u32,
    extending: bool,
    on_confirm: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    let Some(spec) =
        build_strict_start_confirmation(blocks, minutes, extending, deepwork_core::now())
    else {
        on_confirm();
        return;
    };
    let d = adw::AlertDialog::new(Some(&spec.heading), Some(&spec.body));
    d.add_response("cancel", "Cancel");
    d.add_response("confirm", &spec.confirm_label);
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
    confirm_strict_start_blocks(ctx, &[block], minutes, extending, on_confirm, on_cancel);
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

const ZERO_DURATION_ERROR: &str = "Pick a duration of at least 1 minute";

#[derive(Clone)]
struct TimerControls {
    mode_toggles: WrapToggleGroup,
    big: gtk::Label,
    ends: gtk::Label,
    big_box: gtk::Box,
    toggles: WrapToggleGroup,
    hours: adw::SpinRow,
    minutes: adw::SpinRow,
    duration_error: FormError,
    duration_box: gtk::Box,
    until_hour: adw::SpinRow,
    until_minute: adw::SpinRow,
    date_row: adw::ActionRow,
    cal: gtk::Calendar,
    pop: gtk::Popover,
    until_error: FormError,
    until_box: gtk::Box,
    mode: Rc<Cell<u32>>,
    total: Rc<Cell<u32>>,
    until_date: Rc<Cell<(i16, i8, i8)>>,
    date_pinned: Rc<Cell<bool>>,
    updating: Rc<Cell<bool>>,
    cal_syncing: Rc<Cell<bool>>,
}

impl TimerControls {
    fn new(initial: u32, init_now: f64, min_end: Option<f64>) -> Self {
        let mode_toggles = WrapToggleGroup::new(SESSION_MODE_CHOICES);
        a11y::set_label(
            mode_toggles.widget.upcast_ref::<gtk::Widget>(),
            "Timer mode",
        );
        mode_toggles.set_active(Some(MODE_DURATION));

        let big = gtk::Label::builder().css_classes(["duration-big"]).build();
        let ends = gtk::Label::builder().css_classes(["muted-text"]).build();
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

        let init_target = default_until_target(init_now, initial, min_end);
        let updating = Rc::new(Cell::new(true));
        until_hour.set_value(f64::from(init_target.hour));
        until_minute.set_value(f64::from(init_target.minute));
        date_row.set_subtitle(&init_target.format_date_label(init_now));
        updating.set(false);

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
            until_hour,
            until_minute,
            date_row,
            cal,
            pop,
            until_error,
            until_box,
            mode: Rc::new(Cell::new(MODE_DURATION)),
            total: Rc::new(Cell::new(initial)),
            until_date: Rc::new(Cell::new((
                init_target.year,
                init_target.month,
                init_target.day,
            ))),
            date_pinned: Rc::new(Cell::new(false)),
            updating,
            cal_syncing: Rc::new(Cell::new(false)),
        }
    }

    fn append_to(&self, content: &gtk::Box) {
        content.append(&self.mode_toggles.widget);
        content.append(&self.big_box);
        content.append(&self.toggles.widget);
        content.append(&self.duration_box);
        content.append(&self.until_box);
    }

    fn bind_activate(&self, go: &gtk::Button) {
        bind_spin_activate(&self.hours, go);
        bind_spin_activate(&self.minutes, go);
        bind_spin_activate(&self.until_hour, go);
        bind_spin_activate(&self.until_minute, go);
    }

    fn current_until_target(&self) -> LocalDateTimeTarget {
        let (year, month, day) = self.until_date.get();
        LocalDateTimeTarget {
            year,
            month,
            day,
            hour: self.until_hour.value() as u8,
            minute: self.until_minute.value() as u8,
        }
    }

    fn set_total(&self, m: u32, from_toggle: bool) {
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

    fn connect_signals(
        &self,
        min_end_fn: Rc<dyn Fn(f64) -> Option<f64>>,
        on_refresh: Rc<dyn Fn(bool)>,
    ) {
        {
            let timer = self.clone();
            let on_refresh = on_refresh.clone();
            self.mode_toggles.connect_changed(move |next_mode| {
                timer.mode.set(next_mode);
                let is_until = next_mode == MODE_UNTIL;
                timer.toggles.widget.set_visible(!is_until);
                timer.duration_box.set_visible(!is_until);
                timer.until_box.set_visible(is_until);
                if is_until && !timer.date_pinned.get() {
                    let now = deepwork_core::now();
                    let def = default_until_target(now, timer.total.get(), min_end_fn(now));
                    timer.updating.set(true);
                    timer.until_hour.set_value(f64::from(def.hour));
                    timer.until_minute.set_value(f64::from(def.minute));
                    timer.until_date.set((def.year, def.month, def.day));
                    timer.updating.set(false);
                }
                on_refresh(true);
            });
        }
        {
            let timer = self.clone();
            let on_refresh = on_refresh.clone();
            self.toggles.connect_changed(move |m| {
                if !timer.updating.get() {
                    timer.set_total(m, true);
                    on_refresh(true);
                }
            });
        }
        for row in [&self.hours, &self.minutes] {
            let timer = self.clone();
            let on_refresh = on_refresh.clone();
            row.connect_value_notify(move |_| {
                if !timer.updating.get() {
                    let m = timer.hours.value() as u32 * 60 + timer.minutes.value() as u32;
                    timer.set_total(m, false);
                    on_refresh(true);
                }
            });
        }
        for row in [&self.until_hour, &self.until_minute] {
            let timer = self.clone();
            let on_refresh = on_refresh.clone();
            row.connect_value_notify(move |_| {
                if !timer.updating.get() {
                    if !timer.date_pinned.get()
                        && let Ok((next, _)) = next_local_occurrence(
                            deepwork_core::now(),
                            timer.until_hour.value() as u8,
                            timer.until_minute.value() as u8,
                        )
                    {
                        timer.until_date.set((next.year, next.month, next.day));
                    }
                    on_refresh(true);
                }
            });
        }
        {
            let timer = self.clone();
            self.pop.connect_show(move |_| {
                timer.cal_syncing.set(true);
                select_calendar_date(&timer.cal, timer.until_date.get());
                timer.cal_syncing.set(false);
                timer.cal.grab_focus();
            });
        }
        {
            let timer = self.clone();
            let on_refresh = on_refresh.clone();
            self.cal.connect_day_selected(move |cal| {
                if timer.cal_syncing.get() {
                    return;
                }
                let d = cal.date();
                timer
                    .until_date
                    .set((d.year() as i16, d.month() as i8, d.day_of_month() as i8));
                timer.date_pinned.set(true);
                timer.pop.popdown();
                on_refresh(true);
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update_preview(
        &self,
        ctx: &Rc<Ctx>,
        debounce: &DebounceTimer,
        now: f64,
        duration_end: impl FnOnce(u32) -> f64,
        min_after: Option<f64>,
        window_end: Option<f64>,
        announce: bool,
    ) -> bool {
        if self.mode.get() == MODE_DURATION {
            self.until_error.clear();
            let m = self.total.get();
            let duration = format_duration(m as f64 * 60.0);
            self.big.set_label(&duration);
            let end = duration_end(m);
            let ends_text = format!("until {}", format_time(end));
            self.ends.set_label(&ends_text);
            if m == 0 {
                if !self.duration_error.is_showing(ZERO_DURATION_ERROR) {
                    self.duration_error.set(ZERO_DURATION_ERROR);
                }
                false
            } else {
                self.duration_error.clear();
                if announce {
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
            let target = self.current_until_target();
            self.date_row.set_subtitle(&target.format_date_label(now));
            let resolved = target.resolve().and_then(|ts| {
                target_to_minutes(ts, now, MAX_SESSION_MINUTES, min_after, "30 days")
            });
            match resolved {
                Ok(m) => {
                    self.until_error.clear();
                    let end = (now + m as f64 * 60.0).max(window_end.unwrap_or(0.0));
                    let until_text = format_time(end);
                    let dur_text = format!("for {}", format_duration(m as f64 * 60.0));
                    self.big.set_label(&until_text);
                    self.ends.set_label(&dur_text);
                    if announce {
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
                    if !self.until_error.is_showing(&msg) {
                        self.until_error.set(&msg);
                    }
                    let preview = target
                        .resolve()
                        .ok()
                        .map(format_time)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "—".into());
                    self.big.set_label(&preview);
                    self.ends.set_label("");
                    false
                }
            }
        }
    }

    fn resolve_minutes(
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
            let target = self.current_until_target();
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
    let duration_error = FormError::new(&group);
    let duration_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .build();
    duration_box.append(&group);
    duration_box.append(duration_error.widget());
    content.append(&duration_box);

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
            duration_error,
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
            duration_error.clone(),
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
                if m == 0 {
                    if !duration_error.is_showing(ZERO_DURATION_ERROR) {
                        duration_error.set(ZERO_DURATION_ERROR);
                    }
                } else {
                    duration_error.clear();
                    if announce {
                        let msg = format_duration_announcement(&duration, &ends_text);
                        let ctx = ctx.clone();
                        debounce.schedule(move || {
                            ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                        });
                    }
                }
            } else if active_mode == MODE_UNTIL {
                duration_error.clear();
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
                duration_error.clear();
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
            duration_box,
            until_box,
            later_start_box,
            pomo_group,
            pomo_switch,
            rounds_row,
        ) = (
            mode.clone(),
            later_end_mode.clone(),
            toggles.widget.clone(),
            duration_box.clone(),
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
            duration_box.set_visible(show_duration);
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

fn update_session_lock_row(
    lock_row: &adw::ActionRow,
    lock_icon: &gtk::Image,
    selected: &[&BlockStatus],
) {
    if selected.is_empty() {
        lock_row.set_title("No blocks selected");
        lock_row.set_subtitle("Check one or more blocks above to start them together.");
        lock_icon.set_icon_name(Some("changes-allow-symbolic"));
        return;
    }
    let hardcore_names: Vec<&str> = selected
        .iter()
        .filter(|b| b.config.lock == LockKind::Hardcore)
        .map(|b| b.config.name.as_str())
        .collect();
    let strict_names: Vec<&str> = selected
        .iter()
        .filter(|b| b.config.lock == LockKind::Strict)
        .map(|b| b.config.name.as_str())
        .collect();
    let other_locked = selected
        .iter()
        .filter(|b| b.config.lock != LockKind::None && !b.config.lock.is_strict())
        .count();

    if !hardcore_names.is_empty() {
        lock_row.set_title("Includes Hardcore lock");
        let names = hardcore_names.join(", ");
        lock_row.set_subtitle(&glib_escape(&format!(
            "Hardcore ({names}) cannot be unlocked early and disables administrator rights until the session ends."
        )));
        lock_icon.set_icon_name(Some("changes-prevent-symbolic"));
    } else if !strict_names.is_empty() {
        lock_row.set_title("Includes Strict lock");
        let names = strict_names.join(", ");
        lock_row.set_subtitle(&glib_escape(&format!(
            "Strict ({names}) cannot be stopped early once the 60-second undo window ends."
        )));
        lock_icon.set_icon_name(Some("changes-prevent-symbolic"));
    } else if other_locked > 0 {
        lock_row.set_title("Includes locked blocks");
        lock_row.set_subtitle(&format!(
            "{} selected {} will require unlocking before stopping early.",
            other_locked,
            if other_locked == 1 { "block" } else { "blocks" }
        ));
        lock_icon.set_icon_name(Some("changes-prevent-symbolic"));
    } else {
        lock_row.set_title("No lock");
        lock_row.set_subtitle("You can stop any of these blocks whenever you want.");
        lock_icon.set_icon_name(Some("changes-allow-symbolic"));
    }
}

/// Start a focus session with one or more idle blocks sharing the same timer.
pub fn start_session(ctx: &Rc<Ctx>, blocks: &[BlockStatus]) {
    if blocks.is_empty() {
        return;
    }
    let init_now = deepwork_core::now();
    let blocks_rc: Rc<Vec<BlockStatus>> = Rc::new(blocks.to_vec());
    let selected_ids: Rc<RefCell<BTreeSet<String>>> = Rc::default();
    let filter_query: Rc<RefCell<String>> = Rc::default();
    let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::default();

    let content = vbox(16);

    let heading = a11y::heading_label("Choose blocks to start", 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let filter_entry = gtk::SearchEntry::builder()
        .placeholder_text("Filter blocks…")
        .hexpand(true)
        .search_delay(0)
        .build();
    a11y::set_label(&filter_entry, "Filter blocks");
    content.append(&filter_entry);

    let selection_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let selection_label = gtk::Label::builder()
        .label(format!("0 of {} selected", blocks.len()))
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["muted-text", "caption"])
        .build();
    let select_all_btn = text_button("Select all", &["flat"]);
    let clear_sel_btn = text_button("Clear", &["flat"]);
    selection_bar.append(&selection_label);
    selection_bar.append(&select_all_btn);
    selection_bar.append(&clear_sel_btn);
    content.append(&selection_bar);

    let checklist = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    checklist.add_css_class("boxed-list");
    let empty_placeholder = gtk::Label::builder()
        .label("No matching blocks")
        .margin_top(16)
        .margin_bottom(16)
        .css_classes(["muted-text"])
        .build();
    checklist.set_placeholder(Some(&empty_placeholder));

    for b in blocks {
        let row = adw::ActionRow::builder()
            .title(glib_escape(&b.config.name))
            .subtitle(glib_escape(&idle_block_summary(b, init_now)))
            .activatable(true)
            .build();
        set_row_key(&row, &b.id);
        row.add_prefix(&dot(&b.config.color));
        if b.config.lock != LockKind::None {
            row.add_suffix(&decorative_lock_icon(b.config.lock));
        }
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        a11y::set_label(&check, &format!("Select {}", b.config.name));
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        checks.borrow_mut().push((b.id.clone(), check));
        checklist.append(&row);
    }

    {
        let blocks_filter = blocks_rc.clone();
        let query_filter = filter_query.clone();
        checklist.set_filter_func(move |row| {
            let Some(id) = row_key(row) else {
                return true;
            };
            let q = query_filter.borrow();
            blocks_filter
                .iter()
                .find(|b| b.id == id)
                .is_none_or(|b| block_matches_search(&b.config, &q))
        });
    }

    let visible_rows = blocks.len().clamp(2, 4) as i32;
    let checklist_scroller = gtk::ScrolledWindow::builder()
        .child(&checklist)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .min_content_height(visible_rows * 56)
        .max_content_height(240)
        .build();
    content.append(&checklist_scroller);

    let initial = crate::prefs::last_duration_minutes();
    let timer = TimerControls::new(initial, init_now, None);
    timer.append_to(&content);

    let lock_icon = decorative_icon("changes-allow-symbolic");
    let lock_row = adw::ActionRow::builder()
        .title("No blocks selected")
        .subtitle("Check one or more blocks above to start them together.")
        .build();
    lock_row.add_prefix(&lock_icon);
    let lock_group = adw::PreferencesGroup::new();
    lock_group.add(&lock_row);
    content.append(&lock_group);

    let go = big_button("Start session", "suggested-action");
    let footer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .margin_top(6)
        .margin_bottom(14)
        .margin_start(24)
        .margin_end(24)
        .build();
    footer.append(&go);

    let scroller = gtk::ScrolledWindow::builder()
        .child(&content)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&scroller));
    tv.add_bottom_bar(&footer);
    let dialog = adw::Dialog::builder()
        .title("Start session")
        .content_width(480)
        .content_height(700)
        .child(&tv)
        .build();

    let debounce = DebounceTimer::new(&dialog, DEBOUNCE);
    let in_flight = Rc::new(Cell::new(false));
    let bulk_updating = Rc::new(Cell::new(false));

    let refresh: Rc<dyn Fn(bool)> = {
        let (
            ctx,
            timer,
            go,
            blocks_rc,
            selected_ids,
            selection_label,
            select_all_btn,
            clear_sel_btn,
            lock_row,
            lock_icon,
            debounce,
            in_flight,
        ) = (
            ctx.clone(),
            timer.clone(),
            go.clone(),
            blocks_rc.clone(),
            selected_ids.clone(),
            selection_label.clone(),
            select_all_btn.clone(),
            clear_sel_btn.clone(),
            lock_row.clone(),
            lock_icon.clone(),
            debounce,
            in_flight.clone(),
        );
        Rc::new(move |announce: bool| {
            let now = deepwork_core::now();
            let chosen = selected_ids.borrow();
            let selected_blocks: Vec<&BlockStatus> = blocks_rc
                .iter()
                .filter(|b| chosen.contains(&b.id))
                .collect();
            let count = selected_blocks.len();
            let total_blocks = blocks_rc.len();
            selection_label.set_label(&format!("{count} of {total_blocks} selected"));
            select_all_btn.set_sensitive(count < total_blocks);
            clear_sel_btn.set_sensitive(count > 0);
            update_session_lock_row(&lock_row, &lock_icon, &selected_blocks);
            let btn_label = if count == 0 {
                "Start session".to_string()
            } else {
                format!("Start {}", plural(count, "block", "blocks"))
            };
            go.set_label(&btn_label);

            let valid = timer.update_preview(
                &ctx,
                &debounce,
                now,
                |m| now + m as f64 * 60.0,
                None,
                None,
                announce,
            );
            go.set_sensitive(!in_flight.get() && count > 0 && valid);
        })
    };

    for (id, check) in checks.borrow().iter() {
        let (id, selected_ids, bulk_updating, refresh) = (
            id.clone(),
            selected_ids.clone(),
            bulk_updating.clone(),
            refresh.clone(),
        );
        check.connect_toggled(move |c| {
            if c.is_active() {
                selected_ids.borrow_mut().insert(id.clone());
            } else {
                selected_ids.borrow_mut().remove(&id);
            }
            if !bulk_updating.get() {
                refresh(false);
            }
        });
    }

    {
        let (checks, bulk_updating, refresh) =
            (checks.clone(), bulk_updating.clone(), refresh.clone());
        select_all_btn.connect_clicked(move |_| {
            bulk_updating.set(true);
            for (_, check) in checks.borrow().iter() {
                if !check.is_active() {
                    check.set_active(true);
                }
            }
            bulk_updating.set(false);
            refresh(false);
        });
    }
    {
        let (checks, bulk_updating, refresh) =
            (checks.clone(), bulk_updating.clone(), refresh.clone());
        clear_sel_btn.connect_clicked(move |_| {
            bulk_updating.set(true);
            for (_, check) in checks.borrow().iter() {
                if check.is_active() {
                    check.set_active(false);
                }
            }
            bulk_updating.set(false);
            refresh(false);
        });
    }
    {
        let (filter_query, checklist) = (filter_query.clone(), checklist.clone());
        filter_entry.connect_changed(move |entry| {
            *filter_query.borrow_mut() = entry.text().to_string();
            checklist.invalidate_filter();
        });
    }

    timer.connect_signals(Rc::new(|_| None), refresh.clone());
    timer.set_total(initial, false);
    refresh(false);

    {
        let (ctx, dialog, blocks_rc, selected_ids, timer, in_flight, refresh) = (
            ctx.clone(),
            dialog.clone(),
            blocks_rc.clone(),
            selected_ids.clone(),
            timer.clone(),
            in_flight.clone(),
            refresh.clone(),
        );
        go.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            let chosen_set = selected_ids.borrow();
            let current_blocks: Vec<BlockStatus> = blocks_rc
                .iter()
                .filter(|b| chosen_set.contains(&b.id))
                .map(|b| ctx.store.block(&b.id).unwrap_or_else(|| b.clone()))
                .collect();
            drop(chosen_set);
            if current_blocks.is_empty() {
                return;
            }
            let now = deepwork_core::now();
            let (minutes, pref_minutes) =
                match timer.resolve_minutes(now, |chosen| chosen, None, true) {
                    Ok(pair) => pair,
                    Err(msg) => {
                        if let Some(msg) = msg {
                            if !timer.until_error.is_showing(&msg) {
                                timer.until_error.set(&msg);
                            }
                            refresh(false);
                            focus_guard.restore();
                        }
                        return;
                    }
                };
            in_flight.set(true);
            btn.set_sensitive(false);

            let ids: Vec<String> = current_blocks.iter().map(|b| b.id.clone()).collect();
            let names: Vec<String> = current_blocks
                .iter()
                .map(|b| b.config.name.clone())
                .collect();
            let run_start = {
                let (ctx2, dialog, ids_rpc, ids_done, names, in_flight, refresh, focus_guard) = (
                    ctx.clone(),
                    dialog.clone(),
                    ids.clone(),
                    ids,
                    names,
                    in_flight.clone(),
                    refresh.clone(),
                    focus_guard.clone(),
                );
                move || {
                    let (ctx3, dialog, ids_rpc, ids_done, names, in_flight, refresh, focus_guard) = (
                        ctx2.clone(),
                        dialog.clone(),
                        ids_rpc.clone(),
                        ids_done.clone(),
                        names.clone(),
                        in_flight.clone(),
                        refresh.clone(),
                        focus_guard.clone(),
                    );
                    ctx2.act(
                        move |c| c.start_blocks(&ids_rpc, minutes),
                        move |res| {
                            in_flight.set(false);
                            if res.is_some() {
                                if let Some(chosen) = pref_minutes
                                    && let Some(first_id) = ids_done.first()
                                {
                                    crate::prefs::save_last_start(first_id, chosen);
                                }
                                dialog.close();
                                let fallback_end = deepwork_core::now() + minutes as f64 * 60.0;
                                let end = ids_done
                                    .iter()
                                    .filter_map(|id| ctx3.store.block(id)?.window_end)
                                    .fold(0.0_f64, f64::max);
                                let until = format_time(if end > 0.0 { end } else { fallback_end });
                                if names.len() == 1 {
                                    ctx3.toast(&format!("“{}” is on until {until}", names[0]));
                                } else {
                                    ctx3.toast(&format!(
                                        "Started {} until {until}",
                                        plural(names.len(), "block", "blocks")
                                    ));
                                }
                            } else {
                                refresh(false);
                                focus_guard.restore();
                            }
                        },
                    );
                }
            };

            let refs: Vec<&BlockStatus> = current_blocks.iter().collect();
            if refs.iter().any(|b| b.config.lock.is_strict()) {
                let (in_flight_cancel, refresh_cancel, focus_guard_cancel) =
                    (in_flight.clone(), refresh.clone(), focus_guard.clone());
                confirm_strict_start_blocks(&ctx, &refs, minutes, false, run_start, move || {
                    in_flight_cancel.set(false);
                    refresh_cancel(false);
                    focus_guard_cancel.restore();
                });
            } else {
                run_start();
            }
        });
    }

    timer.bind_activate(&go);
    dialog.set_default_widget(Some(&go));
    let first_row = checklist.row_at_index(0);
    present_dialog_with_focus(&dialog, &ctx.window, first_row.as_ref());
}

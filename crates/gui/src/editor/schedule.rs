//! The part of the block editor with the schedule, and with what is planned.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{describe_schedule, format_hm, format_time, now};
use gtk::{AccessibleAnnouncementPriority as Priority, Align, glib};

use super::draft::{RangeLockState, per_day_schedule_ranges};
use super::{Editor, boxed_list, group};
use crate::a11y;
use crate::dialogs;
use crate::queued_sessions::Cancelling;
use crate::util::{
    FormError, Margins, WrappingActionRow, ask, decorative_icon, hbox, icon_button, ignore_wheel,
    pill, rebuild_listbox, schedule_paused_pill_text, set_control_name, set_row_key,
    set_visible_with_fallback, short_duration, spawn, start_label, text_button, vbox, wrap_box,
};
use crate::widgets::schedule::ScheduleGrid;

const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// The minutes since midnight of a time such as "9:05". Only an end can be 24:00.
fn parse_hm(text: &str, is_end: bool) -> Result<u32, &'static str> {
    let bad = if is_end {
        "Enter a time as HH:MM (00:00–24:00)"
    } else {
        "Enter a time as HH:MM (00:00–23:59)"
    };
    let is_number = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let parts = text.trim().split_once(':').filter(|(hours, minutes)| {
        matches!(hours.len(), 1 | 2) && minutes.len() == 2 && is_number(hours) && is_number(minutes)
    });
    let (hours, minutes) = parts.ok_or(bad)?;
    match (
        hours.parse().map_err(|_| bad)?,
        minutes.parse().map_err(|_| bad)?,
    ) {
        (24, 0) if is_end => Ok(1440),
        (24, 0) => Err("Start time must be before 24:00"),
        (hours @ 0..24, minutes @ 0..60) => Ok(hours * 60 + minutes),
        _ => Err(bad),
    }
}

/// A field for a time of the day, in minutes. A text that is no time stays, so
/// that it can be corrected.
fn time_field(minutes: u32, is_end: bool, error: &FormError) -> gtk::SpinButton {
    fn show(field: &gtk::SpinButton) {
        let text = format_hm(field.value().round() as u32);
        a11y::set_value_text(field, &text);
        if field.text() != text {
            field.set_text(&text);
        }
    }
    let (min, max) = if is_end { (1.0, 1440.0) } else { (0.0, 1439.0) };
    let field = gtk::SpinButton::builder()
        .adjustment(&gtk::Adjustment::new(
            minutes.into(),
            min,
            max,
            5.0,
            30.0,
            0.0,
        ))
        .climb_rate(1.0)
        .update_policy(gtk::SpinButtonUpdatePolicy::IfValid)
        .width_chars(5)
        .build();
    ignore_wheel(&field);
    let parse = move |field: &gtk::SpinButton| parse_hm(&field.text(), is_end);
    field.connect_input(move |field| Some(parse(field).map(f64::from).map_err(drop)));
    field.connect_output(move |field| {
        if parse(field).is_ok() {
            show(field);
        }
        glib::Propagation::Stop
    });
    field.connect_changed(with!([error], move |field| {
        if parse(field) != Ok(field.value() as u32) {
            error.clear();
        }
    }));
    let shown = field.downgrade();
    field
        .adjustment()
        .connect_value_changed(with!([error], move |_| {
            shown.upgrade().iter().for_each(show);
            error.clear();
        }));
    // Stepping goes on from the last time.
    field.connect_change_value(with!([error], move |field, _| {
        if parse(field).is_err() {
            show(field);
        }
        error.clear();
    }));
    show(&field);
    field
}

struct ScheduleView {
    ed: Rc<Editor>,
    grid: Rc<ScheduleGrid>,
    switch: adw::SwitchRow,
    ranges: gtk::ListBox,
    add: gtk::Button,
    error: FormError,
}

impl ScheduleView {
    fn set(self: &Rc<Self>, ranges: Vec<[u32; 2]>) {
        self.ed.draft.borrow_mut().set_schedule(ranges);
        self.show();
    }

    fn show(self: &Rc<Self>) {
        let (ranges, is_locked) = {
            let draft = self.ed.draft.borrow();
            (draft.config.schedule.clone(), draft.schedule_locked())
        };
        if self.grid.ranges() != ranges {
            self.grid.set_ranges(&ranges);
        }
        let locked = if is_locked {
            " · locked until the block is off"
        } else {
            ""
        };
        self.switch
            .set_subtitle(&format!("{}{locked}", describe_schedule(&ranges)));
        rebuild_listbox(&self.ranges, &widgets![self.add], |list| {
            for (day, start, end) in per_day_schedule_ranges(&ranges) {
                list.append(&self.range_row(day, start, end));
            }
        });
    }

    fn range_row(self: &Rc<Self>, day: usize, start: u32, end: u32) -> adw::ActionRow {
        let midnight = day as u32 * 1440;
        let range = [midnight + start, midnight + end];
        let hours = format!("{}–{}", format_hm(start), format_hm(end));
        let row = adw::ActionRow::builder()
            .title(DAYS[day])
            .subtitle(&hours)
            .build();
        set_row_key(&row, &format!("{day}:{start}-{end}"));
        let state = self.ed.draft.borrow().range_lock_state(range);
        if state != RangeLockState::Unlocked {
            row.add_suffix(&pill("Locked", "locked"));
        }
        let tooltip = match state {
            RangeLockState::Locked => "Locked ranges can't be removed",
            RangeLockState::PartiallyLocked => "Remove unlocked time from range",
            RangeLockState::Unlocked => "Remove time range",
        };
        let remove = icon_button("user-trash-symbolic", tooltip);
        set_control_name(&remove, "remove");
        a11y::set_label(&remove, &format!("Remove {} {hours}", DAYS[day]));
        remove.set_sensitive(state != RangeLockState::Locked);
        remove.connect_clicked(with!([view = self], move |_| {
            view.ed.draft.borrow_mut().remove_schedule_range(range);
            view.show();
        }));
        row.add_suffix(&remove);
        row
    }

    async fn clear(self: Rc<Self>) {
        let (is_removable, is_locked) = {
            let draft = self.ed.draft.borrow();
            (
                draft.has_removable_schedule_ranges(),
                draft.schedule_locked(),
            )
        };
        if !is_removable {
            return;
        }
        let (heading, text) = if is_locked {
            (
                "Clear added schedule times?",
                "This will remove all unlocked time ranges from this schedule. Locked times will stay in place.",
            )
        } else {
            (
                "Clear schedule?",
                "This will remove all scheduled times from this block.",
            )
        };
        if ask(&self.ed.ctx.window, heading, text, ["Cancel", "Clear"], &[]).await {
            self.set(vec![]);
        }
    }

    fn presets(self: &Rc<Self>) -> adw::WrapBox {
        let days = |days: u32, start: u32, end: u32| {
            (0..days)
                .map(|day| [day * 1440 + start, day * 1440 + end])
                .collect::<Vec<_>>()
        };
        let presets = wrap_box(6, 6).align(0.5).build();
        for (label, ranges) in [
            ("Workdays 9–5", days(5, 540, 1020)),
            ("Evenings", days(7, 1200, 1440)),
            ("Mornings", days(7, 360, 720)),
        ] {
            let button = text_button(label, &["flat"]);
            button.connect_clicked(with!([view = self], move |_| {
                let mut all = view.ed.draft.borrow().config.schedule.clone();
                all.extend(&ranges);
                view.set(all);
            }));
            presets.append(&button);
        }
        let clear = text_button("Clear", &["flat"]);
        clear.connect_clicked(with!([view = self], move |_| spawn(view.clone().clear())));
        presets.append(&clear);
        presets
    }

    /// The fields to add hours without the grid.
    fn range_builder(self: &Rc<Self>) -> gtk::Box {
        let days = wrap_box(6, 6)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        a11y::set_label(days.upcast_ref::<gtk::Widget>(), "Days of week");
        let day_buttons = [0, 1, 2, 3, 4, 5, 6].map(|day| {
            let button = gtk::ToggleButton::builder()
                .label(deepwork_core::DAY_NAMES[day])
                .tooltip_text(DAYS[day])
                .active(day < 5)
                .build();
            button.add_css_class("schedule-day-btn");
            a11y::set_label(&button, DAYS[day]);
            button.connect_toggled(with!([error = self.error], move |_| error.clear()));
            days.append(&button);
            button
        });

        let muted = |text: &str| {
            start_label(text)
                .wrap(true)
                .css_classes(["caption", "muted-text"])
        };
        let hint =
            muted("Use 24-hour times such as 09:00 or 17:30. 24:00 ends at midnight.").build();
        let overnight = muted("Overnight: continues into the next day")
            .visible(false)
            .build();
        let start = time_field(540, false, &self.error);
        let end = time_field(1020, true, &self.error);
        let times = wrap_box(8, 8).build();
        for (field, name) in [(&start, "Start time"), (&end, "End time")] {
            let label = gtk::Label::builder()
                .label(name)
                .valign(Align::Center)
                .build();
            a11y::set_labelled_by(field, &[label.upcast_ref()]);
            a11y::set_described_by(field, &[hint.upcast_ref()]);
            let pair = hbox(8).build();
            append!(pair; label, field);
            times.append(&pair);
        }
        times.append(&self.add);
        let parse = with!([start, end], move || {
            (parse_hm(&start.text(), false), parse_hm(&end.text(), true))
        });
        let hint_at_midnight = with!([ctx = self.ed.ctx, overnight, parse], move || {
            let is_overnight = matches!(parse(), (Ok(start), Ok(end)) if (1..start).contains(&end));
            if is_overnight != overnight.get_visible() {
                overnight.set_visible(is_overnight);
                let same_day = "Same-day time range";
                let text = if is_overnight {
                    overnight.label()
                } else {
                    same_day.into()
                };
                ctx.announce(&text, Priority::Medium);
            }
        });
        for field in [&start, &end] {
            field.connect_changed(with!([hint_at_midnight], move |_| hint_at_midnight()));
        }

        let builder = vbox(10)
            .margin_top(12)
            .css_classes(["schedule-range-builder"])
            .build();
        append!(builder; days, times, hint, overnight, self.error.widget());
        self.add.connect_clicked(with!([view = self], move |_| {
            let error = &view.error;
            let chosen = (0..7).filter(|day| day_buttons[*day].is_active());
            let chosen: Vec<usize> = chosen.collect();
            if chosen.is_empty() {
                return error.set_for(&days, "Select at least one day");
            }
            let (from, to) = match parse() {
                (Ok(from), Ok(to)) => (from, to),
                (Err(why), _) => return error.set_for(&start, why),
                (_, Err(why)) => return error.set_for(&end, why),
            };
            let added = view
                .ed
                .draft
                .borrow_mut()
                .add_schedule_ranges(&chosen, from, to);
            if let Err(why) = added {
                return error.set_for(&end, &why);
            }
            start.update();
            end.update();
            error.clear();
            view.show();
        }));
        builder
    }
}

/// Also returns the note that a schedule without a lock can be switched off.
pub(super) fn build_schedule_group(ed: &Rc<Editor>) -> (adw::PreferencesGroup, adw::ActionRow) {
    let (config, original, is_locked) = {
        let draft = ed.draft.borrow();
        (
            draft.config.clone(),
            draft.original.clone(),
            draft.schedule_locked(),
        )
    };
    let root = group("Schedule", "Turn the block on automatically at set times.");
    let switch = adw::SwitchRow::builder()
        .title("Block on a schedule")
        .active(config.schedule_enabled);
    let switch = switch.build();
    root.add(&switch);
    if let Some(id) = &ed.id {
        root.add(&pause_row(ed, id));
    }
    let hint = adw::ActionRow::builder()
        .title("Can be switched off at any time")
        .subtitle(
            "Without a lock, this schedule can be turned off even while it's blocking. Choose a \
             lock below to keep it on until each scheduled time is over.",
        )
        .visible(config.schedule_enabled && config.lock == LockKind::None)
        .build();
    hint.add_prefix(&decorative_icon("dialog-information-symbolic"));
    root.add(&hint);

    let grid = ScheduleGrid::new();
    if is_locked {
        // The service refuses turning a locked schedule off, so don't offer it.
        switch.set_sensitive(false);
        grid.set_fixed(&original.schedule);
    }
    let ranges = boxed_list("Scheduled times");
    let none =
        start_label("No scheduled times yet. Add a range above or select slots in the grid.");
    let none = none
        .xalign(0.5)
        .wrap(true)
        .margins(14, 12)
        .css_classes(["muted-text"]);
    ranges.set_placeholder(Some(&none.build()));
    let (ed, add) = (ed.clone(), text_button("Add range", &["suggested-action"]));
    let error = FormError::unbound();
    let view = Rc::new(ScheduleView {
        ed,
        grid,
        switch,
        ranges,
        add,
        error,
    });
    view.grid
        .connect_changed(with!([view], move |ranges| view.set(ranges)));
    let undo = with!([view], move |ranges| view.set(ranges));
    view.grid.offer_undo(&view.ed.ctx, undo);

    let help = gtk::Label::builder()
        .label("Click or drag to select times, or use the arrow keys and Space.")
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["caption", "muted-text"])
        .build();
    let grid_card = vbox(12)
        .margin_top(12)
        .css_classes(["schedule-card"])
        .build();
    append!(grid_card; view.grid.widget, help, view.presets());
    // The times only matter while the schedule is on.
    let times: [gtk::Widget; 3] = [
        grid_card.upcast(),
        view.range_builder().upcast(),
        view.ranges.clone().upcast(),
    ];
    for widget in &times {
        root.add(widget);
        widget.set_visible(config.schedule_enabled);
    }
    view.show();
    if let Some(id) = &view.ed.id {
        root.add(&queued_section(&view.ed, id, view.switch.upcast_ref()));
    }
    view.switch
        .connect_active_notify(with!([view, hint], move |switch| {
            let is_on = switch.is_active();
            view.ed.draft.borrow_mut().config.schedule_enabled = is_on;
            for widget in &times {
                widget.set_visible(is_on);
            }
            if !is_on {
                view.error.clear();
            }
            hint.set_visible(is_on && view.ed.draft.borrow().config.lock == LockKind::None);
        }));
    (root, hint)
}

/// The title and the text of the row to pause the schedule, and until when it's
/// paused.
fn describe_pause(block: &BlockStatus, now: f64) -> (&'static str, String, Option<String>) {
    let at = |time: Option<f64>, text: &str| time.map(|at| format!("{text} {}", format_time(at)));
    if let Some(paused) = schedule_paused_pill_text(block, now) {
        let next = at(block.next_weekly_start, "Next window:");
        let next = next.unwrap_or_else(|| "Resumes automatically".to_string());
        return ("Schedule paused", next, Some(paused));
    }
    if block.commitment_locked {
        let start = at(block.next_sched_start, "Starts at");
        let start = start.unwrap_or_else(|| "Starts soon".to_string());
        let detail = if block.config.lock.is_strict() {
            "locked in until the window ends"
        } else {
            "unlock required to pause or skip"
        };
        return ("Schedule committed", format!("{start} — {detail}"), None);
    }
    let next = at(block.next_weekly_start, "Next scheduled window:").unwrap_or_else(|| {
        "Pause until a date or skip the next occurrence without turning the schedule off."
            .to_string()
    });
    ("Temporary pause or skip", next, None)
}

fn pause_row(ed: &Rc<Editor>, id: &str) -> gtk::ListBoxRow {
    let WrappingActionRow {
        row,
        title,
        subtitle,
        actions,
        ..
    } = WrappingActionRow::new("", None, false);
    subtitle.set_visible(true);
    let (paused, committed) = (pill("", "break"), pill("Committed", "locked"));
    append!(actions; paused, committed);
    let button = |name: &str, action: fn(&Rc<_>, &BlockStatus)| {
        let button = text_button("", &["flat"]);
        set_control_name(&button, name);
        button.connect_clicked(ed.ctx.on_block(id, action));
        actions.append(&button);
        button
    };
    let skip = button("skip-next", dialogs::skip_next_schedule);
    let pause = button("pause-schedule", dialogs::pause_schedule);
    let resume = button("resume-schedule", dialogs::resume_schedule);
    let (store, id) = (ed.ctx.store.clone(), id.to_string());
    ed.ctx.store.keep_updated(&row, move |row| {
        let block = store.block(&id);
        let block = block.filter(|b| b.config.schedule_enabled && !b.config.schedule.is_empty());
        row.set_visible(block.is_some());
        let Some(block) = block else { return };
        let (heading, text, paused_until) = describe_pause(&block, now());
        title.set_label(heading);
        subtitle.set_label(&text);
        let is_paused = paused_until.is_some();
        paused.set_label(&paused_until.unwrap_or_default());
        paused.set_visible(is_paused);
        committed.set_visible(!is_paused && block.commitment_locked);
        let name = &block.config.name;
        let (label, spoken) = if is_paused {
            ("Change…", "Change pause")
        } else {
            ("Pause schedule", "Pause schedule")
        };
        for (button, label, spoken, is_visible) in [
            (&skip, "Skip next", "Skip next scheduled window", !is_paused),
            (&pause, label, spoken, true),
            (&resume, "Resume", "Resume schedule", is_paused),
        ] {
            button.set_label(label);
            a11y::set_label(button, &format!("{spoken} for {name}"));
            button.set_visible(is_visible);
        }
    });
    row
}

fn queued_section(ed: &Rc<Editor>, id: &str, fallback: &gtk::Widget) -> gtk::Box {
    let section = vbox(6).margin_top(16).visible(false).build();
    let heading = start_label("Scheduled one-off sessions")
        .css_classes(["heading"])
        .build();
    let notice = crate::util::wrap_label("")
        .css_classes(["caption", "muted-text"])
        .build();
    let list = boxed_list("Upcoming sessions");
    append!(section; heading, notice, list);
    let (ctx, id, fallback) = (ed.ctx.clone(), id.to_string(), fallback.clone());
    let shown = RefCell::new(None);
    ed.ctx.store.keep_updated(&section, move |section| {
        let block = ctx
            .store
            .block(&id)
            .filter(|b| !b.upcoming_sessions.is_empty());
        let cancelling = block.as_ref().map_or(Cancelling::Free, Cancelling::of);
        let sessions = block
            .as_ref()
            .map(|b| (b.config.name.clone(), b.upcoming_sessions.clone()));
        let next = Some((sessions.unwrap_or_default(), cancelling));
        if shown.replace(next.clone()) == next {
            return;
        }
        let fallback = [&fallback];
        set_visible_with_fallback(section, block.is_some(), &fallback);
        rebuild_listbox(&list, &fallback, |list| {
            let Some(block) = &block else { return };
            let count = match block.upcoming_sessions.len() {
                1 => String::new(),
                count => format!(" ({count})"),
            };
            heading.set_label(&format!("Scheduled one-off sessions{count}"));
            notice.set_label(cancelling.explanation().unwrap_or_default());
            notice.set_visible(cancelling.explanation().is_some());
            for &[start, end] in &block.upcoming_sessions {
                let duration = format!("Duration: {}", short_duration((end - start).max(0.0)));
                let row = WrappingActionRow::new(&format_time(start), Some(&duration), false);
                set_row_key(&row.row, &format!("queued-{}", start.round() as i64));
                let cancel = with!([ctx, id], move |button: &gtk::Button| {
                    if let Some(block) = ctx.store.block(&id) {
                        dialogs::cancel_scheduled_session(&ctx, &block, start, button);
                    }
                });
                let cancel = cancelling.control(&block.config.name, start, cancel);
                set_control_name(&cancel, "cancel-scheduled");
                row.add_action(&cancel);
                list.append(&row.row);
            }
        });
    });
    section
}

#[cfg(test)]
mod tests;

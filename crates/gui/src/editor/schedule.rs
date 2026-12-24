//! Schedule grid and time-range controls for the block editor.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{describe_schedule, format_time};
use gtk::glib;

use super::draft::{RangeLockState, per_day_schedule_ranges};
use super::{Editor, boxed_list, group};
use crate::a11y;
use crate::dialogs;
use crate::queued_sessions::{
    QueuedSessionCancelMode, derive_cancel_mode, derive_queued_sessions_state,
};
use crate::util::{
    FormError, WrappingActionRow, decorative_icon, icon_button, pill, rebuild_listbox,
    schedule_paused_pill_text, set_control_name, set_row_key, set_visible_with_fallback,
    text_button_labeled,
};
use crate::widgets::schedule::ScheduleGrid;
use crate::window::Ctx;

const FULL_DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn format_hm(min: u32) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

pub(super) fn parse_hm(text: &str, allow_24: bool) -> Result<u32, &'static str> {
    let s = text.trim();
    let invalid_fmt = if allow_24 {
        "Enter a time as HH:MM (00:00–24:00)"
    } else {
        "Enter a time as HH:MM (00:00–23:59)"
    };
    let Some((h_str, m_str)) = s.split_once(':') else {
        return Err(invalid_fmt);
    };
    if !(1..=2).contains(&h_str.len())
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid_fmt);
    }
    let hours: u32 = h_str.parse().map_err(|_| invalid_fmt)?;
    let mins: u32 = m_str.parse().map_err(|_| invalid_fmt)?;
    if hours == 24 && mins == 0 {
        if allow_24 {
            return Ok(1440);
        }
        return Err("Start time must be before 24:00");
    }
    if hours >= 24 || mins >= 60 {
        return Err(invalid_fmt);
    }
    Ok(hours * 60 + mins)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TimeSpinState {
    raw_text: String,
    invalid_text: bool,
    formatting: bool,
}

impl TimeSpinState {
    fn new(initial: u32) -> Self {
        Self {
            raw_text: format_hm(initial),
            invalid_text: false,
            formatting: false,
        }
    }

    fn on_user_changed(&mut self, text: &str, allow_24: bool) -> bool {
        if self.formatting {
            return false;
        }
        self.raw_text = text.to_string();
        self.invalid_text = parse_hm(text, allow_24).is_err();
        true
    }

    fn commit_value(&mut self, mins: u32) -> String {
        let formatted = format_hm(mins);
        self.raw_text = formatted.clone();
        self.invalid_text = false;
        formatted
    }

    fn clear_invalid(&mut self) {
        self.invalid_text = false;
    }
}

#[derive(Clone)]
struct TimeSpin {
    spin: gtk::SpinButton,
    state: Rc<RefCell<TimeSpinState>>,
    allow_24: bool,
}

impl TimeSpin {
    fn widget(&self) -> &gtk::SpinButton {
        &self.spin
    }

    fn raw_text(&self) -> String {
        self.state.borrow().raw_text.clone()
    }

    fn parse(&self) -> Result<u32, &'static str> {
        parse_hm(&self.raw_text(), self.allow_24)
    }

    fn commit_value(&self, mins: u32) {
        let formatted = self.state.borrow_mut().commit_value(mins);
        self.spin.set_value(mins as f64);
        set_spin_text_programmatic(&self.spin, &self.state, &formatted);
        a11y::set_value_text(&self.spin, &formatted);
    }
}

fn set_spin_text_programmatic(
    spin: &gtk::SpinButton,
    state: &Rc<RefCell<TimeSpinState>>,
    formatted: &str,
) {
    if spin.text().as_str() != formatted {
        state.borrow_mut().formatting = true;
        spin.set_text(formatted);
        state.borrow_mut().formatting = false;
    }
}

fn make_time_spin(
    initial: u32,
    min: u32,
    max: u32,
    allow_24: bool,
    schedule_error: &FormError,
) -> TimeSpin {
    let adj = gtk::Adjustment::new(initial as f64, min as f64, max as f64, 5.0, 30.0, 0.0);
    let spin = gtk::SpinButton::builder()
        .adjustment(&adj)
        .climb_rate(1.0)
        .digits(0)
        .numeric(false)
        .update_policy(gtk::SpinButtonUpdatePolicy::IfValid)
        .width_chars(5)
        .build();
    crate::util::ignore_wheel(&spin);
    let state = Rc::new(RefCell::new(TimeSpinState::new(initial)));
    {
        let state = state.clone();
        spin.connect_output(move |s| {
            if state.borrow().invalid_text {
                return glib::Propagation::Stop;
            }
            let mins = s.value().round().clamp(0.0, 1440.0) as u32;
            let formatted = state.borrow_mut().commit_value(mins);
            a11y::set_value_text(s, &formatted);
            set_spin_text_programmatic(s, &state, &formatted);
            glib::Propagation::Stop
        });
    }
    spin.connect_input(move |s| match parse_hm(&s.text(), allow_24) {
        Ok(mins) => Some(Ok(mins as f64)),
        Err(_) => Some(Err(())),
    });
    {
        let state = state.clone();
        let err = schedule_error.clone();
        spin.connect_changed(move |s| {
            let text = s.text();
            let user_edit = state.borrow_mut().on_user_changed(&text, allow_24);
            if user_edit {
                err.clear();
            }
        });
    }
    {
        let spin_weak = spin.downgrade();
        let state = state.clone();
        let err = schedule_error.clone();
        adj.connect_value_changed(move |a| {
            let Some(s) = spin_weak.upgrade() else {
                return;
            };
            let mins = a.value().round().clamp(0.0, 1440.0) as u32;
            let formatted = state.borrow_mut().commit_value(mins);
            a11y::set_value_text(&s, &formatted);
            set_spin_text_programmatic(&s, &state, &formatted);
            err.clear();
        });
    }
    {
        let state = state.clone();
        let err = schedule_error.clone();
        spin.connect_change_value(move |s, _| {
            state.borrow_mut().clear_invalid();
            let mins = s.value().round().clamp(0.0, 1440.0) as u32;
            let formatted = format_hm(mins);
            a11y::set_value_text(s, &formatted);
            err.clear();
        });
    }
    let initial_text = format_hm(initial);
    set_spin_text_programmatic(&spin, &state, &initial_text);
    a11y::set_value_text(&spin, &initial_text);
    TimeSpin {
        spin,
        state,
        allow_24,
    }
}

fn pause_button_labels(block_name: &str, is_paused: bool) -> (&'static str, String) {
    if is_paused {
        ("Change…", format!("Change pause for {block_name}"))
    } else {
        ("Pause schedule", format!("Pause schedule for {block_name}"))
    }
}

fn schedule_subtitle(ranges: &[[u32; 2]], schedule_locked: bool) -> String {
    if schedule_locked {
        format!(
            "{} · locked until the block is off",
            describe_schedule(ranges)
        )
    } else {
        describe_schedule(ranges)
    }
}

#[derive(Clone)]
struct ScheduleView {
    ed: Rc<Editor>,
    grid: ScheduleGrid,
    sched_switch: adw::SwitchRow,
    ranges_list: gtk::ListBox,
    add_range_btn: gtk::Button,
    undo_toast: Rc<RefCell<Option<glib::WeakRef<adw::Toast>>>>,
}

impl ScheduleView {
    fn dismiss_undo_toast(&self) {
        if let Some(toast) = self
            .undo_toast
            .borrow_mut()
            .take()
            .and_then(|w| w.upgrade())
        {
            toast.dismiss();
        }
    }

    fn sync_schedule(&self, merged: &[[u32; 2]], sched_locked: bool, update_grid: bool) {
        self.dismiss_undo_toast();
        if update_grid {
            self.grid.set_ranges(merged);
        }
        self.sched_switch
            .set_subtitle(&schedule_subtitle(merged, sched_locked));
        render_schedule_ranges(self);
    }

    fn connect_grid_changed(&self) {
        let view = self.clone();
        self.grid.connect_changed(move |ranges| {
            let (merged, sched_locked) = {
                let mut draft = view.ed.draft.borrow_mut();
                let m = draft.set_schedule(ranges.clone());
                (m, draft.schedule_locked())
            };
            view.sync_schedule(&merged, sched_locked, merged != ranges);
        });

        let view_partial = self.clone();
        self.grid.connect_partial_modified(move |previous| {
            view_partial.dismiss_undo_toast();
            let view_undo = view_partial.clone();
            let toast = view_partial.ed.ctx.toast_with_action(
                "Updated exact time span",
                "Undo",
                move || {
                    let (merged, sched_locked) = {
                        let mut draft = view_undo.ed.draft.borrow_mut();
                        let m = draft.set_schedule(previous.clone());
                        (m, draft.schedule_locked())
                    };
                    view_undo.sync_schedule(&merged, sched_locked, true);
                    view_undo.ed.ctx.announce(
                        "Restored previous schedule",
                        gtk::AccessibleAnnouncementPriority::Medium,
                    );
                },
            );
            *view_partial.undo_toast.borrow_mut() = Some(toast.downgrade());
        });

        let undo_toast = self.undo_toast.clone();
        self.grid.widget.connect_unmap(move |_| {
            if let Some(toast) = undo_toast.borrow_mut().take().and_then(|w| w.upgrade()) {
                toast.dismiss();
            }
        });
    }
}

fn build_ranges_list() -> gtk::ListBox {
    let ranges_list = boxed_list();
    ranges_list.set_placeholder(Some(
        &gtk::Label::builder()
            .label("No scheduled times yet. Add a range above or select slots in the grid.")
            .wrap(true)
            .margin_top(14)
            .margin_bottom(14)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["muted-text"])
            .build(),
    ));
    ranges_list
}

fn render_schedule_ranges(view: &ScheduleView) {
    let ranges = {
        let draft = view.ed.draft.borrow();
        per_day_schedule_ranges(&draft.config.schedule)
    };
    rebuild_listbox(
        &view.ranges_list,
        &[view.add_range_btn.upcast_ref()],
        |list| {
            for (day_idx, start_min, end_min) in &ranges {
                let day_idx = *day_idx;
                let start_min = *start_min;
                let end_min = *end_min;
                let weekly_range = [
                    day_idx as u32 * 1440 + start_min,
                    day_idx as u32 * 1440 + end_min,
                ];
                let time_str = format!("{}–{}", format_hm(start_min), format_hm(end_min));
                let row = adw::ActionRow::builder()
                    .title(FULL_DAY_NAMES[day_idx])
                    .subtitle(&time_str)
                    .build();
                set_row_key(&row, &format!("{day_idx}:{start_min}-{end_min}"));
                let lock_state = view.ed.draft.borrow().range_lock_state(weekly_range);
                if lock_state != RangeLockState::Unlocked {
                    row.add_suffix(&pill("Locked", "locked"));
                }
                let tooltip = match lock_state {
                    RangeLockState::Locked => "Locked ranges can't be removed",
                    RangeLockState::PartiallyLocked => "Remove unlocked time from range",
                    RangeLockState::Unlocked => "Remove time range",
                };
                let rm = icon_button("user-trash-symbolic", tooltip);
                set_control_name(&rm, "remove");
                let rm_label = format!("Remove {} {time_str}", FULL_DAY_NAMES[day_idx]);
                rm.update_property(&[gtk::accessible::Property::Label(&rm_label)]);
                rm.set_sensitive(lock_state != RangeLockState::Locked);
                let view_rm = view.clone();
                rm.connect_clicked(move |_| {
                    let (merged, sched_locked) = {
                        let mut draft = view_rm.ed.draft.borrow_mut();
                        let m = draft.remove_schedule_range(weekly_range);
                        (m, draft.schedule_locked())
                    };
                    view_rm.sync_schedule(&merged, sched_locked, true);
                });
                row.add_suffix(&rm);
                list.append(&row);
            }
        },
    );
}

fn confirm_clear_schedule(view: &ScheduleView) {
    let (has_removable, sched_locked) = {
        let draft = view.ed.draft.borrow();
        (
            draft.has_removable_schedule_ranges(),
            draft.schedule_locked(),
        )
    };
    if !has_removable {
        return;
    }
    let (heading, body) = if sched_locked {
        (
            "Clear added schedule times?",
            "This will remove all unlocked time ranges from this schedule. Locked times will stay \
             in place.",
        )
    } else {
        (
            "Clear schedule?",
            "This will remove all scheduled times from this block.",
        )
    };
    let d = adw::AlertDialog::new(Some(heading), Some(body));
    d.add_response("cancel", "Cancel");
    d.add_response("clear", "Clear");
    d.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let view_clear = view.clone();
    crate::util::present_alert_dialog_with_focus(&d, &view.ed.ctx.window, &[], move |r| {
        if r == "clear" {
            let (merged, sched_locked) = {
                let mut draft = view_clear.ed.draft.borrow_mut();
                let m = draft.set_schedule(vec![]);
                (m, draft.schedule_locked())
            };
            view_clear.sync_schedule(&merged, sched_locked, true);
        }
    });
}

fn build_preset_row(view: &ScheduleView) -> adw::WrapBox {
    let preset_row = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .align(0.5)
        .build();
    let day = |d: u32, a: u32, b: u32| [d * 1440 + a, d * 1440 + b];
    let schedule_presets: Vec<(&str, Vec<[u32; 2]>)> = vec![
        ("Workdays 9–5", (0..5).map(|d| day(d, 540, 1020)).collect()),
        ("Evenings", (0..7).map(|d| day(d, 1200, 1440)).collect()),
        ("Mornings", (0..7).map(|d| day(d, 360, 720)).collect()),
        ("Clear", vec![]),
    ];
    for (label, ranges) in schedule_presets {
        let b = gtk::Button::builder().label(label).build();
        b.add_css_class("flat");
        let view_btn = view.clone();
        b.connect_clicked(move |_| {
            if label == "Clear" {
                confirm_clear_schedule(&view_btn);
                return;
            }
            let mut merged = view_btn.ed.draft.borrow().config.schedule.clone();
            merged.extend(ranges.iter().copied());
            let (merged, sched_locked) = {
                let mut draft = view_btn.ed.draft.borrow_mut();
                let m = draft.set_schedule(merged);
                (m, draft.schedule_locked())
            };
            view_btn.sync_schedule(&merged, sched_locked, true);
        });
        preset_row.append(&b);
    }
    preset_row
}

fn build_day_toggles(schedule_error: &FormError) -> (adw::WrapBox, Vec<gtk::ToggleButton>) {
    let day_box = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    a11y::set_label(day_box.upcast_ref::<gtk::Widget>(), "Days of week");
    let mut day_buttons = Vec::with_capacity(7);
    for (idx, short_name) in deepwork_core::DAY_NAMES.iter().enumerate() {
        let btn = gtk::ToggleButton::builder()
            .label(*short_name)
            .tooltip_text(FULL_DAY_NAMES[idx])
            .active(idx < 5)
            .build();
        btn.add_css_class("schedule-day-btn");
        btn.update_property(&[gtk::accessible::Property::Label(FULL_DAY_NAMES[idx])]);
        let err = schedule_error.clone();
        btn.connect_toggled(move |_| err.clear());
        day_box.append(&btn);
        day_buttons.push(btn);
    }
    (day_box, day_buttons)
}

fn is_overnight_range(start: Result<u32, &'static str>, end: Result<u32, &'static str>) -> bool {
    matches!((start, end), (Ok(start_min), Ok(end_min)) if end_min > 0 && end_min < start_min)
}

fn connect_overnight_hint(
    ctx: &Rc<Ctx>,
    start_spin: &TimeSpin,
    end_spin: &TimeSpin,
    overnight_hint: &gtk::Label,
) {
    let sync_overnight_hint = {
        let (ctx, start_spin, end_spin, overnight_hint) = (
            ctx.clone(),
            start_spin.clone(),
            end_spin.clone(),
            overnight_hint.clone(),
        );
        move || {
            let overnight = is_overnight_range(start_spin.parse(), end_spin.parse());
            let was_overnight = overnight_hint.is_visible();
            overnight_hint.set_visible(overnight);
            if overnight != was_overnight {
                let msg = if overnight {
                    "Overnight: continues into the next day"
                } else {
                    "Same-day time range"
                };
                ctx.announce(msg, gtk::AccessibleAnnouncementPriority::Medium);
            }
        }
    };
    for spin in [start_spin.widget(), end_spin.widget()] {
        let sync_val = sync_overnight_hint.clone();
        spin.connect_value_changed(move |_| sync_val());
        let sync_txt = sync_overnight_hint.clone();
        spin.connect_changed(move |_| sync_txt());
    }
}

fn connect_add_range_action(
    view: &ScheduleView,
    day_box: &adw::WrapBox,
    day_buttons: Vec<gtk::ToggleButton>,
    start_spin: &TimeSpin,
    end_spin: &TimeSpin,
    schedule_error: &FormError,
) {
    let view_add = view.clone();
    let day_box = day_box.clone();
    let start_spin = start_spin.clone();
    let end_spin = end_spin.clone();
    let schedule_error = schedule_error.clone();
    view.add_range_btn.connect_clicked(move |_| {
        let selected_days: Vec<usize> = day_buttons
            .iter()
            .enumerate()
            .filter_map(|(i, b)| b.is_active().then_some(i))
            .collect();
        if selected_days.is_empty() {
            schedule_error.set_for(&day_box, "Select at least one day");
            return;
        }
        let start_min = match start_spin.parse() {
            Ok(m) => m,
            Err(msg) => {
                schedule_error.set_for(start_spin.widget(), msg);
                return;
            }
        };
        let end_min = match end_spin.parse() {
            Ok(m) => m,
            Err(msg) => {
                schedule_error.set_for(end_spin.widget(), msg);
                return;
            }
        };
        let res = {
            let mut draft = view_add.ed.draft.borrow_mut();
            draft
                .add_schedule_ranges(&selected_days, start_min, end_min)
                .map(|m| (m, draft.schedule_locked()))
        };
        match res {
            Ok((merged, sched_locked)) => {
                start_spin.commit_value(start_min);
                end_spin.commit_value(end_min);
                schedule_error.clear();
                view_add.sync_schedule(&merged, sched_locked, true);
            }
            Err(msg) => {
                schedule_error.set_for(end_spin.widget(), &msg);
            }
        }
    });
}

fn build_time_input_row(
    start_spin: &TimeSpin,
    end_spin: &TimeSpin,
    add_range_btn: &gtk::Button,
) -> (adw::WrapBox, gtk::Label) {
    let time_row = adw::WrapBox::builder()
        .child_spacing(8)
        .line_spacing(8)
        .build();
    let from_lbl = gtk::Label::builder()
        .label("Start time")
        .valign(gtk::Align::Center)
        .build();
    let to_lbl = gtk::Label::builder()
        .label("End time")
        .valign(gtk::Align::Center)
        .build();
    let format_hint = gtk::Label::builder()
        .label("Use 24-hour times such as 09:00 or 17:30. 24:00 ends at midnight.")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "muted-text"])
        .build();
    a11y::set_labelled_by(start_spin.widget(), &[from_lbl.upcast_ref()]);
    a11y::set_labelled_by(end_spin.widget(), &[to_lbl.upcast_ref()]);
    a11y::set_described_by(start_spin.widget(), &[format_hint.upcast_ref()]);
    a11y::set_described_by(end_spin.widget(), &[format_hint.upcast_ref()]);
    let start_pair = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    start_pair.append(&from_lbl);
    start_pair.append(start_spin.widget());
    let end_pair = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    end_pair.append(&to_lbl);
    end_pair.append(end_spin.widget());
    time_row.append(&start_pair);
    time_row.append(&end_pair);
    time_row.append(add_range_btn);
    (time_row, format_hint)
}

fn build_range_builder(view: &ScheduleView, schedule_error: &FormError) -> gtk::Box {
    // Native keyboard- and single-pointer-accessible time-range builder.
    let range_builder = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .build();
    range_builder.add_css_class("schedule-range-builder");

    let (day_box, day_buttons) = build_day_toggles(schedule_error);
    range_builder.append(&day_box);

    let overnight_hint = gtk::Label::builder()
        .label("Overnight: continues into the next day")
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .css_classes(["caption", "muted-text"])
        .build();

    let start_spin = make_time_spin(540, 0, 1439, false, schedule_error);
    let end_spin = make_time_spin(1020, 1, 1440, true, schedule_error);

    connect_overnight_hint(&view.ed.ctx, &start_spin, &end_spin, &overnight_hint);
    connect_add_range_action(
        view,
        &day_box,
        day_buttons,
        &start_spin,
        &end_spin,
        schedule_error,
    );

    let (time_row, format_hint) = build_time_input_row(&start_spin, &end_spin, &view.add_range_btn);
    range_builder.append(&time_row);
    range_builder.append(&format_hint);
    range_builder.append(&overnight_hint);
    range_builder.append(schedule_error.widget());
    range_builder
}

fn wire_schedule_toggle(
    view: &ScheduleView,
    sched_hint: &adw::ActionRow,
    grid_card: &gtk::Box,
    range_builder: &gtk::Box,
    schedule_error: &FormError,
) {
    // The times only matter while the schedule is on.
    let times: [gtk::Widget; 3] = [
        grid_card.clone().upcast(),
        range_builder.clone().upcast(),
        view.ranges_list.clone().upcast(),
    ];
    for widget in &times {
        widget.set_visible(view.sched_switch.is_active());
    }

    let ed = view.ed.clone();
    let schedule_error = schedule_error.clone();
    let hint = sched_hint.clone();
    view.sched_switch.connect_active_notify(move |s| {
        let active = s.is_active();
        ed.draft.borrow_mut().config.schedule_enabled = active;
        for widget in &times {
            widget.set_visible(active);
        }
        if !active {
            schedule_error.clear();
        }
        hint.set_visible(active && ed.draft.borrow().config.lock == LockKind::None);
    });
}

pub(super) fn build_schedule_group(ed: &Rc<Editor>) -> (adw::PreferencesGroup, adw::ActionRow) {
    let (cfg, original, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.clone(), draft.original.clone(), draft.locked)
    };
    let sched_group = group("Schedule", "Turn the block on automatically at set times.");
    let sched_switch = adw::SwitchRow::builder()
        .title("Block on a schedule")
        .subtitle(schedule_subtitle(
            &cfg.schedule,
            locked && original.schedule_enabled,
        ))
        .active(cfg.schedule_enabled)
        .build();
    sched_group.add(&sched_switch);
    if let Some(ref block_id) = ed.id {
        let pause_row = build_schedule_pause_row(ed, block_id);
        sched_group.add(&pause_row);
    }
    // Point out that an unlocked schedule can be switched off mid-block.
    let sched_hint = adw::ActionRow::builder()
        .title("Can be switched off at any time")
        .subtitle(
            "Without a lock, this schedule can be turned off even while it's blocking. Choose a \
             lock below to keep it on until each scheduled time is over.",
        )
        .build();
    sched_hint.add_prefix(&decorative_icon("dialog-information-symbolic"));
    sched_hint.set_visible(cfg.schedule_enabled && cfg.lock == LockKind::None);
    sched_group.add(&sched_hint);

    let grid = ScheduleGrid::new();
    grid.set_ranges(&cfg.schedule);
    if locked && original.schedule_enabled {
        // The daemon refuses turning a locked schedule off, so don't offer it.
        sched_switch.set_sensitive(false);
        grid.set_fixed(&original.schedule);
    }

    let add_range_btn = gtk::Button::builder()
        .label("Add range")
        .valign(gtk::Align::Center)
        .build();
    add_range_btn.add_css_class("suggested-action");

    let view = ScheduleView {
        ed: ed.clone(),
        grid,
        sched_switch,
        ranges_list: build_ranges_list(),
        add_range_btn,
        undo_toast: Rc::default(),
    };
    view.connect_grid_changed();

    let grid_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .build();
    grid_card.add_css_class("schedule-card");
    grid_card.append(&view.grid.widget);
    grid_card.append(
        &gtk::Label::builder()
            .label("Click or drag to select times, or use the arrow keys and Space.")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["caption", "muted-text"])
            .build(),
    );
    grid_card.append(&build_preset_row(&view));
    sched_group.add(&grid_card);

    let schedule_error = FormError::unbound();
    let range_builder = build_range_builder(&view, &schedule_error);
    sched_group.add(&range_builder);
    sched_group.add(&view.ranges_list);
    render_schedule_ranges(&view);

    if let Some(ref block_id) = ed.id {
        let queued_section =
            build_queued_sessions_section(ed, block_id, view.sched_switch.upcast_ref());
        sched_group.add(&queued_section);
    }

    wire_schedule_toggle(
        &view,
        &sched_hint,
        &grid_card,
        &range_builder,
        &schedule_error,
    );

    (sched_group, sched_hint)
}

#[derive(Debug, PartialEq, Eq)]
struct PauseRowDisplay {
    title: &'static str,
    subtitle: String,
    paused_pill_text: Option<String>,
    show_committed_pill: bool,
    show_skip_btn: bool,
    skip_a11y_label: String,
    pause_btn_label: &'static str,
    pause_a11y_label: String,
    show_pause_btn: bool,
    show_resume_btn: bool,
    resume_a11y_label: String,
}

fn compute_pause_row_display(block: &BlockStatus, now: f64) -> PauseRowDisplay {
    let skip_a11y_label = format!("Skip next scheduled window for {}", block.config.name);
    let resume_a11y_label = format!("Resume schedule for {}", block.config.name);
    if let Some(paused_text) = schedule_paused_pill_text(block, now) {
        let subtitle = match block.next_weekly_start {
            Some(next) => format!("Next window: {}", format_time(next)),
            None => "Resumes automatically".to_string(),
        };
        let (pause_btn_label, pause_a11y_label) = pause_button_labels(&block.config.name, true);
        PauseRowDisplay {
            title: "Schedule paused",
            subtitle,
            paused_pill_text: Some(paused_text),
            show_committed_pill: false,
            show_skip_btn: false,
            skip_a11y_label,
            pause_btn_label,
            pause_a11y_label,
            show_pause_btn: true,
            show_resume_btn: true,
            resume_a11y_label,
        }
    } else if block.commitment_locked {
        let detail = if block.config.lock.is_strict() {
            "locked in until the window ends"
        } else {
            "unlock required to pause or skip"
        };
        let subtitle = match block.next_sched_start {
            Some(next) => format!("Starts at {} — {detail}", format_time(next)),
            None => format!("Starts soon — {detail}"),
        };
        let (pause_btn_label, pause_a11y_label) = pause_button_labels(&block.config.name, false);
        PauseRowDisplay {
            title: "Schedule committed",
            subtitle,
            paused_pill_text: None,
            show_committed_pill: true,
            show_skip_btn: true,
            skip_a11y_label,
            pause_btn_label,
            pause_a11y_label,
            show_pause_btn: true,
            show_resume_btn: false,
            resume_a11y_label,
        }
    } else {
        let subtitle = match block.next_weekly_start {
            Some(next) => format!("Next scheduled window: {}", format_time(next)),
            None => {
                "Pause until a date or skip the next occurrence without turning the schedule off."
                    .to_string()
            }
        };
        let (pause_btn_label, pause_a11y_label) = pause_button_labels(&block.config.name, false);
        PauseRowDisplay {
            title: "Temporary pause or skip",
            subtitle,
            paused_pill_text: None,
            show_committed_pill: false,
            show_skip_btn: true,
            skip_a11y_label,
            pause_btn_label,
            pause_a11y_label,
            show_pause_btn: true,
            show_resume_btn: false,
            resume_a11y_label,
        }
    }
}

struct PauseRowWeakWidgets {
    row: glib::WeakRef<gtk::ListBoxRow>,
    title: glib::WeakRef<gtk::Label>,
    subtitle: glib::WeakRef<gtk::Label>,
    paused_pill: glib::WeakRef<gtk::Label>,
    committed_pill: glib::WeakRef<gtk::Label>,
    skip_btn: glib::WeakRef<gtk::Button>,
    pause_btn: glib::WeakRef<gtk::Button>,
    resume_btn: glib::WeakRef<gtk::Button>,
}

impl PauseRowWeakWidgets {
    fn upgrade(&self) -> Option<PauseRowWidgets> {
        Some(PauseRowWidgets {
            row: self.row.upgrade()?,
            title: self.title.upgrade()?,
            subtitle: self.subtitle.upgrade()?,
            paused_pill: self.paused_pill.upgrade()?,
            committed_pill: self.committed_pill.upgrade()?,
            skip_btn: self.skip_btn.upgrade()?,
            pause_btn: self.pause_btn.upgrade()?,
            resume_btn: self.resume_btn.upgrade()?,
        })
    }
}

struct PauseRowWidgets {
    row: gtk::ListBoxRow,
    title: gtk::Label,
    subtitle: gtk::Label,
    paused_pill: gtk::Label,
    committed_pill: gtk::Label,
    skip_btn: gtk::Button,
    pause_btn: gtk::Button,
    resume_btn: gtk::Button,
}

impl PauseRowWidgets {
    fn apply(&self, display: &PauseRowDisplay) {
        self.title.set_label(display.title);
        self.subtitle.set_label(&display.subtitle);
        self.subtitle.set_visible(true);
        if let Some(ref paused_text) = display.paused_pill_text {
            self.paused_pill.set_label(paused_text);
            self.paused_pill.set_visible(true);
        } else {
            self.paused_pill.set_visible(false);
        }
        self.committed_pill.set_visible(display.show_committed_pill);
        a11y::set_label(&self.skip_btn, &display.skip_a11y_label);
        self.skip_btn.set_visible(display.show_skip_btn);
        self.pause_btn.set_label(display.pause_btn_label);
        a11y::set_label(&self.pause_btn, &display.pause_a11y_label);
        self.pause_btn.set_visible(display.show_pause_btn);
        a11y::set_label(&self.resume_btn, &display.resume_a11y_label);
        self.resume_btn.set_visible(display.show_resume_btn);
    }
}

fn connect_block_dialog_action(
    btn: &gtk::Button,
    ctx: &Rc<Ctx>,
    block_id: &str,
    action: fn(&Rc<Ctx>, &BlockStatus),
) {
    let (ctx, id) = (ctx.clone(), block_id.to_string());
    btn.connect_clicked(move |_| {
        if let Some(b) = ctx.store.block(&id) {
            action(&ctx, &b);
        }
    });
}

fn build_schedule_pause_row(ed: &Rc<Editor>, block_id: &str) -> gtk::ListBoxRow {
    let wrap_row = WrappingActionRow::new("Temporary pause or skip", None, false);
    let paused_pill = pill("", "break");
    let committed_pill = pill("Committed", "locked");
    let skip_btn = text_button_labeled("Skip next", &["flat"], "Skip next scheduled window");
    set_control_name(&skip_btn, "skip-next");
    let pause_btn = text_button_labeled("Pause schedule", &["flat"], "Pause schedule");
    set_control_name(&pause_btn, "pause-schedule");
    let resume_btn = text_button_labeled("Resume", &["flat"], "Resume schedule");
    set_control_name(&resume_btn, "resume-schedule");

    wrap_row.add_action(&paused_pill);
    wrap_row.add_action(&committed_pill);
    wrap_row.add_action(&skip_btn);
    wrap_row.add_action(&pause_btn);
    wrap_row.add_action(&resume_btn);

    connect_block_dialog_action(&skip_btn, &ed.ctx, block_id, dialogs::skip_next_schedule);
    connect_block_dialog_action(&pause_btn, &ed.ctx, block_id, dialogs::pause_schedule);
    connect_block_dialog_action(&resume_btn, &ed.ctx, block_id, dialogs::resume_schedule);

    let sync = {
        let ctx_weak = Rc::downgrade(&ed.ctx);
        let id = block_id.to_string();
        let widgets_weak = PauseRowWeakWidgets {
            row: wrap_row.row.downgrade(),
            title: wrap_row.title.downgrade(),
            subtitle: wrap_row.subtitle.downgrade(),
            paused_pill: paused_pill.downgrade(),
            committed_pill: committed_pill.downgrade(),
            skip_btn: skip_btn.downgrade(),
            pause_btn: pause_btn.downgrade(),
            resume_btn: resume_btn.downgrade(),
        };
        move || {
            let (Some(ctx), Some(widgets)) = (ctx_weak.upgrade(), widgets_weak.upgrade()) else {
                return;
            };
            let Some(b) = ctx.store.block(&id) else {
                widgets.row.set_visible(false);
                return;
            };
            let has_schedule = b.config.schedule_enabled && !b.config.schedule.is_empty();
            widgets.row.set_visible(has_schedule);
            if !has_schedule {
                return;
            }
            let display = compute_pause_row_display(&b, deepwork_core::now());
            widgets.apply(&display);
        }
    };
    sync();
    ed.ctx.store.subscribe_ui(sync);
    wrap_row.row
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EditorQueuedSessionsSig {
    block_name: String,
    upcoming_sessions_sec: Vec<(i64, i64)>,
    cancel_mode: QueuedSessionCancelMode,
}

impl EditorQueuedSessionsSig {
    fn from_status(b: &BlockStatus) -> Self {
        Self {
            block_name: b.config.name.clone(),
            upcoming_sessions_sec: b
                .upcoming_sessions
                .iter()
                .map(|&[s, e]| (s.round() as i64, e.round() as i64))
                .collect(),
            cancel_mode: derive_cancel_mode(b),
        }
    }
}

struct QueuedSectionWeakWidgets {
    section: glib::WeakRef<gtk::Box>,
    heading: glib::WeakRef<gtk::Label>,
    notice: glib::WeakRef<gtk::Label>,
    list: glib::WeakRef<gtk::ListBox>,
    fallback: glib::WeakRef<gtk::Widget>,
}

impl QueuedSectionWeakWidgets {
    fn upgrade(&self) -> Option<QueuedSectionWidgets> {
        Some(QueuedSectionWidgets {
            section: self.section.upgrade()?,
            heading: self.heading.upgrade()?,
            notice: self.notice.upgrade()?,
            list: self.list.upgrade()?,
            fallback: self.fallback.upgrade()?,
        })
    }
}

struct QueuedSectionWidgets {
    section: gtk::Box,
    heading: gtk::Label,
    notice: gtk::Label,
    list: gtk::ListBox,
    fallback: gtk::Widget,
}

fn build_queued_sessions_section(
    ed: &Rc<Editor>,
    block_id: &str,
    hide_fallback: &gtk::Widget,
) -> gtk::Box {
    let section = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(16)
        .visible(false)
        .build();
    let heading = gtk::Label::builder()
        .label("Scheduled one-off sessions")
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let notice = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .visible(false)
        .css_classes(["caption", "muted-text"])
        .build();
    let list = boxed_list();

    section.append(&heading);
    section.append(&notice);
    section.append(&list);

    let sync = {
        let ctx_weak = Rc::downgrade(&ed.ctx);
        let id = block_id.to_string();
        let widgets_weak = QueuedSectionWeakWidgets {
            section: section.downgrade(),
            heading: heading.downgrade(),
            notice: notice.downgrade(),
            list: list.downgrade(),
            fallback: hide_fallback.downgrade(),
        };
        let last_sig: RefCell<Option<Option<EditorQueuedSessionsSig>>> = RefCell::new(None);
        move || {
            let (Some(ctx), Some(widgets)) = (ctx_weak.upgrade(), widgets_weak.upgrade()) else {
                return;
            };
            let Some(block) = ctx.store.block(&id) else {
                if *last_sig.borrow() != Some(None) {
                    set_visible_with_fallback(&widgets.section, false, &[&widgets.fallback]);
                    rebuild_listbox(&widgets.list, &[&widgets.fallback], |_| {});
                    *last_sig.borrow_mut() = Some(None);
                }
                return;
            };
            let Some(state) = derive_queued_sessions_state(&block) else {
                if *last_sig.borrow() != Some(None) {
                    set_visible_with_fallback(&widgets.section, false, &[&widgets.fallback]);
                    rebuild_listbox(&widgets.list, &[&widgets.fallback], |_| {});
                    *last_sig.borrow_mut() = Some(None);
                }
                return;
            };

            let sig = EditorQueuedSessionsSig::from_status(&block);
            if last_sig.borrow().as_ref() == Some(&Some(sig.clone())) {
                return;
            }
            *last_sig.borrow_mut() = Some(Some(sig));

            widgets.heading.set_label(&state.editor_heading);
            if let Some(explanation) = state.cancel_mode.explanation() {
                widgets.notice.set_label(explanation);
                widgets.notice.set_visible(true);
            } else {
                widgets.notice.set_visible(false);
            }

            rebuild_listbox(&widgets.list, &[&widgets.fallback], |l| {
                for item in &state.items {
                    let subtitle = format!("Duration: {}", item.duration_label);
                    let wrap_row =
                        WrappingActionRow::new(&item.start_label, Some(&subtitle), false);
                    set_row_key(
                        &wrap_row.row,
                        &format!("queued-{}", item.start_ts.round() as i64),
                    );
                    match &state.cancel_mode {
                        QueuedSessionCancelMode::StrictLocked {
                            indicator,
                            explanation,
                        } => {
                            let lock_pill = pill(indicator, "locked");
                            lock_pill.set_tooltip_text(Some(explanation));
                            a11y::set_label(&lock_pill, &item.locked_accessible_label);
                            wrap_row.add_action(&lock_pill);
                        }
                        QueuedSessionCancelMode::Direct
                        | QueuedSessionCancelMode::UnlockRequired { .. } => {
                            let cancel_btn = text_button_labeled(
                                "Cancel",
                                &["flat"],
                                &item.cancel_accessible_label,
                            );
                            set_control_name(&cancel_btn, "cancel-scheduled");
                            let (ctx, id, start_ts) = (ctx.clone(), id.clone(), item.start_ts);
                            cancel_btn.connect_clicked(move |btn| {
                                if let Some(b) = ctx.store.block(&id) {
                                    dialogs::cancel_scheduled_session(&ctx, &b, start_ts, btn);
                                }
                            });
                            wrap_row.add_action(&cancel_btn);
                        }
                    }
                    l.append(&wrap_row.row);
                }
            });
            widgets.section.set_visible(true);
        }
    };
    sync();
    ed.ctx.store.subscribe_ui(sync);
    section
}

#[cfg(test)]
mod tests;

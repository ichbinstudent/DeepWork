//! Schedule grid and time-range controls for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::describe_schedule;
use deepwork_core::model::LockKind;

use super::draft::{RangeLockState, per_day_schedule_ranges};
use super::{Editor, boxed_list, group};
use crate::a11y;
use crate::util::{
    FormError, decorative_icon, icon_button, pill, rebuild_listbox, set_control_name, set_row_key,
};
use crate::widgets::schedule::ScheduleGrid;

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

fn render_schedule_ranges(
    ed: &Rc<Editor>,
    grid: &ScheduleGrid,
    sub: &adw::SwitchRow,
    list: &gtk::ListBox,
    add_range_btn: &gtk::Button,
) {
    let ranges = {
        let draft = ed.draft.borrow();
        per_day_schedule_ranges(&draft.config.schedule)
    };
    rebuild_listbox(list, &[add_range_btn.upcast_ref()], |list| {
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
            let lock_state = ed.draft.borrow().range_lock_state(weekly_range);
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
            let (ed2, grid2, sub2, list2, add_btn2) = (
                ed.clone(),
                grid.clone(),
                sub.clone(),
                list.clone(),
                add_range_btn.clone(),
            );
            rm.connect_clicked(move |_| {
                let (merged, sched_locked) = {
                    let mut draft = ed2.draft.borrow_mut();
                    let m = draft.remove_schedule_range(weekly_range);
                    (m, draft.schedule_locked())
                };
                grid2.set_ranges(&merged);
                sub2.set_subtitle(&schedule_subtitle(&merged, sched_locked));
                render_schedule_ranges(&ed2, &grid2, &sub2, &list2, &add_btn2);
            });
            row.add_suffix(&rm);
            list.append(&row);
        }
    });
}

pub(super) fn build_schedule_group(ed: &Rc<Editor>) -> (adw::PreferencesGroup, adw::ActionRow) {
    let (cfg, original, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.clone(), draft.original.clone(), draft.locked)
    };
    let sched_group = group(
        "Schedule",
        "Turn the block on automatically. Drag, click, or use arrow keys and Space on the grid, \
         or add time ranges below.",
    );
    let sched_switch = adw::SwitchRow::builder()
        .title("Block on a schedule")
        .subtitle(schedule_subtitle(
            &cfg.schedule,
            locked && original.schedule_enabled,
        ))
        .active(cfg.schedule_enabled)
        .build();
    sched_group.add(&sched_switch);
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
    if locked && original.schedule_enabled {
        // The daemon refuses turning a locked schedule off, so don't offer it.
        sched_switch.set_sensitive(false);
    }
    let grid = ScheduleGrid::new();
    grid.set_ranges(&cfg.schedule);
    if locked && original.schedule_enabled {
        grid.set_fixed(&original.schedule);
    }
    let grid_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .build();
    grid_card.add_css_class("schedule-card");
    grid_card.append(&grid.widget);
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

    let add_range_btn = gtk::Button::builder()
        .label("Add range")
        .valign(gtk::Align::Center)
        .build();
    add_range_btn.add_css_class("suggested-action");

    let render_ranges: Rc<dyn Fn()> = {
        let (ed, grid, sub, list, add_btn) = (
            ed.clone(),
            grid.clone(),
            sched_switch.clone(),
            ranges_list.clone(),
            add_range_btn.clone(),
        );
        Rc::new(move || render_schedule_ranges(&ed, &grid, &sub, &list, &add_btn))
    };

    {
        let ed = ed.clone();
        let grid_sync = grid.clone();
        let sub = sched_switch.clone();
        let render = render_ranges.clone();
        grid.connect_changed(move |ranges| {
            let (merged, sched_locked) = {
                let mut draft = ed.draft.borrow_mut();
                let m = draft.set_schedule(ranges.clone());
                (m, draft.schedule_locked())
            };
            if merged != ranges {
                grid_sync.set_ranges(&merged);
            }
            sub.set_subtitle(&schedule_subtitle(&merged, sched_locked));
            render();
        });
    }
    for (label, ranges) in schedule_presets {
        let b = gtk::Button::builder().label(label).build();
        b.add_css_class("flat");
        let (ed, grid, sub, render) = (
            ed.clone(),
            grid.clone(),
            sched_switch.clone(),
            render_ranges.clone(),
        );
        b.connect_clicked(move |_| {
            if label == "Clear" {
                let (has_removable, sched_locked) = {
                    let draft = ed.draft.borrow();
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
                        "This will remove all unlocked time ranges from this schedule. Locked \
                         times will stay in place.",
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
                let (ed2, grid2, sub2, render2) =
                    (ed.clone(), grid.clone(), sub.clone(), render.clone());
                d.connect_response(None, move |_, r| {
                    if r == "clear" {
                        let (merged, sched_locked) = {
                            let mut draft = ed2.draft.borrow_mut();
                            let m = draft.set_schedule(vec![]);
                            (m, draft.schedule_locked())
                        };
                        grid2.set_ranges(&merged);
                        sub2.set_subtitle(&schedule_subtitle(&merged, sched_locked));
                        render2();
                    }
                });
                d.present(Some(&ed.ctx.window));
                return;
            }
            let mut merged = ed.draft.borrow().config.schedule.clone();
            merged.extend(ranges.iter().copied());
            let (merged, sched_locked) = {
                let mut draft = ed.draft.borrow_mut();
                let m = draft.set_schedule(merged);
                (m, draft.schedule_locked())
            };
            grid.set_ranges(&merged);
            sub.set_subtitle(&schedule_subtitle(&merged, sched_locked));
            render();
        });
        preset_row.append(&b);
    }
    grid_card.append(&preset_row);
    sched_group.add(&grid_card);

    // Native keyboard- and single-pointer-accessible time-range builder.
    let range_builder = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .build();
    range_builder.add_css_class("schedule-range-builder");

    let schedule_error = FormError::unbound();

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
    range_builder.append(&day_box);

    let overnight_hint = gtk::Label::builder()
        .label("Overnight: continues into the next day")
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .css_classes(["caption", "muted-text"])
        .build();

    let start_labels: Vec<String> = (0..48).map(|i| format_hm(i * 30)).collect();
    let start_strs: Vec<&str> = start_labels.iter().map(String::as_str).collect();
    let start_dd = gtk::DropDown::from_strings(&start_strs);
    start_dd.set_selected(18); // 09:00

    let end_labels: Vec<String> = (1..=48).map(|i| format_hm(i * 30)).collect();
    let end_strs: Vec<&str> = end_labels.iter().map(String::as_str).collect();
    let end_dd = gtk::DropDown::from_strings(&end_strs);
    end_dd.set_selected(33); // 17:00

    let sync_overnight_hint = {
        let (start_dd, end_dd, overnight_hint) =
            (start_dd.clone(), end_dd.clone(), overnight_hint.clone());
        move || {
            let start_min = start_dd.selected() * 30;
            let end_min = (end_dd.selected() + 1) * 30;
            overnight_hint.set_visible(end_min < start_min);
        }
    };
    {
        let (err, sync_hint) = (schedule_error.clone(), sync_overnight_hint.clone());
        start_dd.connect_selected_notify(move |_| {
            err.clear();
            sync_hint();
        });
    }
    {
        let (err, sync_hint) = (schedule_error.clone(), sync_overnight_hint);
        end_dd.connect_selected_notify(move |_| {
            err.clear();
            sync_hint();
        });
    }

    {
        let ed = ed.clone();
        let grid = grid.clone();
        let sub = sched_switch.clone();
        let render = render_ranges.clone();
        let day_box = day_box.clone();
        let start_dd = start_dd.clone();
        let end_dd = end_dd.clone();
        let schedule_error = schedule_error.clone();
        add_range_btn.connect_clicked(move |_| {
            let selected_days: Vec<usize> = day_buttons
                .iter()
                .enumerate()
                .filter_map(|(i, b)| b.is_active().then_some(i))
                .collect();
            let start_min = start_dd.selected() * 30;
            let end_min = (end_dd.selected() + 1) * 30;
            let res = {
                let mut draft = ed.draft.borrow_mut();
                draft
                    .add_schedule_ranges(&selected_days, start_min, end_min)
                    .map(|m| (m, draft.schedule_locked()))
            };
            match res {
                Ok((merged, sched_locked)) => {
                    schedule_error.clear();
                    grid.set_ranges(&merged);
                    sub.set_subtitle(&schedule_subtitle(&merged, sched_locked));
                    render();
                }
                Err(msg) => {
                    if selected_days.is_empty() {
                        schedule_error.set_for(&day_box, &msg);
                    } else {
                        schedule_error.set_for(&end_dd, &msg);
                    }
                }
            }
        });
    }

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
    a11y::set_labelled_by(&start_dd, &[from_lbl.upcast_ref()]);
    a11y::set_labelled_by(&end_dd, &[to_lbl.upcast_ref()]);
    let start_pair = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    start_pair.append(&from_lbl);
    start_pair.append(&start_dd);
    let end_pair = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    end_pair.append(&to_lbl);
    end_pair.append(&end_dd);
    time_row.append(&start_pair);
    time_row.append(&end_pair);
    time_row.append(&add_range_btn);
    range_builder.append(&time_row);
    range_builder.append(&overnight_hint);
    range_builder.append(schedule_error.widget());

    sched_group.add(&range_builder);
    sched_group.add(&ranges_list);
    render_ranges();

    {
        let ed = ed.clone();
        let card = grid_card.clone();
        let builder = range_builder.clone();
        let list = ranges_list.clone();
        let schedule_error = schedule_error.clone();
        card.set_sensitive(cfg.schedule_enabled);
        builder.set_sensitive(cfg.schedule_enabled);
        list.set_sensitive(cfg.schedule_enabled);
        let hint = sched_hint.clone();
        sched_switch.connect_active_notify(move |s| {
            let active = s.is_active();
            ed.draft.borrow_mut().config.schedule_enabled = active;
            card.set_sensitive(active);
            builder.set_sensitive(active);
            list.set_sensitive(active);
            if !active {
                schedule_error.clear();
            }
            hint.set_visible(active && ed.draft.borrow().config.lock == LockKind::None);
        });
    }

    (sched_group, sched_hint)
}

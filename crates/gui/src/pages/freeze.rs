//! "Freeze" page: lock the whole computer immediately or on a weekly schedule.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{
    CompiledSchedule, Settings, current_zone, normalize_schedule, validate_freeze_schedule,
};
use deepwork_core::{describe_schedule, format_clock, format_duration, format_time};

use crate::a11y;
use crate::util::{AsyncFocusGuard, FormError, WrapToggleGroup, log_and_format_client_error};
use crate::widgets::schedule::ScheduleGrid;
use crate::window::Ctx;

const CHOICES: &[(u32, &str)] = &[
    (15, "15 min"),
    (30, "30 min"),
    (60, "1 hour"),
    (120, "2 hours"),
    (240, "4 hours"),
];

const DESCRIPTION: &str = "Lock your whole computer for a while. The screen locks right away and \
     locks again every time it's unlocked, until the timer runs out. There's no way to end it early.";

const IMMINENT_FREEZE_SECS: f64 = 60.0 * 60.0;

#[derive(Debug, Clone, PartialEq, Eq)]
struct NextFreezeDisplay {
    title: String,
    subtitle: String,
    can_skip: bool,
    imminent: bool,
}

fn bedtime_daily_ranges() -> Vec<[u32; 2]> {
    let mut ranges = Vec::new();
    for d in 0..7u32 {
        ranges.push([d * 1440 + 23 * 60, (d + 1) * 1440]);
        ranges.push([d * 1440, d * 1440 + 7 * 60]);
    }
    normalize_schedule(&ranges)
}

fn weeknights_ranges() -> Vec<[u32; 2]> {
    let mut ranges = Vec::new();
    // Sun..Thu 23:00-24:00 -> Mon..Fri 00:00-07:00
    for d in [6u32, 0, 1, 2, 3] {
        ranges.push([d * 1440 + 23 * 60, (d + 1) * 1440]);
        let next_d = (d + 1) % 7;
        ranges.push([next_d * 1440, next_d * 1440 + 7 * 60]);
    }
    normalize_schedule(&ranges)
}

fn lunch_weekdays_ranges() -> Vec<[u32; 2]> {
    normalize_schedule(
        &(0..5u32)
            .map(|d| [d * 1440 + 12 * 60, d * 1440 + 13 * 60])
            .collect::<Vec<_>>(),
    )
}

fn next_freeze_display(
    settings: &Settings,
    freeze_skip_until: f64,
    now: f64,
    frozen: bool,
    freeze_supported: bool,
) -> Option<NextFreezeDisplay> {
    if !freeze_supported
        || frozen
        || !settings.freeze_schedule_enabled
        || settings.freeze_schedule.is_empty()
    {
        return None;
    }
    let compiled = CompiledSchedule::new(&settings.freeze_schedule);
    let zone = current_zone();
    if freeze_skip_until > now {
        let next_at = compiled.next_start_from_in(freeze_skip_until, true, &zone);
        let subtitle = match next_at {
            Some(ts) => format!(
                "Skipped until {} · resumes {}",
                format_time(freeze_skip_until),
                format_time(ts)
            ),
            None => format!("Skipped until {}", format_time(freeze_skip_until)),
        };
        return Some(NextFreezeDisplay {
            title: "Next freeze skipped".into(),
            subtitle,
            can_skip: false,
            imminent: false,
        });
    }
    let next_at = compiled.next_start_from_in(now, false, &zone)?;
    let remaining = (next_at - now).max(0.0);
    let imminent = remaining <= IMMINENT_FREEZE_SECS;
    Some(NextFreezeDisplay {
        title: if imminent {
            "Scheduled freeze starting soon".into()
        } else {
            "Next scheduled freeze".into()
        },
        subtitle: format!(
            "Starts {} (in {})",
            format_time(next_at),
            format_duration(remaining)
        ),
        can_skip: true,
        imminent,
    })
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let minutes = Rc::new(Cell::new(30u32));

    // Top hero section
    let hero_icon = gtk::Image::builder()
        .icon_name("weather-snow-symbolic")
        .pixel_size(64)
        .halign(gtk::Align::Center)
        .build();
    let hero_title = gtk::Label::builder()
        .label("Freeze")
        .css_classes(["title-1"])
        .halign(gtk::Align::Center)
        .build();
    let hero_desc = gtk::Label::builder()
        .label(DESCRIPTION)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["muted-text"])
        .halign(gtk::Align::Center)
        .build();
    let countdown = gtk::Label::builder()
        .css_classes(["duration-big"])
        .halign(gtk::Align::Center)
        .visible(false)
        .build();

    let hero = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(6)
        .build();
    hero.append(&hero_icon);
    hero.append(&hero_title);
    hero.append(&hero_desc);
    hero.append(&countdown);

    // Immediate freeze controls
    let toggles = WrapToggleGroup::new(CHOICES);
    a11y::set_label(
        toggles.widget.upcast_ref::<gtk::Widget>(),
        "Freeze duration presets",
    );
    toggles.set_active(Some(30));
    let custom = adw::SpinRow::with_range(1.0, 720.0, 5.0);
    custom.set_title("Minutes");
    custom.set_value(30.0);
    let immediate_group = adw::PreferencesGroup::builder().title("Freeze now").build();
    immediate_group.add(&custom);

    let go = gtk::Button::builder()
        .label("Freeze for 30 min")
        .halign(gtk::Align::Center)
        .build();
    go.add_css_class("pill");
    go.add_css_class("destructive-action");

    let immediate_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .build();
    immediate_box.append(&toggles.widget);
    immediate_box.append(&immediate_group);
    immediate_box.append(&go);

    // Recurring weekly freeze schedule section
    let sched_group = adw::PreferencesGroup::builder()
        .title("Recurring freeze schedule")
        .description(
            "Lock your computer automatically every week with advance warnings before each \
             window starts. Each continuous window can be at most 12 hours and must leave at \
             least a 30-minute unlocked gap.",
        )
        .build();

    let sched_switch = adw::SwitchRow::builder()
        .title("Freeze on a schedule")
        .subtitle("No times selected")
        .build();
    sched_group.add(&sched_switch);

    let next_row = adw::ActionRow::builder()
        .title("Next scheduled freeze")
        .visible(false)
        .build();
    let skip_btn = gtk::Button::builder()
        .label("Skip next freeze")
        .valign(gtk::Align::Center)
        .build();
    next_row.add_suffix(&skip_btn);
    sched_group.add(&next_row);

    let grid = ScheduleGrid::new();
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
    let schedule_presets: Vec<(&str, Vec<[u32; 2]>)> = vec![
        ("Bedtime 23–07", bedtime_daily_ranges()),
        ("Weeknights 23–07", weeknights_ranges()),
        ("Lunch 12–13", lunch_weekdays_ranges()),
        ("Clear", vec![]),
    ];

    let sched_error = FormError::unbound();

    let save_btn = gtk::Button::builder()
        .label("Save schedule")
        .sensitive(false)
        .build();
    save_btn.add_css_class("suggested-action");
    let reset_btn = gtk::Button::builder()
        .label("Reset")
        .sensitive(false)
        .build();
    reset_btn.add_css_class("flat");
    let action_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::End)
        .margin_top(8)
        .build();
    action_bar.append(&reset_btn);
    action_bar.append(&save_btn);

    let draft_ranges: Rc<RefCell<Vec<[u32; 2]>>> = Rc::new(RefCell::new(Vec::new()));
    let draft_enabled = Rc::new(Cell::new(false));
    let saved_ranges: Rc<RefCell<Vec<[u32; 2]>>> = Rc::new(RefCell::new(Vec::new()));
    let saved_enabled = Rc::new(Cell::new(false));
    let syncing = Rc::new(Cell::new(false));
    let saving = Rc::new(Cell::new(false));
    let dirty = Rc::new(Cell::new(false));

    let refresh_draft_ui: Rc<dyn Fn()> = {
        let (draft_ranges, draft_enabled, saved_ranges, saved_enabled) = (
            draft_ranges.clone(),
            draft_enabled.clone(),
            saved_ranges.clone(),
            saved_enabled.clone(),
        );
        let (sched_switch, save_btn, reset_btn, dirty, saving) = (
            sched_switch.clone(),
            save_btn.clone(),
            reset_btn.clone(),
            dirty.clone(),
            saving.clone(),
        );
        Rc::new(move || {
            let dr = draft_ranges.borrow();
            let de = draft_enabled.get();
            let is_dirty = *dr != *saved_ranges.borrow() || de != saved_enabled.get();
            dirty.set(is_dirty);
            sched_switch.set_subtitle(&describe_schedule(&dr));
            save_btn.set_sensitive(is_dirty && !saving.get());
            reset_btn.set_sensitive(is_dirty && !saving.get());
        })
    };

    for (label, ranges) in schedule_presets {
        let btn = gtk::Button::builder().label(label).build();
        btn.add_css_class("flat");
        let (draft_ranges, grid, sched_error, refresh_draft_ui) = (
            draft_ranges.clone(),
            grid.clone(),
            sched_error.clone(),
            refresh_draft_ui.clone(),
        );
        btn.connect_clicked(move |_| {
            sched_error.clear();
            let next = normalize_schedule(&ranges);
            *draft_ranges.borrow_mut() = next.clone();
            grid.set_ranges(&next);
            refresh_draft_ui();
        });
        preset_row.append(&btn);
    }
    grid_card.append(&preset_row);
    sched_group.add(&grid_card);
    sched_group.add(sched_error.widget());
    sched_group.add(&action_bar);

    {
        let (draft_ranges, grid_sync, sched_error, refresh_draft_ui) = (
            draft_ranges.clone(),
            grid.clone(),
            sched_error.clone(),
            refresh_draft_ui.clone(),
        );
        grid.connect_changed(move |ranges| {
            sched_error.clear();
            let normalized = normalize_schedule(&ranges);
            if normalized != ranges {
                grid_sync.set_ranges(&normalized);
            }
            *draft_ranges.borrow_mut() = normalized;
            refresh_draft_ui();
        });
    }

    {
        let (draft_enabled, syncing, sched_error, refresh_draft_ui) = (
            draft_enabled.clone(),
            syncing.clone(),
            sched_error.clone(),
            refresh_draft_ui.clone(),
        );
        sched_switch.connect_active_notify(move |sw| {
            if syncing.get() {
                return;
            }
            sched_error.clear();
            draft_enabled.set(sw.is_active());
            refresh_draft_ui();
        });
    }

    {
        let (
            draft_ranges,
            draft_enabled,
            saved_ranges,
            saved_enabled,
            grid,
            sched_switch,
            syncing,
            sched_error,
            refresh_draft_ui,
        ) = (
            draft_ranges.clone(),
            draft_enabled.clone(),
            saved_ranges.clone(),
            saved_enabled.clone(),
            grid.clone(),
            sched_switch.clone(),
            syncing.clone(),
            sched_error.clone(),
            refresh_draft_ui.clone(),
        );
        reset_btn.connect_clicked(move |_| {
            sched_error.clear();
            let sr = saved_ranges.borrow().clone();
            let se = saved_enabled.get();
            *draft_ranges.borrow_mut() = sr.clone();
            draft_enabled.set(se);
            syncing.set(true);
            sched_switch.set_active(se);
            grid.set_ranges(&sr);
            syncing.set(false);
            refresh_draft_ui();
        });
    }

    {
        let (
            ctx,
            draft_ranges,
            draft_enabled,
            saved_ranges,
            saved_enabled,
            saving,
            sched_error,
            refresh_draft_ui,
        ) = (
            ctx.clone(),
            draft_ranges.clone(),
            draft_enabled.clone(),
            saved_ranges.clone(),
            saved_enabled.clone(),
            saving.clone(),
            sched_error.clone(),
            refresh_draft_ui.clone(),
        );
        save_btn.connect_clicked(move |btn| {
            if saving.get() {
                return;
            }
            sched_error.clear();
            let validated = match validate_freeze_schedule(&draft_ranges.borrow()) {
                Ok(v) => v,
                Err(e) => {
                    sched_error.set(&e.0);
                    return;
                }
            };
            let enabled = draft_enabled.get();
            let current = ctx
                .store
                .status()
                .map(|s| s.settings.clone())
                .unwrap_or_default();
            let settings = Settings {
                freeze_schedule: validated.clone(),
                freeze_schedule_enabled: enabled,
                ..current
            };
            let focus_guard = AsyncFocusGuard::capture(btn);
            saving.set(true);
            refresh_draft_ui();
            let (
                ctx2,
                draft_ranges,
                draft_enabled,
                saved_ranges,
                saved_enabled,
                saving,
                sched_error,
                refresh_draft_ui,
            ) = (
                ctx.clone(),
                draft_ranges.clone(),
                draft_enabled.clone(),
                saved_ranges.clone(),
                saved_enabled.clone(),
                saving.clone(),
                sched_error.clone(),
                refresh_draft_ui.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| c.set_settings(settings),
                move |res| {
                    saving.set(false);
                    match res {
                        Ok(()) => {
                            if let Some(s) = ctx2.store.status() {
                                *saved_ranges.borrow_mut() = s.settings.freeze_schedule.clone();
                                saved_enabled.set(s.settings.freeze_schedule_enabled);
                                *draft_ranges.borrow_mut() = s.settings.freeze_schedule.clone();
                                draft_enabled.set(s.settings.freeze_schedule_enabled);
                            }
                        }
                        Err(e) => {
                            sched_error.set(&log_and_format_client_error(&e));
                        }
                    }
                    refresh_draft_ui();
                    focus_guard.restore();
                },
            );
        });
    }

    {
        let (ctx, sched_error) = (ctx.clone(), sched_error.clone());
        skip_btn.connect_clicked(move |btn| {
            let focus_guard = AsyncFocusGuard::capture(btn);
            sched_error.clear();
            btn.set_sensitive(false);
            let (btn, sched_error) = (btn.clone(), sched_error.clone());
            ctx.store.run_and_refresh(
                move |c| c.skip_next_freeze().map(|_| ()),
                move |res| {
                    btn.set_sensitive(true);
                    if let Err(e) = res {
                        sched_error.set(&log_and_format_client_error(&e));
                    }
                    focus_guard.restore();
                },
            );
        });
    }

    // Immediate freeze handlers
    let set_minutes = {
        let (minutes, go) = (minutes.clone(), go.clone());
        move |m: u32| {
            minutes.set(m);
            go.set_label(&format!("Freeze for {}", format_duration(m as f64 * 60.0)));
        }
    };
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
    {
        let ctx = ctx.clone();
        go.connect_clicked(move |btn| {
            let focus_guard = AsyncFocusGuard::capture(btn);
            let m = minutes.get();
            let until = format_time(deepwork_core::now() + m as f64 * 60.0);
            let d = adw::AlertDialog::new(
                Some(&format!("Freeze for {}?", format_duration(m as f64 * 60.0))),
                Some(&format!(
                    "Save your work first. Your screen will lock now and keep locking until {until}. This can't be cancelled."
                )),
            );
            d.add_response("cancel", "Cancel");
            d.add_response("freeze", "Freeze");
            d.set_response_appearance("freeze", adw::ResponseAppearance::Destructive);
            d.set_default_response(Some("cancel"));
            let (ctx2, btn) = (ctx.clone(), btn.clone());
            d.connect_response(None, move |_, r| {
                if r == "freeze" {
                    btn.set_sensitive(false);
                    let (btn, focus_guard) = (btn.clone(), focus_guard.clone());
                    ctx2.act(
                        move |c| c.freeze(m),
                        move |_| {
                            btn.set_sensitive(true);
                            focus_guard.restore();
                        },
                    );
                }
            });
            d.present(Some(&ctx.window));
        });
    }

    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_top(18)
        .margin_bottom(28)
        .margin_start(18)
        .margin_end(18)
        .build();
    inner.append(&hero);
    inner.append(&immediate_box);
    inner.append(&sched_group);

    let clamp = adw::Clamp::builder()
        .maximum_size(720)
        .child(&inner)
        .build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build();

    let update = {
        let ctx = ctx.clone();
        let (hero_title, hero_desc, countdown, immediate_box, sched_group, next_row, skip_btn) = (
            hero_title.clone(),
            hero_desc.clone(),
            countdown.clone(),
            immediate_box.clone(),
            sched_group.clone(),
            next_row.clone(),
            skip_btn.clone(),
        );
        let (
            sched_switch,
            grid,
            draft_ranges,
            draft_enabled,
            saved_ranges,
            saved_enabled,
            syncing,
            dirty,
            refresh_draft_ui,
        ) = (
            sched_switch.clone(),
            grid.clone(),
            draft_ranges.clone(),
            draft_enabled.clone(),
            saved_ranges.clone(),
            saved_enabled.clone(),
            syncing.clone(),
            dirty.clone(),
            refresh_draft_ui.clone(),
        );
        move || {
            let Some(s) = ctx.store.status() else { return };
            let now = deepwork_core::now();
            let frozen = s.frozen_until > now;
            let caps = ctx.store.capabilities();

            immediate_box.set_sensitive(caps.freeze);
            sched_group.set_sensitive(caps.freeze && !frozen);
            hero_desc.set_label(&if caps.freeze {
                DESCRIPTION.to_string()
            } else {
                format!("Freeze isn't available on {} yet.", caps.os)
            });
            immediate_box.set_visible(!frozen);
            countdown.set_visible(frozen);

            if frozen {
                let until = format_time(s.frozen_until);
                hero_title.set_label(&format!("Frozen until {until}"));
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
                hero_title.set_label("Freeze");
                ctx.announce_change(
                    "freeze_state",
                    "not_frozen",
                    Some("Freeze ended."),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }

            let remote_changed = *saved_ranges.borrow() != s.settings.freeze_schedule
                || saved_enabled.get() != s.settings.freeze_schedule_enabled;
            if remote_changed {
                *saved_ranges.borrow_mut() = s.settings.freeze_schedule.clone();
                saved_enabled.set(s.settings.freeze_schedule_enabled);
                if !dirty.get() {
                    *draft_ranges.borrow_mut() = s.settings.freeze_schedule.clone();
                    draft_enabled.set(s.settings.freeze_schedule_enabled);
                    syncing.set(true);
                    sched_switch.set_active(s.settings.freeze_schedule_enabled);
                    grid.set_ranges(&s.settings.freeze_schedule);
                    syncing.set(false);
                }
                refresh_draft_ui();
            }

            if let Some(display) =
                next_freeze_display(&s.settings, s.freeze_skip_until, now, frozen, caps.freeze)
            {
                next_row.set_visible(true);
                next_row.set_title(&display.title);
                next_row.set_subtitle(&display.subtitle);
                skip_btn.set_visible(display.can_skip);
                if display.imminent {
                    skip_btn.add_css_class("suggested-action");
                } else {
                    skip_btn.remove_css_class("suggested-action");
                }
            } else {
                next_row.set_visible(false);
            }
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&scrolled));
    tv.upcast()
}

#[cfg(test)]
#[path = "freeze_tests.rs"]
mod tests;

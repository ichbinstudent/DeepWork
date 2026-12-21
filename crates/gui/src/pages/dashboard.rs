//! "Focus" page: what's running now and a quick way to start something.

mod state;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{LockKind, today_key};
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::{format_duration, format_time};

use crate::a11y;
use crate::block_actions::{BreakAction, StopAction, UnlockActionState, break_action, stop_action};
use crate::dialogs;
use crate::editor;
use crate::prefs;
use crate::starters::StarterSection;
use crate::util::{
    AsyncFocusGuard, badge, decorative_icon, decorative_lock_icon, dot, focus_listbox, glib_escape,
    icon_button, icon_button_labeled, idle_block_summary, live_line, pill, rebuild_listbox,
    row_key, schedule_paused_pill_text, set_control_name, set_row_key, set_visible_with_fallback,
    text_button, text_button_labeled, usage_quota_label,
};
use crate::widgets::ring::{COMPACT_MAX_DIAMETER, Ring};
use crate::window::Ctx;

pub(crate) use state::BreakRingTracker;
#[cfg(test)]
pub(crate) use state::format_focus_subtitle;
use state::{
    DashboardSig, EnforcingCountsCache, HeroAnnouncement, HeroState, QuickStartTarget,
    derive_hero_state, select_quick_start_target,
};

fn break_action_button(ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) -> Option<gtk::Button> {
    let take_break_button = |tooltip: &str, accessible: &str| {
        let btn = icon_button_labeled("dw-coffee-symbolic", tooltip, accessible);
        set_control_name(&btn, "break");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        btn.connect_clicked(move |_| {
            if let Some(b) = ctx.store.block(&id) {
                dialogs::take_break(&ctx, &b);
            }
        });
        btn
    };
    match break_action(b, now) {
        BreakAction::EndBreak => {
            let btn = text_button_labeled(
                "End Break",
                &["flat"],
                &format!("End break for {}", b.config.name),
            );
            set_control_name(&btn, "break");
            let (ctx, id) = (ctx.clone(), b.id.clone());
            btn.connect_clicked(move |b| {
                let focus_guard = AsyncFocusGuard::capture(b);
                b.set_sensitive(false);
                let (b, id) = (b.clone(), id.clone());
                ctx.act(
                    move |c| c.end_break(&id),
                    move |_| {
                        b.set_sensitive(true);
                        focus_guard.restore();
                    },
                );
            });
            Some(btn)
        }
        BreakAction::Cooldown { remaining_secs } => Some(take_break_button(
            &format!("Break cooldown ({} left)", format_duration(remaining_secs)),
            &format!("Break cooldown for {}", b.config.name),
        )),
        BreakAction::Available {
            allowance_left_secs,
        } => Some(take_break_button(
            &format!(
                "Take a break ({} left today)",
                format_duration(allowance_left_secs)
            ),
            &format!("Take a break from {}", b.config.name),
        )),
        BreakAction::None => None,
    }
}

fn add_time_button(ctx: &Rc<Ctx>, b: &BlockStatus) -> gtk::Button {
    let more = icon_button_labeled(
        "list-add-symbolic",
        "Add time",
        &format!("Add time to {}", b.config.name),
    );
    set_control_name(&more, "add-time");
    let (ctx, id) = (ctx.clone(), b.id.clone());
    more.connect_clicked(move |_| {
        if let Some(b) = ctx.store.block(&id) {
            dialogs::start(&ctx, &b, None);
        }
    });
    more
}

fn stop_or_unlock_button(ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) -> gtk::Button {
    let unlock_icon_button = |tooltip: &str, label: &str| {
        let btn = icon_button_labeled("changes-prevent-symbolic", tooltip, label);
        set_control_name(&btn, "unlock");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        btn.connect_clicked(move |_| {
            if let Some(b) = ctx.store.block(&id) {
                dialogs::unlock(&ctx, &b);
            }
        });
        btn
    };
    let stop_button = |label: &str, accessible: &str| {
        let stop = text_button_labeled(label, &["flat", "error"], accessible);
        set_control_name(&stop, "stop");
        let (ctx, id) = (ctx.clone(), b.id.clone());
        stop.connect_clicked(move |_| {
            if let Some(b) = ctx.store.block(&id) {
                dialogs::confirm_stop(&ctx, &b);
            }
        });
        stop
    };
    match stop_action(b, now) {
        StopAction::Unlock(UnlockActionState::CooldownClaim) => {
            let btn = text_button_labeled(
                "Confirm Unlock",
                &["flat", "error"],
                &format!("Confirm unlock for {}", b.config.name),
            );
            set_control_name(&btn, "unlock");
            let (ctx, id) = (ctx.clone(), b.id.clone());
            btn.connect_clicked(move |_| {
                if let Some(b) = ctx.store.block(&id) {
                    dialogs::unlock(&ctx, &b);
                }
            });
            btn
        }
        StopAction::Unlock(UnlockActionState::CooldownPending) => {
            unlock_icon_button("Cooldown pending", &format!("Unlock {}", b.config.name))
        }
        StopAction::Unlock(UnlockActionState::Ready) => {
            unlock_icon_button("Unlock", &format!("Unlock {}", b.config.name))
        }
        StopAction::LockedUntilEnd { .. } => {
            unlock_icon_button("Locked", &format!("{} is locked", b.config.name))
        }
        StopAction::UndoGrace => stop_button("Undo", &format!("Undo {}", b.config.name)),
        StopAction::Stop => stop_button("Stop", &format!("Stop {}", b.config.name)),
    }
}

fn active_row(
    ctx: &Rc<Ctx>,
    b: &BlockStatus,
    now: f64,
) -> (gtk::ListBoxRow, gtk::Label, BlockStatus) {
    let title = gtk::Label::builder()
        .label(&b.config.name)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["title"])
        .build();
    let subtitle = gtk::Label::builder()
        .label(live_line(b, now))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["subtitle", "muted-text", "caption"])
        .build();
    let text_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    text_box.append(&title);
    text_box.append(&subtitle);

    let header_box = gtk::Box::builder()
        .spacing(12)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    header_box.append(&dot(&b.config.color));
    header_box.append(&text_box);

    let actions = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .valign(gtk::Align::Center)
        .build();

    let (text, class) = badge(b);
    actions.append(&pill(text, class));
    if let Some(btn) = break_action_button(ctx, b, now) {
        actions.append(&btn);
    }
    actions.append(&add_time_button(ctx, b));
    actions.append(&stop_or_unlock_button(ctx, b, now));
    actions.append(&decorative_icon("go-next-symbolic"));

    let outer = adw::WrapBox::builder()
        .child_spacing(12)
        .line_spacing(8)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .build();
    outer.append(&header_box);
    outer.append(&actions);

    let row = gtk::ListBoxRow::builder()
        .activatable(true)
        .child(&outer)
        .build();
    set_row_key(&row, &b.id);
    (row, subtitle, b.clone())
}

fn idle_row(ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) -> adw::ActionRow {
    let mut summary = idle_block_summary(b, now);
    if let Some(quota) = usage_quota_label(b) {
        summary.push_str(&format!(" · {quota}"));
    }
    let row = adw::ActionRow::builder()
        .title(glib_escape(&b.config.name))
        .subtitle(glib_escape(&summary))
        .activatable(true)
        .build();
    set_row_key(&row, &b.id);
    row.add_prefix(&dot(&b.config.color));
    if b.usage_metering {
        let (text, class) = badge(b);
        row.add_suffix(&pill(text, class));
    }
    if b.commitment_locked {
        row.add_suffix(&pill("Committed", "locked"));
    }
    if b.config.lock != LockKind::None {
        row.add_suffix(&decorative_lock_icon(b.config.lock));
    }
    if let Some(&[start_ts, _]) = b.upcoming_sessions.first() {
        row.add_suffix(&pill(&format!("Starts {}", format_time(start_ts)), "break"));
        if !b.settings_locked {
            let cancel = text_button_labeled(
                "Cancel",
                &["flat"],
                &format!("Cancel scheduled session for {}", b.config.name),
            );
            set_control_name(&cancel, "cancel-scheduled");
            {
                let (ctx, id, name) = (ctx.clone(), b.id.clone(), b.config.name.clone());
                cancel.connect_clicked(move |btn| {
                    let focus_guard = AsyncFocusGuard::capture(btn);
                    btn.set_sensitive(false);
                    let (ctx2, btn, id, name) =
                        (ctx.clone(), btn.clone(), id.clone(), name.clone());
                    ctx.act(
                        move |c| c.cancel_scheduled_session(&id, start_ts),
                        move |res| {
                            btn.set_sensitive(true);
                            if res.is_some() {
                                ctx2.toast(&format!("Cancelled scheduled session for “{name}”"));
                            } else {
                                focus_guard.restore();
                            }
                        },
                    );
                });
            }
            row.add_suffix(&cancel);
        }
    }
    if b.config.schedule_enabled && !b.config.schedule.is_empty() {
        if let Some(paused_text) = schedule_paused_pill_text(b, now) {
            row.add_suffix(&pill(&paused_text, "break"));
            let resume = text_button_labeled(
                "Resume schedule",
                &["flat"],
                &format!("Resume schedule for {}", b.config.name),
            );
            set_control_name(&resume, "resume-schedule");
            {
                let (ctx, id) = (ctx.clone(), b.id.clone());
                resume.connect_clicked(move |_| {
                    if let Some(b) = ctx.store.block(&id) {
                        dialogs::resume_schedule(&ctx, &b);
                    }
                });
            }
            row.add_suffix(&resume);
        } else {
            let skip = text_button_labeled(
                "Skip next",
                &["flat"],
                &format!("Skip next scheduled window for {}", b.config.name),
            );
            set_control_name(&skip, "skip-next");
            if b.commitment_locked {
                skip.set_tooltip_text(Some(if b.config.lock.is_strict() {
                    "Committed — starts soon and can't be skipped"
                } else {
                    "Committed — unlock required to skip"
                }));
            }
            {
                let (ctx, id) = (ctx.clone(), b.id.clone());
                skip.connect_clicked(move |_| {
                    if let Some(b) = ctx.store.block(&id) {
                        dialogs::skip_next_schedule(&ctx, &b);
                    }
                });
            }
            row.add_suffix(&skip);

            let pause_tooltip = if b.commitment_locked {
                if b.config.lock.is_strict() {
                    "Committed — starts soon and can't be paused"
                } else {
                    "Committed — unlock required to pause schedule"
                }
            } else {
                "Pause schedule"
            };
            let pause = icon_button_labeled(
                "media-playback-pause-symbolic",
                pause_tooltip,
                &format!("Pause schedule for {}", b.config.name),
            );
            set_control_name(&pause, "pause-schedule");
            {
                let (ctx, id) = (ctx.clone(), b.id.clone());
                pause.connect_clicked(move |_| {
                    if let Some(b) = ctx.store.block(&id) {
                        dialogs::pause_schedule(&ctx, &b);
                    }
                });
            }
            row.add_suffix(&pause);
        }
    }
    let start = text_button_labeled("Start", &[], &format!("Start {}", b.config.name));
    set_control_name(&start, "start");
    {
        let (ctx, b) = (ctx.clone(), b.clone());
        start.connect_clicked(move |_| dialogs::start(&ctx, &b, None));
    }
    row.add_suffix(&start);
    row.add_suffix(&decorative_icon("go-next-symbolic"));
    let (ctx, b) = (ctx.clone(), b.clone());
    row.connect_activated(move |_| editor::open(&ctx, Some(&b)));
    row
}

struct HeroWidgets {
    hero: gtk::Box,
    title: gtk::Label,
    subtitle: gtk::Label,
    ring: Ring,
}

impl HeroWidgets {
    fn apply(&self, ctx: &Ctx, state: &HeroState) {
        // Only touch the classes when they change: every change restyles
        // the whole hero.
        for (class, on) in [
            ("frozen", state.classes.frozen),
            ("active", state.classes.active),
        ] {
            if self.hero.has_css_class(class) != on {
                if on {
                    self.hero.add_css_class(class);
                } else {
                    self.hero.remove_css_class(class);
                }
            }
        }
        self.title.set_label(state.title);
        self.subtitle.set_label(&state.subtitle);
        self.ring.set(
            state.ring.fraction,
            state.ring.color.clone(),
            &state.ring.value,
            state.ring.caption,
            state.ring.mode,
        );
        apply_hero_announcement(ctx, &state.announcement);
    }
}

fn apply_hero_announcement(ctx: &Ctx, announcement: &HeroAnnouncement) {
    let priority = gtk::AccessibleAnnouncementPriority::Medium;
    match announcement {
        HeroAnnouncement::Frozen {
            freeze_state,
            freeze_message,
        } => {
            ctx.announce_change("freeze_state", freeze_state, Some(freeze_message), priority);
            ctx.record_announcement_state("hero_state", "frozen");
        }
        HeroAnnouncement::Active {
            hero_state,
            hero_message,
        } => {
            ctx.record_announcement_state("freeze_state", "not_frozen");
            ctx.announce_change("hero_state", hero_state, Some(hero_message), priority);
        }
        HeroAnnouncement::Idle { hero_message } => {
            let freeze_ended = ctx.announce_change(
                "freeze_state",
                "not_frozen",
                Some("Freeze ended."),
                priority,
            );
            if freeze_ended {
                ctx.record_announcement_state("hero_state", "idle");
            } else {
                ctx.announce_change("hero_state", "idle", Some(hero_message), priority);
            }
        }
    }
}

struct ListWidgets {
    running: adw::PreferencesGroup,
    running_list: gtk::ListBox,
    others: adw::PreferencesGroup,
    others_list: gtk::ListBox,
    create_btn: gtk::Button,
    new_btn: gtk::Button,
    starters: StarterSection,
}

impl ListWidgets {
    fn rebuild(
        &self,
        ctx: &Rc<Ctx>,
        status: &Status,
        active: &[&BlockStatus],
        idle: &[&BlockStatus],
        now: f64,
        live_rows: &mut Vec<(gtk::Label, String)>,
    ) {
        let running_fallbacks: [&gtk::Widget; 3] = [
            self.others_list.upcast_ref(),
            self.create_btn.upcast_ref(),
            self.new_btn.upcast_ref(),
        ];
        let idle_fallbacks: [&gtk::Widget; 3] = [
            self.running_list.upcast_ref(),
            self.create_btn.upcast_ref(),
            self.new_btn.upcast_ref(),
        ];
        if status.blocks.is_empty() {
            self.create_btn.set_visible(true);
            self.starters.sync(true, &ctx.store.capabilities());
        }
        live_rows.clear();
        rebuild_listbox(&self.running_list, &running_fallbacks, |list| {
            for b in active {
                let (row, subtitle, b) = active_row(ctx, b, now);
                list.append(&row);
                live_rows.push((subtitle, b.id));
            }
            self.running.set_visible(!active.is_empty());
        });
        rebuild_listbox(&self.others_list, &idle_fallbacks, |list| {
            for b in idle {
                list.append(&idle_row(ctx, b, now));
            }
            self.others.set_visible(!idle.is_empty());
        });
        if !status.blocks.is_empty() {
            let empty_hide_fallbacks: [&gtk::Widget; 3] = [
                self.running_list.upcast_ref(),
                self.others_list.upcast_ref(),
                self.new_btn.upcast_ref(),
            ];
            set_visible_with_fallback(&self.create_btn, false, &empty_hide_fallbacks);
            set_visible_with_fallback(self.starters.widget(), false, &empty_hide_fallbacks);
            self.starters.sync(false, &ctx.store.capabilities());
        }
    }
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let new_btn = icon_button("list-add-symbolic", "New block");
    {
        let ctx = ctx.clone();
        new_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }
    header.pack_start(&new_btn);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 28);

    // ---------------------------------------------------------------- hero
    let hero = gtk::Box::builder().spacing(32).build();
    hero.add_css_class("hero");
    let ring = Ring::new(176);
    hero.append(&ring.widget);
    let info = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    let title = a11y::heading_label("", 1, "hero-title");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    let subtitle = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["hero-subtitle"])
        .build();
    info.append(&title);
    info.append(&subtitle);

    let create_btn = text_button("Create Your First Block", &["pill", "suggested-action"]);
    if let Some(lbl) = create_btn.child().and_downcast::<gtk::Label>() {
        lbl.set_wrap(true);
        lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        lbl.set_justify(gtk::Justification::Center);
    }
    create_btn.set_halign(gtk::Align::Start);
    create_btn.set_margin_top(14);
    info.append(&create_btn);

    let quick_start_btn = text_button("", &["pill", "suggested-action"]);
    if let Some(lbl) = quick_start_btn.child().and_downcast::<gtk::Label>() {
        lbl.set_wrap(true);
        lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        lbl.set_justify(gtk::Justification::Center);
    }
    quick_start_btn.set_halign(gtk::Align::Start);
    quick_start_btn.set_margin_top(14);
    quick_start_btn.set_visible(false);
    set_control_name(&quick_start_btn, "quick-start");
    info.append(&quick_start_btn);
    hero.append(&info);
    ctx.narrow.add_setter(
        &hero,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    ctx.compact.add_setter(
        &hero,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    {
        let ring_apply = ring.clone();
        ctx.compact.connect_apply(move |_| {
            ring_apply.set_max_diameter(Some(COMPACT_MAX_DIAMETER));
        });
        let ring_unapply = ring.clone();
        ctx.compact.connect_unapply(move |_| {
            ring_unapply.set_max_diameter(None);
        });
    }
    content.append(&hero);

    let starters = StarterSection::new(ctx);
    content.append(starters.widget());
    {
        let ctx = ctx.clone();
        create_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }

    // ---------------------------------------------------------------- lists
    let running = adw::PreferencesGroup::builder()
        .title("Running now")
        .build();
    let running_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    running_list.add_css_class("boxed-list");
    {
        let ctx = ctx.clone();
        running_list.connect_row_activated(move |_, row| {
            if let Some(id) = row_key(row)
                && let Some(b) = ctx.store.block(&id)
            {
                editor::open(&ctx, Some(&b));
            }
        });
    }
    running.add(&running_list);
    content.append(&running);

    let others = adw::PreferencesGroup::builder()
        .title("Your blocks")
        .build();
    let others_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    others_list.add_css_class("boxed-list");
    others.add(&others_list);
    content.append(&others);

    // ---------------------------------------------------------------- updates
    let quick_start_target: Rc<RefCell<Option<QuickStartTarget>>> = Rc::default();
    let quick_start_in_flight = Rc::new(Cell::new(false));
    {
        let ctx = ctx.clone();
        let quick_start_target = quick_start_target.clone();
        let in_flight = quick_start_in_flight.clone();
        quick_start_btn.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let Some(target) = quick_start_target.borrow().clone() else {
                return;
            };
            let Some(block) = ctx.store.block(&target.block_id) else {
                return;
            };
            if block.active || block.config.lock != LockKind::None {
                dialogs::start(&ctx, &block, Some(target.duration_minutes));
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            btn.set_sensitive(false);
            let id_rpc = block.id.clone();
            let id_done = block.id.clone();
            let name = block.config.name.clone();
            let minutes = target.duration_minutes;
            let (ctx2, btn, in_flight) = (ctx.clone(), btn.clone(), in_flight.clone());
            ctx.act(
                move |c| c.start_block(&id_rpc, minutes, None),
                move |res| {
                    in_flight.set(false);
                    btn.set_sensitive(true);
                    if res.is_some() {
                        prefs::save_last_start(&id_done, minutes);
                        let until = ctx2
                            .store
                            .block(&id_done)
                            .and_then(|b| b.window_end)
                            .map(format_time)
                            .unwrap_or_default();
                        ctx2.toast(&format!("“{name}” is on until {until}"));
                    } else {
                        focus_guard.restore();
                    }
                },
            );
        });
    }

    let hero_widgets = HeroWidgets {
        hero,
        title,
        subtitle,
        ring,
    };
    let running_list_pop = running_list.clone();
    let others_list_pop = others_list.clone();
    let quick_start_pop = quick_start_btn.clone();
    let create_btn_pop = create_btn.clone();
    let new_btn_pop = new_btn.clone();
    let list_widgets = ListWidgets {
        running,
        running_list,
        others,
        others_list,
        create_btn,
        new_btn,
        starters,
    };
    let sig = Rc::new(RefCell::new(DashboardSig::default()));
    let last_start_cache = Rc::new(RefCell::new(prefs::last_start()));
    let counts_cache = Rc::new(RefCell::new(EnforcingCountsCache::default()));
    let break_tracker = Rc::new(RefCell::new(BreakRingTracker::default()));
    let live_rows: Rc<RefCell<Vec<(gtk::Label, String)>>> = Rc::default();
    let update = {
        let ctx = ctx.clone();
        let quick_start_btn = quick_start_btn.clone();
        let quick_start_target = quick_start_target.clone();
        let last_start_cache = last_start_cache.clone();
        move || {
            let Some(s) = ctx.store.status() else {
                return;
            };
            let now = deepwork_core::now();
            let active: Vec<&BlockStatus> = s.blocks.iter().filter(|b| b.active).collect();
            let idle: Vec<&BlockStatus> = s.blocks.iter().filter(|b| !b.active).collect();

            if sig.borrow_mut().changed(&s, now) {
                *last_start_cache.borrow_mut() = prefs::last_start();
                let mut rows = live_rows.borrow_mut();
                list_widgets.rebuild(&ctx, &s, &active, &idle, now, &mut rows);
            }
            for (subtitle, id) in live_rows.borrow().iter() {
                if let Some(b) = s.blocks.iter().find(|b| b.id == *id) {
                    subtitle.set_label(&live_line(b, now));
                }
            }

            let frozen = s.frozen_until > now;
            let (last_id, last_minutes) = last_start_cache.borrow().clone();
            let next_quick =
                select_quick_start_target(frozen, &active, &idle, last_id.as_deref(), last_minutes);
            if *quick_start_target.borrow() != next_quick {
                if let Some(target) = &next_quick {
                    quick_start_btn.set_label(&target.label);
                    quick_start_btn.set_visible(true);
                } else {
                    let hide_fallbacks: [&gtk::Widget; 4] = [
                        list_widgets.running_list.upcast_ref(),
                        list_widgets.others_list.upcast_ref(),
                        list_widgets.create_btn.upcast_ref(),
                        list_widgets.new_btn.upcast_ref(),
                    ];
                    set_visible_with_fallback(&quick_start_btn, false, &hide_fallbacks);
                }
                *quick_start_target.borrow_mut() = next_quick;
            }

            let today_focus = if !frozen && active.is_empty() {
                ctx.store
                    .stats()
                    .get(&today_key(now))
                    .map(|d| d.focus_seconds)
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            let hero_state = derive_hero_state(
                &s,
                &active,
                now,
                today_focus,
                &mut break_tracker.borrow_mut(),
                &mut counts_cache.borrow_mut(),
            );
            hero_widgets.apply(&ctx, &hero_state);
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    let shell = crate::pages::page_shell(&content, &header);
    let root = adw::NavigationPage::builder()
        .title("Focus")
        .tag("list")
        .child(&shell)
        .build();
    ctx.blocks_nav.add(&root);
    {
        let ctx_pop = Rc::downgrade(ctx);
        let running_weak = running_list_pop.downgrade();
        let others_weak = others_list_pop.downgrade();
        let quick_weak = quick_start_pop.downgrade();
        let create_weak = create_btn_pop.downgrade();
        let new_weak = new_btn_pop.downgrade();
        ctx.blocks_nav.connect_popped(move |nav, _| {
            if nav.visible_page().and_then(|p| p.tag()).as_deref() != Some("list") {
                return;
            }
            let nav_weak = nav.downgrade();
            let (ctx_pop, running_weak, others_weak, quick_weak, create_weak, new_weak) = (
                ctx_pop.clone(),
                running_weak.clone(),
                others_weak.clone(),
                quick_weak.clone(),
                create_weak.clone(),
                new_weak.clone(),
            );
            gtk::glib::idle_add_local_once(move || {
                let (
                    Some(nav),
                    Some(ctx),
                    Some(running_list),
                    Some(others_list),
                    Some(quick_start_btn),
                    Some(create_btn),
                    Some(new_btn),
                ) = (
                    nav_weak.upgrade(),
                    ctx_pop.upgrade(),
                    running_weak.upgrade(),
                    others_weak.upgrade(),
                    quick_weak.upgrade(),
                    create_weak.upgrade(),
                    new_weak.upgrade(),
                )
                else {
                    return;
                };
                if nav.visible_page().and_then(|p| p.tag()).as_deref() != Some("list")
                    || ctx.current_page() != "focus"
                {
                    return;
                }
                let target = ctx.take_editor_return_target();
                let (block_id, row_index, trigger) = target
                    .map(|t| (t.block_id, t.row_index, t.trigger))
                    .unwrap_or((None, 0, None));
                let fallbacks_from_running: [&gtk::Widget; 4] = [
                    others_list.upcast_ref(),
                    quick_start_btn.upcast_ref(),
                    create_btn.upcast_ref(),
                    new_btn.upcast_ref(),
                ];
                let fallbacks_from_others: [&gtk::Widget; 4] = [
                    running_list.upcast_ref(),
                    quick_start_btn.upcast_ref(),
                    create_btn.upcast_ref(),
                    new_btn.upcast_ref(),
                ];
                if let Some(id) = block_id.as_deref() {
                    if listbox_has_key(&running_list, id) {
                        focus_listbox(&running_list, Some(id), row_index, &fallbacks_from_running);
                    } else {
                        focus_listbox(&others_list, Some(id), row_index, &fallbacks_from_others);
                    }
                } else if let Some(trigger) = trigger.and_then(|w| w.upgrade())
                    && trigger.is_visible()
                    && trigger.is_sensitive()
                    && trigger.is_mapped()
                {
                    let _ = trigger.grab_focus();
                } else {
                    focus_listbox(&others_list, None, row_index, &fallbacks_from_others);
                }
            });
        });
    }
    ctx.blocks_nav.clone().upcast()
}

fn listbox_has_key(list: &gtk::ListBox, key: &str) -> bool {
    let mut i = 0;
    while let Some(row) = list.row_at_index(i) {
        if row_key(&row).as_deref() == Some(key) {
            return true;
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests;

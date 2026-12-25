//! "Focus" page: what's running now and a quick way to start something.

mod focus;
mod quick_start;
mod readiness;
mod search;
mod state;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_duration;
use deepwork_core::model::{LockKind, today_key};
use deepwork_core::protocol::{BlockStatus, Status};
use gtk::gio;

use crate::a11y;
use crate::backup;
use crate::block_actions::{BreakAction, StopAction, UnlockActionState, break_action, stop_action};
use crate::dialogs;
use crate::editor;
use crate::prefs;
use crate::queued_sessions::{
    QueuedSessionCancelMode, QueuedSessionsViewState, derive_queued_sessions_state,
};
use crate::starters::StarterSection;
use crate::util::{
    AsyncFocusGuard, WrappingActionRow, badge, decorative_icon, decorative_lock_icon, dot,
    icon_button, icon_button_labeled, idle_block_summary, live_line, pill, rebuild_listbox,
    row_key, set_control_name, set_row_key, set_visible_with_fallback, text_button,
    text_button_labeled, usage_quota_label,
};
use crate::widgets::ring::{COMPACT_MAX_DIAMETER, Ring};
use crate::window::Ctx;

use focus::{ReturnFocusTargets, attach_return_focus_handler};
use quick_start::{QuickStartController, build_start_session_button};
use readiness::SetupReadinessCard;
use search::{SearchController, filter_blocks, should_show_search_empty};
#[cfg(test)]
pub(crate) use state::format_focus_subtitle;
pub(crate) use state::{BreakRingTracker, block_matches_search};
use state::{
    DashboardSig, EnforcingCountsCache, HeroAnnouncement, HeroState, ScheduleControlsState,
    ScheduleMenuAction, derive_hero_state, derive_schedule_controls,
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

pub(crate) fn unlock_accessible_label(state: UnlockActionState, block_name: &str) -> String {
    match state {
        UnlockActionState::CooldownClaim => format!("Confirm unlock for {block_name}"),
        UnlockActionState::CooldownPending => format!("Unlock {block_name} (cooldown pending)"),
        UnlockActionState::Ready => format!("Unlock {block_name}"),
    }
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
        StopAction::Unlock(state @ UnlockActionState::CooldownClaim) => {
            let btn = text_button_labeled(
                "Confirm Unlock",
                &["flat", "error"],
                &unlock_accessible_label(state, &b.config.name),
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
        StopAction::Unlock(state @ UnlockActionState::CooldownPending) => unlock_icon_button(
            "Cooldown pending",
            &unlock_accessible_label(state, &b.config.name),
        ),
        StopAction::Unlock(state @ UnlockActionState::Ready) => {
            unlock_icon_button("Unlock", &unlock_accessible_label(state, &b.config.name))
        }
        StopAction::LockedUntilEnd { .. } => {
            unlock_icon_button("Locked", &format!("{} is locked", b.config.name))
        }
        StopAction::UndoGrace => stop_button("Undo", &format!("Undo {}", b.config.name)),
        StopAction::Stop => stop_button("Stop", &format!("Stop {}", b.config.name)),
    }
}

pub(super) fn build_schedule_menu_button(
    state: &ScheduleControlsState,
    on_action: impl Fn(ScheduleMenuAction) + 'static,
) -> gtk::MenuButton {
    let menu = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();

    let menu_btn = gtk::MenuButton::builder()
        .label(state.button_label)
        .tooltip_text(state.tooltip)
        .valign(gtk::Align::Center)
        .build();
    menu_btn.add_css_class("flat");
    a11y::set_label(&menu_btn, &state.accessible_label);
    set_control_name(&menu_btn, "schedule-menu");

    let on_action = Rc::new(on_action);
    for item in &state.items {
        let action_name = item.action.action_name();
        menu.append(Some(item.label), Some(&format!("schedule.{action_name}")));

        let action = gio::SimpleAction::new(action_name, None);
        let (on_action, kind, btn_weak) = (on_action.clone(), item.action, menu_btn.downgrade());
        action.connect_activate(move |_, _| {
            if let Some(btn) = btn_weak.upgrade() {
                btn.popdown();
                let _ = btn.grab_focus();
            }
            on_action(kind);
        });
        actions.add_action(&action);
    }

    menu_btn.insert_action_group("schedule", Some(&actions));
    menu_btn.set_menu_model(Some(&menu));
    menu_btn
}

fn append_schedule_controls(
    wrap_row: &WrappingActionRow,
    ctx: &Rc<Ctx>,
    b: &BlockStatus,
    now: f64,
) {
    let Some(state) = derive_schedule_controls(b, now) else {
        return;
    };
    if let Some(paused_text) = &state.paused_pill {
        wrap_row.add_action(&pill(paused_text, "break"));
    }
    let (ctx, id) = (ctx.clone(), b.id.clone());
    let menu_btn = build_schedule_menu_button(&state, move |action| {
        let Some(block) = ctx.store.block(&id) else {
            return;
        };
        match action {
            ScheduleMenuAction::SkipNext => dialogs::skip_next_schedule(&ctx, &block),
            ScheduleMenuAction::PauseSchedule | ScheduleMenuAction::ChangePause => {
                dialogs::pause_schedule(&ctx, &block);
            }
            ScheduleMenuAction::ResumeSchedule => dialogs::resume_schedule(&ctx, &block),
        }
    });
    wrap_row.add_action(&menu_btn);
}

const QUEUED_SESSIONS_POPOVER_MAX_HEIGHT: i32 = 260;

pub(super) fn build_queued_sessions_menu_button(
    state: &QueuedSessionsViewState,
    on_cancel: impl Fn(f64, &gtk::MenuButton) + 'static,
) -> gtk::MenuButton {
    let pill_box = gtk::Box::builder()
        .spacing(4)
        .valign(gtk::Align::Center)
        .build();
    pill_box.append(&pill(&state.pill_label, "break"));
    if let Some(ref extra) = state.extra_badge {
        pill_box.append(&pill(extra, "break"));
    }

    let menu_btn = gtk::MenuButton::builder()
        .child(&pill_box)
        .tooltip_text(&state.button_tooltip)
        .valign(gtk::Align::Center)
        .build();
    menu_btn.add_css_class("flat");
    a11y::set_label(&menu_btn, &state.button_accessible_label);
    set_control_name(&menu_btn, "queued-sessions");

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .build();

    let heading = gtk::Label::builder()
        .label(&state.popover_heading)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    content.append(&heading);

    if let Some(explanation) = state.cancel_mode.explanation() {
        let notice = gtk::Label::builder()
            .label(explanation)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(34)
            .css_classes(["caption", "muted-text"])
            .build();
        content.append(&notice);
    }

    let list_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();

    let on_cancel = Rc::new(on_cancel);
    for item in &state.items {
        let row = gtk::Box::builder()
            .spacing(12)
            .valign(gtk::Align::Center)
            .build();

        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(1)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let start_lbl = gtk::Label::builder()
            .label(&item.start_label)
            .xalign(0.0)
            .build();
        let dur_lbl = gtk::Label::builder()
            .label(&item.duration_label)
            .xalign(0.0)
            .css_classes(["caption", "muted-text"])
            .build();
        text.append(&start_lbl);
        text.append(&dur_lbl);
        row.append(&text);

        match &state.cancel_mode {
            QueuedSessionCancelMode::StrictLocked {
                indicator,
                explanation,
            } => {
                let lock_pill = pill(indicator, "locked");
                lock_pill.set_tooltip_text(Some(explanation));
                a11y::set_label(&lock_pill, &item.locked_accessible_label);
                row.append(&lock_pill);
            }
            QueuedSessionCancelMode::Direct | QueuedSessionCancelMode::UnlockRequired { .. } => {
                let cancel_btn =
                    text_button_labeled("Cancel", &["flat"], &item.cancel_accessible_label);
                let (on_cancel, start_ts, btn_weak) =
                    (on_cancel.clone(), item.start_ts, menu_btn.downgrade());
                cancel_btn.connect_clicked(move |_| {
                    if let Some(btn) = btn_weak.upgrade() {
                        btn.popdown();
                        let _ = btn.grab_focus();
                        on_cancel(start_ts, &btn);
                    }
                });
                row.append(&cancel_btn);
            }
        }

        list_box.append(&row);
    }

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(QUEUED_SESSIONS_POPOVER_MAX_HEIGHT)
        .child(&list_box)
        .build();
    content.append(&scroller);

    let popover = gtk::Popover::builder().child(&content).build();
    menu_btn.set_popover(Some(&popover));
    menu_btn
}

fn append_queued_sessions_control(wrap_row: &WrappingActionRow, ctx: &Rc<Ctx>, b: &BlockStatus) {
    let Some(state) = derive_queued_sessions_state(b) else {
        return;
    };
    let (ctx, id) = (ctx.clone(), b.id.clone());
    let menu_btn = build_queued_sessions_menu_button(&state, move |start_ts, trigger| {
        if let Some(block) = ctx.store.block(&id) {
            dialogs::cancel_scheduled_session(&ctx, &block, start_ts, trigger);
        }
    });
    wrap_row.add_action(&menu_btn);
}

fn active_row(
    ctx: &Rc<Ctx>,
    b: &BlockStatus,
    now: f64,
) -> (gtk::ListBoxRow, gtk::Label, BlockStatus) {
    let wrap_row = WrappingActionRow::new(&b.config.name, Some(&live_line(b, now)), true);
    wrap_row.add_prefix(&dot(&b.config.color));

    let (text, class) = badge(b);
    wrap_row.add_action(&pill(text, class));
    append_queued_sessions_control(&wrap_row, ctx, b);
    append_schedule_controls(&wrap_row, ctx, b, now);
    if let Some(btn) = break_action_button(ctx, b, now) {
        wrap_row.add_action(&btn);
    }
    wrap_row.add_action(&add_time_button(ctx, b));
    wrap_row.add_action(&stop_or_unlock_button(ctx, b, now));
    wrap_row.add_action(&decorative_icon("go-next-symbolic"));

    set_row_key(&wrap_row.row, &b.id);
    (wrap_row.row, wrap_row.subtitle, b.clone())
}

fn idle_row(ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) -> gtk::ListBoxRow {
    let mut summary = idle_block_summary(b, now);
    if let Some(quota) = usage_quota_label(b) {
        summary.push_str(&format!(" · {quota}"));
    }
    let wrap_row = WrappingActionRow::new(&b.config.name, Some(&summary), true);
    set_row_key(&wrap_row.row, &b.id);
    wrap_row.add_prefix(&dot(&b.config.color));
    if b.usage_metering {
        let (text, class) = badge(b);
        wrap_row.add_action(&pill(text, class));
    }
    if b.commitment_locked {
        wrap_row.add_action(&pill("Committed", "locked"));
    }
    if b.config.lock != LockKind::None {
        wrap_row.add_action(&decorative_lock_icon(b.config.lock));
    }
    append_queued_sessions_control(&wrap_row, ctx, b);
    append_schedule_controls(&wrap_row, ctx, b, now);
    let start = text_button_labeled("Start", &[], &format!("Start {}", b.config.name));
    set_control_name(&start, "start");
    {
        let (ctx, b) = (ctx.clone(), b.clone());
        start.connect_clicked(move |_| dialogs::start(&ctx, &b, None));
    }
    wrap_row.add_action(&start);
    wrap_row.add_action(&decorative_icon("go-next-symbolic"));
    wrap_row.row
}

struct HeroWidgets {
    hero: gtk::Box,
    title: gtk::Label,
    subtitle: gtk::Label,
    ring: Ring,
}

impl HeroWidgets {
    fn new(ctx: &Rc<Ctx>, create_actions: &adw::WrapBox, quick_start_btn: &gtk::Button) -> Self {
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
        info.append(create_actions);
        info.append(quick_start_btn);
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
        let ring_apply = ring.clone();
        ctx.compact.connect_apply(move |_| {
            ring_apply.set_max_diameter(Some(COMPACT_MAX_DIAMETER));
        });
        let ring_unapply = ring.clone();
        ctx.compact.connect_unapply(move |_| {
            ring_unapply.set_max_diameter(None);
        });

        Self {
            hero,
            title,
            subtitle,
            ring,
        }
    }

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
    search: SearchController,
    start_session_btn: gtk::Button,
    create_actions: adw::WrapBox,
    create_btn: gtk::Button,
    import_btn: gtk::Button,
    new_btn: gtk::Button,
    starters: StarterSection,
    live_rows: RefCell<Vec<(gtk::Label, String)>>,
}

impl ListWidgets {
    fn rebuild_filtered(
        &self,
        ctx: &Rc<Ctx>,
        active: &[&BlockStatus],
        idle: &[&BlockStatus],
        now: f64,
    ) {
        let running_fallbacks: [&gtk::Widget; 4] = [
            self.search.search_entry.upcast_ref(),
            self.others_list.upcast_ref(),
            self.create_btn.upcast_ref(),
            self.new_btn.upcast_ref(),
        ];
        let idle_fallbacks: [&gtk::Widget; 4] = [
            self.search.search_entry.upcast_ref(),
            self.running_list.upcast_ref(),
            self.create_btn.upcast_ref(),
            self.new_btn.upcast_ref(),
        ];
        let empty_fallbacks: [&gtk::Widget; 5] = [
            self.search.search_entry.upcast_ref(),
            self.running_list.upcast_ref(),
            self.others_list.upcast_ref(),
            self.create_btn.upcast_ref(),
            self.new_btn.upcast_ref(),
        ];

        let query = self.search.query();
        let trimmed = query.trim();
        let filtered_active = filter_blocks(active, &query);
        let filtered_idle = filter_blocks(idle, &query);

        let has_blocks = !active.is_empty() || !idle.is_empty();
        let show_empty = should_show_search_empty(
            has_blocks,
            &query,
            filtered_active.len() + filtered_idle.len(),
        );

        let mut live_rows = self.live_rows.borrow_mut();
        live_rows.clear();
        rebuild_listbox(&self.running_list, &running_fallbacks, |list| {
            for b in &filtered_active {
                let (row, subtitle, b) = active_row(ctx, b, now);
                list.append(&row);
                live_rows.push((subtitle, b.id));
            }
            self.running.set_visible(!filtered_active.is_empty());
        });
        drop(live_rows);

        let others_visible = !filtered_idle.is_empty();
        rebuild_listbox(&self.others_list, &idle_fallbacks, |list| {
            for b in &filtered_idle {
                list.append(&idle_row(ctx, b, now));
            }
            self.others_list.set_visible(others_visible);
            if others_visible {
                self.others.set_visible(true);
            }
        });
        if !others_visible {
            set_visible_with_fallback(&self.others, false, &idle_fallbacks);
        }

        self.search
            .sync_empty_state(show_empty, trimmed, &empty_fallbacks);
    }

    fn update_live_subtitles(&self, status: &Status, now: f64) {
        for (subtitle, id) in self.live_rows.borrow().iter() {
            if let Some(b) = status.blocks.iter().find(|b| b.id == *id) {
                subtitle.set_label(&live_line(b, now));
            }
        }
    }

    fn rebuild(
        &self,
        ctx: &Rc<Ctx>,
        status: &Status,
        active: &[&BlockStatus],
        idle: &[&BlockStatus],
        now: f64,
    ) {
        if status.blocks.is_empty() {
            self.create_actions.set_visible(true);
            self.create_btn.set_visible(true);
            self.import_btn.set_visible(true);
            self.starters.sync(true, &ctx.store.capabilities());
        }

        let has_blocks = !status.blocks.is_empty();
        let header_fallbacks: [&gtk::Widget; 4] = [
            self.others_list.upcast_ref(),
            self.running_list.upcast_ref(),
            self.create_btn.upcast_ref(),
            self.new_btn.upcast_ref(),
        ];
        self.search.sync_availability(has_blocks, &header_fallbacks);
        set_visible_with_fallback(&self.start_session_btn, idle.len() >= 2, &header_fallbacks);

        self.rebuild_filtered(ctx, active, idle, now);

        if has_blocks {
            let empty_hide_fallbacks: [&gtk::Widget; 3] = [
                self.running_list.upcast_ref(),
                self.others_list.upcast_ref(),
                self.new_btn.upcast_ref(),
            ];
            set_visible_with_fallback(&self.create_btn, false, &empty_hide_fallbacks);
            set_visible_with_fallback(&self.import_btn, false, &empty_hide_fallbacks);
            set_visible_with_fallback(&self.create_actions, false, &empty_hide_fallbacks);
            set_visible_with_fallback(self.starters.widget(), false, &empty_hide_fallbacks);
            self.starters.sync(false, &ctx.store.capabilities());
        }
    }
}

struct DashboardUpdater {
    ctx: Rc<Ctx>,
    hero: HeroWidgets,
    readiness: SetupReadinessCard,
    lists: Rc<ListWidgets>,
    quick_start: QuickStartController,
    sig: RefCell<DashboardSig>,
    last_start_cache: RefCell<(Option<String>, u32)>,
    counts_cache: RefCell<EnforcingCountsCache>,
    break_tracker: RefCell<BreakRingTracker>,
}

impl DashboardUpdater {
    fn new(
        ctx: Rc<Ctx>,
        hero: HeroWidgets,
        readiness: SetupReadinessCard,
        lists: Rc<ListWidgets>,
        quick_start: QuickStartController,
    ) -> Self {
        Self {
            ctx,
            hero,
            readiness,
            lists,
            quick_start,
            sig: RefCell::new(DashboardSig::default()),
            last_start_cache: RefCell::new(prefs::last_start()),
            counts_cache: RefCell::new(EnforcingCountsCache::default()),
            break_tracker: RefCell::new(BreakRingTracker::default()),
        }
    }

    fn update(&self) {
        let Some(s) = self.ctx.store.status() else {
            return;
        };
        let caps = self.ctx.store.capabilities();
        let now = deepwork_core::now();
        let active: Vec<&BlockStatus> = s.blocks.iter().filter(|b| b.active).collect();
        let idle: Vec<&BlockStatus> = s.blocks.iter().filter(|b| !b.active).collect();

        if self.sig.borrow_mut().changed(&s, now) {
            *self.last_start_cache.borrow_mut() = prefs::last_start();
            self.lists.rebuild(&self.ctx, &s, &active, &idle, now);
        }
        self.readiness.update(&s, &caps);
        self.lists.update_live_subtitles(&s, now);

        let frozen = s.frozen_until > now;
        let (last_id, last_minutes) = self.last_start_cache.borrow().clone();
        let hide_fallbacks: [&gtk::Widget; 4] = [
            self.lists.running_list.upcast_ref(),
            self.lists.others_list.upcast_ref(),
            self.lists.create_btn.upcast_ref(),
            self.lists.new_btn.upcast_ref(),
        ];
        self.quick_start.sync(
            frozen,
            &active,
            &idle,
            last_id.as_deref(),
            last_minutes,
            &hide_fallbacks,
        );

        let today_focus = if !frozen && active.is_empty() {
            self.ctx
                .store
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
            &mut self.break_tracker.borrow_mut(),
            &mut self.counts_cache.borrow_mut(),
        );
        self.hero.apply(&self.ctx, &hero_state);
    }
}

fn build_create_button(ctx: &Rc<Ctx>) -> gtk::Button {
    let create_btn = text_button("Create Your First Block", &["pill", "suggested-action"]);
    if let Some(lbl) = create_btn.child().and_downcast::<gtk::Label>() {
        lbl.set_wrap(true);
        lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        lbl.set_justify(gtk::Justification::Center);
    }
    create_btn.set_halign(gtk::Align::Start);
    let ctx = ctx.clone();
    create_btn.connect_clicked(move |_| editor::open(&ctx, None));
    create_btn
}

fn build_import_button(ctx: &Rc<Ctx>) -> gtk::Button {
    let import_btn = text_button("Import from Cold Turkey, LeechBlock, or backup", &["pill"]);
    if let Some(lbl) = import_btn.child().and_downcast::<gtk::Label>() {
        lbl.set_wrap(true);
        lbl.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        lbl.set_justify(gtk::Justification::Center);
    }
    import_btn.set_halign(gtk::Align::Start);
    let ctx = ctx.clone();
    import_btn.connect_clicked(move |_| backup::import_dialog(&ctx));
    import_btn
}

fn build_empty_actions(create_btn: &gtk::Button, import_btn: &gtk::Button) -> adw::WrapBox {
    let actions = adw::WrapBox::builder()
        .child_spacing(10)
        .line_spacing(8)
        .margin_top(14)
        .build();
    actions.append(create_btn);
    actions.append(import_btn);
    actions
}

fn audio_header_icon(muted: bool, playing: bool) -> &'static str {
    if muted {
        "audio-volume-muted-symbolic"
    } else if playing {
        "audio-volume-high-symbolic"
    } else {
        "audio-volume-low-symbolic"
    }
}

fn audio_header_tooltip(muted: bool, playing: bool, sound: crate::prefs::AmbientSound) -> String {
    if muted {
        "Focus sounds (muted)".to_string()
    } else if playing {
        format!("Focus sounds — playing {}", sound.label())
    } else {
        "Focus sounds".to_string()
    }
}

fn build_audio_header_button(ctx: &Rc<Ctx>) -> gtk::MenuButton {
    let initial = ctx.audio.prefs();
    let initial_playing = ctx.audio.is_ambient_playing();

    let popover_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .width_request(264)
        .build();
    popover_box.add_css_class("audio-popover");

    // Top row: heading + play/pause switch.
    let top_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let heading = gtk::Label::builder()
        .label("Focus sounds")
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["heading"])
        .build();
    let play_switch = gtk::Switch::builder()
        .active(initial_playing)
        .valign(gtk::Align::Center)
        .tooltip_text("Play or pause ambient sound")
        .build();
    a11y::set_label(&play_switch, "Play ambient focus sound");
    top_row.append(&heading);
    top_row.append(&play_switch);
    popover_box.append(&top_row);

    // Soundscape radio choices.
    let sound_label = gtk::Label::builder()
        .label("Soundscape")
        .xalign(0.0)
        .css_classes(["caption", "muted-text"])
        .build();
    popover_box.append(&sound_label);

    let sound_group = a11y::radio_group(6, &sound_label);
    let mut sound_buttons: Vec<(crate::prefs::AmbientSound, gtk::ToggleButton)> = Vec::new();
    let syncing = Rc::new(std::cell::Cell::new(false));
    for sound in crate::prefs::AmbientSound::ALL {
        let lbl = gtk::Label::new(Some(sound.label()));
        let btn = a11y::radio_toggle(&lbl, sound.label());
        btn.add_css_class("audio-sound-choice");
        if let Some((_, first)) = sound_buttons.first() {
            btn.set_group(Some(first));
        }
        btn.set_active(sound == initial.ambient_sound);
        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            btn.connect_toggled(move |b| {
                if !syncing.get() && b.is_active() {
                    audio.set_ambient_sound(sound);
                }
            });
        }
        sound_group.append(&btn);
        sound_buttons.push((sound, btn));
    }
    popover_box.append(&sound_group);

    // Volume slider.
    let vol_header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let vol_title = gtk::Label::builder()
        .label("Volume")
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["caption", "muted-text"])
        .build();
    let initial_pct = format!("{}%", initial.ambient_volume);
    let vol_pct = gtk::Label::builder()
        .label(&initial_pct)
        .xalign(1.0)
        .css_classes(["caption", "numeric", "muted-text"])
        .build();
    a11y::hide_from_screen_reader(&vol_pct);
    vol_header.append(&vol_title);
    vol_header.append(&vol_pct);

    let vol_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
    vol_scale.set_draw_value(false);
    vol_scale.set_hexpand(true);
    vol_scale.set_value(f64::from(initial.ambient_volume));
    a11y::set_label(&vol_scale, "Ambient sound volume");
    a11y::set_progress_range(&vol_scale, 0.0, 100.0);
    a11y::set_value_text(&vol_scale, &initial_pct);

    let vol_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    vol_box.append(&vol_header);
    vol_box.append(&vol_scale);
    popover_box.append(&vol_box);

    // Mute all audio row.
    let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    popover_box.append(&sep);

    let mute_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let mute_label = gtk::Label::builder()
        .label("Mute all audio")
        .xalign(0.0)
        .hexpand(true)
        .build();
    let mute_switch = gtk::Switch::builder()
        .active(initial.muted)
        .valign(gtk::Align::Center)
        .tooltip_text("Mute chimes and ambient sounds")
        .build();
    a11y::set_label(&mute_switch, "Mute all audio");
    mute_row.append(&mute_label);
    mute_row.append(&mute_switch);
    popover_box.append(&mute_row);

    let popover = gtk::Popover::builder().child(&popover_box).build();

    let initial_tip = audio_header_tooltip(initial.muted, initial_playing, initial.ambient_sound);
    let menu_btn = gtk::MenuButton::builder()
        .icon_name(audio_header_icon(initial.muted, initial_playing))
        .tooltip_text(&initial_tip)
        .valign(gtk::Align::Center)
        .popover(&popover)
        .build();
    menu_btn.add_css_class("flat");
    if initial_playing && !initial.muted {
        menu_btn.add_css_class("accent");
    }
    a11y::set_label(&menu_btn, &initial_tip);
    set_control_name(&menu_btn, "ambient-sound-toggle");

    {
        let audio = ctx.audio.clone();
        let syncing = syncing.clone();
        play_switch.connect_active_notify(move |s| {
            if !syncing.get() {
                audio.set_ambient_playing(s.is_active());
            }
        });
    }
    {
        let audio = ctx.audio.clone();
        let syncing = syncing.clone();
        let vol_pct = vol_pct.clone();
        vol_scale.connect_value_changed(move |scale| {
            let vol = scale.value().round() as u8;
            let text = format!("{vol}%");
            vol_pct.set_label(&text);
            a11y::set_value_text(scale, &text);
            if !syncing.get() {
                audio.set_ambient_volume(vol);
            }
        });
    }
    {
        let audio = ctx.audio.clone();
        let syncing = syncing.clone();
        mute_switch.connect_active_notify(move |s| {
            if !syncing.get() {
                audio.set_muted(s.is_active());
            }
        });
    }
    {
        let audio = ctx.audio.clone();
        let syncing = syncing.clone();
        let menu_btn = menu_btn.clone();
        let play_switch = play_switch.clone();
        let vol_scale = vol_scale.clone();
        let vol_pct = vol_pct.clone();
        let mute_switch = mute_switch.clone();
        ctx.audio.subscribe(move || {
            let p = audio.prefs();
            let playing = audio.is_ambient_playing();
            syncing.set(true);
            menu_btn.set_icon_name(audio_header_icon(p.muted, playing));
            let tip = audio_header_tooltip(p.muted, playing, p.ambient_sound);
            menu_btn.set_tooltip_text(Some(&tip));
            a11y::set_label(&menu_btn, &tip);
            if playing && !p.muted {
                menu_btn.add_css_class("accent");
            } else {
                menu_btn.remove_css_class("accent");
            }
            if play_switch.is_active() != playing {
                play_switch.set_active(playing);
            }
            for (sound, btn) in &sound_buttons {
                let want = *sound == p.ambient_sound;
                if btn.is_active() != want {
                    btn.set_active(want);
                }
            }
            if vol_scale.value().round() as u8 != p.ambient_volume {
                vol_scale.set_value(f64::from(p.ambient_volume));
                let text = format!("{}%", p.ambient_volume);
                vol_pct.set_label(&text);
                a11y::set_value_text(&vol_scale, &text);
            }
            if mute_switch.is_active() != p.muted {
                mute_switch.set_active(p.muted);
            }
            syncing.set(false);
        });
    }

    menu_btn
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let new_btn = icon_button("list-add-symbolic", "New block");
    {
        let ctx = ctx.clone();
        new_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }
    header.pack_start(&new_btn);

    let search = SearchController::new();
    let mini_timer_btn = gtk::ToggleButton::builder()
        .icon_name("dw-clock-symbolic")
        .tooltip_text("Floating mini-timer")
        .valign(gtk::Align::Center)
        .active(ctx.store.mini_timer_visible())
        .build();
    mini_timer_btn.add_css_class("flat");
    a11y::set_label(&mini_timer_btn, "Toggle floating mini-timer");
    set_control_name(&mini_timer_btn, "mini-timer-toggle");
    let syncing_mini_timer = Rc::new(std::cell::Cell::new(false));
    {
        let ctx = ctx.clone();
        let syncing = syncing_mini_timer.clone();
        mini_timer_btn.connect_toggled(move |_| {
            if !syncing.get() {
                ctx.toggle_mini_timer();
            }
        });
    }
    {
        let btn = mini_timer_btn.clone();
        let store = ctx.store.clone();
        let syncing = syncing_mini_timer.clone();
        ctx.store.subscribe_ui(move || {
            let visible = store.mini_timer_visible();
            if btn.is_active() != visible {
                syncing.set(true);
                btn.set_active(visible);
                syncing.set(false);
            }
        });
    }
    let audio_btn = build_audio_header_button(ctx);
    header.pack_end(&mini_timer_btn);
    header.pack_end(&audio_btn);
    header.pack_end(&search.search_btn);
    // On a phone-sized window, the buttons alone fill the bar.
    ctx.compact
        .add_setter(&header, "show-title", Some(&false.to_value()));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 28);

    // ---------------------------------------------------------------- hero
    let create_btn = build_create_button(ctx);
    let import_btn = build_import_button(ctx);
    let create_actions = build_empty_actions(&create_btn, &import_btn);
    let quick_start = QuickStartController::new();
    let hero_widgets = HeroWidgets::new(ctx, &create_actions, &quick_start.button);
    content.append(&hero_widgets.hero);

    let readiness = SetupReadinessCard::new(ctx);
    content.append(readiness.widget());

    let starters = StarterSection::new(ctx);
    content.append(starters.widget());

    // ---------------------------------------------------------------- lists
    content.append(&search.search_bar);

    let running = adw::PreferencesGroup::builder()
        .title("Running now")
        .build();
    let running_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    running_list.add_css_class("boxed-list");
    a11y::set_label(&running_list, "Running now");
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
    let start_session_btn = build_start_session_button(ctx);
    others.set_header_suffix(Some(&start_session_btn));

    let others_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    others_list.add_css_class("boxed-list");
    a11y::set_label(&others_list, "Your blocks");
    {
        let ctx = ctx.clone();
        others_list.connect_row_activated(move |_, row| {
            if let Some(id) = row_key(row)
                && let Some(b) = ctx.store.block(&id)
            {
                editor::open(&ctx, Some(&b));
            }
        });
    }

    others.add(&others_list);
    content.append(&others);
    content.append(&search.search_empty);

    readiness.set_focus_fallbacks(vec![
        create_btn.clone().upcast(),
        running_list.clone().upcast(),
        others_list.clone().upcast(),
        new_btn.clone().upcast(),
    ]);

    starters.set_focus_fallbacks(vec![
        running_list.clone().upcast(),
        others_list.clone().upcast(),
        create_btn.clone().upcast(),
        new_btn.clone().upcast(),
    ]);

    // ---------------------------------------------------------------- updates
    quick_start.connect_clicked(ctx, &running_list, &others_list, &create_btn, &new_btn);

    let return_targets = ReturnFocusTargets {
        running_list: running_list.clone(),
        others_list: others_list.clone(),
        quick_start_btn: quick_start.button.clone(),
        create_btn: create_btn.clone(),
        new_btn: new_btn.clone(),
    };
    let list_widgets = Rc::new(ListWidgets {
        running,
        running_list,
        others,
        others_list,
        search: search.clone(),
        start_session_btn,
        create_actions,
        create_btn,
        import_btn,
        new_btn,
        starters,
        live_rows: RefCell::default(),
    });

    {
        let lw_search = list_widgets.clone();
        search.connect_signals(
            ctx,
            &list_widgets.others_list,
            &list_widgets.running_list,
            &list_widgets.create_btn,
            &list_widgets.new_btn,
            move |ctx, active, idle, now| lw_search.rebuild_filtered(ctx, active, idle, now),
        );
    }

    let updater = DashboardUpdater::new(
        ctx.clone(),
        hero_widgets,
        readiness,
        list_widgets,
        quick_start,
    );
    updater.update();
    ctx.store.subscribe_ui(move || updater.update());

    let shell = crate::pages::page_shell(&content, &header);
    let root = adw::NavigationPage::builder()
        .title("Focus")
        .tag("list")
        .child(&shell)
        .build();
    ctx.blocks_nav.add(&root);
    attach_return_focus_handler(ctx, return_targets);
    ctx.blocks_nav.clone().upcast()
}

#[cfg(test)]
mod tests;

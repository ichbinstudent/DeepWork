//! "Focus" page: what's running now and a quick way to start something.

mod focus;
mod quick_start;
mod readiness;
mod search;
mod state;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{LockKind, today_key};
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::{format_duration, format_time};

use crate::a11y;
use crate::backup;
use crate::block_actions::{BreakAction, StopAction, UnlockActionState, break_action, stop_action};
use crate::dialogs;
use crate::editor;
use crate::prefs;
use crate::starters::StarterSection;
use crate::util::{
    AsyncFocusGuard, badge, decorative_icon, decorative_lock_icon, dot, glib_escape, icon_button,
    icon_button_labeled, idle_block_summary, live_line, pill, rebuild_listbox, row_key,
    schedule_paused_pill_text, set_control_name, set_row_key, set_visible_with_fallback,
    text_button, text_button_labeled, usage_quota_label,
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
use state::{DashboardSig, EnforcingCountsCache, HeroAnnouncement, HeroState, derive_hero_state};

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

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let new_btn = icon_button("list-add-symbolic", "New block");
    {
        let ctx = ctx.clone();
        new_btn.connect_clicked(move |_| editor::open(&ctx, None));
    }
    header.pack_start(&new_btn);

    let search = SearchController::new();
    header.pack_end(&search.search_btn);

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

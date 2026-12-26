//! "Focus" page: what's running now and a quick way to start something.

mod audio;
mod focus;
mod quick_start;
mod readiness;
mod search;
mod state;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{LockKind, today_key};
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::sync::combine_day;
use deepwork_core::{format_duration, format_time};
use gtk::AccessibleAnnouncementPriority::Medium;
use gtk::pango::WrapMode;
use gtk::{Align, Orientation, gio};

use crate::block_actions::{BreakAction, StopAction, UnlockActionState, break_action, stop_action};
use crate::queued_sessions::Cancelling;
use crate::starters::StarterSection;
use crate::util::{
    AsyncFocusGuard, Margins, WrappingActionRow, badge, boxed_list, decorative_icon,
    decorative_lock_icon, dot, hbox, icon_button, icon_button_labeled, idle_block_summary,
    live_line, on_click, pill, plural, rebuild_listbox, row_key, set_control_name, set_row_key,
    set_visible_with_fallback, short_duration, spawn, start_label, text_button_labeled,
    usage_quota_label, vbox, wrap_label, wrapping_button,
};
use crate::widgets::ring::{COMPACT_MAX_DIAMETER, Ring, RingMode};
use crate::window::Ctx;
use crate::{a11y, backup, coach, dialogs, editor, prefs};

use focus::Landmarks;
use quick_start::{QuickStart, build_start_session_button};
use readiness::ReadinessCard;
use search::{SearchController, filter_blocks};
pub(crate) use state::block_matches_search;
use state::{
    DashboardSig, HeroMemory, HeroState, ScheduleControls, ScheduleMenuAction,
    derive_schedule_controls,
};

/// `button` under a name to find it by after its row is rebuilt, with an action
/// for the block.
fn block_button(
    ctx: &Rc<Ctx>,
    b: &BlockStatus,
    button: gtk::Button,
    name: &str,
    action: impl Fn(&Rc<Ctx>, &BlockStatus) + 'static,
) -> gtk::Button {
    set_control_name(&button, name);
    button.connect_clicked(ctx.on_block(&b.id, action));
    button
}

fn break_button(ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) -> Option<gtk::Button> {
    let name = &b.config.name;
    let take = |tooltip: String, label: String| {
        let button = icon_button_labeled("dw-coffee-symbolic", &tooltip, &label);
        Some(block_button(ctx, b, button, "break", dialogs::take_break))
    };
    match break_action(b, now) {
        BreakAction::EndBreak => {
            let label = format!("End break for {name}");
            let button = text_button_labeled("End Break", &["flat"], &label);
            set_control_name(&button, "break");
            button.connect_clicked(with!([ctx, id = b.id], move |button| {
                let focus = AsyncFocusGuard::capture(button);
                button.set_sensitive(false);
                spawn(with!([ctx, id, button], async move {
                    ctx.act(move |c| c.end_break(&id)).await;
                    button.set_sensitive(true);
                    focus.restore();
                }));
            }));
            Some(button)
        }
        BreakAction::Cooldown { remaining_secs } => {
            let left = format_duration(remaining_secs);
            take(
                format!("Break cooldown ({left} left)"),
                format!("Break cooldown for {name}"),
            )
        }
        BreakAction::Available {
            allowance_left_secs,
        } => {
            let left = format_duration(allowance_left_secs);
            take(
                format!("Take a break ({left} left today)"),
                format!("Take a break from {name}"),
            )
        }
        BreakAction::None => None,
    }
}

fn unlock_accessible_label(state: UnlockActionState, block_name: &str) -> String {
    match state {
        UnlockActionState::CooldownClaim => format!("Confirm unlock for {block_name}"),
        UnlockActionState::CooldownPending => format!("Unlock {block_name} (cooldown pending)"),
        UnlockActionState::Ready => format!("Unlock {block_name}"),
    }
}

fn stop_or_unlock_button(ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) -> gtk::Button {
    let name = &b.config.name;
    let red = |text: &str, label: &str| text_button_labeled(text, &["flat", "error"], label);
    let stop = |text: &str| {
        let button = red(text, &format!("{text} {name}"));
        block_button(ctx, b, button, "stop", dialogs::confirm_stop)
    };
    let lock = |tooltip: &str, label: &str| {
        icon_button_labeled("changes-prevent-symbolic", tooltip, label)
    };
    let button = match stop_action(b, now) {
        StopAction::Unlock(state) => {
            let label = unlock_accessible_label(state, name);
            match state {
                UnlockActionState::CooldownClaim => red("Confirm Unlock", &label),
                UnlockActionState::CooldownPending => lock("Cooldown pending", &label),
                UnlockActionState::Ready => lock("Unlock", &label),
            }
        }
        StopAction::LockedUntilEnd { .. } => lock("Locked", &format!("{name} is locked")),
        StopAction::UndoGrace => return stop("Undo"),
        StopAction::Stop => return stop("Stop"),
    };
    block_button(ctx, b, button, "unlock", dialogs::unlock)
}

/// Close the menu of `button`, whose keyboard focus goes back to the button.
fn close_menu(button: &gtk::MenuButton) {
    button.popdown();
    button.grab_focus();
}

fn build_schedule_menu_button(
    state: &ScheduleControls,
    on_action: impl Fn(ScheduleMenuAction) + 'static,
) -> gtk::MenuButton {
    let menu = gio::Menu::new();
    let actions = gio::SimpleActionGroup::new();
    let button = gtk::MenuButton::builder()
        .label("Schedule")
        .tooltip_text(state.tooltip);
    let button = button.valign(Align::Center).build();
    button.add_css_class("flat");
    a11y::set_label(&button, &state.label);
    set_control_name(&button, "schedule-menu");
    let on_action = Rc::new(on_action);
    for (item, name) in state.items.into_iter().zip(["first", "second"]) {
        menu.append(Some(item.label()), Some(&format!("schedule.{name}")));
        let action = gio::SimpleAction::new(name, None);
        let button = button.downgrade();
        action.connect_activate(with!([on_action], move |_, _| {
            if let Some(button) = button.upgrade() {
                close_menu(&button);
            }
            on_action(item);
        }));
        actions.add_action(&action);
    }
    button.insert_action_group("schedule", Some(&actions));
    button.set_menu_model(Some(&menu));
    button
}

fn append_schedule_controls(row: &WrappingActionRow, ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) {
    let Some(state) = derive_schedule_controls(b, now) else {
        return;
    };
    if let Some(paused) = &state.paused_pill {
        row.add_action(&pill(paused, "break"));
    }
    let run = with!([ctx, id = b.id], move |action| {
        let Some(block) = ctx.store.block(&id) else {
            return;
        };
        match action {
            ScheduleMenuAction::SkipNext => dialogs::skip_next_schedule(&ctx, &block),
            ScheduleMenuAction::ResumeSchedule => dialogs::resume_schedule(&ctx, &block),
            _ => dialogs::pause_schedule(&ctx, &block),
        }
    });
    row.add_action(&build_schedule_menu_button(&state, run));
}

const QUEUED_SESSIONS_POPOVER_MAX_HEIGHT: i32 = 260;

/// A button for the planned sessions, if there are any. It calls `cancel` with
/// itself and the start of one.
fn queued_sessions_button(
    b: &BlockStatus,
    cancel: impl Fn(f64, &gtk::MenuButton) + 'static,
) -> Option<gtk::MenuButton> {
    let (count, name) = (b.upcoming_sessions.len(), &b.config.name);
    let start = format_time(b.upcoming_sessions.first()?[0]);
    let cancelling = Cancelling::of(b);
    let sessions = plural(count, "scheduled session", "scheduled sessions");
    let then = match cancelling {
        Cancelling::Free => "click to view or cancel",
        Cancelling::Unlock(_) => "unlock required to cancel",
        Cancelling::Locked(_, why) => why,
    };
    let (next, heading) = match count {
        1 => ("", "Scheduled session".to_string()),
        _ => ("next ", format!("Scheduled sessions ({count})")),
    };
    let pills = hbox(4).valign(Align::Center).build();
    pills.append(&pill(&format!("Starts {start}"), "break"));
    if count > 1 {
        pills.append(&pill(&format!("+{}", count - 1), "break"));
    }
    let button = gtk::MenuButton::builder()
        .child(&pills)
        .tooltip_text(format!("{sessions} — {then}"))
        .valign(Align::Center)
        .build();
    button.add_css_class("flat");
    a11y::set_label(
        &button,
        &format!("{sessions} for {name}, {next}starting at {start}"),
    );
    set_control_name(&button, "queued-sessions");

    let content = vbox(8).margins(10, 12).build();
    content.append(&start_label(heading).css_classes(["heading"]).build());
    let muted = ["caption", "muted-text"];
    if let Some(explanation) = cancelling.explanation() {
        let notice = wrap_label(explanation)
            .max_width_chars(34)
            .css_classes(muted);
        content.append(&notice.build());
    }
    let list = vbox(6).build();
    let cancel = Rc::new(cancel);
    for &[start, end] in &b.upcoming_sessions {
        let text = vbox(1).hexpand(true).valign(Align::Center).build();
        let duration = short_duration((end - start).max(0.0));
        text.append(&start_label(format_time(start)).build());
        text.append(&start_label(duration).css_classes(muted).build());
        let menu = button.downgrade();
        let cancel = with!([cancel], move |_: &_| if let Some(menu) = menu.upgrade() {
            close_menu(&menu);
            cancel(start, &menu);
        });
        let row = hbox(12).valign(Align::Center).build();
        append!(row; text, cancelling.control(name, start, cancel));
        list.append(&row);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(QUEUED_SESSIONS_POPOVER_MAX_HEIGHT)
        .child(&list)
        .build();
    content.append(&scroller);
    button.set_popover(Some(&gtk::Popover::builder().child(&content).build()));
    Some(button)
}

fn append_queued_sessions_control(row: &WrappingActionRow, ctx: &Rc<Ctx>, b: &BlockStatus) {
    let cancel = with!([ctx, id = b.id], move |start, menu: &gtk::MenuButton| {
        if let Some(block) = ctx.store.block(&id) {
            dialogs::cancel_scheduled_session(&ctx, &block, start, menu);
        }
    });
    if let Some(button) = queued_sessions_button(b, cancel) {
        row.add_action(&button);
    }
}

fn active_row(ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) -> WrappingActionRow {
    let row = WrappingActionRow::new(&b.config.name, Some(&live_line(b, now)), true);
    set_row_key(&row.row, &b.id);
    row.add_prefix(&dot(&b.config.color));
    let (text, class) = badge(b);
    row.add_action(&pill(text, class));
    append_queued_sessions_control(&row, ctx, b);
    append_schedule_controls(&row, ctx, b, now);
    if let Some(button) = break_button(ctx, b, now) {
        row.add_action(&button);
    }
    let label = format!("Add time to {}", b.config.name);
    let more = icon_button_labeled("list-add-symbolic", "Add time", &label);
    let start = |ctx: &_, b: &_| dialogs::start(ctx, b, None);
    row.add_action(&block_button(ctx, b, more, "add-time", start));
    row.add_action(&stop_or_unlock_button(ctx, b, now));
    row.add_action(&decorative_icon("go-next-symbolic"));
    row
}

fn idle_row(ctx: &Rc<Ctx>, b: &BlockStatus, now: f64) -> gtk::ListBoxRow {
    let mut summary = idle_block_summary(b, now);
    if let Some(quota) = usage_quota_label(b) {
        summary += &format!(" · {quota}");
    }
    let row = WrappingActionRow::new(&b.config.name, Some(&summary), true);
    set_row_key(&row.row, &b.id);
    row.add_prefix(&dot(&b.config.color));
    if b.usage_metering {
        let (text, class) = badge(b);
        row.add_action(&pill(text, class));
    }
    if b.commitment_locked {
        row.add_action(&pill("Committed", "locked"));
    }
    if b.config.lock != LockKind::None {
        row.add_action(&decorative_lock_icon(b.config.lock));
    }
    append_queued_sessions_control(&row, ctx, b);
    append_schedule_controls(&row, ctx, b, now);
    let start = text_button_labeled("Start", &[], &format!("Start {}", b.config.name));
    set_control_name(&start, "start");
    start.connect_clicked(with!([ctx, b], move |_| dialogs::start(&ctx, &b, None)));
    row.add_action(&start);
    row.add_action(&decorative_icon("go-next-symbolic"));
    row.row
}

struct Hero {
    root: gtk::Box,
    title: gtk::Label,
    subtitle: gtk::Label,
    ring: Rc<Ring>,
}

impl Hero {
    fn new(ctx: &Rc<Ctx>, create_actions: &adw::WrapBox, page: &Landmarks) -> Self {
        let root = hbox(32).build();
        root.add_css_class("hero");
        let ring = Ring::new(176);
        let title = a11y::heading_label("", 1, "hero-title");
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(WrapMode::WordChar);
        let subtitle = wrap_label("").css_classes(["hero-subtitle"]).build();
        let info = vbox(6).valign(Align::Center).hexpand(true).build();
        append!(info; title, subtitle, create_actions, page.quick_start);
        append!(root; ring.widget, info);
        ctx.when_narrow(&root, "orientation", Orientation::Vertical);
        ctx.compact.connect_apply(with!([ring], move |_| {
            ring.set_max_diameter(Some(COMPACT_MAX_DIAMETER));
        }));
        ctx.compact
            .connect_unapply(with!([ring], move |_| ring.set_max_diameter(None)));
        Self {
            root,
            title,
            subtitle,
            ring,
        }
    }

    fn apply(&self, ctx: &Ctx, state: &HeroState) {
        // Only touch the classes when they change: every change restyles
        // the whole hero.
        let active = matches!(state.mode, RingMode::Focus | RingMode::Break);
        for (class, on) in [
            ("frozen", state.mode == RingMode::Frozen),
            ("active", active),
        ] {
            match self.root.has_css_class(class) {
                false if on => self.root.add_css_class(class),
                true if !on => self.root.remove_css_class(class),
                _ => {}
            }
        }
        self.title.set_label(state.title);
        self.subtitle.set_label(&state.subtitle);
        let HeroState {
            fraction,
            value,
            caption,
            mode,
            ..
        } = state;
        self.ring
            .set(*fraction, state.color.clone(), value, caption, *mode);

        let announce =
            |key, now: &str, message: &str| ctx.announce_change(key, now, Some(message), Medium);
        match mode {
            RingMode::Frozen => {
                announce("freeze_state", &state.state, &state.message);
                ctx.record_announcement_state("hero_state", "frozen");
            }
            RingMode::Idle if announce("freeze_state", "not_frozen", "Freeze ended.") => {
                ctx.record_announcement_state("hero_state", "idle");
            }
            _ => {
                ctx.record_announcement_state("freeze_state", "not_frozen");
                announce("hero_state", &state.state, &state.message);
            }
        }
    }
}

struct Dashboard {
    ctx: Rc<Ctx>,
    page: Landmarks,
    hero: Hero,
    coach_row: coach::CoachRow,
    readiness: ReadinessCard,
    running_group: adw::PreferencesGroup,
    others_group: adw::PreferencesGroup,
    search: SearchController,
    quick_start: QuickStart,
    start_session: gtk::Button,
    create_actions: adw::WrapBox,
    starters: StarterSection,
    /// The subtitles in the running blocks' rows, with the blocks' ids.
    live_rows: RefCell<Vec<(gtk::Label, String)>>,
    sig: RefCell<DashboardSig>,
    last_start: RefCell<(Option<String>, u32)>,
    memory: RefCell<HeroMemory>,
}

impl Dashboard {
    fn rebuild_lists(&self, status: &Status, now: f64) {
        let page = &self.page;
        let fallbacks = widgets![
            self.search.entry,
            page.running,
            page.others,
            page.create,
            page.new
        ];
        let query = self.search.entry.text();
        let (active, idle): (Vec<_>, Vec<_>) = status.blocks.iter().partition(|b| b.active);
        let (active, idle) = (filter_blocks(&active, &query), filter_blocks(&idle, &query));

        rebuild_listbox(&page.running, &fallbacks, |list| {
            let rows = active.iter().map(|b| {
                let row = active_row(&self.ctx, b, now);
                list.append(&row.row);
                (row.subtitle, b.id.clone())
            });
            *self.live_rows.borrow_mut() = rows.collect();
            self.running_group.set_visible(!active.is_empty());
        });
        rebuild_listbox(&page.others, &fallbacks, |list| {
            for b in &idle {
                list.append(&idle_row(&self.ctx, b, now));
            }
            list.set_visible(!idle.is_empty());
            if !idle.is_empty() {
                self.others_group.set_visible(true);
            }
        });
        set_visible_with_fallback(&self.others_group, !idle.is_empty(), &fallbacks);
        let matches = active.len() + idle.len();
        self.search
            .sync_empty_state(!status.blocks.is_empty(), matches, &fallbacks);
    }

    fn rebuild(&self, status: &Status, now: f64) {
        let page = &self.page;
        let has_blocks = !status.blocks.is_empty();
        let show_first_steps = |shown| {
            for widget in widgets![page.create, self.create_actions] {
                set_visible_with_fallback(widget, shown, &page.all());
            }
            self.starters.sync(shown, &self.ctx.store.capabilities());
        };
        // Always show before hiding, so that keyboard focus has somewhere to go.
        if !has_blocks {
            show_first_steps(true);
        }
        let fallbacks = widgets![page.others, page.running, page.create, page.new];
        self.search.sync_availability(has_blocks, &fallbacks);
        let idle = status.blocks.iter().filter(|b| !b.active).count();
        set_visible_with_fallback(&self.start_session, idle >= 2, &fallbacks);
        self.rebuild_lists(status, now);
        if has_blocks {
            show_first_steps(false);
        }
    }

    fn update(&self) {
        let Some(status) = self.ctx.store.status() else {
            return;
        };
        let now = deepwork_core::now();
        if self.sig.borrow_mut().changed(&status, now) {
            *self.last_start.borrow_mut() = prefs::last_start();
            self.rebuild(&status, now);
        }
        self.readiness
            .update(&status, &self.ctx.store.capabilities());
        self.coach_row.update(status.coach.as_ref(), now);
        for (subtitle, id) in self.live_rows.borrow().iter() {
            if let Some(b) = status.blocks.iter().find(|b| b.id == *id) {
                subtitle.set_label(&live_line(b, now));
            }
        }
        self.quick_start
            .sync(&self.page, &status, now, &self.last_start.borrow());
        let active: Vec<_> = status.blocks.iter().filter(|b| b.active).collect();
        let stats = self.ctx.store.stats();
        let others = self.ctx.sync.everyone().others;
        let others = others.iter().map(|other| &other.history.days);
        let today = today_key(now);
        let today = [&*stats]
            .into_iter()
            .chain(others)
            .filter_map(|days| days.get(&today));
        let today = combine_day(&today.collect::<Vec<_>>()).focus_seconds;
        let hero = self.memory.borrow_mut().hero(&status, &active, now, today);
        self.hero.apply(&self.ctx, &hero);
    }
}

fn build_mini_timer_button(ctx: &Rc<Ctx>) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder()
        .icon_name("dw-clock-symbolic")
        .tooltip_text("Floating mini-timer")
        .valign(Align::Center)
        .active(ctx.store.mini_timer_visible())
        .build();
    button.add_css_class("flat");
    a11y::set_label(&button, "Toggle floating mini-timer");
    set_control_name(&button, "mini-timer-toggle");
    let syncing = Rc::new(Cell::new(false));
    button.connect_toggled(with!([ctx, syncing], move |_| {
        if !syncing.get() {
            let _ = WidgetExt::activate_action(&ctx.window, "app.toggle-mini-timer", None);
        }
    }));
    ctx.store
        .subscribe_ui(with!([button, store = ctx.store], move || {
            syncing.set(true);
            button.set_active(store.mini_timer_visible());
            syncing.set(false);
        }));
    button
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let new = icon_button("list-add-symbolic", "New block");
    new.connect_clicked(with!([ctx], move |_| editor::open(&ctx, None)));
    header.pack_start(&new);
    let search = SearchController::new();
    header.pack_end(&build_mini_timer_button(ctx));
    header.pack_end(&audio::build_audio_header_button(ctx));
    header.pack_end(&search.button);
    // On a phone-sized window, the buttons alone fill the bar.
    ctx.compact
        .add_setter(&header, "show-title", Some(&false.to_value()));

    let create = wrapping_button("Create Your First Block", &["pill", "suggested-action"]);
    create.connect_clicked(with!([ctx], move |_| editor::open(&ctx, None)));
    let import = wrapping_button("Import from Cold Turkey, LeechBlock, or backup", &["pill"]);
    on_click(&import, with!([ctx], move || backup::import(ctx.clone())));
    let create_actions = crate::util::wrap_box(10, 8);
    let create_actions = create_actions.margin_top(14).build();
    append!(create_actions; create, import);

    let quick_start = wrapping_button("", &["pill", "suggested-action"]);
    quick_start.set_margin_top(14);
    quick_start.set_visible(false);
    set_control_name(&quick_start, "quick-start");

    let group = |title: &str| {
        let list = boxed_list(title);
        list.connect_row_activated(with!([ctx], move |_, row| {
            if let Some(b) = row_key(row).and_then(|id| ctx.store.block(&id)) {
                editor::open(&ctx, Some(&b));
            }
        }));
        let group = adw::PreferencesGroup::builder().title(title).build();
        group.add(&list);
        (group, list)
    };
    let (running_group, running) = group("Running now");
    let (others_group, others) = group("Your blocks");
    let start_session = build_start_session_button(ctx);
    others_group.set_header_suffix(Some(&start_session));

    let page = Landmarks {
        running,
        others,
        quick_start,
        create,
        new,
    };
    let hero = Hero::new(ctx, &create_actions, &page);
    let coach_row = coach::CoachRow::new(ctx);
    let readiness = ReadinessCard::new(ctx, &page);
    let starters = StarterSection::new(ctx, &page.all());
    let content = vbox(28).build();
    append!(
        content; hero.root, coach_row.root, readiness.root, starters.widget(), search.bar,
        running_group, others_group, search.empty
    );
    let quick_start = QuickStart::default();
    quick_start.connect(ctx, &page);

    let dashboard = Rc::new(Dashboard {
        ctx: ctx.clone(),
        page: page.clone(),
        hero,
        coach_row,
        readiness,
        running_group,
        others_group,
        search: search.clone(),
        quick_start,
        start_session,
        create_actions,
        starters,
        live_rows: RefCell::default(),
        sig: RefCell::default(),
        last_start: RefCell::new(prefs::last_start()),
        memory: RefCell::default(),
    });
    let on_search = with!([dashboard], move || {
        if let Some(status) = dashboard.ctx.store.status() {
            dashboard.rebuild_lists(&status, deepwork_core::now());
        }
    });
    search.connect(ctx, &page, on_search);
    dashboard.update();
    ctx.store.subscribe_ui(move || dashboard.update());

    let shell = crate::pages::page_shell(&content, &header);
    let root = adw::NavigationPage::builder()
        .title("Focus")
        .tag("list")
        .child(&shell)
        .build();
    ctx.blocks_nav.add(&root);
    page.restore_after_editor(ctx);
    ctx.blocks_nav.clone().upcast()
}

#[cfg(test)]
mod tests;

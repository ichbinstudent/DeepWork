//! The weekly schedule for freezing the computer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client;
use deepwork_core::model::{
    EXIT_COOLDOWN_SECONDS, Settings, freeze_restore_window, normalize_schedule,
    validate_freeze_schedule,
};
use deepwork_core::protocol::{ErrorCode, Status};
use deepwork_core::{describe_schedule, format_time, now};
use gtk::{AccessibleAnnouncementPriority as Priority, Align};

use super::state::{
    describe_cooldown, guard_notice, next_freeze, schedule_presets, skip_blocked, weaken_blocked,
    weakening_question,
};
use crate::announce::announce_widget;
use crate::util::{
    AsyncFocusGuard, FormError, Notice, ask, log_and_format_client_error,
    set_sensitive_with_fallback, set_visible_with_fallback, spawn, text_button, vbox, wrap_box,
};
use crate::widgets::schedule::ScheduleGrid;
use crate::window::Ctx;

/// When to freeze, and whether to do so.
#[derive(Default, Clone, PartialEq)]
struct Plan {
    ranges: Vec<[u32; 2]>,
    enabled: bool,
}

impl Plan {
    fn of(settings: &Settings) -> Self {
        let ranges = normalize_schedule(&settings.freeze_schedule);
        Self {
            ranges,
            enabled: settings.freeze_schedule_enabled,
        }
    }
}

pub(super) struct ScheduleSection {
    pub(super) root: adw::PreferencesGroup,
    pub(super) switch: adw::SwitchRow,
    pub(super) guard: Notice,
    pub(super) cooldown: Notice,
    ctx: Rc<Ctx>,
    next: adw::ActionRow,
    pub(super) skip: gtk::Button,
    pub(super) restore: gtk::Button,
    grid: Rc<ScheduleGrid>,
    grid_card: gtk::Box,
    pub(super) error: FormError,
    save: gtk::Button,
    reset: gtk::Button,
    actions: adw::WrapBox,
    /// What the page shows, and what the service has.
    draft: RefCell<Plan>,
    saved: RefCell<Plan>,
    saving: Cell<bool>,
    /// The next freeze is being skipped or restored.
    skipping: Cell<bool>,
    cooldown_until: Cell<f64>,
    counts_down: Cell<bool>,
}

/// Whether confirming a change will only start a cooldown.
fn cooldown_comes_first(status: &Status) -> bool {
    status.freeze_guard.imminent_cooldown_required
        && describe_cooldown(status.freeze_exit_cooldown_until, now()).is_none()
}

impl ScheduleSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Rc<Self> {
        let root = adw::PreferencesGroup::builder()
            .title("Recurring freeze schedule")
            .description(
                "Lock your computer automatically every week with advance warnings before each \
                 window starts. Each continuous window can be at most 12 hours and must leave at \
                 least a 30-minute unlocked gap.",
            )
            .build();
        let switch = adw::SwitchRow::builder()
            .title("Freeze on a schedule")
            .build();
        let next = adw::ActionRow::builder().visible(false).build();
        let skip = text_button("Skip next freeze", &[]);
        let restore = text_button("Restore scheduled freeze", &[]);
        for button in [&skip, &restore] {
            button.set_valign(Align::Center);
            next.add_suffix(button);
        }
        let guard = Notice::status("dialog-warning-symbolic");
        let cooldown = Notice::status("alarm-symbolic");
        let grid = ScheduleGrid::new();
        let presets = wrap_box(6, 6).align(0.5).build();
        let grid_card = vbox(12)
            .margin_top(12)
            .css_classes(["schedule-card"])
            .build();
        append!(grid_card; grid.widget, presets);
        let error = FormError::unbound();
        let save = text_button("Save schedule", &["suggested-action"]);
        let reset = text_button("Reset", &["flat"]);
        let actions = wrap_box(8, 8).align(1.0).build();
        append!(actions; reset, save);
        for widget in widgets![guard.widget, cooldown.widget, actions] {
            widget.set_margin_top(8);
        }
        let (error_box, ctx) = (error.widget().clone(), ctx.clone());
        let parts = widgets![
            switch,
            next,
            guard.widget,
            grid_card,
            cooldown.widget,
            error_box,
            actions
        ];
        for part in parts {
            root.add(part);
        }
        let section = Rc::new(Self {
            root,
            switch,
            guard,
            cooldown,
            ctx,
            next,
            skip,
            restore,
            grid,
            grid_card,
            error,
            save,
            reset,
            actions,
            draft: RefCell::default(),
            saved: RefCell::default(),
            saving: Cell::default(),
            skipping: Cell::default(),
            cooldown_until: Cell::default(),
            counts_down: Cell::default(),
        });
        for (label, ranges) in schedule_presets() {
            let preset = text_button(label, &["flat"]);
            presets.append(&preset);
            preset.connect_clicked(weak!([section], |_| section.apply_preset(label, &ranges)));
        }
        section.connect();
        section.refresh();
        section
    }

    fn connect(self: &Rc<Self>) {
        self.grid
            .connect_changed(weak!([this = self], |ranges| this.edit(|p| p.ranges = ranges)));
        self.grid.offer_undo(
            &self.ctx,
            weak!([this = self], |ranges| this.edit(|p| p.ranges = ranges)),
        );
        self.switch
            .connect_active_notify(weak!([this = self], |switch| {
                let enabled = switch.is_active();
                if this.draft.borrow().enabled != enabled {
                    this.edit(|p| p.enabled = enabled);
                }
            }));
        self.reset.connect_clicked(weak!([this = self], |_| {
            let saved = this.saved.borrow().clone();
            this.edit(|p| *p = saved);
            this.ctx
                .announce("Freeze schedule changes reset.", Priority::Medium);
        }));
        self.save
            .connect_clicked(weak!([this = self], |_| spawn(this.save())));
        self.skip
            .connect_clicked(weak!([this = self], |_| spawn(this.skip_next())));
        self.restore
            .connect_clicked(weak!([this = self], |_| spawn(this.restore())));
    }

    fn edit(&self, change: impl FnOnce(&mut Plan)) {
        self.error.clear();
        let mut plan = self.draft.borrow().clone();
        change(&mut plan);
        self.show(plan);
    }

    fn show(&self, mut plan: Plan) {
        plan.ranges = normalize_schedule(&plan.ranges);
        if self.grid.ranges() != plan.ranges {
            self.grid.set_ranges(&plan.ranges);
        }
        let enabled = plan.enabled;
        self.draft.replace(plan);
        self.switch.set_active(enabled);
        self.refresh();
    }

    fn apply_preset(&self, label: &str, ranges: &[[u32; 2]]) {
        self.edit(|p| p.ranges = ranges.to_vec());
        let message = if ranges.is_empty() {
            "Cleared freeze schedule. Save to apply.".to_string()
        } else {
            format!("Applied {label} preset. {}", describe_schedule(ranges))
        };
        self.ctx.announce(&message, Priority::Medium);
    }

    fn refresh(&self) {
        let (draft, saving) = (self.draft.borrow().clone(), self.saving.get());
        let is_dirty = draft != *self.saved.borrow();
        self.switch.set_subtitle(&describe_schedule(&draft.ranges));
        let switch = widgets![self.switch];
        set_visible_with_fallback(&self.grid_card, draft.enabled, &switch);
        // While the schedule is off, there is only something to save after a change.
        set_visible_with_fallback(&self.actions, draft.enabled || is_dirty || saving, &switch);
        for button in [&self.save, &self.reset] {
            if saving {
                button.set_sensitive(false);
            } else {
                set_sensitive_with_fallback(button, is_dirty, &switch);
            }
        }
    }

    pub(super) fn update(self: &Rc<Self>, status: &Status, is_usable: bool, now: f64) {
        self.root.set_sensitive(is_usable);
        let saved = Plan::of(&status.settings);
        let before = self.saved.replace(saved.clone());
        if before != saved {
            let was_dirty = *self.draft.borrow() != before;
            self.show(if was_dirty {
                self.draft.borrow().clone()
            } else {
                saved
            });
        }

        let switch = widgets![self.switch];
        let next = next_freeze(&status.settings, status.freeze_skip_until, now);
        let next = next.filter(|_| is_usable);
        if let Some(next) = &next {
            self.next.set_title(next.title);
            self.next.set_subtitle(&next.subtitle);
            set_visible_with_fallback(&self.skip, !next.is_skipped, &switch);
            set_visible_with_fallback(&self.restore, next.is_skipped, &switch);
            let (guard, is_idle) = (&status.freeze_guard.skip_blocked_by, !self.skipping.get());
            set_sensitive_with_fallback(&self.skip, is_idle && guard.is_none(), &switch);
            set_sensitive_with_fallback(&self.restore, is_idle, &switch);
            self.skip
                .set_tooltip_text(guard.as_ref().map(skip_blocked).as_deref());
            if next.is_soon && guard.is_none() {
                self.skip.add_css_class("suggested-action");
            } else {
                self.skip.remove_css_class("suggested-action");
            }
        }
        set_visible_with_fallback(&self.next, next.is_some(), &switch);

        self.set_cooldown(status.freeze_exit_cooldown_until, now);
        let is_cooling_down = self.cooldown.widget.get_visible();
        let notice = guard_notice(&status.freeze_guard, is_cooling_down).filter(|_| is_usable);
        self.guard.widget.set_visible(notice.is_some());
        if let Some((icon, message)) = notice {
            self.guard.icon.set_icon_name(Some(icon));
            self.guard.show(&message);
        }
    }

    pub(super) fn set_cooldown(self: &Rc<Self>, until: f64, now: f64) {
        self.cooldown_until.set(until);
        let widget = &self.cooldown.widget;
        let was_shown = widget.get_visible();
        let Some((message, _)) = describe_cooldown(until, now) else {
            if was_shown {
                let message =
                    "Freeze schedule cooldown ended. You can now change or skip the schedule.";
                announce_widget(widget, message, Priority::Medium);
                widget.set_visible(false);
            }
            return;
        };
        self.cooldown.show(&message);
        if !was_shown {
            announce_widget(widget, &message, Priority::Medium);
        }
        if !self.counts_down.replace(true) {
            let this = Rc::downgrade(self);
            spawn(async move {
                loop {
                    gtk::glib::timeout_future_seconds(1).await;
                    let Some(this) = this.upgrade() else { break };
                    this.set_cooldown(this.cooldown_until.get(), deepwork_core::now());
                    if !this.cooldown.widget.get_visible() {
                        this.counts_down.set(false);
                        break;
                    }
                }
            });
        }
    }

    /// The seconds of a cooldown have to pass first.
    fn is_cooling_down(self: &Rc<Self>, until: f64) -> bool {
        let now = now();
        let waits = describe_cooldown(until, now).is_some_and(|(_, is_over)| !is_over);
        if waits {
            self.set_cooldown(until, now);
        }
        waits
    }

    /// Says that it worked, or what has to be done first, or what's wrong.
    pub(super) fn finish(self: &Rc<Self>, result: client::Result<()>, done: &str) {
        let Err(error) = result else {
            return self.ctx.announce(done, Priority::Medium);
        };
        let until = self
            .ctx
            .store
            .status()
            .map_or(0.0, |s| s.freeze_exit_cooldown_until);
        if error.code() == Some(ErrorCode::Cooldown) && until > 0.0 {
            self.error.clear();
            self.set_cooldown(until, now());
        } else {
            self.error.set(&log_and_format_client_error(&error));
        }
    }

    async fn save(self: Rc<Self>) {
        if self.saving.get() {
            return;
        }
        let Plan { ranges, enabled } = self.draft.borrow().clone();
        let freeze_schedule = match validate_freeze_schedule(&ranges) {
            Ok(ranges) => ranges,
            Err(why) => return self.error.set(&why.0),
        };
        self.error.clear();
        let status = self.ctx.store.status().unwrap_or_default();
        let old = status.settings.clone();
        let settings = Settings {
            freeze_schedule,
            freeze_schedule_enabled: enabled,
            ..old
        };
        let focus = AsyncFocusGuard::capture(&self.save);
        let fallback = widgets![self.switch];
        if let Some([heading, text, yes]) = weakening_question(&status.settings, &settings) {
            if let Some(guard) = &status.freeze_guard.weaken_blocked_by {
                return self.error.set(&weaken_blocked(guard));
            }
            if self.is_cooling_down(status.freeze_exit_cooldown_until) {
                return;
            }
            let mut text = text.to_string();
            if cooldown_comes_first(&status) {
                text += &format!(
                    " Because a scheduled freeze starts soon, confirming starts a {EXIT_COOLDOWN_SECONDS}-second cooldown before the change can take effect."
                );
            }
            let answers = ["Keep Schedule", yes];
            if !ask(&self.ctx.window, heading, &text, answers, &fallback).await {
                focus.restore_or_fallback(&fallback);
                return;
            }
        }
        self.saving.set(true);
        self.refresh();
        let result = self.ctx.store.run(move |c| c.set_settings(settings)).await;
        self.saving.set(false);
        if result.is_ok()
            && let Some(status) = self.ctx.store.status()
        {
            let plan = Plan::of(&status.settings);
            self.saved.replace(plan.clone());
            self.show(plan);
        }
        self.finish(result, "Freeze schedule saved.");
        self.refresh();
        focus.restore_or_fallback(&fallback);
    }

    pub(super) async fn skip_next(self: Rc<Self>) {
        if self.skipping.get() {
            return;
        }
        let status = self.ctx.store.status().unwrap_or_default();
        if let Some(guard) = &status.freeze_guard.skip_blocked_by {
            return self.error.set(&skip_blocked(guard));
        }
        self.error.clear();
        if self.is_cooling_down(status.freeze_exit_cooldown_until) || !self.skip.is_sensitive() {
            return;
        }
        let focus = AsyncFocusGuard::capture(&self.skip);
        let mut text = "Your computer won't lock during the next scheduled freeze window. Later windows will still run.".to_string();
        if cooldown_comes_first(&status) {
            text += &format!(
                " Because a scheduled freeze starts soon, confirming starts a {EXIT_COOLDOWN_SECONDS}-second cooldown before the skip can take effect."
            );
        }
        let heading = "Skip the next scheduled freeze?";
        let answers = ["Keep Schedule", "Skip Next Freeze"];
        let fallback = widgets![self.switch];
        if ask(&self.ctx.window, heading, &text, answers, &fallback).await {
            self.skipping.set(true);
            self.skip.set_sensitive(false);
            let result = self.ctx.store.run(|c| c.skip_next_freeze().map(drop)).await;
            self.skipping.set(false);
            let status = self.ctx.store.status();
            let blocked = status.is_some_and(|s| s.freeze_guard.skip_blocked_by.is_some());
            self.skip.set_sensitive(!blocked);
            self.finish(result, "Next scheduled freeze skipped.");
        }
        focus.restore_or_fallback(&fallback);
    }

    pub(super) async fn restore(self: Rc<Self>) {
        let (status, now) = (self.ctx.store.status().unwrap_or_default(), now());
        if self.skipping.get() || status.freeze_skip_until <= now {
            return;
        }
        let focus = AsyncFocusGuard::capture(&self.restore);
        self.error.clear();
        let fallback = widgets![self.switch];
        let window = freeze_restore_window(&status.settings, status.freeze_skip_until, now);
        if let Some((_, end)) = window {
            let text = format!(
                "A scheduled freeze window is active right now. Restoring it will lock your computer immediately until {}.",
                format_time(end)
            );
            let heading = "Restore active freeze window?";
            let answers = ["Cancel", "Restore & Lock Now"];
            if !ask(&self.ctx.window, heading, &text, answers, &fallback).await {
                focus.restore_or_fallback(&fallback);
                return;
            }
        }
        self.skipping.set(true);
        self.restore.set_sensitive(false);
        let result = self.ctx.store.run(|c| c.resume_freeze_schedule()).await;
        self.skipping.set(false);
        self.restore.set_sensitive(true);
        self.finish(result, "Scheduled freeze restored.");
        focus.restore_or_fallback(&fallback);
    }
}

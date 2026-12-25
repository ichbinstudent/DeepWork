//! Recurring weekly freeze schedule UI, draft sync, and save/skip handlers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::model::{
    EXIT_COOLDOWN_SECONDS, Settings, current_zone, freeze_restore_window_at,
};
use deepwork_core::protocol::{ErrorCode, Status};

use crate::announce::{Announcer, announce_widget};
use crate::util::{
    AsyncFocusGuard, FormError, log_and_format_client_error, present_alert_dialog_with_focus,
    set_sensitive_with_fallback, set_visible_with_fallback,
};
use crate::widgets::schedule::ScheduleGrid;
use crate::window::Ctx;

use super::state::{
    RemoteSync, SaveStart, ScheduleDraftState, WeakeningPromptCopy, freeze_cooldown_display,
    freeze_guard_notice, next_freeze_display, restore_confirmation_copy, schedule_presets,
    skip_blocked_message, weaken_blocked_message, weakening_confirmation_copy,
};

const COOLDOWN_ANNOUNCE_KEY: &str = "freeze_schedule_cooldown";
const COOLDOWN_ENDED_ANNOUNCEMENT: &str =
    "Freeze schedule cooldown ended. You can now change or skip the schedule.";

#[derive(Clone)]
pub(super) struct ScheduleSection {
    pub(super) root: adw::PreferencesGroup,
    state: Rc<RefCell<ScheduleDraftState>>,
    sched_switch: adw::SwitchRow,
    next_row: adw::ActionRow,
    pub(super) skip_btn: gtk::Button,
    pub(super) restore_btn: gtk::Button,
    skip_in_flight: Rc<Cell<bool>>,
    restore_in_flight: Rc<Cell<bool>>,
    pub(super) guard_box: gtk::Box,
    guard_icon: gtk::Image,
    pub(super) guard_label: gtk::Label,
    grid: ScheduleGrid,
    grid_card: gtk::Box,
    pub(super) cooldown_box: gtk::Box,
    cooldown_label: gtk::Label,
    cooldown_until: Rc<Cell<f64>>,
    cooldown_timer: Rc<RefCell<Option<gtk::glib::SourceId>>>,
    cooldown_announcer: Rc<RefCell<Announcer>>,
    sched_error: FormError,
    save_btn: gtk::Button,
    reset_btn: gtk::Button,
    action_bar: adw::WrapBox,
    undo_toast: Rc<RefCell<Option<gtk::glib::WeakRef<adw::Toast>>>>,
}

impl ScheduleSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let root = adw::PreferencesGroup::builder()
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
        root.add(&sched_switch);

        let next_row = adw::ActionRow::builder()
            .title("Next scheduled freeze")
            .visible(false)
            .build();
        let skip_btn = gtk::Button::builder()
            .label("Skip next freeze")
            .valign(gtk::Align::Center)
            .build();
        let restore_btn = gtk::Button::builder()
            .label("Restore scheduled freeze")
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        next_row.add_suffix(&skip_btn);
        next_row.add_suffix(&restore_btn);
        root.add(&next_row);

        let guard_icon = gtk::Image::builder()
            .icon_name("dialog-warning-symbolic")
            .valign(gtk::Align::Start)
            .margin_top(2)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let guard_label = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .hexpand(true)
            .max_width_chars(48)
            .css_classes(["caption"])
            .build();
        let guard_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .margin_top(8)
            .visible(false)
            .accessible_role(gtk::AccessibleRole::Status)
            .css_classes(["form-status"])
            .build();
        guard_box.append(&guard_icon);
        guard_box.append(&guard_label);
        root.add(&guard_box);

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

        let cooldown_icon = gtk::Image::builder()
            .icon_name("alarm-symbolic")
            .valign(gtk::Align::Start)
            .margin_top(2)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let cooldown_label = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .hexpand(true)
            .max_width_chars(48)
            .css_classes(["caption"])
            .build();
        let cooldown_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .margin_top(8)
            .visible(false)
            .accessible_role(gtk::AccessibleRole::Status)
            .css_classes(["form-status"])
            .build();
        cooldown_box.append(&cooldown_icon);
        cooldown_box.append(&cooldown_label);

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
        let action_bar = adw::WrapBox::builder()
            .child_spacing(8)
            .line_spacing(8)
            .align(1.0)
            .margin_top(8)
            .build();
        action_bar.append(&reset_btn);
        action_bar.append(&save_btn);

        let section = Self {
            root: root.clone(),
            state: Rc::new(RefCell::new(ScheduleDraftState::new())),
            sched_switch,
            next_row,
            skip_btn,
            restore_btn,
            skip_in_flight: Rc::new(Cell::new(false)),
            restore_in_flight: Rc::new(Cell::new(false)),
            guard_box,
            guard_icon,
            guard_label,
            grid,
            grid_card: grid_card.clone(),
            cooldown_box: cooldown_box.clone(),
            cooldown_label,
            cooldown_until: Rc::new(Cell::new(0.0)),
            cooldown_timer: Rc::new(RefCell::new(None)),
            cooldown_announcer: Rc::new(RefCell::new(Announcer::new())),
            sched_error: sched_error.clone(),
            save_btn,
            reset_btn,
            action_bar: action_bar.clone(),
            undo_toast: Rc::default(),
        };

        for (label, ranges) in schedule_presets() {
            let btn = gtk::Button::builder().label(label).build();
            btn.add_css_class("flat");
            let (s, ctx) = (section.clone(), ctx.clone());
            btn.connect_clicked(move |_| {
                s.apply_preset(&ctx, label, &ranges);
            });
            preset_row.append(&btn);
        }
        grid_card.append(&preset_row);
        root.add(&grid_card);
        root.add(&cooldown_box);
        root.add(sched_error.widget());
        root.add(&action_bar);

        section.connect_signals(ctx);
        section.refresh_draft_ui();
        section
    }

    pub(super) fn focus_fallback(&self) -> gtk::Widget {
        self.sched_switch.clone().upcast()
    }

    pub(super) fn update(&self, status: &Status, freeze_supported: bool, frozen: bool, now: f64) {
        self.root.set_sensitive(freeze_supported && !frozen);

        let sync = self.state.borrow_mut().reconcile_remote(
            &status.settings.freeze_schedule,
            status.settings.freeze_schedule_enabled,
        );
        match sync {
            RemoteSync::Unchanged => {}
            RemoteSync::UpdatedClean => {
                self.sync_widgets(
                    &status.settings.freeze_schedule,
                    status.settings.freeze_schedule_enabled,
                );
                self.refresh_draft_ui();
            }
            RemoteSync::UpdatedWhileDirty => {
                self.refresh_draft_ui();
            }
        }

        if let Some(display) = next_freeze_display(
            &status.settings,
            status.freeze_skip_until,
            now,
            frozen,
            freeze_supported,
        ) {
            self.next_row.set_visible(true);
            self.next_row.set_title(&display.title);
            self.next_row.set_subtitle(&display.subtitle);
            set_visible_with_fallback(
                &self.skip_btn,
                display.can_skip,
                &[self.sched_switch.upcast_ref()],
            );
            set_visible_with_fallback(
                &self.restore_btn,
                display.can_restore,
                &[self.sched_switch.upcast_ref()],
            );
            if let Some(guard) = status.freeze_guard.skip_blocked_by.as_ref() {
                set_sensitive_with_fallback(
                    &self.skip_btn,
                    false,
                    &[self.sched_switch.upcast_ref()],
                );
                self.skip_btn
                    .set_tooltip_text(Some(&skip_blocked_message(guard)));
                self.skip_btn.remove_css_class("suggested-action");
            } else {
                set_sensitive_with_fallback(
                    &self.skip_btn,
                    !self.skip_in_flight.get(),
                    &[self.sched_switch.upcast_ref()],
                );
                self.skip_btn.set_tooltip_text(None);
                if display.imminent {
                    self.skip_btn.add_css_class("suggested-action");
                } else {
                    self.skip_btn.remove_css_class("suggested-action");
                }
            }
            set_sensitive_with_fallback(
                &self.restore_btn,
                !self.restore_in_flight.get(),
                &[self.sched_switch.upcast_ref()],
            );
        } else {
            set_visible_with_fallback(&self.next_row, false, &[self.sched_switch.upcast_ref()]);
        }

        self.set_cooldown_until(status.freeze_exit_cooldown_until, now);
        let cooldown_active = freeze_cooldown_display(self.cooldown_until.get(), now).is_some();
        if let Some(notice) = freeze_guard_notice(
            &status.freeze_guard,
            cooldown_active,
            freeze_supported,
            frozen,
        ) {
            self.guard_icon.set_icon_name(Some(notice.icon_name));
            self.guard_label.set_label(&notice.message);
            self.guard_box.set_visible(true);
        } else {
            self.guard_box.set_visible(false);
        }
    }

    pub(super) fn set_cooldown_until(&self, until: f64, now: f64) {
        self.cooldown_until.set(until);
        self.refresh_cooldown_ui(now);
    }

    fn refresh_cooldown_ui(&self, now: f64) {
        let until = self.cooldown_until.get();
        if let Some(display) = freeze_cooldown_display(until, now) {
            self.cooldown_label.set_label(&display.message);
            self.cooldown_box.set_visible(true);
            if self.cooldown_announcer.borrow_mut().check_change(
                COOLDOWN_ANNOUNCE_KEY,
                "active",
                true,
            ) {
                announce_widget(
                    &self.cooldown_box,
                    &display.message,
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            self.ensure_cooldown_timer();
        } else {
            self.cooldown_until.set(0.0);
            if self.cooldown_announcer.borrow_mut().check_change(
                COOLDOWN_ANNOUNCE_KEY,
                "inactive",
                false,
            ) {
                announce_widget(
                    &self.cooldown_box,
                    COOLDOWN_ENDED_ANNOUNCEMENT,
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            self.cooldown_box.set_visible(false);
            if let Some(id) = self.cooldown_timer.borrow_mut().take() {
                id.remove();
            }
        }
    }

    fn ensure_cooldown_timer(&self) {
        if self.cooldown_timer.borrow().is_some() {
            return;
        }
        let weak_box = self.cooldown_box.downgrade();
        let weak_label = self.cooldown_label.downgrade();
        let id = gtk::glib::timeout_add_local(
            Duration::from_secs(1),
            with!(
                [
                    cooldown_until = self.cooldown_until,
                    cooldown_timer = self.cooldown_timer,
                    cooldown_announcer = self.cooldown_announcer
                ],
                move || {
                    let (Some(cbox), Some(label)) = (weak_box.upgrade(), weak_label.upgrade())
                    else {
                        cooldown_timer.borrow_mut().take();
                        return gtk::glib::ControlFlow::Break;
                    };
                    let until = cooldown_until.get();
                    if let Some(display) = freeze_cooldown_display(until, deepwork_core::now()) {
                        label.set_label(&display.message);
                        cbox.set_visible(true);
                        gtk::glib::ControlFlow::Continue
                    } else {
                        cooldown_until.set(0.0);
                        if cooldown_announcer.borrow_mut().check_change(
                            COOLDOWN_ANNOUNCE_KEY,
                            "inactive",
                            false,
                        ) {
                            announce_widget(
                                &cbox,
                                COOLDOWN_ENDED_ANNOUNCEMENT,
                                gtk::AccessibleAnnouncementPriority::Medium,
                            );
                        }
                        cbox.set_visible(false);
                        cooldown_timer.borrow_mut().take();
                        gtk::glib::ControlFlow::Break
                    }
                }
            ),
        );
        *self.cooldown_timer.borrow_mut() = Some(id);
    }

    pub(super) fn show_cooldown_or_error(&self, ctx: &Rc<Ctx>, err: &ClientError) {
        if matches!(
            err,
            ClientError::Refused {
                code: Some(ErrorCode::Cooldown),
                ..
            }
        ) {
            let until = ctx
                .store
                .status()
                .map_or(0.0, |s| s.freeze_exit_cooldown_until);
            let now = deepwork_core::now();
            if until > 0.0 {
                self.sched_error.clear();
                self.set_cooldown_until(until, now);
                return;
            }
            if let ClientError::Refused { message, .. } = err {
                self.sched_error.clear();
                self.cooldown_label.set_label(message);
                self.cooldown_box.set_visible(true);
                if self.cooldown_announcer.borrow_mut().check_change(
                    COOLDOWN_ANNOUNCE_KEY,
                    "active",
                    true,
                ) {
                    announce_widget(
                        &self.cooldown_box,
                        message,
                        gtk::AccessibleAnnouncementPriority::Medium,
                    );
                }
                return;
            }
        }
        self.sched_error.set(&log_and_format_client_error(err));
    }

    fn refresh_draft_ui(&self) {
        let (subtitle, can_act, saving, enabled) = {
            let st = self.state.borrow();
            (
                st.subtitle(),
                st.can_save_or_reset(),
                st.is_saving(),
                st.draft_enabled(),
            )
        };
        self.sched_switch.set_subtitle(&subtitle);
        let switch: [&gtk::Widget; 1] = [self.sched_switch.upcast_ref()];
        set_visible_with_fallback(&self.grid_card, enabled, &switch);
        // While the schedule is off, there is only something to save after a change.
        set_visible_with_fallback(&self.action_bar, enabled || can_act || saving, &switch);
        if saving {
            self.save_btn.set_sensitive(false);
            self.reset_btn.set_sensitive(false);
        } else {
            let fallbacks: [&gtk::Widget; 1] = [self.sched_switch.upcast_ref()];
            set_sensitive_with_fallback(&self.save_btn, can_act, &fallbacks);
            set_sensitive_with_fallback(&self.reset_btn, can_act, &fallbacks);
        }
    }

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

    fn sync_widgets(&self, ranges: &[[u32; 2]], enabled: bool) {
        self.dismiss_undo_toast();
        self.state.borrow_mut().set_syncing(true);
        self.sched_switch.set_active(enabled);
        self.grid.set_ranges(ranges);
        self.state.borrow_mut().set_syncing(false);
    }

    fn apply_preset(&self, ctx: &Ctx, label: &str, ranges: &[[u32; 2]]) {
        self.dismiss_undo_toast();
        self.sched_error.clear();
        let next = self.state.borrow_mut().apply_preset(ranges);
        self.grid.set_ranges(&next);
        self.refresh_draft_ui();
        let msg = if ranges.is_empty() {
            "Cleared freeze schedule. Save to apply.".to_string()
        } else {
            let subtitle = self.state.borrow().subtitle();
            format!("Applied {label} preset. {subtitle}")
        };
        ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
    }

    fn on_grid_changed(&self, ranges: &[[u32; 2]]) {
        self.dismiss_undo_toast();
        self.sched_error.clear();
        if let Some(normalized) = self.state.borrow_mut().apply_grid_change(ranges) {
            self.grid.set_ranges(&normalized);
        }
        self.refresh_draft_ui();
    }

    fn restore_grid_ranges(&self, ctx: &Ctx, previous: &[[u32; 2]]) {
        self.dismiss_undo_toast();
        self.sched_error.clear();
        let normalized = self
            .state
            .borrow_mut()
            .apply_grid_change(previous)
            .unwrap_or_else(|| previous.to_vec());
        self.grid.set_ranges(&normalized);
        self.refresh_draft_ui();
        ctx.announce(
            "Restored previous schedule",
            gtk::AccessibleAnnouncementPriority::Medium,
        );
    }

    fn on_switch_toggled(&self, active: bool) {
        if !self.state.borrow_mut().set_draft_enabled(active) {
            return;
        }
        self.sched_error.clear();
        self.refresh_draft_ui();
    }

    fn on_reset_clicked(&self, ctx: &Ctx) {
        self.sched_error.clear();
        let (saved_ranges, saved_enabled) = self.state.borrow_mut().reset();
        self.sync_widgets(&saved_ranges, saved_enabled);
        self.refresh_draft_ui();
        ctx.announce(
            "Freeze schedule changes reset.",
            gtk::AccessibleAnnouncementPriority::Medium,
        );
    }

    fn on_save_clicked(&self, ctx: &Rc<Ctx>, btn: &gtk::Button) {
        let (validated, enabled) = match self.state.borrow().validate_draft() {
            SaveStart::AlreadySaving => return,
            SaveStart::Invalid(msg) => {
                self.sched_error.set(&msg);
                return;
            }
            SaveStart::Started { ranges, enabled } => (ranges, enabled),
        };
        self.sched_error.clear();

        let status = ctx.store.status();
        let current = status
            .as_ref()
            .map(|s| s.settings.clone())
            .unwrap_or_default();
        let settings = Settings {
            freeze_schedule: validated,
            freeze_schedule_enabled: enabled,
            ..current.clone()
        };
        let focus_guard = AsyncFocusGuard::capture(btn);

        if let Some(prompt) = weakening_confirmation_copy(&current, &settings) {
            if let Some(guard) = status
                .as_ref()
                .and_then(|s| s.freeze_guard.weaken_blocked_by.as_ref())
            {
                self.sched_error.set(&weaken_blocked_message(guard));
                return;
            }
            let now = deepwork_core::now();
            let cd_until = status
                .as_ref()
                .map_or(0.0, |s| s.freeze_exit_cooldown_until);
            let cd = freeze_cooldown_display(cd_until, now);
            if cd.as_ref().is_some_and(|d| !d.ready) {
                self.set_cooldown_until(cd_until, now);
                return;
            }
            let imminent_note = status
                .as_ref()
                .is_some_and(|s| s.freeze_guard.imminent_cooldown_required)
                && cd.is_none();
            self.present_weakening_confirm_dialog(
                ctx,
                settings,
                prompt,
                imminent_note,
                focus_guard,
            );
        } else {
            self.commit_save(ctx, settings, focus_guard);
        }
    }

    fn present_weakening_confirm_dialog(
        &self,
        ctx: &Rc<Ctx>,
        settings: Settings,
        prompt: WeakeningPromptCopy,
        imminent_cooldown_note: bool,
        focus_guard: AsyncFocusGuard,
    ) {
        let body = if imminent_cooldown_note {
            format!(
                "{} Because a scheduled freeze starts soon, confirming starts a {}-second \
                 cooldown before the change can take effect.",
                prompt.body, EXIT_COOLDOWN_SECONDS as u64
            )
        } else {
            prompt.body.to_string()
        };
        let d = adw::AlertDialog::new(Some(prompt.heading), Some(&body));
        d.add_response("cancel", "Keep Schedule");
        d.add_response("confirm", prompt.confirm_label);
        d.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");

        let (ctx2, section) = (ctx.clone(), self.clone());
        present_alert_dialog_with_focus(
            &d,
            &ctx.window,
            &[self.sched_switch.upcast_ref()],
            move |resp| {
                if resp == "confirm" {
                    section.commit_save(&ctx2, settings.clone(), focus_guard.clone());
                } else {
                    focus_guard.restore_or_fallback(&[section.sched_switch.upcast_ref()]);
                }
            },
        );
    }

    fn commit_save(&self, ctx: &Rc<Ctx>, settings: Settings, focus_guard: AsyncFocusGuard) {
        match self.state.borrow_mut().begin_save() {
            SaveStart::Started { .. } => {}
            SaveStart::AlreadySaving => return,
            SaveStart::Invalid(msg) => {
                self.sched_error.set(&msg);
                focus_guard.restore();
                return;
            }
        }
        self.refresh_draft_ui();

        let (ctx2, section) = (ctx.clone(), self.clone());
        ctx.store.run_and_refresh(
            move |c| c.set_settings(settings),
            move |res| {
                section.finish_save(&ctx2, res, focus_guard);
            },
        );
    }

    fn finish_save(
        &self,
        ctx: &Rc<Ctx>,
        res: Result<(), ClientError>,
        focus_guard: AsyncFocusGuard,
    ) {
        match res {
            Ok(()) => {
                let synced = ctx.store.status().map(|s| {
                    (
                        s.settings.freeze_schedule.clone(),
                        s.settings.freeze_schedule_enabled,
                    )
                });
                let synced_ref = synced
                    .as_ref()
                    .map(|(ranges, enabled)| (ranges.as_slice(), *enabled));
                self.state.borrow_mut().finish_save(synced_ref);
                ctx.announce(
                    "Freeze schedule saved.",
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            Err(e) => {
                self.state.borrow_mut().finish_save(None);
                self.show_cooldown_or_error(ctx, &e);
            }
        }
        self.refresh_draft_ui();
        focus_guard.restore_or_fallback(&[self.sched_switch.upcast_ref()]);
    }

    pub(super) fn prompt_skip_next_freeze(&self, ctx: &Rc<Ctx>) {
        self.on_skip_clicked(ctx, &self.skip_btn);
    }

    pub(super) fn prompt_resume_freeze_schedule(&self, ctx: &Rc<Ctx>) {
        self.on_restore_clicked(ctx, &self.restore_btn);
    }

    fn on_skip_clicked(&self, ctx: &Rc<Ctx>, btn: &gtk::Button) {
        if self.skip_in_flight.get() {
            return;
        }
        let status = ctx.store.status();
        if let Some(guard) = status
            .as_ref()
            .and_then(|s| s.freeze_guard.skip_blocked_by.as_ref())
        {
            self.sched_error.set(&skip_blocked_message(guard));
            return;
        }
        let now = deepwork_core::now();
        let cd_until = status
            .as_ref()
            .map_or(0.0, |s| s.freeze_exit_cooldown_until);
        let cd = freeze_cooldown_display(cd_until, now);
        if cd.as_ref().is_some_and(|d| !d.ready) {
            self.sched_error.clear();
            self.set_cooldown_until(cd_until, now);
            return;
        }
        if !btn.is_sensitive() {
            return;
        }
        let focus_guard = AsyncFocusGuard::capture(btn);
        self.sched_error.clear();

        let imminent_note = status
            .as_ref()
            .is_some_and(|s| s.freeze_guard.imminent_cooldown_required)
            && cd.is_none();
        let body = if imminent_note {
            format!(
                "Your computer won't lock during the next scheduled freeze window. Later windows \
                 will still run. Because a scheduled freeze starts soon, confirming starts a \
                 {}-second cooldown before the skip can take effect.",
                EXIT_COOLDOWN_SECONDS as u64
            )
        } else {
            "Your computer won't lock during the next scheduled freeze window. Later windows \
             will still run."
                .to_string()
        };

        let d = adw::AlertDialog::new(Some("Skip the next scheduled freeze?"), Some(&body));
        d.add_response("cancel", "Keep Schedule");
        d.add_response("skip", "Skip Next Freeze");
        d.set_response_appearance("skip", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");

        let (ctx2, section, btn) = (ctx.clone(), self.clone(), btn.clone());
        present_alert_dialog_with_focus(
            &d,
            &ctx.window,
            &[self.sched_switch.upcast_ref()],
            move |resp| {
                if resp != "skip" {
                    focus_guard.restore_or_fallback(&[section.sched_switch.upcast_ref()]);
                    return;
                }
                section.skip_in_flight.set(true);
                btn.set_sensitive(false);
                let (btn2, section2, ctx3, focus_guard) = (
                    btn.clone(),
                    section.clone(),
                    ctx2.clone(),
                    focus_guard.clone(),
                );
                ctx2.store.run_and_refresh(
                    move |c| c.skip_next_freeze().map(|_| ()),
                    move |res| {
                        section2.skip_in_flight.set(false);
                        let still_blocked = ctx3
                            .store
                            .status()
                            .is_some_and(|s| s.freeze_guard.skip_blocked_by.is_some());
                        btn2.set_sensitive(!still_blocked);
                        match res {
                            Ok(()) => {
                                ctx3.announce(
                                    "Next scheduled freeze skipped.",
                                    gtk::AccessibleAnnouncementPriority::Medium,
                                );
                            }
                            Err(e) => {
                                section2.show_cooldown_or_error(&ctx3, &e);
                            }
                        }
                        focus_guard.restore_or_fallback(&[section2.sched_switch.upcast_ref()]);
                    },
                );
            },
        );
    }

    fn on_restore_clicked(&self, ctx: &Rc<Ctx>, btn: &gtk::Button) {
        if self.restore_in_flight.get() {
            return;
        }
        let Some(status) = ctx.store.status() else {
            return;
        };
        let now = deepwork_core::now();
        if status.freeze_skip_until <= now {
            return;
        }
        let focus_guard = AsyncFocusGuard::capture(btn);
        self.sched_error.clear();

        if let Some((_, end)) = freeze_restore_window_at(
            &status.settings,
            status.freeze_skip_until,
            now,
            &current_zone(),
        ) {
            let prompt = restore_confirmation_copy(end);
            let d = adw::AlertDialog::new(Some(prompt.heading), Some(&prompt.body));
            d.add_response("cancel", "Cancel");
            d.add_response("restore", prompt.confirm_label);
            d.set_response_appearance("restore", adw::ResponseAppearance::Destructive);
            d.set_default_response(Some("cancel"));
            d.set_close_response("cancel");

            let (ctx2, section, btn) = (ctx.clone(), self.clone(), btn.clone());
            present_alert_dialog_with_focus(
                &d,
                &ctx.window,
                &[self.sched_switch.upcast_ref()],
                move |resp| {
                    if resp == "restore" {
                        section.commit_restore(&ctx2, &btn, focus_guard.clone());
                    } else {
                        focus_guard.restore_or_fallback(&[section.sched_switch.upcast_ref()]);
                    }
                },
            );
        } else {
            self.commit_restore(ctx, btn, focus_guard);
        }
    }

    fn commit_restore(&self, ctx: &Rc<Ctx>, btn: &gtk::Button, focus_guard: AsyncFocusGuard) {
        self.restore_in_flight.set(true);
        btn.set_sensitive(false);
        let (btn2, section2, ctx2) = (btn.clone(), self.clone(), ctx.clone());
        ctx.store.run_and_refresh(
            move |c| c.resume_freeze_schedule(),
            move |res| {
                section2.restore_in_flight.set(false);
                btn2.set_sensitive(true);
                match res {
                    Ok(()) => {
                        ctx2.announce(
                            "Scheduled freeze restored.",
                            gtk::AccessibleAnnouncementPriority::Medium,
                        );
                    }
                    Err(e) => {
                        section2.show_cooldown_or_error(&ctx2, &e);
                    }
                }
                focus_guard.restore_or_fallback(&[section2.sched_switch.upcast_ref()]);
            },
        );
    }

    fn connect_signals(&self, ctx: &Rc<Ctx>) {
        let s = self.clone();
        self.grid.connect_changed(move |ranges| {
            s.on_grid_changed(&ranges);
        });

        let (s, ctx_partial) = (self.clone(), ctx.clone());
        self.grid.connect_partial_modified(move |previous| {
            s.dismiss_undo_toast();
            let (s_undo, ctx_undo) = (s.clone(), ctx_partial.clone());
            let toast =
                ctx_partial.toast_with_action("Updated exact time span", "Undo", move || {
                    s_undo.restore_grid_ranges(&ctx_undo, &previous);
                });
            *s.undo_toast.borrow_mut() = Some(toast.downgrade());
        });

        self.grid
            .widget
            .connect_unmap(with!([undo_toast = self.undo_toast], move |_| {
                if let Some(toast) = undo_toast.borrow_mut().take().and_then(|w| w.upgrade()) {
                    toast.dismiss();
                }
            }));

        let s = self.clone();
        self.sched_switch.connect_active_notify(move |sw| {
            s.on_switch_toggled(sw.is_active());
        });

        let (s, ctx_reset) = (self.clone(), ctx.clone());
        self.reset_btn.connect_clicked(move |_| {
            s.on_reset_clicked(&ctx_reset);
        });

        let (s, ctx1) = (self.clone(), ctx.clone());
        self.save_btn.connect_clicked(move |btn| {
            s.on_save_clicked(&ctx1, btn);
        });

        let (s, ctx2) = (self.clone(), ctx.clone());
        self.skip_btn.connect_clicked(move |btn| {
            s.on_skip_clicked(&ctx2, btn);
        });

        let (s, ctx3) = (self.clone(), ctx.clone());
        self.restore_btn.connect_clicked(move |btn| {
            s.on_restore_clicked(&ctx3, btn);
        });
    }
}

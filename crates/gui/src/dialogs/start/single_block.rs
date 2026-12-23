//! Single-block start, extend, and Start Later scheduling dialog.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::model::MAX_SESSION_MINUTES;
use deepwork_core::protocol::{BlockStatus, ErrorCode};
use deepwork_core::until::{LocalDateTimeTarget, default_until_target, target_to_minutes};
use deepwork_core::{format_duration, format_time};

use crate::a11y;
use crate::announce::format_duration_announcement;
use crate::dialogs::timers::DebounceTimer;
use crate::dialogs::{DEBOUNCE, big_button, bind_spin_activate, dialog_shell, vbox};
use crate::util::{
    AsyncFocusGuard, FormError, MODE_DURATION, MODE_UNTIL, UntilPicker, UntilPickerConfig,
    WrapToggleGroup, present_dialog_with_focus,
};
use crate::window::Ctx;

use super::confirm::{
    build_single_block_lock_group, confirm_strict_schedule, confirm_strict_start,
};
use super::pomodoro::PomodoroSection;
use super::timer_controls::{PreviewOptions, TimerControls};

const MODE_LATER: u32 = 2;
const START_MODE_CHOICES: &[(u32, &str)] = &[
    (MODE_DURATION, "Duration"),
    (MODE_UNTIL, "Until"),
    (MODE_LATER, "Start Later"),
];

const LATER_END_DURATION: u32 = 0;
const LATER_END_UNTIL: u32 = 1;
const LATER_END_CHOICES: &[(u32, &str)] = &[
    (LATER_END_DURATION, "Duration"),
    (LATER_END_UNTIL, "End time"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LaterWindowErrorTarget {
    Start,
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LaterWindowError {
    pub target: LaterWindowErrorTarget,
    pub message: String,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum LaterEndSpec {
    DurationMinutes(u32),
    EndTarget(LocalDateTimeTarget),
}

pub(super) fn resolve_later_window(
    now: f64,
    start_target: LocalDateTimeTarget,
    end_spec: LaterEndSpec,
) -> Result<(f64, f64), LaterWindowError> {
    let start_ts = start_target.resolve().map_err(|message| LaterWindowError {
        target: LaterWindowErrorTarget::Start,
        message,
    })?;
    if !start_ts.is_finite() || start_ts <= now {
        return Err(LaterWindowError {
            target: LaterWindowErrorTarget::Start,
            message: "Choose a start time in the future".into(),
        });
    }
    match end_spec {
        LaterEndSpec::DurationMinutes(m) => {
            if m == 0 || m > MAX_SESSION_MINUTES {
                return Err(LaterWindowError {
                    target: LaterWindowErrorTarget::Start,
                    message: "Pick a duration between 1 minute and 30 days".into(),
                });
            }
            Ok((start_ts, start_ts + m as f64 * 60.0))
        }
        LaterEndSpec::EndTarget(end_target) => {
            let end_ts = end_target.resolve().map_err(|message| LaterWindowError {
                target: LaterWindowErrorTarget::End,
                message,
            })?;
            target_to_minutes(end_ts, start_ts, MAX_SESSION_MINUTES, None, "30 days").map_err(
                |message| LaterWindowError {
                    target: LaterWindowErrorTarget::End,
                    message,
                },
            )?;
            Ok((start_ts, end_ts))
        }
    }
}

fn active_min_end(block: &BlockStatus, now: f64) -> Option<f64> {
    block
        .active
        .then(|| block.session_until.max(block.window_end.unwrap_or(0.0)))
        .filter(|&end| end > now)
}

/// Minutes from now so that "add time" extends a running session by `m`.
pub fn effective_minutes(block: &BlockStatus, m: u32) -> u32 {
    let left = block.session_until - deepwork_core::now();
    if left > 0.0 {
        (left / 60.0).ceil() as u32 + m
    } else {
        m
    }
}

struct SingleBlockDialog {
    ctx: Rc<Ctx>,
    dialog: adw::Dialog,
    block: BlockStatus,
    extending: bool,
    timer: TimerControls,
    later_picker: UntilPicker,
    later_end_mode: Cell<u32>,
    pomo: PomodoroSection,
    submit_error: FormError,
    go: gtk::Button,
    debounce: DebounceTimer,
    in_flight: Cell<bool>,
}

impl SingleBlockDialog {
    fn current_block(&self) -> BlockStatus {
        self.ctx
            .store
            .block(&self.block.id)
            .unwrap_or_else(|| self.block.clone())
    }

    fn later_end_spec(&self) -> LaterEndSpec {
        if self.later_end_mode.get() == LATER_END_DURATION {
            LaterEndSpec::DurationMinutes(self.timer.total())
        } else {
            LaterEndSpec::EndTarget(self.timer.until().target())
        }
    }

    fn sync_mode_visibility(&self) {
        let mode = self.timer.mode();
        let is_later = mode == MODE_LATER;
        let show_duration =
            mode == MODE_DURATION || (is_later && self.later_end_mode.get() == LATER_END_DURATION);
        let show_until =
            mode == MODE_UNTIL || (is_later && self.later_end_mode.get() == LATER_END_UNTIL);
        self.later_picker.set_visible(is_later);
        self.timer.set_duration_visible(show_duration);
        self.timer.set_until_visible(show_until);
        self.pomo.sync_visibility(mode, is_later);
    }

    fn on_mode_changed(&self, next_mode: u32) {
        self.submit_error.clear();
        self.timer.set_mode(next_mode);
        self.sync_mode_visibility();
        let now = deepwork_core::now();
        if next_mode == MODE_UNTIL {
            let current = self.current_block();
            self.timer.until().reset_if_unpinned(
                now,
                self.timer.total(),
                active_min_end(&current, now),
            );
        } else if next_mode == MODE_LATER
            && let Some(def_start) = self.later_picker.reset_if_unpinned(now, 60, None)
            && let Ok(start_ts) = def_start.resolve()
        {
            self.timer
                .until()
                .reset_if_unpinned(start_ts, self.timer.total(), None);
        }
        self.refresh(true);
    }

    fn on_later_end_mode_changed(&self, next_end_mode: u32) {
        self.submit_error.clear();
        self.later_end_mode.set(next_end_mode);
        self.sync_mode_visibility();
        if next_end_mode == LATER_END_UNTIL
            && let Ok(start_ts) = self.later_picker.target().resolve()
        {
            self.timer
                .until()
                .reset_if_unpinned(start_ts, self.timer.total(), None);
        }
        self.refresh(true);
    }

    fn refresh(&self, announce: bool) {
        let now = deepwork_core::now();
        let active_mode = self.timer.mode();
        self.go.set_label(if active_mode == MODE_LATER {
            "Schedule block"
        } else if self.extending {
            "Add time"
        } else {
            "Start blocking"
        });
        if active_mode == MODE_LATER {
            self.refresh_later(now, announce);
            return;
        }
        self.later_picker.clear_error();
        let current = self.current_block();
        let valid = self.timer.update_preview(
            &self.ctx,
            &self.debounce,
            PreviewOptions {
                now,
                min_after: active_min_end(&current, now),
                window_end: current.window_end,
                announce,
            },
            |m| {
                // The block may stay on longer anyway because of its schedule.
                (now + effective_minutes(&current, m) as f64 * 60.0)
                    .max(current.window_end.unwrap_or(0.0))
            },
        );
        self.go.set_sensitive(!self.in_flight.get() && valid);
    }

    fn refresh_later(&self, now: f64, announce: bool) {
        self.timer.clear_duration_error();
        let start_target = self.later_picker.target();
        self.later_picker.sync_date_label(now);
        if self.later_end_mode.get() == LATER_END_UNTIL {
            self.timer.until().sync_date_label(now);
        }
        match resolve_later_window(now, start_target, self.later_end_spec()) {
            Ok((start_ts, end_ts)) => {
                self.later_picker.clear_error();
                self.timer.until().clear_error();
                let start_text = format_time(start_ts);
                let end_text = format_time(end_ts);
                let dur_text = format_duration((end_ts - start_ts).max(0.0));
                let big_text = format!("Starts {start_text}");
                let sub_text = format!("for {dur_text} · until {end_text}");
                self.timer.set_preview(&big_text, &sub_text);
                self.go.set_sensitive(!self.in_flight.get());
                if announce {
                    let msg = format_duration_announcement(
                        &format!("for {dur_text}"),
                        &format!("from {start_text} to {end_text}"),
                    );
                    let ctx = self.ctx.clone();
                    self.debounce.schedule(move || {
                        ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                    });
                }
            }
            Err(err) => {
                self.show_later_error(&err, true);
                let preview = start_target
                    .resolve()
                    .ok()
                    .map(format_time)
                    .filter(|s| !s.is_empty())
                    .map(|t| format!("Starts {t}"))
                    .unwrap_or_else(|| "—".into());
                self.timer.set_preview(&preview, "");
                self.go.set_sensitive(false);
            }
        }
    }

    fn show_later_error(&self, err: &LaterWindowError, clear_other: bool) {
        match err.target {
            LaterWindowErrorTarget::Start => {
                if clear_other {
                    self.timer.until().clear_error();
                }
                self.later_picker.set_error(&err.message);
            }
            LaterWindowErrorTarget::End => {
                if clear_other {
                    self.later_picker.clear_error();
                }
                self.timer.until().set_error(&err.message);
            }
        }
    }

    fn finish_failed(&self, focus_guard: &AsyncFocusGuard) {
        self.in_flight.set(false);
        self.refresh(false);
        focus_guard.restore();
    }

    fn on_submit(self: &Rc<Self>, btn: &gtk::Button) {
        if self.in_flight.get() {
            return;
        }
        self.submit_error.clear();
        let focus_guard = AsyncFocusGuard::capture(btn);
        let current = self.current_block();
        if self.timer.mode() == MODE_LATER {
            self.submit_schedule(btn, &current, focus_guard);
        } else {
            self.submit_start(btn, &current, focus_guard);
        }
    }

    fn submit_schedule(
        self: &Rc<Self>,
        btn: &gtk::Button,
        current: &BlockStatus,
        focus_guard: AsyncFocusGuard,
    ) {
        let now = deepwork_core::now();
        let (start_ts, end_ts) =
            match resolve_later_window(now, self.later_picker.target(), self.later_end_spec()) {
                Ok(window) => window,
                Err(err) => {
                    self.show_later_error(&err, false);
                    self.refresh(false);
                    focus_guard.restore();
                    return;
                }
            };
        self.in_flight.set(true);
        btn.set_sensitive(false);
        let run_schedule = {
            let ctrl = self.clone();
            let focus_guard = focus_guard.clone();
            move || {
                let id_rpc = ctrl.block.id.clone();
                let ctrl_done = ctrl.clone();
                let focus_done = focus_guard.clone();
                ctrl.ctx.act(
                    move |c| c.schedule_session(&id_rpc, start_ts, end_ts),
                    move |res| {
                        if res.is_some() {
                            ctrl_done.in_flight.set(false);
                            ctrl_done.dialog.close();
                            ctrl_done.ctx.toast(&format!(
                                "Scheduled “{}” for {} – {}",
                                ctrl_done.block.config.name,
                                format_time(start_ts),
                                format_time(end_ts)
                            ));
                        } else {
                            ctrl_done.finish_failed(&focus_done);
                        }
                    },
                );
            }
        };
        if current.config.lock.is_strict() {
            let ctrl = self.clone();
            confirm_strict_schedule(
                &self.ctx,
                current,
                start_ts,
                end_ts,
                run_schedule,
                move || ctrl.finish_failed(&focus_guard),
            );
        } else {
            run_schedule();
        }
    }

    fn submit_start(
        self: &Rc<Self>,
        btn: &gtk::Button,
        current: &BlockStatus,
        focus_guard: AsyncFocusGuard,
    ) {
        let pomo_override = self.pomo.override_for(current);
        let now = deepwork_core::now();
        let (minutes, pref_minutes) = match self.timer.resolve_minutes(
            now,
            |chosen| effective_minutes(current, chosen),
            active_min_end(current, now),
            !self.extending,
        ) {
            Ok(pair) => pair,
            Err(msg) => {
                if let Some(msg) = msg {
                    self.timer.until().set_error(&msg);
                    self.refresh(false);
                    focus_guard.restore();
                }
                return;
            }
        };
        self.in_flight.set(true);
        btn.set_sensitive(false);
        let run_start = {
            let ctrl = self.clone();
            let focus_guard = focus_guard.clone();
            move || {
                let id_rpc = ctrl.block.id.clone();
                let ctrl_done = ctrl.clone();
                let focus_done = focus_guard.clone();
                ctrl.ctx.store.run_and_refresh(
                    move |c| c.start_block(&id_rpc, minutes, pomo_override),
                    move |res| match res {
                        Ok(()) => {
                            ctrl_done.in_flight.set(false);
                            if let Some(chosen) = pref_minutes {
                                crate::prefs::save_last_start(&ctrl_done.block.id, chosen);
                            }
                            ctrl_done.dialog.close();
                            let until = ctrl_done
                                .ctx
                                .store
                                .block(&ctrl_done.block.id)
                                .and_then(|b| b.window_end)
                                .map(format_time)
                                .unwrap_or_default();
                            ctrl_done.ctx.toast(&format!(
                                "“{}” is on until {until}",
                                ctrl_done.block.config.name
                            ));
                        }
                        Err(
                            e @ ClientError::Refused {
                                code: Some(ErrorCode::Cooldown),
                                ..
                            },
                        ) => {
                            let msg = crate::util::log_and_format_client_error(&e);
                            ctrl_done.submit_error.set(&msg);
                            ctrl_done.finish_failed(&focus_done);
                        }
                        Err(e) => {
                            let msg = crate::util::log_and_format_client_error(&e);
                            ctrl_done.submit_error.set(&msg);
                            ctrl_done.ctx.toast_error(&msg);
                            ctrl_done.finish_failed(&focus_done);
                        }
                    },
                );
            }
        };
        if current.config.lock.is_strict() {
            let ctrl = self.clone();
            confirm_strict_start(
                &self.ctx,
                current,
                minutes,
                self.extending,
                run_start,
                move || ctrl.finish_failed(&focus_guard),
            );
        } else {
            run_start();
        }
    }
}

fn build_later_controls(init_now: f64) -> (UntilPicker, WrapToggleGroup) {
    let init_later_start = default_until_target(init_now, 60, None);
    let later_picker = UntilPicker::with_config(
        UntilPickerConfig {
            hour_title: "Start hour",
            minute_title: "Start minute",
            date_title: "Start date",
            calendar_label: "Start date",
            date_button_label: "Choose start date",
            group_title: Some("Starts at"),
            leading: None,
        },
        init_now,
        init_later_start,
    );
    let later_end_toggles = WrapToggleGroup::new(LATER_END_CHOICES);
    a11y::set_label(
        later_end_toggles.widget.upcast_ref::<gtk::Widget>(),
        "Scheduled session length mode",
    );
    later_end_toggles.set_active(Some(LATER_END_DURATION));
    later_picker.widget().append(&later_end_toggles.widget);
    (later_picker, later_end_toggles)
}

fn connect_signals(ctrl: &Rc<SingleBlockDialog>, later_end_toggles: &WrapToggleGroup) {
    let on_refresh: Rc<dyn Fn(bool)> = {
        let ctrl = ctrl.clone();
        Rc::new(move |announce| ctrl.refresh(announce))
    };
    let on_duration_edit: Rc<dyn Fn()> = {
        let pomo = ctrl.pomo.clone();
        Rc::new(move || pomo.reset_rounds())
    };
    ctrl.timer
        .connect_inputs(Some(on_duration_edit), on_refresh);
    {
        let c = ctrl.clone();
        ctrl.timer
            .connect_mode_changed(move |next_mode| c.on_mode_changed(next_mode));
    }
    {
        let c = ctrl.clone();
        later_end_toggles
            .connect_changed(move |next_end_mode| c.on_later_end_mode_changed(next_end_mode));
    }
    {
        let c = ctrl.clone();
        ctrl.pomo.connect_signals(
            &ctrl.timer,
            Rc::new(move |m| {
                c.timer.set_total(m, false);
                c.refresh(true);
            }),
        );
    }
    {
        let c = ctrl.clone();
        ctrl.later_picker.connect_changed(move || {
            c.refresh(true);
        });
    }
    {
        let c = ctrl.clone();
        ctrl.go.connect_clicked(move |btn| c.on_submit(btn));
    }
}

pub fn start(ctx: &Rc<Ctx>, block: &BlockStatus, initial_minutes: Option<u32>) {
    let extending = block.active;
    let title = if extending { "Add time" } else { "Start block" };
    let content = vbox(18);

    let initial = initial_minutes.unwrap_or_else(|| {
        if extending {
            crate::prefs::DEFAULT_DURATION_MINUTES
        } else {
            crate::prefs::last_duration_minutes()
        }
    });
    let init_now = deepwork_core::now();

    let prompt = if extending {
        format!("Keep “{}” on for longer", block.config.name)
    } else {
        format!("How long should “{}” run?", block.config.name)
    };
    let heading = a11y::heading_label(&prompt, 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let (later_picker, later_end_toggles) = build_later_controls(init_now);
    let timer = TimerControls::new(
        START_MODE_CHOICES,
        initial,
        init_now,
        active_min_end(block, init_now),
    );
    timer.append_to(&content, Some(later_picker.widget().upcast_ref()));

    let pomo = PomodoroSection::new(block, extending);
    content.append(pomo.group());
    content.append(&build_single_block_lock_group(block, extending));

    let submit_error = FormError::unbound();
    content.append(submit_error.widget());

    let go = big_button(
        if extending {
            "Add time"
        } else {
            "Start blocking"
        },
        "suggested-action",
    );
    content.append(&go);

    let dialog = dialog_shell(title, 460, &content);
    let debounce = DebounceTimer::new(&dialog, DEBOUNCE);

    let ctrl = Rc::new(SingleBlockDialog {
        ctx: ctx.clone(),
        dialog: dialog.clone(),
        block: block.clone(),
        extending,
        timer,
        later_picker,
        later_end_mode: Cell::new(LATER_END_DURATION),
        pomo,
        submit_error,
        go,
        debounce,
        in_flight: Cell::new(false),
    });

    connect_signals(&ctrl, &later_end_toggles);
    ctrl.timer.set_total(initial, false);
    ctrl.refresh(false);

    ctrl.timer.bind_activate(&ctrl.go);
    bind_spin_activate(ctrl.later_picker.hour_row(), &ctrl.go);
    bind_spin_activate(ctrl.later_picker.minute_row(), &ctrl.go);
    dialog.set_default_widget(Some(&ctrl.go));
    present_dialog_with_focus(&dialog, &ctx.window, Some(ctrl.timer.hours_row()));
}

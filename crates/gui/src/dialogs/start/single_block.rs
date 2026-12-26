//! Dialog to start a block, now or later, or to add time to it.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::MAX_SESSION_MINUTES;
use deepwork_core::protocol::{BlockStatus, ErrorCode};
use deepwork_core::until::{LocalDateTimeTarget, default_until_target, target_to_minutes};
use deepwork_core::{format_duration, format_time};

use super::confirm::{confirm_schedule, confirm_start};
use super::pomodoro::Pomodoro;
use super::timer::{Timer, format_unusable};
use crate::dialogs::{big_button, bind_spin_activate, dialog_box, dialog_shell_with_footer};
use crate::util::{
    FormError, MODE_DURATION, MODE_UNTIL, ModeSwitch, UntilPicker, decorative_icon,
    log_and_format_client_error, present_dialog_with_focus, spawn,
};
use crate::window::Ctx;
use crate::{a11y, prefs};

const MODE_LATER: u32 = 2;
const MODES: &[(u32, &str)] = &[
    (MODE_DURATION, "Duration"),
    (MODE_UNTIL, "Until"),
    (MODE_LATER, "Start Later"),
];

/// Which of two times an error is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Which {
    Start,
    End,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum End {
    /// So many minutes after the start.
    After(u32),
    At(LocalDateTimeTarget),
}

/// Start and end of a session that starts later.
pub(super) fn later_window(
    now: f64,
    start: LocalDateTimeTarget,
    end: End,
) -> Result<(f64, f64), (Which, String)> {
    let start = start.resolve().map_err(|e| (Which::Start, e))?;
    if start <= now {
        return Err((Which::Start, "Choose a start time in the future".into()));
    }
    match end {
        End::After(m) if (1..=MAX_SESSION_MINUTES).contains(&m) => {
            Ok((start, start + f64::from(m) * 60.0))
        }
        End::After(_) => Err((
            Which::Start,
            "Pick a duration between 1 minute and 30 days".into(),
        )),
        End::At(end) => end
            .resolve()
            .and_then(|end| {
                target_to_minutes(end, start, MAX_SESSION_MINUTES, None, "30 days")?;
                Ok((start, end))
            })
            .map_err(|e| (Which::End, e)),
    }
}

struct StartDialog {
    ctx: Rc<Ctx>,
    block: BlockStatus,
    timer: Rc<Timer>,
    /// For a session that starts later: its start, and whether to ask for the end.
    start: Rc<UntilPicker>,
    asks_for_end: Cell<bool>,
    pomodoro: Rc<Pomodoro>,
    coach: Rc<crate::coach::OptionalCoachFields>,
    error: FormError,
}

impl StartDialog {
    fn block(&self) -> BlockStatus {
        self.ctx
            .store
            .block(&self.block.id)
            .unwrap_or_else(|| self.block.clone())
    }

    fn is_later(&self) -> bool {
        self.timer.mode.get() == MODE_LATER
    }

    fn window(&self) -> Result<(f64, f64), (Which, String)> {
        let end = if self.asks_for_end.get() {
            End::At(self.timer.until.target())
        } else {
            End::After(self.timer.total.get())
        };
        later_window(deepwork_core::now(), self.start.target(), end)
    }

    /// Another way to enter the times was chosen. `start`: the default end is
    /// to be a while after it.
    fn mode_changed(&self, start: Option<f64>) {
        self.error.clear();
        let is_later = self.is_later();
        self.start.widget.set_visible(is_later);
        self.pomodoro.group.set_visible(!is_later);
        self.coach
            .group
            .set_visible(!is_later && !self.block.active);
        self.pomodoro.show_rounds(&self.timer);
        let end = match self.timer.mode.get() {
            MODE_LATER => self.asks_for_end.get(),
            mode => mode == MODE_UNTIL,
        };
        let block = if is_later {
            BlockStatus::default()
        } else {
            self.block()
        };
        self.timer.ask_for(end, start, &block);
        self.refresh(true);
    }

    fn refresh(&self, announce: bool) {
        let (timer, block) = (&self.timer, self.block());
        if !self.is_later() {
            let label = if self.block.active {
                "Add time"
            } else {
                "Start blocking"
            };
            timer.go.set_label(label);
            self.start.error.show(None);
            return timer.refresh(&block, true, announce);
        }
        timer.go.set_label("Schedule block");
        let now = deepwork_core::now();
        self.start.sync_date_label(now);
        timer.until.sync_date_label(now);
        let window = self.window();
        let (which, error) = match &window {
            Ok(_) => (Which::Start, None),
            Err((which, error)) => (*which, Some(error.as_str())),
        };
        self.start
            .error
            .show(error.filter(|_| which == Which::Start));
        timer.show_errors(None, error.filter(|_| which == Which::End));
        let Ok((start, end)) = window else {
            let start = format_unusable(self.start.target().resolve());
            let start = start.map_or("—".into(), |start| format!("Starts {start}"));
            return timer.show([&start, ""], false, None);
        };
        let length = format!("for {}", format_duration(end - start));
        let (start, end) = (format_time(start), format_time(end));
        let said = format!("{length}, from {start} to {end}");
        let texts = [
            &format!("Starts {start}"),
            &format!("{length} · until {end}"),
        ];
        timer.show(texts.map(String::as_str), true, announce.then_some(said));
    }

    async fn submit(&self) -> Option<String> {
        self.error.clear();
        let (ctx, block, id) = (&self.ctx, self.block(), self.block.id.clone());
        let name = &self.block.config.name;
        if self.is_later() {
            let (start, end) = self.window().ok()?;
            if !confirm_schedule(ctx, &block, start, end).await {
                return None;
            }
            ctx.act(move |c| c.schedule_session(&id, start, end))
                .await?;
            let (start, end) = (format_time(start), format_time(end));
            return Some(format!("Scheduled “{name}” for {start} – {end}"));
        }
        let minutes = self.timer.minutes(&block).ok()?;
        let extending = self.block.active;
        let is_duration = self.timer.mode.get() == MODE_DURATION && !extending;
        let chosen = is_duration.then(|| self.timer.total.get());
        let pomodoro = self.pomodoro.override_for(&block);
        if !confirm_start(ctx, &[block], minutes, extending).await {
            return None;
        }
        let coach_setup = if extending {
            None
        } else {
            self.coach.build_setup(minutes, vec![id.clone()])
        };
        let start = with!([id], move |c: &deepwork_core::client::Client| {
            c.start_block_with_coach(&id, minutes, pomodoro, coach_setup)
        });
        if let Err(e) = ctx.store.run(start).await {
            let error = log_and_format_client_error(&e);
            self.error.set(&error);
            if e.code() != Some(ErrorCode::Cooldown) {
                ctx.toast_error(&error);
            }
            return None;
        }
        if let Some(chosen) = chosen {
            prefs::save_last_start(&id, chosen);
        }
        let until = ctx.store.block(&id).and_then(|b| b.window_end);
        Some(format!(
            "“{name}” is on until {}",
            until.map(format_time).unwrap_or_default()
        ))
    }
}

fn lock_group(block: &BlockStatus) -> adw::PreferencesGroup {
    let lock = block.config.lock;
    let (icon, text) = match lock {
        deepwork_core::model::LockKind::None => (
            "changes-allow-symbolic",
            "You can stop this block whenever you want. Pick a lock in the block's settings to make that harder.",
        ),
        _ => ("changes-prevent-symbolic", lock.description()),
    };
    let row = adw::ActionRow::builder()
        .title(lock.label())
        .subtitle(text)
        .build();
    row.add_prefix(&decorative_icon(icon));
    let group = adw::PreferencesGroup::new();
    group.add(&row);
    if block.active {
        let text = "Time can be added to a running block but never taken away.";
        group.set_description(Some(text));
    }
    group
}

pub fn start(ctx: &Rc<Ctx>, block: &BlockStatus, minutes: Option<u32>) {
    let name = &block.config.name;
    let (title, heading, usual) = if block.active {
        let heading = format!("Keep “{name}” on for longer");
        ("Add time", heading, prefs::DEFAULT_DURATION_MINUTES)
    } else {
        let heading = format!("How long should “{name}” run?");
        ("Start block", heading, prefs::last_duration_minutes())
    };
    let now = deepwork_core::now();
    let start = default_until_target(now, 60, None);
    let start = UntilPicker::new("Start date", "Start", now, start);
    let ends = ModeSwitch::new(
        "Scheduled session length mode",
        &[(0, "Duration"), (1, "End time")],
    );
    ends.widget.set_margin_top(12);
    start.widget.append(&ends.widget);

    let heading = a11y::heading_label(&heading, 2, "title-4");
    heading.set_wrap(true);
    let go = big_button("Start blocking", "suggested-action");
    let timer = Timer::new(ctx, MODES, minutes.unwrap_or(usual), block, &go);
    let pomodoro = Rc::new(Pomodoro::new(block));
    let coach = Rc::new(crate::coach::OptionalCoachFields::new());
    coach.group.set_visible(!block.active);
    let content = dialog_box(18);
    content.append(&heading);
    timer.append_to(&content, Some(&start.widget));
    append!(content; pomodoro.group, coach.group, lock_group(block));
    bind_spin_activate(&start.hour, &go);
    bind_spin_activate(&start.minute, &go);

    let error = FormError::unbound();
    let dialog = dialog_shell_with_footer(title, 460, &content, &widgets![error.widget(), go]);
    dialog.set_default_widget(Some(&go));
    let this = Rc::new(StartDialog {
        ctx: ctx.clone(),
        block: block.clone(),
        timer: timer.clone(),
        start,
        asks_for_end: Cell::default(),
        pomodoro: pomodoro.clone(),
        coach,
        error,
    });
    timer.connect(
        weak!([pomodoro], || pomodoro.reset_rounds()),
        weak!([this], || this.refresh(true)),
    );
    timer.modes.connect_changed(weak!([this], |mode| {
        this.timer.mode.set(mode);
        let now = deepwork_core::now();
        this.mode_changed(if mode == MODE_LATER {
            let start = this.start.suggest(now, 60, None);
            start.and_then(|start| start.resolve().ok())
        } else {
            Some(now)
        });
    }));
    ends.connect_changed(weak!([this], |mode| {
        this.asks_for_end.set(mode == 1);
        this.mode_changed(this.start.target().resolve().ok());
    }));
    pomodoro.connect(
        &timer,
        weak!([this], |minutes| {
            this.timer.set_total(minutes);
            this.refresh(true);
        }),
    );
    this.start
        .connect_changed(weak!([this], || this.refresh(true)));
    this.refresh(false);
    present_dialog_with_focus(&dialog, &ctx.window, Some(&timer.hours));
    spawn(async move {
        timer
            .run(
                &dialog,
                async || this.submit().await,
                || this.refresh(false),
            )
            .await;
    });
}

//! Dialogs: start a block, unlock it, take a break, choose an app.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::client::{Client, ClientError};
use deepwork_core::model::{AppMode, EXIT_COOLDOWN_GRACE, LockKind};
use deepwork_core::protocol::{BlockStatus, ErrorCode, ExitCooldownAction, UnlockScope};
use deepwork_core::{format_clock, format_duration, format_time};

use crate::a11y;
use crate::announce::{
    count_search_matches, format_duration_announcement, format_search_announcement,
};
use crate::apps::{self, AppEntry};
use crate::util::{
    AsyncFocusGuard, FormError, WrapToggleGroup, decorative_gicon, decorative_icon,
    present_dialog_with_focus,
};
use crate::window::Ctx;

const DEBOUNCE: Duration = Duration::from_millis(300);

fn dialog_shell(title: &str, width: i32, content: &impl IsA<gtk::Widget>) -> adw::Dialog {
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(content));
    adw::Dialog::builder()
        .title(title)
        .content_width(width)
        .child(&tv)
        .build()
}

fn vbox(spacing: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(spacing)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build()
}

fn for_each_text_descendant(root: &gtk::Widget, f: &mut impl FnMut(gtk::Text)) {
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Ok(text) = c.clone().downcast::<gtk::Text>() {
            f(text);
        } else {
            for_each_text_descendant(&c, f);
        }
        child = c.next_sibling();
    }
}

fn bind_spin_activate(spin: &adw::SpinRow, default_btn: &gtk::Button) {
    for_each_text_descendant(spin.upcast_ref(), &mut |text| {
        let btn = default_btn.clone();
        text.connect_activate(move |_| {
            if btn.is_sensitive() {
                btn.emit_clicked();
            }
        });
    });
}

fn big_button(label: &str, class: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .label(label)
        .halign(gtk::Align::Center)
        .margin_top(6)
        .build();
    b.add_css_class("pill");
    b.add_css_class(class);
    b
}

// --------------------------------------------------------------------------- start

const PRESETS: &[(u32, &str)] = &[
    (15, "15m"),
    (25, "25m"),
    (45, "45m"),
    (60, "1h"),
    (120, "2h"),
    (240, "4h"),
    (480, "8h"),
];

/// Minutes from now so that "add time" extends a running session by `m`.
pub fn effective_minutes(block: &BlockStatus, m: u32) -> u32 {
    let left = block.session_until - deepwork_core::now();
    if left > 0.0 {
        (left / 60.0).ceil() as u32 + m
    } else {
        m
    }
}

/// Ask for explicit confirmation showing the exact unlock timestamp before
/// starting or extending a Strict or Hardcore block.
pub fn confirm_strict_start(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    minutes: u32,
    extending: bool,
    on_confirm: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    let end = (deepwork_core::now() + minutes as f64 * 60.0).max(block.window_end.unwrap_or(0.0));
    let until = format_time(end);
    let is_hardcore = block.config.lock == LockKind::Hardcore;
    let heading = match (extending, is_hardcore) {
        (true, true) => "Extend hardcore block?",
        (true, false) => "Extend strict block?",
        (false, true) => "Start hardcore block?",
        (false, false) => "Start strict block?",
    };
    let body = if extending {
        format!(
            "“{}” uses {} lock and will stay locked until {until}.\n\n\
             Time added to a running strict block cannot be taken away.",
            block.config.name,
            block.config.lock.label(),
        )
    } else {
        format!(
            "“{}” uses {} lock and will stay locked until {until}.\n\n{}\n\n\
             You will have 60 seconds after starting to undo it before the lock activates.",
            block.config.name,
            block.config.lock.label(),
            block.config.lock.description(),
        )
    };
    let d = adw::AlertDialog::new(Some(heading), Some(&body));
    d.add_response("cancel", "Cancel");
    d.add_response(
        "confirm",
        if extending { "Add Time" } else { "Start Block" },
    );
    d.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(None, move |_, resp| {
        if resp == "confirm" {
            on_confirm();
        } else {
            on_cancel();
        }
    });
    d.present(Some(&ctx.window));
}

pub fn start(ctx: &Rc<Ctx>, block: &BlockStatus, initial_minutes: Option<u32>) {
    let extending = block.active;
    let title = if extending { "Add time" } else { "Start block" };
    let content = vbox(18);

    let prompt = if extending {
        format!("Keep “{}” on for longer", block.config.name)
    } else {
        format!("How long should “{}” run?", block.config.name)
    };
    let heading = a11y::heading_label(&prompt, 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let big = gtk::Label::builder().css_classes(["duration-big"]).build();
    let ends = gtk::Label::builder().css_classes(["muted-text"]).build();
    let big_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    big_box.append(&big);
    big_box.append(&ends);
    content.append(&big_box);

    let toggles = WrapToggleGroup::new(PRESETS);
    a11y::set_label(
        toggles.widget.upcast_ref::<gtk::Widget>(),
        "Duration presets",
    );
    content.append(&toggles.widget);

    let hours = adw::SpinRow::with_range(0.0, 24.0 * 30.0, 1.0);
    hours.set_title("Hours");
    let minutes = adw::SpinRow::with_range(0.0, 59.0, 5.0);
    minutes.set_title("Minutes");
    let group = adw::PreferencesGroup::new();
    group.add(&hours);
    group.add(&minutes);
    content.append(&group);

    let lock = block.config.lock;
    let lock_row = adw::ActionRow::builder()
        .title(lock.label())
        .subtitle(if lock == LockKind::None {
            "No lock: you can stop this block whenever you want. Pick a lock in the block's settings."
        } else {
            lock.description()
        })
        .build();
    lock_row.add_prefix(&decorative_icon(if lock == LockKind::None {
        "changes-allow-symbolic"
    } else {
        "changes-prevent-symbolic"
    }));
    let lock_group = adw::PreferencesGroup::new();
    lock_group.add(&lock_row);
    if extending {
        lock_group.set_description(Some(
            "Time can be added to a running block but never taken away.",
        ));
    }
    content.append(&lock_group);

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

    let initial = initial_minutes.unwrap_or_else(|| {
        if extending {
            crate::prefs::DEFAULT_DURATION_MINUTES
        } else {
            crate::prefs::last_duration_minutes()
        }
    });
    let total = Rc::new(Cell::new(initial));
    let updating = Rc::new(Cell::new(false));
    let debounce: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
    let in_flight = Rc::new(Cell::new(false));
    let refresh = {
        let (ctx, big, ends, total, go, block, debounce, in_flight) = (
            ctx.clone(),
            big.clone(),
            ends.clone(),
            total.clone(),
            go.clone(),
            block.clone(),
            debounce.clone(),
            in_flight.clone(),
        );
        move |announce: bool| {
            let m = total.get();
            let duration = format_duration(m as f64 * 60.0);
            big.set_label(&duration);
            // The block may stay on longer anyway because of its schedule.
            let end = (deepwork_core::now() + effective_minutes(&block, m) as f64 * 60.0)
                .max(block.window_end.unwrap_or(0.0));
            let ends_text = format!("until {}", format_time(end));
            ends.set_label(&ends_text);
            go.set_sensitive(!in_flight.get() && m > 0);
            if announce {
                if let Some(id) = debounce.borrow_mut().take() {
                    id.remove();
                }
                let msg = format_duration_announcement(&duration, &ends_text);
                let (ctx, debounce_cb) = (ctx.clone(), debounce.clone());
                let id = gtk::glib::timeout_add_local_once(DEBOUNCE, move || {
                    debounce_cb.borrow_mut().take();
                    ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                });
                *debounce.borrow_mut() = Some(id);
            }
        }
    };
    {
        let debounce = debounce.clone();
        dialog.connect_closed(move |_| {
            if let Some(id) = debounce.borrow_mut().take() {
                id.remove();
            }
        });
    }
    let set_total = {
        let (hours, minutes, toggles, total, updating, refresh) = (
            hours.clone(),
            minutes.clone(),
            toggles.clone(),
            total.clone(),
            updating.clone(),
            refresh.clone(),
        );
        move |m: u32, from_toggle: bool, announce: bool| {
            total.set(m);
            updating.set(true);
            hours.set_value((m / 60) as f64);
            minutes.set_value((m % 60) as f64);
            if !from_toggle {
                let matched = PRESETS.iter().find(|(p, _)| *p == m).map(|(p, _)| *p);
                toggles.set_active(matched);
            }
            updating.set(false);
            refresh(announce);
        }
    };
    {
        let (updating, set_total) = (updating.clone(), set_total.clone());
        toggles.connect_changed(move |m| {
            if !updating.get() {
                set_total(m, true, true);
            }
        });
    }
    for row in [&hours, &minutes] {
        let (hours, minutes, updating, set_total) = (
            hours.clone(),
            minutes.clone(),
            updating.clone(),
            set_total.clone(),
        );
        row.connect_value_notify(move |_| {
            if !updating.get() {
                set_total(
                    hours.value() as u32 * 60 + minutes.value() as u32,
                    false,
                    true,
                );
            }
        });
    }
    set_total(initial, false, false);

    {
        let (ctx, dialog, id, name, total, in_flight, block_snapshot) = (
            ctx.clone(),
            dialog.clone(),
            block.id.clone(),
            block.config.name.clone(),
            total.clone(),
            in_flight.clone(),
            block.clone(),
        );
        go.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            btn.set_sensitive(false);
            let chosen_minutes = total.get();
            let current = ctx
                .store
                .block(&id)
                .unwrap_or_else(|| block_snapshot.clone());
            let minutes = effective_minutes(&current, chosen_minutes);
            let run_start = {
                let (ctx2, dialog, id_rpc, id_done, name, total, in_flight, btn, focus_guard) = (
                    ctx.clone(),
                    dialog.clone(),
                    id.clone(),
                    id.clone(),
                    name.clone(),
                    total.clone(),
                    in_flight.clone(),
                    btn.clone(),
                    focus_guard.clone(),
                );
                move || {
                    let (ctx3, dialog, id_rpc, id_done, name, total, in_flight, btn, focus_guard) = (
                        ctx2.clone(),
                        dialog.clone(),
                        id_rpc.clone(),
                        id_done.clone(),
                        name.clone(),
                        total.clone(),
                        in_flight.clone(),
                        btn.clone(),
                        focus_guard.clone(),
                    );
                    ctx2.act(
                        move |c| c.start_block(&id_rpc, minutes),
                        move |res| {
                            in_flight.set(false);
                            if res.is_some() {
                                if !extending {
                                    crate::prefs::save_last_start(&id_done, chosen_minutes);
                                }
                                dialog.close();
                                let until = ctx3
                                    .store
                                    .block(&id_done)
                                    .and_then(|b| b.window_end)
                                    .map(format_time)
                                    .unwrap_or_default();
                                ctx3.toast(&format!("“{name}” is on until {until}"));
                            } else {
                                btn.set_sensitive(total.get() > 0);
                                focus_guard.restore();
                            }
                        },
                    );
                }
            };
            if current.config.lock.is_strict() {
                let (in_flight_cancel, btn_cancel, total_cancel, focus_guard_cancel) = (
                    in_flight.clone(),
                    btn.clone(),
                    total.clone(),
                    focus_guard.clone(),
                );
                confirm_strict_start(&ctx, &current, minutes, extending, run_start, move || {
                    in_flight_cancel.set(false);
                    btn_cancel.set_sensitive(total_cancel.get() > 0);
                    focus_guard_cancel.restore();
                });
            } else {
                run_start();
            }
        });
    }
    bind_spin_activate(&hours, &go);
    bind_spin_activate(&minutes, &go);
    dialog.set_default_widget(Some(&go));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&hours));
}

// --------------------------------------------------------------------------- unlock

fn explain(ctx: &Rc<Ctx>, heading: &str, body: &str) {
    let d = adw::AlertDialog::new(Some(heading), Some(body));
    d.add_response("ok", "OK");
    d.present(Some(&ctx.window));
}

/// Ask for explicit confirmation before stopping a running block.
/// Unlocked (`LockKind::None`) blocks go through the daemon-enforced exit
/// cooldown dialog; session-unlocked blocks confirm via an alert dialog.
pub fn confirm_stop(ctx: &Rc<Ctx>, block: &BlockStatus) {
    if block.config.lock == LockKind::None {
        let id = block.id.clone();
        let name = block.config.name.clone();
        let id_op = id.clone();
        let ctx_done = ctx.clone();
        let name_done = name.clone();
        confirm_action_with_cooldown(
            ctx,
            id,
            CooldownDialogSpec {
                action: ExitCooldownAction::Stop,
                window_title: "Stop block".into(),
                heading: format!("Stop “{name}”?"),
                description: "Stopping an active block requires a short cooldown to help you \
                              stick with your focus session. You can cancel at any time to keep \
                              it running."
                    .into(),
                confirm_label: "Stop Block".into(),
                ready_detail: "You can now stop the block, or keep it running.".into(),
                destructive: true,
                arm_on_open: true,
            },
            Arc::new(move |c| c.stop_block(&id_op)),
            move || ctx_done.toast(&format!("Stopped “{name_done}”")),
        );
        return;
    }
    let d = adw::AlertDialog::new(
        Some(&format!("Stop “{}”?", block.config.name)),
        Some("The current session will end and blocked websites and apps will be available again."),
    );
    d.add_response("cancel", "Keep Running");
    d.add_response("stop", "Stop Block");
    d.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let (ctx2, id) = (ctx.clone(), block.id.clone());
    d.connect_response(None, move |_, resp| {
        if resp == "stop" {
            let id = id.clone();
            ctx2.act(move |c| c.stop_block(&id), |_| {});
        }
    });
    d.present(Some(&ctx.window));
}

fn after_unlock(ctx: &Rc<Ctx>, scope: UnlockScope, name: &str) {
    match scope {
        UnlockScope::Settings => explain(
            ctx,
            "Settings unlocked for 15 minutes",
            &format!(
                "You can change or delete “{name}” for the next 15 minutes. \
                 If you leave it as it is, the lock comes back on its own."
            ),
        ),
        UnlockScope::Session => explain(
            ctx,
            "Session unlocked for 5 minutes",
            &format!(
                "“{name}” stays unlocked for 5 minutes. You can stop it from Focus or the tray; \
                 otherwise the lock comes back on its own."
            ),
        ),
    }
}

const EXIT_COOLDOWN_WARNING_SECONDS: f64 = 15.0;
pub(crate) const EXIT_COOLDOWN_ANNOUNCE_KEY: &str = "exit_cooldown";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitCooldownPhase {
    Starting,
    Counting,
    Ready,
    Warning,
    Expired,
}

impl ExitCooldownPhase {
    pub(crate) fn state_key(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Counting => "counting",
            Self::Ready => "ready",
            Self::Warning => "warning",
            Self::Expired => "expired",
        }
    }
}

pub(crate) struct ExitCooldownView {
    pub(crate) phase: ExitCooldownPhase,
    pub(crate) countdown: String,
    pub(crate) detail: String,
    pub(crate) can_stop: bool,
    pub(crate) show_extend: bool,
    pub(crate) announcement: Option<String>,
    pub(crate) priority: gtk::AccessibleAnnouncementPriority,
}

pub(crate) fn format_grace_remaining(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    if mins > 0 && rem > 0 {
        format!("{mins}m {rem}s")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{rem}s")
    }
}

pub(crate) fn exit_cooldown_status_box() -> gtk::Box {
    let timer_box = a11y::status_region(4, "Exit cooldown status");
    timer_box.set_orientation(gtk::Orientation::Vertical);
    timer_box.set_halign(gtk::Align::Center);
    timer_box
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn describe_exit_cooldown(
    exit_cooldown_until: f64,
    now: f64,
    saw_cooldown: bool,
) -> ExitCooldownView {
    describe_exit_cooldown_for(
        exit_cooldown_until,
        now,
        saw_cooldown,
        "Stop Block",
        "Ready to stop.",
    )
}

fn describe_exit_cooldown_for(
    exit_cooldown_until: f64,
    now: f64,
    saw_cooldown: bool,
    confirm_label: &str,
    ready_detail: &str,
) -> ExitCooldownView {
    if exit_cooldown_until > now {
        let left = (exit_cooldown_until - now).ceil().max(1.0) as u64;
        let wait_text = if left == 1 {
            "1 second".to_string()
        } else {
            format!("{left} seconds")
        };
        ExitCooldownView {
            phase: ExitCooldownPhase::Counting,
            countdown: format!("{left}s"),
            detail: format!("Wait {wait_text} before confirming"),
            can_stop: false,
            show_extend: false,
            announcement: Some(format!(
                "Exit cooldown started. Wait {wait_text} before confirming."
            )),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        }
    } else if exit_cooldown_until > 0.0 {
        let grace_left = exit_cooldown_until + EXIT_COOLDOWN_GRACE - now;
        if grace_left <= 0.0 {
            ExitCooldownView {
                phase: ExitCooldownPhase::Expired,
                countdown: "Expired".to_string(),
                detail: "Ready window expired. A new 30-second cooldown is required.".to_string(),
                can_stop: false,
                show_extend: false,
                announcement: Some(
                    "Ready window expired. A new 30-second cooldown is required.".to_string(),
                ),
                priority: gtk::AccessibleAnnouncementPriority::High,
            }
        } else {
            let secs = grace_left.ceil().max(1.0) as u64;
            let remaining = format_grace_remaining(secs);
            if grace_left <= EXIT_COOLDOWN_WARNING_SECONDS {
                ExitCooldownView {
                    phase: ExitCooldownPhase::Warning,
                    countdown: "Ready".to_string(),
                    detail: format!("{ready_detail} Window expires in {remaining}."),
                    can_stop: true,
                    show_extend: true,
                    announcement: Some(format!(
                        "Ready window expires in {remaining}. Select {confirm_label} or Extend 1 min."
                    )),
                    priority: gtk::AccessibleAnnouncementPriority::High,
                }
            } else {
                ExitCooldownView {
                    phase: ExitCooldownPhase::Ready,
                    countdown: "Ready".to_string(),
                    detail: format!("{ready_detail} Window expires in {remaining}."),
                    can_stop: true,
                    show_extend: true,
                    announcement: Some(format!(
                        "{ready_detail} Window expires in {remaining}. You can select {confirm_label} or extend by 1 minute."
                    )),
                    priority: gtk::AccessibleAnnouncementPriority::Medium,
                }
            }
        }
    } else if saw_cooldown {
        ExitCooldownView {
            phase: ExitCooldownPhase::Expired,
            countdown: "Expired".to_string(),
            detail: "Ready window expired. A new 30-second cooldown is required.".to_string(),
            can_stop: false,
            show_extend: false,
            announcement: Some(
                "Ready window expired. A new 30-second cooldown is required.".to_string(),
            ),
            priority: gtk::AccessibleAnnouncementPriority::High,
        }
    } else {
        ExitCooldownView {
            phase: ExitCooldownPhase::Starting,
            countdown: "Starting…".to_string(),
            detail: "Starting exit cooldown…".to_string(),
            can_stop: false,
            show_extend: false,
            announcement: None,
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        }
    }
}

/// Configuration for [`confirm_action_with_cooldown`].
pub struct CooldownDialogSpec {
    pub action: ExitCooldownAction,
    pub window_title: String,
    pub heading: String,
    pub description: String,
    pub confirm_label: String,
    pub ready_detail: String,
    pub destructive: bool,
    pub arm_on_open: bool,
}

/// Daemon RPC invoked by [`confirm_action_with_cooldown`] to arm and confirm
/// the cooldown-gated action.
pub type CooldownOp = Arc<dyn Fn(&Client) -> Result<(), ClientError> + Send + Sync + 'static>;

/// Confirm a cooldown-gated action on an active unlocked (`LockKind::None`)
/// block after the daemon-enforced per-action cooldown expires, allowing the
/// user to cancel and keep the focus session running.
pub fn confirm_action_with_cooldown(
    ctx: &Rc<Ctx>,
    block_id: String,
    spec: CooldownDialogSpec,
    op: CooldownOp,
    on_success: impl Fn() + 'static,
) {
    let id = block_id;
    let action = spec.action;
    let on_success: Rc<dyn Fn()> = Rc::new(on_success);
    let confirm_label = Rc::new(spec.confirm_label.clone());
    let ready_detail = Rc::new(spec.ready_detail);
    let content = vbox(18);

    let heading = a11y::heading_label(&spec.heading, 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let desc = gtk::Label::builder()
        .label(&spec.description)
        .wrap(true)
        .xalign(0.0)
        .build();
    content.append(&desc);

    let countdown = gtk::Label::builder()
        .label("Starting cooldown…")
        .css_classes(["duration-big"])
        .build();
    let detail = gtk::Label::builder()
        .label("Waiting for the service…")
        .wrap(true)
        .css_classes(["muted-text"])
        .build();
    let timer_box = exit_cooldown_status_box();
    timer_box.append(&countdown);
    timer_box.append(&detail);
    content.append(&timer_box);

    let extend = gtk::Button::builder()
        .label("Extend 1 min")
        .halign(gtk::Align::Center)
        .visible(false)
        .build();
    extend.add_css_class("pill");
    content.append(&extend);

    let buttons = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .margin_top(6)
        .build();
    let keep = gtk::Button::builder().label("Keep Running").build();
    keep.add_css_class("pill");
    keep.add_css_class("suggested-action");
    let confirm = gtk::Button::builder()
        .label(&spec.confirm_label)
        .sensitive(false)
        .build();
    confirm.add_css_class("pill");
    if spec.destructive {
        confirm.add_css_class("destructive-action");
    }
    buttons.append(&keep);
    buttons.append(&confirm);
    content.append(&buttons);

    let dialog = dialog_shell(&spec.window_title, 420, &content);
    let completed = Rc::new(Cell::new(false));
    let canceled = Rc::new(Cell::new(false));
    let in_flight = Rc::new(Cell::new(false));
    let extend_in_flight = Rc::new(Cell::new(false));
    let already_armed = ctx.store.block(&id).is_some_and(|b| {
        b.exit_cooldown_until > 0.0 && b.exit_cooldown_action.is_none_or(|a| a == action)
    });
    let saw_cooldown = Rc::new(Cell::new(already_armed));

    ctx.record_announcement_state(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        ExitCooldownPhase::Starting.state_key(),
    );

    let refresh_ui: Rc<dyn Fn()> = {
        let (
            ctx,
            id,
            dialog,
            countdown,
            detail,
            confirm,
            extend,
            in_flight,
            extend_in_flight,
            saw_cooldown,
            confirm_label,
            ready_detail,
        ) = (
            ctx.clone(),
            id.clone(),
            dialog.clone(),
            countdown.clone(),
            detail.clone(),
            confirm.clone(),
            extend.clone(),
            in_flight.clone(),
            extend_in_flight.clone(),
            saw_cooldown.clone(),
            confirm_label.clone(),
            ready_detail.clone(),
        );
        Rc::new(move || {
            let Some(b) = ctx.store.block(&id) else {
                dialog.close();
                return;
            };
            if !b.active {
                dialog.close();
                return;
            }
            let matching_until = if b.exit_cooldown_until > 0.0
                && b.exit_cooldown_action.is_none_or(|a| a == action)
            {
                b.exit_cooldown_until
            } else {
                0.0
            };
            if matching_until > 0.0 {
                saw_cooldown.set(true);
            }
            let now = deepwork_core::now();
            let view = describe_exit_cooldown_for(
                matching_until,
                now,
                saw_cooldown.get(),
                confirm_label.as_str(),
                ready_detail.as_str(),
            );
            countdown.set_label(&view.countdown);
            detail.set_label(&view.detail);
            let busy = in_flight.get() || extend_in_flight.get();
            confirm.set_sensitive(view.can_stop && !busy);
            extend.set_visible(view.show_extend);
            extend.set_sensitive(view.show_extend && !busy);
            ctx.announce_change(
                EXIT_COOLDOWN_ANNOUNCE_KEY,
                view.phase.state_key(),
                view.announcement.as_deref(),
                view.priority,
            );
        })
    };

    refresh_ui();

    // Initiate the daemon cooldown on open when requested and not already armed.
    if spec.arm_on_open && !already_armed {
        let (ctx2, dialog2, completed2, refresh2, on_success2, op_rpc) = (
            ctx.clone(),
            dialog.clone(),
            completed.clone(),
            refresh_ui.clone(),
            on_success.clone(),
            op.clone(),
        );
        ctx.store.run_and_refresh(
            move |c| op_rpc(c),
            move |res| match res {
                Ok(()) => {
                    completed2.set(true);
                    dialog2.close();
                    on_success2();
                }
                Err(ClientError::Refused {
                    code: Some(ErrorCode::Cooldown),
                    ..
                }) => {
                    refresh2();
                }
                Err(e) => {
                    ctx2.toast(&crate::util::log_and_format_client_error(&e));
                    dialog2.close();
                }
            },
        );
    }

    let timer_id: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
    {
        let refresh = refresh_ui.clone();
        let source = gtk::glib::timeout_add_local(Duration::from_millis(250), move || {
            refresh();
            gtk::glib::ControlFlow::Continue
        });
        *timer_id.borrow_mut() = Some(source);
    }

    {
        let (ctx, id, extend_in_flight, in_flight, confirm, keep, refresh_ui) = (
            ctx.clone(),
            id.clone(),
            extend_in_flight.clone(),
            in_flight.clone(),
            confirm.clone(),
            keep.clone(),
            refresh_ui.clone(),
        );
        extend.connect_clicked(move |btn| {
            if in_flight.get() || extend_in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            extend_in_flight.set(true);
            btn.set_sensitive(false);
            confirm.set_sensitive(false);
            let (ctx2, id_rpc, extend_in_flight2, confirm2, keep2, refresh2) = (
                ctx.clone(),
                id.clone(),
                extend_in_flight.clone(),
                confirm.clone(),
                keep.clone(),
                refresh_ui.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| c.extend_exit(&id_rpc),
                move |res| {
                    extend_in_flight2.set(false);
                    match res {
                        Ok(()) => {
                            ctx2.record_announcement_state(
                                EXIT_COOLDOWN_ANNOUNCE_KEY,
                                ExitCooldownPhase::Ready.state_key(),
                            );
                            ctx2.announce(
                                "Ready window extended by 1 minute",
                                gtk::AccessibleAnnouncementPriority::Medium,
                            );
                            refresh2();
                        }
                        Err(e) => {
                            ctx2.toast(&crate::util::log_and_format_client_error(&e));
                            refresh2();
                        }
                    }
                    if !focus_guard.restore() && !focus_guard.restore_to(&confirm2) {
                        focus_guard.restore_to(&keep2);
                    }
                },
            );
        });
    }

    {
        let (ctx, id, dialog, canceled) =
            (ctx.clone(), id.clone(), dialog.clone(), canceled.clone());
        keep.connect_clicked(move |_| {
            canceled.set(true);
            let id = id.clone();
            ctx.store
                .run_and_refresh(move |c| c.cancel_exit(&id), |_| {});
            dialog.close();
        });
    }

    {
        let (ctx, dialog, completed, in_flight, extend_in_flight, extend, refresh_ui, keep) = (
            ctx.clone(),
            dialog.clone(),
            completed.clone(),
            in_flight.clone(),
            extend_in_flight.clone(),
            extend.clone(),
            refresh_ui.clone(),
            keep.clone(),
        );
        confirm.connect_clicked(move |btn| {
            if in_flight.get() || extend_in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            btn.set_sensitive(false);
            extend.set_sensitive(false);
            let (ctx2, dialog2, completed2, in_flight2, refresh2, keep2, on_success2, op_rpc) = (
                ctx.clone(),
                dialog.clone(),
                completed.clone(),
                in_flight.clone(),
                refresh_ui.clone(),
                keep.clone(),
                on_success.clone(),
                op.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| op_rpc(c),
                move |res| {
                    in_flight2.set(false);
                    match res {
                        Ok(()) => {
                            completed2.set(true);
                            dialog2.close();
                            on_success2();
                        }
                        Err(ClientError::Refused {
                            code: Some(ErrorCode::Cooldown),
                            ..
                        }) => {
                            refresh2();
                            if !focus_guard.restore() {
                                focus_guard.restore_to(&keep2);
                            }
                        }
                        Err(e) => {
                            ctx2.toast(&crate::util::log_and_format_client_error(&e));
                            refresh2();
                            if !focus_guard.restore() {
                                focus_guard.restore_to(&keep2);
                            }
                        }
                    }
                },
            );
        });
    }

    {
        let (ctx, id, timer_id, completed, canceled) = (
            ctx.clone(),
            id.clone(),
            timer_id.clone(),
            completed.clone(),
            canceled.clone(),
        );
        dialog.connect_closed(move |_| {
            ctx.clear_announcement_state(EXIT_COOLDOWN_ANNOUNCE_KEY);
            if let Some(src) = timer_id.borrow_mut().take() {
                src.remove();
            }
            if !completed.get() && !canceled.get() {
                let id = id.clone();
                ctx.store
                    .run_and_refresh(move |c| c.cancel_exit(&id), |_| {});
            }
        });
    }

    dialog.set_default_widget(Some(&keep));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&keep));
}

/// Find the `GtkText` inside an entry so we can intercept pastes.
fn block_paste(entry: &impl IsA<gtk::Widget>, on_paste: Rc<dyn Fn()>) {
    for_each_text_descendant(entry.upcast_ref(), &mut |text| {
        let on_paste = on_paste.clone();
        text.connect_paste_clipboard(move |t| {
            t.stop_signal_emission_by_name("paste-clipboard");
            on_paste();
        });
    });
}

pub fn unlock(ctx: &Rc<Ctx>, block: &BlockStatus) {
    unlock_then(ctx, block, UnlockScope::Session, Rc::new(|| {}));
}

/// Unlock a running block's session or its protected settings, the way its lock
/// type allows. `then` runs after a successful unlock.
pub fn unlock_then(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    let name = block.config.name.clone();
    let protected_only = scope == UnlockScope::Settings && block.protected && !block.active;
    let until = format_time(block.config.protect_until);
    match block.config.lock {
        LockKind::Strict | LockKind::Hardcore => explain(
            ctx,
            if block.config.lock == LockKind::Hardcore {
                "Hardcore lock"
            } else {
                "Strict lock"
            },
            &if protected_only {
                format!("“{name}” is strict, so its settings stay protected until {until}.")
            } else {
                format!("“{name}” can't be unlocked. It ends on its own when the time is up.")
            },
        ),
        LockKind::Restart => explain(
            ctx,
            "Unlocks after a restart",
            &if protected_only {
                format!(
                    "“{name}” stays protected until you restart your computer (or until {until})."
                )
            } else {
                format!(
                    "“{name}” unlocks after you restart your computer. Blocking stays on until then."
                )
            },
        ),
        LockKind::Random => unlock_random(ctx, block, scope, then),
        LockKind::Password => unlock_password(ctx, block, scope, then),
        LockKind::Cooldown => unlock_cooldown(ctx, block, scope, then),
        LockKind::None if block.protected => explain(
            ctx,
            "Settings are protected",
            &format!("“{name}” is protected until {until}."),
        ),
        LockKind::None => {}
    }
}

struct UnlockSubmit {
    ctx: Rc<Ctx>,
    dialog: adw::Dialog,
    input: gtk::Widget,
    error: FormError,
    go: gtk::Button,
    id: String,
    name: String,
    scope: UnlockScope,
    in_flight: Rc<Cell<bool>>,
    then: Rc<dyn Fn()>,
}

impl UnlockSubmit {
    fn run(&self, response: String, on_error: impl FnOnce(String, AsyncFocusGuard) + 'static) {
        if self.in_flight.get() {
            return;
        }
        let focus_guard = AsyncFocusGuard::capture_any(
            &[self.go.upcast_ref(), self.input.upcast_ref()],
            &self.input,
        );
        self.in_flight.set(true);
        self.go.set_sensitive(false);
        self.input.set_sensitive(false);
        let (ctx, dialog, error, id, name, scope, in_flight, then) = (
            self.ctx.clone(),
            self.dialog.clone(),
            self.error.clone(),
            self.id.clone(),
            self.name.clone(),
            self.scope,
            self.in_flight.clone(),
            self.then.clone(),
        );
        self.ctx.store.run_and_refresh(
            move |c| c.unlock(&id, &response, scope),
            move |res| match res {
                Ok(_) => {
                    in_flight.set(false);
                    error.clear();
                    dialog.close();
                    then();
                    after_unlock(&ctx, scope, &name);
                }
                Err(e) => {
                    let err_msg = crate::util::log_and_format_client_error(&e);
                    error.set(&err_msg);
                    on_error(err_msg, focus_guard);
                }
            },
        );
    }

    fn finish_error(&self) {
        self.in_flight.set(false);
        self.input.set_sensitive(true);
    }
}

fn unlock_random(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    let stack = gtk::Stack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();

    stack.add_named(&loading_view("Loading challenge…"), Some("loading"));

    let content = vbox(14);
    let instruction = gtk::Label::builder()
        .label("To unlock, type the characters below exactly as shown. Pasting is turned off.")
        .wrap(true)
        .xalign(0.0)
        .build();
    content.append(&instruction);
    let shown = gtk::Label::builder()
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::Char)
        .selectable(true)
        .xalign(0.0)
        .css_classes(["challenge"])
        .build();
    // Line breaks must not add hyphens that look like part of the text.
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
    shown.set_attributes(Some(&attrs));
    content.append(&shown);
    let entry = gtk::Entry::builder().placeholder_text("Type here…").build();
    a11y::set_label(&entry, "Challenge text");
    entry.add_css_class("monospace");
    let entry_error = FormError::new(&entry);
    const PASTE_DISABLED_MSG: &str = "Pasting is disabled. Type one character at a time.";
    {
        let entry_ref = entry.clone();
        let entry_error = entry_error.clone();
        block_paste(
            &entry,
            Rc::new(move || {
                entry_ref.error_bell();
                entry_error.set(PASTE_DISABLED_MSG);
            }),
        );
    }
    content.append(&entry);
    content.append(entry_error.widget());
    let progress = gtk::Label::builder()
        .xalign(1.0)
        .css_classes(["muted-text", "numeric", "caption"])
        .build();
    content.append(&progress);
    a11y::set_described_by(
        &entry,
        &[
            instruction.upcast_ref(),
            shown.upcast_ref(),
            progress.upcast_ref(),
        ],
    );
    let go = big_button("Unlock", "destructive-action");
    go.set_sensitive(false);
    content.append(&go);
    stack.add_named(&content, Some("challenge"));
    stack.set_visible_child_name("loading");

    let dialog = dialog_shell("Unlock", 520, &stack);
    dialog.present(Some(&ctx.window));

    let id_rpc = block.id.clone();
    let id = block.id.clone();
    let name = block.config.name.clone();
    let ctx2 = ctx.clone();
    ctx.act(
        move |c| c.unlock_challenge(&id_rpc, scope),
        move |res| {
            let Some(challenge) = res else {
                dialog.close();
                return;
            };
            let current_challenge = Rc::new(RefCell::new(challenge));
            shown.set_label(&current_challenge.borrow());
            progress.set_label(&format!(
                "0 / {} correct",
                current_challenge.borrow().chars().count()
            ));
            let last = Rc::new(RefCell::new(String::new()));
            let guard = Rc::new(Cell::new(false));
            let in_flight = Rc::new(Cell::new(false));
            {
                let (current_challenge, go, progress, last, guard, in_flight, entry_error) = (
                    current_challenge.clone(),
                    go.clone(),
                    progress.clone(),
                    last.clone(),
                    guard.clone(),
                    in_flight.clone(),
                    entry_error.clone(),
                );
                entry.connect_changed(move |e| {
                    if guard.get() {
                        return;
                    }
                    let text = e.text().to_string();
                    // Typing adds one character at a time; anything bigger is a paste or drop.
                    if text.chars().count() > last.borrow().chars().count() + 1 {
                        guard.set(true);
                        e.set_text(&last.borrow());
                        e.set_position(-1);
                        guard.set(false);
                        e.error_bell();
                        entry_error.set(PASTE_DISABLED_MSG);
                        return;
                    }
                    *last.borrow_mut() = text.clone();
                    let challenge = current_challenge.borrow();
                    let correct = challenge
                        .chars()
                        .zip(text.chars())
                        .take_while(|(a, b)| a == b)
                        .count();
                    progress.set_label(&format!(
                        "{correct} / {} correct",
                        challenge.chars().count()
                    ));
                    if text.chars().count() > correct {
                        let msg = format!(
                            "Character {} doesn't match the challenge text.",
                            correct + 1
                        );
                        if !entry_error.is_showing(&msg) {
                            entry_error.set(&msg);
                        }
                    } else {
                        entry_error.clear();
                    }
                    go.set_sensitive(!in_flight.get() && text.as_str() == challenge.as_str());
                });
            }
            let submitter = Rc::new(UnlockSubmit {
                ctx: ctx2.clone(),
                dialog: dialog.clone(),
                input: entry.clone().upcast(),
                error: entry_error.clone(),
                go: go.clone(),
                id: id.clone(),
                name: name.clone(),
                scope,
                in_flight,
                then: then.clone(),
            });
            let submit: Rc<dyn Fn()> = {
                let (submitter, shown, entry, progress, current_challenge, last, guard) = (
                    submitter,
                    shown.clone(),
                    entry.clone(),
                    progress.clone(),
                    current_challenge.clone(),
                    last.clone(),
                    guard.clone(),
                );
                Rc::new(move || {
                    let response = entry.text().to_string();
                    let (submitter2, shown, entry, progress, current_challenge, last, guard) = (
                        submitter.clone(),
                        shown.clone(),
                        entry.clone(),
                        progress.clone(),
                        current_challenge.clone(),
                        last.clone(),
                        guard.clone(),
                    );
                    submitter.run(response, move |err_msg, focus_guard| {
                        let ctx = submitter2.ctx.clone();
                        let id_refresh = submitter2.id.clone();
                        let scope = submitter2.scope;
                        ctx.store.run_and_refresh(
                            move |c| c.unlock_challenge(&id_refresh, scope),
                            move |refresh_res| {
                                if let Ok(next_challenge) = refresh_res {
                                    *current_challenge.borrow_mut() = next_challenge.clone();
                                    shown.set_label(&next_challenge);
                                    guard.set(true);
                                    last.borrow_mut().clear();
                                    entry.set_text("");
                                    guard.set(false);
                                    progress.set_label(&format!(
                                        "0 / {} correct",
                                        next_challenge.chars().count()
                                    ));
                                    submitter2.go.set_sensitive(false);
                                } else {
                                    submitter2.go.set_sensitive(
                                        entry.text().as_str()
                                            == current_challenge.borrow().as_str(),
                                    );
                                }
                                submitter2.finish_error();
                                submitter2.error.set(&err_msg);
                                focus_guard.restore();
                            },
                        );
                    });
                })
            };
            {
                let submit = submit.clone();
                go.connect_clicked(move |_| submit());
            }
            {
                let go = go.clone();
                entry.connect_activate(move |_| {
                    if go.is_sensitive() {
                        submit();
                    }
                });
            }
            stack.set_visible_child_name("challenge");
            entry.grab_focus();
        },
    );
}

fn unlock_password(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    let content = vbox(14);
    content.append(
        &gtk::Label::builder()
            .label(format!(
                "“{}” is protected by a password. Ask the person who set it.",
                block.config.name
            ))
            .wrap(true)
            .xalign(0.0)
            .build(),
    );
    let pw = adw::PasswordEntryRow::builder().title("Password").build();
    let pw_error = FormError::new(&pw);
    pw_error.clear_on_changed(&pw);
    let group = adw::PreferencesGroup::new();
    group.add(&pw);
    group.add(pw_error.widget());
    content.append(&group);
    let go = big_button("Unlock", "destructive-action");
    content.append(&go);
    let dialog = dialog_shell("Unlock", 420, &content);
    let submitter = Rc::new(UnlockSubmit {
        ctx: ctx.clone(),
        dialog: dialog.clone(),
        input: pw.clone().upcast(),
        error: pw_error,
        go: go.clone(),
        id: block.id.clone(),
        name: block.config.name.clone(),
        scope,
        in_flight: Rc::new(Cell::new(false)),
        then,
    });
    let submit: Rc<dyn Fn()> = {
        let (submitter, pw) = (submitter, pw.clone());
        Rc::new(move || {
            let text = pw.text().to_string();
            let submitter2 = submitter.clone();
            submitter.run(text, move |_, focus_guard| {
                submitter2.finish_error();
                submitter2.go.set_sensitive(true);
                focus_guard.restore();
            });
        })
    };
    {
        let submit = submit.clone();
        go.connect_clicked(move |_| submit());
    }
    pw.connect_entry_activated(move |_| submit());
    present_dialog_with_focus(&dialog, &ctx.window, Some(&pw));
}

fn unlock_cooldown(ctx: &Rc<Ctx>, block: &BlockStatus, scope: UnlockScope, then: Rc<dyn Fn()>) {
    let content = vbox(14);
    let status_label = gtk::Label::builder().wrap(true).xalign(0.0).build();
    let timer_label = gtk::Label::builder()
        .css_classes(["duration-big", "numeric"])
        .halign(gtk::Align::Center)
        .build();
    let detail_label = gtk::Label::builder()
        .css_classes(["muted-text"])
        .wrap(true)
        .halign(gtk::Align::Center)
        .build();
    let primary_btn = big_button("Start Cooldown", "destructive-action");
    let cancel_btn = big_button("Cancel Cooldown", "flat");

    content.append(&status_label);
    content.append(&timer_label);
    content.append(&detail_label);
    content.append(&primary_btn);
    content.append(&cancel_btn);

    let dialog = dialog_shell("Cooldown unlock", 460, &content);
    let in_flight = Rc::new(Cell::new(false));
    let id = block.id.clone();
    let fallback_block = block.clone();

    let refresh: Rc<dyn Fn()> = {
        let (
            ctx,
            dialog,
            id,
            fallback_block,
            status_label,
            timer_label,
            detail_label,
            primary_btn,
            cancel_btn,
            in_flight,
        ) = (
            ctx.clone(),
            dialog.clone(),
            id.clone(),
            fallback_block.clone(),
            status_label.clone(),
            timer_label.clone(),
            detail_label.clone(),
            primary_btn.clone(),
            cancel_btn.clone(),
            in_flight.clone(),
        );
        Rc::new(move || {
            let b = ctx
                .store
                .block(&id)
                .unwrap_or_else(|| fallback_block.clone());
            let still_locked = match scope {
                UnlockScope::Session => b.session_locked,
                UnlockScope::Settings => b.settings_locked,
            };
            if !still_locked {
                dialog.close();
                return;
            }
            let now = deepwork_core::now();
            let name = &b.config.name;
            let busy = in_flight.get();
            if b.cooldown_claim_until > now {
                let claim_until = b.cooldown_claim_until;
                status_label.set_label(&format!(
                    "The cooldown for “{name}” has finished. Confirm now to unlock, or cancel to stay focused."
                ));
                timer_label.set_label(&format_clock(claim_until - now));
                timer_label.set_visible(true);
                detail_label.set_label(&format!(
                    "Claim window ends at {}",
                    format_time(claim_until)
                ));
                detail_label.set_visible(true);
                primary_btn.set_label("Confirm Unlock");
                primary_btn.set_visible(true);
                primary_btn.set_sensitive(!busy);
                cancel_btn.set_visible(true);
                cancel_btn.set_sensitive(!busy);
            } else if b.cooldown_unlock_at > now {
                let unlock_at = b.cooldown_unlock_at;
                status_label.set_label(&format!(
                    "Blocking stays active while the cooldown counts down for “{name}”. When it finishes, you will have 5 minutes to confirm the unlock."
                ));
                timer_label.set_label(&format_clock(unlock_at - now));
                timer_label.set_visible(true);
                detail_label.set_label(&format!("Ready to unlock at {}", format_time(unlock_at)));
                detail_label.set_visible(true);
                primary_btn.set_visible(false);
                cancel_btn.set_visible(true);
                cancel_btn.set_sensitive(!busy);
            } else {
                status_label.set_label(&format!(
                    "To unlock “{name}”, start a {}-minute cooldown. Full blocking stays active until the timer finishes, then you must confirm within 5 minutes.",
                    b.config.cooldown_minutes
                ));
                timer_label.set_visible(false);
                detail_label.set_label(&format!(
                    "Would be ready at {}",
                    format_time(now + b.config.cooldown_minutes as f64 * 60.0)
                ));
                detail_label.set_visible(true);
                primary_btn.set_label("Start Cooldown");
                primary_btn.set_visible(true);
                primary_btn.set_sensitive(!busy);
                cancel_btn.set_visible(false);
            }
        })
    };

    refresh();

    let timer_id: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
    {
        let refresh = refresh.clone();
        let id = gtk::glib::timeout_add_local(Duration::from_secs(1), move || {
            refresh();
            gtk::glib::ControlFlow::Continue
        });
        *timer_id.borrow_mut() = Some(id);
    }
    {
        let timer_id = timer_id.clone();
        dialog.connect_closed(move |_| {
            if let Some(id) = timer_id.borrow_mut().take() {
                id.remove();
            }
        });
    }

    {
        let (ctx, dialog, id, name, in_flight, refresh, then, cancel_btn) = (
            ctx.clone(),
            dialog.clone(),
            block.id.clone(),
            block.config.name.clone(),
            in_flight.clone(),
            refresh.clone(),
            then.clone(),
            cancel_btn.clone(),
        );
        primary_btn.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            refresh();
            let now = deepwork_core::now();
            let in_claim = ctx
                .store
                .block(&id)
                .is_some_and(|b| b.cooldown_claim_until > now);
            if in_claim {
                let (ctx2, dialog, id_rpc, name, in_flight, refresh, then, cancel_btn) = (
                    ctx.clone(),
                    dialog.clone(),
                    id.clone(),
                    name.clone(),
                    in_flight.clone(),
                    refresh.clone(),
                    then.clone(),
                    cancel_btn.clone(),
                );
                ctx.store.run_and_refresh(
                    move |c| c.unlock(&id_rpc, "", scope),
                    move |res| {
                        in_flight.set(false);
                        match res {
                            Ok(_) => {
                                dialog.close();
                                then();
                                after_unlock(&ctx2, scope, &name);
                            }
                            Err(e) => {
                                ctx2.toast(&e.to_string());
                                refresh();
                                if !focus_guard.restore() {
                                    focus_guard.restore_to(&cancel_btn);
                                }
                            }
                        }
                    },
                );
            } else {
                let (id_rpc, in_flight, refresh, cancel_btn) = (
                    id.clone(),
                    in_flight.clone(),
                    refresh.clone(),
                    cancel_btn.clone(),
                );
                ctx.act(
                    move |c| c.request_cooldown_unlock(&id_rpc),
                    move |_| {
                        in_flight.set(false);
                        refresh();
                        if !focus_guard.restore() {
                            focus_guard.restore_to(&cancel_btn);
                        }
                    },
                );
            }
        });
    }

    {
        let (ctx, dialog, id, in_flight, refresh) = (
            ctx.clone(),
            dialog.clone(),
            block.id.clone(),
            in_flight.clone(),
            refresh.clone(),
        );
        cancel_btn.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(btn);
            in_flight.set(true);
            refresh();
            let (ctx2, dialog, id_rpc, in_flight, refresh) = (
                ctx.clone(),
                dialog.clone(),
                id.clone(),
                in_flight.clone(),
                refresh.clone(),
            );
            ctx.act(
                move |c| c.cancel_cooldown_unlock(&id_rpc),
                move |res| {
                    in_flight.set(false);
                    if res.is_some() {
                        ctx2.toast("Cooldown canceled");
                        dialog.close();
                    } else {
                        refresh();
                        focus_guard.restore();
                    }
                },
            );
        });
    }

    let initial = if primary_btn.is_visible() {
        &primary_btn
    } else {
        &cancel_btn
    };
    present_dialog_with_focus(&dialog, &ctx.window, Some(initial));
}

// --------------------------------------------------------------------------- break

pub fn take_break(ctx: &Rc<Ctx>, block: &BlockStatus) {
    let now = deepwork_core::now();
    if block.break_cooldown_until > now {
        return explain(
            ctx,
            "Break cooldown",
            &format!(
                "Wait {} before taking another break from “{}”.",
                format_duration(block.break_cooldown_until - now),
                block.config.name
            ),
        );
    }
    let left_min = (block.allowance_left / 60.0).floor() as u32;
    if left_min == 0 {
        return explain(
            ctx,
            "No breaks left",
            "You've used today's break allowance for this block. It resets tomorrow.",
        );
    }
    let content = vbox(14);
    let availability = if block.config.lock == LockKind::Hardcore {
        "Websites and apps it blocks are available during the break, while Hardcore VPN tunnel blocking stays active."
    } else {
        "Everything it blocks is available during the break."
    };
    content.append(
        &gtk::Label::builder()
            .label(format!(
                "You have {} of break time left today for “{}”. {availability} Each break uses at least 1 minute of allowance.",
                format_duration(block.allowance_left),
                block.config.name
            ))
            .wrap(true)
            .xalign(0.0)
            .build(),
    );
    let mins = adw::SpinRow::with_range(1.0, left_min as f64, 1.0);
    mins.set_title("Break length (minutes)");
    mins.set_value(left_min.min(5) as f64);
    let group = adw::PreferencesGroup::new();
    group.add(&mins);
    content.append(&group);
    let go = big_button("Start Break", "suggested-action");
    content.append(&go);
    let dialog = dialog_shell("Take a break", 420, &content);
    bind_spin_activate(&mins, &go);
    dialog.set_default_widget(Some(&go));
    let (ctx2, d2, id, name, mins2) = (
        ctx.clone(),
        dialog.clone(),
        block.id.clone(),
        block.config.name.clone(),
        mins.clone(),
    );
    go.connect_clicked(move |btn| {
        let focus_guard = if crate::util::has_focus_within(&mins2) {
            AsyncFocusGuard::capture(&mins2)
        } else {
            AsyncFocusGuard::capture(btn)
        };
        btn.set_sensitive(false);
        mins2.set_sensitive(false);
        let m = mins2.value() as u32;
        let (ctx3, btn, mins2, d2, id_rpc, id_cd, name_cd) = (
            ctx2.clone(),
            btn.clone(),
            mins2.clone(),
            d2.clone(),
            id.clone(),
            id.clone(),
            name.clone(),
        );
        ctx2.store.run_and_refresh(
            move |c| c.take_break(&id_rpc, m),
            move |res| match res {
                Ok(()) => {
                    d2.close();
                }
                Err(ClientError::Refused {
                    code: Some(ErrorCode::Cooldown),
                    ..
                }) => {
                    d2.close();
                    let id_op = id_cd.clone();
                    let ctx_done = ctx3.clone();
                    let name_done = name_cd.clone();
                    confirm_action_with_cooldown(
                        &ctx3,
                        id_cd,
                        CooldownDialogSpec {
                            action: ExitCooldownAction::Break,
                            window_title: "Take a break".into(),
                            heading: format!("Start a break from “{name_cd}”?"),
                            description: "Taking a break from an active block requires a short \
                                          cooldown to help you stick with your focus session. You \
                                          can cancel at any time to keep it running."
                                .into(),
                            confirm_label: "Start Break".into(),
                            ready_detail:
                                "You can now start your break, or keep the block running.".into(),
                            destructive: true,
                            arm_on_open: false,
                        },
                        Arc::new(move |c| c.take_break(&id_op, m)),
                        move || ctx_done.toast(&format!("Break started for “{name_done}”")),
                    );
                }
                Err(e) => {
                    ctx3.toast(&crate::util::log_and_format_client_error(&e));
                    btn.set_sensitive(true);
                    mins2.set_sensitive(true);
                    focus_guard.restore();
                }
            },
        );
    });
    present_dialog_with_focus(&dialog, &ctx.window, Some(&mins));
}

// --------------------------------------------------------------------------- app chooser

fn app_haystacks(entries: &[AppEntry], mode: AppMode) -> Rc<Vec<String>> {
    let linux_allow = cfg!(target_os = "linux") && mode == AppMode::Allow;
    Rc::new(
        entries
            .iter()
            .map(|e| {
                if linux_allow {
                    format!(
                        "{} {} {}",
                        e.name,
                        e.allow_path.as_deref().unwrap_or(""),
                        e.detail
                    )
                    .to_lowercase()
                } else {
                    format!("{} {}", e.name, e.detail).to_lowercase()
                }
            })
            .collect(),
    )
}

fn app_list(
    entries: &[AppEntry],
    names: Rc<Vec<String>>,
    mode: AppMode,
    on_pick: Rc<dyn Fn(&AppEntry)>,
    search: &gtk::SearchEntry,
) -> gtk::Widget {
    let linux_allow = cfg!(target_os = "linux") && mode == AppMode::Allow;
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    list.add_css_class("boxed-list");
    for e in entries {
        let (subtitle, compatible) = if linux_allow {
            match &e.allow_path {
                Some(path) => (glib_escape(path), true),
                None => (
                    glib_escape("Requires a root-owned system executable for allow-only mode"),
                    false,
                ),
            }
        } else {
            (glib_escape(&e.detail), true)
        };
        let row = adw::ActionRow::builder()
            .title(glib_escape(&e.name))
            .subtitle(subtitle)
            .activatable(compatible)
            .build();
        row.add_prefix(&decorative_gicon(
            e.icon().as_ref(),
            "application-x-executable-symbolic",
            32,
        ));
        if compatible {
            row.add_suffix(&decorative_icon("list-add-symbolic"));
            let (e, f) = (e.clone(), on_pick.clone());
            row.connect_activated(move |_| f(&e));
        } else {
            row.set_sensitive(false);
        }
        list.append(&row);
    }
    if entries.is_empty() {
        list.set_placeholder(Some(
            &gtk::Label::builder()
                .label("Nothing here")
                .margin_top(24)
                .margin_bottom(24)
                .css_classes(["muted-text"])
                .build(),
        ));
    }
    let query = Rc::new(RefCell::new(search.text().to_lowercase()));
    {
        let (q, names) = (query.clone(), names.clone());
        list.set_filter_func(move |row| {
            let q = q.borrow();
            q.is_empty()
                || names
                    .get(row.index() as usize)
                    .is_some_and(|n| n.contains(q.as_str()))
        });
    }
    {
        let list = list.clone();
        search.connect_search_changed(move |s| {
            *query.borrow_mut() = s.text().to_lowercase();
            list.invalidate_filter();
        });
    }
    let clamp = adw::Clamp::builder()
        .child(&list)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    gtk::ScrolledWindow::builder()
        .child(&clamp)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
        .upcast()
}

fn loading_view(label: &str) -> gtk::Widget {
    let content = vbox(12);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);
    content.set_vexpand(true);
    let spinner = adw::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .halign(gtk::Align::Center)
        .build();
    content.append(&spinner);
    content.append(
        &gtk::Label::builder()
            .label(label)
            .css_classes(["muted-text"])
            .build(),
    );
    content.upcast()
}

fn populate_app_bin(
    bin: &adw::Bin,
    names: &Rc<RefCell<Option<Rc<Vec<String>>>>>,
    entries: &[AppEntry],
    mode: AppMode,
    pick: Rc<dyn Fn(&AppEntry)>,
    search: &gtk::SearchEntry,
) {
    let haystacks = app_haystacks(entries, mode);
    *names.borrow_mut() = Some(haystacks.clone());
    bin.set_child(Some(&app_list(entries, haystacks, mode, pick, search)));
}

fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

pub fn choose_app(
    ctx: &Rc<Ctx>,
    installed: &[AppEntry],
    mode: AppMode,
    on_pick: impl Fn(&AppEntry) + 'static,
) {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search apps")
        .hexpand(true)
        .build();
    a11y::set_label(&search, "Search apps");
    let stack = adw::ViewStack::new();
    let dialog = adw::Dialog::builder()
        .title("Choose an app")
        .content_width(520)
        .content_height(640)
        .build();
    let pick: Rc<dyn Fn(&AppEntry)> = {
        let dialog = dialog.clone();
        Rc::new(move |e: &AppEntry| {
            on_pick(e);
            dialog.close();
        })
    };
    let installed_names: Rc<RefCell<Option<Rc<Vec<String>>>>> = Rc::default();
    let running_names: Rc<RefCell<Option<Rc<Vec<String>>>>> = Rc::default();
    let debounce: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
    let schedule_announce = {
        let (ctx, search, stack, installed_names, running_names, debounce) = (
            ctx.clone(),
            search.clone(),
            stack.clone(),
            installed_names.clone(),
            running_names.clone(),
            debounce.clone(),
        );
        move || {
            if let Some(id) = debounce.borrow_mut().take() {
                id.remove();
            }
            let (ctx, search, stack, installed_names, running_names, debounce_cb) = (
                ctx.clone(),
                search.clone(),
                stack.clone(),
                installed_names.clone(),
                running_names.clone(),
                debounce.clone(),
            );
            let id = gtk::glib::timeout_add_local_once(DEBOUNCE, move || {
                debounce_cb.borrow_mut().take();
                let query = search.text();
                let (haystacks, tab_label) = match stack.visible_child_name().as_deref() {
                    Some("running") => (running_names.borrow().clone(), "running"),
                    _ => (installed_names.borrow().clone(), "installed"),
                };
                let Some(haystacks) = haystacks else {
                    return;
                };
                let count = count_search_matches(&haystacks, query.as_str());
                let msg = format_search_announcement(count, tab_label);
                ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
            });
            *debounce.borrow_mut() = Some(id);
        }
    };

    let installed_cached = !installed.is_empty() || apps::is_installed_cached();
    let installed_bin = adw::Bin::builder().vexpand(true).build();
    if installed_cached {
        populate_app_bin(
            &installed_bin,
            &installed_names,
            installed,
            mode,
            pick.clone(),
            &search,
        );
    } else {
        installed_bin.set_child(Some(&loading_view("Loading installed apps…")));
    }
    let running_bin = adw::Bin::builder()
        .vexpand(true)
        .child(&loading_view("Loading running apps…"))
        .build();
    stack.add_titled_with_icon(
        &installed_bin,
        Some("installed"),
        "Installed",
        "view-app-grid-symbolic",
    );
    stack.add_titled_with_icon(
        &running_bin,
        Some("running"),
        "Running",
        "media-playback-start-symbolic",
    );

    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        // Picker opened before startup preloading finished: load both off the UI thread.
        let scanned_installed = (!installed_cached).then(apps::scan_installed);
        let scanned_running = apps::scan_running();
        let _ = tx.send_blocking((scanned_installed, scanned_running));
    });
    {
        let cached_installed = installed_cached.then(|| installed.to_vec());
        let dialog_weak = dialog.downgrade();
        let installed_weak = installed_bin.downgrade();
        let running_weak = running_bin.downgrade();
        let search_weak = search.downgrade();
        let stack_weak = stack.downgrade();
        let installed_names = installed_names.clone();
        let running_names = running_names.clone();
        let schedule_announce = schedule_announce.clone();
        gtk::glib::spawn_future_local(async move {
            let Ok((scanned_installed, scanned_running)) = rx.recv().await else {
                return;
            };
            if dialog_weak.upgrade().is_none() {
                return;
            }
            let (Some(running_bin), Some(search)) = (running_weak.upgrade(), search_weak.upgrade())
            else {
                return;
            };
            let resolved_installed = match scanned_installed {
                Some(scanned) => {
                    let Some(installed_bin) = installed_weak.upgrade() else {
                        return;
                    };
                    let resolved = apps::resolve_installed(scanned);
                    populate_app_bin(
                        &installed_bin,
                        &installed_names,
                        &resolved,
                        mode,
                        pick.clone(),
                        &search,
                    );
                    resolved
                }
                None => cached_installed.unwrap_or_default(),
            };
            let resolved_running = apps::resolve_running(scanned_running, &resolved_installed);
            populate_app_bin(
                &running_bin,
                &running_names,
                &resolved_running,
                mode,
                pick,
                &search,
            );
            if !search.text().is_empty()
                && (!installed_cached
                    || stack_weak
                        .upgrade()
                        .and_then(|s| s.visible_child_name())
                        .as_deref()
                        == Some("running"))
            {
                schedule_announce();
            }
        });
    }
    {
        let schedule_announce = schedule_announce.clone();
        search.connect_search_changed(move |_| schedule_announce());
    }
    {
        let (search, schedule_announce) = (search.clone(), schedule_announce);
        stack.connect_visible_child_name_notify(move |_| {
            if !search.text().is_empty() {
                schedule_announce();
            }
        });
    }
    {
        let debounce = debounce.clone();
        dialog.connect_closed(move |_| {
            if let Some(id) = debounce.borrow_mut().take() {
                id.remove();
            }
        });
    }

    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    let search_box = gtk::Box::builder()
        .margin_start(12)
        .margin_end(12)
        .margin_top(6)
        .build();
    search_box.append(&search);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.add_top_bar(&search_box);
    tv.set_content(Some(&stack));
    dialog.set_child(Some(&tv));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&search));
}

// --------------------------------------------------------------------------- filter lists

/// Pick built-in filter lists. `fixed` ones are shown checked and can't be
/// unchecked (the block is locked).
pub fn choose_lists(
    ctx: &Rc<Ctx>,
    selected: Vec<String>,
    fixed: Vec<String>,
    on_change: impl Fn(Vec<String>) + 'static,
) {
    use deepwork_core::lists::LISTS;
    let chosen: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(selected));
    let on_change = Rc::new(on_change);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    list.add_css_class("boxed-list");
    for l in LISTS {
        let row = adw::ActionRow::builder()
            .title(glib_escape(l.name))
            .subtitle(glib_escape(&format!(
                "{} · {}",
                l.description,
                crate::util::list_summary(l)
            )))
            .activatable(true)
            .build();
        row.add_prefix(&decorative_icon(l.icon));
        let check = gtk::CheckButton::builder()
            .active(chosen.borrow().iter().any(|c| c == l.id))
            .valign(gtk::Align::Center)
            .build();
        if fixed.iter().any(|f| f == l.id) {
            check.set_sensitive(false);
            row.set_tooltip_text(Some("The block is locked, so this list can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        let (chosen, on_change, id) = (chosen.clone(), on_change.clone(), l.id);
        check.connect_toggled(move |c| {
            let mut set: Vec<String> = chosen.borrow().clone();
            set.retain(|x| x != id);
            if c.is_active() {
                set.push(id.to_string());
            }
            // Keep the built-in order.
            let ordered: Vec<String> = LISTS
                .iter()
                .filter(|l| set.iter().any(|s| s == l.id))
                .map(|l| l.id.to_string())
                .collect();
            *chosen.borrow_mut() = ordered.clone();
            on_change(ordered);
        });
        list.append(&row);
    }
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(
        &gtk::Label::builder()
            .label("Everything in a list is blocked along with the block's own websites and apps. Lists are updated with new versions of DeepWork.")
            .wrap(true)
            .xalign(0.0)
            .css_classes(["muted-text"])
            .build(),
    );
    content.append(&list);
    let clamp = adw::Clamp::builder().child(&content).build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let dialog = dialog_shell("Filter lists", 560, &scroller);
    dialog.set_content_height(680);
    let first_row = list.row_at_index(0);
    present_dialog_with_focus(&dialog, &ctx.window, first_row.as_ref());
}

/// Show what DeepWork can't stop on this operating system.
pub fn blocking_limits(parent: Option<&impl IsA<gtk::Widget>>) {
    let content = vbox(12);
    content.append(&crate::pages::settings::limits_group(Some(
        "What can still get through",
    )));
    let scroller = gtk::ScrolledWindow::builder()
        .child(&content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .build();
    let dialog = dialog_shell("Blocking limits", 480, &scroller);
    dialog.present(parent);
}

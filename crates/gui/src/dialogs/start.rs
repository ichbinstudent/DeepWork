use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{format_duration, format_time};

use super::{DEBOUNCE, big_button, bind_spin_activate, dialog_shell, vbox};
use crate::a11y;
use crate::announce::format_duration_announcement;
use crate::util::{AsyncFocusGuard, WrapToggleGroup, decorative_icon, present_dialog_with_focus};
use crate::window::Ctx;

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

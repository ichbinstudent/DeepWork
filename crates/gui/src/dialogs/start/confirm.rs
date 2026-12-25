//! Strict/Hardcore start and schedule confirmations and lock-summary descriptors.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{format_duration, format_time};

use crate::util::{decorative_icon, glib_escape, present_alert_dialog_with_focus};
use crate::window::Ctx;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StrictStartConfirmation {
    pub heading: String,
    pub body: String,
    pub confirm_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SessionLockSummary {
    pub title: &'static str,
    pub subtitle: String,
    pub icon_name: &'static str,
}

/// Build the consolidated confirmation alert copy when starting or extending one
/// or more blocks where at least one uses a Strict or Hardcore lock.
pub(crate) fn build_strict_start_confirmation(
    blocks: &[&BlockStatus],
    minutes: u32,
    extending: bool,
    now: f64,
) -> Option<StrictStartConfirmation> {
    let locked: Vec<&BlockStatus> = blocks
        .iter()
        .copied()
        .filter(|b| b.config.lock.is_strict())
        .collect();
    if locked.is_empty() {
        return None;
    }
    let duration = format_duration(minutes as f64 * 60.0);
    if blocks.len() == 1 {
        let block = locked[0];
        let end = (now + minutes as f64 * 60.0).max(block.window_end.unwrap_or(0.0));
        let until = format_time(end);
        let is_hardcore = block.config.lock == LockKind::Hardcore;
        let heading = match (extending, is_hardcore) {
            (true, true) => "Extend hardcore block?",
            (true, false) => "Extend strict block?",
            (false, true) => "Start hardcore block?",
            (false, false) => "Start strict block?",
        }
        .to_string();
        let body = if extending {
            format!(
                "“{}” uses {} lock and will stay locked for {duration}, until {until}.\n\n\
                 Time added to a running strict block cannot be taken away.",
                block.config.name,
                block.config.lock.label(),
            )
        } else {
            format!(
                "“{}” uses {} lock and will stay locked for {duration}, until {until}.\n\n{}\n\n\
                 You will have 60 seconds after starting to undo it before the lock activates.",
                block.config.name,
                block.config.lock.label(),
                block.config.lock.description(),
            )
        };
        let confirm_label = if extending { "Add Time" } else { "Start Block" }.to_string();
        return Some(StrictStartConfirmation {
            heading,
            body,
            confirm_label,
        });
    }

    let has_hardcore = locked.iter().any(|b| b.config.lock == LockKind::Hardcore);
    let end = locked.iter().fold(now + minutes as f64 * 60.0, |acc, b| {
        acc.max(b.window_end.unwrap_or(0.0))
    });
    let until = format_time(end);
    let heading = match (locked.len() > 1, has_hardcore) {
        (true, true) => "Start session with hardcore blocks?",
        (true, false) => "Start session with strict blocks?",
        (false, true) => "Start session with hardcore block?",
        (false, false) => "Start session with strict block?",
    }
    .to_string();
    let list_lines: Vec<String> = locked
        .iter()
        .map(|b| format!("• “{}” ({})", b.config.name, b.config.lock.label()))
        .collect();
    let detail = if has_hardcore {
        LockKind::Hardcore.description()
    } else {
        LockKind::Strict.description()
    };
    let intro = if locked.len() == 1 {
        format!(
            "This session includes a locked block that will stay locked for {duration}, until {until}:"
        )
    } else {
        format!(
            "This session includes {} locked blocks that will stay locked for {duration}, until {until}:",
            locked.len()
        )
    };
    let body = format!(
        "{intro}\n\n{}\n\n{detail}\n\n\
         You will have 60 seconds after starting to undo before the lock activates.",
        list_lines.join("\n"),
    );
    Some(StrictStartConfirmation {
        heading,
        body,
        confirm_label: "Start Session".to_string(),
    })
}

/// Ask for explicit confirmation showing the exact unlock timestamp and
/// equivalent duration before starting or extending one or more blocks that
/// include Strict or Hardcore locks.
pub fn confirm_strict_start_blocks(
    ctx: &Rc<Ctx>,
    blocks: &[&BlockStatus],
    minutes: u32,
    extending: bool,
    on_confirm: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    let Some(spec) =
        build_strict_start_confirmation(blocks, minutes, extending, deepwork_core::now())
    else {
        on_confirm();
        return;
    };
    let d = adw::AlertDialog::new(Some(&spec.heading), Some(&spec.body));
    d.add_response("cancel", "Cancel");
    d.add_response("confirm", &spec.confirm_label);
    d.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    present_alert_dialog_with_focus(&d, &ctx.window, &[], move |resp| {
        if resp == "confirm" {
            on_confirm();
        } else {
            on_cancel();
        }
    });
}

/// Ask for explicit confirmation showing the exact unlock timestamp and
/// equivalent duration before starting or extending a Strict or Hardcore block.
pub fn confirm_strict_start(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    minutes: u32,
    extending: bool,
    on_confirm: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    confirm_strict_start_blocks(ctx, &[block], minutes, extending, on_confirm, on_cancel);
}

/// Ask for explicit confirmation showing the exact scheduled window and
/// equivalent duration before scheduling a Strict or Hardcore one-off session.
pub fn confirm_strict_schedule(
    ctx: &Rc<Ctx>,
    block: &BlockStatus,
    start_ts: f64,
    end_ts: f64,
    on_confirm: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    let start = format_time(start_ts);
    let end = format_time(end_ts);
    let duration = format_duration((end_ts - start_ts).max(0.0));
    let is_hardcore = block.config.lock == LockKind::Hardcore;
    let heading = if is_hardcore {
        "Schedule hardcore block?"
    } else {
        "Schedule strict block?"
    };
    let body = format!(
        "“{}” uses {} lock and will run for {duration}, from {start} to {end}.\n\n{}\n\n\
         Once it starts, it cannot be stopped until {end}.",
        block.config.name,
        block.config.lock.label(),
        block.config.lock.description(),
    );
    let d = adw::AlertDialog::new(Some(heading), Some(&body));
    d.add_response("cancel", "Cancel");
    d.add_response("confirm", "Schedule Block");
    d.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    present_alert_dialog_with_focus(&d, &ctx.window, &[], move |resp| {
        if resp == "confirm" {
            on_confirm();
        } else {
            on_cancel();
        }
    });
}

/// Compute the lock summary title, Pango-escaped subtitle, and icon for a
/// multi-block session selection.
pub(super) fn describe_session_lock(selected: &[&BlockStatus]) -> SessionLockSummary {
    if selected.is_empty() {
        return SessionLockSummary {
            title: "No blocks selected",
            subtitle: "Check one or more blocks above to start them together.".to_string(),
            icon_name: "changes-allow-symbolic",
        };
    }
    let hardcore_names: Vec<&str> = selected
        .iter()
        .filter(|b| b.config.lock == LockKind::Hardcore)
        .map(|b| b.config.name.as_str())
        .collect();
    if !hardcore_names.is_empty() {
        let names = hardcore_names.join(", ");
        return SessionLockSummary {
            title: "Includes Hardcore lock",
            subtitle: glib_escape(&format!(
                "Hardcore ({names}) cannot be unlocked early and disables administrator rights until the session ends."
            )),
            icon_name: "changes-prevent-symbolic",
        };
    }
    let strict_names: Vec<&str> = selected
        .iter()
        .filter(|b| b.config.lock == LockKind::Strict)
        .map(|b| b.config.name.as_str())
        .collect();
    if !strict_names.is_empty() {
        let names = strict_names.join(", ");
        return SessionLockSummary {
            title: "Includes Strict lock",
            subtitle: glib_escape(&format!(
                "Strict ({names}) cannot be stopped early once the 60-second undo window ends."
            )),
            icon_name: "changes-prevent-symbolic",
        };
    }
    let other_locked = selected
        .iter()
        .filter(|b| b.config.lock != LockKind::None && !b.config.lock.is_strict())
        .count();
    if other_locked > 0 {
        return SessionLockSummary {
            title: "Includes locked blocks",
            subtitle: format!(
                "{} selected {} will require unlocking before stopping early.",
                other_locked,
                if other_locked == 1 { "block" } else { "blocks" }
            ),
            icon_name: "changes-prevent-symbolic",
        };
    }
    SessionLockSummary {
        title: "No lock",
        subtitle: "You can stop any of these blocks whenever you want.".to_string(),
        icon_name: "changes-allow-symbolic",
    }
}

pub(super) fn update_session_lock_row(
    lock_row: &adw::ActionRow,
    lock_icon: &gtk::Image,
    selected: &[&BlockStatus],
) {
    let summary = describe_session_lock(selected);
    lock_row.set_title(summary.title);
    lock_row.set_subtitle(&summary.subtitle);
    lock_icon.set_icon_name(Some(summary.icon_name));
}

pub(super) fn build_single_block_lock_group(
    block: &BlockStatus,
    extending: bool,
) -> adw::PreferencesGroup {
    let lock = block.config.lock;
    let lock_row = adw::ActionRow::builder()
        .title(lock.label())
        .subtitle(if lock == LockKind::None {
            "You can stop this block whenever you want. Pick a lock in the block's settings to make that harder."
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
    lock_group
}

//! Questions before a strict block starts, and what a session's locks mean.

use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{format_duration, format_time};

use crate::util::{ask, plural};
use crate::window::Ctx;

/// What to ask before these blocks start: heading, text and button. Nothing if
/// they can be stopped or unlocked later.
pub(super) fn strict_question(
    blocks: &[BlockStatus],
    minutes: u32,
    extending: bool,
    now: f64,
) -> Option<(String, String, &'static str)> {
    let locked: Vec<_> = blocks
        .iter()
        .filter(|b| b.config.lock.is_strict())
        .collect();
    let has_hardcore = locked.iter().any(|b| b.config.lock == LockKind::Hardcore);
    let lock = if has_hardcore {
        LockKind::Hardcore
    } else {
        LockKind::Strict
    };
    let (kind, about) = (lock.label().to_lowercase(), lock.description());
    let seconds = minutes as f64 * 60.0;
    let end = locked
        .iter()
        .filter_map(|b| b.window_end)
        .fold(now + seconds, f64::max);
    let (duration, end) = (format_duration(seconds), format_time(end));
    let stays = format!("will stay locked for {duration}, until {end}");
    let undo = "You will have 60 seconds after starting to undo";
    if let [block] = blocks {
        let name = &locked.first()?.config.name;
        let uses = format!(
            "“{name}” uses {} lock and {stays}.",
            block.config.lock.label()
        );
        return Some(if extending {
            let text =
                format!("{uses}\n\nTime added to a running strict block cannot be taken away.");
            (format!("Extend {kind} block?"), text, "Add Time")
        } else {
            let text = format!("{uses}\n\n{about}\n\n{undo} it before the lock activates.");
            (format!("Start {kind} block?"), text, "Start Block")
        });
    }
    let (what, which) = match locked.len() {
        0 => return None,
        1 => ("block", "a locked block".to_string()),
        n => ("blocks", format!("{n} locked blocks")),
    };
    let list = locked
        .iter()
        .map(|b| format!("• “{}” ({})", b.config.name, b.config.lock.label()));
    let list = list.collect::<Vec<_>>().join("\n");
    let text = format!(
        "This session includes {which} that {stays}:\n\n{list}\n\n{about}\n\n{undo} before the lock activates."
    );
    Some((
        format!("Start session with {kind} {what}?"),
        text,
        "Start Session",
    ))
}

/// Asks before blocks start that can't be stopped then.
pub(super) async fn confirm_start(
    ctx: &Ctx,
    blocks: &[BlockStatus],
    minutes: u32,
    extending: bool,
) -> bool {
    match strict_question(blocks, minutes, extending, deepwork_core::now()) {
        Some((heading, text, yes)) => ask(&ctx.window, &heading, &text, ["Cancel", yes], &[]).await,
        None => true,
    }
}

/// Asks before a session is planned that can't be stopped then.
pub(super) async fn confirm_schedule(ctx: &Ctx, block: &BlockStatus, start: f64, end: f64) -> bool {
    let lock = block.config.lock;
    if !lock.is_strict() {
        return true;
    }
    let (duration, start, end) = (
        format_duration(end - start),
        format_time(start),
        format_time(end),
    );
    let (name, label, about) = (&block.config.name, lock.label(), lock.description());
    let heading = format!("Schedule {} block?", label.to_lowercase());
    let text = format!(
        "“{name}” uses {label} lock and will run for {duration}, from {start} to {end}.\n\n{about}\n\nOnce it starts, it cannot be stopped until {end}."
    );
    ask(
        &ctx.window,
        &heading,
        &text,
        ["Cancel", "Schedule Block"],
        &[],
    )
    .await
}

/// What the locks of the chosen blocks mean for the session, and whether there
/// are any.
pub(super) fn describe_locks(chosen: &[&BlockStatus]) -> (&'static str, String, bool) {
    let names = |lock| {
        let with_lock = chosen.iter().filter(|b| b.config.lock == lock);
        with_lock
            .map(|b| b.config.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (hardcore, strict) = (names(LockKind::Hardcore), names(LockKind::Strict));
    let others = chosen
        .iter()
        .filter(|b| b.config.lock != LockKind::None)
        .count();
    if chosen.is_empty() {
        let text = "Check one or more blocks above to start them together.";
        ("No blocks selected", text.into(), false)
    } else if !hardcore.is_empty() {
        let text = format!(
            "Hardcore ({hardcore}) cannot be unlocked early and disables administrator rights until the session ends."
        );
        ("Includes Hardcore lock", text, true)
    } else if !strict.is_empty() {
        let text = format!(
            "Strict ({strict}) cannot be stopped early once the 60-second undo window ends."
        );
        ("Includes Strict lock", text, true)
    } else if others > 0 {
        let blocks = plural(others, "selected block", "selected blocks");
        let text = format!("{blocks} will require unlocking before stopping early.");
        ("Includes locked blocks", text, true)
    } else {
        (
            "No lock",
            "You can stop any of these blocks whenever you want.".into(),
            false,
        )
    }
}

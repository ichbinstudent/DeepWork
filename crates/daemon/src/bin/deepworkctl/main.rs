//! Command-line control for DeepWork.

#[cfg(test)]
#[macro_use(make)]
extern crate deepwork_core;

mod commands;
mod custom_lists;
mod format;
mod parse;
mod tty;

use deepwork_core::client::Client;
use deepwork_core::protocol::UnlockScope;

use crate::commands::{
    cmd_add, cmd_break, cmd_cancel_scheduled, cmd_cancel_unlock, cmd_clone, cmd_delete,
    cmd_diagnostics, cmd_dismiss_recovery, cmd_end_break, cmd_events, cmd_export, cmd_freeze,
    cmd_import, cmd_lists, cmd_locked, cmd_pause_schedule, cmd_resume_schedule, cmd_skip_next,
    cmd_start, cmd_status, cmd_stop, cmd_unlock, cmd_usage,
};
use crate::custom_lists::cmd_list;
use crate::parse::is_help_flag;

pub(crate) const USAGE: &str = "usage: deepworkctl <command>

  status [--json] [--dismiss-recovery]
                         show blocks and what's running (or machine-readable JSON)
  diagnostics            print sanitized system status and recent service logs (alias: doctor)
  events [--json] [--since <seq>] [--follow]
                         print daemon lifecycle events (or stream NDJSON with --json --follow)
  dismiss-recovery       clear a startup state recovery warning
  start <block> <min> [--yes]
  start <block> --until <HH:MM|YYYY-MM-DDTHH:MM> [--yes]
  start <block> --at <HH:MM|YYYY-MM-DDTHH:MM> (<min> | --until <HH:MM|YYYY-MM-DDTHH:MM>) [--yes]
                         start a block now or schedule a one-off future session
                         (--yes skips Strict/Hardcore prompt)
  cancel-scheduled <block> [--at <HH:MM|YYYY-MM-DDTHH:MM>] [--yes]
                         cancel an upcoming one-off scheduled session
  stop <block>           stop a block (unlocked active blocks require a cooldown;
                         Strict/Hardcore blocks can be undone within 60s)
  break <block> <min>    take a break from an active block for <min> minutes
  end-break <block>      end a manual break early and resume blocking
  pause-schedule <block> <duration|datetime>
                         pause a block's schedule until a duration (e.g. 2h, 3d, 1w)
                         or local date/time (e.g. 2026-12-28 09:00, 17:30)
  skip-next <block>      skip the next scheduled occurrence of a block
  resume-schedule <block>
                         resume a paused or skipped schedule immediately
  unlock <block> [session|settings]
                         unlock a block's session (default) or settings with a
                         random-text, password, or cooldown lock
  cancel-unlock <block>  cancel a pending cooldown unlock request
  freeze [--yes] <min>
  freeze [--yes] --until <HH:MM|YYYY-MM-DDTHH:MM>
                         lock the whole computer for <min> minutes or until a local time
  freeze show            show the recurring freeze schedule and next freeze time
  freeze enable          enable the recurring freeze schedule
  freeze disable [--yes] disable the recurring freeze schedule
  freeze set [--enable] [--yes] <days>:<HH:MM>-<HH:MM>...
                         set recurring freeze windows (e.g. mon-fri:23:00-07:00)
  freeze clear [--yes]   clear and disable the recurring freeze schedule
  freeze skip [--yes]    skip the next upcoming scheduled freeze window
  freeze resume [--yes]  restore a skipped scheduled freeze window
  locked                 exit 0 if locked/frozen, 1 if unlocked, 2 on error
  lists                  show built-in and custom filter lists
  list create <name> [--url <https-url>] [--file <path>] [<domain>...]
                         create a reusable custom website list
  list edit <list> [--name <name>] [--url <https-url>|--clear-url] [--file <path>]
                   [--add <domain>...] [--remove <domain>...] [--merge]
                         edit a custom website list
  list delete <list>     delete a custom website list
  list refresh <list> [--url <https-url>] [--merge]
                         fetch and update a custom list from its HTTPS URL
  add <name> [--lock none|random|cooldown|strict] [--cooldown <min>] <site|list:ID|app:NAME|only:RULE>...
                         create a block (defaults to --lock random), e.g. add Social list:social
                         reddit.com app:steam; only:RULE blocks every app except the ones named
                         so (on Linux, a canonical root-owned executable path such as
                         /usr/bin/firefox, flatpak:org.mozilla.firefox, or snap:obsidian_obsidian)
  delete <block>         delete a block (unlocked active blocks require a cooldown)
  clone <block> [new-name]
                         duplicate a block with a unique copy name (or <new-name>)
  export [--include-stats] [FILE|-]
                         export blocks, settings (and optionally stats) as JSON
  import [--mode merge|replace] [--include-stats] <FILE|->
                         import a JSON backup, Cold Turkey .ctb, or LeechBlock export (defaults to --mode merge)
  --help, -h, help       show this help
  --version              show the version

<block> is a block's name or id.";

pub(crate) fn locked_exit_code(
    status: deepwork_core::client::Result<deepwork_core::protocol::Status>,
    now: f64,
) -> i32 {
    match status {
        Ok(s) => {
            let locked = s.frozen_until > now || s.blocks.iter().any(|b| b.locked);
            if locked { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("deepworkctl: {e}");
            2
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CliExit {
    pub(crate) code: i32,
    pub(crate) message: Option<String>,
}

impl CliExit {
    pub(crate) fn fail(e: impl std::fmt::Display) -> Self {
        Self {
            code: 1,
            message: Some(format!("deepworkctl: {e}")),
        }
    }

    pub(crate) fn raw(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: Some(message.into()),
        }
    }

    pub(crate) fn silent(code: i32) -> Self {
        Self {
            code,
            message: None,
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let client = Client::default();
    if let Err(exit) = run(&client, &argv) {
        if let Some(msg) = exit.message {
            eprintln!("{msg}");
        }
        std::process::exit(exit.code);
    }
}

fn run(client: &Client, argv: &[&str]) -> Result<(), CliExit> {
    match argv {
        [] => cmd_status(client, &[]),
        [_, rest @ ..] if rest.iter().any(|arg| is_help_flag(arg)) => cmd_usage(argv),
        ["status", rest @ ..] => cmd_status(client, rest),
        ["diagnostics"] | ["doctor"] => cmd_diagnostics(client),
        ["events", rest @ ..] => cmd_events(client, rest),
        ["dismiss-recovery"] => cmd_dismiss_recovery(client),
        ["start", rest @ ..] => cmd_start(client, rest),
        ["cancel-scheduled", rest @ ..] => cmd_cancel_scheduled(client, rest),
        ["stop", key] => cmd_stop(client, key),
        ["break", rest @ ..] => cmd_break(client, rest),
        ["end-break", key] => cmd_end_break(client, key),
        ["pause-schedule", rest @ ..] => cmd_pause_schedule(client, rest),
        ["skip-next", key] => cmd_skip_next(client, key),
        ["resume-schedule", key] => cmd_resume_schedule(client, key),
        ["unlock", key] | ["unlock", key, "session"] => {
            cmd_unlock(client, key, UnlockScope::Session)
        }
        ["unlock", key, "settings"] => cmd_unlock(client, key, UnlockScope::Settings),
        ["cancel-unlock", key] => cmd_cancel_unlock(client, key),
        ["lists"] => cmd_lists(client),
        ["list", rest @ ..] => cmd_list(client, rest),
        ["add", name, rest @ ..] => cmd_add(client, name, rest),
        ["clone", rest @ ..] => cmd_clone(client, rest),
        ["delete", key] => cmd_delete(client, key),
        ["freeze", rest @ ..] => cmd_freeze(client, rest),
        ["export", rest @ ..] => cmd_export(client, rest),
        ["import", rest @ ..] => cmd_import(client, rest),
        ["--version"] | ["version"] => {
            println!("deepworkctl {}", deepwork_core::VERSION);
            Ok(())
        }
        ["locked"] => cmd_locked(client),
        _ => cmd_usage(argv),
    }
}

#[cfg(test)]
use crate::{commands::*, format::*, parse::*, tty::*};
#[cfg(all(test, unix))]
use deepwork_core::now;
#[cfg(test)]
use deepwork_core::{
    client::ClientError,
    format_duration, lists,
    model::{AppMode, BlockConfig, LockKind},
    protocol::{
        BlockStatus, ErrorCode, ImportMode, MAX_IPC_FRAME, StateRecoveryOutcome,
        StateRecoveryStatus, Status,
    },
};
#[cfg(all(test, unix))]
use std::io::{self, BufRead};
#[cfg(test)]
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

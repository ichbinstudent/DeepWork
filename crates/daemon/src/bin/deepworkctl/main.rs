//! Command-line control for DeepWork.

#[cfg(test)]
#[macro_use]
extern crate deepwork_core;

mod args;
mod coach;
mod commands;
mod custom_lists;
mod format;
mod sync;
mod tty;

use std::fmt::Display;
use std::io::{self, IsTerminal};

use deepwork_core::client::Client;

use crate::commands::Cli;

pub(crate) const USAGE: &str = "usage: deepworkctl <command>

  status [--json] [--dismiss-recovery]
                         show blocks and what's running (or machine-readable JSON)
  diagnostics            print sanitized system status and recent service logs (alias: doctor)
  events [--json] [--since <seq>] [--follow]
                         print daemon lifecycle events (or stream NDJSON with --json --follow)
  dismiss-recovery       clear a startup state recovery warning
  start <block> <min> [--intent <goal>] [--tag <tag>] [--yes]
  start <block> --until <HH:MM|YYYY-MM-DDTHH:MM> [--intent <goal>] [--tag <tag>] [--yes]
  start <block> --at <HH:MM|YYYY-MM-DDTHH:MM> (<min> | --until <HH:MM|YYYY-MM-DDTHH:MM>) [--yes]
                         start a block now or schedule a one-off future session
                         (--yes skips Strict/Hardcore prompt)
  coach start <goal> [--tag <tag>] [--block <block>...] [<min>|--until <time>]
                         start an Adaptive Focus Coach session (standalone or linked to blocks)
  coach stop             stop the active Focus Coach session and print its review
  coach status [--json]  show live Focus Coach state
  coach review [--session <id>] [--json]
                         show the post-session review of the latest or specified session
  coach parking [--all] [--export <file>] [--json]
                         list or export parked distractions (e.g. later.md)
  coach insights [--days <n>] [--json]
                         show how long your focus lasts and what breaks it
  coach rules [--json]   list what Focus Coach learned from your answers
  coach reset [--scope all|events|parking|rules] [--yes]
                         delete local Focus Coach history, parking data, or learned rules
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
  sync                   show how this computer syncs with your other ones
  sync setup [--join] <folder>
  sync setup [--join] --server <https-url> --user <name>
                         have the same blocks on all of your computers: they meet in a folder
                         that Syncthing or a cloud drive syncs, or on your own WebDAV server;
                         prints a code for the next computer, where --join asks for it
  sync code              print the code for other computers
  sync now               exchange changes once
  sync run               keep syncing until you stop it; the app does this while it runs
  sync sessions on|off   whether sessions run on all of your computers
  sync off [--yes]       turn sync off
  --help, -h, help       show this help
  --version              show the version

<block> is a block's name or id.";

/// The end of a command that doesn't just succeed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CliExit {
    pub(crate) code: i32,
    pub(crate) message: Option<String>,
}

impl CliExit {
    pub(crate) fn new(code: i32, message: impl Into<String>) -> Self {
        let message = Some(message.into());
        Self { code, message }
    }

    pub(crate) fn silent(code: i32) -> Self {
        Self {
            code,
            message: None,
        }
    }
}

/// Whatever goes wrong ends the command with its message.
impl<E: Display> From<E> for CliExit {
    fn from(error: E) -> Self {
        Self::new(1, format!("deepworkctl: {error}"))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut cli = Cli {
        client: Client::default(),
        interactive: io::stdin().is_terminal(),
        input: &mut io::stdin().lock(),
        out: &mut io::stdout().lock(),
        err: &mut io::stderr(),
        sync_memory: deepwork_core::sync::memory_path(),
    };
    if let Err(exit) = cli.run(&args) {
        if let Some(message) = exit.message {
            eprintln!("{message}");
        }
        std::process::exit(exit.code);
    }
}

#[cfg(test)]
mod tests;

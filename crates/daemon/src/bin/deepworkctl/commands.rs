//! What the commands do.

use std::fmt::Display;
use std::io::{BufRead, ErrorKind, Write};
use std::path::PathBuf;
use std::time::Duration;

use deepwork_core::client::{self, Client, ClientError};
use deepwork_core::diagnostics::{collect_recent_logs, format_diagnostic_report};
use deepwork_core::import::{
    competitor_summary_clauses, import_report_clauses, read_bounded_import,
};
#[cfg(target_os = "linux")]
use deepwork_core::model::{AppMode, verify_linux_allow_rule};
use deepwork_core::model::{
    LockKind, MAX_FREEZE_MINUTES, MAX_SESSION_MINUTES, Settings, freeze_restore_window,
    freeze_schedule_weakening, least_used_color, next_schedule_window, parse_schedule_pause_until,
    validate_freeze_schedule,
};
use deepwork_core::protocol::{
    BlockStatus, Capabilities, CooldownPhase, ErrorCode, ImportMode, Status, UnlockScope,
};
use deepwork_core::until::parse_until_spec;
use deepwork_core::{describe_schedule, format_duration, format_time, now};

use crate::CliExit;
use crate::args::{
    AT, Args, UNTIL, YES, is_help_flag, new_block, schedule, usage_for, wrong_arguments,
};
use crate::format::{
    event_text, exit_ready, filter_lists_text, find, runtime_warnings, shell_quote, started_text,
    status_text,
};
use crate::tty::{read_password, read_random_text};

pub(crate) type Done = Result<(), CliExit>;

/// How often the service is asked for new events.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 500 });

/// Runs commands with this service, input and output.
pub(crate) struct Cli<'a> {
    pub(crate) client: Client,
    /// Whether a person types `input`.
    pub(crate) interactive: bool,
    pub(crate) input: &'a mut dyn BufRead,
    pub(crate) out: &'a mut dyn Write,
    pub(crate) err: &'a mut dyn Write,
    /// Where sync keeps what it knows.
    pub(crate) sync_memory: Option<PathBuf>,
}

/// Prints a line.
macro_rules! say {
    ($cli:expr, $($text:tt)+) => { $cli.say(format_args!($($text)+)) };
}
pub(crate) use say;

/// The time of the service.
fn time(status: &Status) -> f64 {
    if status.now > 0.0 { status.now } else { now() }
}

fn block(status: &Status, key: &str) -> Result<BlockStatus, String> {
    let found = find(&status.blocks, "block", key, key, |b| {
        (&b.id, &b.config.name)
    });
    found.cloned()
}

/// How to name a block in a command: by its name if no other block has it.
fn block_key(blocks: &[BlockStatus], name: &str, id: &str) -> String {
    let named = |b: &&BlockStatus| b.config.name.eq_ignore_ascii_case(name);
    let unique = blocks.iter().filter(named).count() == 1;
    shell_quote(if unique { name } else { id })
}

impl Cli<'_> {
    pub(crate) fn run(&mut self, args: &[&str]) -> Done {
        match args {
            [] => self.status(&[]),
            [_, rest @ ..] if rest.iter().any(|arg| is_help_flag(arg)) => self.usage(args),
            ["status", rest @ ..] => self.status(rest),
            ["diagnostics"] | ["doctor"] => self.diagnostics(&collect_recent_logs()),
            ["events", rest @ ..] => self.events(rest),
            ["dismiss-recovery"] => self.dismiss_recovery(),
            ["start", rest @ ..] => self.start(rest),
            ["coach", rest @ ..] => self.coach(rest),
            ["cancel-scheduled", rest @ ..] => self.cancel_scheduled(rest),
            ["stop", key] => self.stop(key),
            ["break", rest @ ..] => self.take_break(rest),
            ["end-break", key] => self.end_break(key),
            ["pause-schedule", rest @ ..] => self.pause_schedule(rest),
            ["skip-next", key] => self.skip_next(key),
            ["resume-schedule", key] => self.resume_schedule(key),
            ["unlock", key] | ["unlock", key, "session"] => self.unlock(key, UnlockScope::Session),
            ["unlock", key, "settings"] => self.unlock(key, UnlockScope::Settings),
            ["cancel-unlock", key] => self.cancel_unlock(key),
            ["lists"] => self.lists(),
            ["list", rest @ ..] => self.list(rest),
            ["add", name, rest @ ..] => self.add(name, rest),
            ["clone", rest @ ..] => self.clone_block(rest),
            ["delete", key] => self.delete(key),
            ["freeze", rest @ ..] => self.freeze(rest),
            ["export", rest @ ..] => self.export(rest),
            ["import", rest @ ..] => self.import(rest),
            ["sync", rest @ ..] => self.sync(rest),
            ["--version"] | ["version"] => say!(self, "deepworkctl {}", deepwork_core::VERSION),
            ["locked"] => self.locked(),
            _ => self.usage(args),
        }
    }

    pub(crate) fn say(&mut self, text: impl Display) -> Done {
        let written = writeln!(self.out, "{text}").and_then(|()| self.out.flush());
        match written {
            // Whoever reads this has enough, such as `head`.
            Err(e) if e.kind() == ErrorKind::BrokenPipe => Err(CliExit::silent(0)),
            result => Ok(result?),
        }
    }

    fn block(&self, key: &str) -> Result<BlockStatus, CliExit> {
        Ok(block(&self.client.status()?, key)?)
    }

    /// The status after a change of `before`, and that block in it.
    fn after(&self, before: &BlockStatus) -> Result<(Status, BlockStatus), CliExit> {
        let status = self.client.status()?;
        let after = status.blocks.iter().find(|b| b.id == before.id);
        let after = after.unwrap_or(before).clone();
        Ok((status, after))
    }

    /// How a command ends that the service refused. If it only wants to wait
    /// because of `affected` blocks, the message says when to `retry`.
    pub(crate) fn refused(
        &self,
        error: ClientError,
        retry: &str,
        affected: impl Fn(&BlockStatus) -> bool,
    ) -> CliExit {
        if error.code() == Some(ErrorCode::Cooldown)
            && let Ok(status) = self.client.status()
            && let Some(ready) = exit_ready(&status.blocks, affected, retry, now())
        {
            return format!("{error}\n{ready}").into();
        }
        error.into()
    }

    /// The result of a request to change `b` with `command` and what follows.
    fn changed(
        &self,
        b: &BlockStatus,
        (command, key, rest): (&str, &str, &str),
        result: client::Result<()>,
    ) -> Done {
        result.map_err(|error| {
            let key = shell_quote(key);
            let can_unlock = matches!(
                b.config.lock,
                LockKind::Random | LockKind::Password | LockKind::Cooldown
            );
            let schedule = matches!(command, "pause-schedule" | "skip-next");
            if error.code() == Some(ErrorCode::Locked) && schedule && can_unlock {
                let unlock = format!("deepworkctl unlock {key} settings");
                return format!("{error}\nRun `{unlock}` first, then try again.").into();
            }
            let retry = format!("deepworkctl {command} {key}{rest}");
            self.refused(error, &retry, |other| other.id == b.id)
        })
    }

    fn ask(
        question: impl Display,
        input: &mut dyn BufRead,
        out: &mut dyn Write,
    ) -> Result<bool, CliExit> {
        write!(out, "{question}")?;
        out.flush()?;
        let mut answer = String::new();
        input.read_line(&mut answer)?;
        Ok(["y", "yes"].contains(&answer.trim().to_ascii_lowercase().as_str()))
    }

    /// Ends the command unless the user agrees to `action`.
    pub(super) fn confirm(&mut self, yes: bool, question: impl Display, action: &str) -> Done {
        if yes {
            return Ok(());
        }
        if !self.interactive {
            Err(format!(
                "refusing to {action} without a terminal; pass --yes to confirm"
            ))?;
        }
        if Self::ask(format!("{question} [y/N] "), self.input, self.err)? {
            return Ok(());
        }
        say!(self, "Cancelled.")?;
        Err(CliExit::silent(0))
    }

    /// Ends the command unless the user agrees to use a block that can't be stopped.
    fn confirm_strict(&mut self, b: &BlockStatus, yes: bool, what: String, question: &str) -> Done {
        if yes || !b.config.lock.is_strict() {
            return Ok(());
        }
        let rule = b.config.lock.description();
        let question = format!("{what}\nLock rule: {rule}.\n{question} [y/N]: ");
        if Self::ask(question, self.input, self.out)? {
            return Ok(());
        }
        Err(CliExit::new(1, "Cancelled."))
    }

    fn status(&mut self, rest: &[&str]) -> Done {
        let args = Args::new(
            "status",
            rest,
            &[("--json", ""), ("--dismiss-recovery", "")],
        )?;
        args.exactly::<0>()?;
        let json = args.has("--json");
        if args.has("--dismiss-recovery") {
            self.client.dismiss_state_recovery()?;
            if !json {
                say!(self, "Dismissed state recovery warning.")?;
            }
        }
        let status = self.client.status()?;
        if json {
            return self.say(serde_json::to_string_pretty(&status)?);
        }
        self.say(status_text(&status, now()))
    }

    pub(crate) fn diagnostics(&mut self, logs: &str) -> Done {
        let status = self.client.status();
        let known = status.as_ref().ok();
        let capabilities = known.map_or_else(Capabilities::default, |s| s.capabilities.clone());
        self.say(format_diagnostic_report(
            known,
            &capabilities,
            status.as_ref().err(),
            deepwork_core::VERSION,
            Some(logs),
        ))
    }

    fn events(&mut self, rest: &[&str]) -> Done {
        let flags = [
            ("--json", ""),
            ("--follow", ""),
            ("--since", "a sequence number"),
        ];
        let args = Args::new("events", rest, &flags)?;
        args.exactly::<0>()?;
        let json = args.has("--json");
        let mut since = match args.value("--since") {
            None => None,
            Some(n) => match n.parse::<u64>() {
                Ok(n) => Some(n),
                Err(_) => Err(format!("invalid --since sequence “{n}”"))?,
            },
        };
        if !args.has("--follow") {
            for event in self.client.events(since.unwrap_or(0))? {
                self.say(event_text(&event, json)?)?;
            }
            return Ok(());
        }
        loop {
            match self.client.events(0) {
                Ok(events) => {
                    let latest = events.last().map_or(0, |event| event.seq);
                    // Only new ones are of interest, unless `--since` says otherwise.
                    let since = since.replace(latest).unwrap_or(latest);
                    // A service that was restarted counts from 1 again.
                    let since = if latest < since { 0 } else { since };
                    for event in events.iter().filter(|event| event.seq > since) {
                        self.say(event_text(event, json)?)?;
                    }
                }
                Err(e) if e.is_connection_error() => {}
                Err(e) => return Err(e.into()),
            }
            std::thread::sleep(POLL);
        }
    }

    fn dismiss_recovery(&mut self) -> Done {
        self.client.dismiss_state_recovery()?;
        say!(self, "Dismissed state recovery warning.")
    }

    fn start(&mut self, rest: &[&str]) -> Done {
        let args = Args::new(
            "start",
            rest,
            &[
                YES,
                AT,
                UNTIL,
                ("--intent", "a Focus Coach session goal"),
                ("--tag", "a Focus Coach workflow tag"),
            ],
        )?;
        let Some((key, minutes)) = args.rest.split_first() else {
            return Err(wrong_arguments("start").into());
        };
        let (length, yes) = (args.length(minutes)?, args.has("--yes"));
        let coach_intent = args.value("--intent");
        let coach_tag = args.value("--tag");
        let b = self.block(key)?;
        let now = now();
        let (name, lock) = (&b.config.name, b.config.lock.label());
        if let Some(at) = args.value("--at") {
            let (start, end) = length.window(at, now)?;
            let (from, to) = (format_time(start), format_time(end));
            let duration = format_duration((end - start).max(0.0));
            let what = format!("{lock} block “{name}” for {duration} (from {from} to {to}).");
            self.confirm_strict(&b, yes, format!("Scheduling {what}"), "Confirm schedule?")?;
            self.client.schedule_session(&b.id, start, end)?;
            return say!(
                self,
                "Scheduled “{name}” for {duration} (from {from} to {to})"
            );
        }
        let window_end = b.window_end.unwrap_or(0.0);
        let after = b.active.then_some(b.session_until.max(window_end));
        let minutes = length.minutes(now, (MAX_SESSION_MINUTES, "30 days"), after)?;
        let seconds = minutes as f64 * 60.0;
        let (duration, end) = (format_duration(seconds), (now + seconds).max(window_end));
        let end = format_time(end);
        let what = format!("Starting {lock} block “{name}” for {duration} (unlocks at {end}).");
        let undo = "You will have a 60-second undo grace window to stop it before the lock arms.";
        let question = if b.active {
            "Confirm start?".to_string()
        } else {
            format!("{undo}\nConfirm start?")
        };
        self.confirm_strict(&b, yes, what, &question)?;
        let coach = coach_intent.map(|intent| deepwork_core::coach::CoachSessionSetup {
            intent: intent.to_string(),
            workflow_tag: coach_tag.map(str::to_string),
            duration_minutes: minutes,
            block_ids: vec![b.id.clone()],
        });
        self.client
            .start_block_with_coach(&b.id, minutes, None, coach)?;
        let (status, after) = self.after(&b)?;
        self.say(started_text(&b, &after, minutes, time(&status)))?;
        for warning in runtime_warnings(&status) {
            self.say(warning)?;
        }
        Ok(())
    }

    fn cancel_scheduled(&mut self, rest: &[&str]) -> Done {
        let args = Args::new("cancel-scheduled", rest, &[YES, AT])?;
        let [key] = args.exactly()?;
        let (at, yes) = (args.value("--at"), args.has("--yes"));
        let status = self.client.status()?;
        let b = block(&status, key)?;
        let name = &b.config.name;
        let start = match at {
            Some(at) => parse_until_spec(at, time(&status))?.1,
            None => match b.upcoming_sessions.first() {
                Some([start, _]) => *start,
                None => Err(format!("“{name}” has no upcoming scheduled sessions"))?,
            },
        };
        let time = format_time(start);
        let question = format!("Cancel scheduled session for “{name}” at {time}?");
        self.confirm(yes, question, "cancel a scheduled session")?;
        let at = at.map(|at| format!(" --at {at}")).unwrap_or_default();
        let rest = at + if yes { " --yes" } else { "" };
        let result = self.client.cancel_scheduled_session(&b.id, start);
        self.changed(&b, ("cancel-scheduled", key, &rest), result)?;
        say!(self, "Cancelled scheduled session for “{name}” at {time}")
    }

    fn stop(&mut self, key: &str) -> Done {
        let b = self.block(key)?;
        let name = &b.config.name;
        if !b.active {
            return say!(self, "“{name}” isn't on");
        }
        self.changed(&b, ("stop", key, ""), self.client.stop_block(&b.id))?;
        say!(self, "Stopped “{name}”")
    }

    fn delete(&mut self, key: &str) -> Done {
        let b = self.block(key)?;
        self.changed(&b, ("delete", key, ""), self.client.delete_block(&b.id))?;
        say!(self, "Deleted “{}”", b.config.name)
    }

    fn take_break(&mut self, rest: &[&str]) -> Done {
        let [key, minutes] = rest else {
            return Err(wrong_arguments("break").into());
        };
        let asked = match minutes.parse() {
            Ok(minutes @ 1u32..) => minutes,
            _ => Err("minutes must be a positive number")?,
        };
        let b = self.block(key)?;
        let result = self.client.take_break(&b.id, asked);
        self.changed(&b, ("break", key, &format!(" {asked}")), result)?;
        let (status, after) = self.after(&b)?;
        let left = after.pause_until - time(&status);
        let granted = if left > 0.0 {
            left
        } else {
            asked as f64 * 60.0
        };
        let (granted, name) = (format_duration(granted), &b.config.name);
        let left = allowance_left(&after);
        say!(self, "Taking a {granted} break from “{name}”{left}")
    }

    fn end_break(&mut self, key: &str) -> Done {
        let b = self.block(key)?;
        let name = &b.config.name;
        if !b.paused {
            Err(if b.on_break {
                format!("“{name}” is on a pomodoro break, not a manual break")
            } else {
                format!("“{name}” is not on a manual break")
            })?;
        }
        self.client.end_break(&b.id)?;
        let left = allowance_left(&self.after(&b)?.1);
        say!(self, "Ended break for “{name}”{left}")
    }

    fn pause_schedule(&mut self, rest: &[&str]) -> Done {
        let (key, time) = match rest {
            [key, time] => (key, time.to_string()),
            [key, date, time] => (key, format!("{date} {time}")),
            _ => Err(wrong_arguments("pause-schedule"))?,
        };
        let until = parse_schedule_pause_until(&time, now())?;
        let b = self.block(key)?;
        let result = self.client.pause_schedule(&b.id, until);
        self.changed(&b, ("pause-schedule", key, &format!(" {time}")), result)?;
        let (name, until) = (&b.config.name, format_time(until));
        say!(self, "Paused schedule for “{name}” until {until}")
    }

    fn skip_next(&mut self, key: &str) -> Done {
        let b = self.block(key)?;
        let result = self.client.skip_next_schedule(&b.id);
        self.changed(&b, ("skip-next", key, ""), result)?;
        let (status, after) = self.after(&b)?;
        let mut times = String::new();
        if after.schedule_paused_until > time(&status) {
            let until = format_time(after.schedule_paused_until);
            let next = after.next_weekly_start.map(format_time);
            let next = next.map(|next| format!(", next at {next}"));
            times = format!(" (paused until {until}{})", next.unwrap_or_default());
        }
        let name = &b.config.name;
        say!(self, "Skipped next scheduled window for “{name}”{times}")
    }

    fn resume_schedule(&mut self, key: &str) -> Done {
        let b = self.block(key)?;
        self.client.resume_schedule(&b.id)?;
        say!(self, "Resumed schedule for “{}”", b.config.name)
    }

    fn unlock(&mut self, key: &str, scope: UnlockScope) -> Done {
        if !self.interactive {
            Err("unlock requires an interactive terminal on stdin")?;
        }
        let b = self.block(key)?;
        let (name, what, grace) = (&b.config.name, scope.target_phrase(), scope.grace_label());
        let answer = if b.config.lock == LockKind::Cooldown {
            let CooldownPhase::Claimable { .. } = b.cooldown_phase(now()) else {
                return self.wait_for_unlock(&b, key, scope);
            };
            String::new()
        } else {
            let text = self.client.unlock_challenge(&b.id, scope)?;
            let lock = b.lock_reason.filter(|&lock| lock != LockKind::None);
            if lock.unwrap_or(b.config.lock) == LockKind::Password {
                self.password(format!(
                    "Password to unlock {what} for “{name}” ({grace}): "
                ))?
            } else {
                write!(
                    self.out,
                    "Type this text to unlock {what} for “{name}” ({grace}):\n\n{text}\n\n> "
                )?;
                self.out.flush()?;
                read_random_text(self.input, self.out)?
            }
        };
        self.client.unlock(&b.id, &answer, scope)?;
        say!(self, "Unlocked {what} for “{name}” for {grace}")
    }

    fn password(&mut self, question: String) -> Result<String, CliExit> {
        write!(self.err, "{question}")?;
        self.err.flush()?;
        let password = read_password(self.input);
        writeln!(self.err)?;
        Ok(password?)
    }

    /// Says when a cooldown is over, which starts now if it hasn't yet.
    fn wait_for_unlock(&mut self, b: &BlockStatus, key: &str, scope: UnlockScope) -> Done {
        let (name, what, key) = (&b.config.name, scope.target_phrase(), shell_quote(key));
        let stays = if b.active {
            "Blocking stays active"
        } else {
            "Settings stay locked"
        };
        let state = if let CooldownPhase::Pending { unlock_at } = b.cooldown_phase(now()) {
            let (left, ready) = (format_duration(unlock_at - now()), format_time(unlock_at));
            format!(
                "Cooldown unlock for {what} of “{name}” is counting down ({left} left, ready at \
                 {ready}).\n{stays} until you confirm during the claim window.\n"
            )
        } else {
            let ready = format_time(self.client.request_cooldown_unlock(&b.id)?);
            let grace = scope.grace_label();
            format!(
                "Cooldown unlock requested for {what} of “{name}” ({grace}).\n{stays} until \
                 {ready}. "
            )
        };
        let scope = scope.cli_arg();
        say!(
            self,
            "{state}Run “deepworkctl unlock {key} {scope}” during the 5-minute claim window to \
             confirm, or “deepworkctl cancel-unlock {key}” to abort."
        )
    }

    fn cancel_unlock(&mut self, key: &str) -> Done {
        let b = self.block(key)?;
        self.client.cancel_cooldown_unlock(&b.id)?;
        let name = &b.config.name;
        say!(self, "Cancelled pending cooldown unlock for “{name}”")
    }

    pub(crate) fn lists(&mut self) -> Done {
        // The built-in lists are known even while the service isn't running.
        let status = self.client.status().unwrap_or_default();
        self.say(filter_lists_text(&status.custom_lists))
    }

    fn add(&mut self, name: &str, rest: &[&str]) -> Done {
        let mut config = new_block(name, rest)?;
        #[cfg(target_os = "linux")]
        if config.app_mode == AppMode::Allow {
            for app in &config.apps {
                verify_linux_allow_rule(app).map_err(|e| format!("only:{app}: {e}"))?;
            }
        }
        let blocks = self.client.status()?.blocks;
        config.color = least_used_color(blocks.iter().map(|b| b.config.color.as_str())).into();
        let id = self.client.create_block(config, None)?;
        let key = block_key(&self.client.status()?.blocks, name, &id);
        say!(
            self,
            "Created “{name}” [{id}]. Start it with: deepworkctl start {key} <minutes>"
        )
    }

    fn clone_block(&mut self, rest: &[&str]) -> Done {
        let (key, name) = match rest {
            [key] => (key, None),
            [_, name] if name.trim().is_empty() => Err("new block name cannot be empty")?,
            [key, name] => (key, Some(name)),
            _ => Err(wrong_arguments("clone"))?,
        };
        let source = self.block(key)?.config;
        let config = match name {
            Some(name) => source.duplicate_with_name(*name),
            None => {
                let blocks = self.client.status()?.blocks;
                source.duplicate(blocks.iter().map(|b| b.config.name.as_str()))
            }
        };
        let mut password = None;
        if config.lock == LockKind::Password {
            if !self.interactive {
                Err("cloning a password-locked block requires an interactive terminal on stdin")?;
            }
            let typed = self.password(format!("Password for “{}”: ", config.name))?;
            if typed.is_empty() {
                Err("password cannot be empty")?;
            }
            password = Some(typed);
        }
        let name = config.name.clone();
        let id = self.client.create_block(config, password)?;
        let blocks = self.client.status()?.blocks;
        let created = blocks.iter().find(|b| b.id == id);
        let name = created.map_or(&name, |b| &b.config.name);
        let key = block_key(&blocks, name, &id);
        let source = source.name.as_str();
        say!(
            self,
            "Cloned “{source}” as “{name}” [{id}]. Start it with: deepworkctl start {key} <minutes>"
        )
    }

    fn set(&mut self, change: impl FnOnce(&mut Settings)) -> Result<Settings, CliExit> {
        let mut settings = self.client.status()?.settings;
        change(&mut settings);
        self.client.set_settings(settings.clone())?;
        Ok(settings)
    }

    fn freeze(&mut self, rest: &[&str]) -> Done {
        let (command, flags) = rest.split_first().unwrap_or((&"", &[]));
        match *command {
            "show" | "enable" | "disable" | "clear" | "skip" | "resume" => {
                // The first two don't ask, so there is nothing to agree to.
                let known: &[_] = if ["show", "enable"].contains(command) {
                    &[]
                } else {
                    &[YES]
                };
                let args = Args::new("freeze", flags, known)?;
                args.exactly::<0>()?;
                let yes = args.has("--yes");
                match *command {
                    "show" => self.show_freeze(),
                    "enable" => self.enable_freeze(),
                    "disable" => self.disable_freeze(yes),
                    "clear" => self.clear_freeze(yes),
                    "skip" => self.skip_freeze(yes),
                    _ => self.resume_freeze(yes),
                }
            }
            "set" => self.set_freeze(&Args::new("freeze", flags, &[YES, ("--enable", "")])?),
            _ => self.freeze_now(&Args::new("freeze", rest, &[YES, UNTIL])?),
        }
    }

    fn freeze_now(&mut self, args: &Args<'_>) -> Done {
        let length = args.length(&args.rest)?;
        let max = (MAX_FREEZE_MINUTES, "12 hours");
        let minutes = length.minutes(now(), max, None)?;
        let seconds = minutes as f64 * 60.0;
        let (duration, until) = (format_duration(seconds), format_time(now() + seconds));
        let question = format!(
            "Freeze this computer for {duration} (until {until})? It will stay locked until the \
             timer ends."
        );
        self.confirm(args.has("--yes"), question, "freeze")?;
        self.client.freeze(minutes)?;
        let until = format_time(now() + seconds);
        say!(self, "Freezing for {duration} (until {until})")
    }

    fn show_freeze(&mut self) -> Done {
        let s = self.client.status()?;
        let (now, settings, skipped) = (time(&s), &s.settings, s.freeze_skip_until);
        if !s.capabilities.freeze {
            return say!(self, "Freeze isn't available on {} yet.", s.capabilities.os);
        }
        if s.frozen_until > now {
            let (until, left) = (format_time(s.frozen_until), s.frozen_until - now);
            let left = format_duration(left);
            say!(self, "Active freeze: until {until} ({left} remaining)")?;
        }
        let state = enabled(settings);
        let schedule = describe_schedule(&settings.freeze_schedule);
        say!(self, "Freeze schedule: {state} ({schedule})")?;
        if skipped > now {
            let until = format_time(skipped);
            say!(self, "Next occurrence skipped until {until}.")?;
        }
        let next = next_schedule_window(&settings.freeze_schedule, skipped.max(now), skipped > now);
        if let Some((next, _)) = next.filter(|_| settings.freeze_schedule_enabled) {
            let (at, left) = (format_time(next), format_duration(next - now));
            say!(self, "Next scheduled freeze: {at} (in {left})")?;
        }
        Ok(())
    }

    fn enable_freeze(&mut self) -> Done {
        let settings = self.set(|s| s.freeze_schedule_enabled = true)?;
        if settings.freeze_schedule.is_empty() {
            return say!(
                self,
                "Freeze schedule enabled (no times configured yet — use `deepworkctl freeze set \
                 <days>:<HH:MM>-<HH:MM>`)."
            );
        }
        say!(self, "Freeze schedule enabled.")
    }

    fn disable_freeze(&mut self, yes: bool) -> Done {
        let question = "Disable the recurring freeze schedule?";
        self.confirm(yes, question, "disable the freeze schedule")?;
        self.set(|s| s.freeze_schedule_enabled = false)?;
        say!(self, "Freeze schedule disabled.")
    }

    fn clear_freeze(&mut self, yes: bool) -> Done {
        let question = "Clear and disable the recurring freeze schedule?";
        self.confirm(yes, question, "clear the freeze schedule")?;
        self.set(|s| {
            s.freeze_schedule.clear();
            s.freeze_schedule_enabled = false;
        })?;
        say!(self, "Freeze schedule cleared and disabled.")
    }

    fn set_freeze(&mut self, args: &Args<'_>) -> Done {
        let mut ranges = vec![];
        for text in &args.rest {
            ranges.extend(schedule(text)?);
        }
        if ranges.is_empty() {
            Err(wrong_arguments("freeze"))?;
        }
        let ranges = validate_freeze_schedule(&ranges).map_err(|e| e.0)?;
        let current = self.client.status()?.settings;
        let mut next = current.clone();
        next.freeze_schedule = ranges;
        next.freeze_schedule_enabled |= args.has("--enable");
        if !freeze_schedule_weakening(&current, &next).is_empty() {
            let question = "Remove scheduled freeze time from the active freeze schedule?";
            let action = "shorten the freeze schedule";
            self.confirm(args.has("--yes"), question, action)?;
        }
        self.client.set_settings(next.clone())?;
        let (schedule, state) = (describe_schedule(&next.freeze_schedule), enabled(&next));
        say!(self, "Freeze schedule updated ({schedule}; {state}).")
    }

    fn skip_freeze(&mut self, yes: bool) -> Done {
        let question = "Skip the next upcoming scheduled freeze?";
        self.confirm(yes, question, "skip the next freeze")?;
        let until = format_time(self.client.skip_next_freeze()?);
        say!(self, "Skipped the next scheduled freeze (until {until}).")
    }

    fn resume_freeze(&mut self, yes: bool) -> Done {
        let s = self.client.status()?;
        let (now, skipped) = (time(&s), s.freeze_skip_until);
        if !s.capabilities.freeze {
            let os = &s.capabilities.os;
            Err(format!("Freeze isn't available on {os} yet."))?;
        }
        if skipped <= now {
            return say!(self, "No scheduled freeze is currently skipped.");
        }
        let window = freeze_restore_window(&s.settings, skipped, now);
        if let Some((_, end)) = window {
            let until = format_time(end);
            let question = format!(
                "A skipped freeze window is active right now — restoring it will lock your \
                 computer immediately until {until}. Continue?"
            );
            self.confirm(yes, question, "restore the active freeze window")?;
        }
        self.client.resume_freeze_schedule()?;
        say!(self, "Scheduled freeze restored.")
    }

    fn export(&mut self, rest: &[&str]) -> Done {
        let args = Args::new("export", rest, &[("--include-stats", "")])?;
        if args.rest.len() > 1 {
            Err("export takes at most one output file")?;
        }
        let bundle = self.client.export_config(args.has("--include-stats"))?;
        let json = serde_json::to_string_pretty(&bundle)?;
        let path = match args.rest.first() {
            None | Some(&"-") => return self.say(json),
            Some(path) => path,
        };
        std::fs::write(path, json + "\n").map_err(|e| format!("cannot write {path}: {e}"))?;
        let stats = bundle.stats.map_or("", |_| " and statistics");
        say!(
            self,
            "Exported {} blocks{stats} to {path}",
            bundle.blocks.len()
        )
    }

    fn import(&mut self, rest: &[&str]) -> Done {
        let flags = [("--include-stats", ""), ("--mode", "merge or replace")];
        let args = Args::new("import", rest, &flags)?;
        let mode = match args.value("--mode") {
            None | Some("merge") => ImportMode::Merge,
            Some("replace") => ImportMode::Replace,
            _ => Err("--mode takes merge or replace")?,
        };
        let loaded = match args.rest[..] {
            ["-"] => read_bounded_import(&mut *self.input)?,
            [path] => {
                let file = std::fs::File::open(path);
                read_bounded_import(file.map_err(|e| format!("cannot open {path}: {e}"))?)?
            }
            _ => Err("import requires a file path or “-” for stdin")?,
        };
        let stats = args.has("--include-stats");
        let report = self.client.import_config(loaded.bundle, mode, stats)?;
        if let Some(summary) = &loaded.competitor {
            let parts = competitor_summary_clauses(summary, "domain", "domains");
            let (app, parts) = (summary.format.label(), parts.join(", "));
            say!(self, "Converted from {app}: {parts}")?;
        }
        match import_report_clauses(&report) {
            parts if parts.is_empty() => say!(self, "Nothing to import.")?,
            parts => say!(self, "Imported: {}.", parts.join(", "))?,
        }
        for warning in &report.warnings {
            writeln!(self.err, "warning: {warning}")?;
        }
        Ok(())
    }

    /// Scripts tell the answers apart by the exit code.
    fn locked(&mut self) -> Done {
        match self.client.status() {
            Ok(s) if s.frozen_until > now() || s.blocks.iter().any(|b| b.locked) => Ok(()),
            Ok(_) => Err(CliExit::silent(1)),
            Err(e) => Err(CliExit::new(2, format!("deepworkctl: {e}"))),
        }
    }

    fn usage(&mut self, args: &[&str]) -> Done {
        match usage_for(args) {
            Ok(help) => self.say(help),
            Err(e) => Err(CliExit::new(2, format!("deepworkctl: {e}"))),
        }
    }
}

fn enabled(settings: &Settings) -> &'static str {
    if settings.freeze_schedule_enabled {
        "enabled"
    } else {
        "disabled"
    }
}

/// How much of a day's breaks is left, for a block that has them.
fn allowance_left(b: &BlockStatus) -> String {
    match b.config.allowance_minutes {
        0 => String::new(),
        _ => format!(
            " ({} left today)",
            format_duration(b.allowance_left.max(0.0))
        ),
    }
}

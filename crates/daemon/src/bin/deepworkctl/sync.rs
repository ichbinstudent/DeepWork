//! The same blocks on several computers (`deepworkctl sync ...`). The app does this
//! by itself; here it's for computers where nobody opens it.

use std::path::PathBuf;
use std::time::Duration;

use deepwork_core::sync::{
    self, Engine, Found, Memory, PlaceConfig, Report, SyncCode, Where, look_into,
};
use deepwork_core::{english_list, now};

use crate::CliExit;
use crate::args::{Args, YES, wrong_arguments};
use crate::commands::{Cli, Done, say};
use crate::tty::read_password;

/// How often changes are exchanged.
const EVERY: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 5000 });

const OFF: &str = "Sync is off. Turn it on with: deepworkctl sync setup <folder>";

fn names<'a>(names: impl Iterator<Item = &'a String>) -> String {
    english_list(&names.cloned().collect::<Vec<_>>())
}

/// How it went, in lines.
fn report_text(report: &Report) -> Result<String, String> {
    if let Some(problem) = &report.problem {
        return Err(problem.to_string());
    }
    if report.is_joining {
        return Ok("Waiting for the files of your other computer.".into());
    }
    let mut text = if report.others.is_empty() {
        "No other computer is there yet.".to_string()
    } else {
        let others = report.others.iter().map(|other| &other.computer.name);
        format!("Synced with {}.", names(others))
    };
    for change in &report.waiting {
        text += &format!("\n  waiting: {}", change.text);
    }
    Ok(text)
}

impl Cli<'_> {
    pub(crate) fn sync(&mut self, rest: &[&str]) -> Done {
        match rest {
            [] | ["status"] => self.sync_status(),
            ["setup", rest @ ..] => self.sync_setup(rest),
            ["code"] => {
                let (_, memory) = self.sync_memory()?;
                say!(self, "{}", memory.code())
            }
            ["now"] => {
                let mut engine = self.sync_engine()?;
                let report = engine.cycle(&self.client, now());
                self.say(report_text(&report)?)
            }
            ["run"] => self.sync_run(),
            ["sessions", on @ ("on" | "off")] => self.sync_sessions(*on == "on"),
            ["off", rest @ ..] => self.sync_off(rest),
            _ => Err(wrong_arguments("sync").into()),
        }
    }

    fn sync_path(&self) -> Result<PathBuf, CliExit> {
        let path = self.sync_memory.clone();
        path.ok_or_else(|| "sync isn't there for a service of its own (DEEPWORK_SOCKET)".into())
    }

    fn sync_memory(&self) -> Result<(PathBuf, Memory), CliExit> {
        let path = self.sync_path()?;
        let memory = Memory::load(&path)?.ok_or(OFF)?;
        Ok((path, memory))
    }

    fn sync_engine(&self) -> Result<Engine, CliExit> {
        Ok(Engine::open(&self.sync_path()?)?.ok_or(OFF)?)
    }

    fn sync_status(&mut self) -> Done {
        let path = self.sync_path()?;
        let Some(memory) = Memory::load(&path)? else {
            return self.say(OFF);
        };
        let kind = match memory.place {
            PlaceConfig::Folder { .. } => "Folder",
            PlaceConfig::WebDav(_) => "Server",
        };
        say!(self, "{kind}: {}", memory.place.address())?;
        say!(self, "This computer: {}", memory.computer.name)?;
        let found = look_into(&*memory.place.open(), Some(&memory.code()))?;
        let others = match found {
            Found::Computers(mut computers) => {
                computers.retain(|computer| computer.id != memory.computer.id);
                names(computers.iter().map(|computer| &computer.name))
            }
            _ => String::new(),
        };
        let others = if others.is_empty() {
            "none yet"
        } else {
            &others
        };
        say!(self, "Other computers: {others}")?;
        let sessions = if memory.shares_sessions { "on" } else { "off" };
        say!(self, "Run sessions on all computers: {sessions}")?;
        if Engine::open(&path).is_err() {
            return say!(self, "The DeepWork app is syncing.");
        }
        say!(
            self,
            "Nothing is syncing right now. Open the DeepWork app, or use: deepworkctl sync run"
        )
    }

    /// A line that a person types, or that is piped in.
    fn sync_answer(&mut self, question: &str, is_secret: bool) -> Result<String, CliExit> {
        if self.interactive {
            write!(self.err, "{question}: ")?;
            self.err.flush()?;
        }
        if self.interactive && is_secret {
            let secret = read_password(self.input)?;
            writeln!(self.err)?;
            return Ok(secret);
        }
        let mut line = String::new();
        self.input.read_line(&mut line)?;
        Ok(line.trim_end_matches(['\r', '\n']).to_string())
    }

    fn sync_setup(&mut self, rest: &[&str]) -> Done {
        let flags = [
            ("--join", ""),
            ("--server", "the https:// address of a WebDAV server"),
            ("--user", "your name on the server"),
        ];
        let args = Args::new("sync", rest, &flags)?;
        let path = self.sync_path()?;
        let server = args.value("--server").zip(args.value("--user"));
        let folder = match (&args.rest[..], server) {
            ([folder], None) => Some(PathBuf::from(folder)),
            ([], Some(_)) => None,
            _ => return Err(wrong_arguments("sync").into()),
        };
        let is_first = !args.has("--join");
        let code = if is_first {
            None
        } else {
            let code = self.sync_answer("Code from your other computer", false)?;
            Some(SyncCode::parse(&code)?)
        };
        let place = match (folder, server) {
            (Some(folder), _) => Where::Folder(folder),
            (None, server) => {
                let (address, user) = server.unwrap_or_default();
                Where::Server {
                    address: address.into(),
                    user: user.into(),
                    password: self.sync_answer("Password for the server", true)?,
                }
            }
        };
        let mut engine = sync::set_up(&path, place, code)?;
        let report = engine.cycle(&self.client, now());
        say!(self, "Sync is on: {}", engine.memory().place.address())?;
        if is_first {
            say!(
                self,
                "Code for your other computers: {}\nKeep it to yourself. In the app there: \
                 Settings → Sync & Backup → Add this computer.\nOr: deepworkctl sync setup \
                 --join <folder>",
                engine.memory().code()
            )?;
        }
        self.say(report_text(&report)?)?;
        say!(
            self,
            "The DeepWork app keeps your computers in sync while it runs. Without it, use: \
             deepworkctl sync run"
        )
    }

    /// Until somebody stops it.
    fn sync_run(&mut self) -> Done {
        let mut engine = self.sync_engine()?;
        let mut said = String::new();
        loop {
            let report = engine.cycle(&self.client, now());
            let text = report_text(&report).unwrap_or_else(|problem| format!("Problem: {problem}"));
            if text != said {
                self.say(&text)?;
                said = text;
            }
            std::thread::sleep(EVERY);
        }
    }

    fn sync_sessions(&mut self, on: bool) -> Done {
        let mut engine = self.sync_engine()?;
        engine.share_sessions(on);
        let report = engine.cycle(&self.client, now());
        let on = if on { "on" } else { "off" };
        say!(self, "Run sessions on all computers: {on}")?;
        self.say(report_text(&report)?)
    }

    fn sync_off(&mut self, rest: &[&str]) -> Done {
        let args = Args::new("sync", rest, &[YES])?;
        args.exactly::<0>()?;
        let path = self.sync_path()?;
        if !path.exists() {
            return self.say(OFF);
        }
        let question = "Turn off sync? Your blocks stay on all of your computers.";
        self.confirm(args.has("--yes"), question, "turn off sync")?;
        sync::turn_off(&path)?;
        say!(self, "Sync is off.")
    }
}

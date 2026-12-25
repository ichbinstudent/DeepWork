//! Answers the app and `deepworkctl`. How they connect is up to
//! [`crate::platform::serve`].

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use deepwork_core::model::{TimeZone, hash_password, system_zone, verify_password};
use deepwork_core::protocol::{ErrorCode, MAX_IPC_FRAME, Request, Response};
use deepwork_core::{Held, VERSION, now};
use serde::Deserialize;

use crate::persist::Saver;
use crate::state::{Daemon, UnlockStep, encode_ok_wire, take_non_empty_password, wire};

/// An entry of `allowed_users` in config.json: a user ID, or the SID of a user on
/// Windows ("S-1-5-21-...").
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum UserId {
    Uid(u32),
    Sid(String),
}

/// Who is connected, as the operating system says.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Caller {
    /// root, SYSTEM or an elevated administrator.
    Admin,
    #[cfg_attr(windows, allow(dead_code))]
    Uid(u32),
    #[cfg_attr(not(windows), allow(dead_code))]
    Sid(String),
}

/// How many may be connected at the same time.
const MAX_CONNECTIONS: usize = 64;
/// How often one user may be, so that nobody can keep others out. The app needs a
/// few.
const MAX_PER_USER: usize = 16;
/// How many places are kept for administrators, however many users there are.
const KEPT_FOR_ADMINS: usize = 8;
/// Every user can change this many passwords at once, then one per interval: it
/// takes a lot of computing.
const PASSWORDS: u32 = 5;
const PASSWORD_INTERVAL: Duration = Duration::from_secs(2);

pub struct Server {
    daemon: Arc<RwLock<Daemon>>,
    saver: Arc<Saver>,
    /// Who may control the service besides administrators: everyone if it's `None`.
    allowed: Option<Vec<UserId>>,
    connected: Mutex<Vec<Caller>>,
    /// Until when the password changes of each user use up their share.
    passwords: Mutex<HashMap<Caller, Instant>>,
}

/// One who is connected, and leaves when it's dropped.
pub struct Client {
    server: Arc<Server>,
    caller: Caller,
}

impl Drop for Client {
    fn drop(&mut self) {
        let mut connected = self.server.connected.lock().held();
        if let Some(i) = connected.iter().position(|c| *c == self.caller) {
            connected.swap_remove(i);
        }
    }
}

impl Server {
    pub fn new(
        daemon: Arc<RwLock<Daemon>>,
        saver: Arc<Saver>,
        allowed: Option<Vec<UserId>>,
    ) -> Arc<Self> {
        let (connected, passwords) = Default::default();
        Arc::new(Self {
            daemon,
            saver,
            allowed,
            connected,
            passwords,
        })
    }

    pub fn permits(&self, caller: &Caller) -> bool {
        let Some(allowed) = &self.allowed else {
            return true;
        };
        *caller == Caller::Admin
            || allowed.iter().any(|user| match (user, caller) {
                (UserId::Uid(user), Caller::Uid(caller)) => user == caller,
                (UserId::Sid(user), Caller::Sid(caller)) => user.eq_ignore_ascii_case(caller),
                _ => false,
            })
    }

    /// Lets `caller` in if there is room.
    pub fn connect(self: &Arc<Self>, caller: Caller) -> Option<Client> {
        let mut connected = self.connected.lock().held();
        let mut free = connected.len() < MAX_CONNECTIONS;
        if caller != Caller::Admin {
            let users = connected.iter().filter(|c| **c != Caller::Admin).count();
            let mine = connected.iter().filter(|c| **c == caller).count();
            free &= mine < MAX_PER_USER && users < MAX_CONNECTIONS - KEPT_FOR_ADMINS;
        }
        if !free {
            eprintln!("deepwork: too many connections, refusing one");
            return None;
        }
        connected.push(caller.clone());
        Some(Client {
            server: Arc::clone(self),
            caller,
        })
    }

    fn may_change_password(&self, caller: &Caller, now: Instant) -> bool {
        let mut passwords = self.passwords.lock().held();
        passwords.retain(|_, until| *until > now);
        let until = *passwords.get(caller).unwrap_or(&now) + PASSWORD_INTERVAL;
        let may = until <= now + PASSWORDS * PASSWORD_INTERVAL;
        if may {
            passwords.insert(caller.clone(), until);
        }
        may
    }

    /// The answer to a request, once what it changed is saved. Others are not kept
    /// waiting while it computes the hash of a password.
    fn answer(
        &self,
        mut request: Request,
        caller: &Caller,
        clock: impl Fn() -> (f64, f64, TimeZone),
    ) -> Vec<u8> {
        if matches!(request, Request::Ping) {
            return encode_ok_wire(VERSION);
        }
        // Finds out first whether the clock or the time zone was changed.
        let in_sync = || {
            let (now, mono, zone) = clock();
            let mut d = self.daemon.write().held();
            d.sync_clock_and_zone(now, mono, zone);
            (d, now)
        };

        let (now, mono, zone) = clock();
        let mut d = self.daemon.read().held();
        if d.needs_clock_sync(now, mono) || d.needs_zone_update(&zone, now) {
            drop(d);
            drop(in_sync());
            d = self.daemon.read().held();
        }
        if let Some(answer) = d.handle_read_to_wire(&request, now) {
            return answer;
        }
        drop(d);

        let answer = if let Request::Unlock {
            id,
            response,
            scope,
        } = request
        {
            let step = {
                let (mut d, now) = in_sync();
                d.begin_unlock(&id, &response, scope, now)
            };
            wire(&match step {
                UnlockStep::Done(answer) => answer,
                UnlockStep::VerifyPassword { hash } => {
                    let matched = verify_password(&response, &hash);
                    let (mut d, now) = in_sync();
                    d.finish_password_unlock(&id, &hash, matched, scope, now)
                }
            })
        } else {
            let password = take_non_empty_password(&mut request);
            if password.is_some() && !self.may_change_password(caller, Instant::now()) {
                let error = "Too many password changes. Try again in a moment.";
                return wire(&Response::err(error));
            }
            let hash = password.map(|password| hash_password(&password));
            let (mut d, now) = in_sync();
            d.handle_prehashed(request, hash, now)
        };
        match self.saver.save_sync() {
            Ok(()) => answer,
            Err(e) => wire(&Response::err(format!("Could not save state: {e}"))),
        }
    }
}

/// Tells someone who isn't permitted.
pub fn refuse(mut writer: impl Write) {
    let error = "You are not allowed to control DeepWork on this computer";
    let _ = writer.write_all(&wire(&Response::refusal(ErrorCode::Unauthorized, error)));
}

impl Client {
    /// Answers requests, one JSON object per line, until there are no more.
    pub fn serve(&self, reader: impl Read, mut writer: impl Write) {
        if !self.server.permits(&self.caller) {
            return refuse(writer);
        }
        let clock = || (now(), crate::steady_seconds(), system_zone());
        let mut reader = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = (&mut reader)
                .take(MAX_IPC_FRAME as u64 + 1)
                .read_until(b'\n', &mut line);
            if !matches!(read, Ok(1..)) {
                return;
            }
            let (answer, go_on) = match std::str::from_utf8(&line) {
                _ if line.len() > MAX_IPC_FRAME => (Err("Request too large".into()), false),
                Err(_) => (Err("Bad request: not UTF-8".into()), false),
                Ok(text) if text.trim().is_empty() => continue,
                Ok(text) => match serde_json::from_str(text) {
                    Ok(request) => (Ok(self.server.answer(request, &self.caller, clock)), true),
                    Err(e) => (Err(format!("Bad request: {e}")), true),
                },
            };
            let answer = answer.unwrap_or_else(|e: String| wire(&Response::err(e)));
            if writer.write_all(&answer).is_err() || !go_on {
                return;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;

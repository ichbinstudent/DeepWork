//! Request handling for one client connection. The transport (Unix socket,
//! named pipe) comes from the platform, see [`crate::platform::serve`].

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use deepwork_core::model::{TimeZone, hash_password, pin_zone, system_zone, verify_password};
use deepwork_core::protocol::{ErrorCode, Request, Response};
use serde::Deserialize;

use crate::persist::Saver;
use crate::state::{Daemon, UnlockStep};

/// An entry of `allowed_users` in config.json: a Unix user id, or on
/// Windows a full SID ("S-1-5-21-...").
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum UserId {
    Uid(u32),
    Sid(String),
}

/// Who is connecting, as the operating system reports it (never taken from
/// anything the client sends).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Caller {
    /// root, SYSTEM or an elevated administrator.
    Admin,
    #[cfg_attr(windows, allow(dead_code))]
    Uid(u32),
    #[cfg_attr(not(windows), allow(dead_code))]
    Sid(String),
}

/// Whether `caller` may control the service. Administrators always may;
/// `allowed = None` lets everyone in (only for a sandbox without a config
/// file; a missing config file on a real system leaves only administrators
/// in).
pub fn permitted(caller: Option<&Caller>, allowed: Option<&[UserId]>) -> bool {
    match (caller, allowed) {
        (None, _) => false,
        (Some(Caller::Admin), _) => true,
        (Some(_), None) => true,
        (Some(Caller::Uid(uid)), Some(list)) => list.contains(&UserId::Uid(*uid)),
        (Some(Caller::Sid(sid)), Some(list)) => list
            .iter()
            .any(|a| matches!(a, UserId::Sid(s) if s.eq_ignore_ascii_case(sid))),
    }
}

/// Requests longer than this are refused (blocks with thousands of sites
/// stay far below it).
const MAX_REQUEST: usize = 4 << 20;
/// Connections served at the same time; more are closed right away.
const MAX_CONNECTIONS: usize = 64;
/// How many of them one user may have (the app needs a few), so that a user
/// can't keep the others out.
const MAX_PER_USER: usize = 16;
/// How many are kept for administrators, however many users there are.
const KEPT_FOR_ADMINS: usize = 8;

/// The connections being served, by caller.
pub struct Slots(Mutex<Vec<Caller>>);

static SLOTS: Slots = Slots::new();

/// A place among the [`MAX_CONNECTIONS`]; freed when dropped.
pub struct Slot {
    slots: &'static Slots,
    caller: Caller,
}

impl Slot {
    pub fn take(caller: &Caller) -> Option<Slot> {
        SLOTS.take(caller)
    }
}

impl Slots {
    const fn new() -> Slots {
        Slots(Mutex::new(Vec::new()))
    }

    fn take(&'static self, caller: &Caller) -> Option<Slot> {
        let mut taken = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut free = taken.len() < MAX_CONNECTIONS;
        if *caller != Caller::Admin {
            let users = taken.iter().filter(|c| **c != Caller::Admin).count();
            let mine = taken.iter().filter(|c| *c == caller).count();
            free &= mine < MAX_PER_USER && users < MAX_CONNECTIONS - KEPT_FOR_ADMINS;
        }
        if !free {
            eprintln!("deepwork: too many connections, refusing one");
            return None;
        }
        taken.push(caller.clone());
        Some(Slot {
            slots: self,
            caller: caller.clone(),
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut taken = self.slots.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = taken.iter().position(|c| *c == self.caller) {
            taken.swap_remove(i);
        }
    }
}

fn encode_wire(resp: &Response) -> Vec<u8> {
    let mut out = serde_json::to_vec(resp).unwrap_or_default();
    out.push(b'\n');
    out
}

fn encode_ok_wire<T: serde::Serialize>(v: T) -> Vec<u8> {
    let mut out = serde_json::to_vec(&Response::typed_ok(v)).unwrap_or_default();
    out.push(b'\n');
    out
}

fn send(writer: &mut impl Write, resp: &Response) -> bool {
    writer.write_all(&encode_wire(resp)).is_ok()
}

/// How many password-hashing requests one caller may burst before throttling.
const HASH_BURST: u32 = 5;
/// Refill interval per password-hashing token for a caller.
const HASH_REFILL_INTERVAL: Duration = Duration::from_secs(2);
/// Maximum tracked caller buckets before pruning idle full entries.
const MAX_HASH_BUCKETS: usize = 256;

struct HashBucket {
    tokens: f64,
    last: Instant,
}

/// Per-caller token bucket limiting how fast a single caller can trigger
/// expensive PBKDF2 password hashing on `CreateBlock` / `UpdateBlock`.
pub struct HashRateLimiter {
    burst: f64,
    refill_per_sec: f64,
    buckets: Mutex<HashMap<Caller, HashBucket>>,
}

impl HashRateLimiter {
    pub fn new(burst: u32, refill_interval: Duration) -> Self {
        Self {
            burst: burst as f64,
            refill_per_sec: 1.0 / refill_interval.as_secs_f64(),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn check(&self, caller: &Caller) -> bool {
        self.check_at(caller, Instant::now())
    }

    pub fn check_at(&self, caller: &Caller, now: Instant) -> bool {
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if buckets.len() >= MAX_HASH_BUCKETS {
            let burst = self.burst;
            let rate = self.refill_per_sec;
            buckets.retain(|_, b| {
                let elapsed = now.saturating_duration_since(b.last).as_secs_f64();
                (b.tokens + elapsed * rate) < burst
            });
        }
        let bucket = buckets.entry(caller.clone()).or_insert(HashBucket {
            tokens: self.burst,
            last: now,
        });
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.refill_per_sec).min(self.burst);
        bucket.last = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

fn hash_limiter() -> &'static HashRateLimiter {
    static LIMITER: OnceLock<HashRateLimiter> = OnceLock::new();
    LIMITER.get_or_init(|| HashRateLimiter::new(HASH_BURST, HASH_REFILL_INTERVAL))
}

struct VerifyGuard<'a> {
    daemon: &'a RwLock<Daemon>,
    id: String,
    active: bool,
}

impl<'a> VerifyGuard<'a> {
    fn new(daemon: &'a RwLock<Daemon>, id: String) -> Self {
        Self {
            daemon,
            id,
            active: true,
        }
    }

    fn defuse(&mut self) {
        self.active = false;
    }
}

impl Drop for VerifyGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.daemon
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .cancel_password_unlock(&self.id);
        }
    }
}

fn dispatch_request(
    req: Request,
    daemon: &RwLock<Daemon>,
    saver: Option<&Saver>,
    caller: Option<&Caller>,
    limiter: &HashRateLimiter,
) -> Vec<u8> {
    dispatch_request_with_clock(req, daemon, saver, caller, limiter, || {
        (deepwork_core::now(), crate::steady_seconds(), system_zone())
    })
}

fn dispatch_request_with_clock(
    req: Request,
    daemon: &RwLock<Daemon>,
    saver: Option<&Saver>,
    caller: Option<&Caller>,
    limiter: &HashRateLimiter,
    clock: impl Fn() -> (f64, f64, TimeZone),
) -> Vec<u8> {
    if matches!(req, Request::Ping) {
        return encode_ok_wire(deepwork_core::VERSION);
    }

    if matches!(
        req,
        Request::Status { .. } | Request::Events { .. } | Request::Stats { .. }
    ) {
        let (now, mono, zone) = clock();
        pin_zone(zone.clone());
        {
            let d = daemon.read().unwrap_or_else(|e| e.into_inner());
            if !d.needs_clock_sync(now, mono) && !d.needs_zone_update(&zone, now) {
                return d
                    .handle_read_to_wire(&req, now)
                    .expect("read-only request handled under read lock");
            }
        }
        let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
        d.sync_clock_and_zone(now, mono, zone);
        return d
            .handle_read_to_wire(&req, now)
            .expect("read-only request handled under write lock");
    }

    let wire = match req {
        Request::CreateBlock { config, password } => {
            let prehashed = match password.filter(|p| !p.is_empty()) {
                Some(p) => {
                    if let Some(c) = caller
                        && !limiter.check(c)
                    {
                        return encode_wire(&Response::err(
                            "Too many password changes. Try again in a moment.",
                        ));
                    }
                    Some(hash_password(&p))
                }
                None => None,
            };
            let (now, mono, zone) = clock();
            let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
            d.sync_clock_and_zone(now, mono, zone);
            d.handle_prehashed_to_wire_synced(
                Request::CreateBlock {
                    config,
                    password: None,
                },
                prehashed,
                now,
            )
        }
        Request::UpdateBlock {
            id,
            config,
            password,
        } => {
            let prehashed = match password.filter(|p| !p.is_empty()) {
                Some(p) => {
                    if let Some(c) = caller
                        && !limiter.check(c)
                    {
                        return encode_wire(&Response::err(
                            "Too many password changes. Try again in a moment.",
                        ));
                    }
                    Some(hash_password(&p))
                }
                None => None,
            };
            let (now, mono, zone) = clock();
            let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
            d.sync_clock_and_zone(now, mono, zone);
            d.handle_prehashed_to_wire_synced(
                Request::UpdateBlock {
                    id,
                    config,
                    password: None,
                },
                prehashed,
                now,
            )
        }
        Request::Unlock {
            id,
            response,
            scope,
        } => {
            let (now, mono, zone) = clock();
            let step = {
                let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
                d.sync_clock_and_zone(now, mono, zone);
                d.begin_unlock_synced(&id, &response, scope, now)
            };
            let resp = match step {
                UnlockStep::Done(resp) => resp,
                UnlockStep::VerifyPassword { hash } => {
                    let mut guard = VerifyGuard::new(daemon, id.clone());
                    let matched = verify_password(&response, &hash);
                    guard.defuse();
                    let (now2, mono2, zone2) = clock();
                    let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
                    d.sync_clock_and_zone(now2, mono2, zone2);
                    d.finish_password_unlock_synced(&id, &hash, matched, scope, now2)
                }
            };
            encode_wire(&resp)
        }
        other => {
            let (now, mono, zone) = clock();
            let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
            d.sync_clock_and_zone(now, mono, zone);
            d.handle_prehashed_to_wire_synced(other, None, now)
        }
    };

    if let Some(saver) = saver
        && let Err(e) = saver.save_sync(daemon)
    {
        return encode_wire(&Response::err(format!("Could not save state: {e}")));
    }

    wire
}

/// Answer newline-delimited JSON requests until the client disconnects,
/// flushing critical mutations synchronously via `saver` before replying.
/// Callers that aren't permitted get one refusal and are disconnected.
pub fn handle_conn_with_saver(
    reader: impl Read,
    writer: impl Write,
    daemon: Arc<RwLock<Daemon>>,
    saver: Arc<Saver>,
    caller: Option<Caller>,
    permitted: bool,
) {
    handle_conn_inner(
        reader,
        writer,
        daemon,
        Some(saver.as_ref()),
        caller,
        permitted,
        hash_limiter(),
    );
}

#[cfg(test)]
pub fn handle_conn(
    reader: impl Read,
    writer: impl Write,
    daemon: Arc<RwLock<Daemon>>,
    caller: Option<Caller>,
    permitted: bool,
) {
    handle_conn_inner(
        reader,
        writer,
        daemon,
        None,
        caller,
        permitted,
        hash_limiter(),
    );
}

#[cfg(test)]
fn handle_conn_with_limiter(
    reader: impl Read,
    writer: impl Write,
    daemon: Arc<RwLock<Daemon>>,
    caller: Option<Caller>,
    permitted: bool,
    limiter: &HashRateLimiter,
) {
    handle_conn_inner(reader, writer, daemon, None, caller, permitted, limiter);
}

fn handle_conn_inner(
    reader: impl Read,
    mut writer: impl Write,
    daemon: Arc<RwLock<Daemon>>,
    saver: Option<&Saver>,
    caller: Option<Caller>,
    permitted: bool,
    limiter: &HashRateLimiter,
) {
    if !permitted {
        send(
            &mut writer,
            &Response::refusal(
                ErrorCode::Unauthorized,
                "You are not allowed to control DeepWork on this computer",
            ),
        );
        return;
    }
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader)
            .take(MAX_REQUEST as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.len() > MAX_REQUEST {
            send(&mut writer, &Response::err("Request too large"));
            break;
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            send(&mut writer, &Response::err("Bad request: not UTF-8"));
            break;
        };
        if text.trim().is_empty() {
            continue;
        }
        let out = match serde_json::from_str::<Request>(text) {
            Ok(req) => dispatch_request(req, &daemon, saver, caller.as_ref(), limiter),
            Err(e) => encode_wire(&Response::err(format!("Bad request: {e}"))),
        };
        if writer.write_all(&out).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests;

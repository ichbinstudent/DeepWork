//! Persistent per-session helper protocol and worker lifecycle manager.
//!
//! When DeepWork runs as a Windows service in Session 0, it cannot directly
//! inspect or close interactive desktop windows. Instead of spawning one-shot
//! helper processes on every tick, [`SessionGuardManager`] maintains at most
//! one persistent `--session-guard` helper process per active user session over
//! private anonymous stdio pipes using newline-delimited JSON.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read, Write};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::platform::{ForegroundWindow, UserActivity, WindowClose};

/// Minimum interval between Session 0 polls for user activity / foreground PID.
pub const ACTIVITY_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Discard stale cached user-session activity reports after this duration.
pub const ACTIVITY_CACHE_TTL: Duration = Duration::from_secs(15);
/// Maximum time a helper may take to answer a queued request before it is
/// considered stalled and terminated.
pub const WORKER_IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Initial backoff after a helper spawn failure or unexpected exit.
pub const INITIAL_SPAWN_BACKOFF: Duration = Duration::from_secs(1);
/// Upper bound on per-session helper respawn backoff when a previously healthy
/// worker exits unexpectedly or window-title enforcement is active.
pub const MAX_ENFORCEMENT_BACKOFF: Duration = Duration::from_secs(5);
/// Upper bound on per-session helper respawn backoff.
pub const MAX_SPAWN_BACKOFF: Duration = Duration::from_secs(30);
/// Minimum interval between one-shot window-title close fallback invocations
/// per session while the persistent helper is unavailable.
pub const FALLBACK_CLOSE_INTERVAL: Duration = Duration::from_secs(2);
/// Maximum byte length of a single newline-delimited JSON request line.
pub const MAX_REQUEST_LINE_BYTES: usize = 1024 * 1024;
/// Maximum byte length of a single newline-delimited JSON response line.
pub const MAX_RESPONSE_LINE_BYTES: usize = 1024 * 1024;

/// Bounded per-worker request channel capacity (holds at most one activity
/// poll and one window-title close batch with headroom).
const WORKER_CHANNEL_CAPACITY: usize = 4;

/// Activity snapshot produced inside an interactive user session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionActivityReport {
    pub foreground_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_title: Option<String>,
    pub idle_ms: Option<u64>,
    pub locked: bool,
}

/// Wire representation of a [`WindowClose`] returned by a session helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireWindowClose {
    pub title: String,
    pub rule: String,
    pub block: String,
}

impl From<WindowClose> for WireWindowClose {
    fn from(value: WindowClose) -> Self {
        Self {
            title: value.title,
            rule: value.rule,
            block: value.block,
        }
    }
}

impl From<WireWindowClose> for WindowClose {
    fn from(value: WireWindowClose) -> Self {
        Self {
            title: value.title,
            rule: value.rule,
            block: value.block,
        }
    }
}

/// Request sent from the Session 0 service to a persistent per-session helper
/// as a single newline-delimited JSON line on stdin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GuardRequest {
    QueryActivity,
    CloseTitles { rules: Vec<(String, String)> },
    MinimizePid { pid: u32 },
}

/// Response sent from a persistent per-session helper back to Session 0 as a
/// single newline-delimited JSON line on stdout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GuardResponse {
    Activity { report: SessionActivityReport },
    ClosedTitles { closed: Vec<WireWindowClose> },
    Minimized { ok: bool },
}

/// Read a single newline-delimited UTF-8 line without allocating beyond
/// `max_bytes + 1` bytes. Returns `Ok(None)` on clean EOF.
pub fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    let n = reader.take(limit).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("pipe message exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    let line = String::from_utf8(buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid UTF-8: {e}")))?;
    Ok(Some(line))
}

/// Write a single newline-delimited JSON payload, rejecting lines that exceed
/// `max_bytes` (including the trailing newline).
pub fn write_bounded_line<W: Write>(
    writer: &mut W,
    payload: &str,
    max_bytes: usize,
) -> io::Result<()> {
    if payload.len().saturating_add(1) > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("pipe message exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    writer.write_all(payload.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// Convenience wrapper around [`run_session_guard_loop_with_minimize`] used in
/// tests that do not exercise [`GuardRequest::MinimizePid`].
#[cfg(test)]
pub fn run_session_guard_loop<R, W, FActivity, FClose>(
    reader: R,
    writer: W,
    query_activity: FActivity,
    close_titles: FClose,
) -> io::Result<()>
where
    R: BufRead,
    W: Write,
    FActivity: FnMut() -> SessionActivityReport,
    FClose: FnMut(&[(String, String)]) -> Vec<WindowClose>,
{
    run_session_guard_loop_with_minimize(reader, writer, query_activity, close_titles, |_| false)
}

/// Main request/response loop run inside the persistent `--session-guard`
/// user-session helper process.
///
/// Reads newline-delimited [`GuardRequest`] JSON lines from `reader`, invokes
/// `query_activity`, `close_titles`, or `minimize_pid`, and writes
/// newline-delimited [`GuardResponse`] JSON lines to `writer`. Exits cleanly
/// with `Ok(())` when `reader` reaches EOF.
pub fn run_session_guard_loop_with_minimize<R, W, FActivity, FClose, FMinimize>(
    mut reader: R,
    mut writer: W,
    mut query_activity: FActivity,
    mut close_titles: FClose,
    mut minimize_pid: FMinimize,
) -> io::Result<()>
where
    R: BufRead,
    W: Write,
    FActivity: FnMut() -> SessionActivityReport,
    FClose: FnMut(&[(String, String)]) -> Vec<WindowClose>,
    FMinimize: FnMut(u32) -> bool,
{
    while let Some(line) = read_bounded_line(&mut reader, MAX_REQUEST_LINE_BYTES)? {
        if line.trim().is_empty() {
            continue;
        }
        let req: GuardRequest = serde_json::from_str(&line).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid session-guard request: {e}"),
            )
        })?;
        let resp = match req {
            GuardRequest::QueryActivity => GuardResponse::Activity {
                report: query_activity(),
            },
            GuardRequest::CloseTitles { rules } => GuardResponse::ClosedTitles {
                closed: close_titles(&rules)
                    .into_iter()
                    .map(WireWindowClose::from)
                    .collect(),
            },
            GuardRequest::MinimizePid { pid } => GuardResponse::Minimized {
                ok: minimize_pid(pid),
            },
        };
        let encoded = serde_json::to_string(&resp).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("cannot serialize session-guard response: {e}"),
            )
        })?;
        write_bounded_line(&mut writer, &encoded, MAX_RESPONSE_LINE_BYTES)?;
    }
    Ok(())
}

/// Control handle used to terminate a stalled or orphaned helper process.
pub trait HelperControl: Send + Sync {
    fn terminate(&self);
}

/// Live pipe handles and termination control for a spawned session helper.
pub struct SpawnedHelper {
    pub stdin: Box<dyn Write + Send>,
    pub stdout: Box<dyn BufRead + Send>,
    pub control: Arc<dyn HelperControl>,
}

/// Platform hooks used by [`SessionGuardManager`].
pub trait SessionGuardBackend: Send {
    /// Current process's interactive user session ID, or `None` when running
    /// as a service in Session 0.
    fn current_session_id(&self) -> Option<u32>;

    /// Active interactive user sessions (excluding Session 0).
    fn active_user_sessions(&self) -> Result<Vec<u32>, String>;

    /// Query foreground PID, idle time, and lock state directly in the current
    /// interactive session.
    fn query_activity_local(&self) -> SessionActivityReport;

    /// Close matching windows directly in the current interactive session.
    fn close_titles_local(&self, rules: &[(String, String)]) -> Vec<WindowClose>;

    /// Minimize visible windows belonging to `pid` directly in the current
    /// interactive session.
    fn minimize_pid_local(&self, _pid: u32) -> bool {
        false
    }

    /// Spawn a persistent `--session-guard` helper inside `session_id`.
    fn spawn_helper(&self, session_id: u32) -> Result<SpawnedHelper, String>;

    /// Best-effort one-shot window-title close fallback inside `session_id`
    /// used when the persistent `--session-guard` worker is unavailable (for
    /// example during respawn backoff).
    fn close_titles_fallback(
        &self,
        session_id: u32,
        rules: &[(String, String)],
    ) -> Vec<WindowClose>;
}

enum WorkerEvent {
    Activity {
        session: u32,
        worker_id: u64,
        report: SessionActivityReport,
    },
    ClosedTitles {
        session: u32,
        worker_id: u64,
        closed: Vec<WindowClose>,
    },
    Minimized {
        session: u32,
        worker_id: u64,
    },
    Exited {
        session: u32,
        worker_id: u64,
    },
}

struct SessionWorker {
    id: u64,
    req_tx: mpsc::SyncSender<GuardRequest>,
    control: Arc<dyn HelperControl>,
    activity_pending: bool,
    close_pending: bool,
    busy_since: Option<Instant>,
    healthy: bool,
}

#[derive(Debug, Clone, Copy)]
struct BackoffState {
    failures: u32,
    failed_at: Instant,
    next_spawn_at: Instant,
}

/// Non-blocking coordinator for persistent per-session helper workers.
pub struct SessionGuardManager<B: SessionGuardBackend> {
    backend: B,
    workers: HashMap<u32, SessionWorker>,
    backoff: HashMap<u32, BackoffState>,
    healthy_sessions: HashSet<u32>,
    last_fallback_close: HashMap<u32, Instant>,
    event_tx: mpsc::Sender<WorkerEvent>,
    event_rx: mpsc::Receiver<WorkerEvent>,
    last_activity_poll: Option<Instant>,
    cached_reports: HashMap<u32, (Instant, SessionActivityReport)>,
    pending_closes: Vec<WindowClose>,
    next_worker_id: u64,
    worker_io_timeout: Duration,
    initial_backoff: Duration,
    max_enforcement_backoff: Duration,
    max_backoff: Duration,
    fallback_close_interval: Duration,
}

impl<B: SessionGuardBackend> SessionGuardManager<B> {
    pub fn new(backend: B) -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            backend,
            workers: HashMap::new(),
            backoff: HashMap::new(),
            healthy_sessions: HashSet::new(),
            last_fallback_close: HashMap::new(),
            event_tx,
            event_rx,
            last_activity_poll: None,
            cached_reports: HashMap::new(),
            pending_closes: Vec::new(),
            next_worker_id: 1,
            worker_io_timeout: WORKER_IO_TIMEOUT,
            initial_backoff: INITIAL_SPAWN_BACKOFF,
            max_enforcement_backoff: MAX_ENFORCEMENT_BACKOFF,
            max_backoff: MAX_SPAWN_BACKOFF,
            fallback_close_interval: FALLBACK_CLOSE_INTERVAL,
        }
    }

    pub fn close_matching(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
        self.close_matching_at(rules, Instant::now())
    }

    pub fn foreground_pids(&mut self) -> Option<HashSet<u32>> {
        self.foreground_pids_at(Instant::now())
    }

    pub fn user_activity(&mut self) -> Option<UserActivity> {
        self.user_activity_at(Instant::now())
    }

    pub fn foreground_window(&mut self) -> Option<ForegroundWindow> {
        self.foreground_window_at(Instant::now())
    }

    pub fn minimize_pid(&mut self, pid: u32) -> bool {
        self.minimize_pid_at(pid, Instant::now())
    }

    pub(crate) fn close_matching_at(
        &mut self,
        rules: &[(String, String)],
        now: Instant,
    ) -> Vec<WindowClose> {
        self.drain_events(now);
        let mut closed = std::mem::take(&mut self.pending_closes);
        if rules.is_empty() {
            return closed;
        }
        if self.backend.current_session_id().is_some() {
            closed.extend(self.backend.close_titles_local(rules));
            return closed;
        }
        let Some(sessions) = self.sync_active_sessions(now) else {
            return closed;
        };
        for session in sessions {
            if !self.ensure_worker(session, now, true) {
                closed.extend(self.maybe_close_titles_fallback(session, rules, now));
                continue;
            }
            let failed = {
                let Some(worker) = self.workers.get_mut(&session) else {
                    continue;
                };
                if worker.close_pending {
                    continue;
                }
                match worker.req_tx.try_send(GuardRequest::CloseTitles {
                    rules: rules.to_vec(),
                }) {
                    Ok(()) => {
                        worker.close_pending = true;
                        worker.busy_since.get_or_insert(now);
                        false
                    }
                    Err(mpsc::TrySendError::Full(_)) => false,
                    Err(mpsc::TrySendError::Disconnected(_)) => true,
                }
            };
            if failed {
                self.remove_failed_worker(session, now, false, true);
                closed.extend(self.maybe_close_titles_fallback(session, rules, now));
            }
        }
        closed
    }

    pub(crate) fn foreground_pids_at(&mut self, now: Instant) -> Option<HashSet<u32>> {
        self.poll_session_activity_at(now);
        if self.cached_reports.is_empty() {
            return None;
        }
        let mut pids = HashSet::new();
        for (_, report) in self.cached_reports.values() {
            if !report.locked
                && let Some(pid) = report.foreground_pid
            {
                pids.insert(pid);
            }
        }
        Some(pids)
    }

    pub(crate) fn foreground_window_at(&mut self, now: Instant) -> Option<ForegroundWindow> {
        self.poll_session_activity_at(now);
        self.cached_reports
            .values()
            .filter(|(_, report)| !report.locked)
            .min_by_key(|(_, report)| report.idle_ms.unwrap_or(u64::MAX))
            .and_then(|(_, report)| {
                let pid = report.foreground_pid?;
                let title = report.foreground_title.clone().unwrap_or_default();
                Some(ForegroundWindow { pid, title })
            })
    }

    pub(crate) fn minimize_pid_at(&mut self, pid: u32, now: Instant) -> bool {
        self.drain_events(now);
        if self.backend.current_session_id().is_some() {
            return self.backend.minimize_pid_local(pid);
        }
        let Some(sessions) = self.sync_active_sessions(now) else {
            return false;
        };
        let mut dispatched = false;
        for session in sessions {
            if !self.ensure_worker(session, now, true) {
                continue;
            }
            let failed = {
                let Some(worker) = self.workers.get_mut(&session) else {
                    continue;
                };
                match worker.req_tx.try_send(GuardRequest::MinimizePid { pid }) {
                    Ok(()) => {
                        worker.busy_since.get_or_insert(now);
                        dispatched = true;
                        false
                    }
                    Err(mpsc::TrySendError::Full(_)) => false,
                    Err(mpsc::TrySendError::Disconnected(_)) => true,
                }
            };
            if failed {
                self.remove_failed_worker(session, now, false, false);
            }
        }
        dispatched
    }

    pub(crate) fn user_activity_at(&mut self, now: Instant) -> Option<UserActivity> {
        self.poll_session_activity_at(now);
        if self.cached_reports.is_empty() {
            return None;
        }
        let mut any_unlocked = false;
        let mut min_idle: Option<Duration> = None;
        for (_, report) in self.cached_reports.values() {
            if report.locked {
                continue;
            }
            any_unlocked = true;
            if let Some(ms) = report.idle_ms {
                let d = Duration::from_millis(ms);
                min_idle = Some(match min_idle {
                    Some(prev) => prev.min(d),
                    None => d,
                });
            }
        }
        if !any_unlocked {
            return Some(UserActivity {
                locked: true,
                idle_for: None,
            });
        }
        Some(UserActivity {
            locked: false,
            idle_for: min_idle,
        })
    }

    pub(crate) fn poll_session_activity_at(&mut self, now: Instant) {
        self.drain_events(now);
        self.cached_reports
            .retain(|_, (ts, _)| now.saturating_duration_since(*ts) <= ACTIVITY_CACHE_TTL);

        if let Some(session) = self.backend.current_session_id() {
            if self
                .last_activity_poll
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1))
            {
                self.last_activity_poll = Some(now);
                let report = self.backend.query_activity_local();
                self.cached_reports.insert(session, (now, report));
            }
            return;
        }

        if self
            .last_activity_poll
            .is_some_and(|t| now.saturating_duration_since(t) < ACTIVITY_POLL_INTERVAL)
        {
            return;
        }
        self.last_activity_poll = Some(now);

        let Some(sessions) = self.sync_active_sessions(now) else {
            return;
        };
        for session in sessions {
            if !self.ensure_worker(session, now, false) {
                continue;
            }
            let failed = {
                let Some(worker) = self.workers.get_mut(&session) else {
                    continue;
                };
                if worker.activity_pending {
                    continue;
                }
                match worker.req_tx.try_send(GuardRequest::QueryActivity) {
                    Ok(()) => {
                        worker.activity_pending = true;
                        worker.busy_since.get_or_insert(now);
                        false
                    }
                    Err(mpsc::TrySendError::Full(_)) => false,
                    Err(mpsc::TrySendError::Disconnected(_)) => true,
                }
            };
            if failed {
                self.remove_failed_worker(session, now, false, false);
            }
        }
    }

    fn drain_events(&mut self, now: Instant) {
        while let Ok(event) = self.event_rx.try_recv() {
            match event {
                WorkerEvent::Activity {
                    session,
                    worker_id,
                    report,
                } => {
                    let Some(worker) = self.workers.get_mut(&session) else {
                        continue;
                    };
                    if worker.id != worker_id {
                        continue;
                    }
                    worker.activity_pending = false;
                    worker.busy_since = worker.close_pending.then_some(now);
                    worker.healthy = true;
                    self.healthy_sessions.insert(session);
                    self.cached_reports.insert(session, (now, report));
                    self.backoff.remove(&session);
                    self.last_fallback_close.remove(&session);
                }
                WorkerEvent::ClosedTitles {
                    session,
                    worker_id,
                    mut closed,
                } => {
                    let Some(worker) = self.workers.get_mut(&session) else {
                        continue;
                    };
                    if worker.id != worker_id {
                        continue;
                    }
                    worker.close_pending = false;
                    worker.busy_since = worker.activity_pending.then_some(now);
                    worker.healthy = true;
                    self.healthy_sessions.insert(session);
                    self.pending_closes.append(&mut closed);
                    self.backoff.remove(&session);
                    self.last_fallback_close.remove(&session);
                }
                WorkerEvent::Minimized { session, worker_id } => {
                    if let Some(worker) = self.workers.get_mut(&session)
                        && worker.id == worker_id
                    {
                        worker.busy_since =
                            (worker.activity_pending || worker.close_pending).then_some(now);
                        worker.healthy = true;
                    }
                }
                WorkerEvent::Exited { session, worker_id } => {
                    let matches = self
                        .workers
                        .get(&session)
                        .is_some_and(|w| w.id == worker_id);
                    if matches {
                        self.remove_failed_worker(session, now, false, false);
                    }
                }
            }
        }

        let stalled: Vec<u32> = self
            .workers
            .iter()
            .filter_map(|(&session, worker)| {
                worker
                    .busy_since
                    .is_some_and(|since| {
                        now.saturating_duration_since(since) >= self.worker_io_timeout
                    })
                    .then_some(session)
            })
            .collect();
        for session in stalled {
            eprintln!(
                "deepwork: session {session} guard helper timed out after {} ms; restarting",
                self.worker_io_timeout.as_millis()
            );
            self.remove_failed_worker(session, now, true, false);
        }
    }

    fn sync_active_sessions(&mut self, _now: Instant) -> Option<Vec<u32>> {
        let sessions = match self.backend.active_user_sessions() {
            Ok(sessions) => sessions,
            Err(err) => {
                eprintln!("deepwork: cannot enumerate active user sessions: {err}");
                return None;
            }
        };
        let active_set: HashSet<u32> = sessions.iter().copied().collect();
        self.cached_reports
            .retain(|session, _| active_set.contains(session));
        self.backoff
            .retain(|session, _| active_set.contains(session));
        self.healthy_sessions
            .retain(|session| active_set.contains(session));
        self.last_fallback_close
            .retain(|session, _| active_set.contains(session));

        let ended: Vec<u32> = self
            .workers
            .keys()
            .copied()
            .filter(|s| !active_set.contains(s))
            .collect();
        for session in ended {
            if let Some(worker) = self.workers.remove(&session)
                && worker.busy_since.is_some()
            {
                worker.control.terminate();
            }
        }
        Some(sessions)
    }

    fn ensure_worker(&mut self, session: u32, now: Instant, enforcing: bool) -> bool {
        if self.workers.contains_key(&session) {
            return true;
        }
        if let Some(state) = self.backoff.get(&session) {
            let effective_next_spawn = if enforcing {
                state
                    .next_spawn_at
                    .min(state.failed_at + self.max_enforcement_backoff)
            } else {
                state.next_spawn_at
            };
            if now < effective_next_spawn {
                return false;
            }
        }
        match self.backend.spawn_helper(session) {
            Ok(SpawnedHelper {
                stdin,
                stdout,
                control,
            }) => {
                let worker_id = self.next_worker_id;
                self.next_worker_id = self.next_worker_id.wrapping_add(1);
                let (req_tx, req_rx) = mpsc::sync_channel(WORKER_CHANNEL_CAPACITY);
                let event_tx = self.event_tx.clone();
                std::thread::spawn(move || {
                    run_worker_thread(session, worker_id, stdin, stdout, req_rx, event_tx);
                });
                self.workers.insert(
                    session,
                    SessionWorker {
                        id: worker_id,
                        req_tx,
                        control,
                        activity_pending: false,
                        close_pending: false,
                        busy_since: None,
                        healthy: false,
                    },
                );
                true
            }
            Err(err) => {
                eprintln!("deepwork: cannot start session {session} guard helper: {err}");
                self.record_failure(session, now, enforcing);
                false
            }
        }
    }

    fn maybe_close_titles_fallback(
        &mut self,
        session: u32,
        rules: &[(String, String)],
        now: Instant,
    ) -> Vec<WindowClose> {
        if self
            .last_fallback_close
            .get(&session)
            .is_some_and(|last| now.saturating_duration_since(*last) < self.fallback_close_interval)
        {
            return Vec::new();
        }
        self.last_fallback_close.insert(session, now);
        self.backend.close_titles_fallback(session, rules)
    }

    fn remove_failed_worker(
        &mut self,
        session: u32,
        now: Instant,
        terminate: bool,
        enforcing: bool,
    ) {
        let was_healthy = if let Some(worker) = self.workers.remove(&session) {
            if terminate {
                worker.control.terminate();
            }
            worker.healthy
        } else {
            false
        };
        if was_healthy {
            // A previously healthy worker exited unexpectedly; reset escalation
            // so recovery starts from the initial backoff.
            self.backoff.remove(&session);
        }
        self.record_failure(session, now, enforcing);
    }

    fn record_failure(&mut self, session: u32, now: Instant, enforcing: bool) {
        let failures = self
            .backoff
            .get(&session)
            .map_or(1, |s| s.failures.saturating_add(1));
        let shift = failures.saturating_sub(1).min(10);
        let cap = if enforcing || self.healthy_sessions.contains(&session) {
            self.max_enforcement_backoff
        } else {
            self.max_backoff
        };
        let delay = self.initial_backoff.saturating_mul(1u32 << shift).min(cap);
        self.backoff.insert(
            session,
            BackoffState {
                failures,
                failed_at: now,
                next_spawn_at: now + delay,
            },
        );
    }
}

impl<B: SessionGuardBackend> Drop for SessionGuardManager<B> {
    fn drop(&mut self) {
        for (_, worker) in self.workers.drain() {
            if worker.busy_since.is_some() {
                worker.control.terminate();
            }
        }
    }
}

fn run_worker_thread(
    session: u32,
    worker_id: u64,
    mut stdin: Box<dyn Write + Send>,
    mut stdout: Box<dyn BufRead + Send>,
    req_rx: mpsc::Receiver<GuardRequest>,
    event_tx: mpsc::Sender<WorkerEvent>,
) {
    while let Ok(req) = req_rx.recv() {
        let Ok(line) = serde_json::to_string(&req) else {
            break;
        };
        if line.len().saturating_add(1) > MAX_REQUEST_LINE_BYTES {
            let event = match req {
                GuardRequest::QueryActivity => WorkerEvent::Activity {
                    session,
                    worker_id,
                    report: SessionActivityReport::default(),
                },
                GuardRequest::CloseTitles { .. } => WorkerEvent::ClosedTitles {
                    session,
                    worker_id,
                    closed: Vec::new(),
                },
                GuardRequest::MinimizePid { .. } => WorkerEvent::Minimized { session, worker_id },
            };
            if event_tx.send(event).is_err() {
                break;
            }
            continue;
        }
        if write_bounded_line(&mut stdin, &line, MAX_REQUEST_LINE_BYTES).is_err() {
            break;
        }
        let Ok(Some(resp_line)) = read_bounded_line(&mut stdout, MAX_RESPONSE_LINE_BYTES) else {
            break;
        };
        let Ok(resp) = serde_json::from_str::<GuardResponse>(&resp_line) else {
            break;
        };
        let event = match resp {
            GuardResponse::Activity { report } => WorkerEvent::Activity {
                session,
                worker_id,
                report,
            },
            GuardResponse::ClosedTitles { closed } => WorkerEvent::ClosedTitles {
                session,
                worker_id,
                closed: closed.into_iter().map(WindowClose::from).collect(),
            },
            GuardResponse::Minimized { .. } => WorkerEvent::Minimized { session, worker_id },
        };
        if event_tx.send(event).is_err() {
            break;
        }
    }
    // Dropping `stdin` closes the parent write end of the pipe, signaling EOF
    // so the helper exits cleanly if it is still running.
    drop(stdin);
    let _ = event_tx.send(WorkerEvent::Exited { session, worker_id });
}

#[cfg(test)]
mod tests;

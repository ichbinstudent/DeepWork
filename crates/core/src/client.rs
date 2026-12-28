//! Blocking client for the daemon socket.

use crate::Held;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::sync::Mutex;

use serde::de::DeserializeOwned;

use crate::coach::{
    CoachActionKind, CoachInsights, CoachResetScope, CoachSessionSetup, CoachStatus, CoachTarget,
    ContextWeight, ParkingItemStatus, ParkingLotItem, PostSessionReview, RatedTitle, RulePin,
};
use crate::model::{BlockConfig, CustomList, PomodoroOverride};
use crate::protocol::{
    ErrorCode, Event, ExportBundle, ImportMode, ImportReport, MAX_IPC_FRAME, Request, Response,
    SessionHistoryPage, SessionRecord, Stats, Status, socket_path,
};

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = std::fs::File;

const MSG_NOT_RUNNING: &str = "the service isn't running. Is DeepWork installed?";
const MSG_PERMISSION_DENIED: &str = "you aren't allowed to connect to it";
const MSG_PIPE_SPOOFED: &str = "another program is posing as it. Restart the computer, and if that \
     doesn't help, ask an administrator to look for it.";
const MSG_UNAUTHORIZED: &str = "You are not allowed to control DeepWork on this computer";

/// Coarse classification of why the client cannot talk to the daemon, used by
/// the GUI offline screen to show accurate diagnostics and remediation steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineKind {
    ServiceStopped,
    PermissionDenied,
    PipeSpoofed,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// The daemon isn't running or its socket/pipe does not exist.
    ServiceNotRunning,
    /// The current user does not have permission to connect to the daemon.
    PermissionDenied,
    /// On Windows, the default service named pipe is owned by a non-admin process.
    SpoofedService,
    /// The daemon couldn't be reached for another reason.
    Unavailable(String),
    /// The daemon refused the request.
    Refused {
        message: String,
        code: Option<ErrorCode>,
    },
    Protocol(String),
}

impl ClientError {
    /// Why the service refused a request, if it said so.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            ClientError::Refused { code, .. } => *code,
            _ => None,
        }
    }

    /// Whether this error represents a transport/connection failure rather than
    /// a daemon refusal or protocol error.
    pub fn is_connection_error(&self) -> bool {
        matches!(
            self,
            ClientError::ServiceNotRunning
                | ClientError::PermissionDenied
                | ClientError::SpoofedService
                | ClientError::Unavailable(_)
        )
    }

    /// Classify why a daemon request failed when the service cannot be used.
    pub fn offline_kind(&self) -> OfflineKind {
        match self {
            ClientError::ServiceNotRunning => OfflineKind::ServiceStopped,
            ClientError::PermissionDenied => OfflineKind::PermissionDenied,
            ClientError::SpoofedService => OfflineKind::PipeSpoofed,
            ClientError::Unavailable(msg) if msg == MSG_NOT_RUNNING => OfflineKind::ServiceStopped,
            ClientError::Unavailable(msg) if msg == MSG_PERMISSION_DENIED => {
                OfflineKind::PermissionDenied
            }
            ClientError::Unavailable(msg) if msg == MSG_PIPE_SPOOFED => OfflineKind::PipeSpoofed,
            ClientError::Refused {
                code: Some(ErrorCode::Unauthorized),
                ..
            } => OfflineKind::PermissionDenied,
            ClientError::Refused { message, .. } if message == MSG_UNAUTHORIZED => {
                OfflineKind::PermissionDenied
            }
            _ => OfflineKind::Other,
        }
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::ServiceNotRunning => {
                write!(f, "DeepWork service unavailable: {MSG_NOT_RUNNING}")
            }
            ClientError::PermissionDenied => {
                write!(f, "DeepWork service unavailable: {MSG_PERMISSION_DENIED}")
            }
            ClientError::SpoofedService => {
                write!(f, "DeepWork service unavailable: {MSG_PIPE_SPOOFED}")
            }
            ClientError::Unavailable(e) => write!(f, "DeepWork service unavailable: {e}"),
            ClientError::Refused { message, .. } => f.write_str(message),
            ClientError::Protocol(e) => write!(f, "Protocol error: {e}"),
        }
    }
}

impl std::error::Error for ClientError {}

pub type Result<T> = std::result::Result<T, ClientError>;

pub struct Client {
    path: String,
    conn: Mutex<Option<BufReader<Stream>>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("path", &self.path).finish()
    }
}

impl Clone for Client {
    fn clone(&self) -> Self {
        // Each clone manages its own persistent connection so independent
        // worker threads (e.g. command worker and poller) never contend on one
        // socket mutex.
        Self::new(self.path.clone())
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new(socket_path())
    }
}

/// Explain why the service can't be reached in words a user can act on.
fn unreachable(e: std::io::Error) -> ClientError {
    match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => ClientError::ServiceNotRunning,
        ErrorKind::PermissionDenied => ClientError::PermissionDenied,
        _ => ClientError::Unavailable(e.to_string()),
    }
}

/// Reject a Windows service pipe owned by a non-administrator process.
#[cfg(any(windows, test))]
fn check_pipe_ownership(is_service: bool, owned_by_admins: bool) -> Result<()> {
    if is_service && !owned_by_admins {
        return Err(ClientError::SpoofedService);
    }
    Ok(())
}

/// Whether an I/O error on a previously cached connection warrants a single
/// transparent reconnect. Timeouts are excluded so slow requests are never
/// silently re-sent.
fn should_reconnect(e: &std::io::Error) -> bool {
    !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
}

/// Open a connection to the daemon (Unix socket).
#[cfg(unix)]
fn connect(path: &str) -> Result<std::os::unix::net::UnixStream> {
    let stream = std::os::unix::net::UnixStream::connect(path).map_err(unreachable)?;
    use std::time::Duration;
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    Ok(stream)
}

/// Open a connection to the daemon (named pipe).
#[cfg(windows)]
fn connect(path: &str) -> Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};
    // Read and write data, nothing more: that is all the service's pipe
    // grants to normal users (FILE_GENERIC_READ | FILE_WRITE_DATA).
    const ACCESS: u32 = 0x0012_008b;
    // All pipe instances are taken; the service is about to create another.
    const ERROR_PIPE_BUSY: i32 = 231;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::OpenOptions::new().access_mode(ACCESS).open(path) {
            // Any program may create a pipe of that name while the service
            // isn't running. The service's belongs to SYSTEM (or the
            // administrators), which nobody else can pose as; anyone else
            // doesn't get to see passwords.
            Ok(f) => {
                check_pipe_ownership(is_service_pipe(path), crate::windows::owned_by_admins(&f))?;
                return Ok(f);
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(e) => return Err(unreachable(e)),
        }
    }
}

/// Whether `path` names the service's own pipe (not one of a sandbox or a
/// test, whose servers are ordinary programs).
#[cfg(windows)]
pub fn is_service_pipe(path: &str) -> bool {
    path.eq_ignore_ascii_case(crate::protocol::DEFAULT_SOCKET)
}

enum RoundTripError {
    Io(std::io::Error),
    Closed,
}

fn round_trip(
    reader: &mut BufReader<Stream>,
    line: &[u8],
) -> std::result::Result<String, RoundTripError> {
    reader
        .get_mut()
        .write_all(line)
        .map_err(RoundTripError::Io)?;
    let mut buf = String::new();
    let n = reader.read_line(&mut buf).map_err(RoundTripError::Io)?;
    if n == 0 {
        return Err(RoundTripError::Closed);
    }
    Ok(buf)
}

impl Client {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            conn: Mutex::new(None),
        }
    }

    fn call_response<T: DeserializeOwned + Default>(&self, req: &Request) -> Result<Response<T>> {
        let mut line = serde_json::to_vec(req).map_err(|e| ClientError::Protocol(e.to_string()))?;
        line.push(b'\n');
        if line.len() > MAX_IPC_FRAME {
            return Err(ClientError::Refused {
                message: format!(
                    "Request exceeds the {} MiB transfer limit",
                    MAX_IPC_FRAME >> 20
                ),
                code: Some(ErrorCode::InvalidInput),
            });
        }

        let mut guard = self.conn.lock().held();
        let mut reused = guard.is_some();
        let buf = loop {
            if guard.is_none() {
                *guard = Some(BufReader::new(connect(&self.path)?));
            }
            let reader = guard.as_mut().expect("connection just opened");
            match round_trip(reader, &line) {
                Ok(buf) => break buf,
                Err(RoundTripError::Closed) => {
                    *guard = None;
                    if reused {
                        reused = false;
                        continue;
                    }
                    return Err(ClientError::Unavailable("connection closed".into()));
                }
                Err(RoundTripError::Io(e)) => {
                    *guard = None;
                    if reused && should_reconnect(&e) {
                        reused = false;
                        continue;
                    }
                    return Err(ClientError::Unavailable(e.to_string()));
                }
            }
        };

        match serde_json::from_str(&buf) {
            Ok(resp) => Ok(resp),
            Err(e) => {
                // Framing may be out of sync; drop the cached stream.
                *guard = None;
                Err(ClientError::Protocol(e.to_string()))
            }
        }
    }

    pub fn call_raw(&self, req: &Request) -> Result<serde_json::Value> {
        let resp: Response = self.call_response(req)?;
        if resp.ok {
            Ok(resp.data)
        } else {
            Err(ClientError::Refused {
                message: resp.error.unwrap_or_else(|| "request refused".into()),
                code: resp.error_code,
            })
        }
    }

    pub fn call<T: DeserializeOwned>(&self, req: &Request) -> Result<T> {
        let resp: Response<Option<T>> = self.call_response(req)?;
        if !resp.ok {
            return Err(ClientError::Refused {
                message: resp.error.unwrap_or_else(|| "request refused".into()),
                code: resp.error_code,
            });
        }
        match resp.data {
            Some(v) => Ok(v),
            None => serde_json::from_value(serde_json::Value::Null)
                .map_err(|e| ClientError::Protocol(e.to_string())),
        }
    }

    fn call_unit(&self, req: &Request) -> Result<()> {
        let resp: Response<Option<serde::de::IgnoredAny>> = self.call_response(req)?;
        if resp.ok {
            Ok(())
        } else {
            Err(ClientError::Refused {
                message: resp.error.unwrap_or_else(|| "request refused".into()),
                code: resp.error_code,
            })
        }
    }

    pub fn status(&self) -> Result<Status> {
        self.status_since(None)
    }

    pub fn status_since(&self, known_config_version: Option<u64>) -> Result<Status> {
        self.call(&Request::Status {
            known_config_version,
        })
    }
    pub fn events(&self, since: u64) -> Result<Vec<Event>> {
        self.call(&Request::Events { since })
    }
    pub fn stats(&self, days: u32) -> Result<Stats> {
        self.stats_filtered(days, None, None, None)
    }
    pub fn stats_filtered(
        &self,
        days: u32,
        start_date: Option<String>,
        end_date: Option<String>,
        block_id: Option<String>,
    ) -> Result<Stats> {
        self.call(&Request::Stats {
            days,
            start_date,
            end_date,
            block_id,
        })
    }
    pub fn session_history(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        block_id: Option<String>,
        query: Option<String>,
        offset: usize,
        limit: usize,
    ) -> Result<SessionHistoryPage> {
        self.call(&Request::SessionHistory {
            start_date,
            end_date,
            block_id,
            query,
            offset,
            limit,
        })
    }
    /// All that [`Self::session_history`] has, the newest first.
    pub fn sessions(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        block_id: Option<String>,
        query: Option<String>,
    ) -> Result<Vec<SessionRecord>> {
        let mut sessions: Vec<SessionRecord> = Vec::new();
        loop {
            let (start, end) = (start_date.clone(), end_date.clone());
            let (block, query) = (block_id.clone(), query.clone());
            let page = self.session_history(start, end, block, query, sessions.len(), 200)?;
            let mut more = page.sessions;
            // One that started in the meantime moves the others.
            more.retain(|new| sessions.iter().all(|known| known.id != new.id));
            let is_last = !page.has_more || more.is_empty();
            sessions.extend(more);
            if is_last {
                return Ok(sessions);
            }
        }
    }
    pub fn update_session_note(&self, id: &str, note: &str) -> Result<SessionRecord> {
        self.call(&Request::note(id, note))
    }
    pub fn create_block(&self, config: BlockConfig, password: Option<String>) -> Result<String> {
        self.call(&Request::CreateBlock { config, password })
    }
    pub fn update_block(
        &self,
        id: &str,
        config: BlockConfig,
        password: Option<String>,
    ) -> Result<()> {
        self.call_unit(&Request::UpdateBlock {
            id: id.into(),
            config,
            password,
        })
    }
    pub fn delete_block(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::delete(id))
    }
    pub fn create_custom_list(&self, list: CustomList) -> Result<String> {
        self.call(&Request::create_list(list))
    }
    pub fn update_custom_list(&self, id: &str, list: CustomList, merge_only: bool) -> Result<()> {
        self.call_unit(&Request::UpdateCustomList {
            id: id.into(),
            list,
            merge_only,
        })
    }
    pub fn delete_custom_list(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::delete_list(id))
    }
    pub fn start_block(
        &self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
    ) -> Result<()> {
        self.start_block_with_coach(id, minutes, pomodoro, None)
    }
    pub fn start_block_with_coach(
        &self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
        coach: Option<CoachSessionSetup>,
    ) -> Result<()> {
        self.call_unit(&Request::StartBlock {
            id: id.into(),
            minutes,
            pomodoro,
            coach,
        })
    }
    pub fn start_blocks(&self, ids: &[String], minutes: u32) -> Result<()> {
        self.start_blocks_with_coach(ids, minutes, None)
    }
    pub fn start_blocks_with_coach(
        &self,
        ids: &[String],
        minutes: u32,
        coach: Option<CoachSessionSetup>,
    ) -> Result<()> {
        self.call_unit(&Request::StartBlocks {
            ids: ids.to_vec(),
            minutes,
            coach,
        })
    }
    pub fn start_coach_session(&self, setup: CoachSessionSetup) -> Result<CoachStatus> {
        self.call(&Request::StartCoachSession { setup })
    }
    pub fn stop_coach_session(&self) -> Result<Option<PostSessionReview>> {
        self.call(&Request::StopCoachSession)
    }
    pub fn coach_action(&self, intervention_id: &str, action: CoachActionKind) -> Result<bool> {
        self.call(&Request::CoachAction {
            intervention_id: intervention_id.into(),
            action,
        })
    }
    pub fn coach_review(&self, session_id: Option<String>) -> Result<Option<PostSessionReview>> {
        self.call(&Request::CoachReview { session_id })
    }
    pub fn coach_parking_lot(&self, include_archived: bool) -> Result<Vec<ParkingLotItem>> {
        self.call(&Request::CoachParkingLot { include_archived })
    }
    pub fn coach_update_parking_item(&self, id: i64, status: ParkingItemStatus) -> Result<bool> {
        self.call(&Request::CoachUpdateParkingItem { id, status })
    }
    pub fn coach_delete_parking_item(&self, id: i64) -> Result<bool> {
        self.call(&Request::CoachDeleteParkingItem { id })
    }
    pub fn coach_reset_data(&self, scope: CoachResetScope) -> Result<bool> {
        self.call(&Request::CoachResetData { scope })
    }
    pub fn coach_insights(&self, days: u32) -> Result<CoachInsights> {
        self.call(&Request::CoachInsights { days })
    }
    pub fn coach_rules(&self) -> Result<Vec<ContextWeight>> {
        self.call(&Request::CoachRules)
    }
    pub fn coach_pin_rule(
        &self,
        workflow_tag: &str,
        target: CoachTarget,
        pin: Option<RulePin>,
    ) -> Result<bool> {
        self.call(&Request::CoachPinRule {
            workflow_tag: workflow_tag.into(),
            target,
            pin,
        })
    }
    pub fn coach_forget_rule(&self, workflow_tag: &str, target: CoachTarget) -> Result<bool> {
        self.call(&Request::CoachForgetRule {
            workflow_tag: workflow_tag.into(),
            target,
        })
    }
    pub fn coach_rate_title(
        &self,
        session_id: &str,
        rated: Option<RatedTitle>,
    ) -> Result<Option<String>> {
        self.call(&Request::CoachRateTitle {
            session_id: session_id.into(),
            rated,
        })
    }
    pub fn schedule_session(&self, id: &str, start_ts: f64, end_ts: f64) -> Result<()> {
        self.call_unit(&Request::schedule(id, start_ts, end_ts))
    }
    pub fn cancel_scheduled_session(&self, id: &str, start_ts: f64) -> Result<()> {
        self.call_unit(&Request::cancel_scheduled(id, start_ts))
    }
    pub fn stop_block(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::stop(id))
    }
    pub fn cancel_exit(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::cancel_exit(id))
    }
    pub fn extend_exit(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::extend_exit(id))
    }
    pub fn unlock_challenge(
        &self,
        id: &str,
        scope: crate::protocol::UnlockScope,
    ) -> Result<String> {
        self.call(&Request::challenge(id, scope))
    }
    pub fn unlock(
        &self,
        id: &str,
        response: &str,
        scope: crate::protocol::UnlockScope,
    ) -> Result<()> {
        self.call_unit(&Request::unlock(id, response, scope))
    }
    pub fn request_cooldown_unlock(&self, id: &str) -> Result<f64> {
        self.call(&Request::cooldown(id))
    }
    pub fn cancel_cooldown_unlock(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::cancel_cooldown(id))
    }
    pub fn extend_cooldown_unlock(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::extend_cooldown(id))
    }
    pub fn take_break(&self, id: &str, minutes: u32) -> Result<()> {
        self.call_unit(&Request::take_break(id, minutes))
    }
    pub fn end_break(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::end_break(id))
    }
    pub fn pause_schedule(&self, id: &str, until: f64) -> Result<()> {
        self.call_unit(&Request::pause(id, until))
    }
    pub fn skip_next_schedule(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::skip_next(id))
    }
    pub fn resume_schedule(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::resume(id))
    }
    pub fn set_settings(&self, settings: crate::model::Settings) -> Result<()> {
        self.call_unit(&Request::set_settings(settings))
    }
    pub fn freeze(&self, minutes: u32) -> Result<()> {
        self.call_unit(&Request::Freeze { minutes })
    }
    pub fn skip_next_freeze(&self) -> Result<f64> {
        self.call(&Request::SkipNextFreeze)
    }
    pub fn resume_freeze_schedule(&self) -> Result<()> {
        self.call_unit(&Request::ResumeFreezeSchedule)
    }
    pub fn export_config(&self, include_stats: bool) -> Result<ExportBundle> {
        self.call(&Request::ExportConfig { include_stats })
    }
    pub fn import_config(
        &self,
        bundle: ExportBundle,
        mode: ImportMode,
        import_stats: bool,
    ) -> Result<ImportReport> {
        self.call(&Request::import(bundle, mode, import_stats))
    }
    pub fn dismiss_state_recovery(&self) -> Result<()> {
        self.call_unit(&Request::DismissStateRecovery)
    }
}

#[cfg(test)]
mod tests;

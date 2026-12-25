//! Blocking client for the daemon socket.

use crate::Held;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::sync::Mutex;

use serde::de::DeserializeOwned;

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
        self.call_unit(&Request::StartBlock {
            id: id.into(),
            minutes,
            pomodoro,
        })
    }
    pub fn start_blocks(&self, ids: &[String], minutes: u32) -> Result<()> {
        self.call_unit(&Request::StartBlocks {
            ids: ids.to_vec(),
            minutes,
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
mod classification_tests {
    use super::*;

    #[test]
    fn classifies_io_errors() {
        let not_found = unreachable(std::io::Error::new(ErrorKind::NotFound, "no such file"));
        assert_eq!(not_found.offline_kind(), OfflineKind::ServiceStopped);
        assert_eq!(
            not_found.to_string(),
            "DeepWork service unavailable: the service isn't running. Is DeepWork installed?"
        );

        let refused = unreachable(std::io::Error::new(
            ErrorKind::ConnectionRefused,
            "connection refused",
        ));
        assert_eq!(refused.offline_kind(), OfflineKind::ServiceStopped);

        let denied = unreachable(std::io::Error::new(
            ErrorKind::PermissionDenied,
            "permission denied",
        ));
        assert_eq!(denied.offline_kind(), OfflineKind::PermissionDenied);
        assert_eq!(
            denied.to_string(),
            "DeepWork service unavailable: you aren't allowed to connect to it"
        );

        let other = unreachable(std::io::Error::new(ErrorKind::TimedOut, "timed out"));
        assert_eq!(other.offline_kind(), OfflineKind::Other);
    }

    #[test]
    fn classifies_pipe_spoofing() {
        let err = ClientError::Unavailable(MSG_PIPE_SPOOFED.into());
        assert_eq!(err.offline_kind(), OfflineKind::PipeSpoofed);
        assert_eq!(
            err.to_string(),
            format!("DeepWork service unavailable: {MSG_PIPE_SPOOFED}")
        );
    }

    #[test]
    fn classifies_unauthorized_refusals_and_legacy_fallback() {
        let typed = ClientError::Refused {
            message: "custom unauthorized message".into(),
            code: Some(ErrorCode::Unauthorized),
        };
        assert_eq!(typed.offline_kind(), OfflineKind::PermissionDenied);

        let legacy = ClientError::Refused {
            message: "You are not allowed to control DeepWork on this computer".into(),
            code: None,
        };
        assert_eq!(legacy.offline_kind(), OfflineKind::PermissionDenied);

        let other_refused = ClientError::Refused {
            message: "Already locked".into(),
            code: Some(ErrorCode::Locked),
        };
        assert_eq!(other_refused.offline_kind(), OfflineKind::Other);

        let proto = ClientError::Protocol("bad json".into());
        assert_eq!(proto.offline_kind(), OfflineKind::Other);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::{MockDaemon, temp_dir};
    use std::os::unix::net::UnixListener;
    use std::thread;

    /// Answers with the numbers of the connection and of the request on it.
    fn counting(max_requests: usize, refuse_every_second: bool) -> MockDaemon {
        MockDaemon::start_at(None, max_requests, move |_, conn, handled| {
            if refuse_every_second && handled.is_multiple_of(2) {
                Response::err("refused for test")
            } else {
                Response::ok([conn, handled])
            }
        })
    }

    #[test]
    fn reuses_persistent_connection_across_requests() {
        let daemon = counting(usize::MAX, false);
        let client = daemon.client();
        for i in 1..=5 {
            let v = client.call_raw(&Request::Ping).expect("ping succeeds");
            assert_eq!(v, serde_json::json!([0, i]));
        }
    }

    #[test]
    fn reconnects_once_when_server_drops_idle_connection() {
        // Server closes each connection right after answering 1 request.
        let daemon = counting(1, false);
        let client = daemon.client();
        let v1 = client.call_raw(&Request::Ping).expect("first ping");
        assert_eq!(v1, serde_json::json!([0, 1]));
        // Next request sees EOF/BrokenPipe on the cached socket and
        // transparently reconnects once.
        let v2 = client.call_raw(&Request::Ping).expect("second ping");
        assert_eq!(v2, serde_json::json!([1, 1]));
    }

    #[test]
    fn refused_response_keeps_persistent_connection() {
        let daemon = counting(usize::MAX, true);
        let client = daemon.client();
        assert!(client.call_raw(&Request::Ping).is_ok());
        assert!(matches!(
            client.call_raw(&Request::Ping),
            Err(ClientError::Refused { .. })
        ));
        let v3 = client.call_raw(&Request::Ping).expect("third ping");
        assert_eq!(v3, serde_json::json!([0, 3]));
    }

    #[test]
    fn cloned_clients_use_independent_connections() {
        let daemon = counting(usize::MAX, false);
        let c1 = daemon.client();
        let c2 = c1.clone();
        let v1 = c1.call_raw(&Request::Ping).expect("c1 ping");
        let v2 = c2.call_raw(&Request::Ping).expect("c2 ping");
        assert_ne!(v1[0], v2[0]);
    }

    #[test]
    fn missing_socket_returns_service_not_running() {
        let dir = temp_dir();
        let client = Client::new(dir.join("socket").to_string_lossy());
        assert_eq!(
            client.call_raw(&Request::Ping),
            Err(ClientError::ServiceNotRunning)
        );
    }

    #[test]
    fn invalid_json_response_returns_protocol_error() {
        let dir = temp_dir();
        let path = dir.join("socket");
        let listener = UnixListener::bind(&path).expect("bind unix socket");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = stream.write_all(b"not valid json\n");
        });

        let client = Client::new(path.to_string_lossy());
        assert!(matches!(
            client.call_raw(&Request::Ping),
            Err(ClientError::Protocol(_))
        ));
        server.join().expect("server thread");
    }
}

#[cfg(test)]
mod error_classification_tests {
    use super::*;

    #[test]
    fn unreachable_classifies_io_error_kinds() {
        assert_eq!(
            unreachable(std::io::Error::from(ErrorKind::NotFound)),
            ClientError::ServiceNotRunning
        );
        assert_eq!(
            unreachable(std::io::Error::from(ErrorKind::ConnectionRefused)),
            ClientError::ServiceNotRunning
        );
        assert_eq!(
            unreachable(std::io::Error::from(ErrorKind::PermissionDenied)),
            ClientError::PermissionDenied
        );
        assert_eq!(
            unreachable(std::io::Error::new(ErrorKind::TimedOut, "timed out")),
            ClientError::Unavailable("timed out".into())
        );
    }

    #[test]
    fn pipe_ownership_check_classifies_spoofed_service() {
        assert_eq!(
            check_pipe_ownership(true, false),
            Err(ClientError::SpoofedService)
        );
        assert_eq!(check_pipe_ownership(true, true), Ok(()));
        assert_eq!(check_pipe_ownership(false, false), Ok(()));
    }

    #[test]
    fn display_preserves_human_readable_messages() {
        assert_eq!(
            ClientError::ServiceNotRunning.to_string(),
            "DeepWork service unavailable: the service isn't running. Is DeepWork installed?"
        );
        assert_eq!(
            ClientError::PermissionDenied.to_string(),
            "DeepWork service unavailable: you aren't allowed to connect to it"
        );
        assert_eq!(
            ClientError::SpoofedService.to_string(),
            "DeepWork service unavailable: another program is posing as it. Restart the computer, \
             and if that doesn't help, ask an administrator to look for it."
        );
        assert_eq!(
            ClientError::Unavailable("connection closed".into()).to_string(),
            "DeepWork service unavailable: connection closed"
        );
        assert_eq!(
            ClientError::Protocol("expected value".into()).to_string(),
            "Protocol error: expected value"
        );
    }
}

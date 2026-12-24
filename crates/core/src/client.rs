//! Blocking client for the daemon socket.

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

        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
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
        self.call(&Request::UpdateSessionNote {
            id: id.into(),
            note: note.into(),
        })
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
        self.call_unit(&Request::DeleteBlock { id: id.into() })
    }
    pub fn create_custom_list(&self, list: CustomList) -> Result<String> {
        self.call(&Request::CreateCustomList { list })
    }
    pub fn update_custom_list(&self, id: &str, list: CustomList, merge_only: bool) -> Result<()> {
        self.call_unit(&Request::UpdateCustomList {
            id: id.into(),
            list,
            merge_only,
        })
    }
    pub fn delete_custom_list(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::DeleteCustomList { id: id.into() })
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
        self.call_unit(&Request::ScheduleSession {
            id: id.into(),
            start_ts,
            end_ts,
        })
    }
    pub fn cancel_scheduled_session(&self, id: &str, start_ts: f64) -> Result<()> {
        self.call_unit(&Request::CancelScheduledSession {
            id: id.into(),
            start_ts,
        })
    }
    pub fn stop_block(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::StopBlock { id: id.into() })
    }
    pub fn cancel_exit(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::CancelExit { id: id.into() })
    }
    pub fn extend_exit(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::ExtendExit { id: id.into() })
    }
    pub fn unlock_challenge(
        &self,
        id: &str,
        scope: crate::protocol::UnlockScope,
    ) -> Result<String> {
        self.call(&Request::UnlockChallenge {
            id: id.into(),
            scope,
        })
    }
    pub fn unlock(
        &self,
        id: &str,
        response: &str,
        scope: crate::protocol::UnlockScope,
    ) -> Result<()> {
        self.call_unit(&Request::Unlock {
            id: id.into(),
            response: response.into(),
            scope,
        })
    }
    pub fn request_cooldown_unlock(&self, id: &str) -> Result<f64> {
        self.call(&Request::RequestCooldownUnlock { id: id.into() })
    }
    pub fn cancel_cooldown_unlock(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::CancelCooldownUnlock { id: id.into() })
    }
    pub fn extend_cooldown_unlock(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::ExtendCooldownUnlock { id: id.into() })
    }
    pub fn take_break(&self, id: &str, minutes: u32) -> Result<()> {
        self.call_unit(&Request::TakeBreak {
            id: id.into(),
            minutes,
        })
    }
    pub fn end_break(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::EndBreak { id: id.into() })
    }
    pub fn pause_schedule(&self, id: &str, until: f64) -> Result<()> {
        self.call_unit(&Request::PauseSchedule {
            id: id.into(),
            until,
        })
    }
    pub fn skip_next_schedule(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::SkipNextSchedule { id: id.into() })
    }
    pub fn resume_schedule(&self, id: &str) -> Result<()> {
        self.call_unit(&Request::ResumeSchedule { id: id.into() })
    }
    pub fn set_settings(&self, settings: crate::model::Settings) -> Result<()> {
        self.call_unit(&Request::SetSettings { settings })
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
        self.call(&Request::ImportConfig {
            bundle,
            mode,
            import_stats,
        })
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
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    struct TempSocket {
        path: PathBuf,
    }

    impl TempSocket {
        fn new(name: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "deepwork-client-test-{}-{}-{n}.sock",
                std::process::id(),
                name
            ));
            let _ = std::fs::remove_file(&path);
            Self { path }
        }

        fn path_str(&self) -> String {
            self.path.to_string_lossy().into_owned()
        }
    }

    impl Drop for TempSocket {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn spawn_mock_server(
        path: &PathBuf,
        accepts: Arc<AtomicUsize>,
        max_requests_per_conn: Option<usize>,
        refuse_every_second: bool,
    ) -> thread::JoinHandle<()> {
        let listener = UnixListener::bind(path).expect("bind unix socket");
        thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let conn_idx = accepts.fetch_add(1, Ordering::SeqCst);
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                    let mut writer = stream;
                    let mut handled = 0usize;
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                        let req: Request = serde_json::from_str(&line).expect("valid request");
                        handled += 1;
                        let resp = if refuse_every_second && handled.is_multiple_of(2) {
                            Response::err("refused for test")
                        } else {
                            match req {
                                Request::Ping => Response::ok(serde_json::json!({
                                    "conn": conn_idx,
                                    "handled": handled
                                })),
                                _ => Response::ok(serde_json::Value::Null),
                            }
                        };
                        let mut out = serde_json::to_vec(&resp).expect("serialize resp");
                        out.push(b'\n');
                        if writer.write_all(&out).is_err() {
                            break;
                        }
                        if max_requests_per_conn.is_some_and(|m| handled >= m) {
                            break;
                        }
                    }
                });
            }
        })
    }

    #[test]
    fn reuses_persistent_connection_across_requests() {
        let sock = TempSocket::new("reuse");
        let accepts = Arc::new(AtomicUsize::new(0));
        let _server = spawn_mock_server(&sock.path, accepts.clone(), None, false);

        let client = Client::new(sock.path_str());
        for i in 1..=5 {
            let v = client.call_raw(&Request::Ping).expect("ping succeeds");
            assert_eq!(v["conn"], 0);
            assert_eq!(v["handled"], i);
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn reconnects_once_when_server_drops_idle_connection() {
        let sock = TempSocket::new("reconnect");
        let accepts = Arc::new(AtomicUsize::new(0));
        // Server closes each connection right after answering 1 request.
        let _server = spawn_mock_server(&sock.path, accepts.clone(), Some(1), false);

        let client = Client::new(sock.path_str());
        let v1 = client.call_raw(&Request::Ping).expect("first ping");
        assert_eq!(v1["conn"], 0);
        // Next request sees EOF/BrokenPipe on the cached socket and
        // transparently reconnects once.
        let v2 = client.call_raw(&Request::Ping).expect("second ping");
        assert_eq!(v2["conn"], 1);
        assert_eq!(v2["handled"], 1);
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn refused_response_keeps_persistent_connection() {
        let sock = TempSocket::new("refused");
        let accepts = Arc::new(AtomicUsize::new(0));
        let _server = spawn_mock_server(&sock.path, accepts.clone(), None, true);

        let client = Client::new(sock.path_str());
        assert!(client.call_raw(&Request::Ping).is_ok());
        assert!(matches!(
            client.call_raw(&Request::Ping),
            Err(ClientError::Refused { .. })
        ));
        let v3 = client.call_raw(&Request::Ping).expect("third ping");
        assert_eq!(v3["conn"], 0);
        assert_eq!(v3["handled"], 3);
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cloned_clients_use_independent_connections() {
        let sock = TempSocket::new("clone");
        let accepts = Arc::new(AtomicUsize::new(0));
        let _server = spawn_mock_server(&sock.path, accepts.clone(), None, false);

        let c1 = Client::new(sock.path_str());
        let c2 = c1.clone();
        let v1 = c1.call_raw(&Request::Ping).expect("c1 ping");
        let v2 = c2.call_raw(&Request::Ping).expect("c2 ping");
        assert_ne!(v1["conn"], v2["conn"]);
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn missing_socket_returns_service_not_running() {
        let sock = TempSocket::new("missing");
        let client = Client::new(sock.path_str());
        assert_eq!(
            client.call_raw(&Request::Ping),
            Err(ClientError::ServiceNotRunning)
        );
    }

    #[test]
    fn invalid_json_response_returns_protocol_error() {
        let sock = TempSocket::new("bad-json");
        let listener = UnixListener::bind(&sock.path).expect("bind unix socket");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = stream.write_all(b"not valid json\n");
        });

        let client = Client::new(sock.path_str());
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

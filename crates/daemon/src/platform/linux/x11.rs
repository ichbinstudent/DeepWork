//! Linux X11 window-title blocking and foreground-window tracking via EWMH
//! (`_NET_CLIENT_LIST`, `_NET_ACTIVE_WINDOW`, `_NET_WM_NAME` / `WM_NAME`, and
//! `_NET_CLOSE_WINDOW`) with server-authenticated client PID resolution via
//! the X-Resource (`XRes` v1.2) extension.
//!
//! Speaks the minimal X11 wire protocol directly over the local Unix domain
//! socket (`/tmp/.X11-unix/X<n>`) so no extra C libraries or crates are
//! needed. On Wayland sessions (or headless systems without an active X11
//! display), [`X11WindowGuard::available`] returns `false`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deepwork_core::model::{is_protected_process, window_title_matches};

use super::procs::is_user_account;
use crate::platform::{WindowClose, WindowGuard};

const SOCKET_TIMEOUT: Duration = Duration::from_millis(500);
/// Cache discovered `/proc` X11 targets briefly when no displays are connected.
const TARGET_CACHE_TTL: Duration = Duration::from_secs(5);
/// Longer `/proc` target refresh cadence while cached X11 connections remain healthy.
const HEALTHY_TARGET_REFRESH_TTL: Duration = Duration::from_secs(30);
/// Per-display reconnect backoff after a socket timeout so a hung X server
/// cannot stall every 1 Hz enforcement tick.
const RECONNECT_BACKOFF: Duration = Duration::from_secs(5);
/// Maximum size of an `.Xauthority` file we are willing to read (64 KiB).
const MAX_XAUTH_BYTES: u64 = 64 * 1024;

const OPCODE_INTERN_ATOM: u8 = 16;
const OPCODE_GET_PROPERTY: u8 = 20;
const OPCODE_SEND_EVENT: u8 = 25;
const OPCODE_QUERY_EXTENSION: u8 = 98;

const XRES_EXTENSION_NAME: &str = "X-Resource";
const XWAYLAND_EXTENSION_NAME: &str = "XWAYLAND";
const XRES_OP_QUERY_VERSION: u8 = 0;
const XRES_OP_QUERY_CLIENT_IDS: u8 = 4;
const XRES_CLIENT_ID_MASK_LOCAL_CLIENT_PID: u32 = 0x2;

const ATOM_ANY_PROPERTY_TYPE: u32 = 0;
const ATOM_WINDOW: u32 = 33;

const CLIENT_MESSAGE_EVENT: u8 = 33;
/// `SubstructureRedirectMask | SubstructureNotifyMask` required by EWMH for
/// `_NET_CLOSE_WINDOW` client messages sent to the root window.
const EWMH_ROOT_EVENT_MASK: u32 = 0x0018_0000;

/// An active X11 display target, optional `XAUTHORITY` file path, and owning process UID.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct X11Target {
    pub display: String,
    pub xauthority: Option<PathBuf>,
    pub uid: Option<u32>,
}

/// Key identifying a cached X11 connection and its backoff state.
type ConnectionKey = (Option<u32>, PathBuf);

/// Device, inode and change time of a display's socket: another X server makes
/// another one.
type SocketId = (u64, u64, i64, i64);

/// Linux X11 window-title enforcer and foreground-window inspector.
pub struct X11WindowGuard {
    uid_min: u32,
    own_pid: u32,
    cached_targets: Option<(Instant, Vec<X11Target>)>,
    connections: HashMap<ConnectionKey, X11Connection>,
    reconnect_backoff: HashMap<ConnectionKey, Instant>,
    /// Sockets that turned out to belong to XWayland. They aren't connected to
    /// again: desktops start XWayland for each connection.
    xwayland_sockets: RefCell<HashSet<SocketId>>,
    socket_dir: PathBuf,
    socket_timeout: Duration,
    reconnect_backoff_duration: Duration,
    #[cfg(test)]
    test_targets: Option<Vec<X11Target>>,
}

impl X11WindowGuard {
    pub fn new(uid_min: u32) -> Self {
        Self {
            uid_min,
            own_pid: std::process::id(),
            cached_targets: None,
            connections: HashMap::new(),
            reconnect_backoff: HashMap::new(),
            xwayland_sockets: RefCell::new(HashSet::new()),
            socket_dir: PathBuf::from("/tmp/.X11-unix"),
            socket_timeout: SOCKET_TIMEOUT,
            reconnect_backoff_duration: RECONNECT_BACKOFF,
            #[cfg(test)]
            test_targets: None,
        }
    }

    fn cached_or_discover_targets(&mut self) -> Vec<X11Target> {
        let now = Instant::now();
        let ttl = if self.connections.is_empty() {
            TARGET_CACHE_TTL
        } else {
            HEALTHY_TARGET_REFRESH_TTL
        };
        if let Some((ts, targets)) = &self.cached_targets
            && now.saturating_duration_since(*ts) < ttl
        {
            return targets.clone();
        }
        let targets = self.discover_targets();
        let active_keys: HashSet<ConnectionKey> = targets
            .iter()
            .filter_map(|t| {
                display_socket_path_in(&self.socket_dir, &t.display).map(|p| (t.uid, p))
            })
            .collect();
        self.connections.retain(|k, _| active_keys.contains(k));
        self.reconnect_backoff
            .retain(|k, until| active_keys.contains(k) && now < *until);
        self.cached_targets = Some((now, targets.clone()));
        targets
    }

    fn discover_targets(&self) -> Vec<X11Target> {
        #[cfg(test)]
        if let Some(targets) = &self.test_targets {
            return targets.clone();
        }
        let env_display = std::env::var("DISPLAY").ok();
        let env_wayland = std::env::var("WAYLAND_DISPLAY").ok();
        let env_session_type = std::env::var("XDG_SESSION_TYPE").ok();
        let env_xauth = std::env::var("XAUTHORITY").ok().map(PathBuf::from);
        if let Some(res) = classify_env_session(
            env_display.as_deref(),
            env_wayland.as_deref(),
            env_session_type.as_deref(),
            env_xauth,
        ) {
            return res.into_iter().collect();
        }
        // Running as a system service without display environment variables:
        // scan user processes in /proc for native X11 sessions.
        discover_proc_x11_targets(Path::new("/proc"), self.uid_min)
    }

    fn record_connection_failure(&mut self, key: ConnectionKey, err: &io::Error) {
        self.connections.remove(&key);
        self.cached_targets = None;
        if is_timeout_error(err) || err.kind() == io::ErrorKind::Unsupported {
            self.reconnect_backoff
                .insert(key, Instant::now() + self.reconnect_backoff_duration);
        }
    }

    fn is_known_xwayland(&self, socket_path: &Path) -> bool {
        socket_id(socket_path).is_some_and(|id| self.xwayland_sockets.borrow().contains(&id))
    }

    fn remember_xwayland(&self, socket_path: &Path) {
        self.xwayland_sockets
            .borrow_mut()
            .extend(socket_id(socket_path));
    }

    /// Whether every display is known to be XWayland, or there is none.
    fn only_xwayland(&self) -> bool {
        let Ok(sockets) = fs::read_dir(&self.socket_dir) else {
            return true;
        };
        sockets
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|t| t.is_socket()))
            .all(|socket| self.is_known_xwayland(&socket.path()))
    }

    fn is_target_native_x11(&self, target: &X11Target) -> bool {
        let Some(socket_path) = display_socket_path_in(&self.socket_dir, &target.display) else {
            return false;
        };
        if self.is_known_xwayland(&socket_path) {
            return false;
        }
        let Ok(stream) = UnixStream::connect(&socket_path) else {
            return false;
        };
        if stream.set_read_timeout(Some(self.socket_timeout)).is_err()
            || stream.set_write_timeout(Some(self.socket_timeout)).is_err()
        {
            return false;
        }
        let Ok(cred) = socket_peer_cred(&stream) else {
            return false;
        };
        let allowed_uid = target.uid.unwrap_or_else(current_euid);
        if cred.uid != 0 && cred.uid != allowed_uid {
            return false;
        }
        drop(stream);
        let peer_pid = u32::try_from(cred.pid).ok().filter(|&p| p > 0);
        match peer_pid.and_then(|pid| is_xwayland_server_pid(Path::new("/proc"), pid)) {
            Some(true) => {
                self.remember_xwayland(&socket_path);
                false
            }
            Some(false) => true,
            None => {
                let auth = target
                    .xauthority
                    .as_deref()
                    .and_then(|p| read_xauthority_cookie(p, &target.display, target.uid));
                match X11Connection::connect_with_timeout(
                    &socket_path,
                    auth.as_ref(),
                    target.uid,
                    self.socket_timeout,
                ) {
                    Ok(_) => true,
                    Err(err) => {
                        if err.kind() == io::ErrorKind::Unsupported {
                            self.remember_xwayland(&socket_path);
                        }
                        false
                    }
                }
            }
        }
    }

    /// Execute `op` against a persistent cached connection for `target`,
    /// establishing one if needed. On any socket I/O or protocol error, the
    /// cached connection is evicted and `cached_targets` is invalidated. If a
    /// reused connection fails with a non-timeout error (e.g. X server restart),
    /// one immediate reconnect is attempted; timeouts trigger per-display
    /// backoff instead so the 1 Hz enforcement loop does not stall repeatedly.
    fn with_connection<T>(
        &mut self,
        target: &X11Target,
        mut op: impl FnMut(&mut X11Connection) -> io::Result<T>,
    ) -> io::Result<T> {
        let Some(socket_path) = display_socket_path_in(&self.socket_dir, &target.display) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported X11 display",
            ));
        };
        if self.is_known_xwayland(&socket_path) {
            return Err(xwayland_skipped());
        }
        let key: ConnectionKey = (target.uid, socket_path.clone());

        if let Some(mut conn) = self.connections.remove(&key) {
            match op(&mut conn) {
                Ok(val) => {
                    self.connections.insert(key, conn);
                    return Ok(val);
                }
                Err(err) => {
                    self.record_connection_failure(key.clone(), &err);
                    if is_timeout_error(&err) {
                        return Err(err);
                    }
                    // Stale cached connection (e.g. X server restarted): attempt
                    // one clean reconnect below.
                }
            }
        } else if self
            .reconnect_backoff
            .get(&key)
            .is_some_and(|&until| Instant::now() < until)
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "X11 display in reconnect backoff",
            ));
        }

        let auth = target
            .xauthority
            .as_deref()
            .and_then(|p| read_xauthority_cookie(p, &target.display, target.uid));
        let mut conn = match X11Connection::connect_with_timeout(
            &socket_path,
            auth.as_ref(),
            target.uid,
            self.socket_timeout,
        ) {
            Ok(c) => {
                self.reconnect_backoff.remove(&key);
                c
            }
            Err(err) => {
                if err.kind() == io::ErrorKind::Unsupported {
                    self.remember_xwayland(&socket_path);
                }
                self.record_connection_failure(key, &err);
                return Err(err);
            }
        };

        match op(&mut conn) {
            Ok(val) => {
                self.connections.insert(key, conn);
                Ok(val)
            }
            Err(err) => {
                self.record_connection_failure(key, &err);
                Err(err)
            }
        }
    }
}

fn xwayland_skipped() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "XWayland display skipped")
}

fn socket_id(path: &Path) -> Option<SocketId> {
    let meta = fs::symlink_metadata(path).ok()?;
    Some((meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
}

fn is_timeout_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn is_protected_exe(exe_uid: u32, exe_path: &Path) -> bool {
    if exe_uid != 0 {
        return false;
    }
    exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|name| name.strip_suffix(" (deleted)").unwrap_or(name))
        .is_some_and(is_protected_process)
}

fn is_pid_protected(pid: u32, own_pid: u32, uid_min: u32) -> bool {
    is_pid_protected_in(Path::new("/proc"), pid, own_pid, uid_min)
}

fn is_pid_protected_in(proc_root: &Path, pid: u32, own_pid: u32, uid_min: u32) -> bool {
    if pid <= 1 || pid == own_pid {
        return true;
    }
    let base = proc_root.join(pid.to_string());
    let Ok(meta) = fs::metadata(&base) else {
        return false;
    };
    if !is_user_account(meta.uid(), uid_min) {
        return true;
    }
    let exe_path = base.join("exe");
    let Ok(exe_meta) = fs::metadata(&exe_path) else {
        return false;
    };
    let Ok(exe_link) = fs::read_link(&exe_path) else {
        return false;
    };
    is_protected_exe(exe_meta.uid(), &exe_link)
}

impl WindowGuard for X11WindowGuard {
    fn available(&self) -> bool {
        if !self.connections.is_empty() {
            return true;
        }
        if self.only_xwayland() {
            return false;
        }
        self.discover_targets()
            .iter()
            .any(|t| self.is_target_native_x11(t))
    }

    fn close_matching(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
        if rules.is_empty() {
            return Vec::new();
        }
        let own_pid = self.own_pid;
        let uid_min = self.uid_min;
        let mut closed = Vec::new();
        for target in self.cached_or_discover_targets() {
            if let Ok(mut matches) = self.with_connection(&target, |conn| {
                conn.close_matching_windows(rules, |pid| is_pid_protected(pid, own_pid, uid_min))
            }) {
                closed.append(&mut matches);
            }
        }
        closed
    }

    fn supports_foreground_pids(&self) -> bool {
        self.available()
    }

    fn foreground_pids(&mut self) -> Option<HashSet<u32>> {
        let targets = self.cached_or_discover_targets();
        if targets.is_empty() {
            return None;
        }
        let mut resolved_any = false;
        let mut pids = HashSet::new();
        for target in targets {
            let Some(socket_path) = display_socket_path_in(&self.socket_dir, &target.display)
            else {
                continue;
            };
            let key: ConnectionKey = (target.uid, socket_path);
            let had_conn = self.connections.contains_key(&key);
            match self.with_connection(&target, X11Connection::active_window_pid) {
                Ok(ActiveWindowPid::Pid(pid)) => {
                    resolved_any = true;
                    pids.insert(pid);
                }
                Ok(ActiveWindowPid::NoActiveWindow) => {
                    resolved_any = true;
                }
                Ok(ActiveWindowPid::Unknown) => {
                    // Fail closed: an active window exists whose PID could not be
                    // authenticated (or EWMH/XRes unsupported), so fall back to
                    // metering all running matching processes rather than pausing.
                    return None;
                }
                Err(_) if had_conn => {
                    // A previously established display failed mid-query; fail
                    // closed rather than assuming no active window.
                    return None;
                }
                Err(_) => {
                    // Unreachable display or display in backoff: try remaining
                    // targets; if none resolve, `resolved_any` stays false and
                    // we still return `None` (fail closed).
                    continue;
                }
            }
        }
        resolved_any.then_some(pids)
    }
}

/// Result of resolving the active EWMH foreground window's PID on an X11 display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ActiveWindowPid {
    /// EWMH explicitly reports no focused window (`_NET_ACTIVE_WINDOW == 0`).
    NoActiveWindow,
    /// Focused window's local client PID authenticated by the X server via XRes.
    Pid(u32),
    /// `_NET_ACTIVE_WINDOW` is unavailable, or a focused window exists (`win != 0`)
    /// whose PID could not be authenticated via XRes.
    Unknown,
}

#[cfg(test)]
pub(super) fn collect_foreground_pids<I>(targets: I) -> Option<HashSet<u32>>
where
    I: IntoIterator<Item = (PathBuf, Option<X11Auth>, Option<u32>)>,
{
    let mut resolved_any = false;
    let mut pids = HashSet::new();
    for (socket_path, auth, expected_uid) in targets {
        let Ok(mut conn) = X11Connection::connect(&socket_path, auth.as_ref(), expected_uid) else {
            continue;
        };
        match conn.active_window_pid() {
            Ok(ActiveWindowPid::Pid(pid)) => {
                resolved_any = true;
                pids.insert(pid);
            }
            Ok(ActiveWindowPid::NoActiveWindow) => {
                resolved_any = true;
            }
            Ok(ActiveWindowPid::Unknown) | Err(_) => {
                // Fail closed: an active window exists whose PID could not be
                // authenticated (or EWMH/XRes failed), so fall back to metering
                // all running matching processes rather than pausing metering.
                return None;
            }
        }
    }
    resolved_any.then_some(pids)
}

/// Classify a session from its environment variables.
///
/// Returns `Some(Some(target))` for native X11, `Some(None)` when the session
/// is explicitly Wayland (even if XWayland exports `DISPLAY`), and `None` when
/// no graphical session variables are set in the environment.
pub(super) fn classify_env_session(
    display: Option<&str>,
    wayland_display: Option<&str>,
    session_type: Option<&str>,
    xauthority: Option<PathBuf>,
) -> Option<Option<X11Target>> {
    let is_wayland = wayland_display.is_some_and(|v| !v.trim().is_empty())
        || session_type.is_some_and(|v| v.trim().eq_ignore_ascii_case("wayland"));
    if is_wayland {
        return Some(None);
    }
    let display = display.map(str::trim).filter(|v| !v.is_empty());
    if let Some(d) = display {
        return Some(Some(X11Target {
            display: d.to_string(),
            xauthority: xauthority.filter(|p| !p.as_os_str().is_empty()),
            uid: None,
        }));
    }
    if session_type.is_some_and(|v| !v.trim().is_empty()) {
        return Some(None);
    }
    None
}

/// Single-pass extraction of X11 connection details from a `/proc/<pid>/environ` buffer.
///
/// Client environment variables such as `WAYLAND_DISPLAY` and `XDG_SESSION_TYPE`
/// are intentionally ignored here so an unprivileged process cannot suppress a
/// real X11 display; XWayland exclusion is enforced by inspecting the listening
/// X server peer process on the socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EnvironDisplay {
    pub display: String,
    pub xauthority: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

/// Extract `DISPLAY`, optional `XAUTHORITY`, and optional `HOME` from a
/// `/proc/<pid>/environ` buffer in a single pass without filesystem lookups.
pub(super) fn parse_environ_display(environ: &[u8]) -> Option<EnvironDisplay> {
    let mut display: Option<&str> = None;
    let mut xauthority: Option<&str> = None;
    let mut home: Option<&str> = None;

    for entry in environ.split(|&b| b == 0) {
        let Ok(s) = std::str::from_utf8(entry) else {
            continue;
        };
        let Some((k, v)) = s.split_once('=') else {
            continue;
        };
        match k {
            "DISPLAY" => display = Some(v),
            "XAUTHORITY" => xauthority = Some(v),
            "HOME" => home = Some(v),
            _ => {}
        }
    }

    let display = display.map(str::trim).filter(|v| !v.is_empty())?;
    Some(EnvironDisplay {
        display: display.to_string(),
        xauthority: xauthority
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from),
        home: home.filter(|h| !h.trim().is_empty()).map(PathBuf::from),
    })
}

/// Parse NUL-separated `KEY=VALUE` entries from a `/proc/<pid>/environ` buffer
/// into an [`X11Target`].
#[cfg(test)]
pub(super) fn parse_environ_x11_target(environ: &[u8]) -> Option<X11Target> {
    let parsed = parse_environ_display(environ)?;
    let xauth = parsed.xauthority.or_else(|| {
        parsed
            .home
            .map(|h| h.join(".Xauthority"))
            .filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file()))
    });
    Some(X11Target {
        display: parsed.display,
        xauthority: xauth,
        uid: None,
    })
}

/// Scan `/proc` for active X11 display targets owned by user accounts.
///
/// XWayland displays are filtered at connection time by inspecting the actual X
/// server peer process rather than trusting client-controlled `WAYLAND_DISPLAY`
/// or `XDG_SESSION_TYPE` environment variables.
pub(super) fn discover_proc_x11_targets(proc_root: &Path, uid_min: u32) -> Vec<X11Target> {
    let Ok(entries) = fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut by_uid_display: HashMap<(u32, String), (Option<PathBuf>, Vec<PathBuf>)> =
        HashMap::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let uid = meta.uid();
        if !is_user_account(uid, uid_min) {
            continue;
        }
        let Ok(environ) = fs::read(path.join("environ")) else {
            continue;
        };
        let Some(parsed) = parse_environ_display(&environ) else {
            continue;
        };
        let (slot, fallback_homes) = by_uid_display
            .entry((uid, parsed.display))
            .or_insert_with(|| (None, Vec::new()));
        if slot.is_none() {
            if let Some(xauth) = parsed.xauthority {
                *slot = Some(xauth);
                fallback_homes.clear();
            } else if let Some(h) = parsed.home
                && !fallback_homes.contains(&h)
            {
                fallback_homes.push(h);
            }
        }
    }

    by_uid_display
        .into_iter()
        .map(|((uid, display), (explicit_xauth, fallback_homes))| {
            let xauthority = explicit_xauth.or_else(|| {
                fallback_homes.into_iter().find_map(|home| {
                    let p = home.join(".Xauthority");
                    fs::symlink_metadata(&p)
                        .is_ok_and(|m| m.file_type().is_file())
                        .then_some(p)
                })
            });
            X11Target {
                display,
                xauthority,
                uid: Some(uid),
            }
        })
        .collect()
}

/// Convert a local X11 `DISPLAY` string (e.g. `:0`, `:1.0`, `unix:0`) to its
/// Unix domain socket path `/tmp/.X11-unix/X<n>`.
#[cfg(test)]
pub(super) fn display_socket_path(display: &str) -> Option<PathBuf> {
    display_socket_path_in(Path::new("/tmp/.X11-unix"), display)
}

fn display_socket_path_in(socket_dir: &Path, display: &str) -> Option<PathBuf> {
    let num = display_number(display)?;
    Some(socket_dir.join(format!("X{num}")))
}

fn display_number(display: &str) -> Option<&str> {
    let trimmed = display.trim();
    let rest = trimmed
        .strip_prefix("unix:")
        .or_else(|| trimmed.strip_prefix(':'))?;
    let num = rest.split('.').next()?;
    (!num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())).then_some(num)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct X11Auth {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
}

/// Check that `path`'s parent directory is root-owned and not world-writable
/// (e.g. display-manager directories under `/run/` or `/var/run/`).
fn is_root_owned_safe_dir(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(link_meta) = fs::symlink_metadata(parent) else {
        return false;
    };
    if link_meta.file_type().is_symlink() && link_meta.uid() != 0 {
        return false;
    }
    let Ok(dir_meta) = fs::metadata(parent) else {
        return false;
    };
    dir_meta.is_dir() && dir_meta.uid() == 0 && (dir_meta.mode() & 0o002) == 0
}

/// Read the `MIT-MAGIC-COOKIE-1` entry for `display` from an `.Xauthority` file.
///
/// Opens with `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`, validates via `fstat` that
/// the descriptor is a small regular file owned by `expected_uid` (or root
/// inside a root-owned non-world-writable directory), and performs a bounded
/// read to prevent blocking on FIFOs or exhausting memory on special files.
pub(super) fn read_xauthority_cookie(
    path: &Path,
    display: &str,
    expected_uid: Option<u32>,
) -> Option<X11Auth> {
    let target_num = display_number(display)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_XAUTH_BYTES {
        return None;
    }
    if let Some(uid) = expected_uid {
        let file_uid = meta.uid();
        if file_uid != uid && !(file_uid == 0 && is_root_owned_safe_dir(path)) {
            return None;
        }
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_XAUTH_BYTES + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > MAX_XAUTH_BYTES {
        return None;
    }
    parse_xauthority_cookie(&data, target_num)
}

pub(super) fn parse_xauthority_cookie(data: &[u8], target_display_num: &str) -> Option<X11Auth> {
    fn read_u16_be(buf: &[u8], p: &mut usize) -> Option<u16> {
        let bytes: [u8; 2] = buf.get(*p..*p + 2)?.try_into().ok()?;
        *p += 2;
        Some(u16::from_be_bytes(bytes))
    }
    fn read_counted<'a>(buf: &'a [u8], p: &mut usize) -> Option<&'a [u8]> {
        let len = usize::from(read_u16_be(buf, p)?);
        let slice = buf.get(*p..*p + len)?;
        *p += len;
        Some(slice)
    }

    let mut pos = 0usize;
    while pos < data.len() {
        let _family = read_u16_be(data, &mut pos)?;
        let _addr = read_counted(data, &mut pos)?;
        let number = read_counted(data, &mut pos)?;
        let name = read_counted(data, &mut pos)?;
        let cookie = read_counted(data, &mut pos)?;
        if name != b"MIT-MAGIC-COOKIE-1" {
            continue;
        }
        if number == target_display_num.as_bytes() {
            return Some(X11Auth {
                name: name.to_vec(),
                data: cookie.to_vec(),
            });
        }
    }
    None
}

fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

fn socket_peer_cred(stream: &UnixStream) -> io::Result<libc::ucred> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast::<libc::c_void>(),
            &raw mut len,
        )
    };
    if rc != 0 || len as usize != std::mem::size_of::<libc::ucred>() {
        return Err(io::Error::last_os_error());
    }
    Ok(cred)
}

/// The file name of a program, also while it's being replaced by an update.
fn exe_name(exe_path: &Path) -> Option<&str> {
    let name = exe_path.file_name()?.to_str()?;
    Some(name.strip_suffix(" (deleted)").unwrap_or(name))
}

fn is_xwayland_exe(exe_uid: u32, exe_path: &Path) -> bool {
    exe_uid == 0 && exe_name(exe_path) == Some("Xwayland")
}

/// Inspect `/proc/<pid>/exe` for the listening X11 server peer process.
///
/// Returns `Some(true)` if the server executable is root-owned `Xwayland`,
/// `Some(false)` if it is another X server (`Xorg`, `Xvfb`, `Xvnc`, ...), or
/// `None` if only `QueryExtension("XWAYLAND")` can tell: `/proc/<pid>/exe`
/// could not be read, or another program made the socket. KWin and GNOME Shell
/// do that for XWayland, and start it when something connects.
fn is_xwayland_server_pid(proc_root: &Path, pid: u32) -> Option<bool> {
    if pid == 0 {
        return None;
    }
    let exe_path = proc_root.join(pid.to_string()).join("exe");
    let exe_meta = fs::metadata(&exe_path).ok()?;
    let exe_link = fs::read_link(&exe_path).ok()?;
    if is_xwayland_exe(exe_meta.uid(), &exe_link) {
        return Some(true);
    }
    exe_name(&exe_link)?.starts_with('X').then_some(false)
}

/// EWMH atoms interned once when establishing an [`X11Connection`].
#[derive(Debug, Clone, Copy, Default)]
struct EwmhAtoms {
    net_active_window: u32,
    net_client_list: u32,
    net_close_window: u32,
    net_wm_name: u32,
    utf8_string: u32,
    wm_name: u32,
}

/// Minimal synchronous X11 wire-protocol client over a Unix domain socket.
pub(super) struct X11Connection {
    stream: UnixStream,
    root: u32,
    atoms: EwmhAtoms,
    xres_opcode: Option<Option<u8>>,
}

impl X11Connection {
    #[cfg(test)]
    pub(super) fn connect(
        socket_path: &Path,
        auth: Option<&X11Auth>,
        expected_uid: Option<u32>,
    ) -> io::Result<Self> {
        Self::connect_with_timeout(socket_path, auth, expected_uid, SOCKET_TIMEOUT)
    }

    fn connect_with_timeout(
        socket_path: &Path,
        auth: Option<&X11Auth>,
        expected_uid: Option<u32>,
        timeout: Duration,
    ) -> io::Result<Self> {
        Self::connect_with_timeout_in(socket_path, auth, expected_uid, timeout, Path::new("/proc"))
    }

    fn connect_with_timeout_in(
        socket_path: &Path,
        auth: Option<&X11Auth>,
        expected_uid: Option<u32>,
        timeout: Duration,
        proc_root: &Path,
    ) -> io::Result<Self> {
        let mut stream = UnixStream::connect(socket_path)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;

        let cred = socket_peer_cred(&stream)?;
        let allowed_uid = expected_uid.unwrap_or_else(current_euid);
        if cred.uid != 0 && cred.uid != allowed_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "X11 socket peer UID mismatch",
            ));
        }

        let peer_pid = u32::try_from(cred.pid).ok().filter(|&p| p > 0);
        let xwayland_from_peer = peer_pid.and_then(|pid| is_xwayland_server_pid(proc_root, pid));
        if xwayland_from_peer == Some(true) {
            return Err(xwayland_skipped());
        }

        let (auth_name, auth_data) = match auth {
            Some(a) => (a.name.as_slice(), a.data.as_slice()),
            None => (&[][..], &[][..]),
        };
        let mut req = Vec::with_capacity(12 + pad4(auth_name.len()) + pad4(auth_data.len()));
        req.push(b'l'); // little-endian
        req.push(0); // unused
        req.extend_from_slice(&11u16.to_le_bytes()); // major 11
        req.extend_from_slice(&0u16.to_le_bytes()); // minor 0
        req.extend_from_slice(&(auth_name.len() as u16).to_le_bytes());
        req.extend_from_slice(&(auth_data.len() as u16).to_le_bytes());
        req.extend_from_slice(&0u16.to_le_bytes()); // unused
        req.extend_from_slice(auth_name);
        req.resize(req.len() + pad4_delta(auth_name.len()), 0);
        req.extend_from_slice(auth_data);
        req.resize(req.len() + pad4_delta(auth_data.len()), 0);
        stream.write_all(&req)?;

        let mut header = [0u8; 8];
        stream.read_exact(&mut header)?;
        let status = header[0];
        let additional_words = u16::from_le_bytes([header[6], header[7]]) as usize;
        let mut body = vec![0u8; additional_words * 4];
        stream.read_exact(&mut body)?;
        if status != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "X11 connection setup rejected",
            ));
        }
        // Parse Setup reply to extract the first screen's root window ID.
        // Layout after the 8-byte header:
        //   0..4: release-number
        //   4..8: resource-id-base
        //   8..12: resource-id-mask
        //   12..16: motion-buffer-size
        //   16..18: vendor length (v)
        //   18..20: maximum-request-length
        //   20: number of screens
        //   21: number of pixmap formats (n)
        //   22..32: image/bitmap order, scanline, keycode, unused
        //   32..32+pad4(v): vendor
        //   next n*8 bytes: pixmap formats
        //   next 4 bytes: first SCREEN.root (WINDOW)
        if body.len() < 32 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated X11 setup reply",
            ));
        }
        let vendor_len = usize::from(u16::from_le_bytes([body[16], body[17]]));
        let num_screens = body[20];
        let num_formats = usize::from(body[21]);
        if num_screens == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "X11 server reported zero screens",
            ));
        }
        let screen_offset = 32 + pad4(vendor_len) + num_formats * 8;
        let root_bytes: [u8; 4] = body
            .get(screen_offset..screen_offset + 4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing X11 screen data"))?
            .try_into()
            .unwrap();
        let root = u32::from_le_bytes(root_bytes);

        let mut conn = Self {
            stream,
            root,
            atoms: EwmhAtoms::default(),
            xres_opcode: None,
        };
        if xwayland_from_peer.is_none() && conn.has_extension(XWAYLAND_EXTENSION_NAME)? {
            return Err(xwayland_skipped());
        }
        conn.atoms = EwmhAtoms {
            net_active_window: conn.intern_atom("_NET_ACTIVE_WINDOW", true)?,
            net_client_list: conn.intern_atom("_NET_CLIENT_LIST", true)?,
            net_close_window: conn.intern_atom("_NET_CLOSE_WINDOW", true)?,
            net_wm_name: conn.intern_atom("_NET_WM_NAME", true)?,
            utf8_string: conn.intern_atom("UTF8_STRING", true)?,
            wm_name: conn.intern_atom("WM_NAME", true)?,
        };
        Ok(conn)
    }

    fn query_extension_raw(&mut self, name: &str) -> io::Result<(bool, u8)> {
        let bytes = name.as_bytes();
        let total_len = 8 + pad4(bytes.len());
        let words = (total_len / 4) as u16;
        let mut req = Vec::with_capacity(total_len);
        req.push(OPCODE_QUERY_EXTENSION);
        req.push(0); // unused
        req.extend_from_slice(&words.to_le_bytes());
        req.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
        req.extend_from_slice(&0u16.to_le_bytes());
        req.extend_from_slice(bytes);
        req.resize(total_len, 0);
        self.stream.write_all(&req)?;

        let reply = self.read_reply()?;
        Ok((reply[8] != 0, reply[9]))
    }

    fn has_extension(&mut self, name: &str) -> io::Result<bool> {
        Ok(self.query_extension_raw(name)?.0)
    }

    fn query_extension(&mut self, name: &str) -> io::Result<Option<u8>> {
        let (present, major_opcode) = self.query_extension_raw(name)?;
        Ok((present && major_opcode != 0).then_some(major_opcode))
    }

    fn xres_major_opcode(&mut self) -> io::Result<Option<u8>> {
        if let Some(cached) = self.xres_opcode {
            return Ok(cached);
        }
        let Some(major) = self.query_extension(XRES_EXTENSION_NAME)? else {
            self.xres_opcode = Some(None);
            return Ok(None);
        };
        let mut req = [0u8; 8];
        req[0] = major;
        req[1] = XRES_OP_QUERY_VERSION;
        req[2..4].copy_from_slice(&2u16.to_le_bytes()); // 8 / 4 = 2 words
        req[4..6].copy_from_slice(&1u16.to_le_bytes()); // client_major = 1
        req[6..8].copy_from_slice(&2u16.to_le_bytes()); // client_minor = 2
        self.stream.write_all(&req)?;

        let reply = self.read_reply()?;
        let server_major = u16::from_le_bytes(reply[8..10].try_into().unwrap());
        let server_minor = u16::from_le_bytes(reply[10..12].try_into().unwrap());
        let result = ((server_major, server_minor) >= (1, 2)).then_some(major);
        self.xres_opcode = Some(result);
        Ok(result)
    }

    /// Query the X server for the authenticated local client PID owning `xid`
    /// via `XResQueryClientIds` (`X-Resource` v1.2).
    pub(super) fn client_pid_for_xid(&mut self, xid: u32) -> io::Result<Option<u32>> {
        if xid == 0 {
            return Ok(None);
        }
        let Some(major) = self.xres_major_opcode()? else {
            return Ok(None);
        };
        let mut req = [0u8; 16];
        req[0] = major;
        req[1] = XRES_OP_QUERY_CLIENT_IDS;
        req[2..4].copy_from_slice(&4u16.to_le_bytes()); // 16 / 4 = 4 words
        req[4..8].copy_from_slice(&1u32.to_le_bytes()); // num_specs = 1
        req[8..12].copy_from_slice(&xid.to_le_bytes());
        req[12..16].copy_from_slice(&XRES_CLIENT_ID_MASK_LOCAL_CLIENT_PID.to_le_bytes());
        self.stream.write_all(&req)?;

        let reply = self.read_reply()?;
        let num_ids = u32::from_le_bytes(reply[8..12].try_into().unwrap()) as usize;
        let mut offset = 32usize;
        for _ in 0..num_ids {
            let Some(header_end) = offset.checked_add(12) else {
                break;
            };
            let Some(header) = reply.get(offset..header_end) else {
                break;
            };
            let mask = u32::from_le_bytes(header[4..8].try_into().unwrap());
            let value_len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
            offset = header_end;
            let Some(value_end) = offset.checked_add(value_len) else {
                break;
            };
            let Some(value) = reply.get(offset..value_end) else {
                break;
            };
            if (mask & XRES_CLIENT_ID_MASK_LOCAL_CLIENT_PID) != 0 && value.len() >= 4 {
                let pid = u32::from_le_bytes(value[..4].try_into().unwrap());
                if i32::try_from(pid).is_ok_and(|p| p > 0) {
                    return Ok(Some(pid));
                }
            }
            let Some(next_offset) = offset.checked_add(pad4(value_len)) else {
                break;
            };
            offset = next_offset;
        }
        Ok(None)
    }

    fn intern_atom(&mut self, name: &str, only_if_exists: bool) -> io::Result<u32> {
        let bytes = name.as_bytes();
        let total_len = 8 + pad4(bytes.len());
        let words = (total_len / 4) as u16;
        let mut req = Vec::with_capacity(total_len);
        req.push(OPCODE_INTERN_ATOM);
        req.push(u8::from(only_if_exists));
        req.extend_from_slice(&words.to_le_bytes());
        req.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
        req.extend_from_slice(&0u16.to_le_bytes());
        req.extend_from_slice(bytes);
        req.resize(total_len, 0);
        self.stream.write_all(&req)?;

        let reply = self.read_reply()?;
        Ok(u32::from_le_bytes(reply[8..12].try_into().unwrap()))
    }

    fn get_property(
        &mut self,
        window: u32,
        property: u32,
        prop_type: u32,
        long_length: u32,
    ) -> io::Result<(u8, Vec<u8>)> {
        let mut req = [0u8; 24];
        req[0] = OPCODE_GET_PROPERTY;
        req[1] = 0; // delete = false
        req[2..4].copy_from_slice(&6u16.to_le_bytes()); // 24 / 4 = 6 words
        req[4..8].copy_from_slice(&window.to_le_bytes());
        req[8..12].copy_from_slice(&property.to_le_bytes());
        req[12..16].copy_from_slice(&prop_type.to_le_bytes());
        req[16..20].copy_from_slice(&0u32.to_le_bytes()); // long_offset = 0
        req[20..24].copy_from_slice(&long_length.to_le_bytes());
        self.stream.write_all(&req)?;

        let reply = self.read_reply()?;
        let format = reply[1];
        let value_len = u32::from_le_bytes(reply[16..20].try_into().unwrap()) as usize;
        let byte_len = match format {
            8 => value_len,
            16 => value_len.saturating_mul(2),
            32 => value_len.saturating_mul(4),
            _ => 0,
        };
        let payload = reply.get(32..32 + byte_len).unwrap_or(&[]).to_vec();
        Ok((format, payload))
    }

    fn send_close_window(&mut self, window: u32, net_close_window: u32) -> io::Result<()> {
        // SendEvent request (44 bytes = 11 words):
        //   0: opcode (25)
        //   1: propagate (0)
        //   2..4: length (11)
        //   4..8: destination (root)
        //   8..12: event-mask (SubstructureRedirect | SubstructureNotify)
        //   12..44: 32-byte ClientMessage event
        let mut req = [0u8; 44];
        req[0] = OPCODE_SEND_EVENT;
        req[1] = 0;
        req[2..4].copy_from_slice(&11u16.to_le_bytes());
        req[4..8].copy_from_slice(&self.root.to_le_bytes());
        req[8..12].copy_from_slice(&EWMH_ROOT_EVENT_MASK.to_le_bytes());

        // ClientMessage event:
        //   0: type = 33 (ClientMessage)
        //   1: format = 32
        //   2..4: sequence = 0
        //   4..8: window
        //   8..12: message_type (_NET_CLOSE_WINDOW)
        //   12..16: data32[0] = 0 (CurrentTime)
        //   16..20: data32[1] = 2 (source indication: pager / tool)
        let ev = &mut req[12..44];
        ev[0] = CLIENT_MESSAGE_EVENT;
        ev[1] = 32;
        ev[4..8].copy_from_slice(&window.to_le_bytes());
        ev[8..12].copy_from_slice(&net_close_window.to_le_bytes());
        ev[12..16].copy_from_slice(&0u32.to_le_bytes());
        ev[16..20].copy_from_slice(&2u32.to_le_bytes());

        self.stream.write_all(&req)?;
        self.stream.flush()
    }

    fn read_reply(&mut self) -> io::Result<Vec<u8>> {
        // Skip any asynchronous events until a reply (1) or error (0) arrives.
        for _ in 0..64 {
            let mut head = [0u8; 32];
            self.stream.read_exact(&mut head)?;
            match head[0] {
                1 => {
                    let extra_words = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
                    // Cap at 4 MiB to avoid malformed replies exhausting memory.
                    let extra_bytes = extra_words.saturating_mul(4).min(4 << 20);
                    let mut full = Vec::with_capacity(32 + extra_bytes);
                    full.extend_from_slice(&head);
                    if extra_bytes > 0 {
                        full.resize(32 + extra_bytes, 0);
                        self.stream.read_exact(&mut full[32..])?;
                    }
                    return Ok(full);
                }
                0 => {
                    return Err(io::Error::other(format!("X11 protocol error {}", head[1])));
                }
                _ => {
                    // Async event (32 bytes already consumed); keep reading.
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "too many X11 events before reply",
        ))
    }

    /// Resolve the server-authenticated PID of the active EWMH foreground window
    /// via `_NET_ACTIVE_WINDOW` on the root window and `XResQueryClientIds`.
    pub(super) fn active_window_pid(&mut self) -> io::Result<ActiveWindowPid> {
        let net_active_window = self.atoms.net_active_window;
        if net_active_window == 0 {
            return Ok(ActiveWindowPid::Unknown);
        }
        let (fmt, raw_win) = self.get_property(self.root, net_active_window, ATOM_WINDOW, 1)?;
        if fmt != 32 || raw_win.len() < 4 {
            return Ok(ActiveWindowPid::Unknown);
        }
        let win = u32::from_le_bytes(raw_win[..4].try_into().unwrap());
        if win == 0 {
            return Ok(ActiveWindowPid::NoActiveWindow);
        }
        match self.client_pid_for_xid(win)? {
            Some(pid) => Ok(ActiveWindowPid::Pid(pid)),
            None => Ok(ActiveWindowPid::Unknown),
        }
    }

    pub(super) fn close_matching_windows(
        &mut self,
        rules: &[(String, String)],
        is_pid_protected: impl Fn(u32) -> bool,
    ) -> io::Result<Vec<WindowClose>> {
        let net_client_list = self.atoms.net_client_list;
        let net_close_window = self.atoms.net_close_window;
        if net_client_list == 0 || net_close_window == 0 {
            return Ok(Vec::new());
        }

        let (fmt, raw_windows) =
            self.get_property(self.root, net_client_list, ATOM_WINDOW, 4096)?;
        if fmt != 32 || raw_windows.is_empty() {
            return Ok(Vec::new());
        }

        let mut closed = Vec::new();
        for &chunk in raw_windows.as_chunks::<4>().0 {
            let win = u32::from_le_bytes(chunk);
            if win == 0 {
                continue;
            }
            let Some(title) = self.window_title(win)?.filter(|t| !t.is_empty()) else {
                continue;
            };
            let Some((pattern, block)) = rules
                .iter()
                .find(|(pat, _)| window_title_matches(&title, pat))
            else {
                continue;
            };
            if let Some(pid) = self.client_pid_for_xid(win)?
                && is_pid_protected(pid)
            {
                continue;
            }
            self.send_close_window(win, net_close_window)?;
            closed.push(WindowClose {
                title,
                rule: pattern.clone(),
                block: block.clone(),
            });
        }
        Ok(closed)
    }

    fn window_title(&mut self, win: u32) -> io::Result<Option<String>> {
        if self.atoms.net_wm_name != 0 && self.atoms.utf8_string != 0 {
            let (fmt, bytes) =
                self.get_property(win, self.atoms.net_wm_name, self.atoms.utf8_string, 256)?;
            if fmt == 8 && !bytes.is_empty() {
                return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
            }
        }
        if self.atoms.wm_name != 0 {
            let (fmt, bytes) =
                self.get_property(win, self.atoms.wm_name, ATOM_ANY_PROPERTY_TYPE, 256)?;
            if fmt == 8 && !bytes.is_empty() {
                return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
            }
        }
        Ok(None)
    }
}

fn pad4(n: usize) -> usize {
    (n + 3) & !3
}

fn pad4_delta(n: usize) -> usize {
    (4 - (n % 4)) % 4
}

#[cfg(test)]
#[path = "x11_tests.rs"]
mod tests;

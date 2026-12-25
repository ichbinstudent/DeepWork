//! Closes windows by their title and tells which program is in the foreground,
//! on X11: window managers list their windows (EWMH), and the X server knows
//! their processes (the X-Resource extension 1.2), whatever the windows say.
//!
//! Speaks the little of the X11 protocol that this needs, so no C library is
//! needed. Without X11 (Wayland, no desktop) the guard isn't available.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deepwork_core::model::{is_protected_process, window_title_matches};

use super::procs::{is_user_account, read_small_file};
use crate::platform::unix_ipc::peer;
use crate::platform::{ForegroundWindow, WindowClose, WindowGuard};

const SOCKET_TIMEOUT: Duration = Duration::from_millis(500);
/// How often to look for displays, without and with a connection to one.
const LOOK_EVERY: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];
/// How long to leave a display alone that doesn't answer, so it can't hold up
/// everything else every second.
const RECONNECT_BACKOFF: Duration = Duration::from_secs(5);

const INTERN_ATOM: u8 = 16;
const GET_PROPERTY: u8 = 20;
const SEND_EVENT: u8 = 25;
const QUERY_EXTENSION: u8 = 98;
const XRES_QUERY_VERSION: u8 = 0;
const XRES_QUERY_CLIENT_IDS: u8 = 4;
/// `LocalClientPID` of X-Resource.
const LOCAL_PID: u32 = 2;
/// The predefined atom `WINDOW`.
const WINDOW: u32 = 33;
const CLIENT_MESSAGE: u32 = 33;
/// `SubstructureRedirectMask | SubstructureNotifyMask`, which window managers
/// listen for.
const ROOT_EVENTS: u32 = 0x0018_0000;
const COOKIE: &str = "MIT-MAGIC-COOKIE-1";

/// A display of this computer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Display {
    /// `0` for `:0`.
    number: String,
    /// The file with the cookie that opens it.
    xauthority: Option<PathBuf>,
    /// Who uses it, if not this process.
    uid: Option<u32>,
}

impl Display {
    /// `name` is a `DISPLAY` such as `:1.0`. `None` for another computer's.
    fn new(name: &str, xauthority: Option<PathBuf>, uid: Option<u32>) -> Option<Self> {
        let name = name.trim();
        let local = name
            .strip_prefix("unix:")
            .or_else(|| name.strip_prefix(':'))?;
        let number = local.split('.').next()?.to_string();
        let valid = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
        valid.then_some(Self {
            number,
            xauthority,
            uid,
        })
    }
}

/// Device, inode and change time of a display's socket: another X server makes
/// another one.
type SocketId = (u64, u64, i64, i64);

pub struct X11WindowGuard {
    uid_min: u32,
    own_pid: u32,
    /// The displays there are, and when they were looked up.
    displays: Option<(Instant, Vec<Display>)>,
    connections: HashMap<Display, Connection>,
    /// Displays to leave alone, until when.
    paused: HashMap<Display, Instant>,
    /// Sockets that turned out to belong to XWayland. They aren't connected to
    /// again: desktops start XWayland for each connection.
    xwayland: RefCell<HashSet<SocketId>>,
    sockets: PathBuf,
    timeout: Duration,
    backoff: Duration,
    find: Box<dyn Fn() -> Vec<Display> + Send>,
}

impl X11WindowGuard {
    pub fn new(uid_min: u32) -> Self {
        Self {
            uid_min,
            own_pid: std::process::id(),
            displays: None,
            connections: HashMap::new(),
            paused: HashMap::new(),
            xwayland: RefCell::default(),
            sockets: "/tmp/.X11-unix".into(),
            timeout: SOCKET_TIMEOUT,
            backoff: RECONNECT_BACKOFF,
            find: Box::new(move || {
                // A service has no session of its own: look at people's
                // programs.
                own_display(|name| std::env::var(name).ok())
                    .unwrap_or_else(|| peoples_displays(Path::new("/proc"), uid_min))
            }),
        }
    }

    fn displays(&mut self) -> Vec<Display> {
        let now = Instant::now();
        let look_every = LOOK_EVERY[usize::from(!self.connections.is_empty())];
        if let Some((at, displays)) = &self.displays
            && now.saturating_duration_since(*at) < look_every
        {
            return displays.clone();
        }
        let displays = (self.find)();
        self.connections
            .retain(|display, _| displays.contains(display));
        self.paused.retain(|_, until| now < *until);
        self.displays = Some((now, displays.clone()));
        displays
    }

    fn socket(&self, display: &Display) -> PathBuf {
        self.sockets.join(format!("X{}", display.number))
    }

    fn is_xwayland(&self, socket: &Path) -> bool {
        socket_id(socket).is_some_and(|id| self.xwayland.borrow().contains(&id))
    }

    /// Connects to a display, but not to XWayland. If it's sure to be another
    /// server and it is all that matters, there is no connection.
    fn connect(&self, display: &Display, only_check: bool) -> io::Result<Option<Connection>> {
        let socket = self.socket(display);
        let id = socket_id(&socket);
        let stream = UnixStream::connect(&socket)?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        let server = peer(&stream).ok_or(io::ErrorKind::PermissionDenied)?;
        // SAFETY: plain system call.
        let user = display.uid.unwrap_or_else(|| unsafe { libc::geteuid() });
        // The cookie is only for the real server.
        if server.uid != 0 && server.uid != user {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let pid = u32::try_from(server.pid).unwrap_or_default();
        let xwayland = program(pid).and_then(|(uid, name)| is_xwayland(uid, &name));
        if xwayland == Some(false) && only_check {
            return Ok(None);
        }
        let connection = if xwayland == Some(true) {
            Err(io::ErrorKind::Unsupported.into())
        } else {
            let cookie = || read_cookie(display.xauthority.as_deref()?, display);
            Connection::new(stream, &cookie().unwrap_or_default(), xwayland.is_none())
        };
        if connection.as_ref().is_err_and(is_unsupported) {
            self.xwayland.borrow_mut().extend(id);
        }
        connection.map(Some)
    }

    /// Asks the server of a display something. If the connection is an old one
    /// and the server is gone, there may be another one by now.
    fn ask<T>(
        &mut self,
        display: &Display,
        question: impl Fn(&mut Connection) -> io::Result<T>,
    ) -> io::Result<T> {
        if self.is_xwayland(&self.socket(display)) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        if self
            .paused
            .get(display)
            .is_some_and(|until| Instant::now() < *until)
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let answer = |mut connection: Connection| {
            question(&mut connection).map(|answer| (connection, answer))
        };
        let mut result = match self.connections.remove(display).map(answer) {
            Some(Err(err)) if !is_timeout(&err) => {
                self.displays = None;
                None
            }
            result => result,
        };
        if result.is_none() {
            let connection = self.connect(display, false);
            result = connection
                .and_then(|c| c.map(answer).transpose())
                .transpose();
        }
        match result.unwrap_or_else(|| Err(io::ErrorKind::NotConnected.into())) {
            Ok((connection, answer)) => {
                self.connections.insert(display.clone(), connection);
                Ok(answer)
            }
            Err(err) => {
                self.displays = None;
                if is_timeout(&err) || is_unsupported(&err) {
                    self.paused
                        .insert(display.clone(), Instant::now() + self.backoff);
                }
                Err(err)
            }
        }
    }

    /// Whether a process isn't to be closed: this service, root's and system
    /// accounts' processes, and the parts of the desktop. The program has to be
    /// root's, not just have the name of one.
    fn is_protected(&self, pid: u32) -> bool {
        let user = fs::metadata(format!("/proc/{pid}")).map(|meta| meta.uid());
        pid <= 1
            || pid == self.own_pid
            || user.is_ok_and(|uid| !is_user_account(uid, self.uid_min))
            || program(pid).is_some_and(|(uid, name)| uid == 0 && is_protected_process(&name))
    }
}

fn is_timeout(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn is_unsupported(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::Unsupported
}

fn socket_id(path: &Path) -> Option<SocketId> {
    let meta = fs::symlink_metadata(path).ok()?;
    let is_socket = meta.file_type().is_socket();
    is_socket.then(|| (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
}

impl WindowGuard for X11WindowGuard {
    fn available(&self) -> bool {
        if !self.connections.is_empty() {
            return true;
        }
        let sockets = fs::read_dir(&self.sockets).into_iter().flatten().flatten();
        let mut sockets = sockets.filter_map(|socket| socket_id(&socket.path()));
        sockets.any(|id| !self.xwayland.borrow().contains(&id))
            && (self.find)().iter().any(|display| {
                !self.is_xwayland(&self.socket(display)) && self.connect(display, true).is_ok()
            })
    }

    fn close_matching(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
        let mut closed = Vec::new();
        if rules.is_empty() {
            return closed;
        }
        for display in self.displays() {
            let windows = self
                .ask(&display, |x| x.matching_windows(rules))
                .unwrap_or_default();
            let windows: Vec<_> = windows
                .into_iter()
                .filter(|(_, pid, _)| !pid.is_some_and(|pid| self.is_protected(pid)))
                .collect();
            let close = |x: &mut Connection| {
                windows
                    .iter()
                    .try_for_each(|(window, ..)| x.close_window(*window))
            };
            if !windows.is_empty() && self.ask(&display, close).is_ok() {
                closed.extend(windows.into_iter().map(|(.., closed)| closed));
            }
        }
        closed
    }

    fn supports_foreground_pids(&self) -> bool {
        self.available()
    }

    /// `None` if any display can't tell, so that all programs count as used.
    fn foreground_pids(&mut self) -> Option<HashSet<u32>> {
        let mut pids = None;
        for display in self.displays() {
            let was_connected = self.connections.contains_key(&display);
            match self.ask(&display, Connection::active_window_pid) {
                Ok(pid) => pids.get_or_insert_with(HashSet::new).extend(pid?),
                Err(_) if was_connected => return None,
                // Nobody can use it, or it doesn't answer: the others count.
                Err(_) => {}
            }
        }
        pids
    }

    fn supports_foreground_context(&self) -> bool {
        self.available()
    }

    fn foreground_window(&mut self) -> Option<ForegroundWindow> {
        for display in self.displays() {
            if let Ok(Some(Some((pid, title)))) = self.ask(&display, Connection::active_window_info)
            {
                return Some(ForegroundWindow { pid, title });
            }
        }
        None
    }

    fn minimize_pid(&mut self, target_pid: u32) -> bool {
        if target_pid == 0 || self.is_protected(target_pid) {
            return false;
        }
        let mut minimized = false;
        for display in self.displays() {
            if self
                .ask(&display, |x| x.minimize_windows_for_pid(target_pid))
                .is_ok_and(|did| did)
            {
                minimized = true;
            }
        }
        minimized
    }
}

/// The display that this process was started on, from its environment: none on
/// Wayland, where XWayland sets `DISPLAY`. `None` if it isn't part of a session.
fn own_display(variable: impl Fn(&str) -> Option<String>) -> Option<Vec<Display>> {
    let set = |name| variable(name).filter(|value| !value.trim().is_empty());
    let (wayland, session) = (set("WAYLAND_DISPLAY"), set("XDG_SESSION_TYPE"));
    let is_wayland = session
        .as_ref()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("wayland"));
    if wayland.is_some() || is_wayland {
        return Some(vec![]);
    }
    let Some(name) = set("DISPLAY") else {
        return session.map(|_| vec![]);
    };
    let xauthority = set("XAUTHORITY").map(PathBuf::from);
    Some(Display::new(&name, xauthority, None).into_iter().collect())
}

/// The displays that people's programs were started on. That a program says it
/// is on Wayland doesn't count: anybody could hide a display with that. What a
/// display really is shows when connecting to it.
fn peoples_displays(proc: &Path, uid_min: u32) -> Vec<Display> {
    // The files with cookies: the first one that a program names, and the
    // default ones.
    let mut found: BTreeMap<(u32, String), (Option<PathBuf>, BTreeSet<PathBuf>)> = BTreeMap::new();
    for process in fs::read_dir(proc).into_iter().flatten().flatten() {
        let path = process.path();
        let is_process = process
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit);
        let uid = fs::metadata(&path).map_or(0, |meta| meta.uid());
        if !is_process || !is_user_account(uid, uid_min) {
            continue;
        }
        let environment = fs::read(path.join("environ")).unwrap_or_default();
        let variable = |name: &str| {
            let mut entries = environment
                .split(|&b| b == 0)
                .filter_map(|e| str::from_utf8(e).ok());
            let value = entries.find_map(|entry| entry.strip_prefix(name)?.strip_prefix('='));
            value.filter(|value| !value.trim().is_empty())
        };
        let Some(display) = variable("DISPLAY").and_then(|name| Display::new(name, None, None))
        else {
            continue;
        };
        let (named, defaults) = found.entry((uid, display.number)).or_default();
        if named.is_none() {
            *named = variable("XAUTHORITY").map(PathBuf::from);
        }
        defaults.extend(variable("HOME").map(|home| Path::new(home).join(".Xauthority")));
    }
    let is_file = |path: &PathBuf| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file());
    let displays = found
        .into_iter()
        .map(|((uid, number), (named, defaults))| Display {
            number,
            xauthority: named.or_else(|| defaults.into_iter().find(is_file)),
            uid: Some(uid),
        });
    displays.collect()
}

/// Whether nobody but root can change what is in the folder of `path`.
fn is_in_roots_folder(path: &Path) -> bool {
    let Some(folder) = path.parent() else {
        return false;
    };
    let link = fs::symlink_metadata(folder);
    let folder = fs::metadata(folder);
    link.is_ok_and(|link| !link.is_symlink() || link.uid() == 0)
        && folder.is_ok_and(|dir| dir.is_dir() && dir.uid() == 0 && dir.mode() & 0o002 == 0)
}

/// The cookie for a display from an `.Xauthority` file of its user, or from one
/// of root's: display managers keep them in `/run`.
fn read_cookie(path: &Path, display: &Display) -> Option<Vec<u8>> {
    let (meta, content) = read_small_file(path)?;
    let trusted = display
        .uid
        .is_none_or(|uid| meta.uid() == uid || (meta.uid() == 0 && is_in_roots_folder(path)));
    trusted
        .then(|| find_cookie(&content, &display.number))
        .flatten()
}

fn find_cookie(mut data: &[u8], display: &str) -> Option<Vec<u8>> {
    loop {
        // The kind of address, then four texts with their lengths.
        data = data.get(2..)?;
        let mut fields = [&data[..0]; 4];
        for field in &mut fields {
            let (length, rest) = data.split_first_chunk()?;
            (*field, data) = rest.split_at_checked(u16::from_be_bytes(*length).into())?;
        }
        let [_address, number, name, cookie] = fields;
        if name == COOKIE.as_bytes() && number == display.as_bytes() {
            return Some(cookie.to_vec());
        }
    }
}

/// Owner and file name of the program that a process runs, also while an update
/// replaces it.
fn program(pid: u32) -> Option<(u32, String)> {
    let exe = format!("/proc/{pid}/exe");
    let link = fs::read_link(&exe).ok()?;
    let name = link.file_name()?.to_str()?;
    let name = name.strip_suffix(" (deleted)").unwrap_or(name).to_string();
    Some((fs::metadata(&exe).ok()?.uid(), name))
}

/// Whether the program behind a display's socket is XWayland. `None` if only
/// the server can tell: KWin and GNOME Shell make the socket for XWayland, and
/// start it when something connects.
fn is_xwayland(uid: u32, name: &str) -> Option<bool> {
    let root = uid == 0;
    match name {
        "Xwayland" if root => Some(true),
        name => name.starts_with('X').then_some(false),
    }
}

/// A connection to an X server. Its atoms (numbers for names) are 0 if nobody
/// has used the name yet.
struct Connection {
    stream: UnixStream,
    root: u32,
    active_window: u32,
    client_list: u32,
    close_window: u32,
    change_state: u32,
    /// The kinds of titles with their types; 0 is any.
    titles: [(u32, u32); 2],
    /// The opcode of X-Resource.
    xres: Option<u8>,
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// A name in a request, with its length.
fn named(name: &str) -> Vec<u8> {
    [&words(&[name.len() as u32]), name.as_bytes()].concat()
}

fn padded(length: usize) -> usize {
    length.next_multiple_of(4)
}

impl Connection {
    fn new(mut stream: UnixStream, cookie: &[u8], maybe_xwayland: bool) -> io::Result<Self> {
        let name = if cookie.is_empty() { "" } else { COOKIE };
        // Little endian, version 11.0.
        let mut hello = vec![b'l', 0, 11, 0, 0, 0];
        hello.extend(words(&[name.len() as u32 | (cookie.len() as u32) << 16]));
        hello.resize(12, 0);
        for part in [name.as_bytes(), cookie] {
            hello.extend(part);
            hello.resize(padded(hello.len()), 0);
        }
        stream.write_all(&hello)?;
        let mut head = [0; 8];
        stream.read_exact(&mut head)?;
        let mut setup = vec![0; usize::from(u16::from_le_bytes([head[6], head[7]])) * 4];
        stream.read_exact(&mut setup)?;
        if head[0] != 1 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // After 32 bytes come the vendor's name and the pixmap formats, then
        // the first screen, which starts with its root window.
        let root = setup.first_chunk::<32>().and_then(|start| {
            let vendor = usize::from(u16::from_le_bytes([start[16], start[17]]));
            let formats = usize::from(start[21]);
            word(&setup, 32 + padded(vendor) + formats * 8).filter(|_| start[20] > 0)
        });
        let mut x = Self {
            stream,
            root: root.ok_or(io::ErrorKind::InvalidData)?,
            active_window: 0,
            client_list: 0,
            close_window: 0,
            change_state: 0,
            titles: [(0, 0); 2],
            xres: None,
        };
        if maybe_xwayland && x.extension("XWAYLAND")?.is_some() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        x.active_window = x.atom("_NET_ACTIVE_WINDOW")?;
        x.client_list = x.atom("_NET_CLIENT_LIST")?;
        x.close_window = x.atom("_NET_CLOSE_WINDOW")?;
        x.change_state = x.atom("WM_CHANGE_STATE")?;
        x.titles = [
            (x.atom("_NET_WM_NAME")?, x.atom("UTF8_STRING")?),
            (x.atom("WM_NAME")?, 0),
        ];
        if let Some(xres) = x.extension("X-Resource")? {
            let version = x.request(xres, XRES_QUERY_VERSION, &[1, 0, 2, 0])?;
            let version = word(&version, 8).unwrap_or_default();
            let new_enough = (version & 0xffff, version >> 16) >= (1, 2);
            x.xres = new_enough.then_some(xres);
        }
        Ok(x)
    }

    fn send(&mut self, opcode: u8, detail: u8, body: &[u8]) -> io::Result<()> {
        let length = (1 + body.len().div_ceil(4)) as u16;
        let mut request = vec![opcode, detail];
        request.extend(length.to_le_bytes());
        request.extend(body);
        request.resize(padded(request.len()), 0);
        self.stream.write_all(&request)
    }

    /// Sends a request and waits for its reply.
    fn request(&mut self, opcode: u8, detail: u8, body: &[u8]) -> io::Result<Vec<u8>> {
        self.send(opcode, detail, body)?;
        for _ in 0..64 {
            let mut reply = vec![0; 32];
            self.stream.read_exact(&mut reply)?;
            match reply[0] {
                0 => return Err(io::Error::other(format!("X11 error {}", reply[1]))),
                1 => {
                    let more = word(&reply, 4).unwrap_or_default() as usize * 4;
                    // Nothing that is asked for has more than 4 MiB.
                    reply.resize(32 + more.min(4 << 20), 0);
                    self.stream.read_exact(&mut reply[32..])?;
                    return Ok(reply);
                }
                // Events, which nobody asked for.
                _ => {}
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }

    /// The opcode of an extension, if the server has it.
    fn extension(&mut self, name: &str) -> io::Result<Option<u8>> {
        let reply = self.request(QUERY_EXTENSION, 0, &named(name))?;
        Ok((reply[8] != 0).then_some(reply[9]))
    }

    fn atom(&mut self, name: &str) -> io::Result<u32> {
        let reply = self.request(INTERN_ATOM, 1, &named(name))?;
        Ok(word(&reply, 8).unwrap_or_default())
    }

    /// A property of a window with `bits` per item (0 bytes if it has none of
    /// this type), up to a number of words.
    fn property(
        &mut self,
        window: u32,
        (property, kind): (u32, u32),
        bits: u8,
        most: u32,
    ) -> io::Result<Vec<u8>> {
        if property == 0 {
            return Ok(vec![]);
        }
        let mut reply =
            self.request(GET_PROPERTY, 0, &words(&[window, property, kind, 0, most]))?;
        let length = word(&reply, 16).unwrap_or_default() as usize * usize::from(bits / 8);
        if reply[1] != bits || reply.len() < 32 + length {
            return Ok(vec![]);
        }
        Ok(reply.drain(32..32 + length).collect())
    }

    /// The process that a window belongs to, if the server is sure about it.
    fn pid(&mut self, window: u32) -> io::Result<Option<u32>> {
        let Some(xres) = self.xres else {
            return Ok(None);
        };
        let reply = self.request(xres, XRES_QUERY_CLIENT_IDS, &words(&[1, window, LOCAL_PID]))?;
        let mut at = 32;
        for _ in 0..word(&reply, 8).unwrap_or_default() {
            // The window, the kind of id, its length, and the id.
            let (Some(kind), Some(length)) = (word(&reply, at + 4), word(&reply, at + 8)) else {
                break;
            };
            let pid = word(&reply, at + 12).filter(|_| kind & LOCAL_PID != 0 && length >= 4);
            if let Some(pid) = pid.filter(|pid| i32::try_from(*pid).is_ok_and(|pid| pid > 0)) {
                return Ok(Some(pid));
            }
            at += 12 + padded(length as usize);
        }
        Ok(None)
    }

    /// The process of the active window: `None` if that's unknown,
    /// `Some(None)` if no window is active.
    fn active_window_pid(&mut self) -> io::Result<Option<Option<u32>>> {
        let window = self.property(self.root, (self.active_window, WINDOW), 32, 1)?;
        match word(&window, 0) {
            None => Ok(None),
            Some(0) => Ok(Some(None)),
            Some(window) => Ok(self.pid(window)?.map(Some)),
        }
    }

    /// The process and title of the active window: `None` if unknown,
    /// `Some(None)` if no window is active.
    fn active_window_info(&mut self) -> io::Result<Option<Option<(u32, String)>>> {
        let window = self.property(self.root, (self.active_window, WINDOW), 32, 1)?;
        match word(&window, 0) {
            None => Ok(None),
            Some(0) => Ok(Some(None)),
            Some(window) => {
                let Some(pid) = self.pid(window)? else {
                    return Ok(None);
                };
                let title = self.title(window)?;
                Ok(Some(Some((pid, title))))
            }
        }
    }

    fn minimize_windows_for_pid(&mut self, target_pid: u32) -> io::Result<bool> {
        if self.change_state == 0 {
            return Ok(false);
        }
        let windows = self.property(self.root, (self.client_list, WINDOW), 32, 4096)?;
        let mut minimized = false;
        for window in windows
            .as_chunks::<4>()
            .0
            .iter()
            .map(|id| u32::from_le_bytes(*id))
        {
            if self.pid(window)? == Some(target_pid) {
                // ICCCM WM_CHANGE_STATE with IconicState (3).
                let event = [
                    CLIENT_MESSAGE | 32 << 8,
                    window,
                    self.change_state,
                    3,
                    0,
                    0,
                    0,
                    0,
                ];
                self.send(
                    SEND_EVENT,
                    0,
                    &words(&[&[self.root, ROOT_EVENTS], &event[..]].concat()),
                )?;
                minimized = true;
            }
        }
        Ok(minimized)
    }

    fn title(&mut self, window: u32) -> io::Result<String> {
        for kind in self.titles {
            let title = self.property(window, kind, 8, 256)?;
            if !title.is_empty() {
                return Ok(String::from_utf8_lossy(&title).into_owned());
            }
        }
        Ok(String::new())
    }

    /// The windows whose titles match one of the rules, with their processes.
    fn matching_windows(
        &mut self,
        rules: &[(String, String)],
    ) -> io::Result<Vec<(u32, Option<u32>, WindowClose)>> {
        let mut matching = Vec::new();
        if self.close_window == 0 {
            return Ok(matching);
        }
        let windows = self.property(self.root, (self.client_list, WINDOW), 32, 4096)?;
        for window in windows
            .as_chunks::<4>()
            .0
            .iter()
            .map(|id| u32::from_le_bytes(*id))
        {
            let title = self.title(window)?;
            let rule = rules
                .iter()
                .find(|(rule, _)| window_title_matches(&title, rule));
            if let Some((rule, block)) = rule.filter(|_| !title.is_empty()).cloned() {
                let pid = self.pid(window)?;
                matching.push((window, pid, WindowClose { title, rule, block }));
            }
        }
        Ok(matching)
    }

    /// Asks the window manager to close a window, as a taskbar does.
    fn close_window(&mut self, window: u32) -> io::Result<()> {
        let event = [
            CLIENT_MESSAGE | 32 << 8,
            window,
            self.close_window,
            0,
            2,
            0,
            0,
            0,
        ];
        self.send(
            SEND_EVENT,
            0,
            &words(&[&[self.root, ROOT_EVENTS], &event[..]].concat()),
        )
    }
}

#[cfg(test)]
#[path = "x11_tests.rs"]
mod tests;

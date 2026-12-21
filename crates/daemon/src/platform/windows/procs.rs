//! Listing and closing people's processes.
//!
//! Programs that were open before are asked to close first, the way a click
//! on their close button does, so they can save. The service can't reach
//! windows from its own session, so it starts itself in the person's session
//! for that ([`CLOSE_WINDOWS`]).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs::File;
use std::mem::{size_of, zeroed};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, HANDLE_FLAG_INHERIT, HWND, INVALID_HANDLE_VALUE,
    LPARAM, SetHandleInformation, UNICODE_STRING, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE,
    SecurityImpersonation, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY,
    TOKEN_USER, TokenElevation, TokenPrimary, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::ReadFile;
use windows_sys::Win32::Storage::Packaging::Appx::GetPackageFamilyName;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSQueryUserToken};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop};
use windows_sys::Win32::System::SystemInformation::{GetSystemTimeAsFileTime, GetTickCount};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcessId, GetExitCodeProcess,
    GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};

use deepwork_core::model::{is_protected_process, window_title_matches};
use deepwork_core::windows::{owned_by_system, sid_string};
use serde::{Deserialize, Serialize};

use crate::platform::{ProcessTable, UserActivity, WindowClose, WindowGuard};
use crate::procs::Proc;

/// `deepwork-daemon --close-windows PID,PID…`: ask these processes to close
/// their windows.
pub const CLOSE_WINDOWS: &str = "--close-windows";

/// `deepwork-daemon --close-window-titles HEX_JSON`: ask visible top-level
/// windows whose titles match the encoded `(pattern, block)` rules to close
/// via `WM_CLOSE`.
pub const CLOSE_WINDOW_TITLES: &str = "--close-window-titles";

/// `deepwork-daemon --query-session-activity`: report the active foreground
/// window PID, input idle milliseconds, and desktop lock state for the current
/// interactive user session as JSON on stdout.
pub const QUERY_SESSION_ACTIVITY: &str = "--query-session-activity";

/// Minimum interval between Session 0 helper polls for user activity / foreground PID.
const ACTIVITY_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Discard stale cached user-session activity reports after this duration.
const ACTIVITY_CACHE_TTL: Duration = Duration::from_secs(15);
/// `DESKTOP_READOBJECTS` access mask for `OpenInputDesktop`.
const DESKTOP_READOBJECTS: u32 = 0x0001;

/// A program younger than this (in 100 ns, as in FILETIME) has nothing to
/// save yet and is closed right away.
const YOUNG: u64 = 10 * 10_000_000;

const GRACE: Duration = Duration::from_secs(10);

/// The processes seen last time (pid to what it is), so only new ones are
/// looked at closely.
#[derive(Default)]
pub struct Processes {
    known: Mutex<HashMap<u32, Proc>>,
}

impl ProcessTable for Processes {
    fn list(&self) -> Vec<Proc> {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        let mut now = HashMap::new();
        for (pid, name) in snapshot() {
            let Some(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
                continue;
            };
            let Some(start) = started(&process) else {
                continue;
            };
            let p = known
                .remove(&pid)
                .filter(|p| p.start_time == start)
                .unwrap_or_else(|| describe(&process, pid, name, start));
            now.insert(pid, p);
        }
        *known = now;
        known.values().cloned().collect()
    }

    /// Enough to answer "save changes?".
    fn grace(&self) -> Duration {
        GRACE
    }

    fn terminate(&self, processes: &[Proc], force: bool) {
        let now = now();
        // By session, and whether they run elevated.
        let mut ask: HashMap<(u32, bool), (Vec<u32>, Option<OwnedHandle>)> = HashMap::new();
        for p in processes {
            // Keeps the pid from being reused meanwhile.
            let Some(handle) = open(p.pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION)
            else {
                continue;
            };
            if started(&handle) != Some(p.start_time) {
                continue;
            }
            if !force
                && now.saturating_sub(p.start_time) > YOUNG
                && let Some(session) = session_of(p.pid)
            {
                let token = elevated_token(&handle);
                let (pids, with) = ask.entry((session, token.is_some())).or_default();
                pids.push(p.pid);
                *with = with.take().or(token);
                continue;
            }
            // SAFETY: a process handle with the right to terminate it.
            unsafe { TerminateProcess(handle.as_raw_handle() as HANDLE, 1) };
        }
        for ((session, _), (pids, token)) in ask {
            close_windows_in(session, &pids, token);
        }
    }
}

/// Every process's id and file name.
fn snapshot() -> Vec<(u32, String)> {
    let mut list = vec![];
    // SAFETY: the snapshot handle is checked and closed; the entry is
    // initialised with its size as documented.
    unsafe {
        let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if h == INVALID_HANDLE_VALUE {
            return list;
        }
        let h = OwnedHandle::from_raw_handle(h as RawHandle);
        let mut e: PROCESSENTRY32W = zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(h.as_raw_handle() as HANDLE, &mut e) != 0;
        while more {
            list.push((e.th32ProcessID, text(&e.szExeFile)));
            more = Process32NextW(h.as_raw_handle() as HANDLE, &mut e) != 0;
        }
    }
    list
}

/// A UTF-16 string up to its NUL.
fn text(s: &[u16]) -> String {
    let end = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

fn open(pid: u32, access: u32) -> Option<OwnedHandle> {
    // SAFETY: plain call; a handle we get is ours.
    unsafe {
        let h = OpenProcess(access, 0, pid);
        (!h.is_null()).then(|| OwnedHandle::from_raw_handle(h as RawHandle))
    }
}

fn filetime(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

fn now() -> u64 {
    // SAFETY: valid out pointer.
    unsafe {
        let mut t: FILETIME = zeroed();
        GetSystemTimeAsFileTime(&mut t);
        filetime(t)
    }
}

/// When the process started.
fn started(process: &OwnedHandle) -> Option<u64> {
    // SAFETY: valid handle and out pointers.
    unsafe {
        let [mut start, mut exit, mut kernel, mut user]: [FILETIME; 4] = zeroed();
        (GetProcessTimes(
            process.as_raw_handle() as HANDLE,
            &mut start,
            &mut exit,
            &mut kernel,
            &mut user,
        ) != 0)
            .then(|| filetime(start))
    }
}

/// The session a process runs in; `None` for session 0, where services run.
fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0;
    // SAFETY: valid out pointer.
    let ok = unsafe { ProcessIdToSessionId(pid, &mut session) } != 0;
    (ok && session != 0).then_some(session)
}

/// Whether a SID is a person's account (of this computer, a domain, or
/// Entra ID), not SYSTEM, a service or the window manager.
fn is_person(sid: &str) -> bool {
    sid.starts_with("S-1-5-21-") || sid.starts_with("S-1-12-1-")
}

fn describe(process: &OwnedHandle, pid: u32, name: String, start: u64) -> Proc {
    let person = session_of(pid).is_some() && user(process).is_some_and(|sid| is_person(&sid));
    if !person {
        return Proc {
            pid,
            privileged: true,
            comm: name,
            start_time: start,
            ..Default::default()
        };
    }
    let exe = exe(process).unwrap_or_default();
    let cmdline = cmdline(process).unwrap_or_default();
    // Only matters for names that are protected.
    let file = exe.rsplit('\\').next().unwrap_or_default();
    let package = package_family(process);
    let protected =
        is_protected_process(file) || package.as_deref().is_some_and(is_protected_process);
    let system_exe = protected && belongs_to_system(&exe);
    Proc {
        pid,
        privileged: false,
        comm: name,
        system_exe,
        argv0: first_argument(&cmdline).to_string(),
        cmdline,
        app_id: package,
        // Apps aren't told apart from the rest yet (no allow-only blocks).
        app_unit: None,
        ppid: 0,
        start_time: start,
        exe,
    }
}

/// The SID of the user a process runs as.
fn user(process: &OwnedHandle) -> Option<String> {
    // SAFETY: valid handles and out pointers; the buffer is aligned and big
    // enough for TOKEN_USER and any SID.
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(process.as_raw_handle() as HANDLE, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let token = OwnedHandle::from_raw_handle(token as RawHandle);
        let mut buf = [0u64; (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize) / 8 + 1];
        let mut len = 0;
        if GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut len,
        ) == 0
        {
            return None;
        }
        sid_string((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

/// The program's file, as the kernel knows it.
fn exe(process: &OwnedHandle) -> Option<String> {
    let mut buf = vec![0u16; 32 * 1024];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer holds `len` characters.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle() as HANDLE,
            PROCESS_NAME_WIN32,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

fn cmdline(process: &OwnedHandle) -> Option<String> {
    let mut len = 0u32;
    // SAFETY: a size query, then a buffer of that size (u64s keep it
    // aligned). The kernel fills in a UNICODE_STRING that points into the
    // same buffer; both are checked against it.
    unsafe {
        let h = process.as_raw_handle() as HANDLE;
        NtQueryInformationProcess(h, ProcessCommandLineInformation, null_mut(), 0, &mut len);
        if len == 0 || len > 1 << 20 {
            return None;
        }
        let mut buf = vec![0u64; len as usize / 8 + 1];
        let size = (buf.len() * 8) as u32;
        if NtQueryInformationProcess(
            h,
            ProcessCommandLineInformation,
            buf.as_mut_ptr().cast(),
            size,
            &mut len,
        ) < 0
        {
            return None;
        }
        let s = &*buf.as_ptr().cast::<UNICODE_STRING>();
        let base = buf.as_ptr() as usize;
        let start = (s.Buffer as usize).checked_sub(base)?;
        if start + s.Length as usize > size as usize || !start.is_multiple_of(2) {
            return None;
        }
        let chars = std::slice::from_raw_parts(s.Buffer, s.Length as usize / 2);
        Some(String::from_utf16_lossy(chars))
    }
}

/// The first argument of a command line, without quotes.
fn first_argument(cmdline: &str) -> &str {
    let s = cmdline.trim_start();
    match s.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => s.split_whitespace().next().unwrap_or(s),
    }
}

/// The package family name of a Store app (`SpotifyAB.SpotifyMusic_…`).
fn package_family(process: &OwnedHandle) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer holds `len` characters.
    let code = unsafe {
        GetPackageFamilyName(
            process.as_raw_handle() as HANDLE,
            &mut len,
            buf.as_mut_ptr(),
        )
    };
    debug_assert_ne!(code, ERROR_INSUFFICIENT_BUFFER);
    (code == 0).then(|| text(&buf))
}

/// Whether a program file belongs to Windows or the administrators.
fn belongs_to_system(exe: &str) -> bool {
    // Enough to see who owns it.
    const READ_CONTROL: u32 = 0x0002_0000;
    std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL)
        .open(exe)
        .is_ok_and(|f: File| owned_by_system(&f))
}

// ------------------------------------------------------------------ closing windows

/// A copy of an elevated process's token, `None` if it isn't elevated.
fn elevated_token(process: &OwnedHandle) -> Option<OwnedHandle> {
    // SAFETY: valid handles and out pointers; every handle is closed.
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(
            process.as_raw_handle() as HANDLE,
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut token,
        ) == 0
        {
            return None;
        }
        let token = OwnedHandle::from_raw_handle(token as RawHandle);
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0;
        if GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        ) == 0
            || elevation.TokenIsElevated == 0
        {
            return None;
        }
        let mut copy: HANDLE = null_mut();
        (DuplicateTokenEx(
            token.as_raw_handle() as HANDLE,
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut copy,
        ) != 0)
            .then(|| OwnedHandle::from_raw_handle(copy as RawHandle))
    }
}

/// Ask processes of a session to close, in that session: with the rights of
/// `token` (elevated programs' windows only take messages from elevated
/// programs), otherwise those of the person signed in there.
fn close_windows_in(session: u32, pids: &[u32], token: Option<OwnedHandle>) {
    // SAFETY: no preconditions.
    if session_of(unsafe { GetCurrentProcessId() }) == Some(session) {
        close_windows(pids);
        return;
    }
    let Ok(me) = std::env::current_exe() else {
        return;
    };
    let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let exe = wide(&me.to_string_lossy());
    let mut line = wide(&format!(
        "\"{}\" {CLOSE_WINDOWS} {}",
        me.display(),
        pids.join(",")
    ));
    let mut desktop = wide(r"winsta0\default");
    // SAFETY: valid NUL-terminated strings and out pointers, all alive
    // during the calls; every handle is closed.
    unsafe {
        let token = match token {
            Some(token) => token,
            None => {
                let mut token: HANDLE = null_mut();
                // Needs SYSTEM. Without it, programs are closed without asking.
                if WTSQueryUserToken(session, &mut token) == 0 {
                    eprintln!(
                        "deepwork: cannot ask programs in session {session} to close: {}",
                        std::io::Error::last_os_error()
                    );
                    return;
                }
                OwnedHandle::from_raw_handle(token as RawHandle)
            }
        };
        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        startup.lpDesktop = desktop.as_mut_ptr();
        let mut info: PROCESS_INFORMATION = zeroed();
        if CreateProcessAsUserW(
            token.as_raw_handle() as HANDLE,
            exe.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &startup,
            &mut info,
        ) == 0
        {
            eprintln!(
                "deepwork: cannot ask programs to close: {}",
                std::io::Error::last_os_error()
            );
            return;
        }
        drop(OwnedHandle::from_raw_handle(info.hThread as RawHandle));
        let helper = OwnedHandle::from_raw_handle(info.hProcess as RawHandle);
        std::thread::spawn(move || watch(&helper));
    }
}

/// Report it when asking programs to close fails, or takes so long that they
/// don't get much time for it.
fn watch(helper: &OwnedHandle) {
    let asked = Instant::now();
    let h = helper.as_raw_handle() as HANDLE;
    // SAFETY: a valid process handle and out pointer.
    let (done, code) = unsafe {
        let done = WaitForSingleObject(h, GRACE.as_millis() as u32) == WAIT_OBJECT_0;
        let mut code = 0;
        GetExitCodeProcess(h, &mut code);
        (done, code)
    };
    let took = asked.elapsed().as_secs_f64();
    if !done {
        eprintln!("deepwork: asking programs to close takes more than {took:.1} s");
    } else if code != 0 || took > 2.0 {
        eprintln!("deepwork: asking programs to close took {took:.1} s (exit code {code:#x})");
    }
}

/// The [`CLOSE_WINDOWS`] command.
pub fn close_windows_command(pids: Option<String>) {
    let pids: Vec<u32> = pids
        .unwrap_or_default()
        .split(',')
        .filter_map(|p| p.parse().ok())
        .collect();
    println!("asked {} windows to close", close_windows(&pids));
}

/// Ask every window of these processes to close, like a click on its close
/// button. Returns how many were asked.
fn close_windows(pids: &[u32]) -> usize {
    struct Asked {
        pids: HashSet<u32>,
        windows: usize,
    }
    unsafe extern "system" fn each(window: HWND, asked: LPARAM) -> i32 {
        // SAFETY: the pointer passed to EnumWindows below.
        let Asked { pids, windows } = unsafe { &mut *(asked as *mut Asked) };
        // SAFETY: windows may be gone by now, which these calls handle.
        unsafe {
            if IsWindowVisible(window) != 0 && (belongs(window, pids) || hosts(window, pids)) {
                *windows += usize::from(PostMessageW(window, WM_CLOSE, 0, 0) != 0);
            }
        }
        1
    }
    let mut asked = Asked {
        pids: pids.iter().copied().collect(),
        windows: 0,
    };
    // SAFETY: the callback only uses the pointer during the call.
    unsafe { EnumWindows(Some(each), &raw mut asked as LPARAM) };
    asked.windows
}

fn belongs(window: HWND, pids: &HashSet<u32>) -> bool {
    let mut pid = 0;
    // SAFETY: valid out pointer; a window that is gone has no process.
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pids.contains(&pid)
}

/// Whether a window frames one of theirs: Store apps' windows belong to
/// ApplicationFrameHost.
fn hosts(window: HWND, pids: &HashSet<u32>) -> bool {
    struct Search<'a> {
        pids: &'a HashSet<u32>,
        found: bool,
    }
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> i32 {
        // SAFETY: the pointer passed to EnumChildWindows below.
        let search = unsafe { &mut *(search as *mut Search) };
        search.found = belongs(window, search.pids);
        i32::from(!search.found)
    }
    let mut search = Search { pids, found: false };
    // SAFETY: the callback only uses the pointer during the call.
    unsafe {
        EnumChildWindows(
            window,
            Some(each),
            (&raw mut search).cast::<c_void>() as LPARAM,
        )
    };
    search.found
}

// ------------------------------------------------------------------ window-title blocking

/// Activity snapshot produced by [`QUERY_SESSION_ACTIVITY`] inside an
/// interactive user session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SessionActivityReport {
    foreground_pid: Option<u32>,
    idle_ms: Option<u64>,
    locked: bool,
}

/// Windows window-title enforcer and foreground/idle session inspector.
///
/// Enumerates visible top-level windows in user sessions using
/// `EnumWindows` + `GetWindowTextW` and sends `WM_CLOSE` to matching
/// non-protected windows without terminating the host process. Also polls
/// foreground window PID, input idle duration, and desktop lock state via
/// rate-limited user-session helpers when running as SYSTEM in Session 0.
pub struct WindowsWindowGuard {
    tx: mpsc::Sender<Vec<WindowClose>>,
    rx: mpsc::Receiver<Vec<WindowClose>>,
    in_flight: HashSet<u32>,
    done_tx: mpsc::Sender<u32>,
    done_rx: mpsc::Receiver<u32>,
    activity_tx: mpsc::Sender<(u32, SessionActivityReport)>,
    activity_rx: mpsc::Receiver<(u32, SessionActivityReport)>,
    activity_in_flight: HashSet<u32>,
    activity_done_tx: mpsc::Sender<u32>,
    activity_done_rx: mpsc::Receiver<u32>,
    last_activity_poll: Option<Instant>,
    cached_reports: HashMap<u32, (Instant, SessionActivityReport)>,
}

impl WindowsWindowGuard {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let (activity_tx, activity_rx) = mpsc::channel();
        let (activity_done_tx, activity_done_rx) = mpsc::channel();
        Self {
            tx,
            rx,
            in_flight: HashSet::new(),
            done_tx,
            done_rx,
            activity_tx,
            activity_rx,
            activity_in_flight: HashSet::new(),
            activity_done_tx,
            activity_done_rx,
            last_activity_poll: None,
            cached_reports: HashMap::new(),
        }
    }

    fn poll_session_activity(&mut self) {
        let now = Instant::now();
        while let Ok(session) = self.activity_done_rx.try_recv() {
            self.activity_in_flight.remove(&session);
        }
        while let Ok((session, report)) = self.activity_rx.try_recv() {
            self.cached_reports.insert(session, (now, report));
        }
        self.cached_reports
            .retain(|_, (ts, _)| now.saturating_duration_since(*ts) <= ACTIVITY_CACHE_TTL);

        // SAFETY: no preconditions.
        let my_session = session_of(unsafe { GetCurrentProcessId() });
        if let Some(session) = my_session {
            if self
                .last_activity_poll
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1))
            {
                self.last_activity_poll = Some(now);
                let report = query_session_activity_in_current_session();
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

        let mut sessions = HashSet::new();
        for (pid, _) in snapshot() {
            if let Some(session) = session_of(pid) {
                sessions.insert(session);
            }
        }
        self.cached_reports
            .retain(|session, _| sessions.contains(session));
        for session in sessions {
            if !self.activity_in_flight.insert(session) {
                continue;
            }
            spawn_query_session_activity_in(
                session,
                self.activity_tx.clone(),
                self.activity_done_tx.clone(),
            );
        }
    }
}

impl WindowGuard for WindowsWindowGuard {
    fn available(&self) -> bool {
        true
    }

    fn close_matching(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
        while let Ok(session) = self.done_rx.try_recv() {
            self.in_flight.remove(&session);
        }
        let mut closed = Vec::new();
        while let Ok(mut batch) = self.rx.try_recv() {
            closed.append(&mut batch);
        }
        if rules.is_empty() {
            return closed;
        }
        // SAFETY: no preconditions.
        let my_session = session_of(unsafe { GetCurrentProcessId() });
        if my_session.is_some() {
            closed.extend(close_windows_by_title(rules));
            return closed;
        }
        // Running as SYSTEM in session 0: dispatch one helper per active user
        // session without blocking the enforcer tick.
        let mut sessions = HashSet::new();
        for (pid, _) in snapshot() {
            if let Some(session) = session_of(pid) {
                sessions.insert(session);
            }
        }
        let Ok(json) = serde_json::to_string(rules) else {
            return closed;
        };
        let encoded = hex_encode(json.as_bytes());
        for session in sessions {
            if !self.in_flight.insert(session) {
                continue;
            }
            spawn_close_window_titles_in(session, &encoded, self.tx.clone(), self.done_tx.clone());
        }
        closed
    }

    fn supports_foreground_pids(&self) -> bool {
        true
    }

    fn foreground_pids(&mut self) -> Option<HashSet<u32>> {
        self.poll_session_activity();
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

    fn supports_idle_detection(&self) -> bool {
        true
    }

    fn user_activity(&mut self) -> Option<UserActivity> {
        self.poll_session_activity();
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
}

/// The [`QUERY_SESSION_ACTIVITY`] user-session helper command.
pub fn query_session_activity_command() {
    let report = query_session_activity_in_current_session();
    if let Ok(out) = serde_json::to_string(&report) {
        println!("{out}");
    }
}

fn query_session_activity_in_current_session() -> SessionActivityReport {
    // SAFETY: OpenInputDesktop returns null when the secure/lock desktop is
    // active or inaccessible; valid handles are immediately closed.
    let locked = unsafe {
        let desk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desk.is_null() {
            true
        } else {
            CloseDesktop(desk);
            false
        }
    };

    // SAFETY: LASTINPUTINFO is initialized with its exact byte size.
    let idle_ms = unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii) != 0 {
            let now_tick = GetTickCount();
            Some(u64::from(now_tick.wrapping_sub(lii.dwTime)))
        } else {
            None
        }
    };

    let foreground_pid = if locked {
        None
    } else {
        foreground_window_pid()
    };

    SessionActivityReport {
        foreground_pid,
        idle_ms,
        locked,
    }
}

fn foreground_window_pid() -> Option<u32> {
    // SAFETY: GetForegroundWindow and GetWindowThreadProcessId handle null or
    // concurrently closed windows safely.
    let (hwnd, pid) = unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        (hwnd, pid)
    };
    if pid == 0 {
        return None;
    }
    // UWP / Store apps are framed by ApplicationFrameHost.exe; resolve the
    // hosted child window's PID when present.
    let is_frame_host = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
        .and_then(|h| exe(&h))
        .is_some_and(|path| {
            path.rsplit('\\')
                .next()
                .is_some_and(|f| f.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
        });
    if is_frame_host && let Some(child_pid) = hosted_child_pid(hwnd, pid) {
        return Some(child_pid);
    }
    Some(pid)
}

fn hosted_child_pid(window: HWND, host_pid: u32) -> Option<u32> {
    struct Search {
        host_pid: u32,
        found: Option<u32>,
    }
    unsafe extern "system" fn each(child: HWND, param: LPARAM) -> i32 {
        // SAFETY: pointer passed to EnumChildWindows below.
        let search = unsafe { &mut *(param as *mut Search) };
        let mut pid = 0u32;
        // SAFETY: valid out pointer.
        unsafe { GetWindowThreadProcessId(child, &mut pid) };
        if pid != 0 && pid != search.host_pid {
            search.found = Some(pid);
            0
        } else {
            1
        }
    }
    let mut search = Search {
        host_pid,
        found: None,
    };
    // SAFETY: callback only uses `search` during EnumChildWindows.
    unsafe { EnumChildWindows(window, Some(each), &raw mut search as LPARAM) };
    search.found
}

fn spawn_query_session_activity_in(
    session: u32,
    tx: mpsc::Sender<(u32, SessionActivityReport)>,
    done_tx: mpsc::Sender<u32>,
) {
    let Ok(me) = std::env::current_exe() else {
        let _ = done_tx.send(session);
        return;
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let exe = wide(&me.to_string_lossy());
    let mut line = wide(&format!("\"{}\" {QUERY_SESSION_ACTIVITY}", me.display(),));
    let mut desktop = wide(r"winsta0\default");

    // SAFETY: valid Win32 handles, NUL-terminated UTF-16 strings, and out
    // pointers; every handle is wrapped in OwnedHandle and closed.
    unsafe {
        let mut token: HANDLE = null_mut();
        if WTSQueryUserToken(session, &mut token) == 0 {
            let _ = done_tx.send(session);
            return;
        }
        let token = OwnedHandle::from_raw_handle(token as RawHandle);

        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: 1,
        };
        let mut read_pipe: HANDLE = null_mut();
        let mut write_pipe: HANDLE = null_mut();
        if CreatePipe(&mut read_pipe, &mut write_pipe, &sa, 0) == 0 {
            let _ = done_tx.send(session);
            return;
        }
        let read_pipe = OwnedHandle::from_raw_handle(read_pipe as RawHandle);
        let write_pipe = OwnedHandle::from_raw_handle(write_pipe as RawHandle);
        SetHandleInformation(read_pipe.as_raw_handle() as HANDLE, HANDLE_FLAG_INHERIT, 0);

        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        startup.lpDesktop = desktop.as_mut_ptr();
        startup.dwFlags = STARTF_USESTDHANDLES;
        startup.hStdOutput = write_pipe.as_raw_handle() as HANDLE;
        let mut info: PROCESS_INFORMATION = zeroed();
        let ok = CreateProcessAsUserW(
            token.as_raw_handle() as HANDLE,
            exe.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &startup,
            &mut info,
        );
        drop(write_pipe);
        if ok == 0 {
            let _ = done_tx.send(session);
            return;
        }
        drop(OwnedHandle::from_raw_handle(info.hThread as RawHandle));
        let helper = OwnedHandle::from_raw_handle(info.hProcess as RawHandle);
        std::thread::spawn(move || {
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let mut n = 0u32;
                let ok = ReadFile(
                    read_pipe.as_raw_handle() as HANDLE,
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut n,
                    null_mut(),
                );
                if ok == 0 || n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n as usize]);
                if raw.len() >= 1 << 16 {
                    break;
                }
            }
            WaitForSingleObject(helper.as_raw_handle() as HANDLE, 5_000);
            if let Ok(report) = serde_json::from_slice::<SessionActivityReport>(&raw) {
                let _ = tx.send((session, report));
            }
            let _ = done_tx.send(session);
        });
    }
}

/// The [`CLOSE_WINDOW_TITLES`] user-session helper command.
pub fn close_window_titles_command(encoded: Option<String>) {
    let Some(hex) = encoded else {
        return;
    };
    let Some(bytes) = hex_decode(&hex) else {
        return;
    };
    let Ok(rules) = serde_json::from_slice::<Vec<(String, String)>>(&bytes) else {
        return;
    };
    let closed = close_windows_by_title(&rules);
    let rows: Vec<(String, String, String)> = closed
        .into_iter()
        .map(|c| (c.title, c.rule, c.block))
        .collect();
    if let Ok(out) = serde_json::to_string(&rows) {
        println!("{out}");
    }
}

/// Enumerate visible top-level windows in the current desktop session, skip
/// DeepWork and protected system processes, and send `WM_CLOSE` to matching
/// windows.
fn close_windows_by_title(rules: &[(String, String)]) -> Vec<WindowClose> {
    struct Search<'a> {
        rules: &'a [(String, String)],
        own_pid: u32,
        closed: Vec<WindowClose>,
    }

    unsafe extern "system" fn each(window: HWND, param: LPARAM) -> i32 {
        // SAFETY: pointer passed to EnumWindows below.
        let search = unsafe { &mut *(param as *mut Search<'_>) };
        // SAFETY: window handles may become invalid concurrently; Win32 APIs
        // handle invalid handles by returning 0.
        unsafe {
            if IsWindowVisible(window) == 0 {
                return 1;
            }
            let len = GetWindowTextLengthW(window);
            if len <= 0 {
                return 1;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let written = GetWindowTextW(window, buf.as_mut_ptr(), buf.len() as i32);
            if written <= 0 {
                return 1;
            }
            let title = String::from_utf16_lossy(&buf[..written as usize]);
            let Some((pattern, block)) = search
                .rules
                .iter()
                .find(|(pat, _)| window_title_matches(&title, pat))
            else {
                return 1;
            };
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, &mut pid);
            if pid == 0 || pid == search.own_pid || is_window_pid_protected(pid) {
                return 1;
            }
            if PostMessageW(window, WM_CLOSE, 0, 0) != 0 {
                search.closed.push(WindowClose {
                    title,
                    rule: pattern.clone(),
                    block: block.clone(),
                });
            }
        }
        1
    }

    let mut search = Search {
        rules,
        // SAFETY: no preconditions.
        own_pid: unsafe { GetCurrentProcessId() },
        closed: Vec::new(),
    };
    // SAFETY: callback only accesses `search` during EnumWindows.
    unsafe { EnumWindows(Some(each), &raw mut search as LPARAM) };
    search.closed
}

fn is_window_pid_protected(pid: u32) -> bool {
    let Some(handle) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        // If we cannot inspect the process, err on the side of caution.
        return true;
    };
    if !user(&handle).is_some_and(|sid| is_person(&sid)) {
        return true;
    }
    if let Some(path) = exe(&handle) {
        let file = path.rsplit('\\').next().unwrap_or_default();
        if is_protected_process(file) {
            return true;
        }
    }
    if package_family(&handle)
        .as_deref()
        .is_some_and(is_protected_process)
    {
        return true;
    }
    false
}

fn spawn_close_window_titles_in(
    session: u32,
    encoded_rules: &str,
    tx: mpsc::Sender<Vec<WindowClose>>,
    done_tx: mpsc::Sender<u32>,
) {
    let Ok(me) = std::env::current_exe() else {
        let _ = done_tx.send(session);
        return;
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let exe = wide(&me.to_string_lossy());
    let mut line = wide(&format!(
        "\"{}\" {CLOSE_WINDOW_TITLES} {encoded_rules}",
        me.display(),
    ));
    let mut desktop = wide(r"winsta0\default");

    // SAFETY: valid Win32 handles, NUL-terminated UTF-16 strings, and out
    // pointers; every handle is wrapped in OwnedHandle and closed.
    unsafe {
        let mut token: HANDLE = null_mut();
        if WTSQueryUserToken(session, &mut token) == 0 {
            let _ = done_tx.send(session);
            return;
        }
        let token = OwnedHandle::from_raw_handle(token as RawHandle);

        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: 1,
        };
        let mut read_pipe: HANDLE = null_mut();
        let mut write_pipe: HANDLE = null_mut();
        if CreatePipe(&mut read_pipe, &mut write_pipe, &sa, 0) == 0 {
            let _ = done_tx.send(session);
            return;
        }
        let read_pipe = OwnedHandle::from_raw_handle(read_pipe as RawHandle);
        let write_pipe = OwnedHandle::from_raw_handle(write_pipe as RawHandle);
        SetHandleInformation(read_pipe.as_raw_handle() as HANDLE, HANDLE_FLAG_INHERIT, 0);

        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        startup.lpDesktop = desktop.as_mut_ptr();
        startup.dwFlags = STARTF_USESTDHANDLES;
        startup.hStdOutput = write_pipe.as_raw_handle() as HANDLE;
        let mut info: PROCESS_INFORMATION = zeroed();
        let ok = CreateProcessAsUserW(
            token.as_raw_handle() as HANDLE,
            exe.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &startup,
            &mut info,
        );
        // Drop the parent's write end so ReadFile reaches EOF when the child exits.
        drop(write_pipe);
        if ok == 0 {
            let _ = done_tx.send(session);
            return;
        }
        drop(OwnedHandle::from_raw_handle(info.hThread as RawHandle));
        let helper = OwnedHandle::from_raw_handle(info.hProcess as RawHandle);
        std::thread::spawn(move || {
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let mut n = 0u32;
                let ok = ReadFile(
                    read_pipe.as_raw_handle() as HANDLE,
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut n,
                    null_mut(),
                );
                if ok == 0 || n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n as usize]);
                if raw.len() >= 1 << 20 {
                    break;
                }
            }
            WaitForSingleObject(helper.as_raw_handle() as HANDLE, 5_000);
            if let Ok(rows) = serde_json::from_slice::<Vec<(String, String, String)>>(&raw) {
                let closes: Vec<WindowClose> = rows
                    .into_iter()
                    .map(|(title, rule, block)| WindowClose { title, rule, block })
                    .collect();
                if !closes.is_empty() {
                    let _ = tx.send(closes);
                }
            }
            let _ = done_tx.send(session);
        });
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let val = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &[hi, lo] in bytes.as_chunks::<2>().0 {
        out.push((val(hi)? << 4) | val(lo)?);
    }
    Some(out)
}

#[cfg(test)]
mod tests;

//! Listing and closing people's processes.
//!
//! Programs that were open before are asked to close first, the way a click
//! on their close button does, so they can save. The service can't reach
//! windows from its own session, so it starts itself in the person's session
//! for that ([`CLOSE_WINDOWS`]).

use deepwork_core::Held;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs::File;
use std::io::BufReader;
use std::mem::{size_of, zeroed};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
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
    SecurityImpersonation, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION,
    TOKEN_ELEVATION_TYPE, TOKEN_LINKED_TOKEN, TOKEN_QUERY, TOKEN_USER, TokenElevation,
    TokenElevationType, TokenElevationTypeLimited, TokenLinkedToken, TokenPrimary, TokenUser,
};
use windows_sys::Win32::Storage::Packaging::Appx::GetPackageFamilyName;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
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
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SW_MINIMIZE, ShowWindow, WM_CLOSE,
};

use deepwork_core::model::{is_protected_process, window_title_matches};
use deepwork_core::windows::{owned_by_system, sid_string};

use crate::platform::session_guard::{
    HelperControl, SessionActivityReport, SessionGuardBackend, SessionGuardManager, SpawnedHelper,
    run_session_guard_loop_with_minimize,
};
use crate::platform::{ForegroundWindow, ProcessTable, UserActivity, WindowClose, WindowGuard};
use crate::procs::Proc;

/// `deepwork-daemon --close-windows PID,PID…`: ask these processes to close
/// their windows.
pub const CLOSE_WINDOWS: &str = "--close-windows";

/// `deepwork-daemon --close-window-titles HEX_JSON`: one-shot user-session
/// fallback that closes visible windows matching the encoded title rules.
pub const CLOSE_WINDOW_TITLES: &str = "--close-window-titles";

/// `deepwork-daemon --session-guard`: persistent user-session helper that
/// answers session-activity queries and window-title close requests over
/// newline-delimited JSON on stdin/stdout.
pub const SESSION_GUARD: &str = "--session-guard";

/// Protected process and primary thread security descriptor for user-session
/// helpers (`--session-guard` and one-shot close helpers): owned by `SYSTEM`
/// (`O:SY`), protected DACL (`D:P`), granting full access (`GA`) only to
/// `SYSTEM` (`SY`) and Builtin Administrators (`BA`). Standard users are
/// omitted, denying `PROCESS_TERMINATE`, `PROCESS_SUSPEND_RESUME`,
/// `PROCESS_VM_WRITE`, `WRITE_DAC`, and `WRITE_OWNER`.
const SESSION_HELPER_SDDL: &str = "O:SYD:P(A;;GA;;;SY)(A;;GA;;;BA)";

/// Maximum hex-encoded rule payload length per one-shot `--close-window-titles`
/// invocation, keeping the Win32 command line well under the 32,767-char limit.
const MAX_ONE_SHOT_TITLE_HEX_LEN: usize = 16_384;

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
        let mut known = self.known.lock().held();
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
    let package = package_family(process);
    // Only matters for names that are protected.
    let system_exe = is_verified_protected_exe(&exe, package.as_deref());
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

/// Whether `exe_path` (or its Store `package` family) names a protected
/// process and the executable file belongs to Windows or the administrators.
fn is_verified_protected_exe(exe_path: &str, package: Option<&str>) -> bool {
    is_verified_protected_exe_with(exe_path, package, belongs_to_system)
}

fn is_verified_protected_exe_with(
    exe_path: &str,
    package: Option<&str>,
    is_system_file: impl FnOnce(&str) -> bool,
) -> bool {
    let file = exe_path.rsplit('\\').next().unwrap_or_default();
    let protected = is_protected_process(file) || package.is_some_and(is_protected_process);
    protected && is_system_file(exe_path)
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

/// Encode a string as NUL-terminated UTF-16 for Win32 `*W` APIs.
fn encode_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Build the Win32 command line for launching the current executable as a
/// user-session helper.
fn format_helper_command_line(exe: &Path, args: &[&str]) -> String {
    let mut line = format!("\"{}\"", exe.display());
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

/// Failure modes for [`spawn_session_helper`].
enum SpawnSessionHelperError {
    /// Resolving `std::env::current_exe()` failed.
    CurrentExe,
    /// `WTSQueryUserToken` failed for the target session.
    UserToken(std::io::Error),
    /// `CreateProcessAsUserW` failed.
    Spawn(std::io::Error),
}

/// Build the protected security descriptor applied to user-session helper
/// process and primary thread objects.
fn session_helper_security_descriptor() -> std::io::Result<super::acl::Sd> {
    super::acl::Sd::new(SESSION_HELPER_SDDL)
}

/// Spawn the current executable inside `session` on `winsta0\default` with
/// `CREATE_NO_WINDOW`.
///
/// Uses `token` when provided (e.g. an elevated process token), otherwise
/// queries the session's primary user token via `WTSQueryUserToken`.
fn spawn_session_helper(
    session: u32,
    args: &[&str],
    token: Option<OwnedHandle>,
) -> Result<OwnedHandle, SpawnSessionHelperError> {
    let me = std::env::current_exe().map_err(|_| SpawnSessionHelperError::CurrentExe)?;
    let exe = encode_wide(&me.to_string_lossy());
    let mut line = encode_wide(&format_helper_command_line(&me, args));
    let mut desktop = encode_wide(r"winsta0\default");
    let helper_sd = session_helper_security_descriptor().map_err(SpawnSessionHelperError::Spawn)?;
    let helper_sa = helper_sd.security_attributes(false);

    // SAFETY: valid Win32 handles, NUL-terminated UTF-16 strings, security
    // attributes (`helper_sd` outlives `helper_sa`), and out pointers, all
    // alive during the calls; every handle is wrapped in OwnedHandle and closed.
    unsafe {
        let token = match token {
            Some(token) => token,
            None => {
                let mut token: HANDLE = null_mut();
                // Needs SYSTEM. Without it, programs are closed without asking.
                if WTSQueryUserToken(session, &mut token) == 0 {
                    return Err(SpawnSessionHelperError::UserToken(
                        std::io::Error::last_os_error(),
                    ));
                }
                OwnedHandle::from_raw_handle(token as RawHandle)
            }
        };

        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        startup.lpDesktop = desktop.as_mut_ptr();

        let mut info: PROCESS_INFORMATION = zeroed();
        let ok = CreateProcessAsUserW(
            token.as_raw_handle() as HANDLE,
            exe.as_ptr(),
            line.as_mut_ptr(),
            &helper_sa,
            &helper_sa,
            0,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &startup,
            &mut info,
        );
        if ok == 0 {
            return Err(SpawnSessionHelperError::Spawn(
                std::io::Error::last_os_error(),
            ));
        }

        drop(OwnedHandle::from_raw_handle(info.hThread as RawHandle));
        Ok(OwnedHandle::from_raw_handle(info.hProcess as RawHandle))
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
    let pids_arg = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    match spawn_session_helper(session, &[CLOSE_WINDOWS, &pids_arg], token) {
        Ok(helper) => {
            std::thread::spawn(move || watch(&helper));
        }
        Err(SpawnSessionHelperError::CurrentExe) => {}
        Err(SpawnSessionHelperError::UserToken(err)) => {
            eprintln!("deepwork: cannot ask programs in session {session} to close: {err}");
        }
        Err(SpawnSessionHelperError::Spawn(err)) => {
            eprintln!("deepwork: cannot ask programs to close: {err}");
        }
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

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let (pairs, rem) = s.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(pairs.len());
    for &[hi, lo] in pairs {
        out.push((nibble(hi)? << 4) | nibble(lo)?);
    }
    Some(out)
}

/// Encode `rules` into one or more hex-encoded JSON payloads, each kept within
/// `max_hex_len` characters so Win32 command-line limits are never exceeded.
fn encode_title_rule_batches(rules: &[(String, String)], max_hex_len: usize) -> Vec<String> {
    if rules.is_empty() {
        return Vec::new();
    }
    let mut batches = Vec::new();
    let mut start = 0usize;
    while start < rules.len() {
        let mut end = start + 1;
        while end < rules.len() {
            let Ok(json) = serde_json::to_vec(&rules[start..=end]) else {
                break;
            };
            if json.len() * 2 > max_hex_len {
                break;
            }
            end += 1;
        }
        if let Ok(json) = serde_json::to_vec(&rules[start..end]) {
            batches.push(encode_hex(&json));
        }
        start = end;
    }
    batches
}

/// Best-effort one-shot window-title close fallback inside `session`, reusing
/// [`spawn_session_helper`] when the persistent `--session-guard` worker is
/// temporarily unavailable.
fn close_window_titles_in(session: u32, rules: &[(String, String)]) {
    if rules.is_empty() {
        return;
    }
    // SAFETY: no preconditions.
    if session_of(unsafe { GetCurrentProcessId() }) == Some(session) {
        let _ = close_windows_by_title(rules);
        return;
    }
    for payload in encode_title_rule_batches(rules, MAX_ONE_SHOT_TITLE_HEX_LEN) {
        match spawn_session_helper(session, &[CLOSE_WINDOW_TITLES, &payload], None) {
            Ok(helper) => {
                std::thread::spawn(move || watch(&helper));
            }
            Err(SpawnSessionHelperError::CurrentExe) => break,
            Err(SpawnSessionHelperError::UserToken(err)) => {
                eprintln!(
                    "deepwork: cannot run one-shot window-title check in session {session}: {err}"
                );
                break;
            }
            Err(SpawnSessionHelperError::Spawn(err)) => {
                eprintln!(
                    "deepwork: cannot spawn one-shot window-title helper in session {session}: {err}"
                );
                break;
            }
        }
    }
}

/// The [`CLOSE_WINDOW_TITLES`] one-shot fallback command.
pub fn close_window_titles_command(encoded: Option<String>) {
    let Some(encoded) = encoded else { return };
    let Some(bytes) = decode_hex(&encoded) else {
        eprintln!("deepwork: invalid --close-window-titles payload");
        return;
    };
    let Ok(rules) = serde_json::from_slice::<Vec<(String, String)>>(&bytes) else {
        eprintln!("deepwork: cannot parse --close-window-titles rules");
        return;
    };
    let _ = close_windows_by_title(&rules);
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

// ------------------------------------------------------------------ window-title blocking & persistent session guard

/// Termination handle for a spawned Windows `--session-guard` helper process.
struct WindowsHelperControl {
    process: Mutex<Option<OwnedHandle>>,
    /// Windows ends the helper when this is closed, also when the service is
    /// killed. Each helper has its own: a job only takes processes of one
    /// session.
    _job: Option<OwnedHandle>,
}

impl WindowsHelperControl {
    fn new(process: OwnedHandle, job: Option<OwnedHandle>) -> Self {
        Self {
            process: Mutex::new(Some(process)),
            _job: job,
        }
    }
}

impl HelperControl for WindowsHelperControl {
    fn terminate(&self) {
        let guard = self.process.lock().held();
        if let Some(process) = guard.as_ref() {
            // SAFETY: `process` is a valid process handle owned by us from
            // `CreateProcessAsUserW` (which grants PROCESS_ALL_ACCESS).
            unsafe { TerminateProcess(process.as_raw_handle() as HANDLE, 1) };
        }
    }
}

/// Create an anonymous Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so the session helper assigned to it
/// exits automatically if the Session 0 service stops or crashes.
fn create_kill_on_close_job() -> Option<OwnedHandle> {
    // SAFETY: valid pointers and struct size; handle is wrapped in OwnedHandle.
    unsafe {
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            eprintln!(
                "deepwork: CreateJobObjectW failed: {}",
                std::io::Error::last_os_error()
            );
            return None;
        }
        let job = OwnedHandle::from_raw_handle(raw as RawHandle);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job.as_raw_handle() as HANDLE,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            eprintln!(
                "deepwork: SetInformationJobObject failed: {}",
                std::io::Error::last_os_error()
            );
            return None;
        }
        Some(job)
    }
}

/// Query a token's UAC elevation type (`TokenElevationType`).
fn token_elevation_type(token: &OwnedHandle) -> Option<TOKEN_ELEVATION_TYPE> {
    let mut elevation_type: TOKEN_ELEVATION_TYPE = 0;
    let mut len = 0u32;
    // SAFETY: valid token handle, properly sized out buffer, and out length pointer.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenElevationType,
            (&raw mut elevation_type).cast(),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut len,
        )
    };
    (ok != 0).then_some(elevation_type)
}

/// Query a token's linked token (`TokenLinkedToken`).
///
/// When called from a process with `SE_TCB_NAME` (such as LocalSystem),
/// Windows returns a primary token suitable for `CreateProcessAsUserW`.
fn linked_token(token: &OwnedHandle) -> Option<OwnedHandle> {
    let mut linked = TOKEN_LINKED_TOKEN::default();
    let mut len = 0u32;
    // SAFETY: valid token handle, properly sized out buffer, and out length pointer.
    // On success with a non-null handle, the caller owns `linked.LinkedToken`.
    unsafe {
        if GetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenLinkedToken,
            (&raw mut linked).cast(),
            size_of::<TOKEN_LINKED_TOKEN>() as u32,
            &mut len,
        ) == 0
            || linked.LinkedToken.is_null()
        {
            return None;
        }
        Some(OwnedHandle::from_raw_handle(
            linked.LinkedToken as RawHandle,
        ))
    }
}

/// Choose the token to use for launching a persistent session helper.
///
/// When `base_token` has `TokenElevationTypeLimited`, upgrades to its linked
/// elevated primary token so the helper can inspect elevated processes and
/// send `WM_CLOSE` across Windows UIPI. Otherwise (or if either query fails),
/// keeps `base_token` without downgrading an already full token.
fn select_session_token_with<T>(
    base_token: T,
    elevation_type_of: impl FnOnce(&T) -> Option<TOKEN_ELEVATION_TYPE>,
    linked_token_of: impl FnOnce(&T) -> Option<T>,
) -> T {
    if elevation_type_of(&base_token) == Some(TokenElevationTypeLimited)
        && let Some(linked) = linked_token_of(&base_token)
    {
        return linked;
    }
    base_token
}

/// Query the primary user token for `session`, upgrading a split-token
/// administrator's limited token to its linked elevated primary token when
/// available.
fn preferred_session_token(session: u32) -> Result<OwnedHandle, String> {
    let mut raw_token: HANDLE = null_mut();
    // SAFETY: valid out pointer; on success we own `raw_token`.
    let base_token = unsafe {
        if WTSQueryUserToken(session, &mut raw_token) == 0 {
            return Err(format!(
                "WTSQueryUserToken failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        OwnedHandle::from_raw_handle(raw_token as RawHandle)
    };
    Ok(select_session_token_with(
        base_token,
        token_elevation_type,
        linked_token,
    ))
}

/// Spawn a persistent `--session-guard` helper inside `session` wired to two
/// private anonymous pipes (stdin and stdout) on `winsta0\default`.
fn spawn_persistent_session_helper(session: u32) -> Result<SpawnedHelper, String> {
    let me = std::env::current_exe().map_err(|e| format!("cannot locate current_exe: {e}"))?;
    let exe = encode_wide(&me.to_string_lossy());
    let mut line = encode_wide(&format_helper_command_line(&me, &[SESSION_GUARD]));
    let mut desktop = encode_wide(r"winsta0\default");
    let helper_sd = session_helper_security_descriptor()
        .map_err(|e| format!("cannot build session guard security descriptor: {e}"))?;
    let helper_sa = helper_sd.security_attributes(false);
    let token = preferred_session_token(session)?;

    // SAFETY: valid Win32 handles, NUL-terminated UTF-16 strings, security
    // attributes (`helper_sd` outlives `helper_sa`), and out pointers, all
    // alive during the calls; every handle is wrapped in OwnedHandle and closed.
    unsafe {
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: 1,
        };

        let mut raw_stdin_read: HANDLE = null_mut();
        let mut raw_stdin_write: HANDLE = null_mut();
        if CreatePipe(&mut raw_stdin_read, &mut raw_stdin_write, &sa, 0) == 0 {
            return Err(format!(
                "CreatePipe(stdin) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let stdin_read = OwnedHandle::from_raw_handle(raw_stdin_read as RawHandle);
        let stdin_write = OwnedHandle::from_raw_handle(raw_stdin_write as RawHandle);
        if SetHandleInformation(
            stdin_write.as_raw_handle() as HANDLE,
            HANDLE_FLAG_INHERIT,
            0,
        ) == 0
        {
            return Err(format!(
                "SetHandleInformation(stdin_write) failed: {}",
                std::io::Error::last_os_error()
            ));
        }

        let mut raw_stdout_read: HANDLE = null_mut();
        let mut raw_stdout_write: HANDLE = null_mut();
        if CreatePipe(&mut raw_stdout_read, &mut raw_stdout_write, &sa, 0) == 0 {
            return Err(format!(
                "CreatePipe(stdout) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let stdout_read = OwnedHandle::from_raw_handle(raw_stdout_read as RawHandle);
        let stdout_write = OwnedHandle::from_raw_handle(raw_stdout_write as RawHandle);
        if SetHandleInformation(
            stdout_read.as_raw_handle() as HANDLE,
            HANDLE_FLAG_INHERIT,
            0,
        ) == 0
        {
            return Err(format!(
                "SetHandleInformation(stdout_read) failed: {}",
                std::io::Error::last_os_error()
            ));
        }

        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        startup.lpDesktop = desktop.as_mut_ptr();
        startup.dwFlags = STARTF_USESTDHANDLES;
        startup.hStdInput = stdin_read.as_raw_handle() as HANDLE;
        startup.hStdOutput = stdout_write.as_raw_handle() as HANDLE;

        let mut info: PROCESS_INFORMATION = zeroed();
        let ok = CreateProcessAsUserW(
            token.as_raw_handle() as HANDLE,
            exe.as_ptr(),
            line.as_mut_ptr(),
            &helper_sa,
            &helper_sa,
            1,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &startup,
            &mut info,
        );
        // Capture last_os_error before dropping child pipe ends (CloseHandle
        // may overwrite the thread's last-error value).
        let spawn_err = (ok == 0).then(std::io::Error::last_os_error);
        // Drop the parent's copies of the child pipe ends immediately so the
        // child is the sole reader of stdin and sole writer of stdout.
        drop(stdin_read);
        drop(stdout_write);
        if let Some(err) = spawn_err {
            return Err(format!("CreateProcessAsUserW failed: {err}"));
        }

        drop(OwnedHandle::from_raw_handle(info.hThread as RawHandle));
        let process = OwnedHandle::from_raw_handle(info.hProcess as RawHandle);

        let job = create_kill_on_close_job();
        if let Some(job) = &job
            && AssignProcessToJobObject(
                job.as_raw_handle() as HANDLE,
                process.as_raw_handle() as HANDLE,
            ) == 0
        {
            eprintln!(
                "deepwork: AssignProcessToJobObject failed for session {session}: {}",
                std::io::Error::last_os_error()
            );
        }

        Ok(SpawnedHelper {
            stdin: Box::new(File::from(stdin_write)),
            stdout: Box::new(BufReader::new(File::from(stdout_read))),
            control: Arc::new(WindowsHelperControl::new(process, job)),
        })
    }
}

struct WindowsGuardBackend;

impl SessionGuardBackend for WindowsGuardBackend {
    fn current_session_id(&self) -> Option<u32> {
        // SAFETY: no preconditions.
        session_of(unsafe { GetCurrentProcessId() })
    }

    fn active_user_sessions(&self) -> Result<Vec<u32>, String> {
        super::session::active_user_sessions()
    }

    fn query_activity_local(&self) -> SessionActivityReport {
        query_session_activity_in_current_session()
    }

    fn close_titles_local(&self, rules: &[(String, String)]) -> Vec<WindowClose> {
        close_windows_by_title(rules)
    }

    fn minimize_pid_local(&self, pid: u32) -> bool {
        minimize_windows_for_pid(pid)
    }

    fn spawn_helper(&self, session_id: u32) -> Result<SpawnedHelper, String> {
        spawn_persistent_session_helper(session_id)
    }

    fn close_titles_fallback(
        &self,
        session_id: u32,
        rules: &[(String, String)],
    ) -> Vec<WindowClose> {
        close_window_titles_in(session_id, rules);
        Vec::new()
    }
}

/// Windows window-title enforcer and foreground/idle session inspector.
///
/// Enumerates visible top-level windows in user sessions using
/// `EnumWindows` + `GetWindowTextW` and sends `WM_CLOSE` to matching
/// non-protected windows without terminating the host process. When running as
/// SYSTEM in Session 0, maintains one persistent `--session-guard` helper per
/// active user session discovered via `WTSEnumerateSessionsW` over private
/// anonymous stdio pipes.
pub struct WindowsWindowGuard {
    manager: SessionGuardManager<WindowsGuardBackend>,
}

impl WindowsWindowGuard {
    pub fn new() -> Self {
        Self {
            manager: SessionGuardManager::new(WindowsGuardBackend),
        }
    }
}

impl WindowGuard for WindowsWindowGuard {
    fn available(&self) -> bool {
        true
    }

    fn close_matching(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
        self.manager.close_matching(rules)
    }

    fn supports_foreground_pids(&self) -> bool {
        true
    }

    fn foreground_pids(&mut self) -> Option<HashSet<u32>> {
        self.manager.foreground_pids()
    }

    fn supports_idle_detection(&self) -> bool {
        true
    }

    fn user_activity(&mut self) -> Option<UserActivity> {
        self.manager.user_activity()
    }

    fn supports_foreground_context(&self) -> bool {
        true
    }

    fn foreground_window(&mut self) -> Option<ForegroundWindow> {
        self.manager.foreground_window()
    }

    fn minimize_pid(&mut self, pid: u32) -> bool {
        self.manager.minimize_pid(pid)
    }
}

/// The [`SESSION_GUARD`] persistent user-session helper command.
pub fn session_guard_command() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    if let Err(err) = run_session_guard_loop_with_minimize(
        stdin.lock(),
        stdout.lock(),
        query_session_activity_in_current_session,
        close_windows_by_title,
        minimize_windows_for_pid,
    ) {
        eprintln!("deepwork: session guard helper exited with error: {err}");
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

    let (foreground_pid, foreground_title) = if locked {
        (None, None)
    } else {
        match foreground_window_info() {
            Some((pid, title)) => (Some(pid), Some(title)),
            None => (None, None),
        }
    };

    SessionActivityReport {
        foreground_pid,
        foreground_title,
        idle_ms,
        locked,
    }
}

fn is_application_frame_host(exe_path: &str) -> bool {
    exe_path
        .rsplit('\\')
        .next()
        .is_some_and(|f| f.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
}

/// Resolve the effective process ID for a top-level window.
///
/// UWP / Store apps are framed by `ApplicationFrameHost.exe`; resolve the
/// hosted child window's PID when present so callers inspect the actual Store
/// app process instead of the protected host.
fn resolve_window_pid(window: HWND, pid: u32) -> u32 {
    resolve_window_pid_with(
        pid,
        |p| open(p, PROCESS_QUERY_LIMITED_INFORMATION).and_then(|h| exe(&h)),
        |p| hosted_child_pid(window, p),
    )
}

fn resolve_window_pid_with(
    pid: u32,
    exe_of: impl FnOnce(u32) -> Option<String>,
    child_pid_of: impl FnOnce(u32) -> Option<u32>,
) -> u32 {
    if pid != 0
        && exe_of(pid).is_some_and(|path| is_application_frame_host(&path))
        && let Some(child_pid) = child_pid_of(pid).filter(|&c| c != 0)
    {
        return child_pid;
    }
    pid
}

fn window_title(hwnd: HWND) -> String {
    // SAFETY: GetWindowTextLengthW/GetWindowTextW handle invalid/closed HWNDs by returning 0.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let written = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..written as usize])
    }
}

fn foreground_window_info() -> Option<(u32, String)> {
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
    let resolved = resolve_window_pid(hwnd, pid);
    let title = window_title(hwnd);
    Some((resolved, title))
}

fn minimize_windows_for_pid(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: no preconditions.
    let own_pid = unsafe { GetCurrentProcessId() };
    if pid == own_pid || is_window_pid_protected(pid) {
        return false;
    }
    struct Target {
        pids: HashSet<u32>,
        minimized: bool,
    }
    unsafe extern "system" fn each(window: HWND, param: LPARAM) -> i32 {
        // SAFETY: pointer passed to EnumWindows below.
        let target = unsafe { &mut *(param as *mut Target) };
        // SAFETY: Win32 handles concurrently closed windows cleanly.
        unsafe {
            if IsWindowVisible(window) != 0
                && (belongs(window, &target.pids) || hosts(window, &target.pids))
            {
                let _ = ShowWindow(window, SW_MINIMIZE);
                target.minimized = true;
            }
        }
        1
    }
    let mut target = Target {
        pids: HashSet::from([pid]),
        minimized: false,
    };
    // SAFETY: callback only accesses `target` during EnumWindows.
    unsafe { EnumWindows(Some(each), &raw mut target as LPARAM) };
    target.minimized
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
            if pid == 0 {
                return 1;
            }
            let pid = resolve_window_pid(window, pid);
            if pid == search.own_pid || is_window_pid_protected(pid) {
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
    let Some(path) = exe(&handle) else {
        return false;
    };
    let package = package_family(&handle);
    is_verified_protected_exe(&path, package.as_deref())
}

#[cfg(test)]
mod tests;

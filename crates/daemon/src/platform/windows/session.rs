//! Windows boot identifier lookup and interactive session screen locking.
//!
//! The `DeepWork` Windows service runs in Session 0 as `SYSTEM`, where
//! `LockWorkStation` cannot lock interactive desktops directly. Instead,
//! [`lock_all_sessions`] enumerates active user sessions via WTS, skips
//! sessions that are already locked, and launches `deepwork-daemon.exe
//! --lock-screen` in each unlocked session via `WTSQueryUserToken` and
//! `CreateProcessAsUserW` on `winsta0\default`.

use std::ffi::c_void;
use std::mem::{MaybeUninit, size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::{NonNull, null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_OPTION_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION,
    WTS_SESSION_INFOW, WTS_SESSIONSTATE_LOCK, WTSActive, WTSDisconnectSession,
    WTSEnumerateSessionsW, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
    WTSQueryUserToken, WTSSessionInfoEx,
};
use windows_sys::Win32::System::Shutdown::LockWorkStation;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcessId, GetExitCodeProcess,
    PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};

/// `deepwork-daemon --lock-screen`: lock the caller's interactive Windows session.
pub const LOCK_SCREEN: &str = "--lock-screen";

const PREFETCH_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
const POLICIES_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const NO_LOCK_VALUE: &str = "DisableLockWorkstation";
const VOLATILE_PARENT_KEY: &str = r"SOFTWARE\DeepWork";
const VOLATILE_SUBKEY: &str = "Volatile";
const BOOT_ID_VALUE: &str = "BootId";
const VOLATILE_TOKEN_LEN: usize = 32;

/// Maximum total time [`lock_all_sessions`] waits for spawned `--lock-screen`
/// helpers so it never stalls the enforcer's 2-second Freeze loop.
const LOCK_HELPER_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Return a boot identifier that stays stable across service restarts on the
/// same Windows boot and changes after a full Windows restart.
///
/// Windows drops volatile registry keys with the kernel session, so a value
/// in one lasts exactly until a restart. Windows' own boot counter is only
/// the fallback: nothing documents when it goes up, and if it stood still an
/// *Until restart* lock would never end.
pub fn boot_id() -> Option<String> {
    volatile_boot_id_in(HKEY_LOCAL_MACHINE, VOLATILE_PARENT_KEY, VOLATILE_SUBKEY)
        .or_else(|| read_registry_boot_id().map(format_registry_boot_id))
        .or_else(|| {
            eprintln!(
                "deepwork: failed to read the volatile registry boot ID or PrefetchParameters\\BootId; restart-lock disabled"
            );
            None
        })
}

pub(crate) fn format_registry_boot_id(id: u32) -> String {
    format!("win-boot-{id}")
}

pub(crate) fn format_volatile_boot_id(token: &str) -> String {
    format!("win-volatile-{token}")
}

fn read_registry_boot_id() -> Option<u32> {
    read_registry_dword(HKEY_LOCAL_MACHINE, PREFETCH_KEY, BOOT_ID_VALUE)
}

pub(crate) fn read_registry_dword(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    let subkey = wide(subkey);
    let mut key: HKEY = null_mut();
    // SAFETY: valid NUL-terminated path and out pointer.
    let open = unsafe {
        RegOpenKeyExW(
            root,
            subkey.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if open != ERROR_SUCCESS {
        return None;
    }
    let _guard = RegKey(key);

    let value = wide(value_name);
    let mut ty: u32 = 0;
    let mut data = [0u8; 4];
    let mut len: u32 = data.len() as u32;
    // SAFETY: valid open key handle, NUL-terminated name, and 4-byte buffer.
    let query = unsafe {
        RegQueryValueExW(
            key,
            value.as_ptr(),
            null(),
            &mut ty,
            data.as_mut_ptr(),
            &mut len,
        )
    };
    if query == ERROR_SUCCESS && ty == REG_DWORD && len == 4 {
        Some(u32::from_le_bytes(data))
    } else {
        None
    }
}

fn read_registry_sz(key: HKEY, value_name: &str) -> Option<String> {
    let name = wide(value_name);
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    // SAFETY: valid open key handle, NUL-terminated name, and out pointers.
    let size_query =
        unsafe { RegQueryValueExW(key, name.as_ptr(), null(), &mut ty, null_mut(), &mut len) };
    if size_query != ERROR_SUCCESS || ty != REG_SZ || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    // SAFETY: valid open key handle, NUL-terminated name, and buffer of `len` bytes.
    let query = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            null(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    if query != ERROR_SUCCESS || ty != REG_SZ {
        return None;
    }
    buf.truncate(len as usize);
    let units: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let s = String::from_utf16_lossy(&units);
    let trimmed = s.trim_end_matches('\0');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(crate) fn volatile_boot_id_in(
    root: HKEY,
    parent_subkey: &str,
    volatile_name: &str,
) -> Option<String> {
    let full_subkey = wide(&format!(r"{parent_subkey}\{volatile_name}"));
    let mut read_key: HKEY = null_mut();
    // SAFETY: valid NUL-terminated path and out pointer.
    let open = unsafe {
        RegOpenKeyExW(
            root,
            full_subkey.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut read_key,
        )
    };
    if open == ERROR_SUCCESS {
        let _guard = RegKey(read_key);
        if let Some(token) = read_registry_sz(read_key, BOOT_ID_VALUE) {
            return Some(format_volatile_boot_id(&token));
        }
    }

    let parent_wide = wide(parent_subkey);
    let mut parent_key: HKEY = null_mut();
    // SAFETY: valid NUL-terminated path and out pointer.
    let parent_create = unsafe {
        RegCreateKeyExW(
            root,
            parent_wide.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE | KEY_WOW64_64KEY,
            null(),
            &mut parent_key,
            null_mut(),
        )
    };
    if parent_create != ERROR_SUCCESS {
        return None;
    }
    let _parent_guard = RegKey(parent_key);

    let volatile_wide = wide(volatile_name);
    let mut volatile_key: HKEY = null_mut();
    // SAFETY: valid parent key handle, NUL-terminated child name, and out pointer.
    let volatile_create = unsafe {
        RegCreateKeyExW(
            parent_key,
            volatile_wide.as_ptr(),
            0,
            null(),
            REG_OPTION_VOLATILE,
            KEY_READ | KEY_WRITE | KEY_WOW64_64KEY,
            null(),
            &mut volatile_key,
            null_mut(),
        )
    };
    if volatile_create != ERROR_SUCCESS {
        return None;
    }
    let _volatile_guard = RegKey(volatile_key);

    if let Some(token) = read_registry_sz(volatile_key, BOOT_ID_VALUE) {
        return Some(format_volatile_boot_id(&token));
    }

    let token = deepwork_core::model::random_text(VOLATILE_TOKEN_LEN);
    let value_name = wide(BOOT_ID_VALUE);
    let data = wide(&token);
    // SAFETY: valid key handle, NUL-terminated name, and UTF-16 NUL-terminated data buffer.
    let set = unsafe {
        RegSetValueExW(
            volatile_key,
            value_name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * size_of::<u16>()) as u32,
        )
    };
    if set != ERROR_SUCCESS {
        return None;
    }
    Some(format_volatile_boot_id(&token))
}

/// The [`LOCK_SCREEN`] user-session helper entry point.
pub fn lock_screen_command() {
    if let Err(e) = lock_workstation() {
        eprintln!("deepwork: {e}");
        std::process::exit(1);
    }
}

fn lock_workstation() -> Result<(), String> {
    if locking_is_off() {
        return leave_session();
    }
    // SAFETY: `LockWorkStation` takes no arguments and locks the caller's interactive desktop.
    if unsafe { LockWorkStation() } == 0 {
        return Err(format!(
            "LockWorkStation failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Whether a policy ("Remove Lock Computer") turns off locking for this user.
/// `LockWorkStation` then does nothing, and still says it worked.
fn locking_is_off() -> bool {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .any(|root| read_registry_dword(root, POLICIES_KEY, NO_LOCK_VALUE).is_some_and(|v| v != 0))
}

/// Go to the sign-in screen as *Switch user* does: programs keep running,
/// and signing in leads back to them.
fn leave_session() -> Result<(), String> {
    // SAFETY: disconnects the caller's own session; no pointers involved.
    if unsafe { WTSDisconnectSession(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, 0) } == 0 {
        return Err(format!(
            "a policy turns off locking, and WTSDisconnectSession failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Lock every unlocked active interactive user session.
pub fn lock_all_sessions() -> Result<(), String> {
    let sessions = active_user_sessions()?;
    let my_session = current_session_id();
    let mut helpers: Vec<(u32, OwnedHandle)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for session_id in sessions {
        if is_session_locked(session_id) {
            continue;
        }
        if my_session == Some(session_id) {
            if let Err(e) = lock_workstation() {
                errors.push(format!("session {session_id}: {e}"));
            }
            continue;
        }
        match spawn_lock_helper(session_id) {
            Ok(helper) => helpers.push((session_id, helper)),
            Err(e) => errors.push(format!("session {session_id}: {e}")),
        }
    }

    let deadline = Instant::now() + LOCK_HELPER_TIMEOUT;
    for (session_id, helper) in helpers {
        let wait_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(u32::MAX as u128) as u32;
        let h = helper.as_raw_handle() as HANDLE;
        // SAFETY: `helper` is a valid process handle owned by us.
        let wait = unsafe { WaitForSingleObject(h, wait_ms) };
        match wait {
            WAIT_OBJECT_0 => {
                let mut code: u32 = 0;
                // SAFETY: valid process handle and out pointer.
                if unsafe { GetExitCodeProcess(h, &mut code) } != 0 && code != 0 {
                    errors.push(format!(
                        "lock helper in session {session_id} exited with code {code}"
                    ));
                }
            }
            WAIT_TIMEOUT => {
                eprintln!(
                    "deepwork: lock helper in session {session_id} did not finish within {} ms",
                    LOCK_HELPER_TIMEOUT.as_millis()
                );
            }
            _ => {
                errors.push(format!(
                    "waiting for lock helper in session {session_id} failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

pub(crate) fn filter_active_user_sessions(sessions: &[(u32, WTS_CONNECTSTATE_CLASS)]) -> Vec<u32> {
    sessions
        .iter()
        .filter_map(|&(id, state)| (id != 0 && state == WTSActive).then_some(id))
        .collect()
}

pub(crate) fn session_flags_is_locked(level: u32, session_flags: i32) -> bool {
    level == 1 && session_flags == WTS_SESSIONSTATE_LOCK as i32
}

pub(crate) fn active_user_sessions() -> Result<Vec<u32>, String> {
    let mut ptr: *mut WTS_SESSION_INFOW = null_mut();
    let mut count: u32 = 0;
    // SAFETY: valid out pointers; buffer is freed by `WtsBuf`.
    let ok =
        unsafe { WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut ptr, &mut count) };
    if ok == 0 {
        return Err(format!(
            "WTSEnumerateSessionsW failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let _guard = WtsBuf(ptr.cast());
    if ptr.is_null() || count == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: `WTSEnumerateSessionsW` succeeded and returned `count` valid entries.
    let slice = unsafe { std::slice::from_raw_parts(ptr, count as usize) };
    let pairs: Vec<(u32, WTS_CONNECTSTATE_CLASS)> =
        slice.iter().map(|s| (s.SessionId, s.State)).collect();
    Ok(filter_active_user_sessions(&pairs))
}

fn is_session_locked(session_id: u32) -> bool {
    let mut buf = MaybeUninit::<*mut u16>::uninit();
    let mut bytes: u32 = 0;
    // SAFETY: valid out pointers; on success WTS writes `buf` and `WtsBuf` frees it.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session_id,
            WTSSessionInfoEx,
            buf.as_mut_ptr(),
            &mut bytes,
        )
    };
    if ok == 0 {
        return false;
    }
    // SAFETY: `WTSQuerySessionInformationW` succeeded and initialized `buf`.
    let buf = unsafe { buf.assume_init() };
    let _guard = WtsBuf(buf.cast());
    let Some(ptr) = NonNull::new(buf) else {
        return false;
    };
    if (bytes as usize) < size_of::<WTSINFOEXW>() {
        return false;
    }
    // SAFETY: `ptr` is non-null, `bytes >= size_of::<WTSINFOEXW>()`, and `buf` is valid for reads.
    let info = unsafe { ptr.cast::<WTSINFOEXW>().read_unaligned() };
    if info.Level != 1 {
        return false;
    }
    // SAFETY: `info.Level == 1` selects `WTSInfoExLevel1`.
    let flags = unsafe { info.Data.WTSInfoExLevel1.SessionFlags };
    session_flags_is_locked(info.Level, flags)
}

fn current_session_id() -> Option<u32> {
    let mut session: u32 = 0;
    // SAFETY: valid out pointer; `GetCurrentProcessId` has no preconditions.
    let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    (ok != 0 && session != 0).then_some(session)
}

fn spawn_lock_helper(session_id: u32) -> Result<OwnedHandle, String> {
    let me = std::env::current_exe().map_err(|e| format!("cannot locate current_exe: {e}"))?;
    let exe = wide(&me.to_string_lossy());
    let mut line = wide(&format!("\"{}\" {LOCK_SCREEN}", me.display()));
    let mut desktop = wide(r"winsta0\default");

    // SAFETY: valid NUL-terminated UTF-16 buffers and out pointers; every handle
    // is wrapped in `OwnedHandle` and closed on drop.
    unsafe {
        let mut raw_token: HANDLE = null_mut();
        if WTSQueryUserToken(session_id, &mut raw_token) == 0 {
            return Err(format!(
                "WTSQueryUserToken failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let token = OwnedHandle::from_raw_handle(raw_token as RawHandle);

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
            return Err(format!(
                "CreateProcessAsUserW failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        drop(OwnedHandle::from_raw_handle(info.hThread as RawHandle));
        Ok(OwnedHandle::from_raw_handle(info.hProcess as RawHandle))
    }
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: we own this open registry key handle.
        unsafe { RegCloseKey(self.0) };
    }
}

struct WtsBuf(*mut c_void);

impl Drop for WtsBuf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: pointer was allocated by WTS APIs.
            unsafe { WTSFreeMemory(self.0) };
        }
    }
}

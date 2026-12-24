//! Shared low-level Win32 helpers used across the Windows platform submodules.

use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Registry::{HKEY, RegCloseKey};
use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, PROCESS_INFORMATION, STARTUPINFOW,
};

/// Encode a UTF-8 string as a NUL-terminated UTF-16 buffer for Win32 `*W` APIs.
pub(super) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// An owned open registry key handle closed via `RegCloseKey` on drop.
pub(super) struct RegKey(pub(crate) HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: we own this open registry key handle.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Build the Win32 command line for launching the current executable as a
/// user-session helper.
pub(super) fn format_helper_command_line(exe: &Path, args: &[&str]) -> String {
    let mut line = format!("\"{}\"", exe.display());
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

/// Failure modes for [`spawn_session_helper`].
pub(super) enum SpawnSessionHelperError {
    /// Resolving `std::env::current_exe()` failed.
    CurrentExe(std::io::Error),
    /// `WTSQueryUserToken` failed for the target session.
    UserToken(std::io::Error),
    /// `CreateProcessAsUserW` failed.
    Spawn(std::io::Error),
}

/// Spawn the current executable inside `session` on `winsta0\default` with
/// `CREATE_NO_WINDOW`.
///
/// Uses `token` when provided (e.g. an elevated process token), otherwise
/// queries the session's primary user token via `WTSQueryUserToken`.
pub(super) fn spawn_session_helper(
    session: u32,
    args: &[&str],
    token: Option<OwnedHandle>,
) -> Result<OwnedHandle, SpawnSessionHelperError> {
    let me = std::env::current_exe().map_err(SpawnSessionHelperError::CurrentExe)?;
    let exe = wide(&me.to_string_lossy());
    let mut line = wide(&format_helper_command_line(&me, args));
    let mut desktop = wide(r"winsta0\default");

    // SAFETY: valid Win32 handles, NUL-terminated UTF-16 strings, and out
    // pointers, all alive during the calls; every handle is wrapped in
    // `OwnedHandle` and closed on drop.
    unsafe {
        let token = match token {
            Some(token) => token,
            None => {
                let mut raw_token: HANDLE = null_mut();
                // Needs SYSTEM. Without it, callers fall back or report the error.
                if WTSQueryUserToken(session, &mut raw_token) == 0 {
                    return Err(SpawnSessionHelperError::UserToken(
                        std::io::Error::last_os_error(),
                    ));
                }
                OwnedHandle::from_raw_handle(raw_token as RawHandle)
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
            null(),
            null(),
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

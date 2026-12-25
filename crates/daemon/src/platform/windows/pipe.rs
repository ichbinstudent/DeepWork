//! The named pipe (`\\.\pipe\deepwork`) that the app and `deepworkctl` use.

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, GetTokenInformation, IsWellKnownSid,
    PSECURITY_DESCRIPTOR, PSID, RevertToSelf, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE,
    TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, ImpersonateNamedPipeClient,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, INFINITE, OpenThreadToken, WaitForSingleObject,
};
use windows_sys::core::BOOL;

use deepwork_core::client::is_service_pipe;
use deepwork_core::windows::{owned_by_admins, sid_string};

use crate::server::{Caller, Server, refuse};

/// SYSTEM and administrators get full access. Other signed-in users may read
/// and write (`FILE_GENERIC_READ | FILE_WRITE_DATA`), but not create pipe
/// instances, so nobody can pose as the service.
const SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012008b;;;AU)";

/// Like [`SDDL`], for the pipe of a sandbox or a test. Its server may run
/// without administrator rights, and the pipe's owner needs full access to
/// create the instance for the next client.
const SANDBOX_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;0x0012008b;;;AU)";

/// The security descriptor for the pipe at `path`. The service's own pipe
/// never grants its owner anything extra.
fn pipe_sddl(path: &Path) -> &'static str {
    if is_service_pipe(&path.to_string_lossy()) {
        SDDL
    } else {
        SANDBOX_SDDL
    }
}

/// For the first byte of a client, and for one who is refused.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// How many may not have sent their first byte yet, so that it isn't known who
/// they are.
const MAX_STARTING: usize = 16;
/// How many may be refused at the same time. They don't use up the places of
/// those who are permitted.
const MAX_REFUSALS: usize = 8;

/// Counts how much is going on at the same time.
#[derive(Default)]
struct Counter(Arc<AtomicUsize>);

impl Counter {
    /// Counts one more until the result is dropped, up to `max`.
    fn take(&self, max: usize) -> Option<Counter> {
        let counter = Counter(Arc::clone(&self.0));
        (counter.0.fetch_add(1, Ordering::SeqCst) < max).then_some(counter)
    }
}

impl Drop for Counter {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Reverts named-pipe client impersonation on every exit path and aborts
/// (fails closed) if `RevertToSelf` fails so the thread can never continue
/// executing under an untrusted client's security context.
struct ImpersonationGuard(PhantomData<*const ()>);

impl Drop for ImpersonationGuard {
    fn drop(&mut self) {
        // SAFETY: constructed only after `ImpersonateNamedPipeClient` succeeds
        // on the current thread, and `!Send` keeps it on that thread.
        if unsafe { RevertToSelf() } == 0 {
            std::process::abort();
        }
    }
}

/// Create an anonymous, manual-reset, initially non-signaled Win32 event for
/// overlapped I/O.
pub(super) fn create_event() -> io::Result<OwnedHandle> {
    // SAFETY: valid null pointers for default security and unnamed event.
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `event` is a fresh valid handle we own.
    Ok(unsafe { OwnedHandle::from_raw_handle(event as RawHandle) })
}

/// Convert a `Duration` into a Win32 millisecond timeout, clamped below
/// `INFINITE` (`u32::MAX`) so callers always get a bounded wait.
pub(super) fn timeout_millis(timeout: Duration) -> u32 {
    let ms = u32::try_from(timeout.as_millis())
        .unwrap_or(u32::MAX - 1)
        .min(u32::MAX - 1);
    if !timeout.is_zero() && ms == 0 { 1 } else { ms }
}

/// A pipe with a timeout for each operation.
struct OverlappedPipe<'a>(&'a OwnedHandle, Duration);

/// Starts an operation with `start`, and waits for its end if it goes on in the
/// background, for up to `timeout`.
fn transfer(
    pipe: &OwnedHandle,
    timeout: Option<Duration>,
    start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> BOOL,
) -> io::Result<usize> {
    let h = pipe.as_raw_handle() as HANDLE;
    let event = create_event()?;
    // SAFETY: all zeros are valid for it.
    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
    ov.hEvent = event.as_raw_handle() as HANDLE;
    let ended = start(h, &mut ov) != 0;
    if !ended {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            return Err(error);
        }
    }
    let timeout = timeout.map_or(INFINITE, timeout_millis);
    // SAFETY: `ov` belongs to the operation just started, and is only left once
    // that has ended or was cancelled.
    unsafe {
        if !ended && WaitForSingleObject(ov.hEvent, timeout) != WAIT_OBJECT_0 {
            CancelIoEx(h, &ov);
        }
        let mut transferred = 0;
        if GetOverlappedResult(h, &ov, &mut transferred, 1) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(transferred as usize)
    }
}

impl Read for OverlappedPipe<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let read = transfer(self.0, Some(self.1), |h, ov| {
            // SAFETY: `buf` is valid for `len` bytes until the end of `transfer`.
            unsafe { ReadFile(h, buf.as_mut_ptr(), len, null_mut(), ov) }
        });
        match read {
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            read => read,
        }
    }
}

impl Write for OverlappedPipe<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        transfer(self.0, Some(self.1), |h, ov| {
            // SAFETY: `buf` is valid for `len` bytes until the end of `transfer`.
            unsafe { WriteFile(h, buf.as_ptr(), len, null_mut(), ov) }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Waits for a client.
fn connect_pipe(pipe: &OwnedHandle) -> bool {
    // SAFETY: `ov` is valid until the end of `transfer`.
    match transfer(pipe, None, |h, ov| unsafe { ConnectNamedPipe(h, ov) }) {
        Err(e) => e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32),
        Ok(_) => true,
    }
}

/// Finds out who is connected to `pipe`, and answers them.
fn serve_client(pipe: &OwnedHandle, server: &Arc<Server>, starting: Counter, refusals: &Counter) {
    // Windows only tells who it is once they have sent something.
    let mut first = [0; 1];
    let read = OverlappedPipe(pipe, HANDSHAKE_TIMEOUT).read(&mut first);
    let caller = matches!(read, Ok(1)).then(|| client(pipe));
    drop(starting);
    match caller {
        Some(Some(caller)) if server.permits(&caller) => {
            if let Some(client) = server.connect(caller) {
                let reader = first.chain(OverlappedPipe(pipe, READ_TIMEOUT));
                client.serve(reader, OverlappedPipe(pipe, WRITE_TIMEOUT));
                return;
            }
        }
        Some(_) => {
            if let Some(_refusal) = refusals.take(MAX_REFUSALS) {
                return refuse(OverlappedPipe(pipe, HANDSHAKE_TIMEOUT));
            }
        }
        None => {}
    }
    disconnect(pipe);
}

fn disconnect(pipe: &OwnedHandle) {
    // SAFETY: a valid handle.
    unsafe { DisconnectNamedPipe(pipe.as_raw_handle() as HANDLE) };
}

/// Serves clients on the pipe at `path` until the process ends.
pub fn serve(path: &Path, server: &Arc<Server>) -> io::Result<()> {
    let (starting, refusals) = (Counter::default(), Arc::new(Counter::default()));
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let sddl: Vec<u16> = pipe_sddl(path).encode_utf16().chain([0]).collect();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: valid NUL-terminated string and out pointer. The descriptor is
    // used for every pipe instance and lives as long as the process.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };

    let mut first = true;
    let mut squatted = false;
    loop {
        // The first instance must be ours: fail if someone else holds the name.
        let open_mode = PIPE_ACCESS_DUPLEX
            | FILE_FLAG_OVERLAPPED
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        // SAFETY: valid name and security attributes.
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                &sa,
            )
        };
        if h == INVALID_HANDLE_VALUE {
            let err = io::Error::last_os_error();
            // Another program took the service's name while it wasn't
            // running. Clients won't talk to it (see `Client`), and blocks
            // keep being enforced meanwhile; the name is ours once it's gone.
            if first && is_service_pipe(&path.to_string_lossy()) && !held_by_admins(path) {
                if !squatted {
                    eprintln!(
                        "deepwork: another program holds {}, so the app can't reach the \
                         service until that program ends",
                        path.display()
                    );
                    squatted = true;
                }
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            return Err(err);
        }
        if squatted {
            eprintln!("deepwork: {} is the service's again", path.display());
            squatted = false;
        }
        first = false;
        // SAFETY: `h` is a fresh handle that we own from here on.
        let pipe = unsafe { OwnedHandle::from_raw_handle(h as RawHandle) };
        if !connect_pipe(&pipe) {
            continue;
        }
        let Some(starting) = starting.take(MAX_STARTING) else {
            disconnect(&pipe);
            continue;
        };
        let (server, refusals) = (Arc::clone(server), Arc::clone(&refusals));
        std::thread::spawn(move || serve_client(&pipe, &server, starting, &refusals));
    }
}

/// Whether the existing pipe at `path` is that of another copy of the
/// service (or something else of the administrators'). Their pipes let
/// SYSTEM and administrators in; one that doesn't, or that belongs to
/// someone else, isn't theirs.
fn held_by_admins(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    // READ_CONTROL: enough to see the owner, without writing to the pipe.
    const READ_CONTROL: u32 = 0x0002_0000;
    std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL)
        .open(path)
        .is_ok_and(|f| owned_by_admins(&f))
}

/// The caller: an administrator for SYSTEM and active members of the builtin
/// Administrators group, otherwise their user SID.
fn client(pipe: &OwnedHandle) -> Option<Caller> {
    // SAFETY: plain Win32 calls with valid handles and out pointers;
    // impersonation is reverted by `ImpersonationGuard` on every exit path,
    // and the opened token handle is wrapped in `OwnedHandle`.
    let token = unsafe {
        if ImpersonateNamedPipeClient(pipe.as_raw_handle() as HANDLE) == 0 {
            return None;
        }
        let _guard = ImpersonationGuard(PhantomData);
        let mut token: HANDLE = null_mut();
        if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) == 0 {
            return None;
        }
        OwnedHandle::from_raw_handle(token as RawHandle)
    };
    // SAFETY: `token` is a valid impersonation token opened with `TOKEN_QUERY`.
    unsafe { caller_from_token(token.as_raw_handle() as HANDLE) }
}

/// Classify an impersonation token opened with `TOKEN_QUERY`: `Caller::Admin`
/// only for `SYSTEM` or enabled members of `WinBuiltinAdministratorsSid`,
/// otherwise `Caller::Sid`.
///
/// # Safety
/// `token` must be a valid impersonation token handle with `TOKEN_QUERY` access.
unsafe fn caller_from_token(token: HANDLE) -> Option<Caller> {
    // SAFETY: valid token handle and aligned output buffers.
    unsafe {
        // TOKEN_USER plus the SID it points to; u64s keep it aligned.
        let mut buf = [0u64; 64];
        let mut len = 0u32;
        if GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            size_of_val(&buf) as u32,
            &mut len,
        ) == 0
        {
            return None;
        }
        let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
        if IsWellKnownSid(sid, WinLocalSystemSid) != 0 {
            return Some(Caller::Admin);
        }

        let mut admin_sid = [0u64; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<u64>())];
        let mut admin_sid_len = size_of_val(&admin_sid) as u32;
        if CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            null_mut(),
            admin_sid.as_mut_ptr() as PSID,
            &mut admin_sid_len,
        ) == 0
        {
            return None;
        }
        let mut is_member = 0;
        if CheckTokenMembership(token, admin_sid.as_mut_ptr() as PSID, &mut is_member) == 0 {
            return None;
        }
        if is_member != 0 {
            return Some(Caller::Admin);
        }
        sid_string(sid).map(Caller::Sid)
    }
}

#[cfg(test)]
mod tests;

//! The named pipe (`\\.\pipe\deepwork`) that the app and `deepworkctl` use.

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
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
    CreateEventW, GetCurrentThread, OpenThreadToken, WaitForSingleObject,
};

use deepwork_core::client::is_service_pipe;
use deepwork_core::windows::{owned_by_admins, sid_string};

use crate::persist::Saver;
use crate::server::{Caller, Slot, UserId, handle_conn_with_saver, permitted};
use crate::state::Daemon;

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

/// Maximum time to wait for a newly connected client's first byte before
/// timing out and releasing its [`Pending`] slot.
const HANDSHAKE_READ_TIMEOUT: Duration = Duration::from_secs(3);
/// Read timeout for authenticated connections (matches Unix IPC).
const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Write timeout for authenticated connections.
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Write timeout for refusal responses so unread refusals cannot stall workers.
const REFUSAL_WRITE_TIMEOUT: Duration = Duration::from_secs(3);

/// Connections waiting for their first byte so Windows can capture the
/// client's security context for `ImpersonateNamedPipeClient`.
const MAX_PENDING: usize = 16;

/// One of the [`MAX_PENDING`] pre-auth slots for a pipe server; freed when dropped.
struct Pending(Arc<AtomicUsize>);

impl Pending {
    fn take(counter: &Arc<AtomicUsize>) -> Option<Pending> {
        if counter.fetch_add(1, Ordering::SeqCst) >= MAX_PENDING {
            counter.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Pending(Arc::clone(counter)))
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Refusals not yet read by clients that may not control DeepWork. They
/// have places of their own, so leaving refusals unread can't use up the
/// connections of the users who may.
const MAX_REFUSALS: usize = 8;
static REFUSALS: AtomicUsize = AtomicUsize::new(0);

/// One of the [`MAX_REFUSALS`]; freed when dropped.
struct Refusal(());

impl Refusal {
    fn take() -> Option<Refusal> {
        if REFUSALS.fetch_add(1, Ordering::SeqCst) >= MAX_REFUSALS {
            REFUSALS.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Refusal(()))
    }
}

impl Drop for Refusal {
    fn drop(&mut self) {
        REFUSALS.fetch_sub(1, Ordering::SeqCst);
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

/// Wait for a pending overlapped operation on `h` up to `timeout`.
///
/// On timeout or wait failure, cancels `ov` with `CancelIoEx` and waits for
/// `GetOverlappedResult(..., TRUE)` before returning so the kernel cannot
/// access `ov` or the caller's I/O buffer after the stack frame is popped.
///
/// # Safety
/// `h` must be a valid overlapped handle with an in-flight I/O operation
/// associated with `ov` and `event`.
pub(super) unsafe fn wait_overlapped(
    h: HANDLE,
    event: &OwnedHandle,
    ov: &mut OVERLAPPED,
    timeout: Duration,
) -> io::Result<usize> {
    let mut transferred = 0u32;
    // SAFETY: `event` is a valid Win32 event handle.
    let wait =
        unsafe { WaitForSingleObject(event.as_raw_handle() as HANDLE, timeout_millis(timeout)) };
    match wait {
        WAIT_OBJECT_0 => {
            // SAFETY: `h` and `ov` are valid; `bWait = 1` retrieves completion.
            if unsafe { GetOverlappedResult(h, ov, &mut transferred, 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(transferred as usize)
        }
        WAIT_TIMEOUT => {
            // SAFETY: `h` and `ov` are valid; cancel only this operation and
            // wait for the kernel to finish before returning.
            unsafe {
                CancelIoEx(h, ov);
                if GetOverlappedResult(h, ov, &mut transferred, 1) != 0 {
                    return Ok(transferred as usize);
                }
                let err = GetLastError();
                if err == ERROR_OPERATION_ABORTED {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "named pipe operation timed out",
                    ));
                }
                Err(io::Error::from_raw_os_error(err as i32))
            }
        }
        _ => {
            let wait_err = io::Error::last_os_error();
            // SAFETY: cancel and drain `ov` before returning so the kernel
            // cannot write to freed stack memory.
            unsafe {
                CancelIoEx(h, ov);
                let _ = GetOverlappedResult(h, ov, &mut transferred, 1);
            }
            Err(wait_err)
        }
    }
}

/// Overlapped `Read`/`Write` adapter for a `FILE_FLAG_OVERLAPPED` named pipe
/// handle with per-operation timeouts.
struct OverlappedPipe<'a> {
    handle: &'a OwnedHandle,
    read_timeout: Duration,
    write_timeout: Duration,
}

impl<'a> OverlappedPipe<'a> {
    fn new(handle: &'a OwnedHandle, read_timeout: Duration, write_timeout: Duration) -> Self {
        Self {
            handle,
            read_timeout,
            write_timeout,
        }
    }
}

impl Read for OverlappedPipe<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = buf.len().min(u32::MAX as usize) as u32;
        let h = self.handle.as_raw_handle() as HANDLE;
        let event = create_event()?;
        // SAFETY: `OVERLAPPED` is a plain C struct where all-zeros is valid.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = event.as_raw_handle() as HANDLE;

        // SAFETY: `h` is a valid overlapped pipe handle, `buf` is valid for
        // `len` bytes, and `ov` remains on the stack until the I/O completes
        // or is cancelled and drained by `GetOverlappedResult`.
        let ok = unsafe { ReadFile(h, buf.as_mut_ptr(), len, null_mut(), &mut ov) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_BROKEN_PIPE {
                return Ok(0);
            }
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            // SAFETY: `ReadFile` returned `ERROR_IO_PENDING` for `ov`.
            match unsafe { wait_overlapped(h, &event, &mut ov, self.read_timeout) } {
                Ok(n) => Ok(n),
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
                Err(e) => Err(e),
            }
        } else {
            let mut transferred = 0u32;
            // SAFETY: `h` and `ov` are valid and the read completed synchronously.
            if unsafe { GetOverlappedResult(h, &ov, &mut transferred, 1) } == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_BROKEN_PIPE {
                    return Ok(0);
                }
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            Ok(transferred as usize)
        }
    }
}

impl Write for OverlappedPipe<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = buf.len().min(u32::MAX as usize) as u32;
        let h = self.handle.as_raw_handle() as HANDLE;
        let event = create_event()?;
        // SAFETY: `OVERLAPPED` is a plain C struct where all-zeros is valid.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = event.as_raw_handle() as HANDLE;

        // SAFETY: `h` is a valid overlapped pipe handle, `buf` is valid for
        // `len` bytes, and `ov` remains on the stack until the I/O completes
        // or is cancelled and drained by `GetOverlappedResult`.
        let ok = unsafe { WriteFile(h, buf.as_ptr(), len, null_mut(), &mut ov) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            // SAFETY: `WriteFile` returned `ERROR_IO_PENDING` for `ov`.
            unsafe { wait_overlapped(h, &event, &mut ov, self.write_timeout) }
        } else {
            let mut transferred = 0u32;
            // SAFETY: `h` and `ov` are valid and the write completed synchronously.
            if unsafe { GetOverlappedResult(h, &ov, &mut transferred, 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(transferred as usize)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Wait for a client to connect to an overlapped named pipe instance.
fn connect_pipe(h: HANDLE) -> bool {
    let Ok(event) = create_event() else {
        return false;
    };
    // SAFETY: `OVERLAPPED` is a plain C struct where all-zeros is valid.
    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
    ov.hEvent = event.as_raw_handle() as HANDLE;
    // SAFETY: `h` is a valid overlapped pipe handle and `ov` stays on the
    // stack until `GetOverlappedResult` completes.
    if unsafe { ConnectNamedPipe(h, &mut ov) } != 0 {
        return true;
    }
    match unsafe { GetLastError() } {
        ERROR_PIPE_CONNECTED => true,
        ERROR_IO_PENDING => {
            let mut transferred = 0u32;
            // SAFETY: `h` and `ov` are valid; `bWait = 1` blocks until a
            // client connects or the pipe fails.
            unsafe { GetOverlappedResult(h, &ov, &mut transferred, 1) != 0 }
        }
        _ => false,
    }
}

/// Authenticate and answer one client with bounded overlapped I/O timeouts.
fn serve_conn(
    pipe: OwnedHandle,
    daemon: Arc<RwLock<Daemon>>,
    saver: Arc<Saver>,
    allowed: Arc<Option<Vec<UserId>>>,
    pending: Pending,
) {
    // Windows requires reading from a named pipe before
    // `ImpersonateNamedPipeClient` can capture the client's security context
    // (otherwise it fails with `ERROR_CANNOT_IMPERSONATE`).
    let mut first = [0u8; 1];
    let read_ok = matches!(
        OverlappedPipe::new(&pipe, HANDSHAKE_READ_TIMEOUT, REFUSAL_WRITE_TIMEOUT).read(&mut first),
        Ok(1)
    );
    let caller = if read_ok { client(&pipe) } else { None };
    drop(pending);

    let h = pipe.as_raw_handle() as HANDLE;
    if !read_ok {
        // SAFETY: `pipe` still owns the handle.
        unsafe { DisconnectNamedPipe(h) };
        return;
    }

    if let Some(caller) = caller.filter(|c| permitted(Some(c), allowed.as_deref())) {
        let Some(slot) = Slot::take(&caller) else {
            // SAFETY: `pipe` still owns the handle.
            unsafe { DisconnectNamedPipe(h) };
            return;
        };
        let _slot = slot;
        let reader = OverlappedPipe::new(&pipe, CLIENT_READ_TIMEOUT, CLIENT_WRITE_TIMEOUT);
        let writer = OverlappedPipe::new(&pipe, CLIENT_READ_TIMEOUT, CLIENT_WRITE_TIMEOUT);
        handle_conn_with_saver(
            first.as_slice().chain(reader),
            writer,
            daemon,
            saver,
            Some(caller),
            true,
        );
    } else {
        let Some(refusal) = Refusal::take() else {
            // SAFETY: `pipe` still owns the handle.
            unsafe { DisconnectNamedPipe(h) };
            return;
        };
        let _refusal = refusal;
        let writer = OverlappedPipe::new(&pipe, HANDSHAKE_READ_TIMEOUT, REFUSAL_WRITE_TIMEOUT);
        handle_conn_with_saver(io::empty(), writer, daemon, saver, None, false);
    }
}

/// Serve clients on the pipe at `path` until the process ends.
pub fn serve(
    path: &Path,
    daemon: Arc<RwLock<Daemon>>,
    saver: Arc<Saver>,
    allowed: Option<Vec<UserId>>,
) -> io::Result<()> {
    let allowed = Arc::new(allowed);
    let pending_count = Arc::new(AtomicUsize::new(0));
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
        if !connect_pipe(h) {
            continue;
        }
        let Some(pending) = Pending::take(&pending_count) else {
            // SAFETY: `pipe` still owns the handle.
            unsafe { DisconnectNamedPipe(h) };
            continue;
        };
        let daemon = daemon.clone();
        let saver = saver.clone();
        let allowed = allowed.clone();
        std::thread::spawn(move || serve_conn(pipe, daemon, saver, allowed, pending));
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

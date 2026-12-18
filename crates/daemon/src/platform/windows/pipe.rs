//! The named pipe (`\\.\pipe\deepwork`) that the app and `deepworkctl` use.

use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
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
    FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, ImpersonateNamedPipeClient,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

use deepwork_core::client::is_service_pipe;
use deepwork_core::windows::{owned_by_admins, sid_string};

use crate::persist::Saver;
use crate::server::{Caller, Slot, UserId, handle_conn_with_saver, permitted};
use crate::state::Daemon;

/// SYSTEM and administrators get full access. Other signed-in users may read
/// and write (`FILE_GENERIC_READ | FILE_WRITE_DATA`), but not create pipe
/// instances, so nobody can pose as the service.
const SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012008b;;;AU)";

/// Connections waiting for their first byte so Windows can capture the
/// client's security context for `ImpersonateNamedPipeClient`.
const MAX_PENDING: usize = 16;
static PENDING: AtomicUsize = AtomicUsize::new(0);

/// One of the [`MAX_PENDING`]; freed when dropped.
struct Pending(());

impl Pending {
    fn take() -> Option<Pending> {
        if PENDING.fetch_add(1, Ordering::SeqCst) >= MAX_PENDING {
            PENDING.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Pending(()))
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Ordering::SeqCst);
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

/// Authenticate and answer one client, then wait until it has read everything
/// (for a client that never reads, as long as the process lives) and disconnect.
fn serve_conn(
    mut pipe: File,
    daemon: Arc<RwLock<Daemon>>,
    saver: Arc<Saver>,
    allowed: Arc<Option<Vec<UserId>>>,
    pending: Pending,
) {
    // Windows requires reading from a named pipe before
    // `ImpersonateNamedPipeClient` can capture the client's security context
    // (otherwise it fails with `ERROR_CANNOT_IMPERSONATE`).
    let mut first = [0u8; 1];
    let read_ok = matches!(pipe.read(&mut first), Ok(1));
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
        handle_conn_with_saver(
            first.as_slice().chain(&pipe),
            &pipe,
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
        handle_conn_with_saver(io::empty(), &pipe, daemon, saver, None, false);
    }

    // SAFETY: `pipe` still owns the handle.
    unsafe {
        FlushFileBuffers(h);
        DisconnectNamedPipe(h);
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
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let sddl: Vec<u16> = SDDL.encode_utf16().chain([0]).collect();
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
        let pipe = unsafe { File::from_raw_handle(h as RawHandle) };
        // SAFETY: valid pipe handle, synchronous mode.
        let connected = unsafe { ConnectNamedPipe(h, null_mut()) } != 0
            || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        if !connected {
            continue;
        }
        let Some(pending) = Pending::take() else {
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
fn client(pipe: &File) -> Option<Caller> {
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

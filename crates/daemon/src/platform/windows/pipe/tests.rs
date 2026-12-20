use std::io::{BufRead, BufReader, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::ptr::null;
use std::time::Duration;

use deepwork_core::client::Client;
use deepwork_core::protocol::Capabilities;
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DuplicateToken, SID_AND_ATTRIBUTES, SecurityImpersonation,
    TOKEN_DUPLICATE,
};
use windows_sys::Win32::Storage::FileSystem::{SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::*;
use crate::state::Persisted;

#[test]
fn answers_over_the_pipe() {
    let name = format!(r"\\.\pipe\deepwork-test-{}", std::process::id());
    let state_path =
        std::env::temp_dir().join(format!("dw-pipe-test-{}-state.json", std::process::id()));
    let daemon = Arc::new(RwLock::new(Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("Windows"),
    )));
    let saver = Arc::new(Saver::new(state_path.clone(), daemon.clone()));
    {
        let name = name.clone();
        std::thread::spawn(move || serve(Path::new(&name), daemon, saver, None));
    }
    let client = Client::new(name.clone());
    let mut status = None;
    for _ in 0..100 {
        match client.status() {
            Ok(s) => {
                status = Some(s);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let status = status.expect("the pipe server never answered");
    assert_eq!(status.capabilities.os, "Windows");
    // Later connections get new pipe instances.
    for _ in 0..3 {
        client.status().unwrap();
    }
    // A second server can't take over the name.
    let daemon2 = Arc::new(RwLock::new(Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("Windows"),
    )));
    let saver2 = Arc::new(Saver::new(state_path, daemon2.clone()));
    let err = serve(Path::new(&name), daemon2, saver2, None).unwrap_err();
    assert_eq!(err.raw_os_error(), Some(5), "{err}"); // ERROR_ACCESS_DENIED
}

#[test]
fn non_admin_token_is_classified_as_sid_and_checked_against_allowed_users() {
    // Build a restricted impersonation token from the current process token
    // with `WinBuiltinAdministratorsSid` disabled (deny-only), mirroring a
    // non-admin or unelevated split-token caller even on an elevated runner.
    let (imp_token, is_system) = unsafe {
        let mut proc_token: HANDLE = null_mut();
        assert_ne!(
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE,
                &mut proc_token,
            ),
            0,
            "OpenProcessToken failed: {}",
            io::Error::last_os_error(),
        );
        let proc_token = OwnedHandle::from_raw_handle(proc_token as RawHandle);

        let mut user_buf = [0u64; 64];
        let mut len = 0u32;
        assert_ne!(
            GetTokenInformation(
                proc_token.as_raw_handle() as HANDLE,
                TokenUser,
                user_buf.as_mut_ptr() as *mut c_void,
                size_of_val(&user_buf) as u32,
                &mut len,
            ),
            0,
            "GetTokenInformation(TokenUser) failed: {}",
            io::Error::last_os_error(),
        );
        let user_sid = (*(user_buf.as_ptr() as *const TOKEN_USER)).User.Sid;
        let is_system = IsWellKnownSid(user_sid, WinLocalSystemSid) != 0;

        let mut admin_sid = [0u64; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<u64>())];
        let mut admin_sid_len = size_of_val(&admin_sid) as u32;
        assert_ne!(
            CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                null_mut(),
                admin_sid.as_mut_ptr() as PSID,
                &mut admin_sid_len,
            ),
            0,
            "CreateWellKnownSid failed: {}",
            io::Error::last_os_error(),
        );

        let disable_admin = SID_AND_ATTRIBUTES {
            Sid: admin_sid.as_mut_ptr() as PSID,
            Attributes: 0,
        };
        let mut restricted: HANDLE = null_mut();
        assert_ne!(
            CreateRestrictedToken(
                proc_token.as_raw_handle() as HANDLE,
                0,
                1,
                &disable_admin,
                0,
                null(),
                0,
                null(),
                &mut restricted,
            ),
            0,
            "CreateRestrictedToken failed: {}",
            io::Error::last_os_error(),
        );
        let restricted = OwnedHandle::from_raw_handle(restricted as RawHandle);

        let mut imp: HANDLE = null_mut();
        assert_ne!(
            DuplicateToken(
                restricted.as_raw_handle() as HANDLE,
                SecurityImpersonation,
                &mut imp,
            ),
            0,
            "DuplicateToken failed: {}",
            io::Error::last_os_error(),
        );
        (OwnedHandle::from_raw_handle(imp as RawHandle), is_system)
    };

    if is_system {
        // SYSTEM is always classified as Caller::Admin regardless of group SIDs.
        let caller = unsafe { caller_from_token(imp_token.as_raw_handle() as HANDLE) };
        assert_eq!(caller, Some(Caller::Admin));
        return;
    }

    let caller = unsafe { caller_from_token(imp_token.as_raw_handle() as HANDLE) };
    let sid = match caller {
        Some(Caller::Sid(ref s)) => s.clone(),
        other => panic!("expected Caller::Sid for non-admin token, got {other:?}"),
    };
    assert!(!permitted(caller.as_ref(), Some(&[])));
    assert!(!permitted(
        caller.as_ref(),
        Some(&[UserId::Sid("S-1-5-21-0-0-0-9999".into())]),
    ));
    assert!(permitted(caller.as_ref(), Some(&[UserId::Sid(sid)])));
}

#[test]
fn anonymous_pipe_client_is_refused() {
    let name = format!(r"\\.\pipe\deepwork-test-anon-{}", std::process::id());
    let state_path = std::env::temp_dir().join(format!(
        "dw-pipe-test-anon-{}-state.json",
        std::process::id()
    ));
    let daemon = Arc::new(RwLock::new(Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("Windows"),
    )));
    let saver = Arc::new(Saver::new(state_path, daemon.clone()));
    {
        let name = name.clone();
        std::thread::spawn(move || serve(Path::new(&name), daemon, saver, None));
    }

    const ACCESS: u32 = 0x0012_008b;
    let mut stream = None;
    for _ in 0..100 {
        match std::fs::OpenOptions::new()
            .access_mode(ACCESS)
            .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS)
            .open(&name)
        {
            Ok(f) => {
                stream = Some(f);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let mut stream = stream.expect("anonymous client could not open test pipe");
    stream.write_all(b"{\"cmd\":\"status\"}\n").unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    assert!(
        line.contains("not allowed"),
        "expected refusal for anonymous client, got: {line}"
    );
}

#[test]
fn idle_pre_auth_clients_time_out_and_free_pending_slots() {
    let name = format!(r"\\.\pipe\deepwork-test-pending-{}", std::process::id());
    let state_path = std::env::temp_dir().join(format!(
        "dw-pipe-test-pending-{}-state.json",
        std::process::id()
    ));
    let daemon = Arc::new(RwLock::new(Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("Windows"),
    )));
    let saver = Arc::new(Saver::new(state_path, daemon.clone()));
    {
        let name = name.clone();
        std::thread::spawn(move || serve(Path::new(&name), daemon, saver, None));
    }

    const ACCESS: u32 = 0x0012_008b;
    const ERROR_PIPE_BUSY: i32 = 231;
    let mut idle_handles = Vec::with_capacity(MAX_PENDING);
    for _ in 0..MAX_PENDING {
        let mut handle = None;
        for _ in 0..100 {
            match std::fs::OpenOptions::new().access_mode(ACCESS).open(&name) {
                Ok(f) => {
                    handle = Some(f);
                    break;
                }
                Err(e)
                    if e.kind() == io::ErrorKind::NotFound
                        || e.raw_os_error() == Some(ERROR_PIPE_BUSY) =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => panic!("failed to open idle handle to test pipe: {e}"),
            }
        }
        idle_handles.push(handle.expect("idle client could not open test pipe"));
    }

    // Hold all MAX_PENDING silent handles open past the handshake timeout so
    // the server must cancel their reads, disconnect them, and release slots.
    std::thread::sleep(HANDSHAKE_READ_TIMEOUT + Duration::from_millis(500));

    let client = Client::new(name);
    let mut status = None;
    for _ in 0..40 {
        match client.status() {
            Ok(s) => {
                status = Some(s);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    let status = status.expect("client should succeed after idle pending slots time out");
    assert_eq!(status.capabilities.os, "Windows");
    drop(idle_handles);
}

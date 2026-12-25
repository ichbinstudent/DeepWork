use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::os::windows::fs::OpenOptionsExt;
use std::ptr::null;

use deepwork_core::client::Client;
use deepwork_core::testing::wait_for;
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DuplicateToken, SID_AND_ATTRIBUTES, SecurityImpersonation,
    TOKEN_DUPLICATE,
};
use windows_sys::Win32::Storage::FileSystem::{SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::*;
use crate::server::tests::Test;

/// Connects without a request.
fn open(name: &str, flags: u32) -> File {
    let mut options = OpenOptions::new();
    options.access_mode(0x0012_008b).custom_flags(flags);
    let mut file = None;
    wait_for(|| {
        file = options.open(name).ok();
        file.is_some()
    });
    file.unwrap()
}

#[test]
fn nobody_can_take_over_the_name() {
    let test = Test::new();
    let name = test.listen();
    let error = serve(Path::new(&name), &test.server).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(5), "{error}"); // ERROR_ACCESS_DENIED
    Client::new(name).status().unwrap();
}

#[test]
fn others_than_administrators_are_told_apart_by_their_sid() {
    let ok = |result: BOOL| assert_ne!(result, 0, "{}", io::Error::last_os_error());
    let mut len = 0;
    // SAFETY: valid handles, and buffers of the sizes given.
    let (caller, is_system) = unsafe {
        let mut token: HANDLE = null_mut();
        let access = TOKEN_QUERY | TOKEN_DUPLICATE;
        ok(OpenProcessToken(GetCurrentProcess(), access, &mut token));
        let token = OwnedHandle::from_raw_handle(token as RawHandle);
        let token = token.as_raw_handle() as HANDLE;

        let mut user = [0u64; 64];
        let size = size_of_val(&user) as u32;
        let user = user.as_mut_ptr().cast::<TOKEN_USER>();
        ok(GetTokenInformation(
            token,
            TokenUser,
            user.cast(),
            size,
            &mut len,
        ));
        let is_system = IsWellKnownSid((*user).User.Sid, WinLocalSystemSid) != 0;

        // The same user without the rights of an administrator.
        let mut admins = [0u64; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<u64>())];
        let (sid, mut len) = (admins.as_mut_ptr().cast(), size_of_val(&admins) as u32);
        ok(CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            null_mut(),
            sid,
            &mut len,
        ));
        let admins = SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: 0,
        };
        let mut limited: HANDLE = null_mut();
        ok(CreateRestrictedToken(
            token,
            0,
            1,
            &admins,
            0,
            null(),
            0,
            null(),
            &mut limited,
        ));
        let limited = OwnedHandle::from_raw_handle(limited as RawHandle);
        let mut copy: HANDLE = null_mut();
        ok(DuplicateToken(
            limited.as_raw_handle() as HANDLE,
            SecurityImpersonation,
            &mut copy,
        ));
        let copy = OwnedHandle::from_raw_handle(copy as RawHandle);
        (
            caller_from_token(copy.as_raw_handle() as HANDLE).unwrap(),
            is_system,
        )
    };
    assert_eq!(is_system, caller == Caller::Admin);
    assert!(is_system || matches!(&caller, Caller::Sid(sid) if sid.starts_with("S-1-5-21-")));
}

#[test]
fn anonymous_pipe_client_is_refused() {
    let test = Test::new();
    let mut stream = open(&test.listen(), SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS);
    stream.write_all(b"{\"cmd\":\"status\"}\n").unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    assert!(line.contains("not allowed"), "{line}");
}

/// They can't keep others out for longer than it takes to notice.
#[test]
fn clients_that_say_nothing_are_disconnected() {
    let test = Test::new();
    let name = test.listen();
    let _silent = [(); MAX_STARTING].map(|()| open(&name, 0));
    std::thread::sleep(HANDSHAKE_TIMEOUT);
    wait_for(|| Client::new(&*name).status().is_ok());
}

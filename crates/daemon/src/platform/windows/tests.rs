use std::path::Path;

use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, RegDeleteKeyExW, RegDeleteTreeW,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNLOCK, WTSActive, WTSDisconnected, WTSListen,
};

use super::session::{
    LOCK_SCREEN, filter_active_user_sessions, format_registry_boot_id, format_volatile_boot_id,
    read_registry_dword, session_flags_is_locked, volatile_boot_id_in,
};
use super::win32::{format_helper_command_line, wide};
use super::{Options, platform};
use crate::platform::DEFAULT_UID_MIN;

fn sandbox_opts() -> Options {
    Options {
        root: r"C:\nonexistent".into(),
        state_dir: r"C:\nonexistent\state".into(),
        sandbox: true,
        force_net: false,
        filter_uid_min: DEFAULT_UID_MIN,
        filter_ports: (41443, 41080),
    }
}

#[test]
fn registry_boot_id_formatting_is_stable_and_distinct() {
    assert_eq!(format_registry_boot_id(0), "win-boot-0");
    assert_eq!(format_registry_boot_id(42), "win-boot-42");
    assert_eq!(format_registry_boot_id(u32::MAX), "win-boot-4294967295");
    assert_ne!(format_registry_boot_id(42), format_registry_boot_id(43));
}

#[test]
fn registry_numbers_are_read_and_anything_else_is_not() {
    let read = |name| {
        let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        read_registry_dword(HKEY_LOCAL_MACHINE, key, name)
    };
    assert_eq!(read("CurrentMajorVersionNumber"), Some(10));
    assert_eq!(read("CurrentBuild"), None, "this one is text");
    assert_eq!(read("DeepWorkTestNoSuchValue"), None);
    let none = r"SOFTWARE\DeepWorkTestNoSuchKey";
    assert_eq!(read_registry_dword(HKEY_LOCAL_MACHINE, none, "x"), None);
}

#[test]
fn volatile_boot_id_formatting_is_stable_and_distinct() {
    assert_eq!(format_volatile_boot_id("abc123"), "win-volatile-abc123");
    assert_ne!(
        format_volatile_boot_id("abc123"),
        format_volatile_boot_id("xyz789")
    );
}

#[test]
fn volatile_boot_id_persists_until_key_deleted() {
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let path = wide(&self.0);
            // SAFETY: valid NUL-terminated path under HKEY_CURRENT_USER.
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr());
                RegDeleteKeyExW(HKEY_CURRENT_USER, path.as_ptr(), KEY_WOW64_64KEY, 0);
            }
        }
    }

    let parent = format!(r"Software\DeepWorkBootIdTest-{}", std::process::id());
    let _cleanup = Cleanup(parent.clone());
    let volatile_subkey = "Volatile";

    let first = volatile_boot_id_in(HKEY_CURRENT_USER, &parent, volatile_subkey)
        .expect("creates volatile boot ID under HKCU");
    assert!(first.starts_with("win-volatile-"));
    assert!(first.len() > "win-volatile-".len());

    let second = volatile_boot_id_in(HKEY_CURRENT_USER, &parent, volatile_subkey)
        .expect("re-reads existing volatile boot ID");
    assert_eq!(first, second);

    // Simulate a Windows reboot clearing the REG_OPTION_VOLATILE subkey.
    let volatile_path = wide(&format!(r"{parent}\{volatile_subkey}"));
    // SAFETY: valid NUL-terminated path under HKEY_CURRENT_USER.
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, volatile_path.as_ptr());
        RegDeleteKeyExW(
            HKEY_CURRENT_USER,
            volatile_path.as_ptr(),
            KEY_WOW64_64KEY,
            0,
        );
    }

    let after_reboot = volatile_boot_id_in(HKEY_CURRENT_USER, &parent, volatile_subkey)
        .expect("generates new volatile boot ID after key deletion");
    assert!(after_reboot.starts_with("win-volatile-"));
    assert_ne!(first, after_reboot);
}

#[test]
fn session_flags_detect_locked_state_strictly() {
    assert!(session_flags_is_locked(1, WTS_SESSIONSTATE_LOCK as i32));
    assert!(!session_flags_is_locked(1, WTS_SESSIONSTATE_UNLOCK as i32));
    assert!(!session_flags_is_locked(1, -1));
    assert!(!session_flags_is_locked(0, WTS_SESSIONSTATE_LOCK as i32));
    assert!(!session_flags_is_locked(2, WTS_SESSIONSTATE_LOCK as i32));
}

#[test]
fn active_user_session_filter_skips_session_zero_and_inactive() {
    let sessions = [
        (0, WTSActive),
        (1, WTSActive),
        (2, WTSDisconnected),
        (3, WTSActive),
        (65536, WTSListen),
    ];
    assert_eq!(filter_active_user_sessions(&sessions), vec![1, 3]);
}

#[test]
fn sandbox_windows_platform_enables_freeze_and_restart_lock() {
    let plat = platform(&sandbox_opts());
    let caps = plat.capabilities();
    assert!(caps.freeze);
    assert!(caps.restart_lock);
    assert!(plat.system.can_lock_screen());
    assert!(plat.system.lock_screen().is_ok());
    let first = plat.system.boot_id();
    let second = plat.system.boot_id();
    assert!(first.as_deref().is_some_and(|s| !s.is_empty()));
    assert_eq!(first, second);
}

#[test]
fn win32_wide_appends_nul_terminator() {
    assert_eq!(wide(""), vec![0]);
    assert_eq!(
        wide("DeepWork"),
        "DeepWork".encode_utf16().chain([0]).collect::<Vec<_>>()
    );
    assert_eq!(wide("🚀"), vec![0xD83D, 0xDE80, 0]);
}

#[test]
fn win32_format_helper_command_line_quotes_exe_and_joins_args() {
    let exe = Path::new(r"C:\Program Files\DeepWork\deepwork-daemon.exe");
    assert_eq!(
        format_helper_command_line(exe, &[]),
        r#""C:\Program Files\DeepWork\deepwork-daemon.exe""#
    );
    assert_eq!(
        format_helper_command_line(exe, &[LOCK_SCREEN]),
        r#""C:\Program Files\DeepWork\deepwork-daemon.exe" --lock-screen"#
    );
    assert_eq!(
        format_helper_command_line(exe, &["--close-windows", "10,20"]),
        r#""C:\Program Files\DeepWork\deepwork-daemon.exe" --close-windows 10,20"#
    );
}

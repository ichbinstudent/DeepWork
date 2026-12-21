use windows_sys::Win32::System::RemoteDesktop::{
    WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNLOCK, WTSActive, WTSDisconnected, WTSListen,
};

use super::session::{
    FALLBACK_WINDOW_100NS, filter_active_user_sessions, format_fallback_boot_id,
    format_registry_boot_id, session_flags_is_locked,
};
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
fn fallback_boot_id_handles_jitter_and_changes_on_reboot() {
    // Anchor in the middle of a coarse bucket so small jitter stays inside it.
    let base_boot_100ns =
        133_500_000_000_000_000u64 - (133_500_000_000_000_000u64 % FALLBACK_WINDOW_100NS);
    let uptime_ms = 600_000u64; // 10 minutes
    let now_100ns = base_boot_100ns + uptime_ms * 10_000;

    let id_a = format_fallback_boot_id(now_100ns, uptime_ms);
    // 500 ms later with 20 ms clock jitter: same boot, identical ID.
    let id_b = format_fallback_boot_id(now_100ns + 520 * 10_000, uptime_ms + 500);
    assert_eq!(id_a, id_b);
    assert!(id_a.starts_with("win-boottime-"));

    // Simulated reboot 30 seconds after previous boot time.
    let reboot_boot_100ns = base_boot_100ns + 30 * 10_000_000;
    let id_after_reboot = format_fallback_boot_id(reboot_boot_100ns + 5_000 * 10_000, 5_000);
    assert_ne!(id_a, id_after_reboot);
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

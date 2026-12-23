//! Windows: a notification-area icon, and one copy of the app per user.

pub mod apps;
pub mod hotkeys;
mod start_apps;
pub mod tray;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, WPARAM};
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
};
use windows::core::PCWSTR;

/// Tie the app's windows and notifications to its Start menu entry (the
/// installer gives the shortcut the same id).
pub fn set_app_id() {
    let id = wide(crate::APP_ID);
    // SAFETY: a valid, NUL-terminated string.
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr())) };
}

/// GLib's main loop sleeps in steps of the system timer, 15.6 ms by default,
/// which turns GTK's frame clock into an uneven ~32 frames per second:
/// stuttering scrolling and animations. Ask for a 1 ms timer while the app
/// runs (since Windows 10 2004 this only affects this process, and not
/// while its windows are hidden). `DEEPWORK_COARSE_TIMER` skips it, for
/// comparisons.
pub fn fine_timer() {
    if std::env::var_os("DEEPWORK_COARSE_TIMER").is_none() {
        // SAFETY: no preconditions; the period lasts until the process ends.
        unsafe { timeBeginPeriod(1) };
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// If the app is already running for this user, ask it to show its window
/// (unless this copy was started in the background) and return true: this
/// copy should exit. GTK can't tell on its own here (that needs D-Bus).
pub fn hand_over_to_running_copy(background: bool) -> bool {
    let name = wide(r"Local\io.github.ichbinstudent.DeepWork");
    // SAFETY: valid name. The handle stays open for the life of the process.
    let mutex = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) };
    if mutex.is_err() || unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
        return false;
    }
    if background {
        return true;
    }
    let class = wide(tray::CLASS);
    // The other copy may still be starting up.
    for _ in 0..30 {
        // SAFETY: valid class name.
        if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) } {
            let mut pid = 0;
            // SAFETY: valid window handle and out pointer. This copy was
            // just started by the user, so it may hand the foreground on.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(hwnd), tray::SHOW, WPARAM(0), LPARAM(0));
            }
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    true
}

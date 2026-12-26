//! Windows: a notification-area icon, and one copy of the app per user.

pub mod apps;
pub mod dnd;
#[cfg(target_arch = "aarch64")]
pub mod gpu;
pub mod hotkeys;
mod start_apps;
pub mod tray;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, FindWindowW, GetForegroundWindow, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, PostMessageW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos,
};
use windows::core::{BOOL, PCWSTR};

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

/// Finds a top-level window of this process by its title.
fn own_window(title: &str) -> Option<HWND> {
    struct Search {
        pid: u32,
        target: Vec<u16>,
        found: Option<HWND>,
    }

    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `Search` on the caller's stack for the
        // duration of `EnumWindows`.
        unsafe {
            let search = &mut *(lparam.0 as *mut Search);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != search.pid {
                return true.into();
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len > 0 && buf[..len as usize] == search.target[..] {
                search.found = Some(hwnd);
                return false.into();
            }
        }
        true.into()
    }

    let mut search = Search {
        // SAFETY: no preconditions.
        pid: unsafe { GetCurrentProcessId() },
        target: title.encode_utf16().collect(),
        found: None,
    };
    // SAFETY: `each` only dereferences `search` while `EnumWindows` executes.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut search as isize));
    }
    search.found
}

/// Pin or unpin a top-level window belonging to the current process whose title
/// matches `title` above normal windows via Win32 `SetWindowPos` and `HWND_TOPMOST`.
pub fn set_window_topmost_by_title(title: &str, topmost: bool) -> bool {
    let Some(hwnd) = own_window(title) else {
        return false;
    };
    let insert_after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    // SAFETY: `hwnd` is a top-level window owned by this process.
    unsafe {
        SetWindowPos(
            hwnd,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// Runs `show`, which opens a window, and leaves the keyboard to the window that
/// has it: someone may be typing there.
pub fn without_taking_focus(show: impl FnOnce()) {
    // SAFETY: no preconditions.
    let before = unsafe { GetForegroundWindow() };
    show();
    // SAFETY: a window that's gone by now is an error, and nothing else.
    unsafe {
        if !before.is_invalid() && GetForegroundWindow() != before {
            let _ = SetForegroundWindow(before);
        }
    }
}

/// Moves a window of this process so that all of it is on the screen, or into the
/// lower right corner.
pub fn place_window(title: &str, in_corner: bool) {
    let Some(hwnd) = own_window(title) else {
        return;
    };
    let mut window = RECT::default();
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: a valid window of this process, and valid out pointers.
    let (is_known, dpi) = unsafe {
        let on = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let is_known =
            GetWindowRect(hwnd, &mut window).is_ok() && GetMonitorInfoW(on, &mut monitor).as_bool();
        (is_known, GetDpiForWindow(hwnd))
    };
    if !is_known {
        return;
    }
    let sides = |r: RECT| [r.left, r.top, r.right, r.bottom];
    let margin = in_corner.then_some(16 * dpi as i32 / 96);
    let (x, y) = crate::mini_timer::place(sides(window), sides(monitor.rcWork), margin);
    if (x, y) != (window.left, window.top) {
        // SAFETY: as above.
        unsafe {
            let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(hwnd, None, x, y, 0, 0, flags);
        }
    }
}

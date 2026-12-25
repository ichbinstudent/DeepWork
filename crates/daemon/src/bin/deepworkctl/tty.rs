//! Typing passwords and random texts in a terminal.

use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};

const PASTE_REJECTED_MSG: &str =
    "pasting is disabled; type the challenge manually one character at a time";
const PASTE_BURST_CHARS: usize = 4;
const PASTE_MAX_INTERVAL: Duration = Duration::from_millis(12);

/// Reads a random text that has to be typed.
#[derive(Default)]
pub(crate) struct TypedText {
    pub(crate) text: String,
    last_char_at: Option<Instant>,
    rapid_streak: usize,
}

impl TypedText {
    /// Takes what the terminal sent `at` once. Returns whether that was Enter.
    pub(crate) fn read(
        &mut self,
        chunk: &[u8],
        at: Instant,
        out: &mut dyn Write,
    ) -> Result<bool, String> {
        // Keys such as arrows start with ESC, but so does what is pasted.
        if chunk.starts_with(b"\x1b") && !chunk.windows(6).any(|w| w == b"\x1b[200~") {
            self.last_char_at = None;
            return Ok(false);
        }
        // Someone who types sends one character at a time.
        let typed = std::str::from_utf8(chunk).unwrap_or_default();
        let mut chars = typed.chars();
        let (Some(typed), None) = (chars.next(), chars.next()) else {
            return match chunk {
                [] | [_] => Ok(false),
                _ => Err(PASTE_REJECTED_MSG.into()),
            };
        };
        if !typed.is_control() {
            let last = self.last_char_at.replace(at);
            let rapid =
                last.is_some_and(|last| at.saturating_duration_since(last) < PASTE_MAX_INTERVAL);
            self.rapid_streak = if rapid { self.rapid_streak + 1 } else { 1 };
            if self.rapid_streak >= PASTE_BURST_CHARS {
                return Err(PASTE_REJECTED_MSG.into());
            }
            self.text.push(typed);
            let _ = write!(out, "{typed}").and_then(|()| out.flush());
            return Ok(false);
        }
        self.last_char_at = None;
        let echo: &[u8] = match typed {
            '\r' | '\n' | '\x03' | '\x04' => b"\r\n",
            '\x7f' | '\x08' if self.text.pop().is_some() => b"\x08 \x08",
            _ => b"",
        };
        let _ = out.write_all(echo).and_then(|()| out.flush());
        match typed {
            '\x03' | '\x04' => Err("cancelled".into()),
            typed => Ok(matches!(typed, '\r' | '\n')),
        }
    }
}

/// What the terminal does with keys before a program gets them.
#[derive(Clone, Copy)]
enum Keys {
    /// It doesn't show them.
    Hidden,
    /// It passes on each one at once, also Ctrl+C.
    Raw,
}

#[cfg(unix)]
struct TerminalMode(libc::termios);

#[cfg(unix)]
impl TerminalMode {
    fn new(keys: Keys) -> io::Result<Self> {
        let mut before = std::mem::MaybeUninit::uninit();
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, before.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mode = Self(unsafe { before.assume_init() });
        let mut next = mode.0;
        match keys {
            Keys::Hidden => next.c_lflag &= !libc::ECHO,
            Keys::Raw => {
                next.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
                next.c_cc[libc::VMIN] = 1;
                next.c_cc[libc::VTIME] = 0;
            }
        }
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &next) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(mode)
    }
}

#[cfg(unix)]
impl Drop for TerminalMode {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
        }
    }
}

#[cfg(windows)]
struct TerminalMode(windows_sys::Win32::Foundation::HANDLE, u32);

#[cfg(windows)]
impl TerminalMode {
    fn new(keys: Keys) -> io::Result<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, GetConsoleMode,
            GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
        };
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let mut before = 0;
        if handle.is_null()
            || handle == INVALID_HANDLE_VALUE
            || unsafe { GetConsoleMode(handle, &mut before) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let off = match keys {
            Keys::Hidden => ENABLE_ECHO_INPUT,
            Keys::Raw => ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT,
        };
        if unsafe { SetConsoleMode(handle, before & !off) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle, before))
    }
}

#[cfg(windows)]
impl Drop for TerminalMode {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleMode(self.0, self.1);
        }
    }
}

pub(crate) fn read_password(input: &mut dyn BufRead) -> Result<String, String> {
    let mode = TerminalMode::new(Keys::Hidden);
    let _mode = mode.map_err(|e| format!("failed to disable terminal echo: {e}"))?;
    let mut password = String::new();
    input.read_line(&mut password).map_err(|e| e.to_string())?;
    Ok(password.trim_end_matches(['\r', '\n']).to_string())
}

/// Reads a line that has to be typed, not pasted.
pub(crate) fn read_random_text(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<String, String> {
    let mode = TerminalMode::new(Keys::Raw);
    let _mode = mode.map_err(|e| format!("failed to configure terminal input: {e}"))?;
    let mut typed = TypedText::default();
    let mut keys = [0; 64];
    loop {
        match input.read(&mut keys) {
            Ok(0) => return Err("unexpected end of input".into()),
            Ok(n) => {
                if typed.read(&keys[..n], Instant::now(), out)? {
                    return Ok(typed.text);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
}

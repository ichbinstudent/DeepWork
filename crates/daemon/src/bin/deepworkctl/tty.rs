//! Platform raw TTY handling and interactive paste detection.

use std::io::{self, Write};
use std::time::{Duration, Instant};

const PASTE_REJECTED_MSG: &str =
    "pasting is disabled; type the challenge manually one character at a time";
const PASTE_BURST_CHARS: usize = 4;
const PASTE_MAX_INTERVAL: Duration = Duration::from_millis(12);

/// Detects multi-character paste chunks and rapid pasted bursts during
/// interactive random-text entry.
#[derive(Default)]
pub(crate) struct PasteDetector {
    last_char_at: Option<Instant>,
    rapid_streak: usize,
}

impl PasteDetector {
    pub(crate) fn check_chunk(&mut self, chunk: &[u8], at: Instant) -> Result<(), &'static str> {
        if chunk.is_empty() {
            return Ok(());
        }
        // Bracketed paste start sequence (`ESC [ 2 0 0 ~`).
        if chunk.windows(6).any(|w| w == b"\x1b[200~") {
            return Err(PASTE_REJECTED_MSG);
        }
        // Ignore other terminal escape sequences (e.g. arrow keys).
        if chunk.starts_with(b"\x1b") {
            self.last_char_at = None;
            self.rapid_streak = 0;
            return Ok(());
        }
        let char_count = match std::str::from_utf8(chunk) {
            Ok(s) => s.chars().count(),
            Err(_) => chunk.len(),
        };
        // Normal interactive typing delivers one character per read; multiple
        // characters in a single read indicate a paste.
        if char_count > 1 {
            return Err(PASTE_REJECTED_MSG);
        }
        if let Ok(s) = std::str::from_utf8(chunk)
            && let Some(ch) = s.chars().next()
        {
            if ch.is_control() {
                self.last_char_at = None;
                self.rapid_streak = 0;
            } else {
                if let Some(prev) = self.last_char_at
                    && at.saturating_duration_since(prev) < PASTE_MAX_INTERVAL
                {
                    self.rapid_streak += 1;
                    if self.rapid_streak >= PASTE_BURST_CHARS {
                        return Err(PASTE_REJECTED_MSG);
                    }
                } else {
                    self.rapid_streak = 1;
                }
                self.last_char_at = Some(at);
            }
        }
        Ok(())
    }
}

/// Process one raw terminal read chunk for random-text entry.
/// Returns `Ok(true)` when Enter completes the line, `Ok(false)` to keep reading.
pub(crate) fn process_random_chunk(
    chunk: &[u8],
    at: Instant,
    detector: &mut PasteDetector,
    answer: &mut String,
    out: &mut impl Write,
) -> Result<bool, String> {
    detector.check_chunk(chunk, at).map_err(str::to_string)?;
    if chunk.is_empty() || chunk.starts_with(b"\x1b") {
        return Ok(false);
    }
    match chunk {
        [b'\r'] | [b'\n'] => {
            let _ = out.write_all(b"\r\n");
            let _ = out.flush();
            return Ok(true);
        }
        [0x03] | [0x04] => {
            let _ = out.write_all(b"\r\n");
            let _ = out.flush();
            return Err("cancelled".into());
        }
        [0x7f] | [0x08] => {
            if answer.pop().is_some() {
                let _ = out.write_all(b"\x08 \x08");
                let _ = out.flush();
            }
            return Ok(false);
        }
        _ => {}
    }
    if let Ok(s) = std::str::from_utf8(chunk) {
        for ch in s.chars() {
            if !ch.is_control() {
                answer.push(ch);
                let _ = write!(out, "{ch}");
                let _ = out.flush();
            }
        }
    }
    Ok(false)
}

#[cfg(unix)]
struct TermiosGuard {
    fd: libc::c_int,
    orig: libc::termios,
}

#[cfg(unix)]
impl TermiosGuard {
    fn new(fd: libc::c_int, modify: impl FnOnce(&mut libc::termios)) -> io::Result<Self> {
        let mut orig = std::mem::MaybeUninit::<libc::termios>::uninit();
        if unsafe { libc::tcgetattr(fd, orig.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let orig = unsafe { orig.assume_init() };
        let mut next = orig;
        modify(&mut next);
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &next) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, orig })
    }
}

#[cfg(unix)]
impl Drop for TermiosGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
        }
    }
}

#[cfg(unix)]
pub(crate) fn read_password_tty() -> Result<String, String> {
    let _guard = TermiosGuard::new(libc::STDIN_FILENO, |t| {
        t.c_lflag &= !libc::ECHO;
    })
    .map_err(|e| format!("failed to disable terminal echo: {e}"))?;
    let mut answer = String::new();
    let res = io::stdin().read_line(&mut answer);
    drop(_guard);
    eprintln!();
    res.map_err(|e| e.to_string())?;
    Ok(answer.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(unix)]
pub(crate) fn read_random_tty() -> Result<String, String> {
    let _guard = TermiosGuard::new(libc::STDIN_FILENO, |t| {
        t.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        t.c_cc[libc::VMIN] = 1;
        t.c_cc[libc::VTIME] = 0;
    })
    .map_err(|e| format!("failed to configure terminal input: {e}"))?;
    let mut detector = PasteDetector::default();
    let mut answer = String::new();
    let mut out = io::stdout();
    let mut buf = [0u8; 64];
    loop {
        let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.to_string());
        }
        if n == 0 {
            return Err("unexpected end of input".into());
        }
        let done = process_random_chunk(
            &buf[..n as usize],
            Instant::now(),
            &mut detector,
            &mut answer,
            &mut out,
        )?;
        if done {
            return Ok(answer);
        }
    }
}

#[cfg(windows)]
struct ConsoleModeGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
    orig: u32,
}

#[cfg(windows)]
impl ConsoleModeGuard {
    fn new(modify: impl FnOnce(&mut u32)) -> io::Result<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
        };
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut orig = 0u32;
        if unsafe { GetConsoleMode(handle, &mut orig) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut next = orig;
        modify(&mut next);
        if unsafe { SetConsoleMode(handle, next) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { handle, orig })
    }
}

#[cfg(windows)]
impl Drop for ConsoleModeGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleMode(self.handle, self.orig);
        }
    }
}

#[cfg(windows)]
pub(crate) fn read_password_tty() -> Result<String, String> {
    use windows_sys::Win32::System::Console::ENABLE_ECHO_INPUT;
    let _guard = ConsoleModeGuard::new(|m| *m &= !ENABLE_ECHO_INPUT)
        .map_err(|e| format!("failed to disable terminal echo: {e}"))?;
    let mut answer = String::new();
    let res = io::stdin().read_line(&mut answer);
    drop(_guard);
    eprintln!();
    res.map_err(|e| e.to_string())?;
    Ok(answer.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(windows)]
pub(crate) fn read_random_tty() -> Result<String, String> {
    use io::Read;
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
    };
    let _guard = ConsoleModeGuard::new(|m| {
        *m &= !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT)
    })
    .map_err(|e| format!("failed to configure console input: {e}"))?;
    let mut detector = PasteDetector::default();
    let mut answer = String::new();
    let mut out = io::stdout();
    let mut stdin = io::stdin();
    let mut buf = [0u8; 64];
    loop {
        let n = stdin.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("unexpected end of input".into());
        }
        let done = process_random_chunk(
            &buf[..n],
            Instant::now(),
            &mut detector,
            &mut answer,
            &mut out,
        )?;
        if done {
            return Ok(answer);
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn read_password_tty() -> Result<String, String> {
    Err("interactive terminal password entry is not supported on this platform".into())
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn read_random_tty() -> Result<String, String> {
    Err("interactive terminal unlock is not supported on this platform".into())
}

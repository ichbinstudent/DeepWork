//! Bounded-timeout subprocess runner for Linux.
//!
//! Spawns a child process, writes optional stdin and drains stdout/stderr
//! concurrently using non-blocking pipes and `poll(2)` so large outputs never
//! deadlock on a full OS pipe buffer, and kills + reaps the child if it
//! exceeds the configured timeout.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub(super) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Run `cmd` with `args` and a strict `timeout`.
///
/// If the child does not exit before `timeout`, it is killed with `SIGKILL`
/// and reaped with `wait()` so no zombie process is left behind.
pub(super) fn run_with_timeout(
    cmd: &str,
    args: &[&str],
    stdin: Option<&[u8]>,
    capture_stdout: bool,
    capture_stderr: bool,
    timeout: Duration,
) -> Result<Output, String> {
    let mut guard = ChildGuard::spawn(cmd, args, stdin, capture_stdout, capture_stderr)?;
    let mut io = IoBuffers::new(stdin.unwrap_or(&[]));
    let deadline = Instant::now() + timeout;

    loop {
        if let Some(status) = guard.try_wait(cmd)? {
            // Child has exited; drain any bytes already buffered in the pipes
            // without blocking (safe even if a grandchild inherited the fds).
            guard.drain_remaining_outputs(&mut io);
            return Ok(Output {
                status,
                stdout: io.stdout,
                stderr: io.stderr,
            });
        }

        let now = Instant::now();
        if now >= deadline {
            return Err(format_timeout(cmd, timeout));
        }

        let remaining = deadline.saturating_duration_since(now);
        guard.poll_once(cmd, remaining, &mut io)?;
    }
}

struct IoBuffers<'a> {
    stdin_data: &'a [u8],
    stdin_pos: usize,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl<'a> IoBuffers<'a> {
    fn new(stdin_data: &'a [u8]) -> Self {
        Self {
            stdin_data,
            stdin_pos: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }
}

/// RAII guard for a spawned child process and its stdio pipes.
///
/// If dropped before the child has been observed as exited via `try_wait`,
/// kills the child, closes all pipes, and reaps it with `wait()`.
struct ChildGuard {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    exited: bool,
}

impl ChildGuard {
    fn spawn(
        cmd: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
        capture_stdout: bool,
        capture_stderr: bool,
    ) -> Result<Self, String> {
        let mut child = Command::new(cmd)
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(if capture_stdout {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(if capture_stderr {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .spawn()
            .map_err(|e| format!("cannot run {cmd}: {e}"))?;

        let mut child_stdin = child.stdin.take();
        let child_stdout = child.stdout.take();
        let child_stderr = child.stderr.take();

        if stdin.unwrap_or(&[]).is_empty() {
            child_stdin = None;
        }

        let guard = Self {
            child,
            stdin: child_stdin,
            stdout: child_stdout,
            stderr: child_stderr,
            exited: false,
        };

        configure_nonblocking(guard.stdin.as_ref(), cmd, "stdin")?;
        configure_nonblocking(guard.stdout.as_ref(), cmd, "stdout")?;
        configure_nonblocking(guard.stderr.as_ref(), cmd, "stderr")?;

        Ok(guard)
    }

    fn try_wait(&mut self, cmd: &str) -> Result<Option<ExitStatus>, String> {
        let status = self
            .child
            .try_wait()
            .map_err(|e| format!("cannot wait for {cmd}: {e}"))?;
        if status.is_some() {
            self.exited = true;
        }
        Ok(status)
    }

    fn drain_remaining_outputs(&mut self, io: &mut IoBuffers<'_>) {
        if let Some(ref mut out) = self.stdout {
            let _ = drain_nonblocking(out, &mut io.stdout);
        }
        if let Some(ref mut err) = self.stderr {
            let _ = drain_nonblocking(err, &mut io.stderr);
        }
    }

    fn poll_once(
        &mut self,
        cmd: &str,
        remaining: Duration,
        io: &mut IoBuffers<'_>,
    ) -> Result<(), String> {
        let mut poll_set = PollSet::new();
        if let Some(ref f) = self.stdin {
            poll_set.push(f.as_raw_fd(), libc::POLLOUT, PipeKind::Stdin);
        }
        if let Some(ref f) = self.stdout {
            poll_set.push(f.as_raw_fd(), libc::POLLIN, PipeKind::Stdout);
        }
        if let Some(ref f) = self.stderr {
            poll_set.push(f.as_raw_fd(), libc::POLLIN, PipeKind::Stderr);
        }

        if poll_set.is_empty() {
            let sleep_for = remaining.min(Duration::from_millis(5));
            std::thread::sleep(sleep_for);
            return Ok(());
        }

        let poll_ms = remaining
            .min(Duration::from_millis(20))
            .as_millis()
            .clamp(1, i32::MAX as u128) as libc::c_int;

        if !poll_set
            .poll(poll_ms)
            .map_err(|err| format!("poll failed for {cmd}: {err}"))?
        {
            return Ok(());
        }

        for kind in poll_set.ready() {
            match kind {
                PipeKind::Stdin => {
                    if let Some(ref mut input) = self.stdin
                        && !write_nonblocking(input, io.stdin_data, &mut io.stdin_pos)
                    {
                        self.stdin = None;
                    }
                }
                PipeKind::Stdout => {
                    if let Some(ref mut out) = self.stdout
                        && drain_nonblocking(out, &mut io.stdout)
                    {
                        self.stdout = None;
                    }
                }
                PipeKind::Stderr => {
                    if let Some(ref mut err) = self.stderr
                        && drain_nonblocking(err, &mut io.stderr)
                    {
                        self.stderr = None;
                    }
                }
            }
        }

        Ok(())
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.exited {
            return;
        }
        let _ = self.child.kill();
        self.stdin = None;
        self.stdout = None;
        self.stderr = None;
        let _ = self.child.wait();
    }
}

#[derive(Clone, Copy)]
enum PipeKind {
    Stdin,
    Stdout,
    Stderr,
}

struct PollSet {
    fds: [libc::pollfd; 3],
    kinds: [PipeKind; 3],
    len: usize,
}

impl PollSet {
    fn new() -> Self {
        Self {
            fds: [libc::pollfd {
                fd: -1,
                events: 0,
                revents: 0,
            }; 3],
            kinds: [PipeKind::Stdin; 3],
            len: 0,
        }
    }

    fn push(&mut self, fd: libc::c_int, events: libc::c_short, kind: PipeKind) {
        debug_assert!(self.len < self.fds.len());
        self.fds[self.len] = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        self.kinds[self.len] = kind;
        self.len += 1;
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Poll registered descriptors. Returns `Ok(true)` if at least one descriptor
    /// has events, `Ok(false)` on timeout or `EINTR`, and `Err` on fatal error.
    fn poll(&mut self, timeout_ms: libc::c_int) -> io::Result<bool> {
        let rc = unsafe { libc::poll(self.fds.as_mut_ptr(), self.len as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(err);
        }
        Ok(rc > 0)
    }

    fn ready(&self) -> impl Iterator<Item = PipeKind> + '_ {
        self.fds[..self.len]
            .iter()
            .zip(&self.kinds[..self.len])
            .filter(|(pfd, _)| pfd.revents != 0)
            .map(|(_, &kind)| kind)
    }
}

fn configure_nonblocking<T: AsRawFd>(
    pipe: Option<&T>,
    cmd: &str,
    stream: &str,
) -> Result<(), String> {
    if let Some(f) = pipe {
        set_nonblocking(f.as_raw_fd())
            .map_err(|e| format!("cannot configure {cmd} {stream}: {e}"))?;
    }
    Ok(())
}

fn set_nonblocking(fd: libc::c_int) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Write as many remaining bytes as possible without blocking.
/// Returns `true` if more bytes remain to be written, or `false` if stdin
/// should now be closed (finished or broken pipe).
fn write_nonblocking(writer: &mut impl Write, data: &[u8], pos: &mut usize) -> bool {
    while *pos < data.len() {
        match writer.write(&data[*pos..]) {
            Ok(0) => return false,
            Ok(n) => *pos += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
            // BrokenPipe or other write error: close stdin and let the child's
            // exit status and stderr report the actual cause.
            Err(_) => return false,
        }
    }
    false
}

/// Drain all currently available bytes from a non-blocking pipe.
/// Returns `true` on EOF (or fatal error) so the caller can close the pipe.
fn drain_nonblocking(reader: &mut impl Read, buf: &mut Vec<u8>) -> bool {
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return true,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return false,
            Err(_) => return true,
        }
    }
}

fn format_timeout(cmd: &str, timeout: Duration) -> String {
    if timeout.subsec_millis() == 0 && timeout.as_secs() > 0 {
        format!("{cmd} timed out after {}s", timeout.as_secs())
    } else {
        format!("{cmd} timed out after {}ms", timeout.as_millis())
    }
}

#[cfg(test)]
mod tests;

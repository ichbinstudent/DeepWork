//! Bounded-timeout subprocess runner for Linux.
//!
//! Spawns a child process, writes optional stdin and drains stdout/stderr
//! concurrently using non-blocking pipes and `poll(2)` so large outputs never
//! deadlock on a full OS pipe buffer, and kills + reaps the child if it
//! exceeds the configured timeout.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Command, ExitStatus, Stdio};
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
    let mut child_stdout = child.stdout.take();
    let mut child_stderr = child.stderr.take();

    let stdin_data = stdin.unwrap_or(&[]);
    let mut stdin_pos = 0usize;
    if stdin_data.is_empty() {
        child_stdin = None;
    }

    if let Some(ref f) = child_stdin
        && let Err(e) = set_nonblocking(f.as_raw_fd())
    {
        kill_and_reap(
            &mut child,
            &mut child_stdin,
            &mut child_stdout,
            &mut child_stderr,
        );
        return Err(format!("cannot configure {cmd} stdin: {e}"));
    }
    if let Some(ref f) = child_stdout
        && let Err(e) = set_nonblocking(f.as_raw_fd())
    {
        kill_and_reap(
            &mut child,
            &mut child_stdin,
            &mut child_stdout,
            &mut child_stderr,
        );
        return Err(format!("cannot configure {cmd} stdout: {e}"));
    }
    if let Some(ref f) = child_stderr
        && let Err(e) = set_nonblocking(f.as_raw_fd())
    {
        kill_and_reap(
            &mut child,
            &mut child_stdin,
            &mut child_stdout,
            &mut child_stderr,
        );
        return Err(format!("cannot configure {cmd} stderr: {e}"));
    }

    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    let deadline = Instant::now() + timeout;

    loop {
        if let Some(status) = child.try_wait().map_err(|e| {
            kill_and_reap(
                &mut child,
                &mut child_stdin,
                &mut child_stdout,
                &mut child_stderr,
            );
            format!("cannot wait for {cmd}: {e}")
        })? {
            // Child has exited; drain any bytes already buffered in the pipes
            // without blocking (safe even if a grandchild inherited the fds).
            if let Some(ref mut out) = child_stdout {
                let _ = drain_nonblocking(out, &mut stdout_buf);
            }
            if let Some(ref mut err) = child_stderr {
                let _ = drain_nonblocking(err, &mut stderr_buf);
            }
            return Ok(Output {
                status,
                stdout: stdout_buf,
                stderr: stderr_buf,
            });
        }

        let now = Instant::now();
        if now >= deadline {
            kill_and_reap(
                &mut child,
                &mut child_stdin,
                &mut child_stdout,
                &mut child_stderr,
            );
            return Err(format_timeout(cmd, timeout));
        }

        let remaining = deadline.saturating_duration_since(now);
        let mut poll_fds: [libc::pollfd; 3] = [libc::pollfd {
            fd: -1,
            events: 0,
            revents: 0,
        }; 3];
        let mut fd_kinds: [u8; 3] = [0; 3];
        let mut nfds = 0usize;

        if let Some(ref f) = child_stdin {
            poll_fds[nfds] = libc::pollfd {
                fd: f.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            fd_kinds[nfds] = 1;
            nfds += 1;
        }
        if let Some(ref f) = child_stdout {
            poll_fds[nfds] = libc::pollfd {
                fd: f.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            fd_kinds[nfds] = 2;
            nfds += 1;
        }
        if let Some(ref f) = child_stderr {
            poll_fds[nfds] = libc::pollfd {
                fd: f.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            fd_kinds[nfds] = 3;
            nfds += 1;
        }

        if nfds == 0 {
            let sleep_for = remaining.min(Duration::from_millis(5));
            std::thread::sleep(sleep_for);
            continue;
        }

        let poll_ms = remaining
            .min(Duration::from_millis(20))
            .as_millis()
            .clamp(1, i32::MAX as u128) as libc::c_int;

        let rc = unsafe { libc::poll(poll_fds.as_mut_ptr(), nfds as libc::nfds_t, poll_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            kill_and_reap(
                &mut child,
                &mut child_stdin,
                &mut child_stdout,
                &mut child_stderr,
            );
            return Err(format!("poll failed for {cmd}: {err}"));
        }
        if rc == 0 {
            continue;
        }

        for i in 0..nfds {
            let revents = poll_fds[i].revents;
            if revents == 0 {
                continue;
            }
            match fd_kinds[i] {
                1 => {
                    if let Some(ref mut input) = child_stdin
                        && !write_nonblocking(input, stdin_data, &mut stdin_pos)
                    {
                        child_stdin = None;
                    }
                }
                2 => {
                    if let Some(ref mut out) = child_stdout
                        && drain_nonblocking(out, &mut stdout_buf)
                    {
                        child_stdout = None;
                    }
                }
                3 => {
                    if let Some(ref mut err) = child_stderr
                        && drain_nonblocking(err, &mut stderr_buf)
                    {
                        child_stderr = None;
                    }
                }
                _ => {}
            }
        }
    }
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

fn kill_and_reap(
    child: &mut std::process::Child,
    stdin: &mut Option<std::process::ChildStdin>,
    stdout: &mut Option<std::process::ChildStdout>,
    stderr: &mut Option<std::process::ChildStderr>,
) {
    let _ = child.kill();
    *stdin = None;
    *stdout = None;
    *stderr = None;
    let _ = child.wait();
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

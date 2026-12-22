use std::time::{Duration, Instant};

use super::*;

#[test]
fn captures_stdout_and_stderr_on_success() {
    let out = run_with_timeout(
        "/bin/sh",
        &["-c", "printf 'hello out'; printf 'hello err' >&2"],
        None,
        true,
        true,
        Duration::from_secs(2),
    )
    .expect("command should succeed");
    assert!(out.status.success());
    assert_eq!(out.stdout, b"hello out");
    assert_eq!(out.stderr, b"hello err");
}

#[test]
fn writes_stdin_and_reads_stdout() {
    let payload = "line1\nline2\n".repeat(1024);
    let out = run_with_timeout(
        "/bin/cat",
        &[],
        Some(payload.as_bytes()),
        true,
        true,
        Duration::from_secs(2),
    )
    .expect("cat should succeed");
    assert!(out.status.success());
    assert_eq!(out.stdout, payload.as_bytes());
}

#[test]
fn drains_large_stdout_and_stderr_concurrently_without_deadlock() {
    // Write >256 KiB to both stdout and stderr (well above Linux's 64 KiB pipe buffer).
    let script = r#"
        chunk=$(printf '%01024d' 0)
        i=0
        while [ "$i" -lt 260 ]; do
            printf '%s' "$chunk"
            printf '%s' "$chunk" >&2
            i=$((i + 1))
        done
    "#;
    let out = run_with_timeout(
        "/bin/sh",
        &["-c", script],
        None,
        true,
        true,
        Duration::from_secs(5),
    )
    .expect("large output should drain without deadlocking");
    assert!(out.status.success());
    assert_eq!(out.stdout.len(), 260 * 1024);
    assert_eq!(out.stderr.len(), 260 * 1024);
}

#[test]
fn stdin_broken_pipe_preserves_child_stderr() {
    // Child exits immediately with an error without reading stdin.
    let payload = vec![b'x'; 256 * 1024];
    let out = run_with_timeout(
        "/bin/sh",
        &["-c", "printf 'syntax error' >&2; exit 2"],
        Some(&payload),
        false,
        true,
        Duration::from_secs(2),
    )
    .expect("command should return Output even on broken stdin pipe");
    assert!(!out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stderr), "syntax error");
}

#[test]
fn kills_and_reaps_timed_out_child_without_zombie() {
    // Print the child's own PID to a temp file, then sleep for 30s.
    let pid_file = std::env::temp_dir().join(format!(
        "dw-cmd-timeout-pid-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let script = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
    let start = Instant::now();
    let err = run_with_timeout(
        "/bin/sh",
        &["-c", &script],
        None,
        true,
        true,
        Duration::from_millis(150),
    )
    .err()
    .expect("sleeping child should time out");
    let elapsed = start.elapsed();

    assert!(err.contains("timed out"), "unexpected error: {err}");
    assert!(
        elapsed < Duration::from_secs(1),
        "timeout took too long: {elapsed:?}"
    );

    if let Ok(pid_str) = std::fs::read_to_string(&pid_file)
        && let Ok(pid) = pid_str.trim().parse::<libc::pid_t>()
    {
        // Once reaped by wait(), kill(pid, 0) must fail with ESRCH (not exist / not zombie).
        let rc = unsafe { libc::kill(pid, 0) };
        let errno = std::io::Error::last_os_error().raw_os_error();
        assert_eq!(rc, -1, "child pid {pid} should be terminated and reaped");
        assert_eq!(
            errno,
            Some(libc::ESRCH),
            "expected ESRCH for reaped child pid {pid}, got errno {errno:?}"
        );
    }
    let _ = std::fs::remove_file(&pid_file);
}

#[test]
fn empty_stdin_closes_pipe_immediately() {
    let out = run_with_timeout(
        "/bin/cat",
        &[],
        Some(&[]),
        true,
        true,
        Duration::from_secs(2),
    )
    .expect("cat with empty stdin should exit immediately");
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn disabled_stdout_and_stderr_capture_discards_output() {
    let out = run_with_timeout(
        "/bin/sh",
        &[
            "-c",
            "printf 'ignored out'; printf 'ignored err' >&2; sleep 0.02",
        ],
        None,
        false,
        false,
        Duration::from_secs(2),
    )
    .expect("command with disabled capture should succeed");
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn dropping_child_guard_early_kills_and_reaps_child() {
    let pid_file = std::env::temp_dir().join(format!(
        "dw-cmd-guard-drop-pid-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let script = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
    let guard = ChildGuard::spawn("/bin/sh", &["-c", &script], None, true, true)
        .expect("guard should spawn sleeping child");

    let deadline = Instant::now() + Duration::from_secs(2);
    let pid = loop {
        if let Ok(pid_str) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = pid_str.trim().parse::<libc::pid_t>()
        {
            break pid;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for child to write pid file"
        );
        std::thread::sleep(Duration::from_millis(5));
    };

    drop(guard);

    let rc = unsafe { libc::kill(pid, 0) };
    let errno = std::io::Error::last_os_error().raw_os_error();
    let _ = std::fs::remove_file(&pid_file);

    assert_eq!(rc, -1, "child pid {pid} should be terminated and reaped");
    assert_eq!(
        errno,
        Some(libc::ESRCH),
        "expected ESRCH for reaped child pid {pid}, got errno {errno:?}"
    );
}

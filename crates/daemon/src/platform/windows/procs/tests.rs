use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;

use super::*;

#[test]
fn people_and_services() {
    assert!(is_person("S-1-5-21-1-2-3-1001"));
    assert!(is_person("S-1-12-1-1-2-3-4"));
    for service in [
        "S-1-5-18",
        "S-1-5-19",
        "S-1-5-80-1",
        "S-1-5-90-0-1",
        "S-1-5-96-0-1",
    ] {
        assert!(!is_person(service), "{service}");
    }
}

#[test]
fn first_arguments() {
    assert_eq!(first_argument(r#""C:\a b\x.exe" -v"#), r"C:\a b\x.exe");
    assert_eq!(first_argument(r"C:\x.exe  -v"), r"C:\x.exe");
    assert_eq!(first_argument(""), "");
}

#[test]
fn encodes_wide_strings() {
    assert_eq!(encode_wide(""), vec![0]);
    assert_eq!(encode_wide("ab"), vec![b'a' as u16, b'b' as u16, 0]);
    let desktop = encode_wide(r"winsta0\default");
    assert_eq!(desktop.last(), Some(&0));
    assert_eq!(text(&desktop), r"winsta0\default");
    // Surrogate pair (U+1F680) round-trips with trailing NUL.
    let emoji = encode_wide("🚀");
    assert_eq!(emoji, vec![0xD83D, 0xDE80, 0]);
    assert_eq!(text(&emoji), "🚀");
}

#[test]
fn formats_helper_command_lines() {
    let exe = Path::new(r"C:\Program Files\DeepWork\deepwork-daemon.exe");
    assert_eq!(
        format_helper_command_line(exe, &[CLOSE_WINDOWS, "10,20"]),
        r#""C:\Program Files\DeepWork\deepwork-daemon.exe" --close-windows 10,20"#
    );
    assert_eq!(
        format_helper_command_line(exe, &[CLOSE_WINDOW_TITLES, "deadbeef"]),
        r#""C:\Program Files\DeepWork\deepwork-daemon.exe" --close-window-titles deadbeef"#
    );
    assert_eq!(
        format_helper_command_line(exe, &[QUERY_SESSION_ACTIVITY]),
        r#""C:\Program Files\DeepWork\deepwork-daemon.exe" --query-session-activity"#
    );
    assert_eq!(
        format_helper_command_line(exe, &[]),
        r#""C:\Program Files\DeepWork\deepwork-daemon.exe""#
    );
}

#[test]
fn describes_processes() {
    let me = std::process::id();
    let handle = open(me, PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
    let exe = exe(&handle).unwrap();
    assert!(
        exe.eq_ignore_ascii_case(&std::env::current_exe().unwrap().to_string_lossy()),
        "{exe}"
    );
    assert!(cmdline(&handle).unwrap().contains("deepwork"));
    assert!(user(&handle).unwrap().starts_with("S-1-"));
    assert_eq!(package_family(&handle), None);
    let age = now() - started(&handle).unwrap();
    assert!(age < 3600 * 10_000_000, "{age}");

    let table = Processes::default();
    for _ in 0..2 {
        let list = table.list();
        assert!(list.iter().any(|p| p.pid == me));
        // Services aren't people's: the session manager, say.
        let smss = list
            .iter()
            .find(|p| p.comm.eq_ignore_ascii_case("smss.exe"));
        assert!(smss.is_none_or(|p| p.privileged));
    }
}

#[test]
fn knows_whose_programs_are() {
    let system = std::env::var("SystemRoot").unwrap() + r"\explorer.exe";
    assert!(belongs_to_system(&system));
    let mine = std::env::temp_dir().join(format!("deepwork-mine-{}.exe", std::process::id()));
    std::fs::write(&mine, b"x").unwrap();
    // Elevated administrators' files may belong to the administrators.
    let _ = belongs_to_system(&mine.to_string_lossy());
    std::fs::remove_file(mine).unwrap();
    assert!(!belongs_to_system(r"C:\no\such\file.exe"));
}

#[test]
fn verifies_protected_executable_ownership() {
    let system_root = std::env::var("SystemRoot").unwrap();
    let system_explorer = format!(r"{system_root}\explorer.exe");
    assert!(is_verified_protected_exe(&system_explorer, None));

    // A system-owned non-protected binary is only protected when paired with
    // a protected Windows shell package family.
    let system_ping = format!(r"{system_root}\System32\ping.exe");
    assert!(!is_verified_protected_exe(&system_ping, None));
    assert!(is_verified_protected_exe(
        &system_ping,
        Some("Microsoft.Windows.Search_cw5n1h2txyewy"),
    ));

    // Missing or empty paths can never be verified as system-owned.
    assert!(!is_verified_protected_exe(r"C:\no\such\explorer.exe", None));
    assert!(!is_verified_protected_exe(
        "",
        Some("Microsoft.Windows.Search_cw5n1h2txyewy"),
    ));

    // A temporary copy named explorer.exe is rejected unless owned by
    // Windows/SYSTEM/Administrators (note: elevated test runners create files
    // owned by Administrators).
    let dir = std::env::temp_dir().join(format!("deepwork-fake-explorer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake_explorer = dir.join("explorer.exe");
    std::fs::write(&fake_explorer, b"x").unwrap();
    let fake_path = fake_explorer.to_string_lossy().into_owned();
    let fake_is_system = belongs_to_system(&fake_path);
    let fake_verified = is_verified_protected_exe(&fake_path, None);
    let fake_pkg_verified =
        is_verified_protected_exe(&fake_path, Some("Microsoft.Windows.Search_cw5n1h2txyewy"));
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(fake_verified, fake_is_system);
    assert_eq!(fake_pkg_verified, fake_is_system);
    if !fake_is_system {
        assert!(!fake_verified);
        assert!(!fake_pkg_verified);
    }

    // Deterministic ownership checks independent of test runner elevation.
    assert!(!is_verified_protected_exe_with(
        r"C:\Users\alice\AppData\Local\Temp\explorer.exe",
        None,
        |_| false,
    ));
    assert!(!is_verified_protected_exe_with(
        r"C:\Users\alice\AppData\Local\Temp\app.exe",
        Some("Microsoft.Windows.Search_cw5n1h2txyewy"),
        |_| false,
    ));
    assert!(is_verified_protected_exe_with(
        r"C:\Windows\explorer.exe",
        None,
        |_| true,
    ));
    assert!(is_verified_protected_exe_with(
        r"C:\Windows\SystemApps\SearchApp.exe",
        Some("Microsoft.Windows.Search_cw5n1h2txyewy"),
        |_| true,
    ));
    assert!(!is_verified_protected_exe_with(
        r"C:\Windows\System32\notepad.exe",
        None,
        |_| true,
    ));
}

#[test]
fn closes_processes() {
    let mut child = Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let table = Processes::default();
    let p = table
        .list()
        .into_iter()
        .find(|p| p.pid == child.id())
        .unwrap();
    assert!(p.comm.eq_ignore_ascii_case("ping.exe"), "{p:?}");
    // Not if it's another process by now.
    let other = Proc {
        start_time: 1,
        ..p.clone()
    };
    table.terminate(&[other], true);
    assert!(child.try_wait().unwrap().is_none());
    // It just started, so it is closed without asking.
    table.terminate(&[p], false);
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "still running");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn read_helper_stdout_times_out_and_terminates_stalled_child() {
    let (read_pipe, write_pipe) = create_overlapped_stdout_pipe().unwrap();
    // `findstr` blocks waiting for stdin without writing anything to stdout.
    let mut child = Command::new("findstr")
        .arg("deepwork_never_matches")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(write_pipe))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take();
    let helper_handle = open(child.id(), PROCESS_TERMINATE | PROCESS_SYNCHRONIZE).unwrap();

    let mut guard = WindowsWindowGuard::new();
    assert!(guard.in_flight.insert(42));

    let started = Instant::now();
    let raw = {
        let _done = SessionDoneGuard {
            session: 42,
            done_tx: guard.done_tx.clone(),
        };
        read_helper_stdout_with_timeout(
            read_pipe,
            &helper_handle,
            1 << 16,
            Duration::from_millis(300),
        )
    };
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(3),
        "stalled helper read took too long: {elapsed:?}"
    );
    assert!(raw.is_empty(), "expected empty stdout, got {raw:?}");

    let exit_deadline = Instant::now() + Duration::from_secs(2);
    while child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < exit_deadline,
            "stalled child was not terminated"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let _ = guard.close_matching(&[]);
    assert!(
        guard.in_flight.is_empty(),
        "in-flight session tracking should clear after helper finishes"
    );
}

#[test]
fn read_helper_stdout_reads_normal_output_until_eof() {
    let (read_pipe, write_pipe) = create_overlapped_stdout_pipe().unwrap();
    // Pass separate quote-free arguments so Rust's Windows command-line
    // escaping does not inject backslashes that `cmd.exe`'s `echo` prints
    // verbatim.
    let mut child = Command::new("cmd")
        .args(["/C", "echo", "deepwork-helper-ok"])
        .stdin(Stdio::null())
        .stdout(Stdio::from(write_pipe))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let helper_handle = open(child.id(), PROCESS_TERMINATE | PROCESS_SYNCHRONIZE).unwrap();

    let raw =
        read_helper_stdout_with_timeout(read_pipe, &helper_handle, 1 << 16, Duration::from_secs(5));
    let out = String::from_utf8_lossy(&raw);
    assert_eq!(
        out.trim(),
        "deepwork-helper-ok",
        "unexpected stdout: {out:?}"
    );
    let status = child.wait().unwrap();
    assert!(status.success(), "child exited with {status}");
}

#[test]
fn session_done_guard_clears_in_flight_on_drop_and_panic() {
    let mut guard = WindowsWindowGuard::new();
    assert!(guard.in_flight.insert(7));
    assert!(guard.activity_in_flight.insert(9));

    {
        let _done = SessionDoneGuard {
            session: 7,
            done_tx: guard.done_tx.clone(),
        };
    }

    let activity_done_tx = guard.activity_done_tx.clone();
    let panicked = std::panic::catch_unwind(move || {
        let _done = SessionDoneGuard {
            session: 9,
            done_tx: activity_done_tx,
        };
        panic!("simulated worker panic");
    });
    assert!(panicked.is_err());

    let _ = guard.close_matching(&[]);
    assert!(guard.in_flight.is_empty());

    while let Ok(session) = guard.activity_done_rx.try_recv() {
        guard.activity_in_flight.remove(&session);
    }
    assert!(guard.activity_in_flight.is_empty());
}

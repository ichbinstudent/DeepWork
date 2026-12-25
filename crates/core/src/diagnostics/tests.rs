use super::*;
use crate::model::BlockConfig;
use crate::native_host::NativeHostBrowser;
use crate::protocol::{BlockStatus, BrowserEntry, BrowserPolicyStatus, ExtensionStatus, NetStatus};

#[test]
fn format_diagnostics_includes_system_and_browser_status_and_excludes_blocks() {
    let caps = Capabilities {
        os: "Windows".into(),
        websites: true,
        browser_policies: true,
        chromium_policies: true,
        firefox_policies: true,
        ..Default::default()
    };
    let status = Status {
        version: "0.3.1".into(),
        blocks: vec![BlockStatus {
            id: "blk-secret".into(),
            config: BlockConfig {
                name: "My Private Therapy Block".into(),
                websites: vec!["secret-diary.example".into()],
                ..Default::default()
            },
            has_password: true,
            active: true,
            enforcing: true,
            ..Default::default()
        }],
        net: NetStatus {
            firewall_available: false,
            ..Default::default()
        },
        browser_policies: BrowserPolicyStatus {
            browsers: vec![
                BrowserEntry {
                    name: "Chrome".into(),
                    state: BrowserEnforcementState::Enforcing,
                },
                BrowserEntry {
                    name: "Firefox".into(),
                    state: BrowserEnforcementState::RestartRequired,
                },
            ],
            firefox_skipped_non_admin: false,
            firefox_restart_required: true,
            firefox_restart_to_unblock: false,
            chromium_blocked_truncated: 42,
            chromium_allowed_truncated: 0,
            firefox_blocked_truncated: 42,
            firefox_allowed_truncated: 0,
            firefox_exceptions_suppressed: 1,
            error: Some("registry write failed".into()),
        },
        capabilities: caps.clone(),
        ..Default::default()
    };

    let report = format_diagnostics(Some(&status), &caps, None, "0.3.1");
    assert!(report.contains("OS: Windows"));
    assert!(report.contains("App version: 0.3.1"));
    assert!(report.contains("Service version: 0.3.1"));
    assert!(!report.contains("Connection error:"));
    assert!(report.contains("browser_policies=true"));
    assert!(report.contains("Firewall: available=false"));
    assert!(report.contains("Chrome (enforcing)"));
    assert!(report.contains("Firefox (restart_required)"));
    assert!(report.contains("firefox_restart_required=true"));
    assert!(report.contains("firefox_exceptions_suppressed=1"));
    assert!(report.contains("chromium_blocked=42"));
    assert!(report.contains("Browser policy error: registry write failed"));

    // Must never leak block names, block IDs, domain lists, or passwords.
    assert!(!report.contains("My Private Therapy Block"));
    assert!(!report.contains("secret-diary.example"));
    assert!(!report.contains("blk-secret"));
    assert!(!report.to_ascii_lowercase().contains("password"));
}

#[test]
fn format_diagnostics_offline_includes_error_and_os_fallback() {
    let caps = Capabilities::default(); // os is empty
    let err = ClientError::PermissionDenied;
    let report = format_diagnostics(None, &caps, Some(&err), "0.4.0");

    assert!(report.contains(&format!("OS: {}", std::env::consts::OS)));
    assert!(report.contains("App version: 0.4.0"));
    assert!(report.contains("Service version: unavailable"));
    assert!(report.contains("Connection error: permission_denied"));
    assert!(report.contains("Firewall: unavailable"));
    assert!(report.contains("Browser policies: unavailable"));

    let stopped = format_diagnostics(None, &caps, Some(&ClientError::ServiceNotRunning), "0.4.0");
    assert!(stopped.contains("Connection error: service_stopped"));

    let spoofed = format_diagnostics(None, &caps, Some(&ClientError::SpoofedService), "0.4.0");
    assert!(spoofed.contains("Connection error: pipe_spoofed"));

    let multi_line = ClientError::Protocol("line1\nline2\t\x07details".into());
    let proto = format_diagnostics(None, &caps, Some(&multi_line), "0.4.0");
    assert!(proto.contains("Connection error: unavailable (Protocol error: line1 line2 details)"));
    assert!(proto.contains("Extension: unavailable"));
    assert!(proto.contains("Native host manifests:"));
}

#[test]
fn format_diagnostics_includes_extension_status_connected_and_disconnected() {
    let caps = Capabilities::all("Linux");

    let connected_status = Status {
        now: 1_700_000_012.0,
        version: "0.4.3".into(),
        extension: ExtensionStatus {
            connected: true,
            browsers: vec!["Chrome".into(), "Firefox".into()],
            version: Some("0.2.2".into()),
            last_seen_secs: 1_700_000_000,
        },
        ..Default::default()
    };
    let connected = format_diagnostics_with_native_hosts(
        Some(&connected_status),
        &caps,
        None,
        "0.4.3",
        &[NativeHostBrowser::Chrome, NativeHostBrowser::Firefox],
    );
    assert!(connected.contains(
        "Extension: connected=true, browsers=[Chrome, Firefox], version=0.2.2, \
         last_seen_secs=1700000000, last_heartbeat_age_secs=12"
    ));
    assert!(connected.contains("Native host manifests: Chrome, Firefox"));
    // Privacy check: never include home directory paths.
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        assert!(!connected.contains(&home));
    }

    let disconnected_status = Status {
        now: 1_700_000_012.0,
        version: "0.4.3".into(),
        extension: ExtensionStatus::default(),
        ..Default::default()
    };
    let disconnected =
        format_diagnostics_with_native_hosts(Some(&disconnected_status), &caps, None, "0.4.3", &[]);
    assert!(disconnected.contains(
        "Extension: connected=false, browsers=[none], version=none, \
         last_seen_secs=0, last_heartbeat_age_secs=never"
    ));
    assert!(disconnected.contains("Native host manifests: none"));
}

#[test]
fn format_diagnostic_report_appends_logs_or_platform_hint() {
    let caps = Capabilities::default();
    let with_logs = format_diagnostic_report(
        None,
        &caps,
        Some(&ClientError::ServiceNotRunning),
        "0.4.0",
        Some("line 1\nline 2\n"),
    );
    assert!(with_logs.contains("Recent service logs:\nline 1\nline 2"));

    let without_logs = format_diagnostic_report(None, &caps, None, "0.4.0", None);
    assert!(without_logs.contains("Recent service logs:\n"));
    assert!(without_logs.contains(platform_log_hint()));

    let blank_logs = format_diagnostic_report(None, &caps, None, "0.4.0", Some("   \n\t "));
    assert!(blank_logs.contains(platform_log_hint()));
}

#[test]
fn tail_log_lines_caps_lines_and_bytes() {
    let lines: Vec<String> = (1..=250).map(|i| format!("entry-{i:03}")).collect();
    let input = lines.join("\r\n");

    let tailed = tail_log_lines(&input, 200, MAX_LOG_BYTES);
    let out_lines: Vec<&str> = tailed.lines().collect();
    assert_eq!(out_lines.len(), 200);
    assert_eq!(out_lines[0], "entry-051");
    assert_eq!(out_lines[199], "entry-250");
    assert!(!tailed.contains('\r'));

    // Byte cap truncates oldest content and preserves newest tail.
    let small = tail_log_lines(&input, 200, 64);
    assert!(small.len() <= 64);
    assert!(small.starts_with("... (truncated)\n"));
    assert!(small.ends_with("entry-250"));
}

#[test]
fn read_log_file_tail_reads_tail_and_handles_missing_file() {
    let tmp = std::env::temp_dir().join(format!(
        "deepwork-diag-test-{}-{}.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));

    let content: String = (1..=300).map(|i| format!("log-line-{i:04}\n")).collect();
    std::fs::write(&tmp, &content).unwrap();

    let tail = read_log_file_tail(&tmp, 10, 4096).unwrap();
    let lines: Vec<&str> = tail.lines().collect();
    assert_eq!(lines.len(), 10);
    assert_eq!(lines[0], "log-line-0291");
    assert_eq!(lines[9], "log-line-0300");

    // Small max_bytes triggers seek path and still produces clean lines.
    let small_tail = read_log_file_tail(&tmp, 200, 128).unwrap();
    assert!(small_tail.len() <= 128);
    assert!(small_tail.ends_with("log-line-0300"));

    let _ = std::fs::remove_file(&tmp);
    assert!(read_log_file_tail(&tmp, 10, 1024).is_err());
}

#[test]
fn run_command_with_timeout_handles_missing_binary() {
    let mut cmd = std::process::Command::new("deepwork-nonexistent-binary-for-test");
    match run_command_with_timeout(&mut cmd, Duration::from_secs(1), 1024) {
        CommandTailOutcome::Failed(msg) => assert!(!msg.is_empty()),
        other => panic!("expected Failed for missing binary, got {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn run_command_with_timeout_handles_output_failure_and_timeout() {
    let mut ok_cmd = std::process::Command::new("sh");
    ok_cmd.args(["-c", "printf 'first\\nsecond\\n'"]);
    assert_eq!(
        run_command_with_timeout(&mut ok_cmd, Duration::from_secs(2), 1024),
        CommandTailOutcome::Output("first\nsecond".into())
    );

    let mut fail_cmd = std::process::Command::new("sh");
    fail_cmd.args(["-c", "echo 'permission denied' >&2; exit 1"]);
    match run_command_with_timeout(&mut fail_cmd, Duration::from_secs(2), 1024) {
        CommandTailOutcome::Failed(msg) => assert!(msg.contains("permission denied"), "got: {msg}"),
        other => panic!("expected Failed, got {other:?}"),
    }

    let mut slow_cmd = std::process::Command::new("sh");
    slow_cmd.args(["-c", "sleep 5"]);
    assert_eq!(
        run_command_with_timeout(&mut slow_cmd, Duration::from_millis(100), 1024),
        CommandTailOutcome::TimedOut
    );
}

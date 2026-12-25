//! Privacy-sanitized diagnostics formatting and bounded service log collection.

#[cfg(any(windows, test))]
use std::path::Path;
#[cfg(any(target_os = "linux", test))]
use std::time::Duration;

use crate::client::{ClientError, OfflineKind};
use crate::native_host::{NativeHostBrowser, detect_native_host_registrations};
use crate::protocol::{BrowserEnforcementState, Capabilities, Status};

/// Maximum number of log lines included in a diagnostic report.
pub const MAX_LOG_LINES: usize = 200;
/// Maximum number of log bytes included in a diagnostic report.
pub const MAX_LOG_BYTES: usize = 64 * 1024;

#[cfg(target_os = "linux")]
const JOURNALCTL_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(target_os = "linux")]
const LINUX_LOG_HINT: &str = "Run `journalctl -u deepwork` (or `sudo journalctl -u deepwork -n 200 --no-pager`) to inspect service logs.";

#[cfg(windows)]
const WINDOWS_LOG_PATH: &str = r"C:\ProgramData\DeepWork\deepwork.log";

#[cfg(windows)]
const WINDOWS_LOG_HINT: &str = r"Inspect `C:\ProgramData\DeepWork\deepwork.log` from an administrator terminal to view service logs.";

#[cfg(not(any(target_os = "linux", windows)))]
const OTHER_LOG_HINT: &str = "Check your system service logs for `deepwork`.";

/// Manual log collection hint for the current platform.
pub fn platform_log_hint() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        LINUX_LOG_HINT
    }
    #[cfg(windows)]
    {
        WINDOWS_LOG_HINT
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        OTHER_LOG_HINT
    }
}

/// Machine-friendly label for a browser policy enforcement state.
pub fn browser_state_label(state: BrowserEnforcementState) -> &'static str {
    match state {
        BrowserEnforcementState::Idle => "idle",
        BrowserEnforcementState::Enforcing => "enforcing",
        BrowserEnforcementState::RestartRequired => "restart_required",
        BrowserEnforcementState::SkippedNonAdmin => "skipped_non_admin",
        BrowserEnforcementState::Error => "error",
        BrowserEnforcementState::Unknown => "unknown",
    }
}

fn offline_kind_label(kind: OfflineKind) -> &'static str {
    match kind {
        OfflineKind::ServiceStopped => "service_stopped",
        OfflineKind::PermissionDenied => "permission_denied",
        OfflineKind::PipeSpoofed => "pipe_spoofed",
        OfflineKind::Other => "unavailable",
    }
}

fn sanitize_single_line(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() > 240 {
        let prefix: String = trimmed.chars().take(240).collect();
        format!("{prefix}…")
    } else {
        trimmed
    }
}

/// Build a privacy-sanitized diagnostic summary for clipboard or report export.
///
/// Intentionally omits `status.blocks` so passwords, block names, and
/// user-configured domain lists are never included.
pub fn format_diagnostics(
    status: Option<&Status>,
    caps: &Capabilities,
    error: Option<&ClientError>,
    app_version: &str,
) -> String {
    let native_hosts = detect_native_host_registrations();
    format_diagnostics_with_native_hosts(status, caps, error, app_version, &native_hosts)
}

pub(crate) fn format_diagnostics_with_native_hosts(
    status: Option<&Status>,
    caps: &Capabilities,
    error: Option<&ClientError>,
    app_version: &str,
    native_hosts: &[NativeHostBrowser],
) -> String {
    let os = if caps.os.is_empty() {
        std::env::consts::OS
    } else {
        caps.os.as_str()
    };
    let service_version = status
        .map(|s| s.version.as_str())
        .filter(|v| !v.is_empty())
        .unwrap_or("unavailable");
    let net = status.map(|s| &s.net);
    let bp = status.map(|s| &s.browser_policies);

    let mut lines = vec![
        "DeepWork diagnostics".to_string(),
        format!("OS: {os}"),
        format!("App version: {app_version}"),
        format!("Service version: {service_version}"),
    ];

    if let Some(err) = error {
        let kind = offline_kind_label(err.offline_kind());
        let detail = sanitize_single_line(&err.to_string());
        lines.push(format!("Connection error: {kind} ({detail})"));
    }

    lines.push(format!(
        "Capabilities: websites={}, website_allowlist={}, browser_policies={}, \
         chromium_policies={}, firefox_policies={}, apps={}, app_allowlist={}, \
         window_titles={}, encrypted_dns={}, https_filter={}, tunnels={}, freeze={}, \
         restart_lock={}, hardcore={}, idle_detection={}, foreground_metering={}",
        caps.websites,
        caps.website_allowlist,
        caps.browser_policies,
        caps.chromium_policies,
        caps.firefox_policies,
        caps.apps,
        caps.app_allowlist,
        caps.window_titles,
        caps.encrypted_dns,
        caps.https_filter,
        caps.tunnels,
        caps.freeze,
        caps.restart_lock,
        caps.hardcore,
        caps.idle_detection,
        caps.foreground_metering,
    ));

    if let Some(net) = net {
        let fw_err = net
            .error
            .as_deref()
            .map(sanitize_single_line)
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "none".to_string());
        lines.push(format!(
            "Firewall: available={}, doh_blocked={}, filtering={}, tunnels_blocked={}, \
             filtered_connections={}, error={fw_err}",
            net.firewall_available,
            net.doh_blocked,
            net.filtering,
            net.tunnels_blocked,
            net.filtered_connections,
        ));
    } else {
        lines.push("Firewall: unavailable".to_string());
    }

    if let Some(bp) = bp {
        let browsers = if bp.browsers.is_empty() {
            "none".to_string()
        } else {
            bp.browsers
                .iter()
                .map(|b| format!("{} ({})", b.name, browser_state_label(b.state)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let bp_err = bp
            .error
            .as_deref()
            .map(sanitize_single_line)
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "none".to_string());
        lines.push(format!("Browser policies: detected=[{browsers}]"));
        lines.push(format!(
            "Browser warnings: firefox_skipped_non_admin={}, firefox_restart_required={}, \
             firefox_restart_to_unblock={}, firefox_exceptions_suppressed={}",
            bp.firefox_skipped_non_admin,
            bp.firefox_restart_required,
            bp.firefox_restart_to_unblock,
            bp.firefox_exceptions_suppressed
        ));
        lines.push(format!(
            "Browser truncations: chromium_blocked={}, chromium_allowed={}, \
             firefox_blocked={}, firefox_allowed={}",
            bp.chromium_blocked_truncated,
            bp.chromium_allowed_truncated,
            bp.firefox_blocked_truncated,
            bp.firefox_allowed_truncated
        ));
        lines.push(format!("Browser policy error: {bp_err}"));
    } else {
        lines.push("Browser policies: unavailable".to_string());
    }

    if let Some(s) = status {
        let ext = &s.extension;
        let ext_browsers = if ext.browsers.is_empty() {
            "none".to_string()
        } else {
            ext.browsers
                .iter()
                .map(|b| sanitize_single_line(b))
                .filter(|b| !b.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let ext_version = ext
            .version
            .as_deref()
            .map(sanitize_single_line)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "none".to_string());
        let heartbeat_age = if ext.last_seen_secs == 0 {
            "never".to_string()
        } else {
            let now_secs = if s.now > 0.0 {
                s.now as u64
            } else {
                crate::now() as u64
            };
            now_secs.saturating_sub(ext.last_seen_secs).to_string()
        };
        lines.push(format!(
            "Extension: connected={}, browsers=[{ext_browsers}], version={ext_version}, \
             last_seen_secs={}, last_heartbeat_age_secs={heartbeat_age}",
            ext.connected, ext.last_seen_secs,
        ));
    } else {
        lines.push("Extension: unavailable".to_string());
    }

    let manifest_summary = if native_hosts.is_empty() {
        "none".to_string()
    } else {
        native_hosts
            .iter()
            .map(|b| b.name())
            .collect::<Vec<_>>()
            .join(", ")
    };
    lines.push(format!("Native host manifests: {manifest_summary}"));

    lines.join("\n")
}

/// Combine the privacy-sanitized diagnostic summary with recent service logs
/// (or a platform-specific manual log hint when logs are unavailable).
pub fn format_diagnostic_report(
    status: Option<&Status>,
    caps: &Capabilities,
    error: Option<&ClientError>,
    app_version: &str,
    recent_logs: Option<&str>,
) -> String {
    let summary = format_diagnostics(status, caps, error, app_version);
    let logs = recent_logs
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(platform_log_hint());
    format!("{summary}\n\nRecent service logs:\n{logs}")
}

/// Keep at most the last `max_lines` lines and `max_bytes` bytes of log text.
pub(crate) fn tail_log_lines(raw: &str, max_lines: usize, max_bytes: usize) -> String {
    if max_lines == 0 || max_bytes == 0 {
        return String::new();
    }
    let normalized = raw.replace('\r', "");
    let all_lines: Vec<&str> = normalized.lines().collect();
    let start = all_lines.len().saturating_sub(max_lines);
    let joined = all_lines[start..].join("\n");
    if joined.len() <= max_bytes {
        return joined;
    }
    const MARKER: &str = "... (truncated)\n";
    let budget = max_bytes.saturating_sub(MARKER.len());
    if budget == 0 {
        return String::new();
    }
    let mut byte_start = joined.len().saturating_sub(budget);
    while byte_start < joined.len() && !joined.is_char_boundary(byte_start) {
        byte_start += 1;
    }
    // Prefer starting at a newline boundary if one is present within the tail.
    let slice = &joined[byte_start..];
    let aligned = slice
        .find('\n')
        .filter(|&pos| pos + 1 < slice.len())
        .map(|pos| &slice[pos + 1..])
        .unwrap_or(slice);
    format!("{MARKER}{aligned}")
}

/// Read the bounded tail of a log file without loading the entire file into memory.
#[cfg(any(windows, test))]
pub(crate) fn read_log_file_tail(
    path: &Path,
    max_lines: usize,
    max_bytes: usize,
) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let read_cap = max_bytes.saturating_add(1024) as u64;
    let seeked = len > read_cap;
    if seeked {
        file.seek(SeekFrom::Start(len - read_cap))?;
    }
    let mut buf = Vec::new();
    file.take(read_cap).read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let body = if seeked {
        text.find('\n').map(|pos| &text[pos + 1..]).unwrap_or(&text)
    } else {
        text.as_ref()
    };
    Ok(tail_log_lines(body, max_lines, max_bytes))
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CommandTailOutcome {
    Output(String),
    TimedOut,
    Failed(String),
}

/// Run a command with a wall-clock timeout and bounded stdout capture.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn run_command_with_timeout(
    cmd: &mut std::process::Command,
    timeout: Duration,
    max_bytes: usize,
) -> CommandTailOutcome {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::Instant;

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return CommandTailOutcome::Failed(e.to_string()),
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let read_cap = max_bytes.saturating_mul(2).max(16 * 1024) as u64;

    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(out) = stdout {
            let _ = out.take(read_cap).read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(err) = stderr {
            let _ = err.take(4096).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return CommandTailOutcome::Failed(e.to_string());
            }
        }
    };

    let out_bytes = stdout_handle.join().unwrap_or_default();
    let err_bytes = stderr_handle.join().unwrap_or_default();

    let Some(status) = status else {
        return CommandTailOutcome::TimedOut;
    };

    if !status.success() {
        let err_msg = sanitize_single_line(&String::from_utf8_lossy(&err_bytes));
        let detail = if err_msg.is_empty() {
            format!("exited with status {status}")
        } else {
            err_msg
        };
        return CommandTailOutcome::Failed(detail);
    }

    let text = String::from_utf8_lossy(&out_bytes);
    CommandTailOutcome::Output(tail_log_lines(&text, MAX_LOG_LINES, max_bytes))
}

/// Collect a bounded tail of recent DeepWork service logs, returning a
/// plain-text fallback hint when logs cannot be read.
pub fn collect_recent_logs() -> String {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = std::process::Command::new("journalctl");
        cmd.args(["-u", "deepwork", "-n", "200", "--no-pager"]);
        match run_command_with_timeout(&mut cmd, JOURNALCTL_TIMEOUT, MAX_LOG_BYTES) {
            CommandTailOutcome::Output(logs)
                if !logs.trim().is_empty() && logs.trim() != "-- No entries --" =>
            {
                logs
            }
            CommandTailOutcome::Output(_) => {
                format!(
                    "No service logs were returned (missing journal permissions or empty log).\n{LINUX_LOG_HINT}"
                )
            }
            CommandTailOutcome::TimedOut => {
                format!("Timed out reading service logs via journalctl.\n{LINUX_LOG_HINT}")
            }
            CommandTailOutcome::Failed(reason) => {
                format!(
                    "Could not collect service logs automatically ({reason}).\n{LINUX_LOG_HINT}"
                )
            }
        }
    }

    #[cfg(windows)]
    {
        match read_log_file_tail(Path::new(WINDOWS_LOG_PATH), MAX_LOG_LINES, MAX_LOG_BYTES) {
            Ok(logs) if !logs.trim().is_empty() => logs,
            Ok(_) => format!("Service log file is empty.\n{WINDOWS_LOG_HINT}"),
            Err(e) => {
                let reason = sanitize_single_line(&e.to_string());
                format!("Could not read service log file ({reason}).\n{WINDOWS_LOG_HINT}")
            }
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    {
        OTHER_LOG_HINT.to_string()
    }
}

#[cfg(test)]
mod tests;

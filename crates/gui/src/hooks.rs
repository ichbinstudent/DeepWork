//! Unprivileged user-session hook runner for focus block and break transitions.
//!
//! Commands run under the current user account on a bounded background worker
//! pool with per-hook timeouts so slow or hung scripts never freeze the GTK UI
//! or stall daemon event polling.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use deepwork_core::protocol::Event;

use crate::prefs::{self, HooksPrefs};

/// Lifecycle hook event kinds configurable in the GUI.
pub const HOOK_EVENTS: &[(&str, &str)] = &[
    ("block_started", "On block start"),
    ("block_ended", "On block end"),
    ("break_started", "On break start"),
    ("break_ended", "On break end"),
];

/// Map a raw hook event key (e.g. `"block_started"`) to its human-readable title.
pub fn hook_event_title(kind: &str) -> &'static str {
    HOOK_EVENTS
        .iter()
        .find(|&&(k, _)| k == kind)
        .map_or("Automation hook", |&(_, title)| title)
}

const HOOK_WORKERS: usize = 4;
const MAX_PENDING_HOOKS: usize = 64;
const MAX_PENDING_FAILURES: usize = 32;
const MAX_CAPTURED_BYTES: usize = 16 * 1024;
const MAX_SUMMARY_PREVIEW_CHARS: usize = 200;
const POLL_INTERVAL: Duration = Duration::from_millis(15);

/// Default minimum interval between desktop notifications for the same hook event kind.
pub const HOOK_FAILURE_THROTTLE_INTERVAL: Duration = Duration::from_secs(30);

/// Environment variables injected into every spawned hook process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEnv {
    pub event: String,
    pub seq: u64,
    pub ts: String,
    pub block_id: String,
    pub block_name: String,
}

impl HookEnv {
    pub fn from_event(ev: &Event) -> Self {
        Self {
            event: ev.kind.clone(),
            seq: ev.seq,
            ts: ev.ts.to_string(),
            block_id: ev.block_id.clone().unwrap_or_default(),
            block_name: ev.block_name.clone().unwrap_or_default(),
        }
    }

    pub fn for_test(kind: &str, block_id: Option<&str>, block_name: Option<&str>) -> Self {
        Self {
            event: kind.to_string(),
            seq: 0,
            ts: deepwork_core::now().to_string(),
            block_id: block_id.unwrap_or("test-block").to_string(),
            block_name: block_name.unwrap_or("Test Block").to_string(),
        }
    }
}

fn preview_output(raw: &str, max_chars: usize) -> Option<String> {
    let mut normalized = String::new();
    for word in raw.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    if normalized.is_empty() {
        return None;
    }
    if normalized.chars().count() <= max_chars {
        return Some(normalized);
    }
    let truncated: String = normalized.chars().take(max_chars).collect();
    Some(format!("{}…", truncated.trim_end()))
}

/// Result of running a single hook command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRunResult {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub error: Option<String>,
}

impl HookRunResult {
    pub fn is_success(&self) -> bool {
        !self.timed_out && self.error.is_none() && self.exit_code == Some(0)
    }

    pub fn format_summary(&self, timeout_secs: u32) -> String {
        if let Some(err) = &self.error {
            return format!("Failed to run hook: {err}");
        }
        let stdout = preview_output(&self.stdout, MAX_SUMMARY_PREVIEW_CHARS);
        let stderr = preview_output(&self.stderr, MAX_SUMMARY_PREVIEW_CHARS);
        let base = if self.timed_out {
            if stdout.is_none() && stderr.is_none() {
                return format!("Timed out after {timeout_secs}s and was terminated.");
            }
            format!("Timed out after {timeout_secs}s")
        } else {
            match self.exit_code {
                Some(code) => format!("Exited with status {code}"),
                None => "Terminated by signal".to_string(),
            }
        };

        let mut summary = base;
        if let Some(out) = stdout {
            summary.push_str(" — stdout: ");
            summary.push_str(&out);
        }
        if let Some(err) = stderr {
            summary.push_str(" — stderr: ");
            summary.push_str(&err);
        }
        summary
    }
}

/// Failure report emitted by [`HookRunner`] when a live hook fails, times out,
/// or is dropped due to a full queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFailure {
    pub event: String,
    pub title: String,
    pub summary: String,
}

/// Per-event rate limiter for live hook failure notifications.
pub struct HookFailureThrottle {
    min_interval: Duration,
    last_sent: HashMap<String, Instant>,
}

impl HookFailureThrottle {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_sent: HashMap::new(),
        }
    }

    pub fn allow(&mut self, event: &str) -> bool {
        self.allow_at(event, Instant::now())
    }

    pub fn allow_at(&mut self, event: &str, now: Instant) -> bool {
        if let Some(&prev) = self.last_sent.get(event)
            && now.saturating_duration_since(prev) < self.min_interval
        {
            return false;
        }
        self.last_sent.insert(event.to_string(), now);
        true
    }
}

struct HookJob {
    command: String,
    env: HookEnv,
    timeout: Duration,
    on_done: Option<Box<dyn FnOnce(HookRunResult) + Send + 'static>>,
}

/// Bounded background worker pool for executing user-session lifecycle hooks.
#[derive(Clone)]
pub struct HookRunner {
    tx: async_channel::Sender<HookJob>,
    failure_tx: async_channel::Sender<HookFailure>,
}

impl HookRunner {
    pub fn new() -> (Self, async_channel::Receiver<HookFailure>) {
        Self::with_capacity(HOOK_WORKERS, MAX_PENDING_HOOKS)
    }

    fn with_capacity(
        workers: usize,
        queue_capacity: usize,
    ) -> (Self, async_channel::Receiver<HookFailure>) {
        let (tx, rx) = async_channel::bounded::<HookJob>(queue_capacity.max(1));
        let (failure_tx, failure_rx) = async_channel::bounded::<HookFailure>(MAX_PENDING_FAILURES);
        for _ in 0..workers.max(1) {
            let rx = rx.clone();
            let failure_tx = failure_tx.clone();
            std::thread::spawn(move || {
                while let Ok(job) = rx.recv_blocking() {
                    let result = run_hook_command(&job.command, &job.env, job.timeout);
                    if let Some(on_done) = job.on_done {
                        on_done(result);
                    } else if !result.is_success() {
                        let summary = result.format_summary(job.timeout.as_secs().max(1) as u32);
                        eprintln!("deepwork: hook for {} failed: {}", job.env.event, summary);
                        let _ = failure_tx.try_send(HookFailure {
                            title: hook_event_title(&job.env.event).to_string(),
                            event: job.env.event,
                            summary,
                        });
                    }
                }
            });
        }
        (Self { tx, failure_tx }, failure_rx)
    }

    /// Dispatch matching global and per-block hooks from the user's `settings.json`.
    pub fn dispatch_events(&self, events: &[Event]) {
        if events.is_empty() {
            return;
        }
        let hooks = prefs::load_hooks();
        self.dispatch_events_with_prefs(events, &hooks);
    }

    /// Dispatch matching global and per-block hooks using an explicit [`HooksPrefs`].
    pub fn dispatch_events_with_prefs(&self, events: &[Event], hooks: &HooksPrefs) {
        let timeout = Duration::from_secs(hooks.effective_timeout_secs() as u64);
        for ev in events {
            let commands = matching_commands(ev, hooks);
            if commands.is_empty() {
                continue;
            }
            let env = HookEnv::from_event(ev);
            for command in commands {
                self.enqueue(HookJob {
                    command,
                    env: env.clone(),
                    timeout,
                    on_done: None,
                });
            }
        }
    }

    fn enqueue(&self, job: HookJob) {
        if let Err(err) = self.tx.try_send(job) {
            let dropped = err.into_inner();
            eprintln!(
                "deepwork: hook queue full; skipping hook execution for {}",
                dropped.env.event
            );
            if dropped.on_done.is_none() {
                let _ = self.failure_tx.try_send(HookFailure {
                    title: hook_event_title(&dropped.env.event).to_string(),
                    event: dropped.env.event,
                    summary: "Hook queue is full; skipped running hook.".to_string(),
                });
            }
        }
    }
}

/// Collect global and per-block hook commands matching `ev`, in execution order
/// (global first, then per-block).
pub fn matching_commands(ev: &Event, hooks: &HooksPrefs) -> Vec<String> {
    let mut cmds = Vec::new();
    if let Some(cmd) = hooks.global.command_for(&ev.kind) {
        cmds.push(cmd.to_string());
    }
    if let Some(block_id) = ev.block_id.as_deref()
        && let Some(block_hooks) = hooks.blocks.get(block_id)
        && let Some(cmd) = block_hooks.command_for(&ev.kind)
    {
        cmds.push(cmd.to_string());
    }
    cmds
}

fn spawn_bounded_reader(mut reader: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if captured.len() < MAX_CAPTURED_BYTES {
                        let take = n.min(MAX_CAPTURED_BYTES - captured.len());
                        captured.extend_from_slice(&buf[..take]);
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(String::from_utf8_lossy(&captured).into_owned());
    });
    rx
}

/// Run a single user hook command in the current unprivileged user session with
/// `DEEPWORK_*` environment variables and strict timeout enforcement.
pub fn run_hook_command(command: &str, env: &HookEnv, timeout: Duration) -> HookRunResult {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return HookRunResult {
            exit_code: None,
            timed_out: false,
            stdout: String::new(),
            stderr: String::new(),
            error: Some("Hook command is empty.".into()),
        };
    }

    let mut cmd = build_shell_command(trimmed);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("DEEPWORK_EVENT", &env.event)
        .env("DEEPWORK_EVENT_SEQ", env.seq.to_string())
        .env("DEEPWORK_EVENT_TS", &env.ts)
        .env("DEEPWORK_BLOCK_ID", &env.block_id)
        .env("DEEPWORK_BLOCK_NAME", &env.block_name);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return HookRunResult {
                exit_code: None,
                timed_out: false,
                stdout: String::new(),
                stderr: String::new(),
                error: Some(e.to_string()),
            };
        }
    };

    // Drain stdout and stderr concurrently so large output never deadlocks on full pipes.
    let stdout_rx = child.stdout.take().map(spawn_bounded_reader);
    let stderr_rx = child.stderr.take().map(spawn_bounded_reader);

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = stdout_rx
                    .and_then(|rx| rx.recv_timeout(Duration::from_millis(250)).ok())
                    .unwrap_or_default();
                let stderr = stderr_rx
                    .and_then(|rx| rx.recv_timeout(Duration::from_millis(250)).ok())
                    .unwrap_or_default();
                return HookRunResult {
                    exit_code: status.code(),
                    timed_out: false,
                    stdout,
                    stderr,
                    error: None,
                };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let stdout = stdout_rx
                        .and_then(|rx| rx.recv_timeout(Duration::from_millis(50)).ok())
                        .unwrap_or_default();
                    let stderr = stderr_rx
                        .and_then(|rx| rx.recv_timeout(Duration::from_millis(50)).ok())
                        .unwrap_or_default();
                    return HookRunResult {
                        exit_code: None,
                        timed_out: true,
                        stdout,
                        stderr,
                        error: None,
                    };
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return HookRunResult {
                    exit_code: None,
                    timed_out: false,
                    stdout: String::new(),
                    stderr: String::new(),
                    error: Some(e.to_string()),
                };
            }
        }
    }
}

#[cfg(unix)]
fn build_shell_command(command: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command);
    cmd
}

#[cfg(windows)]
fn build_shell_command(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new("cmd");
    // cmd.exe doesn't know the \" that `args` would turn quotes into. With /S
    // it takes off the outer quotes and runs the rest exactly as written.
    cmd.raw_arg(format!("/S /C \"{command}\""))
        .creation_flags(CREATE_NO_WINDOW);
    #[cfg(target_arch = "aarch64")]
    crate::platform::windows::gpu::keep_from(&mut cmd);
    cmd
}

#[cfg(test)]
mod tests;

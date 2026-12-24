use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use deepwork_core::protocol::Event;

use crate::prefs::{HookSet, HooksPrefs};

use super::{
    HOOK_EVENTS, HookEnv, HookFailureThrottle, HookJob, HookRunResult, HookRunner,
    hook_event_title, matching_commands, run_hook_command,
};

fn sample_event(kind: &str, block_id: Option<&str>, block_name: Option<&str>) -> Event {
    Event {
        seq: 42,
        ts: 1_800_000_123.5,
        kind: kind.into(),
        title: "Focus is on".into(),
        body: "Time to focus.".into(),
        block_id: block_id.map(str::to_string),
        block_name: block_name.map(str::to_string),
    }
}

#[test]
fn matching_commands_collects_global_then_per_block() {
    let hooks = HooksPrefs {
        timeout_secs: 30,
        global: HookSet {
            block_started: "echo global-start".into(),
            block_ended: String::new(),
            break_started: "echo global-break".into(),
            break_ended: String::new(),
        },
        blocks: BTreeMap::from([(
            "b-work".into(),
            HookSet {
                block_started: "echo block-start".into(),
                block_ended: "echo block-end".into(),
                break_started: String::new(),
                break_ended: String::new(),
            },
        )]),
    };

    let ev_start = sample_event("block_started", Some("b-work"), Some("Deep Work"));
    assert_eq!(
        matching_commands(&ev_start, &hooks),
        vec!["echo global-start", "echo block-start"]
    );

    let ev_other_block = sample_event("block_started", Some("b-other"), Some("Other"));
    assert_eq!(
        matching_commands(&ev_other_block, &hooks),
        vec!["echo global-start"]
    );

    let ev_end = sample_event("block_ended", Some("b-work"), Some("Deep Work"));
    assert_eq!(matching_commands(&ev_end, &hooks), vec!["echo block-end"]);

    let ev_unrelated = sample_event("app_blocked", Some("b-work"), Some("Deep Work"));
    assert!(matching_commands(&ev_unrelated, &hooks).is_empty());
}

#[test]
fn run_hook_command_injects_all_five_env_vars_and_captures_stderr() {
    let ev = sample_event("block_started", Some("b-42"), Some("Deep Focus"));
    let env = HookEnv::from_event(&ev);

    #[cfg(unix)]
    let cmd = r#"printf '%s|%s|%s|%s|%s' "$DEEPWORK_EVENT" "$DEEPWORK_EVENT_SEQ" "$DEEPWORK_EVENT_TS" "$DEEPWORK_BLOCK_ID" "$DEEPWORK_BLOCK_NAME" >&2"#;
    #[cfg(windows)]
    let cmd = r#"echo %DEEPWORK_EVENT%^|%DEEPWORK_EVENT_SEQ%^|%DEEPWORK_EVENT_TS%^|%DEEPWORK_BLOCK_ID%^|%DEEPWORK_BLOCK_NAME% 1>&2"#;

    let res = run_hook_command(cmd, &env, Duration::from_secs(5));
    assert!(res.is_success(), "expected success, got: {res:?}");
    assert_eq!(res.exit_code, Some(0));
    assert!(!res.timed_out);
    assert_eq!(
        res.stderr.trim(),
        "block_started|42|1800000123.5|b-42|Deep Focus"
    );
}

#[test]
fn run_hook_command_reports_nonzero_exit_and_stderr() {
    let env = HookEnv::for_test("block_ended", Some("b-1"), Some("Work"));

    #[cfg(unix)]
    let cmd = "echo 'boom failure' >&2; exit 7";
    #[cfg(windows)]
    let cmd = "echo boom failure 1>&2 & exit /b 7";

    let res = run_hook_command(cmd, &env, Duration::from_secs(5));
    assert!(!res.is_success());
    assert!(!res.timed_out);
    assert_eq!(res.exit_code, Some(7));
    assert!(res.stderr.contains("boom failure"));
    let summary = res.format_summary(5);
    assert!(summary.contains("7"));
    assert!(summary.contains("boom failure"));
}

#[test]
fn run_hook_command_enforces_timeout_cleanly_without_blocking_pool() {
    let (runner, _failures) = HookRunner::with_capacity(2, 8);
    let env = HookEnv::for_test("block_started", Some("b-slow"), Some("Slow"));

    #[cfg(unix)]
    let slow_cmd = "sleep 10";
    #[cfg(windows)]
    let slow_cmd = "ping -n 11 127.0.0.1 >nul";

    #[cfg(unix)]
    let fast_cmd = "echo fast-ok >&2";
    #[cfg(windows)]
    let fast_cmd = "echo fast-ok 1>&2";

    let (slow_tx, slow_rx) = mpsc::channel();
    let (fast_tx, fast_rx) = mpsc::channel();

    let started = Instant::now();
    runner.enqueue(HookJob {
        command: slow_cmd.into(),
        env: env.clone(),
        timeout: Duration::from_millis(150),
        on_done: Some(Box::new(move |r| {
            let _ = slow_tx.send(r);
        })),
    });
    runner.enqueue(HookJob {
        command: fast_cmd.into(),
        env,
        timeout: Duration::from_secs(5),
        on_done: Some(Box::new(move |r| {
            let _ = fast_tx.send(r);
        })),
    });

    // Fast hook finishes promptly on the pool without being blocked by the slow hook.
    let fast_res = fast_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("fast hook should complete");
    assert!(fast_res.is_success());
    assert!(fast_res.stderr.contains("fast-ok"));

    // Slow hook is terminated cleanly near the timeout deadline.
    let slow_res = slow_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("slow hook should time out");
    assert!(slow_res.timed_out, "expected timeout, got: {slow_res:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "timed-out hook should not wait for full 10s sleep"
    );
}

#[test]
fn run_hook_command_keeps_quoted_paths_intact() {
    let dir = std::env::temp_dir().join(format!("deepwork hook {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("out put.txt");
    #[cfg(unix)]
    let command = format!("echo \"$DEEPWORK_EVENT\" > \"{}\"", file.display());
    #[cfg(windows)]
    let command = format!("echo %DEEPWORK_EVENT%> \"{}\"", file.display());
    let env = HookEnv::from_event(&sample_event("block_started", None, None));
    let res = run_hook_command(&command, &env, Duration::from_secs(5));
    let written = std::fs::read_to_string(&file);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(res.is_success(), "{res:?}");
    assert_eq!(written.unwrap().trim(), "block_started");
}

#[test]
fn run_hook_command_captures_stdout_and_includes_it_in_summary() {
    let env = HookEnv::for_test("block_started", Some("b-1"), Some("Focus"));

    #[cfg(unix)]
    let cmd = "printf 'hello from stdout\\n'; printf 'note on stderr\\n' >&2";
    #[cfg(windows)]
    let cmd = "echo hello from stdout & echo note on stderr 1>&2";

    let res = run_hook_command(cmd, &env, Duration::from_secs(5));
    assert!(res.is_success(), "expected success, got: {res:?}");
    assert!(res.stdout.contains("hello from stdout"));
    assert!(res.stderr.contains("note on stderr"));

    let summary = res.format_summary(5);
    assert!(summary.contains("Exited with status 0"), "{summary}");
    assert!(summary.contains("stdout: hello from stdout"), "{summary}");
    assert!(summary.contains("stderr: note on stderr"), "{summary}");
}

#[test]
fn format_summary_truncates_long_stdout_and_stderr_cleanly() {
    let long_out = "a".repeat(350);
    let long_err = "b".repeat(350);
    let res = HookRunResult {
        exit_code: Some(1),
        timed_out: false,
        stdout: long_out,
        stderr: long_err,
        error: None,
    };
    let summary = res.format_summary(30);
    assert!(summary.contains("Exited with status 1"));
    assert!(summary.contains("stdout: "));
    assert!(summary.contains("stderr: "));
    assert!(summary.contains('…'));
    assert!(
        summary.chars().count() < 500,
        "summary should be bounded for inline banners and notifications: len={}",
        summary.chars().count()
    );
}

#[test]
fn hook_event_title_maps_all_known_events_without_raw_keys() {
    for &(kind, title) in HOOK_EVENTS {
        assert_eq!(hook_event_title(kind), title);
        assert!(!title.contains('_'));
    }
    assert_eq!(hook_event_title("unknown_event"), "Automation hook");
}

#[test]
fn hook_runner_reports_live_failures_and_timeouts() {
    let (runner, failures) = HookRunner::with_capacity(2, 8);

    #[cfg(unix)]
    let fail_cmd = "echo 'bad out'; echo 'bad err' >&2; exit 3";
    #[cfg(windows)]
    let fail_cmd = "echo bad out & echo bad err 1>&2 & exit /b 3";

    #[cfg(unix)]
    let slow_cmd = "sleep 10";
    #[cfg(windows)]
    let slow_cmd = "ping -n 11 127.0.0.1 >nul";

    runner.enqueue(HookJob {
        command: fail_cmd.into(),
        env: HookEnv::from_event(&sample_event("block_started", Some("b-1"), Some("Work"))),
        timeout: Duration::from_secs(5),
        on_done: None,
    });
    runner.enqueue(HookJob {
        command: slow_cmd.into(),
        env: HookEnv::from_event(&sample_event("break_ended", Some("b-1"), Some("Work"))),
        timeout: Duration::from_millis(150),
        on_done: None,
    });

    let mut received = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while received.len() < 2 && Instant::now() < deadline {
        if let Ok(f) = failures.try_recv() {
            received.push(f);
        } else {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    assert_eq!(received.len(), 2, "expected 2 failures, got: {received:?}");

    let exit_fail = received
        .iter()
        .find(|f| f.event == "block_started")
        .expect("block_started failure");
    assert_eq!(exit_fail.title, "On block start");
    assert!(exit_fail.summary.contains("Exited with status 3"));
    assert!(exit_fail.summary.contains("bad out"));
    assert!(exit_fail.summary.contains("bad err"));

    let timeout_fail = received
        .iter()
        .find(|f| f.event == "break_ended")
        .expect("break_ended timeout failure");
    assert_eq!(timeout_fail.title, "On break end");
    assert!(timeout_fail.summary.contains("Timed out"));
}

#[test]
fn hook_runner_reports_queue_full_drops_for_live_hooks() {
    let (runner, failures) = HookRunner::with_capacity(1, 1);

    #[cfg(unix)]
    let slow_cmd = "sleep 2";
    #[cfg(windows)]
    let slow_cmd = "ping -n 3 127.0.0.1 >nul";

    let env = HookEnv::from_event(&sample_event("block_ended", Some("b-1"), Some("Work")));
    // Enqueue enough live jobs to occupy the single worker, fill the 1-slot queue,
    // and force at least one immediate queue-full drop.
    for _ in 0..6 {
        runner.enqueue(HookJob {
            command: slow_cmd.into(),
            env: env.clone(),
            timeout: Duration::from_millis(200),
            on_done: None,
        });
    }

    let mut saw_drop = false;
    while let Ok(f) = failures.try_recv() {
        if f.summary.contains("queue is full") {
            assert_eq!(f.event, "block_ended");
            assert_eq!(f.title, "On block end");
            saw_drop = true;
            break;
        }
    }
    assert!(saw_drop, "expected a queue-full drop HookFailure");
}

#[test]
fn hook_failure_throttle_rate_limits_per_event_kind() {
    let mut throttle = HookFailureThrottle::new(Duration::from_secs(30));
    let t0 = Instant::now();

    assert!(throttle.allow_at("block_started", t0));
    assert!(!throttle.allow_at("block_started", t0 + Duration::from_secs(10)));
    // Different event kind is not blocked by block_started's cooldown.
    assert!(throttle.allow_at("break_started", t0 + Duration::from_secs(10)));
    // Once min_interval elapses, block_started is allowed again.
    assert!(throttle.allow_at("block_started", t0 + Duration::from_secs(30)));
}

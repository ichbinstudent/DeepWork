use deepwork_core::Held;
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Cursor};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deepwork_core::model::MAX_WINDOW_TITLES;

use super::*;

#[derive(Default)]
struct MockControl {
    terminated: AtomicBool,
    on_terminate: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl MockControl {
    fn with_on_terminate(f: impl FnOnce() + Send + 'static) -> Arc<Self> {
        Arc::new(Self {
            terminated: AtomicBool::new(false),
            on_terminate: Mutex::new(Some(Box::new(f))),
        })
    }

    fn was_terminated(&self) -> bool {
        self.terminated.load(Ordering::SeqCst)
    }
}

impl HelperControl for MockControl {
    fn terminate(&self) {
        self.terminated.store(true, Ordering::SeqCst);
        if let Some(cb) = self.on_terminate.lock().held().take() {
            cb();
        }
    }
}

/// Wait until a condition becomes true, polling briefly with a bounded timeout.
fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

#[test]
fn protocol_round_trip_activity_and_close_titles() {
    let (helper_in_rx, mut parent_in_tx) = std::io::pipe().unwrap();
    let (parent_out_rx, helper_out_tx) = std::io::pipe().unwrap();

    let helper = std::thread::spawn(move || {
        run_session_guard_loop(
            BufReader::new(helper_in_rx),
            helper_out_tx,
            || SessionActivityReport {
                foreground_pid: Some(4242),
                foreground_title: Some("Editor".into()),
                idle_ms: Some(1500),
                locked: false,
            },
            |rules| {
                rules
                    .iter()
                    .map(|(pat, blk)| WindowClose {
                        title: format!("Window matching {pat}"),
                        rule: pat.clone(),
                        block: blk.clone(),
                    })
                    .collect()
            },
        )
    });

    let mut parent_out = BufReader::new(parent_out_rx);

    let req1 = serde_json::to_string(&GuardRequest::QueryActivity).unwrap();
    write_bounded_line(&mut parent_in_tx, &req1, MAX_REQUEST_LINE_BYTES).unwrap();
    let line1 = read_bounded_line(&mut parent_out, MAX_RESPONSE_LINE_BYTES)
        .unwrap()
        .unwrap();
    let resp1: GuardResponse = serde_json::from_str(&line1).unwrap();
    assert_eq!(
        resp1,
        GuardResponse::Activity {
            report: SessionActivityReport {
                foreground_pid: Some(4242),
                foreground_title: Some("Editor".into()),
                idle_ms: Some(1500),
                locked: false,
            }
        }
    );

    let req2 = serde_json::to_string(&GuardRequest::CloseTitles {
        rules: vec![("YouTube".into(), "Focus".into())],
    })
    .unwrap();
    write_bounded_line(&mut parent_in_tx, &req2, MAX_REQUEST_LINE_BYTES).unwrap();
    let line2 = read_bounded_line(&mut parent_out, MAX_RESPONSE_LINE_BYTES)
        .unwrap()
        .unwrap();
    let resp2: GuardResponse = serde_json::from_str(&line2).unwrap();
    assert_eq!(
        resp2,
        GuardResponse::ClosedTitles {
            closed: vec![WireWindowClose {
                title: "Window matching YouTube".into(),
                rule: "YouTube".into(),
                block: "Focus".into(),
            }]
        }
    );

    // Dropping stdin closes the pipe; helper must exit cleanly on EOF.
    drop(parent_in_tx);
    helper.join().unwrap().unwrap();
}

#[test]
fn handles_max_window_titles_500_rules_over_pipe() {
    // Construct MAX_WINDOW_TITLES (500) realistic rules whose JSON is large
    // enough that hex-encoding on a Windows command line would exceed the
    // 32,767-character CreateProcessW limit.
    let rules: Vec<(String, String)> = (0..MAX_WINDOW_TITLES)
        .map(|i| {
            (
                format!("distracting-site-pattern-{i:04}-example-subdomain"),
                format!("Focus Block {i:04}"),
            )
        })
        .collect();
    let raw_json_len = serde_json::to_string(&rules).unwrap().len();
    assert!(raw_json_len * 2 > 32_767, "{}", raw_json_len * 2);

    let (helper_in_rx, mut parent_in_tx) = std::io::pipe().unwrap();
    let (parent_out_rx, helper_out_tx) = std::io::pipe().unwrap();

    let seen_count = Arc::new(AtomicUsize::new(0));
    let seen_clone = seen_count.clone();

    let helper = std::thread::spawn(move || {
        run_session_guard_loop(
            BufReader::new(helper_in_rx),
            helper_out_tx,
            SessionActivityReport::default,
            move |received| {
                seen_clone.store(received.len(), Ordering::SeqCst);
                vec![WindowClose {
                    title: "Matched Title".into(),
                    rule: received[0].0.clone(),
                    block: received[0].1.clone(),
                }]
            },
        )
    });

    let req = serde_json::to_string(&GuardRequest::CloseTitles {
        rules: rules.clone(),
    })
    .unwrap();
    write_bounded_line(&mut parent_in_tx, &req, MAX_REQUEST_LINE_BYTES).unwrap();

    let mut parent_out = BufReader::new(parent_out_rx);
    let resp_line = read_bounded_line(&mut parent_out, MAX_RESPONSE_LINE_BYTES)
        .unwrap()
        .unwrap();
    let resp: GuardResponse = serde_json::from_str(&resp_line).unwrap();
    assert_eq!(seen_count.load(Ordering::SeqCst), MAX_WINDOW_TITLES);
    assert_eq!(
        resp,
        GuardResponse::ClosedTitles {
            closed: vec![WireWindowClose {
                title: "Matched Title".into(),
                rule: rules[0].0.clone(),
                block: rules[0].1.clone(),
            }]
        }
    );

    drop(parent_in_tx);
    helper.join().unwrap().unwrap();
}

#[test]
fn bounded_line_reader_and_writer_reject_oversized_payloads() {
    let mut reader = Cursor::new(b"hello\r\nworld\n".to_vec());
    assert_eq!(
        read_bounded_line(&mut reader, 16).unwrap().as_deref(),
        Some("hello")
    );
    assert_eq!(
        read_bounded_line(&mut reader, 16).unwrap().as_deref(),
        Some("world")
    );
    assert_eq!(read_bounded_line(&mut reader, 16).unwrap(), None);

    let mut oversized = Cursor::new(vec![b'a'; 64]);
    let err = read_bounded_line(&mut oversized, 16).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);

    let mut out = Vec::new();
    let err = write_bounded_line(&mut out, "1234567890", 8).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert!(out.is_empty());
}

struct MockBackend {
    current_session: Option<u32>,
    active_sessions: Arc<Mutex<Result<Vec<u32>, String>>>,
    reports: Arc<Mutex<HashMap<u32, SessionActivityReport>>>,
    spawn_count: Arc<AtomicUsize>,
    local_activity_calls: Arc<AtomicUsize>,
    local_close_calls: Arc<AtomicUsize>,
    fallback_close_calls: Arc<AtomicUsize>,
    exited_helpers: Arc<AtomicUsize>,
    fail_next_spawns: Arc<Mutex<usize>>,
    hang_next_spawn: Arc<AtomicBool>,
    controls: Arc<Mutex<Vec<Arc<MockControl>>>>,
    /// Optional handles to forcibly break a helper's stdout pipe (simulating crash).
    helper_killers: Arc<Mutex<HashMap<u32, Arc<AtomicBool>>>>,
}

impl MockBackend {
    fn new(sessions: Vec<u32>) -> Self {
        Self {
            current_session: None,
            active_sessions: Arc::new(Mutex::new(Ok(sessions))),
            reports: Arc::new(Mutex::new(HashMap::new())),
            spawn_count: Arc::new(AtomicUsize::new(0)),
            local_activity_calls: Arc::new(AtomicUsize::new(0)),
            local_close_calls: Arc::new(AtomicUsize::new(0)),
            fallback_close_calls: Arc::new(AtomicUsize::new(0)),
            exited_helpers: Arc::new(AtomicUsize::new(0)),
            fail_next_spawns: Arc::new(Mutex::new(0)),
            hang_next_spawn: Arc::new(AtomicBool::new(false)),
            controls: Arc::new(Mutex::new(Vec::new())),
            helper_killers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn set_report(&self, session: u32, report: SessionActivityReport) {
        self.reports.lock().held().insert(session, report);
    }
}

impl SessionGuardBackend for MockBackend {
    fn current_session_id(&self) -> Option<u32> {
        self.current_session
    }

    fn active_user_sessions(&self) -> Result<Vec<u32>, String> {
        self.active_sessions.lock().held().clone()
    }

    fn query_activity_local(&self) -> SessionActivityReport {
        self.local_activity_calls.fetch_add(1, Ordering::SeqCst);
        self.reports
            .lock()
            .held()
            .get(&self.current_session.unwrap_or(0))
            .cloned()
            .unwrap_or_default()
    }

    fn close_titles_local(&self, rules: &[(String, String)]) -> Vec<WindowClose> {
        self.local_close_calls.fetch_add(1, Ordering::SeqCst);
        rules
            .iter()
            .map(|(pat, blk)| WindowClose {
                title: format!("local-{pat}"),
                rule: pat.clone(),
                block: blk.clone(),
            })
            .collect()
    }

    fn spawn_helper(&self, session_id: u32) -> Result<SpawnedHelper, String> {
        self.spawn_count.fetch_add(1, Ordering::SeqCst);
        {
            let mut remaining = self.fail_next_spawns.lock().held();
            if *remaining > 0 {
                *remaining -= 1;
                return Err("simulated spawn failure".into());
            }
        }

        let (helper_in_rx, parent_in_tx) = std::io::pipe().map_err(|e| e.to_string())?;
        let (parent_out_rx, helper_out_tx) = std::io::pipe().map_err(|e| e.to_string())?;

        if self.hang_next_spawn.swap(false, Ordering::SeqCst) {
            // Simulate a hung user desktop: hold stdout open until `terminate()`
            // drops the write end, which unblocks the worker thread cleanly.
            let held_out = Arc::new(Mutex::new(Some(helper_out_tx)));
            let held_in = Arc::new(Mutex::new(Some(helper_in_rx)));
            let out_drop = held_out.clone();
            let in_drop = held_in.clone();
            let control = MockControl::with_on_terminate(move || {
                drop(out_drop.lock().held().take());
                drop(in_drop.lock().held().take());
            });
            self.controls.lock().held().push(control.clone());
            return Ok(SpawnedHelper {
                stdin: Box::new(parent_in_tx),
                stdout: Box::new(BufReader::new(parent_out_rx)),
                control,
            });
        }

        let reports = self.reports.clone();
        let exited = self.exited_helpers.clone();
        let kill_flag = Arc::new(AtomicBool::new(false));
        self.helper_killers
            .lock()
            .held()
            .insert(session_id, kill_flag.clone());

        let control = Arc::new(MockControl::default());
        self.controls.lock().held().push(control.clone());

        std::thread::spawn(move || {
            let mut reader = BufReader::new(helper_in_rx);
            let mut writer = helper_out_tx;
            while let Ok(Some(line)) = read_bounded_line(&mut reader, MAX_REQUEST_LINE_BYTES) {
                if kill_flag.load(Ordering::SeqCst) {
                    // Simulate helper crash mid-flight without responding.
                    break;
                }
                let Ok(req) = serde_json::from_str::<GuardRequest>(&line) else {
                    break;
                };
                let resp = match req {
                    GuardRequest::QueryActivity => GuardResponse::Activity {
                        report: reports
                            .lock()
                            .held()
                            .get(&session_id)
                            .cloned()
                            .unwrap_or_default(),
                    },
                    GuardRequest::CloseTitles { rules } => GuardResponse::ClosedTitles {
                        closed: rules
                            .into_iter()
                            .map(|(pat, blk)| WireWindowClose {
                                title: format!("s{session_id}-{pat}"),
                                rule: pat,
                                block: blk,
                            })
                            .collect(),
                    },
                    GuardRequest::MinimizePid { .. } => GuardResponse::Minimized { ok: true },
                };
                let encoded = serde_json::to_string(&resp).unwrap();
                if write_bounded_line(&mut writer, &encoded, MAX_RESPONSE_LINE_BYTES).is_err() {
                    break;
                }
            }
            exited.fetch_add(1, Ordering::SeqCst);
        });

        Ok(SpawnedHelper {
            stdin: Box::new(parent_in_tx),
            stdout: Box::new(BufReader::new(parent_out_rx)),
            control,
        })
    }

    fn close_titles_fallback(
        &self,
        session_id: u32,
        rules: &[(String, String)],
    ) -> Vec<WindowClose> {
        self.fallback_close_calls.fetch_add(1, Ordering::SeqCst);
        rules
            .iter()
            .map(|(pat, blk)| WindowClose {
                title: format!("fallback-s{session_id}-{pat}"),
                rule: pat.clone(),
                block: blk.clone(),
            })
            .collect()
    }
}

#[test]
fn single_helper_spawn_per_active_session_across_many_ticks() {
    let backend = MockBackend::new(vec![1, 2]);
    backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(101),
            idle_ms: Some(500),
            locked: false,
            foreground_title: None,
        },
    );
    backend.set_report(
        2,
        SessionActivityReport {
            foreground_pid: Some(202),
            idle_ms: Some(1200),
            locked: false,
            foreground_title: None,
        },
    );
    let spawn_count = backend.spawn_count.clone();
    let fallback_close_calls = backend.fallback_close_calls.clone();

    let mut manager = SessionGuardManager::new(backend);
    let start = Instant::now();
    let rules = vec![("Reddit".into(), "Focus".into())];
    let mut total_closes = 0usize;

    // Simulate 60 seconds of 1 Hz ticks (user_activity + foreground_pids + close_matching).
    for sec in 0..60 {
        let now = start + Duration::from_secs(sec);
        let _ = manager.user_activity_at(now);
        let _ = manager.foreground_pids_at(now);
        total_closes += manager.close_matching_at(&rules, now).len();
        // Wait for the background worker threads to finish this tick's
        // requests before jumping the simulated clock forward by 1 second.
        assert!(wait_until(Duration::from_secs(2), || {
            manager.drain_events(now);
            manager
                .workers
                .values()
                .all(|w| !w.activity_pending && !w.close_pending)
        }));
        if sec == 0 {
            assert_eq!(
                manager.foreground_pids_at(now),
                Some(HashSet::from([101, 202]))
            );
        }
    }
    total_closes += manager
        .close_matching_at(&[], start + Duration::from_secs(60))
        .len();

    assert_eq!(spawn_count.load(Ordering::SeqCst), 2);
    assert_eq!(fallback_close_calls.load(Ordering::SeqCst), 0);
    assert!(total_closes > 0);
    assert_eq!(
        manager.user_activity_at(start + Duration::from_secs(60)),
        Some(UserActivity {
            locked: false,
            idle_for: Some(Duration::from_millis(500)),
        })
    );
}

#[test]
fn crash_detection_and_backoff_respawn() {
    let backend = MockBackend::new(vec![1]);
    backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(555),
            idle_ms: Some(100),
            locked: false,
            foreground_title: None,
        },
    );
    let spawn_count = backend.spawn_count.clone();
    let killers = backend.helper_killers.clone();

    let mut manager = SessionGuardManager::new(backend);
    let t0 = Instant::now();

    // Initial poll spawns helper #1.
    let _ = manager.user_activity_at(t0);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.foreground_pids_at(t0) == Some(HashSet::from([555]))
    }));
    assert_eq!(spawn_count.load(Ordering::SeqCst), 1);

    // Simulate manual kill of helper #1 on next request.
    killers
        .lock()
        .unwrap()
        .get(&1)
        .unwrap()
        .store(true, Ordering::SeqCst);

    let t1 = t0 + ACTIVITY_POLL_INTERVAL;
    let _ = manager.user_activity_at(t1);
    // Wait for worker thread to observe pipe EOF and report Exited.
    assert!(wait_until(Duration::from_secs(2), || {
        manager.drain_events(t1);
        !manager.workers.contains_key(&1)
    }));

    // Before INITIAL_SPAWN_BACKOFF elapses, close_matching must NOT respawn.
    let rules = vec![("YouTube".into(), "Focus".into())];
    let _ = manager.close_matching_at(&rules, t1 + Duration::from_millis(500));
    assert_eq!(spawn_count.load(Ordering::SeqCst), 1);

    // After backoff elapses, helper #2 is spawned and serves requests again.
    let t2 = t1 + INITIAL_SPAWN_BACKOFF + Duration::from_millis(10);
    let _ = manager.close_matching_at(&rules, t2);
    assert_eq!(spawn_count.load(Ordering::SeqCst), 2);
    assert!(wait_until(Duration::from_secs(2), || {
        !manager.close_matching_at(&[], t2).is_empty()
    }));
}

#[test]
fn stalled_helper_times_out_without_blocking_and_restarts() {
    let backend = MockBackend::new(vec![1]);
    backend.hang_next_spawn.store(true, Ordering::SeqCst);
    backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(777),
            idle_ms: Some(250),
            locked: false,
            foreground_title: None,
        },
    );
    let spawn_count = backend.spawn_count.clone();
    let controls = backend.controls.clone();

    let mut manager = SessionGuardManager::new(backend);
    let t0 = Instant::now();

    // First poll spawns the hung helper and returns immediately (non-blocking).
    let call_start = Instant::now();
    let _ = manager.user_activity_at(t0);
    assert!(call_start.elapsed() < Duration::from_millis(200));
    assert_eq!(spawn_count.load(Ordering::SeqCst), 1);

    // Advance past WORKER_IO_TIMEOUT: manager must terminate the hung helper.
    let t_timeout = t0 + WORKER_IO_TIMEOUT + Duration::from_millis(10);
    let _ = manager.user_activity_at(t_timeout);
    assert!(controls.lock().unwrap()[0].was_terminated());
    assert!(!manager.workers.contains_key(&1));

    // After backoff, manager spawns a healthy replacement helper.
    let t_respawn = t_timeout + ACTIVITY_POLL_INTERVAL;
    let _ = manager.user_activity_at(t_respawn);
    assert_eq!(spawn_count.load(Ordering::SeqCst), 2);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.foreground_pids_at(t_respawn) == Some(HashSet::from([777]))
    }));
}

#[test]
fn prunes_workers_and_cached_reports_when_session_ends() {
    let backend = MockBackend::new(vec![1, 2]);
    backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(11),
            idle_ms: Some(100),
            locked: false,
            foreground_title: None,
        },
    );
    backend.set_report(
        2,
        SessionActivityReport {
            foreground_pid: Some(22),
            idle_ms: Some(200),
            locked: false,
            foreground_title: None,
        },
    );
    let active_sessions = backend.active_sessions.clone();
    let exited_helpers = backend.exited_helpers.clone();

    let mut manager = SessionGuardManager::new(backend);
    let t0 = Instant::now();
    let _ = manager.user_activity_at(t0);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.foreground_pids_at(t0) == Some(HashSet::from([11, 22]))
    }));
    assert_eq!(manager.workers.len(), 2);

    // Session 2 logs off.
    *active_sessions.lock().unwrap() = Ok(vec![1]);
    let t1 = t0 + ACTIVITY_POLL_INTERVAL;
    let _ = manager.user_activity_at(t1);
    assert_eq!(manager.workers.len(), 1);
    assert!(manager.workers.contains_key(&1));
    assert_eq!(manager.foreground_pids_at(t1), Some(HashSet::from([11])));

    // Dropping session 2's worker must close its stdin so the helper exits.
    assert!(wait_until(Duration::from_secs(2), || {
        exited_helpers.load(Ordering::SeqCst) == 1
    }));

    // Dropping the manager shuts down the remaining helper cleanly too.
    drop(manager);
    assert!(wait_until(Duration::from_secs(2), || {
        exited_helpers.load(Ordering::SeqCst) == 2
    }));
}

#[test]
fn activity_cache_ttl_and_locked_aggregation() {
    let backend = MockBackend::new(vec![1, 2]);
    backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(10),
            idle_ms: Some(900),
            locked: true,
            foreground_title: None,
        },
    );
    backend.set_report(
        2,
        SessionActivityReport {
            foreground_pid: Some(20),
            idle_ms: Some(400),
            locked: false,
            foreground_title: None,
        },
    );
    let reports = backend.reports.clone();

    let mut manager = SessionGuardManager::new(backend);
    let t0 = Instant::now();
    let _ = manager.user_activity_at(t0);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.drain_events(t0);
        manager.cached_reports.len() == 2
    }));

    // Locked session 1 is excluded from foreground_pids; unlocked session 2 wins.
    assert_eq!(manager.foreground_pids_at(t0), Some(HashSet::from([20])));
    assert_eq!(
        manager.user_activity_at(t0),
        Some(UserActivity {
            locked: false,
            idle_for: Some(Duration::from_millis(400)),
        })
    );

    // Lock session 2 as well -> all sessions locked.
    reports.lock().unwrap().insert(
        2,
        SessionActivityReport {
            foreground_pid: Some(20),
            idle_ms: Some(400),
            locked: true,
            foreground_title: None,
        },
    );
    let t1 = t0 + ACTIVITY_POLL_INTERVAL;
    let _ = manager.user_activity_at(t1);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.user_activity_at(t1)
            == Some(UserActivity {
                locked: true,
                idle_for: None,
            })
    }));
    assert_eq!(manager.foreground_pids_at(t1), Some(HashSet::new()));

    // Reports older than ACTIVITY_CACHE_TTL expire.
    let t_stale = t1 + ACTIVITY_CACHE_TTL + Duration::from_secs(1);
    manager.cached_reports.insert(
        1,
        (
            t1,
            SessionActivityReport {
                foreground_pid: Some(10),
                foreground_title: None,
                idle_ms: Some(100),
                locked: false,
            },
        ),
    );
    manager.cached_reports.remove(&2);
    // Avoid spawning/updating by simulating transient WTS error at stale time.
    *manager.backend.active_sessions.lock().unwrap() = Err("transient".into());
    assert_eq!(manager.user_activity_at(t_stale), None);
}

#[test]
fn in_session_direct_execution_spawns_zero_helpers() {
    let mut backend = MockBackend::new(vec![1]);
    backend.current_session = Some(1);
    backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(909),
            idle_ms: Some(300),
            locked: false,
            foreground_title: None,
        },
    );
    let spawn_count = backend.spawn_count.clone();
    let local_activity = backend.local_activity_calls.clone();
    let local_close = backend.local_close_calls.clone();

    let mut manager = SessionGuardManager::new(backend);

    assert_eq!(
        manager.user_activity(),
        Some(UserActivity {
            locked: false,
            idle_for: Some(Duration::from_millis(300)),
        })
    );
    assert_eq!(manager.foreground_pids(), Some(HashSet::from([909])));
    let closed = manager.close_matching(&[("News".into(), "Focus".into())]);
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].title, "local-News");
    assert_eq!(spawn_count.load(Ordering::SeqCst), 0);
    assert_eq!(local_activity.load(Ordering::SeqCst), 1);
    assert_eq!(local_close.load(Ordering::SeqCst), 1);
}

#[test]
fn unexpected_exits_cap_backoff_and_run_rate_limited_fallback() {
    let backend = MockBackend::new(vec![1]);
    backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(808),
            idle_ms: Some(100),
            locked: false,
            foreground_title: None,
        },
    );
    let spawn_count = backend.spawn_count.clone();
    let fallback_calls = backend.fallback_close_calls.clone();
    let killers = backend.helper_killers.clone();
    let fail_next = backend.fail_next_spawns.clone();

    let mut manager = SessionGuardManager::new(backend);
    let t0 = Instant::now();
    let rules = vec![("YouTube".into(), "Focus".into())];

    // Helper #1 starts and becomes healthy.
    let _ = manager.user_activity_at(t0);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.foreground_pids_at(t0) == Some(HashSet::from([808]))
    }));
    assert_eq!(spawn_count.load(Ordering::SeqCst), 1);
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 0);

    // Kill helper #1 unexpectedly on next activity poll.
    killers
        .lock()
        .unwrap()
        .get(&1)
        .unwrap()
        .store(true, Ordering::SeqCst);
    let t1 = t0 + ACTIVITY_POLL_INTERVAL;
    let _ = manager.user_activity_at(t1);
    assert!(wait_until(Duration::from_secs(2), || {
        manager.drain_events(t1);
        !manager.workers.contains_key(&1)
    }));

    // While in initial backoff, close_matching runs the one-shot fallback
    // immediately and rate-limits subsequent calls within FALLBACK_CLOSE_INTERVAL.
    let closed_fb = manager.close_matching_at(&rules, t1 + Duration::from_millis(200));
    assert_eq!(closed_fb.len(), 1);
    assert_eq!(closed_fb[0].title, "fallback-s1-YouTube");
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);

    let closed_throttled = manager.close_matching_at(&rules, t1 + Duration::from_millis(700));
    assert!(closed_throttled.is_empty());
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);

    // Simulate repeated respawn failures after the previously healthy helper
    // exited: backoff must stay capped at MAX_ENFORCEMENT_BACKOFF (5s), never 30s.
    *fail_next.lock().unwrap() = 5;
    let mut now = t1 + INITIAL_SPAWN_BACKOFF;
    for _ in 0..5 {
        let _ = manager.close_matching_at(&rules, now);
        let state = manager.backoff.get(&1).copied().unwrap();
        let delay = state.next_spawn_at.saturating_duration_since(now);
        assert!(
            delay <= MAX_ENFORCEMENT_BACKOFF,
            "{delay:?} {MAX_ENFORCEMENT_BACKOFF:?}"
        );
        // Advance to just after the capped backoff to trigger the next retry.
        now = state.next_spawn_at;
    }
    assert_eq!(spawn_count.load(Ordering::SeqCst), 6);

    // Fallback ran periodically during the backoff window, never on every tick.
    let fb_during_outage = fallback_calls.load(Ordering::SeqCst);
    assert!(fb_during_outage >= 2, "{fb_during_outage}");

    // Next attempt (at `now`, <= 5s after the last failure) succeeds and
    // restores the persistent helper without further fallback calls.
    let _ = manager.close_matching_at(&rules, now);
    assert_eq!(spawn_count.load(Ordering::SeqCst), 7);
    assert!(wait_until(Duration::from_secs(2), || {
        manager
            .close_matching_at(&[], now)
            .iter()
            .any(|c| c.title == "s1-YouTube")
    }));

    let fb_after_recovery = fallback_calls.load(Ordering::SeqCst);
    let _ = manager.close_matching_at(&rules, now + FALLBACK_CLOSE_INTERVAL * 2);
    assert_eq!(fallback_calls.load(Ordering::SeqCst), fb_after_recovery);
}

#[test]
fn idle_max_backoff_is_clamped_when_window_enforcement_starts() {
    let backend = MockBackend::new(vec![1]);
    let spawn_count = backend.spawn_count.clone();
    let fallback_calls = backend.fallback_close_calls.clone();
    let fail_next = backend.fail_next_spawns.clone();
    *fail_next.lock().unwrap() = 6;

    let mut manager = SessionGuardManager::new(backend);
    let mut now = Instant::now();

    // Drive idle activity polling through 6 consecutive spawn failures so
    // non-enforcing backoff reaches MAX_SPAWN_BACKOFF (30s).
    for _ in 0..6 {
        let _ = manager.user_activity_at(now);
        let state = manager.backoff.get(&1).copied().unwrap();
        now = state.next_spawn_at.max(now + ACTIVITY_POLL_INTERVAL);
    }
    let state = manager.backoff.get(&1).copied().unwrap();
    assert_eq!(
        state
            .next_spawn_at
            .saturating_duration_since(state.failed_at),
        MAX_SPAWN_BACKOFF
    );
    assert_eq!(spawn_count.load(Ordering::SeqCst), 6);

    // Before MAX_ENFORCEMENT_BACKOFF elapses, active window-title enforcement
    // runs the one-shot fallback instead of skipping silently.
    let rules = vec![("Reddit".into(), "Strict".into())];
    let closed_early = manager.close_matching_at(&rules, state.failed_at + Duration::from_secs(1));
    assert_eq!(closed_early.len(), 1);
    assert_eq!(closed_early[0].title, "fallback-s1-Reddit");
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 1);
    assert_eq!(spawn_count.load(Ordering::SeqCst), 6);

    // Once MAX_ENFORCEMENT_BACKOFF (5s) elapses — long before the 30s idle
    // backoff — active enforcement retries and spawns the persistent helper.
    let t_retry = state.failed_at + MAX_ENFORCEMENT_BACKOFF;
    let _ = manager.close_matching_at(&rules, t_retry);
    assert_eq!(spawn_count.load(Ordering::SeqCst), 7);
    assert!(wait_until(Duration::from_secs(2), || {
        manager
            .close_matching_at(&[], t_retry)
            .iter()
            .any(|c| c.title == "s1-Reddit")
    }));
}

#[test]
fn foreground_window_and_minimize_pid_work_for_local_and_remote_sessions() {
    // 1. Direct helper loop handles MinimizePid and returns ok.
    let (helper_in_rx, mut parent_in_tx) = std::io::pipe().unwrap();
    let (parent_out_rx, helper_out_tx) = std::io::pipe().unwrap();
    let minimized_pids = Arc::new(Mutex::new(Vec::new()));
    let minimized_clone = minimized_pids.clone();

    let helper = std::thread::spawn(move || {
        run_session_guard_loop_with_minimize(
            BufReader::new(helper_in_rx),
            helper_out_tx,
            SessionActivityReport::default,
            |_| Vec::new(),
            move |pid| {
                minimized_clone.lock().held().push(pid);
                pid == 999
            },
        )
    });

    let mut parent_out = BufReader::new(parent_out_rx);
    let req = serde_json::to_string(&GuardRequest::MinimizePid { pid: 999 }).unwrap();
    write_bounded_line(&mut parent_in_tx, &req, MAX_REQUEST_LINE_BYTES).unwrap();
    let line = read_bounded_line(&mut parent_out, MAX_RESPONSE_LINE_BYTES)
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<GuardResponse>(&line).unwrap(),
        GuardResponse::Minimized { ok: true }
    );
    drop(parent_in_tx);
    helper.join().unwrap().unwrap();
    assert_eq!(*minimized_pids.lock().held(), vec![999]);

    // 2. Local in-session manager returns foreground window title and calls minimize_pid_local.
    let mut local_backend = MockBackend::new(vec![1]);
    local_backend.current_session = Some(1);
    local_backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(777),
            foreground_title: Some("Thesis.md — VS Code".into()),
            idle_ms: Some(120),
            locked: false,
        },
    );
    let mut local_mgr = SessionGuardManager::new(local_backend);
    assert_eq!(
        local_mgr.foreground_window(),
        Some(ForegroundWindow {
            pid: 777,
            title: "Thesis.md — VS Code".into(),
        })
    );
    // Default SessionGuardBackend::minimize_pid_local returns false.
    assert!(!local_mgr.minimize_pid(777));

    // 3. Remote Session 0 manager dispatches MinimizePid and caches foreground_window.
    let remote_backend = MockBackend::new(vec![1]);
    remote_backend.set_report(
        1,
        SessionActivityReport {
            foreground_pid: Some(555),
            foreground_title: Some("Reddit - Dive into anything".into()),
            idle_ms: Some(250),
            locked: false,
        },
    );
    let mut remote_mgr = SessionGuardManager::new(remote_backend);
    let _ = remote_mgr.foreground_window();
    assert!(wait_until(Duration::from_secs(2), || {
        remote_mgr.foreground_window()
            == Some(ForegroundWindow {
                pid: 555,
                title: "Reddit - Dive into anything".into(),
            })
    }));
    assert!(remote_mgr.minimize_pid(555));
}

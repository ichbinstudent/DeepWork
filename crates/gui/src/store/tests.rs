use std::cell::Cell;
use std::rc::Rc;

use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{
    BlockStatus, Capabilities, DayStats, HardcoreStatus, NetStatus, Status,
};

use super::*;

fn make_status(
    config_version: u64,
    configs_omitted: bool,
    active: bool,
    websites: Vec<String>,
) -> Status {
    let count = websites.len();
    Status {
        version: deepwork_core::VERSION.into(),
        now: 1_800_000_000.0,
        frozen_until: 0.0,
        freeze_skip_until: 0.0,
        freeze_exit_cooldown_until: 0.0,
        freeze_guard: Default::default(),
        blocks: vec![BlockStatus {
            id: "blk-1".into(),
            config: if configs_omitted {
                BlockConfig::default()
            } else {
                BlockConfig {
                    name: "Focus".into(),
                    websites,
                    ..Default::default()
                }
            },
            active,
            enforcing: active,
            effective_website_count: if configs_omitted { 10_000 } else { count },
            ..Default::default()
        }],
        settings: Default::default(),
        net: NetStatus::default(),
        browser_policies: Default::default(),
        extension: Default::default(),
        hardcore: HardcoreStatus::default(),
        capabilities: Capabilities::all("Linux"),
        config_version,
        configs_omitted,
        state_recovery: None,
        custom_lists: vec![],
    }
}

#[test]
fn merges_slim_status_preserving_cached_configs() {
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-test.sock",
    )));
    let sites: Vec<String> = (0..10_000)
        .map(|i| format!("site-{i}.example.com"))
        .collect();

    // Initial full status caches the BlockConfig under config_version = 2.
    store.set_status(Ok(make_status(2, false, false, sites.clone())), true);
    assert_eq!(store.known_config_version.load(Ordering::SeqCst), 2);
    let s1 = store.status().unwrap();
    assert!(!s1.blocks[0].active);
    assert_eq!(s1.blocks[0].config.websites.len(), 10_000);
    drop(s1);

    // Subsequent slim status updates runtime fields while preserving cached BlockConfig.
    store.set_status(Ok(make_status(2, true, true, vec![])), true);
    let s2 = store.status().unwrap();
    assert!(!s2.configs_omitted);
    assert!(s2.blocks[0].active);
    assert!(s2.blocks[0].enforcing);
    assert_eq!(s2.blocks[0].config.name, "Focus");
    assert_eq!(s2.blocks[0].config.websites.len(), 10_000);
    assert_eq!(s2.blocks[0].config.websites[0], "site-0.example.com");
}

#[test]
fn visibility_gates_ui_subscribers_but_not_tray() {
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-test.sock",
    )));
    let tray_calls = Rc::new(Cell::new(0usize));
    let ui_calls = Rc::new(Cell::new(0usize));
    {
        let c = tray_calls.clone();
        store.subscribe(move || c.set(c.get() + 1));
    }
    {
        let c = ui_calls.clone();
        store.subscribe_ui(move || c.set(c.get() + 1));
    }

    // Window hidden to tray: only tray subscriber runs.
    store.set_ui_visible(false);
    store.set_status(Ok(make_status(1, false, false, vec!["a.com".into()])), true);
    store.set_status(Ok(make_status(1, true, true, vec![])), true);
    assert_eq!(tray_calls.get(), 2);
    assert_eq!(ui_calls.get(), 0);

    // Becoming visible immediately refreshes UI subscribers.
    store.set_ui_visible(true);
    assert_eq!(tray_calls.get(), 2);
    assert_eq!(ui_calls.get(), 1);

    // While visible, both tray and UI subscribers run.
    store.set_status(Ok(make_status(1, true, true, vec![])), true);
    assert_eq!(tray_calls.get(), 3);
    assert_eq!(ui_calls.get(), 2);
}

#[test]
fn mini_timer_visibility_notifies_listeners_on_transitions() {
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-test.sock",
    )));
    let listener_calls = Rc::new(Cell::new(0usize));
    {
        let c = listener_calls.clone();
        store.subscribe(move || c.set(c.get() + 1));
    }

    assert!(!store.mini_timer_visible());
    store.set_mini_timer_visible(false);
    assert_eq!(listener_calls.get(), 0);

    store.set_mini_timer_visible(true);
    assert!(store.mini_timer_visible());
    assert_eq!(listener_calls.get(), 1);

    store.set_mini_timer_visible(true);
    assert_eq!(listener_calls.get(), 1);

    store.set_mini_timer_visible(false);
    assert!(!store.mini_timer_visible());
    assert_eq!(listener_calls.get(), 2);
}

#[test]
fn exposes_typed_error_while_offline_and_clears_on_success() {
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-test.sock",
    )));
    assert_eq!(store.error(), None);

    let errors = [
        ClientError::ServiceNotRunning,
        ClientError::PermissionDenied,
        ClientError::SpoofedService,
        ClientError::Protocol("invalid json".into()),
        ClientError::Unavailable("connection reset".into()),
    ];
    for err in errors {
        store.set_status(Err(err.clone()), true);
        assert!(!store.online());
        assert_eq!(store.error(), Some(err));
    }

    // Slim status with unknown config version when refetch is disabled records a Protocol error.
    store.set_status(Ok(make_status(99, true, false, vec![])), false);
    assert!(!store.online());
    assert!(matches!(store.error(), Some(ClientError::Protocol(_))));

    // Successful status clears the stored error.
    store.set_status(Ok(make_status(1, false, false, vec!["a.com".into()])), true);
    assert!(store.online());
    assert_eq!(store.error(), None);
}

#[test]
fn error_updates_and_clears_across_polls() {
    use deepwork_core::client::OfflineKind;
    use deepwork_core::protocol::ErrorCode;

    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-test.sock",
    )));
    assert_eq!(store.error(), None);

    // Stopped service error is recorded and classified.
    let stopped =
        ClientError::Unavailable("the service isn't running. Is DeepWork installed?".into());
    store.set_status(Err(stopped.clone()), true);
    assert!(!store.online());
    assert_eq!(store.error(), Some(stopped));
    assert_eq!(
        store.error().unwrap().offline_kind(),
        OfflineKind::ServiceStopped
    );

    // Changing to unauthorized refusal updates Store::error() immediately.
    let denied = ClientError::Refused {
        message: "You are not allowed to control DeepWork on this computer".into(),
        code: Some(ErrorCode::Unauthorized),
    };
    store.set_status(Err(denied.clone()), true);
    assert!(!store.online());
    assert_eq!(store.error(), Some(denied));
    assert_eq!(
        store.error().unwrap().offline_kind(),
        OfflineKind::PermissionDenied
    );

    // Successful status poll clears Store::error().
    store.set_status(Ok(make_status(1, false, false, vec!["a.com".into()])), true);
    assert!(store.online());
    assert_eq!(store.error(), None);
}

#[test]
fn stats_returns_shared_rc_and_version_stays_constant() {
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-test.sock",
    )));
    assert_eq!(store.stats_version(), 0);
    let s1 = store.stats();
    let s2 = store.stats();
    assert!(Rc::ptr_eq(&s1, &s2));
    assert_eq!(store.stats_version(), 0);
}

#[test]
fn set_stats_deduplicates_identical_payloads_and_increments_version_on_change() {
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-test.sock",
    )));
    store.set_ui_visible(true);

    let tray_calls = Rc::new(Cell::new(0usize));
    let ui_calls = Rc::new(Cell::new(0usize));
    {
        let c = tray_calls.clone();
        store.subscribe(move || c.set(c.get() + 1));
    }
    {
        let c = ui_calls.clone();
        store.subscribe_ui(move || c.set(c.get() + 1));
    }

    // Identical empty Stats does not bump version, replace Rc, or notify listeners.
    let initial = store.stats();
    assert!(!store.set_stats(Stats::new()));
    assert_eq!(store.stats_version(), 0);
    assert!(Rc::ptr_eq(&initial, &store.stats()));
    assert_eq!(tray_calls.get(), 0);
    assert_eq!(ui_calls.get(), 0);

    // Changed Stats replaces Rc, increments version, and notifies both listener sets.
    let mut day1 = Stats::new();
    day1.insert(
        "2026-12-16".into(),
        DayStats {
            focus_seconds: 1800.0,
            blocked_apps: 2,
            ..Default::default()
        },
    );
    assert!(store.set_stats(day1.clone()));
    assert_eq!(store.stats_version(), 1);
    let after_first = store.stats();
    assert!(!Rc::ptr_eq(&initial, &after_first));
    assert!(Rc::ptr_eq(&after_first, &store.stats()));
    assert_eq!(tray_calls.get(), 1);
    assert_eq!(ui_calls.get(), 1);

    // Re-applying identical Stats is a no-op.
    assert!(!store.set_stats(day1.clone()));
    assert_eq!(store.stats_version(), 1);
    assert!(Rc::ptr_eq(&after_first, &store.stats()));
    assert_eq!(tray_calls.get(), 1);
    assert_eq!(ui_calls.get(), 1);

    // Further change increments version monotonically to 2.
    let mut day2 = day1;
    day2.get_mut("2026-12-16").unwrap().focus_seconds = 2400.0;
    assert!(store.set_stats(day2));
    assert_eq!(store.stats_version(), 2);
    assert!(!Rc::ptr_eq(&after_first, &store.stats()));
    assert_eq!(tray_calls.get(), 2);
    assert_eq!(ui_calls.get(), 2);
}

#[cfg(unix)]
mod unix_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::time::Instant;

    use deepwork_core::protocol::{Request, Response};

    struct TempSocket {
        path: PathBuf,
    }

    impl TempSocket {
        fn new(name: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "deepwork-store-test-{}-{}-{n}.sock",
                std::process::id(),
                name
            ));
            let _ = std::fs::remove_file(&path);
            Self { path }
        }

        fn path_str(&self) -> String {
            self.path.to_string_lossy().into_owned()
        }
    }

    impl Drop for TempSocket {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn make_versioned_status(version: &str) -> Status {
        Status {
            now: 1000.0,
            blocks: vec![],
            settings: deepwork_core::model::Settings::default(),
            frozen_until: 0.0,
            freeze_skip_until: 0.0,
            freeze_exit_cooldown_until: 0.0,
            freeze_guard: Default::default(),
            net: NetStatus::default(),
            browser_policies: Default::default(),
            extension: Default::default(),
            hardcore: HardcoreStatus::default(),
            capabilities: Capabilities::all("Linux"),
            version: version.to_string(),
            config_version: 1,
            configs_omitted: false,
            state_recovery: None,
            custom_lists: vec![],
        }
    }

    fn run_until(ctx: &glib::MainContext, cond: impl Fn() -> bool, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for condition");
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn refetches_full_status_on_unknown_config_version() {
        let main_ctx = glib::MainContext::new();
        main_ctx
            .with_thread_default(|| {
                let sock = TempSocket::new("refetch");
                let listener = UnixListener::bind(&sock.path).unwrap();

                let server = std::thread::spawn(move || {
                    let (stream, _) = listener.accept().unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    // Verify the client requested a full status (no known_config_version).
                    assert_eq!(line.trim(), r#"{"cmd":"status"}"#);
                    let full = make_status(9, false, true, vec!["reddit.com".into()]);
                    let mut out = serde_json::to_vec(&Response::typed_ok(full)).unwrap();
                    out.push(b'\n');
                    let mut writer = stream;
                    writer.write_all(&out).unwrap();
                });

                let store = Rc::new(Store::with_client(Client::new(sock.path_str())));
                // Receive a slim status for an unknown version (e.g. after daemon restart).
                store.set_status(Ok(make_status(9, true, true, vec![])), true);
                run_until(
                    &main_ctx,
                    || store.status().is_some_and(|s| s.config_version == 9),
                    Duration::from_secs(2),
                );
                server.join().unwrap();

                let s = store.status().unwrap();
                assert_eq!(s.config_version, 9);
                assert!(!s.configs_omitted);
                assert_eq!(s.blocks[0].config.websites, vec!["reddit.com"]);
            })
            .unwrap();
    }

    #[test]
    fn stale_refetch_full_status_does_not_overwrite_newer_generation() {
        let main_ctx = glib::MainContext::new();
        main_ctx
            .with_thread_default(|| {
                let sock = TempSocket::new("stale-refetch");
                let listener = UnixListener::bind(&sock.path).unwrap();
                let (req_tx, req_rx) = std::sync::mpsc::channel();
                let (release_tx, release_rx) = std::sync::mpsc::channel();

                let server = std::thread::spawn(move || {
                    let (stream, _) = listener.accept().unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert_eq!(line.trim(), r#"{"cmd":"status"}"#);
                    req_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                    let stale = make_status(9, false, true, vec!["stale.example.com".into()]);
                    let mut out = serde_json::to_vec(&Response::typed_ok(stale)).unwrap();
                    out.push(b'\n');
                    let mut writer = stream;
                    writer.write_all(&out).unwrap();
                });

                let store = Rc::new(Store::with_client(Client::new(sock.path_str())));
                // Trigger refetch_full_status via slim status with unknown config version.
                store.set_status(Ok(make_status(9, true, true, vec![])), true);
                req_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                // While the refetch is in flight, a newer generation is applied.
                let newer_gen = store.generation.fetch_add(1, Ordering::SeqCst) + 1;
                store.apply_status(
                    newer_gen,
                    Ok(make_status(
                        10,
                        false,
                        false,
                        vec!["fresh.example.com".into()],
                    )),
                );
                assert_eq!(store.applied_generation.get(), newer_gen);
                assert_eq!(store.status().unwrap().config_version, 10);

                // Release the stale refetch response and wait for the worker to finish sending it.
                release_tx.send(()).unwrap();
                server.join().unwrap();

                let (worker_done_tx, worker_done_rx) = std::sync::mpsc::channel();
                store
                    .worker
                    .send_blocking(Box::new(move |_| {
                        let _ = worker_done_tx.send(());
                    }))
                    .unwrap();
                worker_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                // Drain pending GLib main context tasks so the refetch future runs to completion.
                while main_ctx.iteration(false) {}

                let s = store.status().unwrap();
                assert_eq!(store.applied_generation.get(), newer_gen);
                assert_eq!(s.config_version, 10);
                assert_eq!(s.blocks[0].config.websites, vec!["fresh.example.com"]);
            })
            .unwrap();
    }

    #[test]
    fn dispatch_does_not_block_main_thread_when_daemon_is_slow() {
        let main_ctx = glib::MainContext::new();
        main_ctx
            .with_thread_default(|| {
                let sock = TempSocket::new("async");
                let listener = UnixListener::bind(&sock.path).expect("bind socket");
                let delay = Duration::from_millis(200);
                std::thread::spawn(move || {
                    while let Ok((stream, _)) = listener.accept() {
                        std::thread::spawn(move || {
                            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                            let mut writer = stream;
                            loop {
                                let mut line = String::new();
                                match reader.read_line(&mut line) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {}
                                }
                                let req: Request = serde_json::from_str(&line).expect("request");
                                std::thread::sleep(delay);
                                let resp = match req {
                                    Request::Status { .. } => Response::ok(
                                        serde_json::to_value(make_versioned_status("1.0")).unwrap(),
                                    ),
                                    Request::Freeze { .. } => Response::ok(serde_json::Value::Null),
                                    _ => Response::ok(serde_json::Value::Null),
                                };
                                let mut out = serde_json::to_vec(&resp).unwrap();
                                out.push(b'\n');
                                if writer.write_all(&out).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                });

                let store = Rc::new(Store::with_client(Client::new(sock.path_str())));
                let done = Rc::new(Cell::new(false));
                let done2 = done.clone();

                let t0 = Instant::now();
                store.run_and_refresh(
                    |c| c.freeze(15),
                    move |res| {
                        assert!(res.is_ok());
                        done2.set(true);
                    },
                );
                let dispatch_elapsed = t0.elapsed();
                assert!(
                    dispatch_elapsed < Duration::from_millis(20),
                    "dispatch blocked main thread for {dispatch_elapsed:?}"
                );
                assert!(!done.get(), "command should complete asynchronously");

                run_until(&main_ctx, || done.get(), Duration::from_secs(3));
                assert!(store.loaded());
                assert!(store.online());
                assert_eq!(store.status().unwrap().version, "1.0");
            })
            .unwrap();
    }

    #[test]
    fn older_poll_does_not_overwrite_newer_mutation_state() {
        let sock = TempSocket::new("gen");
        let store = Rc::new(Store::with_client(Client::new(sock.path_str())));

        // Simulate a poll that started at generation 0.
        let stale_gen = store.generation.load(Ordering::SeqCst);
        // A user mutation advances generation and applies newer state.
        let newer_gen = store.generation.fetch_add(1, Ordering::SeqCst) + 1;
        store.apply_status(newer_gen, Ok(make_versioned_status("after-mutation")));
        assert_eq!(store.status().unwrap().version, "after-mutation");

        // Now the stale poll arrives with older generation and older state.
        if stale_gen == store.generation.load(Ordering::SeqCst) {
            store.apply_status(stale_gen, Ok(make_versioned_status("stale-poll")));
        }
        // Even calling apply_status directly with stale_gen must not overwrite.
        store.apply_status(stale_gen, Ok(make_versioned_status("stale-poll")));
        assert_eq!(store.status().unwrap().version, "after-mutation");
    }

    #[test]
    fn worker_recovers_after_daemon_drops_connection() {
        let main_ctx = glib::MainContext::new();
        main_ctx
            .with_thread_default(|| {
                let sock = TempSocket::new("reconnect");
                let listener = UnixListener::bind(&sock.path).expect("bind socket");
                let accepts = Arc::new(AtomicUsize::new(0));
                let drop_first = Arc::new(AtomicBool::new(true));
                let accepts_srv = accepts.clone();
                std::thread::spawn(move || {
                    while let Ok((stream, _)) = listener.accept() {
                        let conn = accepts_srv.fetch_add(1, Ordering::SeqCst);
                        let drop_first = drop_first.clone();
                        std::thread::spawn(move || {
                            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                            let mut writer = stream;
                            loop {
                                let mut line = String::new();
                                match reader.read_line(&mut line) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {}
                                }
                                let resp = Response::ok(
                                    serde_json::to_value(make_versioned_status(&format!(
                                        "conn-{conn}"
                                    )))
                                    .unwrap(),
                                );
                                let mut out = serde_json::to_vec(&resp).unwrap();
                                out.push(b'\n');
                                if writer.write_all(&out).is_err() {
                                    break;
                                }
                                // Close the first connection right after answering.
                                if drop_first.swap(false, Ordering::SeqCst) {
                                    break;
                                }
                            }
                        });
                    }
                });

                let store = Rc::new(Store::with_client(Client::new(sock.path_str())));
                let step1 = Rc::new(Cell::new(false));
                let step1_cb = step1.clone();
                store.refresh_then(move || step1_cb.set(true));
                run_until(&main_ctx, || step1.get(), Duration::from_secs(2));
                assert_eq!(store.status().unwrap().version, "conn-0");

                let step2 = Rc::new(Cell::new(false));
                let step2_cb = step2.clone();
                store.refresh_then(move || step2_cb.set(true));
                run_until(&main_ctx, || step2.get(), Duration::from_secs(2));
                assert_eq!(store.status().unwrap().version, "conn-1");
                assert_eq!(accepts.load(Ordering::SeqCst), 2);
            })
            .unwrap();
    }

    #[test]
    fn refresh_stats_then_propagates_errors_and_success() {
        let main_ctx = glib::MainContext::new();
        main_ctx
            .with_thread_default(|| {
                let sock = TempSocket::new("stats-err");
                let listener = UnixListener::bind(&sock.path).expect("bind socket");
                let fail_next = Arc::new(AtomicBool::new(true));
                let fail_srv = fail_next.clone();
                std::thread::spawn(move || {
                    while let Ok((stream, _)) = listener.accept() {
                        let fail_srv = fail_srv.clone();
                        std::thread::spawn(move || {
                            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                            let mut writer = stream;
                            loop {
                                let mut line = String::new();
                                match reader.read_line(&mut line) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {}
                                }
                                let resp = if fail_srv.swap(false, Ordering::SeqCst) {
                                    Response::err("stats storage unavailable")
                                } else {
                                    Response::ok(serde_json::to_value(Stats::new()).unwrap())
                                };
                                let mut out = serde_json::to_vec(&resp).unwrap();
                                out.push(b'\n');
                                if writer.write_all(&out).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                });

                let store = Rc::new(Store::with_client(Client::new(sock.path_str())));
                let err_seen: Rc<RefCell<Option<client::Result<()>>>> = Rc::default();
                {
                    let slot = err_seen.clone();
                    store.refresh_stats_then(move |res| *slot.borrow_mut() = Some(res));
                }
                run_until(
                    &main_ctx,
                    || err_seen.borrow().is_some(),
                    Duration::from_secs(2),
                );
                let err = err_seen.borrow_mut().take().unwrap().unwrap_err();
                assert!(
                    err.to_string().contains("stats storage unavailable"),
                    "expected daemon error message, got: {err}"
                );

                let ok_seen: Rc<RefCell<Option<client::Result<()>>>> = Rc::default();
                {
                    let slot = ok_seen.clone();
                    store.refresh_stats_then(move |res| *slot.borrow_mut() = Some(res));
                }
                run_until(
                    &main_ctx,
                    || ok_seen.borrow().is_some(),
                    Duration::from_secs(2),
                );
                assert!(ok_seen.borrow_mut().take().unwrap().is_ok());
            })
            .unwrap();
    }

    #[test]
    fn refresh_stats_then_deduplicates_unchanged_stats() {
        let main_ctx = glib::MainContext::new();
        main_ctx
            .with_thread_default(|| {
                let sock = TempSocket::new("stats-dedup");
                let listener = UnixListener::bind(&sock.path).expect("bind socket");
                let call_count = Arc::new(AtomicUsize::new(0));
                let call_srv = call_count.clone();
                std::thread::spawn(move || {
                    while let Ok((stream, _)) = listener.accept() {
                        let call_srv = call_srv.clone();
                        std::thread::spawn(move || {
                            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                            let mut writer = stream;
                            loop {
                                let mut line = String::new();
                                match reader.read_line(&mut line) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {}
                                }
                                let n = call_srv.fetch_add(1, Ordering::SeqCst);
                                let mut payload = Stats::new();
                                // Calls 0 and 1 return the same Stats; call 2 returns updated Stats.
                                let focus = if n < 2 { 900.0 } else { 1500.0 };
                                payload.insert(
                                    "2026-12-16".into(),
                                    DayStats {
                                        focus_seconds: focus,
                                        ..Default::default()
                                    },
                                );
                                let resp = Response::ok(serde_json::to_value(payload).unwrap());
                                let mut out = serde_json::to_vec(&resp).unwrap();
                                out.push(b'\n');
                                if writer.write_all(&out).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                });

                let store = Rc::new(Store::with_client(Client::new(sock.path_str())));
                store.set_ui_visible(true);
                let ui_calls = Rc::new(Cell::new(0usize));
                {
                    let c = ui_calls.clone();
                    store.subscribe_ui(move || c.set(c.get() + 1));
                }

                // First refresh: stats changed from empty -> version 1, UI notified.
                let done = Rc::new(Cell::new(false));
                let done_cb = done.clone();
                store.refresh_stats_then(move |res| {
                    assert!(res.is_ok());
                    done_cb.set(true);
                });
                run_until(&main_ctx, || done.get(), Duration::from_secs(2));
                assert_eq!(store.stats_version(), 1);
                assert_eq!(ui_calls.get(), 1);
                let first_rc = store.stats();

                // Second refresh: identical stats -> version stays 1, Rc unchanged, UI not notified, on_done still called.
                done.set(false);
                let done_cb = done.clone();
                store.refresh_stats_then(move |res| {
                    assert!(res.is_ok());
                    done_cb.set(true);
                });
                run_until(&main_ctx, || done.get(), Duration::from_secs(2));
                assert_eq!(store.stats_version(), 1);
                assert_eq!(ui_calls.get(), 1);
                assert!(Rc::ptr_eq(&first_rc, &store.stats()));

                // Third refresh: updated stats -> version increments to 2, UI notified.
                done.set(false);
                let done_cb = done.clone();
                store.refresh_stats_then(move |res| {
                    assert!(res.is_ok());
                    done_cb.set(true);
                });
                run_until(&main_ctx, || done.get(), Duration::from_secs(2));
                assert_eq!(store.stats_version(), 2);
                assert_eq!(ui_calls.get(), 2);
                assert!(!Rc::ptr_eq(&first_rc, &store.stats()));
            })
            .unwrap();
    }
}

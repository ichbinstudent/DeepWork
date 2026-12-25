use std::cell::Cell;
use std::rc::Rc;

use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{BlockStatus, Capabilities, DayStats, Status};

use super::*;

fn make_status(
    config_version: u64,
    configs_omitted: bool,
    active: bool,
    websites: Vec<String>,
) -> Status {
    let count = websites.len();
    make!(
        Status, version: deepwork_core::VERSION, now: 1_800_000_000.0,
        blocks: [make!(
            BlockStatus, id: "blk-1",
            config: if configs_omitted { BlockConfig::default() } else { make!(BlockConfig, name: "Focus", websites: websites) },
            active: active, enforcing: active,
            effective_website_count: if configs_omitted { 10_000 } else { count },
        )],
        capabilities: Capabilities::all("Linux"), config_version: config_version,
        configs_omitted: configs_omitted,
    )
}

impl Store {
    /// A store without a service.
    pub(crate) fn offline() -> Rc<Self> {
        Rc::new(Self::with_client(Client::new(
            "/nonexistent/deepwork-test.sock",
        )))
    }
}

#[test]
fn merges_slim_status_preserving_cached_configs() {
    let store = Store::offline();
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
    let store = Store::offline();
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
    let store = Store::offline();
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
    let store = Store::offline();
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

    let store = Store::offline();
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
    let store = Store::offline();
    assert_eq!(store.stats_version(), 0);
    let s1 = store.stats();
    let s2 = store.stats();
    assert!(Rc::ptr_eq(&s1, &s2));
    assert_eq!(store.stats_version(), 0);
}

#[test]
fn set_stats_deduplicates_identical_payloads_and_increments_version_on_change() {
    let store = Store::offline();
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
        make!(DayStats, focus_seconds: 1800.0, blocked_apps: 2),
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

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;
    use std::time::Instant;

    use deepwork_core::protocol::{Request, Response};
    use deepwork_core::testing::MockDaemon;

    /// Runs `test` with a main context of its own.
    fn in_context(test: impl FnOnce(&glib::MainContext)) {
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| test(&ctx)).unwrap();
    }

    fn store_of(daemon: &MockDaemon) -> Rc<Store> {
        Rc::new(Store::with_client(daemon.client()))
    }

    fn versioned_status(version: &str) -> Status {
        make!(Status, version: version, config_version: 1)
    }

    fn run_until(ctx: &glib::MainContext, cond: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for condition");
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Calls `start` with a callback and waits until that has a value.
    fn wait_for<T: 'static>(ctx: &glib::MainContext, start: impl FnOnce(Box<dyn Fn(T)>)) -> T {
        let slot: Rc<RefCell<Option<T>>> = Rc::default();
        let done = slot.clone();
        start(Box::new(move |value| *done.borrow_mut() = Some(value)));
        run_until(ctx, || slot.borrow().is_some());
        slot.take().unwrap()
    }

    fn refresh_stats(ctx: &glib::MainContext, store: &Rc<Store>) -> client::Result<()> {
        wait_for(ctx, |done| store.refresh_stats_then(done))
    }

    #[test]
    fn refetches_full_status_on_unknown_config_version() {
        in_context(|ctx| {
            let daemon = MockDaemon::start(|req| {
                // The client requests a full status (no known_config_version).
                assert_eq!(serde_json::to_string(&req).unwrap(), r#"{"cmd":"status"}"#);
                Response::ok(make_status(9, false, true, vec!["reddit.com".into()]))
            });
            let store = store_of(&daemon);
            // Receive a slim status for an unknown version (e.g. after daemon restart).
            store.set_status(Ok(make_status(9, true, true, vec![])), true);
            run_until(ctx, || {
                store.status().is_some_and(|s| s.config_version == 9)
            });

            let s = store.status().unwrap();
            assert_eq!(s.config_version, 9);
            assert!(!s.configs_omitted);
            assert_eq!(s.blocks[0].config.websites, vec!["reddit.com"]);
        });
    }

    #[test]
    fn stale_refetch_full_status_does_not_overwrite_newer_generation() {
        in_context(|ctx| {
            let timeout = Duration::from_secs(2);
            let (req_tx, req_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let daemon = MockDaemon::start(move |req| {
                assert_eq!(serde_json::to_string(&req).unwrap(), r#"{"cmd":"status"}"#);
                req_tx.send(()).unwrap();
                release_rx.recv_timeout(timeout).unwrap();
                Response::ok(make_status(
                    9,
                    false,
                    true,
                    vec!["stale.example.com".into()],
                ))
            });
            let store = store_of(&daemon);
            // Trigger refetch_full_status via slim status with unknown config version.
            store.set_status(Ok(make_status(9, true, true, vec![])), true);
            req_rx.recv_timeout(timeout).unwrap();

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
            let (worker_done_tx, worker_done_rx) = std::sync::mpsc::channel();
            let job = move |_: &Client| worker_done_tx.send(()).unwrap();
            store.worker.send_blocking(Box::new(job)).unwrap();
            worker_done_rx.recv_timeout(timeout).unwrap();

            // Drain pending GLib main context tasks so the refetch future runs to completion.
            while ctx.iteration(false) {}

            let s = store.status().unwrap();
            assert_eq!(store.applied_generation.get(), newer_gen);
            assert_eq!(s.config_version, 10);
            assert_eq!(s.blocks[0].config.websites, vec!["fresh.example.com"]);
        });
    }

    #[test]
    fn dispatch_does_not_block_main_thread_when_daemon_is_slow() {
        in_context(|ctx| {
            let daemon = MockDaemon::start(|req| {
                std::thread::sleep(Duration::from_millis(200));
                match req {
                    Request::Status { .. } => Response::ok(versioned_status("1.0")),
                    _ => Response::ok(()),
                }
            });
            let store = store_of(&daemon);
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

            run_until(ctx, || done.get());
            assert!(store.loaded());
            assert!(store.online());
            assert_eq!(store.status().unwrap().version, "1.0");
        });
    }

    #[test]
    fn older_poll_does_not_overwrite_newer_mutation_state() {
        let store = Store::offline();

        // Simulate a poll that started at generation 0.
        let stale_gen = store.generation.load(Ordering::SeqCst);
        // A user mutation advances generation and applies newer state.
        let newer_gen = store.generation.fetch_add(1, Ordering::SeqCst) + 1;
        store.apply_status(newer_gen, Ok(versioned_status("after-mutation")));
        assert_eq!(store.status().unwrap().version, "after-mutation");

        // Now the stale poll arrives with older generation and older state.
        if stale_gen == store.generation.load(Ordering::SeqCst) {
            store.apply_status(stale_gen, Ok(versioned_status("stale-poll")));
        }
        // Even calling apply_status directly with stale_gen must not overwrite.
        store.apply_status(stale_gen, Ok(versioned_status("stale-poll")));
        assert_eq!(store.status().unwrap().version, "after-mutation");
    }

    #[test]
    fn worker_recovers_after_daemon_drops_connection() {
        in_context(|ctx| {
            // Each connection is closed right after one answer.
            let daemon = MockDaemon::start_at(None, 1, |_, conn, _| {
                Response::ok(versioned_status(&format!("conn-{conn}")))
            });
            let store = store_of(&daemon);
            for version in ["conn-0", "conn-1"] {
                wait_for(ctx, |done| store.refresh_then(move || done(())));
                assert_eq!(store.status().unwrap().version, version);
            }
        });
    }

    #[test]
    fn refresh_stats_then_propagates_errors_and_success() {
        in_context(|ctx| {
            let mut calls = 0;
            let daemon = MockDaemon::start(move |_| {
                calls += 1;
                if calls == 1 {
                    Response::err("stats storage unavailable")
                } else {
                    Response::ok(Stats::new())
                }
            });
            let store = store_of(&daemon);
            let err = refresh_stats(ctx, &store).unwrap_err();
            assert!(
                err.to_string().contains("stats storage unavailable"),
                "expected daemon error message, got: {err}"
            );
            assert!(refresh_stats(ctx, &store).is_ok());
        });
    }

    #[test]
    fn refresh_stats_then_deduplicates_unchanged_stats() {
        in_context(|ctx| {
            let mut calls = 0;
            let daemon = MockDaemon::start(move |_| {
                calls += 1;
                // The first two calls return the same Stats, the third updated ones.
                let focus = if calls <= 2 { 900.0 } else { 1500.0 };
                let day = make!(DayStats, focus_seconds: focus);
                Response::ok(Stats::from([("2026-12-16".to_string(), day)]))
            });
            let store = store_of(&daemon);
            store.set_ui_visible(true);
            let ui_calls = Rc::new(Cell::new(0usize));
            let c = ui_calls.clone();
            store.subscribe_ui(move || c.set(c.get() + 1));

            // First refresh: stats changed from empty -> version 1, UI notified.
            refresh_stats(ctx, &store).unwrap();
            assert_eq!(store.stats_version(), 1);
            assert_eq!(ui_calls.get(), 1);
            let first_rc = store.stats();

            // Second refresh: identical stats -> version stays 1, Rc unchanged, UI not notified, on_done still called.
            refresh_stats(ctx, &store).unwrap();
            assert_eq!(store.stats_version(), 1);
            assert_eq!(ui_calls.get(), 1);
            assert!(Rc::ptr_eq(&first_rc, &store.stats()));

            // Third refresh: updated stats -> version increments to 2, UI notified.
            refresh_stats(ctx, &store).unwrap();
            assert_eq!(store.stats_version(), 2);
            assert_eq!(ui_calls.get(), 2);
            assert!(!Rc::ptr_eq(&first_rc, &store.stats()));
        });
    }
}

use super::*;
use deepwork_core::client::OfflineKind;
use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{Capabilities, DayStats, ErrorCode};

/// A status with one block that blocks `site`, or without its settings.
fn status(config_version: u64, site: Option<&str>) -> Status {
    let config = site.map(|site| make!(BlockConfig, name: "Focus", websites: [site]));
    make!(
        Status, version: deepwork_core::VERSION, now: 1_800_000_000.0,
        blocks: [make!(
            BlockStatus, id: "blk-1", active: site.is_none(), enforcing: site.is_none(),
            effective_website_count: 1, config: config.clone().unwrap_or_default(),
        )],
        capabilities: Capabilities::all("Linux"), config_version: config_version,
        configs_omitted: config.is_none(),
    )
}

fn stats(focus: f64) -> Stats {
    [(
        "2026-12-16".to_string(),
        make!(DayStats, focus_seconds: focus, blocked_apps: 2),
    )]
    .into()
}

/// Counts how often listeners are told of news: those that always listen, and
/// those of the window.
fn count_news(store: &Store) -> impl Fn() -> [i32; 2] + use<> {
    let calls: Rc<[Cell<i32>; 2]> = Rc::default();
    let count = |i: usize| with!([calls], move || calls[i].set(calls[i].get() + 1));
    store.subscribe(count(0));
    store.subscribe_ui(count(1));
    move || [calls[0].get(), calls[1].get()]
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
fn keeps_settings_that_an_update_leaves_out() {
    let store = Store::offline();
    store.set_status(Ok(status(2, Some("a.com"))), true);
    assert_eq!(store.known_config_version.load(Ordering::SeqCst), 2);
    assert!(!store.block("blk-1").unwrap().active);
    let before = store.block("blk-1").unwrap().config;
    store.set_status(Ok(status(2, None)), true);
    assert!(!store.status().unwrap().configs_omitted);
    let block = store.block("blk-1").unwrap();
    assert!(block.active && block.enforcing);
    assert!(Arc::ptr_eq(&block.config, &before));
    assert_eq!(
        (block.config.name.as_str(), &block.config.websites[0][..]),
        ("Focus", "a.com")
    );
}

#[test]
fn a_hidden_window_is_only_updated_when_it_shows() {
    let store = Store::offline();
    let news = count_news(&store);
    store.set_ui_visible(false);
    store.set_status(Ok(status(1, Some("a.com"))), true);
    store.set_status(Ok(status(1, None)), true);
    assert_eq!(news(), [2, 0]);
    store.set_ui_visible(true);
    assert_eq!(news(), [2, 1]);
    store.set_status(Ok(status(1, None)), true);
    assert_eq!(news(), [3, 2]);
}

#[test]
fn tells_when_the_mini_timer_or_sound_is_switched() {
    type Switch = (fn(&Store, bool), fn(&Store) -> bool);
    let switches: [Switch; 2] = [
        (Store::set_mini_timer_visible, Store::mini_timer_visible),
        (Store::set_audio_muted, Store::audio_muted),
    ];
    for (set, get) in switches {
        let store = Store::offline();
        let news = count_news(&store);
        assert!(!get(&store));
        for (on, calls) in [(false, 0), (true, 1), (true, 1), (false, 2)] {
            set(&store, on);
            assert_eq!((get(&store), news()[0]), (on, calls));
        }
    }
}

#[test]
fn keeps_the_last_error_until_the_service_answers() {
    let store = Store::offline();
    assert_eq!(store.error(), None);
    let refused = |code| ClientError::Refused {
        message: "Not allowed".into(),
        code,
    };
    let stopped = "the service isn't running. Is DeepWork installed?";
    for (error, kind) in [
        (
            ClientError::ServiceNotRunning,
            Some(OfflineKind::ServiceStopped),
        ),
        (
            ClientError::Unavailable(stopped.into()),
            Some(OfflineKind::ServiceStopped),
        ),
        (
            ClientError::PermissionDenied,
            Some(OfflineKind::PermissionDenied),
        ),
        (
            refused(Some(ErrorCode::Unauthorized)),
            Some(OfflineKind::PermissionDenied),
        ),
        (ClientError::SpoofedService, None),
        (ClientError::Protocol("invalid json".into()), None),
    ] {
        store.set_status(Err(error.clone()), true);
        assert!(!store.online() && store.error().as_ref() == Some(&error));
        assert!(
            kind.is_none_or(|kind| error.offline_kind() == kind),
            "{error:?}"
        );
    }
    // Settings that aren't known and may not be asked for again.
    store.set_status(Ok(status(99, None)), false);
    assert!(!store.online() && matches!(store.error(), Some(ClientError::Protocol(_))));
    store.set_status(Ok(status(1, Some("a.com"))), true);
    assert!(store.online() && store.error().is_none());
}

#[test]
fn statistics_only_count_as_new_when_they_changed() {
    let store = Store::offline();
    store.set_ui_visible(true);
    let news = count_news(&store);
    let mut before = store.stats();
    for (stats, version) in [
        (Stats::new(), 0),
        (stats(1800.0), 1),
        (stats(1800.0), 1),
        (stats(2400.0), 2),
    ] {
        let is_new = store.set_stats(stats);
        assert_eq!(
            (store.stats_version(), news()),
            (version, [version as i32; 2])
        );
        assert_eq!(Rc::ptr_eq(&before, &store.stats()), !is_new);
        before = store.stats();
    }
}

#[test]
fn an_older_answer_does_not_replace_a_newer_one() {
    let store = Store::offline();
    let versioned = |version: &str| Ok(make!(Status, version: version, config_version: 1));
    let old = store.generation.load(Ordering::SeqCst);
    let new = store.generation.fetch_add(1, Ordering::SeqCst) + 1;
    store.apply_status(new, versioned("after"), true);
    store.apply_status(old, versioned("before"), true);
    assert_eq!(store.status().unwrap().version, "after");
}

#[cfg(unix)]
mod with_service {
    use super::*;
    use deepwork_core::protocol::{Request, Response};
    use deepwork_core::testing::MockDaemon;
    use std::sync::mpsc;
    use std::time::Instant;

    const LIMIT: Duration = Duration::from_secs(3);

    /// Runs `test` with a main context of its own.
    fn with_store(daemon: MockDaemon, test: impl FnOnce(&glib::MainContext, &Rc<Store>)) {
        let ctx = glib::MainContext::new();
        let store = Rc::new(Store::with_client(daemon.client()));
        ctx.with_thread_default(|| test(&ctx, &store)).unwrap();
    }

    fn assert_wants_all(request: &Request) {
        assert_eq!(
            serde_json::to_string(request).unwrap(),
            r#"{"cmd":"status"}"#
        );
    }

    #[test]
    fn asks_for_all_settings_after_a_restart_of_the_service() {
        let daemon = MockDaemon::start(|request| {
            assert_wants_all(&request);
            Response::ok(status(9, Some("reddit.com")))
        });
        with_store(daemon, |ctx, store| {
            store.set_status(Ok(status(9, None)), true);
            let start = Instant::now();
            while store.status().is_none_or(|s| s.config_version != 9) {
                assert!(start.elapsed() < LIMIT);
                ctx.iteration(true);
            }
            assert!(!store.status().unwrap().configs_omitted);
            assert_eq!(
                store.block("blk-1").unwrap().config.websites,
                ["reddit.com"]
            );
        });
    }

    #[test]
    fn settings_that_arrive_late_do_not_replace_newer_ones() {
        let (asked, was_asked) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let daemon = MockDaemon::start(move |request| {
            assert_wants_all(&request);
            asked.send(()).unwrap();
            released.recv_timeout(LIMIT).unwrap();
            Response::ok(status(9, Some("stale.example.com")))
        });
        with_store(daemon, |ctx, store| {
            store.set_status(Ok(status(9, None)), true);
            was_asked.recv_timeout(LIMIT).unwrap();
            let newer = store.generation.fetch_add(1, Ordering::SeqCst) + 10;
            store.apply_status(newer, Ok(status(10, Some("fresh.example.com"))), true);
            release.send(()).unwrap();
            ctx.block_on(store.call(|_| Ok(()))).unwrap();
            while ctx.iteration(false) {}
            assert_eq!(store.applied_generation.get(), newer);
            assert_eq!(store.status().unwrap().config_version, 10);
            assert_eq!(
                store.block("blk-1").unwrap().config.websites,
                ["fresh.example.com"]
            );
        });
    }

    #[test]
    fn a_slow_service_does_not_hold_up_the_app() {
        let daemon = MockDaemon::start(|request| {
            std::thread::sleep(Duration::from_millis(200));
            match request {
                Request::Status { .. } => Response::ok(status(1, Some("a.com"))),
                _ => Response::ok(()),
            }
        });
        with_store(daemon, |ctx, store| {
            let start = Instant::now();
            let freeze = store.run(|c| c.freeze(15));
            assert!(start.elapsed() < Duration::from_millis(20) && !store.loaded());
            ctx.block_on(freeze).unwrap();
            assert!(store.loaded() && store.online());
        });
    }

    #[test]
    fn connects_again_after_the_service_closed_the_connection() {
        // Each connection is closed right after one answer.
        let daemon = MockDaemon::start_at(None, 1, |_, conn, _| {
            Response::ok(make!(Status, version: format!("conn-{conn}"), config_version: 1))
        });
        with_store(daemon, |ctx, store| {
            for version in ["conn-0", "conn-1"] {
                ctx.block_on(store.refresh()).unwrap();
                assert_eq!(store.status().unwrap().version, version);
            }
        });
    }

    #[test]
    fn fetches_statistics() {
        let mut answers = [None, Some(900.0), Some(900.0), Some(1500.0)].into_iter();
        let daemon = MockDaemon::start(move |_| match answers.next().unwrap() {
            Some(focus) => Response::ok(stats(focus)),
            None => Response::err("stats storage unavailable"),
        });
        with_store(daemon, |ctx, store| {
            let refresh = || ctx.block_on(store.refresh_stats());
            assert!(
                refresh()
                    .unwrap_err()
                    .to_string()
                    .contains("stats storage unavailable")
            );
            for version in [1, 1, 2] {
                refresh().unwrap();
                assert_eq!(store.stats_version(), version);
            }
        });
    }
}

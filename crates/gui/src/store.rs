//! Shared, polled view of the daemon state.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gtk::glib;

use deepwork_core::client::{Client, ClientError};
use deepwork_core::protocol::{BlockStatus, Event, Stats, Status};

type WorkerJob = Box<dyn FnOnce(&Client) + Send + 'static>;

pub struct Store {
    client: Client,
    worker: async_channel::Sender<WorkerJob>,
    status: RefCell<Option<Status>>,
    stats: RefCell<Stats>,
    error: RefCell<Option<String>>,
    listeners: RefCell<Vec<Box<dyn Fn()>>>,
    /// True once the first status answer (online or offline) has arrived.
    loaded: Cell<bool>,
    /// Counts user-initiated requests and refreshes, so an older answer from
    /// the background poller never overwrites a newer one.
    generation: Arc<AtomicU64>,
    /// Highest generation already applied on the GTK main thread.
    applied_generation: Cell<u64>,
}

/// What the background poller brings back.
enum Polled {
    Status(u64, Result<Status, ClientError>),
    Events(Vec<Event>),
    Stats(Stats),
}

impl Store {
    pub fn new() -> Self {
        Self::with_client(Client::default())
    }

    pub fn with_client(client: Client) -> Self {
        let (worker, rx) = async_channel::unbounded::<WorkerJob>();
        let worker_client = client.clone();
        std::thread::spawn(move || {
            while let Ok(job) = rx.recv_blocking() {
                job(&worker_client);
            }
        });
        Self {
            client,
            worker,
            status: RefCell::new(None),
            stats: RefCell::new(Stats::new()),
            error: RefCell::new(None),
            listeners: RefCell::new(Vec::new()),
            loaded: Cell::new(false),
            generation: Arc::default(),
            applied_generation: Cell::new(0),
        }
    }

    pub fn status(&self) -> Option<Status> {
        self.status.borrow().clone()
    }

    /// What the service supports on this OS. Until it has answered (or if
    /// it is too old to say), assume everything.
    pub fn capabilities(&self) -> deepwork_core::protocol::Capabilities {
        self.status
            .borrow()
            .as_ref()
            .map(|s| s.capabilities.clone())
            .filter(|c| !c.os.is_empty())
            .unwrap_or_else(|| deepwork_core::protocol::Capabilities::all(""))
    }

    pub fn stats(&self) -> Stats {
        self.stats.borrow().clone()
    }

    pub fn loaded(&self) -> bool {
        self.loaded.get()
    }

    pub fn online(&self) -> bool {
        self.status.borrow().is_some()
    }

    pub fn block(&self, id: &str) -> Option<BlockStatus> {
        self.status
            .borrow()
            .as_ref()?
            .blocks
            .iter()
            .find(|b| b.id == id)
            .cloned()
    }

    /// Register a callback run after every refresh.
    pub fn subscribe(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    /// Ask the service for fresh status on the background worker.
    pub fn refresh(self: &Rc<Self>) {
        self.refresh_then(|| {});
    }

    /// Ask the service for fresh status on the background worker and invoke
    /// `on_done` on the GTK main thread once applied.
    pub fn refresh_then(self: &Rc<Self>, on_done: impl FnOnce() + 'static) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let generation = self.generation.clone();
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.worker.send_blocking(Box::new(move |client| {
            let worker_gen = generation.fetch_add(1, Ordering::SeqCst) + 1;
            let status = client.status();
            let _ = tx.send_blocking((worker_gen, status));
        }));
        let store = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let Ok((worker_gen, status)) = rx.recv().await
                && let Some(store) = store.upgrade()
            {
                store.apply_status(worker_gen, status);
                on_done();
            }
        });
    }

    /// Run a daemon RPC on the background worker, fetch fresh status on the
    /// same worker thread, apply it on the GTK main thread, and invoke
    /// `on_done` with the RPC result.
    pub fn run_and_refresh<T: Send + 'static>(
        self: &Rc<Self>,
        op: impl FnOnce(&Client) -> Result<T, ClientError> + Send + 'static,
        on_done: impl FnOnce(Result<T, ClientError>) + 'static,
    ) {
        // Invalidate any background poll that started before this user action.
        self.generation.fetch_add(1, Ordering::SeqCst);
        let generation = self.generation.clone();
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.worker.send_blocking(Box::new(move |client| {
            let result = op(client);
            // Invalidate any background poll that started while `op` was running.
            let worker_gen = generation.fetch_add(1, Ordering::SeqCst) + 1;
            let status = match &result {
                Err(ClientError::Unavailable(e)) => Err(ClientError::Unavailable(e.clone())),
                _ => client.status(),
            };
            let _ = tx.send_blocking((result, worker_gen, status));
        }));
        let store = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let Ok((result, worker_gen, status)) = rx.recv().await
                && let Some(store) = store.upgrade()
            {
                store.apply_status(worker_gen, status);
                on_done(result);
            }
        });
    }

    /// Keep asking the service for news on another thread, so a slow answer
    /// never holds up the window: the status every second, new events
    /// (passed to `on_events`) every two, statistics every thirty.
    pub fn poll_in_background(self: &Rc<Self>, on_events: impl Fn(Vec<Event>) + 'static) {
        let (tx, rx) = async_channel::unbounded();
        let client = self.client.clone();
        let generation = self.generation.clone();
        // The last event seen; the first answer only sets it, so old events
        // don't produce a burst of notifications.
        let mut since: Option<u64> = None;
        std::thread::spawn(move || {
            for tick in 1u64.. {
                std::thread::sleep(Duration::from_secs(1));
                let generation = generation.load(Ordering::SeqCst);
                let mut out = vec![Polled::Status(generation, client.status())];
                if tick % 2 == 0
                    && let Ok(events) = client.events(since.unwrap_or(0))
                {
                    let seen = since.is_some();
                    since = events.last().map(|e| e.seq).or(since).or(Some(0));
                    if seen && !events.is_empty() {
                        out.push(Polled::Events(events));
                    }
                }
                if tick % 30 == 0
                    && let Ok(stats) = client.stats(60)
                {
                    out.push(Polled::Stats(stats));
                }
                for msg in out {
                    if tx.send_blocking(msg).is_err() {
                        return; // the app has quit
                    }
                }
            }
        });
        let store = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                let Some(store) = store.upgrade() else { break };
                match msg {
                    Polled::Status(generation, r) => {
                        if generation == store.generation.load(Ordering::SeqCst) {
                            store.apply_status(generation, r);
                        }
                    }
                    Polled::Events(events) => on_events(events),
                    Polled::Stats(stats) => {
                        store.stats.replace(stats);
                        store.notify_listeners();
                    }
                }
            }
        });
    }

    fn apply_status(&self, generation: u64, r: Result<Status, ClientError>) {
        if generation < self.applied_generation.get() {
            return;
        }
        self.applied_generation.set(generation);
        self.set_status(r);
    }

    fn set_status(&self, r: Result<Status, ClientError>) {
        self.loaded.set(true);
        match r {
            Ok(s) => {
                self.status.replace(Some(s));
                self.error.replace(None);
            }
            Err(e) => {
                self.status.replace(None);
                self.error.replace(Some(match e {
                    ClientError::Unavailable(m) => m,
                    other => other.to_string(),
                }));
            }
        }
        self.notify_listeners();
    }

    fn notify_listeners(&self) {
        // Clone the list of listeners isn't possible (Box<dyn Fn>), so hold a
        // shared borrow; listeners must not subscribe while being notified.
        for l in self.listeners.borrow().iter() {
            l();
        }
    }

    pub fn refresh_stats(self: &Rc<Self>) {
        self.refresh_stats_then(|| {});
    }

    pub fn refresh_stats_then(self: &Rc<Self>, on_done: impl FnOnce() + 'static) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.worker.send_blocking(Box::new(move |client| {
            let stats = client.stats(60);
            let _ = tx.send_blocking(stats);
        }));
        let store = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let Ok(stats) = rx.recv().await
                && let Some(store) = store.upgrade()
            {
                if let Ok(s) = stats {
                    store.stats.replace(s);
                    store.notify_listeners();
                }
                on_done();
            }
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::time::Instant;

    use deepwork_core::protocol::{Capabilities, HardcoreStatus, NetStatus, Request, Response};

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

    fn make_status(version: &str) -> Status {
        Status {
            now: 1000.0,
            blocks: vec![],
            settings: deepwork_core::model::Settings::default(),
            frozen_until: 0.0,
            net: NetStatus::default(),
            hardcore: HardcoreStatus::default(),
            capabilities: Capabilities::all("Linux"),
            version: version.to_string(),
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
                                    Request::Status => Response::ok(
                                        serde_json::to_value(make_status("1.0")).unwrap(),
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
        store.apply_status(newer_gen, Ok(make_status("after-mutation")));
        assert_eq!(store.status().unwrap().version, "after-mutation");

        // Now the stale poll arrives with older generation and older state.
        if stale_gen == store.generation.load(Ordering::SeqCst) {
            store.apply_status(stale_gen, Ok(make_status("stale-poll")));
        }
        // Even calling apply_status directly with stale_gen must not overwrite.
        store.apply_status(stale_gen, Ok(make_status("stale-poll")));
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
                                    serde_json::to_value(make_status(&format!("conn-{conn}")))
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
}

//! Shared, polled view of the daemon state.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gtk::glib;

use deepwork_core::client::{self, Client, ClientError};
use deepwork_core::model::{BlockConfig, CustomList};
use deepwork_core::protocol::{BlockStatus, Event, SessionHistoryPage, Stats, Status};

type WorkerJob = Box<dyn FnOnce(&Client) + Send + 'static>;

fn fetch_slim_status(
    client: &Client,
    known_config_version: &AtomicU64,
) -> Result<Status, ClientError> {
    let known = known_config_version.load(Ordering::SeqCst);
    let req_ver = (known != 0).then_some(known);
    client.status_since(req_ver)
}

pub struct Store {
    client: Client,
    worker: async_channel::Sender<WorkerJob>,
    status: RefCell<Option<Rc<Status>>>,
    stats: RefCell<Rc<Stats>>,
    stats_version: Cell<u64>,
    error: RefCell<Option<ClientError>>,
    /// Always-active callbacks (e.g. system tray icon).
    listeners: RefCell<Vec<Box<dyn Fn()>>>,
    /// Window and page callbacks, skipped while the main window is hidden.
    ui_listeners: RefCell<Vec<Box<dyn Fn()>>>,
    ui_visible: Cell<bool>,
    mini_timer_visible: Cell<bool>,
    audio_muted: Cell<bool>,
    /// True once the first status answer (online or offline) has arrived.
    loaded: Cell<bool>,
    /// Counts user-initiated requests and refreshes, so an older answer from
    /// the background poller never overwrites a newer one.
    generation: Arc<AtomicU64>,
    /// Highest generation already applied on the GTK main thread.
    applied_generation: Cell<u64>,
    /// Last `config_version` cached in `status` (0 = unknown or legacy daemon).
    known_config_version: Arc<AtomicU64>,
}

/// What the background poller brings back.
enum Polled {
    Status(u64, Box<Result<Status, ClientError>>),
    Events(Vec<Event>),
    Stats(Stats),
}

impl Store {
    pub fn new() -> Self {
        Self::with_client(Client::default())
    }

    pub fn with_client(client: Client) -> Self {
        let (worker, rx) = async_channel::unbounded::<WorkerJob>();
        std::thread::spawn(with!([worker_client = client], move || {
            while let Ok(job) = rx.recv_blocking() {
                job(&worker_client);
            }
        }));
        Self {
            client,
            worker,
            status: RefCell::new(None),
            stats: RefCell::new(Rc::new(Stats::new())),
            stats_version: Cell::new(0),
            error: RefCell::new(None),
            listeners: RefCell::new(Vec::new()),
            ui_listeners: RefCell::new(Vec::new()),
            ui_visible: Cell::new(false),
            mini_timer_visible: Cell::new(false),
            audio_muted: Cell::new(false),
            loaded: Cell::new(false),
            generation: Arc::default(),
            applied_generation: Cell::new(0),
            known_config_version: Arc::default(),
        }
    }

    pub fn status(&self) -> Option<Rc<Status>> {
        self.status.borrow().clone()
    }

    pub fn error(&self) -> Option<ClientError> {
        self.error.borrow().clone()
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

    pub fn stats(&self) -> Rc<Stats> {
        Rc::clone(&self.stats.borrow())
    }

    pub fn stats_version(&self) -> u64 {
        self.stats_version.get()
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

    pub fn custom_lists(&self) -> Vec<CustomList> {
        self.status
            .borrow()
            .as_ref()
            .map(|s| s.custom_lists.clone())
            .unwrap_or_default()
    }

    /// Register a callback run after every refresh (even when the window is hidden).
    pub fn subscribe(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    /// Register a window/page callback skipped while the main window is hidden
    /// to the tray, and run immediately when the window becomes visible again.
    pub fn subscribe_ui(&self, f: impl Fn() + 'static) {
        self.ui_listeners.borrow_mut().push(Box::new(f));
    }

    /// Whether the main window is currently visible.
    pub fn ui_visible(&self) -> bool {
        self.ui_visible.get()
    }

    /// Track whether the main window is visible. Transitioning to visible
    /// immediately notifies all UI subscribers with the latest state.
    pub fn set_ui_visible(&self, visible: bool) {
        let was = self.ui_visible.replace(visible);
        if visible && !was {
            self.notify_ui();
        }
    }

    /// Whether the floating mini-timer window is currently visible.
    pub fn mini_timer_visible(&self) -> bool {
        self.mini_timer_visible.get()
    }

    /// Track whether the floating mini-timer window is visible, notifying
    /// listeners on transitions so tray and header toggles stay in sync.
    pub fn set_mini_timer_visible(&self, visible: bool) {
        let was = self.mini_timer_visible.replace(visible);
        if visible != was {
            self.notify_listeners();
        }
    }

    /// Whether app audio (chimes and ambient soundscapes) is currently muted.
    pub fn audio_muted(&self) -> bool {
        self.audio_muted.get()
    }

    /// Track whether app audio is muted, notifying listeners on transitions so
    /// the system tray menu stays in sync.
    pub fn set_audio_muted(&self, muted: bool) {
        let was = self.audio_muted.replace(muted);
        if muted != was {
            self.notify_listeners();
        }
    }

    /// Ask the service for fresh status on the background worker.
    pub fn refresh(self: &Rc<Self>) {
        self.refresh_then(|| {});
    }

    /// Ask the service for fresh status on the background worker and invoke
    /// `on_done` on the GTK main thread once applied.
    pub fn refresh_then(self: &Rc<Self>, on_done: impl FnOnce() + 'static) {
        self.dispatch_status(
            true,
            |_| {},
            with!(
                [known_config_version = self.known_config_version],
                move |client, _| fetch_slim_status(client, &known_config_version)
            ),
            move |_| on_done(),
        );
    }

    /// Run a daemon RPC on the background worker, fetch fresh status on the
    /// same worker thread, apply it on the GTK main thread, and invoke
    /// `on_done` with the RPC result.
    pub fn run_and_refresh<T: Send + 'static>(
        self: &Rc<Self>,
        op: impl FnOnce(&Client) -> Result<T, ClientError> + Send + 'static,
        on_done: impl FnOnce(Result<T, ClientError>) + 'static,
    ) {
        self.dispatch_status(
            true,
            op,
            with!(
                [known_config_version = self.known_config_version],
                move |client, result| match result {
                    Err(e) if e.is_connection_error() => Err(e.clone()),
                    _ => fetch_slim_status(client, &known_config_version),
                }
            ),
            on_done,
        );
    }

    /// Dispatch work and a status fetch on the background worker with
    /// generation gating, applying the resulting status on the GTK main thread
    /// before invoking `on_done`.
    fn dispatch_status<T: Send + 'static>(
        self: &Rc<Self>,
        allow_refetch: bool,
        work: impl FnOnce(&Client) -> T + Send + 'static,
        fetch_status: impl FnOnce(&Client, &T) -> Result<Status, ClientError> + Send + 'static,
        on_done: impl FnOnce(T) + 'static,
    ) {
        // Invalidate any background poll that started before this action.
        self.generation.fetch_add(1, Ordering::SeqCst);
        let generation = self.generation.clone();
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.worker.send_blocking(Box::new(move |client| {
            let result = work(client);
            // Invalidate any background poll that started while `work` was running.
            let worker_gen = generation.fetch_add(1, Ordering::SeqCst) + 1;
            let status = fetch_status(client, &result);
            let _ = tx.send_blocking((result, worker_gen, status));
        }));
        let store = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let Ok((result, worker_gen, status)) = rx.recv().await
                && let Some(store) = store.upgrade()
            {
                store.apply_status_with_refetch(worker_gen, status, allow_refetch);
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
        let known_config_version = self.known_config_version.clone();
        // The last event seen; the first answer only sets it, so old events
        // don't produce a burst of notifications.
        let mut since: Option<u64> = None;
        std::thread::spawn(move || {
            for tick in 1u64.. {
                std::thread::sleep(Duration::from_secs(1));
                let generation = generation.load(Ordering::SeqCst);
                let mut out = vec![Polled::Status(
                    generation,
                    Box::new(fetch_slim_status(&client, &known_config_version)),
                )];
                if tick % 2 == 0
                    && let Ok(events) = client.events(0)
                {
                    let latest_seq = events.last().map(|e| e.seq).unwrap_or(0);
                    match since {
                        None => {
                            // First successful poll only records the tail so historical events
                            // in the daemon's buffer do not trigger stale notifications or hooks.
                            since = Some(latest_seq);
                        }
                        Some(prev) => {
                            let effective_since = if latest_seq < prev { 0 } else { prev };
                            let fresh: Vec<Event> = events
                                .into_iter()
                                .filter(|e| e.seq > effective_since)
                                .collect();
                            since = fresh.last().map(|e| e.seq).or(Some(effective_since));
                            if !fresh.is_empty() {
                                out.push(Polled::Events(fresh));
                            }
                        }
                    }
                }
                if tick % 30 == 0
                    && let Ok(stats) = client.stats(400)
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
                            store.apply_status(generation, *r);
                        }
                    }
                    Polled::Events(events) => on_events(events),
                    Polled::Stats(stats) => {
                        store.set_stats(stats);
                    }
                }
            }
        });
    }

    fn apply_status(self: &Rc<Self>, generation: u64, r: Result<Status, ClientError>) {
        self.apply_status_with_refetch(generation, r, true);
    }

    fn apply_status_with_refetch(
        self: &Rc<Self>,
        generation: u64,
        r: Result<Status, ClientError>,
        allow_refetch: bool,
    ) {
        if generation < self.applied_generation.get() {
            return;
        }
        self.applied_generation.set(generation);
        self.set_status(r, allow_refetch);
    }

    pub(crate) fn set_status(self: &Rc<Self>, r: Result<Status, ClientError>, allow_refetch: bool) {
        self.loaded.set(true);
        match r {
            Ok(mut s) => {
                if s.configs_omitted {
                    if !self.merge_cached_configs(&mut s) {
                        self.known_config_version.store(0, Ordering::SeqCst);
                        if allow_refetch {
                            self.refetch_full_status();
                            return;
                        }
                        self.status.replace(None);
                        self.error.replace(Some(ClientError::Protocol(
                            "Received slim status for unknown config version".into(),
                        )));
                        self.notify_listeners();
                        return;
                    }
                    s.configs_omitted = false;
                }
                self.known_config_version
                    .store(s.config_version, Ordering::SeqCst);
                self.status.replace(Some(Rc::new(s)));
                self.error.replace(None);
            }
            Err(e) => {
                self.known_config_version.store(0, Ordering::SeqCst);
                self.status.replace(None);
                self.error.replace(Some(e));
            }
        }
        self.notify_listeners();
    }

    /// Fetch a full `Status` (with `known_config_version: None`) on the
    /// background worker when a slim status arrives for an unknown config
    /// version (e.g. after a daemon restart).
    fn refetch_full_status(self: &Rc<Self>) {
        self.dispatch_status(false, |_| {}, |client, _| client.status(), |_| {});
    }

    /// Merge cached `BlockConfig`s from the previous `Rc<Status>` into a slim
    /// status update. Moves configs out without cloning when no subscriber
    /// holds an extra `Rc` reference (the steady-state case).
    fn merge_cached_configs(&self, slim: &mut Status) -> bool {
        if slim.config_version == 0 {
            return false;
        }
        let Some(prev_rc) = self.status.borrow_mut().take() else {
            return false;
        };
        if prev_rc.config_version != slim.config_version {
            return false;
        }
        match Rc::try_unwrap(prev_rc) {
            Ok(prev) => {
                let mut map: HashMap<String, BlockConfig> =
                    prev.blocks.into_iter().map(|b| (b.id, b.config)).collect();
                for b in &mut slim.blocks {
                    let Some(cfg) = map.remove(&b.id) else {
                        return false;
                    };
                    b.config = cfg;
                }
                slim.custom_lists = prev.custom_lists;
                true
            }
            Err(prev_rc) => {
                let map: HashMap<&str, &BlockConfig> = prev_rc
                    .blocks
                    .iter()
                    .map(|b| (b.id.as_str(), &b.config))
                    .collect();
                for b in &mut slim.blocks {
                    let Some(cfg) = map.get(b.id.as_str()) else {
                        return false;
                    };
                    b.config = (*cfg).clone();
                }
                slim.custom_lists = prev_rc.custom_lists.clone();
                true
            }
        }
    }

    pub(crate) fn set_stats(&self, stats: Stats) -> bool {
        if **self.stats.borrow() == stats {
            return false;
        }
        self.stats.replace(Rc::new(stats));
        self.stats_version
            .set(self.stats_version.get().wrapping_add(1));
        self.notify_listeners();
        true
    }

    fn notify_listeners(&self) {
        // Clone the list of listeners isn't possible (Box<dyn Fn>), so hold a
        // shared borrow; listeners must not subscribe while being notified.
        for l in self.listeners.borrow().iter() {
            l();
        }
        if self.ui_visible.get() {
            self.notify_ui();
        }
    }

    fn notify_ui(&self) {
        for l in self.ui_listeners.borrow().iter() {
            l();
        }
    }

    pub fn refresh_stats(self: &Rc<Self>) {
        self.refresh_stats_then(|_| {});
    }

    pub fn fetch_stats_filtered(
        self: &Rc<Self>,
        days: u32,
        start_date: Option<String>,
        end_date: Option<String>,
        block_id: Option<String>,
        on_done: impl FnOnce(Result<Stats, ClientError>) + 'static,
    ) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.worker.send_blocking(Box::new(move |client| {
            let _ = tx.send_blocking(client.stats_filtered(days, start_date, end_date, block_id));
        }));
        glib::spawn_future_local(async move {
            if let Ok(stats) = rx.recv().await {
                on_done(stats);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fetch_session_history(
        self: &Rc<Self>,
        limit: u32,
        offset: u32,
        block_id: Option<String>,
        start_date: Option<String>,
        end_date: Option<String>,
        query: Option<String>,
        on_done: impl FnOnce(Result<SessionHistoryPage, ClientError>) + 'static,
    ) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.worker.send_blocking(Box::new(move |client| {
            let _ = tx.send_blocking(client.session_history(
                start_date,
                end_date,
                block_id,
                query,
                offset as usize,
                limit as usize,
            ));
        }));
        glib::spawn_future_local(async move {
            if let Ok(page) = rx.recv().await {
                on_done(page);
            }
        });
    }

    pub fn update_session_note(
        self: &Rc<Self>,
        id: String,
        note: String,
        on_done: impl FnOnce(Result<(), ClientError>) + 'static,
    ) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.worker.send_blocking(Box::new(move |client| {
            let _ = tx.send_blocking(client.update_session_note(&id, &note).map(|_| ()));
        }));
        glib::spawn_future_local(async move {
            if let Ok(res) = rx.recv().await {
                on_done(res);
            }
        });
    }

    pub fn refresh_stats_then(self: &Rc<Self>, on_done: impl FnOnce(client::Result<()>) + 'static) {
        let (tx, rx) = async_channel::bounded(1);
        if self
            .worker
            .send_blocking(Box::new(move |client| {
                let stats = client.stats(400);
                let _ = tx.send_blocking(stats);
            }))
            .is_err()
        {
            on_done(Err(ClientError::Unavailable(
                "background worker stopped".into(),
            )));
            return;
        }
        let store = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            match rx.recv().await {
                Ok(Ok(s)) => {
                    if let Some(store) = store.upgrade() {
                        store.set_stats(s);
                    }
                    on_done(Ok(()));
                }
                Ok(Err(e)) => on_done(Err(e)),
                Err(_) => on_done(Err(ClientError::Unavailable(
                    "statistics refresh cancelled".into(),
                ))),
            }
        });
    }
}

#[cfg(test)]
mod tests;

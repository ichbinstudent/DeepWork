//! Shared, polled view of the daemon state.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gtk::glib;

use deepwork_core::client::{Client, ClientError};
use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{BlockStatus, Event, Stats, Status};

pub struct Store {
    pub client: Client,
    status: RefCell<Option<Rc<Status>>>,
    stats: RefCell<Stats>,
    error: RefCell<Option<String>>,
    /// Always-active callbacks (e.g. system tray icon).
    listeners: RefCell<Vec<Box<dyn Fn()>>>,
    /// Window and page callbacks, skipped while the main window is hidden.
    ui_listeners: RefCell<Vec<Box<dyn Fn()>>>,
    ui_visible: Cell<bool>,
    /// Counts direct refreshes, so an older answer from the background
    /// poller doesn't overwrite a newer one.
    generation: Arc<AtomicU64>,
    /// Last `config_version` cached in `status` (0 = unknown or legacy daemon).
    known_config_version: Arc<AtomicU64>,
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
        Self {
            client,
            status: RefCell::new(None),
            stats: RefCell::new(Stats::new()),
            error: RefCell::new(None),
            listeners: RefCell::new(Vec::new()),
            ui_listeners: RefCell::new(Vec::new()),
            ui_visible: Cell::new(false),
            generation: Arc::default(),
            known_config_version: Arc::default(),
        }
    }

    pub fn status(&self) -> Option<Rc<Status>> {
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

    /// Register a callback run after every refresh (even when the window is hidden).
    pub fn subscribe(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    /// Register a window/page callback skipped while the main window is hidden
    /// to the tray, and run immediately when the window becomes visible again.
    pub fn subscribe_ui(&self, f: impl Fn() + 'static) {
        self.ui_listeners.borrow_mut().push(Box::new(f));
    }

    /// Track whether the main window is visible. Transitioning to visible
    /// immediately notifies all UI subscribers with the latest state.
    pub fn set_ui_visible(&self, visible: bool) {
        let was = self.ui_visible.replace(visible);
        if visible && !was {
            self.notify_ui();
        }
    }

    fn fetch_status(&self) -> Result<Status, ClientError> {
        let known = self.known_config_version.load(Ordering::SeqCst);
        let req_ver = (known != 0).then_some(known);
        self.client.status_since(req_ver)
    }

    /// Ask the service now (after the user changed something).
    pub fn refresh(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.set_status(self.fetch_status());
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
                let known = known_config_version.load(Ordering::SeqCst);
                let req_ver = (known != 0).then_some(known);
                let mut out = vec![Polled::Status(generation, client.status_since(req_ver))];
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
                            store.set_status(r);
                        }
                    }
                    Polled::Events(events) => on_events(events),
                    Polled::Stats(stats) => {
                        store.stats.replace(stats);
                    }
                }
            }
        });
    }

    fn set_status(&self, r: Result<Status, ClientError>) {
        self.apply_status(r, true);
    }

    fn apply_status(&self, r: Result<Status, ClientError>, allow_refetch: bool) {
        match r {
            Ok(mut s) => {
                if s.configs_omitted {
                    if !self.merge_cached_configs(&mut s) {
                        self.known_config_version.store(0, Ordering::SeqCst);
                        if allow_refetch {
                            self.apply_status(self.client.status(), false);
                            return;
                        }
                        self.status.replace(None);
                        self.error.replace(Some(
                            "Received slim status for unknown config version".into(),
                        ));
                        self.notify_all();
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
                self.error.replace(Some(match e {
                    ClientError::Unavailable(m) => m,
                    other => other.to_string(),
                }));
            }
        }
        self.notify_all();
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
                true
            }
        }
    }

    fn notify_all(&self) {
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

    pub fn refresh_stats(&self) {
        if let Ok(s) = self.client.stats(60) {
            self.stats.replace(s);
        }
    }
}

#[cfg(test)]
mod tests;

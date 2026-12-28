//! Keeps the blocks the same as on the user's other computers, as long as the app runs,
//! with or without its window. A thread does what [`deepwork_core::sync`] is about.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use deepwork_core::client::Client;
use deepwork_core::sync::{
    self, Computer, Engine, Histories, PlaceConfig, Report, SyncCode, Where,
};
use gtk::gio;

use crate::util::{Debounce, spawn};

/// How often the computers exchange what changed.
const EVERY: Duration = Duration::from_secs(5);
/// Milliseconds until it's tried again after sync couldn't start.
const RETRY: u64 = 30_000;

#[derive(Debug, Clone, PartialEq)]
pub enum SyncState {
    /// This app belongs to another service than the user's, e.g. to try something out.
    Unavailable,
    Off,
    /// The user turned it on, but it doesn't start.
    Failed(String),
    On(Rc<Link>),
}

/// How this computer and the others are connected.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub place: PlaceConfig,
    pub code: SyncCode,
    pub computer: Computer,
    pub shares_sessions: bool,
    /// `None` until somebody looked.
    pub report: Option<Report>,
    /// The statistics of the others.
    pub histories: Histories,
}

impl Link {
    fn new(engine: &Engine, report: Option<Report>) -> Self {
        let memory = engine.memory();
        Self {
            place: memory.place.clone(),
            code: memory.code(),
            computer: memory.computer.clone(),
            shares_sessions: memory.shares_sessions,
            report,
            histories: engine.histories().clone(),
        }
    }
}

/// Whose statistics there are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Everyone {
    /// The name of this computer.
    pub this: String,
    pub others: Histories,
}

type Reply<T> = async_channel::Sender<T>;

/// What the user wants the thread to do.
enum Order {
    Hurry(Reply<Report>),
    ShareSessions(bool),
    Forget(Computer, Reply<Result<(), String>>),
}

struct Worker {
    /// The thread ends without it.
    orders: mpsc::Sender<Order>,
    thread: JoinHandle<()>,
}

/// Whether this computer syncs, and the thread that does it.
pub struct SyncControl {
    client: Client,
    memory: Option<PathBuf>,
    state: RefCell<SyncState>,
    worker: RefCell<Option<Worker>>,
    retry: Debounce,
    /// What shows its state.
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl SyncControl {
    pub fn new(client: Client) -> Rc<Self> {
        // Tests must not touch what the user has.
        let memory = if cfg!(test) {
            None
        } else {
            sync::memory_path()
        };
        Self::with(client, memory)
    }

    pub(crate) fn with(client: Client, memory: Option<PathBuf>) -> Rc<Self> {
        let state = if memory.is_some() {
            SyncState::Off
        } else {
            SyncState::Unavailable
        };
        Rc::new(Self {
            client,
            memory,
            state: RefCell::new(state),
            worker: RefCell::default(),
            retry: Debounce::new(RETRY),
            listeners: RefCell::default(),
        })
    }

    /// Calls `f` when something changed.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Rc::new(f));
    }

    pub fn state(&self) -> SyncState {
        self.state.borrow().clone()
    }

    /// Who counts apart from the service of this computer. Nobody if sync is off.
    pub fn everyone(&self) -> Everyone {
        match &*self.state.borrow() {
            SyncState::On(link) => Everyone {
                this: link.computer.name.clone(),
                others: link.histories.clone(),
            },
            _ => Everyone::default(),
        }
    }

    fn set(&self, state: SyncState) {
        if self.state.replace(state.clone()) != state {
            let listeners = self.listeners.borrow().clone();
            listeners.iter().for_each(|f| f());
        }
    }

    /// Starts to sync if the user turned it on, in here or with `deepworkctl`.
    pub fn start(self: &Rc<Self>) {
        let Some(memory) = &self.memory else { return };
        if self.worker.borrow().is_some() {
            return;
        }
        match Engine::open(memory) {
            Ok(Some(engine)) => self.run(engine),
            Ok(None) => self.set(SyncState::Off),
            Err(error) => {
                self.set(SyncState::Failed(error));
                self.retry.run(weak!([control = self], || control.start()));
            }
        }
    }

    fn run(self: &Rc<Self>, engine: Engine) {
        self.retry.cancel();
        let (orders, todo) = mpsc::channel();
        let (tell, news) = async_channel::unbounded();
        self.set(SyncState::On(Rc::new(Link::new(&engine, None))));
        let client = self.client.clone();
        let thread = thread::spawn(move || work(engine, &client, &todo, &tell));
        self.worker.replace(Some(Worker { orders, thread }));
        let control = Rc::downgrade(self);
        spawn(async move {
            while let Ok(link) = news.recv().await {
                match control.upgrade() {
                    Some(control) if control.worker.borrow().is_some() => {
                        control.set(SyncState::On(Rc::new(link)));
                    }
                    _ => return,
                }
            }
        });
    }

    /// Turns sync on, see [`sync::set_up`].
    pub async fn set_up(
        self: &Rc<Self>,
        place: Where,
        code: Option<SyncCode>,
    ) -> Result<(), String> {
        let Some(memory) = self.memory.clone() else {
            return Err("This app can't sync".into());
        };
        let task = gio::spawn_blocking(move || sync::set_up(&memory, place, code));
        let engine = task.await.unwrap_or_else(|_| Err(CRASHED.into()))?;
        self.run(engine);
        Ok(())
    }

    /// Turns sync off. The blocks stay.
    pub async fn turn_off(self: &Rc<Self>) -> Result<(), String> {
        let Some(memory) = self.memory.clone() else {
            return Ok(());
        };
        let worker = self.worker.take();
        let task = gio::spawn_blocking(move || {
            if let Some(Worker { orders, thread }) = worker {
                drop(orders);
                let _ = thread.join();
            }
            sync::turn_off(&memory)
        });
        let result = task.await.unwrap_or_else(|_| Err(CRASHED.into()));
        // Off, unless that failed.
        self.start();
        result
    }

    fn order(&self, order: Order) {
        if let Some(worker) = &*self.worker.borrow() {
            // It only ends when it's told to.
            let _ = worker.orders.send(order);
        }
    }

    /// Looks for news right away. Returns how that went.
    pub async fn hurry(&self) -> Option<Report> {
        let (tell, report) = async_channel::bounded(1);
        self.order(Order::Hurry(tell));
        report.recv().await.ok()
    }

    /// Whether sessions run on all of the computers.
    pub fn share_sessions(&self, on: bool) {
        self.order(Order::ShareSessions(on));
    }

    /// Removes a computer that isn't used any more.
    pub async fn forget(&self, computer: Computer) -> Result<(), String> {
        let (tell, result) = async_channel::bounded(1);
        self.order(Order::Forget(computer, tell));
        result.recv().await.unwrap_or(Ok(()))
    }
}

const CRASHED: &str = "Something went wrong. Try it again.";

fn work(
    mut engine: Engine,
    client: &Client,
    orders: &mpsc::Receiver<Order>,
    news: &async_channel::Sender<Link>,
) {
    let mut asked: Option<Reply<Report>> = None;
    loop {
        let report = engine.cycle(client, deepwork_core::now());
        if let Some(asked) = asked.take() {
            let _ = asked.send_blocking(report.clone());
        }
        if news
            .send_blocking(Link::new(&engine, Some(report)))
            .is_err()
        {
            return;
        }
        match orders.recv_timeout(EVERY) {
            Ok(Order::Hurry(reply)) => {
                engine.hurry();
                asked = Some(reply);
            }
            Ok(Order::ShareSessions(on)) => engine.share_sessions(on),
            Ok(Order::Forget(computer, reply)) => {
                let _ = reply.send_blocking(engine.forget(&computer));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests;

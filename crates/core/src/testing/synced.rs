use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::{MockDaemon, TempDir, temp_dir};
use crate::client::Client;
use crate::model::{BlockConfig, LockKind};
use crate::now;
use crate::protocol::{Request, Response, SessionHistoryPage};
use crate::sync::{
    Engine, History, Report, SharedBlock, SyncChange, SyncCode, SyncConfigs, SyncState, Where,
    set_up,
};

/// A computer with a service that has blocks and takes over those of others, and with
/// what sync remembers there.
pub struct Machine {
    daemon: MockDaemon,
    state: Arc<Mutex<SyncState>>,
    history: Arc<Mutex<History>>,
    home: TempDir,
}

impl Machine {
    pub fn new(blocks: &[&str]) -> Self {
        let block = |name: &&str| {
            let config = make!(
                BlockConfig, name: name.to_string(), websites: ["example.com"],
                lock: LockKind::None,
            );
            (format!("blk-{name}"), make!(SharedBlock, config: config))
        };
        let home = temp_dir();
        let blocks: BTreeMap<_, _> = blocks.iter().map(block).collect();
        let state = Arc::new(Mutex::new(make!(
            SyncState, store_id: home.display().to_string(), config_tag: "1",
            configs: Some(make!(SyncConfigs, blocks: blocks)),
        )));
        let history = Arc::new(Mutex::new(History::default()));
        let served = (state.clone(), history.clone());
        let daemon = MockDaemon::start(move |request| {
            let (mut state, history) = (served.0.lock().unwrap(), served.1.lock().unwrap());
            let put = match request {
                Request::SyncState { .. } => return Response::ok(&*state),
                Request::Stats { .. } => return Response::ok(&history.days),
                Request::SessionHistory { .. } => {
                    let sessions = history.sessions.clone();
                    let total = sessions.len();
                    return Response::ok(
                        make!(SessionHistoryPage, sessions: sessions, total: total),
                    );
                }
                Request::SyncApply { change } => change,
                other => panic!("{other:?}"),
            };
            let SyncChange::PutBlock { id, block } = put else {
                panic!("{put:?}");
            };
            state.configs.as_mut().unwrap().blocks.insert(id, *block);
            Response::ok(())
        });
        Self {
            daemon,
            state,
            history,
            home,
        }
    }

    /// Changes its statistics and sessions.
    pub fn count(&self, change: impl FnOnce(&mut History)) {
        change(&mut self.history.lock().unwrap());
    }

    pub fn client(&self) -> Client {
        self.daemon.client()
    }

    /// Where sync keeps what it knows.
    pub fn memory(&self) -> PathBuf {
        self.home.join("sync.json")
    }

    /// The names of its blocks.
    pub fn blocks(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let blocks = state.configs.iter().flat_map(|configs| &configs.blocks);
        blocks.map(|(_, block)| block.config.name.clone()).collect()
    }

    /// Exchanges changes once, and turns sync on for that if it's off: in a folder, as
    /// the first computer or with the code of another one.
    pub fn sync(&self, folder: impl Into<PathBuf>, code: Option<SyncCode>) -> (SyncCode, Report) {
        let mut engine = Engine::open(&self.memory())
            .unwrap()
            .unwrap_or_else(|| set_up(&self.memory(), Where::Folder(folder.into()), code).unwrap());
        let report = engine.cycle(&self.client(), now());
        assert_eq!(report.problem, None);
        (engine.memory().code(), report)
    }
}

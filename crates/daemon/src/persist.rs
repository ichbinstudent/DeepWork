//! Loads and saves the state of the service. The settings are in `config.json`,
//! timers and statistics, which change all the time, in `runtime.json`, and the
//! history in `sessions.json`, each with a copy that ends in `.bak`. The first
//! releases had one `state.json` for everything; what's missing is read from it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant};
use std::{fs, io, mem, thread};

use deepwork_core::Held;
use deepwork_core::model::{Block, BlockRuntime, CustomList, Settings};
use deepwork_core::protocol::{SessionRecord, StateRecoveryOutcome, StateRecoveryStatus, Stats};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::state::{Daemon, Persisted, PersistedZone, STATE_FORMAT};

/// How often statistics and the time are saved if nothing else changes.
pub(crate) const STATS_SAVE_INTERVAL: Duration = Duration::from_secs(30);

/// A file with some of the fields of [`Persisted`].
macro_rules! file {
    ($name:ident, $blocks:ty, $block:expr, $($field:ident: $type:ty),+) => {
        #[derive(Default, Serialize, Deserialize)]
        #[serde(default)]
        struct $name {
            format: u32,
            blocks: $blocks,
            $($field: $type,)+
        }

        impl $name {
            fn of(p: &Persisted) -> Self {
                let blocks = p.blocks.iter().map($block).collect();
                Self { format: p.format, blocks, $($field: p.$field.clone(),)+ }
            }

            /// Everything but the blocks.
            fn fill(self, p: &mut Persisted) {
                p.format = p.format.max(self.format);
                $(p.$field = self.$field;)+
            }
        }
    };
}

file!(
    ConfigFile, Vec<Block>, |b| Block { rt: BlockRuntime::default(), ..b.clone() },
    store_id: String, custom_lists: Vec<CustomList>, settings: Settings, lock_order: Arc<BTreeMap<String, u64>>,
    next_lock_order: u64
);
file!(
    RuntimeFile, BTreeMap<String, BlockRuntime>, |b| (b.id.clone(), b.rt.clone()),
    frozen_until: f64, freeze_skip_until: f64, freeze_exit_cooldown_until: f64, stats: Stats,
    hardcore_since: f64, hardcore_last: f64, last_wall: Option<f64>, last_mono: Option<f64>,
    last_boot_id: Option<String>, last_zone: Option<PersistedZone>,
    guesses: BTreeMap<String, (u32, f64)>
);

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct SessionsFile {
    format: u32,
    sessions: Vec<SessionRecord>,
}

fn backup(path: &Path) -> PathBuf {
    path.with_extension("json.bak")
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Fails if the file is from a newer release, which would lose data.
fn parse<T: DeserializeOwned>(path: &Path, json: &[u8]) -> Result<serde_json::Result<T>, String> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Format {
        format: u32,
    }
    let Format { format } = serde_json::from_slice(json).unwrap_or_default();
    if format > STATE_FORMAT {
        return Err(format!(
            "{} was written by a newer version of DeepWork (state format {format}, this version \
             reads up to {STATE_FORMAT}). Install that version again, or move the file away to \
             start over.",
            path.display()
        ));
    }
    Ok(serde_json::from_slice(json))
}

fn store(path: &Path, json: &[u8]) -> Result<(), String> {
    crate::write_atomic(path, json, 0o600).map_err(|e| {
        eprintln!("deepwork: cannot save {}: {e}", path.display());
        e.to_string()
    })
}

fn save(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    store(path, &json)?;
    let _ = store(&backup(path), &json);
    Ok(())
}

/// What a file has, or `None` if there is none, and what had to be done to read
/// it. Without `repair`, nothing is written, and a file that can't be read is an
/// error instead of an empty one. `what` it has and what's done without it is
/// for the user.
fn load_file<T: DeserializeOwned + Default>(
    path: &Path,
    repair: bool,
    (what, without): (&str, &str),
) -> Result<(Option<T>, Option<StateRecoveryStatus>), String> {
    let backup_path = backup(path);
    let json = read(path)?;
    let mut corrupt_path = None;
    if let Some(json) = &json {
        match parse(path, json)? {
            Ok(value) => {
                if repair {
                    let _ = store(&backup_path, json);
                }
                return Ok((Some(value), None));
            }
            Err(e) => eprintln!("deepwork: {} is corrupt ({e})", path.display()),
        }
        let copy = path.with_extension("json.corrupt");
        if repair && store(&copy, json).is_ok() {
            corrupt_path = Some(copy.display().to_string());
        }
    }
    let copy = read(&backup_path)?;
    if json.is_none() && copy.is_none() {
        return Ok((None, None));
    }
    let copy = copy.unwrap_or_default();
    let happened = if json.is_some() {
        "could not be read"
    } else {
        "went missing"
    };
    let (value, outcome, reason) = match parse(&backup_path, &copy)? {
        Ok(value) => {
            eprintln!("deepwork: using {} instead", backup_path.display());
            if repair && json.is_none() {
                let _ = store(path, &copy);
            }
            let reason = format!("{what} {happened}, so DeepWork restored the previous backup.");
            (value, StateRecoveryOutcome::RestoredFromBackup, reason)
        }
        Err(e) if !repair => {
            return Err(format!(
                "{} {happened} and has no usable copy ({e})",
                path.display()
            ));
        }
        Err(e) => {
            eprintln!(
                "deepwork: {} {happened} and has no usable copy ({e})",
                path.display()
            );
            let reason =
                format!("{what} {happened} and there is no usable backup, so DeepWork {without}.");
            (T::default(), StateRecoveryOutcome::ResetToEmpty, reason)
        }
    };
    Ok((
        Some(value),
        Some(StateRecoveryStatus {
            outcome,
            reason,
            corrupt_path,
        }),
    ))
}

/// The state, and what to tell the user if there was a problem.
pub struct LoadedState {
    pub persisted: Persisted,
    pub sessions: Vec<SessionRecord>,
    pub recovery: Option<StateRecoveryStatus>,
}

/// Loads the state. If a file is missing or corrupt, its copy is used, or else
/// it starts empty. State of a newer release is refused, not overwritten.
pub fn load(path: &Path) -> Result<LoadedState, String> {
    load_all(path, true)
}

/// The same to find out what's locked: fails if that isn't certain.
pub fn load_for_cleanup(path: &Path) -> Result<Persisted, String> {
    load_all(path, false).map(|loaded| loaded.persisted)
}

fn load_all(path: &Path, repair: bool) -> Result<LoadedState, String> {
    const BLOCKS: &str = "started without saved blocks";
    let config = ("Saved blocks and settings", BLOCKS);
    let runtime = ("Saved session state", "reset active timers and statistics");
    let history = ("Saved session history", "reset session history");
    let (config, problem1) = load_file(&path.with_file_name("config.json"), repair, config)?;
    let (runtime, problem3) = load_file(&path.with_file_name("runtime.json"), repair, runtime)?;
    let (legacy, problem2) = if config.is_none() || runtime.is_none() {
        load_file(path, repair, ("Saved state", BLOCKS))?
    } else {
        (None, None)
    };
    let (sessions, problem4) = if repair {
        load_file(&path.with_file_name("sessions.json"), repair, history)?
    } else {
        (None, None)
    };

    let legacy = legacy.unwrap_or_default();
    let mut config = config.unwrap_or_else(|| ConfigFile::of(&legacy));
    let mut runtime = runtime.unwrap_or_else(|| RuntimeFile::of(&legacy));
    let mut persisted = Persisted::default();
    for mut block in mem::take(&mut config.blocks) {
        block.rt = runtime.blocks.remove(&block.id).unwrap_or_default();
        persisted.blocks.push(block);
    }
    config.fill(&mut persisted);
    runtime.fill(&mut persisted);

    // The worst problem counts.
    let problems = [problem1, problem2, problem3, problem4];
    let mut problems: Vec<_> = problems.into_iter().flatten().collect();
    let corrupt_path = problems.iter().find_map(|p| p.corrupt_path.clone());
    problems.sort_by_key(|p| p.outcome != StateRecoveryOutcome::ResetToEmpty);
    let worst = problems.into_iter().next();
    Ok(LoadedState {
        persisted,
        sessions: sessions.unwrap_or_else(SessionsFile::default).sessions,
        recovery: worst.map(|worst| StateRecoveryStatus {
            corrupt_path,
            ..worst
        }),
    })
}

/// Writes the files, without keeping others from the state meanwhile.
struct Writer {
    path: PathBuf,
    daemon: Arc<RwLock<Daemon>>,
    last_save: Instant,
}

impl Writer {
    /// Saves what changed, also the statistics if it's time for that or `all` is
    /// set. What can't be saved is tried again the next time.
    fn save(&mut self, all: bool) -> Result<(), String> {
        let daemon = Arc::clone(&self.daemon);
        let (config, runtime, sessions) = {
            let d = &mut *daemon.write().held();
            let stats = d.stats_dirty && (all || self.last_save.elapsed() > STATS_SAVE_INTERVAL);
            let runtime_changed = d.runtime_dirty || stats;
            if runtime_changed {
                (d.runtime_dirty, d.stats_dirty) = (false, false);
            }
            let history = || SessionsFile {
                format: d.p.format,
                sessions: d.sessions.clone(),
            };
            (
                mem::take(&mut d.config_dirty).then(|| ConfigFile::of(&d.p)),
                runtime_changed.then(|| RuntimeFile::of(&d.p)),
                mem::take(&mut d.sessions_dirty).then(history),
            )
        };
        let file = |name| self.path.with_file_name(name);
        // The settings come first: a timer must not refer to a block that isn't
        // there after a crash.
        let mut saved = config.map_or(Ok(()), |config| save(&file("config.json"), &config));
        let config_failed = saved.is_err();
        let mut runtime_failed = false;
        if let Some(runtime) = runtime {
            saved = saved.and_then(|()| save(&file("runtime.json"), &runtime));
            runtime_failed = saved.is_err();
            if !runtime_failed {
                self.last_save = Instant::now();
            }
        }
        let history = sessions.map_or(Ok(()), |history| save(&file("sessions.json"), &history));
        if saved.is_err() || history.is_err() {
            let mut d = daemon.write().held();
            d.config_dirty |= config_failed;
            d.runtime_dirty |= runtime_failed;
            d.sessions_dirty |= history.is_err();
        }
        saved.and(history)
    }
}

/// Where to send the outcome.
type Reply = mpsc::SyncSender<Result<(), String>>;

/// The thread that saves the state.
pub struct Saver {
    /// Dropped to end the thread.
    requests: Mutex<Option<mpsc::SyncSender<Option<Reply>>>>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Saver {
    pub fn new(path: PathBuf, daemon: Arc<RwLock<Daemon>>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Option<Reply>>(64);
        let mut writer = Writer {
            path,
            daemon,
            last_save: Instant::now(),
        };
        let work = move || {
            while let Ok(first) = rx.recv() {
                let waiting: Vec<_> = rx.try_iter().chain([first]).flatten().collect();
                let saved = writer.save(false);
                for reply in waiting {
                    let _ = reply.send(saved.clone());
                }
            }
            let _ = writer.save(true);
        };
        let thread = thread::Builder::new().name("deepwork-persist".into());
        Self {
            requests: Mutex::new(Some(tx)),
            thread: Mutex::new(Some(thread.spawn(work).expect("spawn persistence thread"))),
        }
    }

    /// Has it saved soon if something changed.
    pub fn save_if_needed(&self) {
        if let Some(tx) = &*self.requests.lock().held() {
            // It's busy if there's no room, and asked again soon.
            let _ = tx.try_send(None);
        }
    }

    /// Waits until everything but statistics is saved.
    pub fn save_sync(&self) -> Result<(), String> {
        let (reply, answer) = mpsc::sync_channel(1);
        let tx = self.requests.lock().held().clone();
        tx.and_then(|tx| tx.send(Some(reply)).ok())
            .and_then(|()| answer.recv().ok())
            .unwrap_or_else(|| Err("the service is stopping".into()))
    }

    /// Saves everything and ends.
    pub fn flush(&self) {
        self.requests.lock().held().take();
        if let Some(thread) = self.thread.lock().held().take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests;

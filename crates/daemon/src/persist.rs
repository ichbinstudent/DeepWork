//! Loading and saving the state file (`state.json`): blocks, locks, schedules,
//! statistics and settings.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::state::{Daemon, Persisted, STATE_FORMAT};

/// Minimum interval between periodic saves when only `stats_dirty` is set.
const STATS_SAVE_INTERVAL: Duration = Duration::from_secs(30);
/// Bounded capacity for snapshots queued to the background persistence thread.
const SAVE_CHANNEL_BOUND: usize = 2;

/// The copy of the last state that loaded fine, taken at every start.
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

/// Load the state. A missing file means a fresh start. A corrupt one is
/// kept as `state.json.corrupt` and the backup from the last start is used
/// instead, so blocks and locks aren't lost. State from a newer release is
/// refused rather than overwritten.
pub fn load(path: &Path) -> Result<Persisted, String> {
    load_inner(path, false)
}

/// Load the state for `--cleanup` lock enforcement. Unlike [`load`], a corrupt
/// `state.json` without a usable backup returns an error rather than falling
/// back to an empty state, and no backup files are written.
pub fn load_for_cleanup(path: &Path) -> Result<Persisted, String> {
    load_inner(path, true)
}

fn load_inner(path: &Path, strict: bool) -> Result<Persisted, String> {
    let Some(bytes) = read(path)? else {
        return Ok(Persisted::default());
    };
    match serde_json::from_slice::<Persisted>(&bytes) {
        Ok(state) => {
            let state = check_format(path, state)?;
            if !strict {
                keep_copy(&backup(path), &bytes);
            }
            Ok(state)
        }
        Err(e) => {
            eprintln!("deepwork: {} is corrupt ({e})", path.display());
            if !strict {
                keep_copy(&path.with_extension("json.corrupt"), &bytes);
            }
            let backup = backup(path);
            if let Some(bytes) = read(&backup)?
                && let Ok(state) = serde_json::from_slice(&bytes)
            {
                let state = check_format(&backup, state)?;
                eprintln!("deepwork: using the state from the last start instead");
                return Ok(state);
            }
            if strict {
                return Err(format!(
                    "{} is corrupt ({e}) and no usable backup exists",
                    path.display()
                ));
            }
            eprintln!("deepwork: no usable backup either; starting without blocks");
            Ok(Persisted::default())
        }
    }
}

fn keep_copy(path: &Path, bytes: &[u8]) {
    if let Err(e) = crate::write_atomic(path, bytes, 0o600) {
        eprintln!("deepwork: cannot save {}: {e}", path.display());
    }
}

fn check_format(path: &Path, state: Persisted) -> Result<Persisted, String> {
    if state.format > STATE_FORMAT {
        return Err(format!(
            "{} was written by a newer version of DeepWork (state format {}, this version \
             reads up to {STATE_FORMAT}). Install that version again, or move the file away \
             to start over.",
            path.display(),
            state.format
        ));
    }
    Ok(state)
}

fn take_snapshot(daemon: &RwLock<Daemon>, last_save: Instant, force: bool) -> Option<Persisted> {
    {
        let d = daemon.read().unwrap_or_else(|e| e.into_inner());
        let due = if force {
            d.dirty || d.stats_dirty
        } else {
            d.dirty || (d.stats_dirty && last_save.elapsed() > STATS_SAVE_INTERVAL)
        };
        if !due {
            return None;
        }
    }
    let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
    let due = if force {
        d.dirty || d.stats_dirty
    } else {
        d.dirty || (d.stats_dirty && last_save.elapsed() > STATS_SAVE_INTERVAL)
    };
    if !due {
        return None;
    }
    let snapshot = d.p.clone();
    // Requests can change state during the write. Leave their dirty flags alone.
    d.dirty = false;
    d.stats_dirty = false;
    Some(snapshot)
}

fn write_snapshot(path: &Path, snapshot: &Persisted) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(snapshot)?;
    crate::write_atomic(path, &bytes, 0o600)
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn save_if_needed(
    path: &Path,
    daemon: &RwLock<Daemon>,
    last_save: &mut Instant,
) -> io::Result<()> {
    let Some(snapshot) = take_snapshot(daemon, *last_save, false) else {
        return Ok(());
    };
    if let Err(e) = write_snapshot(path, &snapshot) {
        daemon.write().unwrap_or_else(|e| e.into_inner()).dirty = true;
        return Err(e);
    }
    *last_save = Instant::now();
    Ok(())
}

/// Background persistence worker that serializes and atomically writes
/// `Persisted` snapshots off the main enforcement loop and outside the daemon lock.
pub struct Saver {
    tx: Option<mpsc::SyncSender<Persisted>>,
    handle: Option<thread::JoinHandle<()>>,
    last_save: Instant,
}

impl Saver {
    pub fn new(path: PathBuf, daemon: Arc<RwLock<Daemon>>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Persisted>(SAVE_CHANNEL_BOUND);
        let handle = thread::Builder::new()
            .name("deepwork-persist".into())
            .spawn(move || {
                while let Ok(mut snapshot) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        snapshot = newer;
                    }
                    if let Err(e) = write_snapshot(&path, &snapshot) {
                        eprintln!("deepwork: cannot save state: {e}");
                        daemon.write().unwrap_or_else(|e| e.into_inner()).dirty = true;
                    }
                }
            })
            .expect("spawn persistence thread");
        Self {
            tx: Some(tx),
            handle: Some(handle),
            last_save: Instant::now(),
        }
    }

    pub fn save_if_needed(&mut self, daemon: &RwLock<Daemon>) {
        let Some(snapshot) = take_snapshot(daemon, self.last_save, false) else {
            return;
        };
        let sent = self
            .tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(snapshot).is_ok());
        if sent {
            self.last_save = Instant::now();
        } else {
            // Channel full (write in progress) or worker stopped: retry on next tick.
            daemon.write().unwrap_or_else(|e| e.into_inner()).dirty = true;
        }
    }

    /// Flush any pending dirty or stats-dirty state and wait for the background
    /// persistence thread to finish writing before process exit.
    pub fn flush(&mut self, daemon: &RwLock<Daemon>) {
        if let Some(snapshot) = take_snapshot(daemon, self.last_save, true)
            && let Some(tx) = &self.tx
            && tx.send(snapshot).is_ok()
        {
            self.last_save = Instant::now();
        }
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests;

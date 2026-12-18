//! Loading and saving the state file (`state.json`): blocks, locks, schedules,
//! statistics and settings.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::state::{Daemon, Persisted, STATE_FORMAT};

/// Minimum interval between periodic saves when only `stats_dirty` is set.
const STATS_SAVE_INTERVAL: Duration = Duration::from_secs(30);
/// Bounded capacity for snapshots queued to the background persistence thread.
const SAVE_CHANNEL_BOUND: usize = 64;

/// The rolling backup copy of the last committed state.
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

/// Load the state. A missing primary file falls back to `state.json.bak`;
/// only when both files are absent is the installation treated as fresh.
/// A corrupt primary file is kept as `state.json.corrupt` and the backup is
/// used instead, so blocks and locks aren't lost. State from a newer release
/// is refused rather than overwritten.
pub fn load(path: &Path) -> Result<Persisted, String> {
    load_inner(path, false)
}

/// Load the state for `--cleanup` lock enforcement. Unlike [`load`], a corrupt
/// `state.json` (or corrupt backup when `state.json` is missing) without a
/// usable backup returns an error rather than falling back to an empty state,
/// and no files are written.
pub fn load_for_cleanup(path: &Path) -> Result<Persisted, String> {
    load_inner(path, true)
}

fn load_inner(path: &Path, strict: bool) -> Result<Persisted, String> {
    let Some(bytes) = read(path)? else {
        let backup_path = backup(path);
        let Some(bak_bytes) = read(&backup_path)? else {
            return Ok(Persisted::default());
        };
        match serde_json::from_slice::<Persisted>(&bak_bytes) {
            Ok(state) => {
                let state = check_format(&backup_path, state)?;
                if !strict {
                    eprintln!(
                        "deepwork: {} is missing; restoring state from {}",
                        path.display(),
                        backup_path.display()
                    );
                    keep_copy(path, &bak_bytes);
                }
                return Ok(state);
            }
            Err(e) => {
                if strict {
                    return Err(format!(
                        "{} is missing and {} is corrupt ({e})",
                        path.display(),
                        backup_path.display()
                    ));
                }
                eprintln!(
                    "deepwork: {} is missing and {} is corrupt ({e}); starting without blocks",
                    path.display(),
                    backup_path.display()
                );
                return Ok(Persisted::default());
            }
        }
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
            let backup_path = backup(path);
            if let Some(bytes) = read(&backup_path)?
                && let Ok(state) = serde_json::from_slice(&bytes)
            {
                let state = check_format(&backup_path, state)?;
                eprintln!("deepwork: using the backup state instead");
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

fn take_snapshot(
    daemon: &RwLock<Daemon>,
    last_save: Instant,
    force: bool,
) -> Option<(u64, Persisted)> {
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
    d.save_seq = d.save_seq.wrapping_add(1);
    let seq = d.save_seq;
    // Requests can change state during the write. Leave their dirty flags alone.
    d.dirty = false;
    d.stats_dirty = false;
    Some((seq, snapshot))
}

fn write_snapshot(path: &Path, snapshot: &Persisted) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(snapshot)?;
    crate::write_atomic(path, &bytes, 0o600)?;
    keep_copy(&backup(path), &bytes);
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn save_if_needed(
    path: &Path,
    daemon: &RwLock<Daemon>,
    last_save: &mut Instant,
) -> io::Result<()> {
    let Some((_, snapshot)) = take_snapshot(daemon, *last_save, false) else {
        return Ok(());
    };
    if let Err(e) = write_snapshot(path, &snapshot) {
        daemon.write().unwrap_or_else(|e| e.into_inner()).dirty = true;
        return Err(e);
    }
    *last_save = Instant::now();
    Ok(())
}

enum SaveMsg {
    Async {
        seq: u64,
        snapshot: Persisted,
    },
    Sync {
        seq: u64,
        snapshot: Option<Persisted>,
        reply: mpsc::SyncSender<io::Result<()>>,
    },
}

/// Persistence worker that serializes and atomically writes `Persisted`
/// snapshots (and refreshes `state.json.bak`) outside the daemon lock.
///
/// Supports both non-blocking periodic saves from the enforcement loop
/// ([`Saver::save_if_needed`]) and synchronous commits for critical IPC
/// mutations ([`Saver::save_sync`]).
pub struct Saver {
    tx: Mutex<Option<mpsc::SyncSender<SaveMsg>>>,
    handle: Mutex<Option<thread::JoinHandle<()>>>,
    last_save: Mutex<Instant>,
    written_seq: Arc<AtomicU64>,
}

impl Saver {
    pub fn new(path: PathBuf, daemon: Arc<RwLock<Daemon>>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<SaveMsg>(SAVE_CHANNEL_BOUND);
        let written_seq = Arc::new(AtomicU64::new(0));
        let worker_written = written_seq.clone();
        let handle = thread::Builder::new()
            .name("deepwork-persist".into())
            .spawn(move || {
                let mut last_written_seq: u64 = 0;
                let mut last_error: Option<String> = None;

                while let Ok(first) = rx.recv() {
                    let mut best: Option<(u64, Persisted)> = None;
                    let mut waiters: Vec<(u64, mpsc::SyncSender<io::Result<()>>)> = Vec::new();

                    let mut absorb = |msg: SaveMsg| match msg {
                        SaveMsg::Async { seq, snapshot } => {
                            if best.as_ref().is_none_or(|(s, _)| seq > *s) {
                                best = Some((seq, snapshot));
                            }
                        }
                        SaveMsg::Sync {
                            seq,
                            snapshot,
                            reply,
                        } => {
                            if let Some(snap) = snapshot
                                && best.as_ref().is_none_or(|(s, _)| seq > *s)
                            {
                                best = Some((seq, snap));
                            }
                            waiters.push((seq, reply));
                        }
                    };

                    absorb(first);
                    while let Ok(next) = rx.try_recv() {
                        absorb(next);
                    }

                    if let Some((seq, snapshot)) = best
                        && seq > last_written_seq
                    {
                        match write_snapshot(&path, &snapshot) {
                            Ok(()) => {
                                last_written_seq = seq;
                                last_error = None;
                                worker_written.store(seq, Ordering::Release);
                            }
                            Err(e) => {
                                eprintln!("deepwork: cannot save state: {e}");
                                daemon.write().unwrap_or_else(|e| e.into_inner()).dirty = true;
                                last_error = Some(e.to_string());
                            }
                        }
                    }

                    for (target_seq, reply) in waiters {
                        let res = if last_written_seq >= target_seq {
                            Ok(())
                        } else {
                            let msg = last_error
                                .clone()
                                .unwrap_or_else(|| "state write did not complete".into());
                            Err(io::Error::other(msg))
                        };
                        let _ = reply.send(res);
                    }
                }
            })
            .expect("spawn persistence thread");
        Self {
            tx: Mutex::new(Some(tx)),
            handle: Mutex::new(Some(handle)),
            last_save: Mutex::new(Instant::now()),
            written_seq,
        }
    }

    pub fn save_if_needed(&self, daemon: &RwLock<Daemon>) {
        let last_save = *self.last_save.lock().unwrap_or_else(|e| e.into_inner());
        let Some((seq, snapshot)) = take_snapshot(daemon, last_save, false) else {
            return;
        };
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let sent = tx.is_some_and(|tx| tx.try_send(SaveMsg::Async { seq, snapshot }).is_ok());
        if sent {
            *self.last_save.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        } else {
            // Channel full (write in progress) or worker stopped: retry on next tick.
            daemon.write().unwrap_or_else(|e| e.into_inner()).dirty = true;
        }
    }

    /// Synchronously persist any critical (`dirty`) state changes to disk
    /// (and wait for any in-flight snapshot that already captured them).
    /// Serialization and disk I/O happen on the persistence worker outside
    /// the daemon lock.
    pub fn save_sync(&self, daemon: &RwLock<Daemon>) -> io::Result<()> {
        {
            let d = daemon.read().unwrap_or_else(|e| e.into_inner());
            if !d.dirty && self.written_seq.load(Ordering::Acquire) >= d.save_seq {
                return Ok(());
            }
        }
        let (seq, snapshot) = {
            let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
            if d.dirty {
                let snap = d.p.clone();
                d.save_seq = d.save_seq.wrapping_add(1);
                d.dirty = false;
                d.stats_dirty = false;
                (d.save_seq, Some(snap))
            } else if self.written_seq.load(Ordering::Acquire) >= d.save_seq {
                return Ok(());
            } else {
                (d.save_seq, None)
            }
        };

        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(tx) = tx else {
            if snapshot.is_some() {
                daemon.write().unwrap_or_else(|e| e.into_inner()).dirty = true;
            }
            return Err(io::Error::other("persistence worker stopped"));
        };

        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if tx
            .send(SaveMsg::Sync {
                seq,
                snapshot,
                reply: reply_tx,
            })
            .is_err()
        {
            daemon.write().unwrap_or_else(|e| e.into_inner()).dirty = true;
            return Err(io::Error::other("persistence worker stopped"));
        }

        let res = reply_rx
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("persistence worker stopped")));
        if res.is_ok() {
            *self.last_save.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        }
        res
    }

    /// Flush any pending dirty or stats-dirty state and wait for the background
    /// persistence thread to finish writing before process exit.
    pub fn flush(&self, daemon: &RwLock<Daemon>) {
        let last_save = *self.last_save.lock().unwrap_or_else(|e| e.into_inner());
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((seq, snapshot)) = take_snapshot(daemon, last_save, true)
            && let Some(tx) = tx
            && tx.send(SaveMsg::Async { seq, snapshot }).is_ok()
        {
            *self.last_save.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        }
        if let Some(handle) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests;

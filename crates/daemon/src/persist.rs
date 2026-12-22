//! Loading and saving persisted daemon state:
//! - Cold block catalog (`config.json` + `config.json.bak`): block definitions,
//!   settings, `lock_order`, and `next_lock_order`.
//! - Hot runtime and statistics (`runtime.json` + `runtime.json.bak`): per-block
//!   runtime timers, freeze/hardcore timers, password guess backoff, and stats.
//! - Legacy single-file (`state.json` + `state.json.bak`) fallback on load.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use deepwork_core::model::{Block, BlockConfig, BlockRuntime, CustomList, Settings, arc_serde};
use deepwork_core::protocol::{SessionRecord, StateRecoveryOutcome, StateRecoveryStatus, Stats};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::state::{Daemon, Persisted, PersistedZone, STATE_FORMAT};

/// Minimum interval between periodic saves when only `stats_dirty` is set
/// (also used for periodic clock baseline persistence).
pub(crate) const STATS_SAVE_INTERVAL: Duration = Duration::from_secs(30);
/// Bounded capacity for snapshots queued to the background persistence thread.
const SAVE_CHANNEL_BOUND: usize = 64;

/// Cold block catalog entry stored in `config.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BlockDef {
    pub id: String,
    #[serde(with = "arc_serde")]
    pub config: Arc<BlockConfig>,
    pub password_hash: String,
}

/// Cold catalog persisted in `config.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PersistedConfig {
    pub format: u32,
    pub blocks: Vec<BlockDef>,
    #[serde(default)]
    pub custom_lists: Vec<CustomList>,
    pub settings: Settings,
    #[serde(with = "arc_serde")]
    pub lock_order: Arc<BTreeMap<String, u64>>,
    pub next_lock_order: u64,
}

/// Hot runtime state and statistics persisted in `runtime.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PersistedRuntime {
    pub format: u32,
    pub blocks: BTreeMap<String, BlockRuntime>,
    pub frozen_until: f64,
    #[serde(default)]
    pub freeze_skip_until: f64,
    #[serde(default)]
    pub freeze_exit_cooldown_until: f64,
    pub stats: Stats,
    pub hardcore_since: f64,
    pub hardcore_last: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_wall: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mono: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_boot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_zone: Option<PersistedZone>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub guesses: BTreeMap<String, (u32, f64)>,
}

/// Bounded session history persisted separately in `sessions.json` so hot
/// 30-second `runtime.json` writes stay compact.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PersistedSessions {
    pub format: u32,
    pub sessions: Vec<SessionRecord>,
}

/// Path to the cold catalog file (`config.json`) alongside `state_file`.
pub(crate) fn config_path(state_file: &Path) -> PathBuf {
    state_file.with_file_name("config.json")
}

/// Path to the hot runtime/stats file (`runtime.json`) alongside `state_file`.
pub(crate) fn runtime_path(state_file: &Path) -> PathBuf {
    state_file.with_file_name("runtime.json")
}

/// Path to the bounded session history file (`sessions.json`) alongside `state_file`.
pub(crate) fn sessions_path(state_file: &Path) -> PathBuf {
    state_file.with_file_name("sessions.json")
}

/// The rolling backup copy of the last committed file.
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

/// Persisted daemon state along with any recovery notice produced while loading.
#[derive(Debug, Clone)]
pub struct LoadedState {
    pub persisted: Persisted,
    pub sessions: Vec<SessionRecord>,
    pub recovery: Option<StateRecoveryStatus>,
}

enum LoadOutcome<T> {
    Loaded(T),
    Absent,
    CorruptNoBackup,
}

fn recovery_subject(path: &Path) -> (&'static str, &'static str, &'static str) {
    match path.file_name().and_then(|n| n.to_str()) {
        Some("config.json") => (
            "Saved blocks and settings were",
            "Saved blocks and settings",
            "started without saved blocks",
        ),
        Some("runtime.json") => (
            "Saved session state was",
            "Saved session state",
            "reset active timers and statistics",
        ),
        Some("sessions.json") => (
            "Saved session history was",
            "Saved session history",
            "reset session history",
        ),
        _ => (
            "Saved state was",
            "Saved state",
            "started without saved blocks",
        ),
    }
}

fn merge_recovery(
    first: Option<StateRecoveryStatus>,
    second: Option<StateRecoveryStatus>,
) -> Option<StateRecoveryStatus> {
    match (first, second) {
        (None, None) => None,
        (Some(r), None) | (None, Some(r)) => Some(r),
        (Some(a), Some(b)) => {
            let outcome = if a.outcome == StateRecoveryOutcome::ResetToEmpty
                || b.outcome == StateRecoveryOutcome::ResetToEmpty
            {
                StateRecoveryOutcome::ResetToEmpty
            } else {
                a.outcome
            };
            let reason = if a.outcome == StateRecoveryOutcome::ResetToEmpty {
                a.reason
            } else if b.outcome == StateRecoveryOutcome::ResetToEmpty {
                b.reason
            } else {
                a.reason
            };
            let corrupt_path = a.corrupt_path.or(b.corrupt_path);
            Some(StateRecoveryStatus {
                outcome,
                reason,
                corrupt_path,
            })
        }
    }
}

fn load_one_file<T: DeserializeOwned>(
    path: &Path,
    strict: bool,
    format_of: impl Fn(&T) -> u32,
) -> Result<(LoadOutcome<T>, Option<StateRecoveryStatus>), String> {
    let (missing_subj, corrupt_subj, empty_action) = recovery_subject(path);
    let Some(bytes) = read(path)? else {
        let backup_path = backup(path);
        let Some(bak_bytes) = read(&backup_path)? else {
            return Ok((LoadOutcome::Absent, None));
        };
        match serde_json::from_slice::<T>(&bak_bytes) {
            Ok(state) => {
                check_format_version(&backup_path, format_of(&state))?;
                if !strict {
                    eprintln!(
                        "deepwork: {} is missing; restoring state from {}",
                        path.display(),
                        backup_path.display()
                    );
                    keep_copy(path, &bak_bytes);
                }
                let recovery = Some(StateRecoveryStatus {
                    outcome: StateRecoveryOutcome::RestoredFromBackup,
                    reason: format!(
                        "{missing_subj} missing, so DeepWork restored the previous backup."
                    ),
                    corrupt_path: None,
                });
                return Ok((LoadOutcome::Loaded(state), recovery));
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
                let recovery = Some(StateRecoveryStatus {
                    outcome: StateRecoveryOutcome::ResetToEmpty,
                    reason: format!(
                        "{missing_subj} missing and its backup could not be read, so DeepWork {empty_action}."
                    ),
                    corrupt_path: None,
                });
                return Ok((LoadOutcome::CorruptNoBackup, recovery));
            }
        }
    };
    match serde_json::from_slice::<T>(&bytes) {
        Ok(state) => {
            check_format_version(path, format_of(&state))?;
            if !strict {
                keep_copy(&backup(path), &bytes);
            }
            Ok((LoadOutcome::Loaded(state), None))
        }
        Err(e) => {
            eprintln!("deepwork: {} is corrupt ({e})", path.display());
            let corrupt_file = path.with_extension("json.corrupt");
            let corrupt_path = if !strict && keep_copy(&corrupt_file, &bytes) {
                Some(corrupt_file.display().to_string())
            } else {
                None
            };
            let backup_path = backup(path);
            if let Some(bak_bytes) = read(&backup_path)?
                && let Ok(state) = serde_json::from_slice::<T>(&bak_bytes)
            {
                check_format_version(&backup_path, format_of(&state))?;
                eprintln!("deepwork: using the backup state instead");
                let recovery = Some(StateRecoveryStatus {
                    outcome: StateRecoveryOutcome::RestoredFromBackup,
                    reason: format!(
                        "{corrupt_subj} could not be read, so DeepWork restored the previous backup."
                    ),
                    corrupt_path,
                });
                return Ok((LoadOutcome::Loaded(state), recovery));
            }
            if strict {
                return Err(format!(
                    "{} is corrupt ({e}) and no usable backup exists",
                    path.display()
                ));
            }
            eprintln!("deepwork: no usable backup either; starting without blocks");
            let recovery = Some(StateRecoveryStatus {
                outcome: StateRecoveryOutcome::ResetToEmpty,
                reason: format!(
                    "{corrupt_subj} could not be read and no usable backup was found, so DeepWork {empty_action}."
                ),
                corrupt_path,
            });
            Ok((LoadOutcome::CorruptNoBackup, recovery))
        }
    }
}

fn split_config_from_legacy(legacy: Persisted) -> PersistedConfig {
    PersistedConfig {
        format: legacy.format,
        blocks: legacy
            .blocks
            .into_iter()
            .map(|b| BlockDef {
                id: b.id,
                config: b.config,
                password_hash: b.password_hash,
            })
            .collect(),
        custom_lists: legacy.custom_lists,
        settings: legacy.settings,
        lock_order: legacy.lock_order,
        next_lock_order: legacy.next_lock_order,
    }
}

fn split_runtime_from_legacy(legacy: Persisted) -> PersistedRuntime {
    PersistedRuntime {
        format: legacy.format,
        blocks: legacy.blocks.into_iter().map(|b| (b.id, b.rt)).collect(),
        frozen_until: legacy.frozen_until,
        freeze_skip_until: legacy.freeze_skip_until,
        freeze_exit_cooldown_until: legacy.freeze_exit_cooldown_until,
        stats: legacy.stats,
        hardcore_since: legacy.hardcore_since,
        hardcore_last: legacy.hardcore_last,
        last_wall: legacy.last_wall,
        last_mono: legacy.last_mono,
        last_boot_id: legacy.last_boot_id,
        last_zone: legacy.last_zone,
        guesses: legacy.guesses,
    }
}

fn assemble(cfg: PersistedConfig, mut rt: PersistedRuntime) -> Persisted {
    let blocks = cfg
        .blocks
        .into_iter()
        .map(|def| {
            let block_rt = rt.blocks.remove(&def.id).unwrap_or_default();
            Block {
                id: def.id,
                config: def.config,
                password_hash: def.password_hash,
                rt: block_rt,
            }
        })
        .collect();
    Persisted {
        format: cfg.format.max(rt.format),
        blocks,
        custom_lists: cfg.custom_lists,
        frozen_until: rt.frozen_until,
        freeze_skip_until: rt.freeze_skip_until,
        freeze_exit_cooldown_until: rt.freeze_exit_cooldown_until,
        stats: rt.stats,
        settings: cfg.settings,
        hardcore_since: rt.hardcore_since,
        hardcore_last: rt.hardcore_last,
        lock_order: cfg.lock_order,
        next_lock_order: cfg.next_lock_order,
        last_wall: rt.last_wall,
        last_mono: rt.last_mono,
        last_boot_id: rt.last_boot_id,
        last_zone: rt.last_zone,
        guesses: rt.guesses,
    }
}

/// Load the state from `config.json` and `runtime.json` (falling back to legacy
/// `state.json` when split files are absent). A missing primary file falls back
/// to its `.bak` copy; a corrupt primary file is kept as `.corrupt` and the
/// backup is used instead. State from a newer release is refused rather than
/// overwritten.
pub fn load(path: &Path) -> Result<LoadedState, String> {
    load_inner(path, false)
}

/// Load the state for `--cleanup` lock enforcement. Unlike [`load`], any corrupt
/// `config.json`, `runtime.json`, or legacy `state.json` (or corrupt backup when
/// the primary is missing) without a usable backup returns an error rather than
/// falling back to an empty state, and no files are written.
pub fn load_for_cleanup(path: &Path) -> Result<Persisted, String> {
    load_inner(path, true).map(|loaded| loaded.persisted)
}

fn load_inner(path: &Path, strict: bool) -> Result<LoadedState, String> {
    let (cfg_out, cfg_recovery) =
        load_one_file::<PersistedConfig>(&config_path(path), strict, |c| c.format)?;
    let (rt_out, rt_recovery) =
        load_one_file::<PersistedRuntime>(&runtime_path(path), strict, |r| r.format)?;
    let (sessions, sess_recovery) = if strict {
        (Vec::new(), None)
    } else {
        let (sess_out, rec) =
            load_one_file::<PersistedSessions>(&sessions_path(path), false, |s| s.format)?;
        let list = match sess_out {
            LoadOutcome::Loaded(s) => s.sessions,
            LoadOutcome::Absent | LoadOutcome::CorruptNoBackup => Vec::new(),
        };
        (list, rec)
    };

    match (cfg_out, rt_out) {
        (LoadOutcome::Absent, LoadOutcome::Absent) => {
            let (legacy_out, legacy_recovery) =
                load_one_file::<Persisted>(path, strict, |s| s.format)?;
            let persisted = match legacy_out {
                LoadOutcome::Loaded(state) => state,
                LoadOutcome::Absent | LoadOutcome::CorruptNoBackup => Persisted::default(),
            };
            Ok(LoadedState {
                persisted,
                sessions,
                recovery: merge_recovery(legacy_recovery, sess_recovery),
            })
        }
        (LoadOutcome::Absent, rt_res) => {
            let (legacy_out, legacy_recovery) =
                load_one_file::<Persisted>(path, strict, |s| s.format)?;
            let cfg = match legacy_out {
                LoadOutcome::Loaded(legacy) => split_config_from_legacy(legacy),
                LoadOutcome::Absent | LoadOutcome::CorruptNoBackup => PersistedConfig::default(),
            };
            let rt = match rt_res {
                LoadOutcome::Loaded(rt) => rt,
                LoadOutcome::Absent | LoadOutcome::CorruptNoBackup => PersistedRuntime::default(),
            };
            Ok(LoadedState {
                persisted: assemble(cfg, rt),
                sessions,
                recovery: merge_recovery(
                    merge_recovery(legacy_recovery, rt_recovery),
                    sess_recovery,
                ),
            })
        }
        (cfg_res, LoadOutcome::Absent) => {
            let (legacy_out, legacy_recovery) =
                load_one_file::<Persisted>(path, strict, |s| s.format)?;
            let rt = match legacy_out {
                LoadOutcome::Loaded(legacy) => split_runtime_from_legacy(legacy),
                LoadOutcome::Absent | LoadOutcome::CorruptNoBackup => PersistedRuntime::default(),
            };
            let cfg = match cfg_res {
                LoadOutcome::Loaded(cfg) => cfg,
                LoadOutcome::Absent | LoadOutcome::CorruptNoBackup => PersistedConfig::default(),
            };
            Ok(LoadedState {
                persisted: assemble(cfg, rt),
                sessions,
                recovery: merge_recovery(
                    merge_recovery(cfg_recovery, legacy_recovery),
                    sess_recovery,
                ),
            })
        }
        (cfg_res, rt_res) => {
            let cfg = match cfg_res {
                LoadOutcome::Loaded(cfg) => cfg,
                LoadOutcome::Absent | LoadOutcome::CorruptNoBackup => PersistedConfig::default(),
            };
            let rt = match rt_res {
                LoadOutcome::Loaded(rt) => rt,
                LoadOutcome::Absent | LoadOutcome::CorruptNoBackup => PersistedRuntime::default(),
            };
            Ok(LoadedState {
                persisted: assemble(cfg, rt),
                sessions,
                recovery: merge_recovery(merge_recovery(cfg_recovery, rt_recovery), sess_recovery),
            })
        }
    }
}

fn keep_copy(path: &Path, bytes: &[u8]) -> bool {
    match crate::write_atomic(path, bytes, 0o600) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("deepwork: cannot save {}: {e}", path.display());
            false
        }
    }
}

fn check_format_version(path: &Path, format: u32) -> Result<(), String> {
    if format > STATE_FORMAT {
        return Err(format!(
            "{} was written by a newer version of DeepWork (state format {}, this version \
             reads up to {STATE_FORMAT}). Install that version again, or move the file away \
             to start over.",
            path.display(),
            format
        ));
    }
    Ok(())
}

fn snapshot_config(d: &Daemon) -> PersistedConfig {
    PersistedConfig {
        format: d.p.format,
        blocks: d
            .p
            .blocks
            .iter()
            .map(|b| BlockDef {
                id: b.id.clone(),
                config: Arc::clone(&b.config),
                password_hash: b.password_hash.clone(),
            })
            .collect(),
        custom_lists: d.p.custom_lists.clone(),
        settings: d.p.settings.clone(),
        lock_order: Arc::clone(&d.p.lock_order),
        next_lock_order: d.p.next_lock_order,
    }
}

fn snapshot_runtime(d: &Daemon) -> PersistedRuntime {
    PersistedRuntime {
        format: d.p.format,
        blocks: d
            .p
            .blocks
            .iter()
            .map(|b| (b.id.clone(), b.rt.clone()))
            .collect(),
        frozen_until: d.p.frozen_until,
        freeze_skip_until: d.p.freeze_skip_until,
        freeze_exit_cooldown_until: d.p.freeze_exit_cooldown_until,
        stats: d.p.stats.clone(),
        hardcore_since: d.p.hardcore_since,
        hardcore_last: d.p.hardcore_last,
        last_wall: d.p.last_wall,
        last_mono: d.p.last_mono,
        last_boot_id: d.p.last_boot_id.clone(),
        last_zone: d.p.last_zone.clone(),
        guesses: d.p.guesses.clone(),
    }
}

fn snapshot_sessions(d: &Daemon) -> PersistedSessions {
    PersistedSessions {
        format: d.p.format,
        sessions: d.sessions.clone(),
    }
}

struct Snapshot {
    config: Option<(u64, PersistedConfig)>,
    runtime: Option<(u64, PersistedRuntime)>,
    sessions: Option<(u64, PersistedSessions)>,
    runtime_was_dirty: bool,
    stats_was_dirty: bool,
}

impl Snapshot {
    fn remark_dirty(&self, daemon: &RwLock<Daemon>) {
        let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
        if self.config.is_some() {
            d.config_dirty = true;
        }
        if self.runtime_was_dirty {
            d.runtime_dirty = true;
        }
        if self.stats_was_dirty {
            d.stats_dirty = true;
        }
        if self.sessions.is_some() {
            d.sessions_dirty = true;
        }
    }
}

fn take_snapshot(daemon: &RwLock<Daemon>, last_save: Instant, force: bool) -> Option<Snapshot> {
    {
        let d = daemon.read().unwrap_or_else(|e| e.into_inner());
        let want_config = d.config_dirty;
        let want_runtime = d.runtime_dirty
            || (d.stats_dirty && (force || last_save.elapsed() > STATS_SAVE_INTERVAL));
        let want_sessions = d.sessions_dirty;
        if !want_config && !want_runtime && !want_sessions {
            return None;
        }
    }
    let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
    let want_config = d.config_dirty;
    let want_runtime =
        d.runtime_dirty || (d.stats_dirty && (force || last_save.elapsed() > STATS_SAVE_INTERVAL));
    let want_sessions = d.sessions_dirty;
    if !want_config && !want_runtime && !want_sessions {
        return None;
    }

    let config = if want_config {
        let snap = snapshot_config(&d);
        d.config_save_seq = d.config_save_seq.wrapping_add(1);
        d.config_dirty = false;
        Some((d.config_save_seq, snap))
    } else {
        None
    };

    let mut runtime_was_dirty = false;
    let mut stats_was_dirty = false;
    let runtime = if want_runtime {
        let snap = snapshot_runtime(&d);
        d.runtime_save_seq = d.runtime_save_seq.wrapping_add(1);
        runtime_was_dirty = d.runtime_dirty;
        stats_was_dirty = d.stats_dirty;
        d.runtime_dirty = false;
        d.stats_dirty = false;
        Some((d.runtime_save_seq, snap))
    } else {
        None
    };

    let sessions = if want_sessions {
        let snap = snapshot_sessions(&d);
        d.sessions_save_seq = d.sessions_save_seq.wrapping_add(1);
        d.sessions_dirty = false;
        Some((d.sessions_save_seq, snap))
    } else {
        None
    };

    Some(Snapshot {
        config,
        runtime,
        sessions,
        runtime_was_dirty,
        stats_was_dirty,
    })
}

fn write_json_with_backup<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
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
    let Some(snapshot) = take_snapshot(daemon, *last_save, false) else {
        return Ok(());
    };
    let config_file = config_path(path);
    let runtime_file = runtime_path(path);
    let sessions_file = sessions_path(path);
    if let Some((_, ref cfg)) = snapshot.config
        && let Err(e) = write_json_with_backup(&config_file, cfg)
    {
        snapshot.remark_dirty(daemon);
        return Err(e);
    }
    if let Some((_, ref rt)) = snapshot.runtime {
        if let Err(e) = write_json_with_backup(&runtime_file, rt) {
            let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
            if snapshot.runtime_was_dirty {
                d.runtime_dirty = true;
            }
            if snapshot.stats_was_dirty {
                d.stats_dirty = true;
            }
            if snapshot.sessions.is_some() {
                d.sessions_dirty = true;
            }
            return Err(e);
        }
        *last_save = Instant::now();
    }
    if let Some((_, ref sess)) = snapshot.sessions
        && let Err(e) = write_json_with_backup(&sessions_file, sess)
    {
        daemon
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .sessions_dirty = true;
        return Err(e);
    }
    Ok(())
}

enum SaveMsg {
    Async(Snapshot),
    Sync {
        target_config_seq: u64,
        target_runtime_seq: u64,
        target_sessions_seq: u64,
        snapshot: Snapshot,
        reply: mpsc::SyncSender<io::Result<()>>,
    },
}

/// Persistence worker that serializes and atomically writes `config.json`,
/// `runtime.json`, and `sessions.json` snapshots (and refreshes their `.bak`
/// copies) outside the daemon lock.
///
/// Supports both non-blocking periodic saves from the enforcement loop
/// ([`Saver::save_if_needed`]) and synchronous commits for critical IPC
/// mutations ([`Saver::save_sync`]).
pub struct Saver {
    tx: Mutex<Option<mpsc::SyncSender<SaveMsg>>>,
    handle: Mutex<Option<thread::JoinHandle<()>>>,
    last_save: Mutex<Instant>,
    written_config_seq: Arc<AtomicU64>,
    written_runtime_seq: Arc<AtomicU64>,
    written_sessions_seq: Arc<AtomicU64>,
}

impl Saver {
    pub fn new(path: PathBuf, daemon: Arc<RwLock<Daemon>>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<SaveMsg>(SAVE_CHANNEL_BOUND);
        let written_config_seq = Arc::new(AtomicU64::new(0));
        let written_runtime_seq = Arc::new(AtomicU64::new(0));
        let written_sessions_seq = Arc::new(AtomicU64::new(0));
        let worker_written_config = written_config_seq.clone();
        let worker_written_runtime = written_runtime_seq.clone();
        let worker_written_sessions = written_sessions_seq.clone();
        let config_file = config_path(&path);
        let runtime_file = runtime_path(&path);
        let sessions_file = sessions_path(&path);
        let handle = thread::Builder::new()
            .name("deepwork-persist".into())
            .spawn(move || {
                let mut last_written_config_seq: u64 = 0;
                let mut last_written_runtime_seq: u64 = 0;
                let mut last_written_sessions_seq: u64 = 0;
                let mut last_config_error: Option<String> = None;
                let mut last_runtime_error: Option<String> = None;
                let mut last_sessions_error: Option<String> = None;

                while let Ok(first) = rx.recv() {
                    let mut best_config: Option<(u64, PersistedConfig)> = None;
                    let mut best_runtime: Option<(u64, PersistedRuntime)> = None;
                    let mut best_sessions: Option<(u64, PersistedSessions)> = None;
                    let mut any_runtime_dirty = false;
                    let mut any_stats_dirty = false;
                    let mut waiters: Vec<(u64, u64, u64, mpsc::SyncSender<io::Result<()>>)> =
                        Vec::new();

                    let mut absorb = |msg: SaveMsg| {
                        let snap = match msg {
                            SaveMsg::Async(snap) => snap,
                            SaveMsg::Sync {
                                target_config_seq,
                                target_runtime_seq,
                                target_sessions_seq,
                                snapshot,
                                reply,
                            } => {
                                waiters.push((
                                    target_config_seq,
                                    target_runtime_seq,
                                    target_sessions_seq,
                                    reply,
                                ));
                                snapshot
                            }
                        };
                        if let Some((seq, cfg)) = snap.config
                            && best_config.as_ref().is_none_or(|(s, _)| seq > *s)
                        {
                            best_config = Some((seq, cfg));
                        }
                        if let Some((seq, rt)) = snap.runtime
                            && best_runtime.as_ref().is_none_or(|(s, _)| seq > *s)
                        {
                            best_runtime = Some((seq, rt));
                        }
                        if let Some((seq, sess)) = snap.sessions
                            && best_sessions.as_ref().is_none_or(|(s, _)| seq > *s)
                        {
                            best_sessions = Some((seq, sess));
                        }
                        any_runtime_dirty |= snap.runtime_was_dirty;
                        any_stats_dirty |= snap.stats_was_dirty;
                    };

                    absorb(first);
                    while let Ok(next) = rx.try_recv() {
                        absorb(next);
                    }

                    // Always commit config.json before runtime.json so a mid-save
                    // crash never leaves active runtime locks pointing to a missing
                    // block definition.
                    let mut config_ok = true;
                    if let Some((seq, cfg)) = best_config
                        && seq > last_written_config_seq
                    {
                        match write_json_with_backup(&config_file, &cfg) {
                            Ok(()) => {
                                last_written_config_seq = seq;
                                last_config_error = None;
                                worker_written_config.store(seq, Ordering::Release);
                            }
                            Err(e) => {
                                eprintln!("deepwork: cannot save config state: {e}");
                                daemon
                                    .write()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .config_dirty = true;
                                last_config_error = Some(e.to_string());
                                config_ok = false;
                            }
                        }
                    }

                    if let Some((seq, rt)) = best_runtime
                        && seq > last_written_runtime_seq
                    {
                        if !config_ok {
                            let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
                            if any_runtime_dirty {
                                d.runtime_dirty = true;
                            }
                            if any_stats_dirty {
                                d.stats_dirty = true;
                            }
                            last_runtime_error = last_config_error.clone();
                        } else {
                            match write_json_with_backup(&runtime_file, &rt) {
                                Ok(()) => {
                                    last_written_runtime_seq = seq;
                                    last_runtime_error = None;
                                    worker_written_runtime.store(seq, Ordering::Release);
                                }
                                Err(e) => {
                                    eprintln!("deepwork: cannot save runtime state: {e}");
                                    let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
                                    if any_runtime_dirty {
                                        d.runtime_dirty = true;
                                    }
                                    if any_stats_dirty {
                                        d.stats_dirty = true;
                                    }
                                    last_runtime_error = Some(e.to_string());
                                }
                            }
                        }
                    }

                    if let Some((seq, sess)) = best_sessions
                        && seq > last_written_sessions_seq
                    {
                        match write_json_with_backup(&sessions_file, &sess) {
                            Ok(()) => {
                                last_written_sessions_seq = seq;
                                last_sessions_error = None;
                                worker_written_sessions.store(seq, Ordering::Release);
                            }
                            Err(e) => {
                                eprintln!("deepwork: cannot save session history: {e}");
                                daemon
                                    .write()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .sessions_dirty = true;
                                last_sessions_error = Some(e.to_string());
                            }
                        }
                    }

                    for (target_cfg, target_rt, target_sess, reply) in waiters {
                        let res = if last_written_config_seq >= target_cfg
                            && last_written_runtime_seq >= target_rt
                            && last_written_sessions_seq >= target_sess
                        {
                            Ok(())
                        } else {
                            let msg = if last_written_config_seq < target_cfg {
                                last_config_error.clone()
                            } else if last_written_runtime_seq < target_rt {
                                last_runtime_error.clone()
                            } else {
                                last_sessions_error.clone()
                            }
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
            written_config_seq,
            written_runtime_seq,
            written_sessions_seq,
        }
    }

    pub fn save_if_needed(&self, daemon: &RwLock<Daemon>) {
        let last_save = *self.last_save.lock().unwrap_or_else(|e| e.into_inner());
        let Some(snapshot) = take_snapshot(daemon, last_save, false) else {
            return;
        };
        let has_runtime = snapshot.runtime.is_some();
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match tx {
            Some(tx) => match tx.try_send(SaveMsg::Async(snapshot)) {
                Ok(()) => {
                    if has_runtime {
                        *self.last_save.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                    }
                }
                Err(mpsc::TrySendError::Full(SaveMsg::Async(snap)))
                | Err(mpsc::TrySendError::Disconnected(SaveMsg::Async(snap))) => {
                    // Channel full (write in progress) or worker stopped: retry on next tick.
                    snap.remark_dirty(daemon);
                }
                Err(_) => {}
            },
            None => {
                snapshot.remark_dirty(daemon);
            }
        }
    }

    /// Synchronously persist any critical (`config_dirty` / `runtime_dirty`)
    /// state changes to disk (and wait for any in-flight snapshot that already
    /// captured them). Serialization and disk I/O happen on the persistence
    /// worker outside the daemon lock.
    pub fn save_sync(&self, daemon: &RwLock<Daemon>) -> io::Result<()> {
        {
            let d = daemon.read().unwrap_or_else(|e| e.into_inner());
            let cfg_done = !d.config_dirty
                && self.written_config_seq.load(Ordering::Acquire) >= d.config_save_seq;
            let rt_done = !d.runtime_dirty
                && self.written_runtime_seq.load(Ordering::Acquire) >= d.runtime_save_seq;
            let sess_done = !d.sessions_dirty
                && self.written_sessions_seq.load(Ordering::Acquire) >= d.sessions_save_seq;
            if cfg_done && rt_done && sess_done {
                return Ok(());
            }
        }
        let (target_config_seq, target_runtime_seq, target_sessions_seq, snapshot) = {
            let mut d = daemon.write().unwrap_or_else(|e| e.into_inner());
            let config = if d.config_dirty {
                let snap = snapshot_config(&d);
                d.config_save_seq = d.config_save_seq.wrapping_add(1);
                d.config_dirty = false;
                Some((d.config_save_seq, snap))
            } else {
                None
            };
            let mut runtime_was_dirty = false;
            let mut stats_was_dirty = false;
            let runtime = if d.runtime_dirty {
                let snap = snapshot_runtime(&d);
                d.runtime_save_seq = d.runtime_save_seq.wrapping_add(1);
                runtime_was_dirty = true;
                stats_was_dirty = d.stats_dirty;
                d.runtime_dirty = false;
                d.stats_dirty = false;
                Some((d.runtime_save_seq, snap))
            } else {
                None
            };
            let sessions = if d.sessions_dirty {
                let snap = snapshot_sessions(&d);
                d.sessions_save_seq = d.sessions_save_seq.wrapping_add(1);
                d.sessions_dirty = false;
                Some((d.sessions_save_seq, snap))
            } else {
                None
            };
            let target_cfg = d.config_save_seq;
            let target_rt = d.runtime_save_seq;
            let target_sess = d.sessions_save_seq;
            if config.is_none()
                && runtime.is_none()
                && sessions.is_none()
                && self.written_config_seq.load(Ordering::Acquire) >= target_cfg
                && self.written_runtime_seq.load(Ordering::Acquire) >= target_rt
                && self.written_sessions_seq.load(Ordering::Acquire) >= target_sess
            {
                return Ok(());
            }
            (
                target_cfg,
                target_rt,
                target_sess,
                Snapshot {
                    config,
                    runtime,
                    sessions,
                    runtime_was_dirty,
                    stats_was_dirty,
                },
            )
        };

        let has_runtime = snapshot.runtime.is_some();
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(tx) = tx else {
            snapshot.remark_dirty(daemon);
            return Err(io::Error::other("persistence worker stopped"));
        };

        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if let Err(mpsc::SendError(SaveMsg::Sync { snapshot, .. })) = tx.send(SaveMsg::Sync {
            target_config_seq,
            target_runtime_seq,
            target_sessions_seq,
            snapshot,
            reply: reply_tx,
        }) {
            snapshot.remark_dirty(daemon);
            return Err(io::Error::other("persistence worker stopped"));
        }

        let res = reply_rx
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("persistence worker stopped")));
        if res.is_ok() && has_runtime {
            *self.last_save.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        }
        res
    }

    /// Flush any pending dirty or stats-dirty state and wait for the background
    /// persistence thread to finish writing before process exit.
    pub fn flush(&self, daemon: &RwLock<Daemon>) {
        let last_save = *self.last_save.lock().unwrap_or_else(|e| e.into_inner());
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(tx) = tx
            && let Some(snapshot) = take_snapshot(daemon, last_save, true)
        {
            let has_runtime = snapshot.runtime.is_some();
            if tx.send(SaveMsg::Async(snapshot)).is_ok() && has_runtime {
                *self.last_save.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            }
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

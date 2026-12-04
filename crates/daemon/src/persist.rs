//! Loading and saving the state file (`state.json`): blocks, locks, schedules,
//! statistics and settings.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::state::{Daemon, Persisted, STATE_FORMAT};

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
    let Some(bytes) = read(path)? else {
        return Ok(Persisted::default());
    };
    match serde_json::from_slice::<Persisted>(&bytes) {
        Ok(state) => {
            let state = check_format(path, state)?;
            keep_copy(&backup(path), &bytes);
            Ok(state)
        }
        Err(e) => {
            eprintln!("deepwork: {} is corrupt ({e})", path.display());
            keep_copy(&path.with_extension("json.corrupt"), &bytes);
            let backup = backup(path);
            if let Some(bytes) = read(&backup)?
                && let Ok(state) = serde_json::from_slice(&bytes)
            {
                let state = check_format(&backup, state)?;
                eprintln!("deepwork: using the state from the last start instead");
                return Ok(state);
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

pub fn save_if_needed(
    path: &Path,
    daemon: &Mutex<Daemon>,
    last_save: &mut Instant,
) -> io::Result<()> {
    let bytes = {
        let mut daemon = daemon.lock().unwrap_or_else(|e| e.into_inner());
        if !daemon.dirty && last_save.elapsed() <= Duration::from_secs(30) {
            return Ok(());
        }
        let bytes = serde_json::to_vec_pretty(&daemon.p)?;
        // Requests can change state during the write. Leave their dirty flag alone.
        daemon.dirty = false;
        bytes
    };
    if let Err(e) = crate::write_atomic(path, &bytes, 0o600) {
        daemon.lock().unwrap_or_else(|e| e.into_inner()).dirty = true;
        return Err(e);
    }
    *last_save = Instant::now();
    Ok(())
}

#[cfg(test)]
mod tests;

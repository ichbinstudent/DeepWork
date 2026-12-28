use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::file::is_ours;

/// More than a file of ours ever has.
pub(super) const MAX_FILE: u64 = 32 << 20;
/// The folder in the one that the user picks.
pub(super) const FOLDER: &str = "DeepWork Sync";
pub(super) const README: &str = "README.txt";
pub(super) const README_TEXT: &str = "DeepWork keeps your blocks the same on all of your computers with the \
files in this folder.\nEvery computer has two: one for the blocks, one for the statistics. They \
are encrypted, and only DeepWork can read them.\n\nLeave them here as long as you use the sync. To stop it, turn it off in DeepWork.\n";

/// A file in a [`Place`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// Changes with what is in it.
    pub tag: String,
}

/// Where the computers leave their files for each other. Errors are for the user.
pub trait Place: Send {
    fn list(&self) -> Result<Vec<Entry>, String>;
    fn read(&self, name: &str) -> Result<Vec<u8>, String>;
    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), String>;
    fn remove(&self, name: &str) -> Result<(), String>;
    /// How many seconds to wait at least before looking for news again.
    fn look_every(&self) -> f64 {
        0.0
    }
}

/// A folder that another program keeps the same on all computers.
#[derive(Debug, Clone)]
pub struct Folder(PathBuf);

/// The folder for the files, given the one that the user picked: that one if it has
/// them already or is made for them, or else one in it.
pub fn shared_folder(picked: &Path) -> PathBuf {
    let is_file = |entry: fs::DirEntry| is_ours(&entry.file_name().to_string_lossy());
    let has_files = |dir: &Path| {
        fs::read_dir(dir).is_ok_and(|mut entries| entries.any(|e| e.is_ok_and(is_file)))
    };
    let is_named_so = picked.file_name().is_some_and(|name| name == FOLDER);
    let inner = picked.join(FOLDER);
    if is_named_so || !has_files(&inner) && has_files(picked) {
        picked.into()
    } else {
        inner
    }
}

impl Folder {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    /// Makes the folder, and says in it what it's for. Later on, one that's missing
    /// isn't made again: it may be on a drive that isn't connected.
    pub fn create(&self) -> Result<(), String> {
        fs::create_dir_all(&self.0).map_err(|e| self.problem("create the folder", &e))?;
        let readme = self.0.join(README);
        if !readme.exists() {
            fs::write(&readme, README_TEXT).map_err(|e| self.problem("write into", &e))?;
        }
        Ok(())
    }

    fn problem(&self, action: &str, error: &std::io::Error) -> String {
        let path = self.0.display();
        match error.kind() {
            ErrorKind::NotFound => format!("The folder {path} isn't there"),
            ErrorKind::PermissionDenied => format!("DeepWork may not {action} {path}"),
            ErrorKind::StorageFull => format!("There is no space left in {path}"),
            _ => format!("Couldn't {action} {path}: {error}"),
        }
    }
}

impl Place for Folder {
    fn list(&self) -> Result<Vec<Entry>, String> {
        let entries = fs::read_dir(&self.0).map_err(|e| self.problem("open", &e))?;
        let entry = |entry: fs::DirEntry| {
            let name = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|n| is_ours(n))?;
            let info = entry.metadata().ok()?;
            let changed = info.modified().ok()?.duration_since(UNIX_EPOCH);
            let tag = format!("{}-{}", info.len(), changed.unwrap_or_default().as_nanos());
            Some(Entry { name, tag })
        };
        Ok(entries.flatten().filter_map(entry).collect())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let file = fs::File::open(self.0.join(name)).map_err(|e| self.problem("read", &e))?;
        let mut bytes = Vec::new();
        let mut file = file.take(MAX_FILE);
        file.read_to_end(&mut bytes)
            .map_err(|e| self.problem("read", &e))?;
        Ok(bytes)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        // Nobody sees half a file.
        let new = self.0.join(format!(".{name}.new"));
        let written = fs::write(&new, bytes).and_then(|()| fs::rename(&new, self.0.join(name)));
        written.map_err(|e| {
            let _ = fs::remove_file(&new);
            self.problem("write into", &e)
        })
    }

    fn remove(&self, name: &str) -> Result<(), String> {
        match fs::remove_file(self.0.join(name)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(self.problem("delete from", &e)),
            _ => Ok(()),
        }
    }
}

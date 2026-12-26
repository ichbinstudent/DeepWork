use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::{env, fs};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::file::{Item, Items, Seen};
use super::history::HistoryFile;
use super::{Computer, Folder, Place, SyncCode, WebDav};

/// Where the computers leave their files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlaceConfig {
    Folder { path: PathBuf },
    WebDav(WebDav),
}

impl PlaceConfig {
    /// For people.
    pub fn address(&self) -> String {
        match self {
            Self::Folder { path } => path.display().to_string(),
            Self::WebDav(server) => server.address().into(),
        }
    }

    pub fn open(&self) -> Box<dyn Place> {
        match self {
            Self::Folder { path } => Box::new(Folder::new(path)),
            Self::WebDav(server) => Box::new(server.clone()),
        }
    }
}

/// What this computer had when it and the others last agreed on a value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Here {
    pub value: Option<Value>,
    /// The version that is. `None`: something from another computer is still missing.
    pub seen: Option<Seen>,
}

/// What is kept between runs, in the user's own folder: with the code, it opens
/// everything.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub place: PlaceConfig,
    code: String,
    pub computer: Computer,
    /// Whether sessions that run on one computer run on this one as well.
    pub shares_sessions: bool,
    /// Writes nothing before there is a file of another computer to join.
    pub is_joining: bool,
    #[serde(default)]
    pub(super) count: u64,
    /// When the others got the last file.
    #[serde(default)]
    pub(super) written_at: f64,
    /// Of the service that `here` is about.
    #[serde(default)]
    pub(super) store_id: String,
    #[serde(default)]
    pub(super) items: Items,
    #[serde(default)]
    pub(super) here: BTreeMap<String, Here>,
    /// What an item was before this computer changed it, as long as no other one did
    /// since.
    #[serde(default)]
    pub(super) before: BTreeMap<String, Option<Value>>,
    /// IDs of blocks and lists that have another one on this computer.
    #[serde(default)]
    pub(super) ids: BTreeMap<String, String>,
}

/// Where the user's [`Memory`] is. `None` for a program that was pointed at another
/// service, e.g. for a test: it must not mix that up with the blocks of the user.
pub fn memory_path() -> Option<PathBuf> {
    let set = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let folder = if let Some(folder) = set("DEEPWORK_SYNC_HOME") {
        folder.into()
    } else if set("DEEPWORK_SOCKET").is_some() {
        return None;
    } else if cfg!(windows) {
        PathBuf::from(set("LOCALAPPDATA")?).join("deepwork")
    } else {
        let data = set("XDG_DATA_HOME").map(PathBuf::from);
        let home = || Some(PathBuf::from(set("HOME")?).join(".local/share"));
        data.or_else(home)?.join("deepwork")
    };
    Some(folder.join("sync.json"))
}

impl Memory {
    /// For the first computer, or with the code of another one for the next.
    pub fn new(place: PlaceConfig, code: Option<SyncCode>) -> Self {
        Self {
            place,
            is_joining: code.is_some(),
            code: code.unwrap_or_else(SyncCode::random).to_string(),
            computer: Computer::this(),
            shares_sessions: true,
            count: 0,
            written_at: 0.0,
            store_id: String::new(),
            items: Items::new(),
            here: BTreeMap::new(),
            before: BTreeMap::new(),
            ids: BTreeMap::new(),
        }
    }

    /// `None` if sync is off.
    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let text = match fs::read(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("Couldn't read {}: {e}", path.display())),
        };
        let memory: Self = serde_json::from_slice(&text)
            .map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
        SyncCode::parse(&memory.code).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Some(memory))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_vec(self).expect("plain data");
        write_private(path, &text).map_err(|e| format!("Couldn't write {}: {e}", path.display()))
    }

    pub fn code(&self) -> SyncCode {
        SyncCode::parse(&self.code).expect("checked when it was read")
    }

    /// The value of an item gets a new version, made on this computer.
    pub(super) fn put(&mut self, key: &str, value: Option<Value>, mut seen: Seen, now: f64) {
        let last = self.items.get(key).map_or(0, |item| item.at);
        *seen.entry(self.computer.id.clone()).or_default() += 1;
        let item = Item {
            at: ((now * 1000.0) as u64).max(last + 1),
            by: self.computer.id.clone(),
            seen,
            value,
        };
        self.items.insert(key.into(), item);
    }

    /// Starts over with a service that has other data.
    pub(super) fn forget_here(&mut self) {
        self.here.clear();
        self.ids.clear();
        self.before.clear();
    }
}

/// The statistics of another computer, as they were read last.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct KeptHistory {
    /// Of the file they are from.
    pub tag: String,
    /// `None` if it isn't for this computer.
    pub file: Option<HistoryFile>,
}

/// Where they are kept, for when the place can't be reached, given where the
/// [`Memory`] is.
pub(super) fn history_path(memory: &Path) -> PathBuf {
    memory.with_extension("history.json")
}

pub(super) fn load_histories(memory: &Path) -> BTreeMap<String, KeptHistory> {
    let kept = fs::read(history_path(memory)).ok();
    let kept = kept.and_then(|text| serde_json::from_slice(&text).ok());
    kept.unwrap_or_default()
}

pub(super) fn save_histories(
    memory: &Path,
    kept: &BTreeMap<String, KeptHistory>,
) -> io::Result<()> {
    let text = serde_json::to_vec(kept).expect("plain data");
    write_private(&history_path(memory), &text)
}

/// Replaces a file in one go. Nobody else may read it.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = path.with_extension("json.new");
    let _ = fs::remove_file(&new);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&new)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    written
        .and_then(|()| fs::rename(&new, path))
        .inspect_err(|_| drop(fs::remove_file(&new)))
}

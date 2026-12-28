//! What a computer writes for the others.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::crypt::{self, Unreadable};
use super::{SyncCode, crypt::seal};
use crate::model::random_text;

/// Raise it for changes that older versions would get wrong. They stop reading then.
pub(super) const FORMAT: u32 = 1;
const ENDING: &str = ".dwsync";
/// Of the file with the statistics.
const HISTORY_ENDING: &str = ".stats.dwsync";
const ID_LENGTH: usize = 16;

/// One of the computers that sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Computer {
    pub id: String,
    pub name: String,
    pub os: String,
    /// Of DeepWork.
    pub version: String,
}

impl Computer {
    /// This one, with a new ID.
    pub fn this() -> Self {
        Self {
            id: random_text(ID_LENGTH).to_lowercase(),
            name: computer_name(),
            os: std::env::consts::OS.into(),
            version: crate::VERSION.into(),
        }
    }

    pub(super) fn file_name(&self) -> String {
        format!("{}{ENDING}", self.id)
    }
}

/// The ID of the computer whose file has this name. Copies that a cloud drive makes
/// ("… (conflict).dwsync") are nobody's.
pub(super) fn owner(file_name: &str) -> Option<&str> {
    file_name.strip_suffix(ENDING).filter(|id| is_id(id))
}

/// The same for a file with statistics.
pub(super) fn history_owner(file_name: &str) -> Option<&str> {
    file_name
        .strip_suffix(HISTORY_ENDING)
        .filter(|id| is_id(id))
}

pub(super) fn is_ours(file_name: &str) -> bool {
    owner(file_name).or(history_owner(file_name)).is_some()
}

pub(super) fn history_file_name(id: &str) -> String {
    format!("{id}{HISTORY_ENDING}")
}

fn is_id(text: &str) -> bool {
    text.len() == ID_LENGTH && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn computer_name() -> String {
    let name = if cfg!(windows) {
        std::env::var("COMPUTERNAME").ok()
    } else {
        std::fs::read_to_string("/proc/sys/kernel/hostname").ok()
    };
    let name = name.unwrap_or_default();
    match name.trim() {
        "" => "Computer".into(),
        name => name.chars().take(60).collect(),
    }
}

/// How many changes of each computer are in a value.
pub(super) type Seen = BTreeMap<String, u64>;

/// Whether `a` was there before `b` (`Less`), after it, or is the same. `None`: neither
/// computer knew about the change of the other.
pub(super) fn order(a: &Seen, b: &Seen) -> Option<Ordering> {
    let count = |of: &Seen, id: &String| of.get(id).copied().unwrap_or(0);
    let has_more = |a: &Seen, b: &Seen| a.keys().any(|id| count(a, id) > count(b, id));
    match (has_more(a, b), has_more(b, a)) {
        (true, true) => None,
        (true, false) => Some(Ordering::Greater),
        (false, true) => Some(Ordering::Less),
        (false, false) => Some(Ordering::Equal),
    }
}

/// Something that is the same on all computers in the end.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Item {
    /// When it changed, in milliseconds. Later than the version before in any case.
    pub at: u64,
    /// Who changed it.
    pub by: String,
    pub seen: Seen,
    /// `None`: deleted, or as it is by default. What a newer version of DeepWork wrote
    /// goes on to the others as it is.
    pub value: Option<Value>,
}

impl Item {
    /// Which one counts if two computers changed it at the same time.
    pub fn is_later_than(&self, other: &Self) -> bool {
        (self.at, &self.by) > (other.at, &other.by)
    }
}

/// By key, such as `block/abc`.
pub(super) type Items = BTreeMap<String, Item>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ComputerFile {
    pub format: u32,
    pub computer: Computer,
    /// Counts how often it was written.
    pub count: u64,
    /// Which run of the program wrote it.
    pub run: String,
    pub written_at: f64,
    pub items: Items,
}

impl ComputerFile {
    pub fn seal(&self, code: &SyncCode) -> Vec<u8> {
        let text = serde_json::to_vec(self).expect("plain data");
        seal(code, &self.computer.id, &text)
    }

    pub fn open(code: &SyncCode, id: &str, file: &[u8]) -> Result<Self, Unreadable> {
        let text = crypt::open(code, id, file)?;
        serde_json::from_slice(&text).map_err(|_| Unreadable::Broken)
    }
}

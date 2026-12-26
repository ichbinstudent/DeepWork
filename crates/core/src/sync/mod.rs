//! Keeps the blocks of several computers the same, without a server.
//!
//! Every computer writes an encrypted file into a place that all of them see, such
//! as a folder that Syncthing or a cloud drive keeps the same everywhere, or one on a
//! server of their own. A second one has its statistics.
//! It only ever writes its own files, so nothing can get in each other's way there.
//! The [`Engine`] reads the files of the others and has the service take over what's
//! new. It runs with the rights of the user, and the service decides what is allowed:
//! a block that's locked on this computer can't be weakened from another one.

mod code;
mod crypt;
mod engine;
mod file;
mod history;
mod memory;
mod merge;
mod place;
mod setup;
mod webdav;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::client::{Client, Result};
use crate::is_default;
use crate::model::{BlockConfig, CustomList, PomodoroOverride, Settings};
use crate::protocol::Request;

pub use code::{BadCode, SyncCode};
pub use engine::{Engine, Found, OtherComputer, Problem, Report, Waiting, look_into};
pub use file::Computer;
pub use history::{
    Histories, History, JointSession, OtherHistory, combine, combine_day, join_sessions,
};
pub use memory::{Memory, PlaceConfig, memory_path};
pub use place::{Entry, Folder, Place, shared_folder};
pub use setup::{Where, known_folders, set_up, turn_off};
pub use webdav::WebDav;

/// A block as the computers share it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedBlock {
    pub config: BlockConfig,
    /// So that the password is the same everywhere.
    #[serde(skip_serializing_if = "is_default")]
    pub password_hash: String,
}

/// A session that someone started by hand.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedSession {
    pub start: f64,
    pub until: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub pomodoro: Option<PomodoroOverride>,
}

/// What a block is doing apart from its schedule.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedRun {
    #[serde(skip_serializing_if = "is_default")]
    pub session: Option<SharedSession>,
    /// Until when the schedule is off (0: it isn't).
    #[serde(skip_serializing_if = "is_default")]
    pub paused_until: f64,
}

/// Everything that rarely changes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncConfigs {
    /// By ID.
    pub blocks: BTreeMap<String, SharedBlock>,
    pub custom_lists: Vec<CustomList>,
    pub settings: Settings,
}

/// What the service of this computer has.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncState {
    /// Another one means that the service started over with nothing.
    pub store_id: String,
    /// Changes with `configs`.
    pub config_tag: String,
    /// Left out if the one who asks has them.
    #[serde(skip_serializing_if = "is_default")]
    pub configs: Option<SyncConfigs>,
    /// By the ID of the block, if there is anything to say about it.
    pub runs: BTreeMap<String, SharedRun>,
}

/// A change from another computer for the service of this one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum SyncChange {
    PutBlock {
        id: String,
        block: Box<SharedBlock>,
    },
    DeleteBlock {
        id: String,
    },
    PutList {
        list: CustomList,
    },
    DeleteList {
        id: String,
    },
    Settings {
        settings: Settings,
    },
    /// Starts, changes or ends a session.
    Session {
        id: String,
        #[serde(default)]
        session: Option<SharedSession>,
    },
    /// Turns the schedule of a block off until then, or on again.
    PauseSchedule {
        id: String,
        until: f64,
    },
}

/// The service, as the [`Engine`] needs it.
pub trait Service {
    /// With the configs unless their tag is `known`.
    fn state(&self, known: &str) -> Result<SyncState>;
    fn apply(&self, change: SyncChange) -> Result<()>;
    fn history(&self) -> Result<History>;
}

impl Service for Client {
    fn state(&self, known: &str) -> Result<SyncState> {
        let known_config_tag = Some(known.to_string()).filter(|known| !known.is_empty());
        self.call(&Request::SyncState { known_config_tag })
    }

    fn apply(&self, change: SyncChange) -> Result<()> {
        self.call(&Request::SyncApply { change })
    }

    fn history(&self) -> Result<History> {
        Ok(History {
            days: self.stats(400)?,
            sessions: self.sessions(None, None, None, None)?,
        })
    }
}

#[cfg(test)]
mod tests;

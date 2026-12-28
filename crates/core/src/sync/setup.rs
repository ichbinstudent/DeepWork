//! Turning sync on and off.

use std::path::{Path, PathBuf};
use std::{env, fs, path};

use super::engine::{lock, look_into};
use super::memory::history_path;
use super::{Engine, Folder, Found, Memory, PlaceConfig, SyncCode, WebDav, shared_folder};

/// Where the computers should leave their files, as the user says it.
#[derive(Clone)]
pub enum Where {
    /// Or one around the folder for the files.
    Folder(PathBuf),
    Server {
        address: String,
        user: String,
        password: String,
    },
}

const FILES_ARE_THERE: &str = "There are files of DeepWork in this folder already. If they are \
     from another computer of yours, choose “Add this computer” and enter its code. To start over, \
     delete the folder “DeepWork Sync” first.";
const OTHER_CODE: &str = "The files in this folder belong to computers with another code. Check \
     the code, and that it's the same folder as on your other computer.";

/// Turns sync on, on the first computer without a code, and on the others with the one
/// from there. This can take a while.
pub fn set_up(memory: &Path, place: Where, code: Option<SyncCode>) -> Result<Engine, String> {
    if memory.exists() {
        return Err("Sync is on already. Turn it off first.".into());
    }
    let place = match place {
        Where::Folder(picked) => {
            let picked = path::absolute(&picked).unwrap_or(picked);
            let path = shared_folder(&picked);
            Folder::new(&path).create()?;
            PlaceConfig::Folder { path }
        }
        Where::Server {
            address,
            user,
            password,
        } => PlaceConfig::WebDav(WebDav::find(&address, &user, &password)?),
    };
    let found = look_into(&*place.open(), code.as_ref())?;
    match (found, code.is_some()) {
        (Found::OtherCode, false) => Err(FILES_ARE_THERE.into()),
        (Found::OtherCode, true) => Err(OTHER_CODE.into()),
        _ => Engine::start(Memory::new(place, code), memory),
    }
}

/// Turns sync off, also if its memory can't be read any more.
pub fn turn_off(memory: &Path) -> Result<(), String> {
    if !memory.exists() {
        return Ok(());
    }
    let is_used = lock(memory)?;
    if Memory::load(memory).is_err() {
        let _ = fs::remove_file(history_path(memory));
        return fs::remove_file(memory)
            .map_err(|e| format!("Couldn't delete {}: {e}", memory.display()));
    }
    drop(is_used);
    Engine::open(memory)?.map_or(Ok(()), Engine::stop)
}

/// Folders of this user that some program keeps the same on several computers, with the
/// name of that.
pub fn known_folders() -> Vec<(&'static str, PathBuf)> {
    let folder = |name: &str| env::var_os(name).filter(|dir| !dir.is_empty());
    let home = folder(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let mut known = home.map_or(vec![], |home| known_folders_in(Path::new(&home)));
    if cfg!(windows) {
        // It can be anywhere.
        if let Some(one_drive) = folder("OneDrive") {
            known.retain(|(name, _)| *name != "OneDrive");
            known.insert(0, ("OneDrive", one_drive.into()));
        }
        // A drive of its own, unless the user wants another one.
        let google = [r"G:\My Drive", r"G:\Meine Ablage"].map(|path| ("Google Drive", path.into()));
        known.extend(google);
    }
    known.retain(|(_, path)| path.is_dir());
    known
}

pub(super) fn known_folders_in(home: &Path) -> Vec<(&'static str, PathBuf)> {
    // The name of the program, its folder, and what else must be there.
    let programs = [
        ("OneDrive", "OneDrive", ""),
        ("Syncthing", "Sync", ".stfolder"),
        ("Nextcloud", "Nextcloud", ""),
        ("ownCloud", "ownCloud", ""),
        ("Dropbox", "Dropbox", ""),
        ("Google Drive", "Google Drive", ""),
        ("Google Drive", "My Drive", ""),
        ("Proton Drive", "Proton Drive", ""),
        ("iCloud Drive", "iCloudDrive", ""),
        ("MEGA", "MEGA", ""),
    ];
    let folders = programs.into_iter().map(|(name, folder, sign)| {
        let path = home.join(folder);
        (name, path.join(sign).exists(), path)
    });
    let there = folders.filter(|(_, is_there, _)| *is_there);
    there.map(|(name, _, path)| (name, path)).collect()
}

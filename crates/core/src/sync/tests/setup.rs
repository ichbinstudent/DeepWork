use super::super::setup::known_folders_in;
use super::*;
use crate::client::Result;

/// A service without any blocks.
struct Empty;

impl Service for Empty {
    fn state(&self, _known: &str) -> Result<SyncState> {
        Ok(SyncState {
            store_id: "store".into(),
            config_tag: "tag".into(),
            configs: Some(SyncConfigs::default()),
            ..SyncState::default()
        })
    }

    fn apply(&self, change: SyncChange) -> Result<()> {
        panic!("nothing to change: {change:?}");
    }

    fn history(&self) -> Result<History> {
        Ok(History::default())
    }
}

fn error(result: std::result::Result<Engine, String>) -> String {
    result.map(|_| ()).unwrap_err()
}

#[test]
fn the_code_of_the_first_computer_is_needed_on_the_next() {
    let home = temp_dir();
    let memory = |computer: &str| home.join(computer).join("sync.json");
    let shared = || Where::Folder(home.join("Sync"));

    let mut first = set_up(&memory("a"), shared(), None).unwrap();
    let report = first.cycle(&Empty, NOW);
    assert_eq!((report.problem, report.is_joining), (None, false));
    let folder = home.join("Sync").join("DeepWork Sync");
    assert_eq!(first.memory().place.address(), folder.display().to_string());
    assert!(folder.join("README.txt").exists());

    // On the same computer.
    assert!(error(set_up(&memory("a"), shared(), None)).contains("on already"));
    let next = |code| set_up(&memory("b"), shared(), code);
    assert!(error(next(None)).contains("Add this computer"));
    assert!(error(next(Some(SyncCode::random()))).contains("another code"));
    assert!(!memory("b").exists());

    let mut second = next(Some(first.memory().code())).unwrap();
    let report = second.cycle(&Empty, NOW);
    assert!(!report.is_joining && report.others.len() == 1);
}

#[test]
fn a_computer_waits_for_files_that_are_on_their_way() {
    let home = temp_dir();
    let place = Where::Folder(home.join("Sync"));
    let code = SyncCode::random();
    let folder = home.join("Sync").join("DeepWork Sync");
    fs::create_dir_all(&folder).unwrap();
    // Only its beginning is there.
    fs::write(folder.join("abcdefgh23456789.dwsync"), "DWS").unwrap();
    let mut engine = set_up(&home.join("sync.json"), place, Some(code)).unwrap();
    assert!(engine.cycle(&Empty, NOW).is_joining);
}

#[test]
fn sync_can_be_turned_off_in_any_state() {
    let home = temp_dir();
    let memory = home.join("sync.json");
    assert_eq!(turn_off(&memory), Ok(()));

    let mut engine = set_up(&memory, Where::Folder(home.join("Sync")), None).unwrap();
    engine.cycle(&Empty, NOW);
    assert!(turn_off(&memory).unwrap_err().contains("already"));
    let files = || fs::read_dir(home.join("Sync").join("DeepWork Sync")).unwrap();
    assert_eq!(files().count(), 3);
    drop(engine);
    assert_eq!(turn_off(&memory), Ok(()));
    assert!(!memory.exists());
    // Only the text about the folder is left.
    assert_eq!(files().count(), 1);

    fs::write(&memory, "{").unwrap();
    assert!(Engine::open(&memory).is_err());
    assert_eq!(turn_off(&memory), Ok(()));
    assert!(!memory.exists());
}

#[test]
fn folders_of_sync_programs_are_found() {
    let home = temp_dir();
    for folder in ["OneDrive", "Sync", "Nextcloud", "Documents"] {
        fs::create_dir(home.join(folder)).unwrap();
    }
    let names = || {
        let known = known_folders_in(&home);
        known.iter().map(|(name, _)| *name).collect::<Vec<_>>()
    };
    // Anything can be called "Sync".
    assert_eq!(names(), ["OneDrive", "Nextcloud"]);
    fs::create_dir(home.join("Sync").join(".stfolder")).unwrap();
    assert_eq!(names(), ["OneDrive", "Syncthing", "Nextcloud"]);
}

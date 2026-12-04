use super::*;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::Capabilities;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dw-persist-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.join("state.json")
}

/// State files written by every release so far still load. Add the file
/// of each new format here.
#[test]
fn loads_state_from_earlier_releases() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    // Load a copy: loading makes a backup next to the file.
    let copy = |name: &str| {
        let path = temp(name);
        fs::copy(dir.join(name), &path).unwrap();
        path
    };
    let v010 = load(&copy("state-0.1.0.json")).unwrap();
    assert_eq!(v010.blocks.len(), 2);
    let social = v010
        .blocks
        .iter()
        .find(|b| b.config.name == "Social")
        .unwrap();
    assert_eq!(social.config.lock, LockKind::Strict);
    assert_eq!(social.config.lists, ["social"]);
    assert!(social.rt.session_until > 0.0);
    assert!(!v010.stats.is_empty());
}

#[test]
fn corrupt_state_falls_back_to_the_backup() {
    let path = temp("corrupt");
    fs::write(&path, r#"{"blocks": [], "frozen_until": 5.0}"#).unwrap();
    assert_eq!(load(&path).unwrap().frozen_until, 5.0); // also makes the backup
    fs::write(&path, "{ broken").unwrap();
    assert_eq!(load(&path).unwrap().frozen_until, 5.0);
    assert!(path.with_extension("json.corrupt").exists());
}

#[test]
fn refuses_state_from_a_newer_release() {
    let path = temp("newer");
    let known_good = br#"{"frozen_until":5.0}"#;
    fs::write(backup(&path), known_good).unwrap();
    fs::write(&path, format!(r#"{{"format": {}}}"#, STATE_FORMAT + 1)).unwrap();
    assert!(load(&path).unwrap_err().contains("newer version"));
    assert_eq!(fs::read(backup(&path)).unwrap(), known_good);
    assert!(load(&temp("missing")).unwrap().blocks.is_empty());
}

#[test]
fn read_errors_do_not_start_with_empty_state() {
    let path = temp("read-error");
    fs::create_dir(&path).unwrap();
    assert!(load(&path).unwrap_err().contains("cannot read"));

    fs::remove_dir(&path).unwrap();
    fs::write(&path, "{ broken").unwrap();
    fs::create_dir(backup(&path)).unwrap();
    assert!(load(&path).unwrap_err().contains("state.json.bak"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "{ broken");
}

#[test]
fn failed_save_stays_pending_and_retries_with_latest_state() {
    let parent = temp("save-retry").with_file_name("missing");
    let path = parent.join("state.json");
    let mut daemon = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    daemon.p.frozen_until = 5.0;
    daemon.dirty = true;
    let daemon = Mutex::new(daemon);
    let mut last_save = Instant::now();
    let before = last_save;

    assert!(save_if_needed(&path, &daemon, &mut last_save).is_err());
    assert_eq!(last_save, before);
    {
        let mut state = daemon.lock().unwrap();
        assert!(state.dirty);
        state.p.frozen_until = 10.0;
    }

    fs::create_dir(&parent).unwrap();
    save_if_needed(&path, &daemon, &mut last_save).unwrap();
    assert!(!daemon.lock().unwrap().dirty);
    assert_eq!(load(&path).unwrap().frozen_until, 10.0);
}

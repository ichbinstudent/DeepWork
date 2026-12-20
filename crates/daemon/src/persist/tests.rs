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
fn load_for_cleanup_fails_closed_when_corrupt_without_backup() {
    let path = temp("cleanup-corrupt");
    assert!(load_for_cleanup(&path).unwrap().blocks.is_empty());

    fs::write(&path, "{ broken").unwrap();
    assert!(load_for_cleanup(&path).is_err());

    fs::write(backup(&path), r#"{"blocks": [], "frozen_until": 9.0}"#).unwrap();
    assert_eq!(load_for_cleanup(&path).unwrap().frozen_until, 9.0);
}

#[test]
fn load_for_cleanup_handles_missing_primary_with_backup() {
    let path = temp("cleanup-missing-primary");
    fs::write(backup(&path), r#"{"blocks": [], "frozen_until": 12.0}"#).unwrap();
    assert_eq!(load_for_cleanup(&path).unwrap().frozen_until, 12.0);
    assert!(
        !path.exists(),
        "load_for_cleanup must not restore/write state.json"
    );

    fs::write(backup(&path), "{ broken").unwrap();
    assert!(load_for_cleanup(&path).is_err());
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
    let daemon = RwLock::new(daemon);
    let mut last_save = Instant::now();
    let before = last_save;

    assert!(save_if_needed(&path, &daemon, &mut last_save).is_err());
    assert_eq!(last_save, before);
    {
        let mut state = daemon.write().unwrap();
        assert!(state.dirty);
        state.p.frozen_until = 10.0;
    }

    fs::create_dir(&parent).unwrap();
    save_if_needed(&path, &daemon, &mut last_save).unwrap();
    assert!(!daemon.read().unwrap().dirty);
    assert_eq!(load(&path).unwrap().frozen_until, 10.0);
}

#[test]
fn clean_state_skips_writes_after_30_seconds() {
    let path = temp("clean-skip");
    let daemon = RwLock::new(Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    ));
    let mut last_save = Instant::now() - Duration::from_secs(60);
    let before = last_save;

    save_if_needed(&path, &daemon, &mut last_save).unwrap();
    assert!(!path.exists(), "clean daemon must not write state.json");
    assert_eq!(last_save, before);
}

#[test]
fn stats_dirty_saves_only_after_30_seconds() {
    let path = temp("stats-dirty");
    let mut d = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    d.stats_dirty = true;
    let daemon = RwLock::new(d);

    let mut last_save = Instant::now();
    save_if_needed(&path, &daemon, &mut last_save).unwrap();
    assert!(!path.exists(), "stats_dirty should wait 30s");
    assert!(daemon.read().unwrap().stats_dirty);

    last_save = Instant::now() - Duration::from_secs(31);
    save_if_needed(&path, &daemon, &mut last_save).unwrap();
    assert!(path.exists(), "stats_dirty should save after 30s");
    assert!(!daemon.read().unwrap().stats_dirty);
}

#[test]
fn background_saver_persists_retries_and_flushes() {
    let parent = temp("bg-saver").with_file_name("missing-bg");
    let path = parent.join("state.json");
    let mut d = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    d.p.frozen_until = 42.0;
    d.dirty = true;
    let daemon = Arc::new(RwLock::new(d));

    let saver = Saver::new(path.clone(), daemon.clone());
    // First attempt fails because parent dir does not exist; worker re-marks dirty.
    saver.save_if_needed(&daemon);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !daemon.read().unwrap().dirty && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(daemon.read().unwrap().dirty);

    // Create parent dir, update state, and flush cleanly.
    fs::create_dir(&parent).unwrap();
    {
        let mut st = daemon.write().unwrap();
        st.dirty = false;
        st.stats_dirty = true;
        st.p.frozen_until = 99.0;
    }
    saver.flush(&daemon);
    assert!(!daemon.read().unwrap().dirty);
    assert!(!daemon.read().unwrap().stats_dirty);
    assert_eq!(load(&path).unwrap().frozen_until, 99.0);
}

#[test]
fn restart_on_same_boot_reconciles_clock_and_timezone_changes() {
    use deepwork_core::model::{BlockConfig, DAY, fixed_zone, pin_zone, system_zone};
    use deepwork_core::protocol::Request;

    let path = temp("restart-clock-sync");
    let utc = fixed_zone(0);
    let east = fixed_zone(5 * 3600);
    let t0 = 1_800_000_000.0 - (1_800_000_000.0 % DAY) + 23.0 * 3600.0 + 30.0 * 60.0; // 23:30 UTC
    let mono0 = 5_000.0;

    // First daemon run: start a strict 60-minute session with 10m break allowance, exhaust it.
    let mut d1 = Daemon::new(
        Persisted::default(),
        "boot-42".into(),
        Capabilities::all("test"),
    );
    d1.sync_clock_and_zone(t0, mono0, utc.clone());
    let id: String = serde_json::from_value(
        d1.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Focus".into(),
                    websites: vec!["reddit.com".into()],
                    lock: LockKind::Strict,
                    allowance_minutes: 10,
                    ..Default::default()
                },
                password: None,
            },
            t0,
        )
        .data,
    )
    .unwrap();
    assert!(
        d1.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
            },
            t0,
        )
        .ok
    );
    assert!(
        d1.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 10,
            },
            t0,
        )
        .ok
    );
    assert_eq!(d1.p.blocks[0].allowance_left(t0), 0.0);

    // Advance past the 60s Strict undo grace window before saving so the block is armed and locked.
    let t_save = t0 + 65.0;
    let mono_save = mono0 + 65.0;
    d1.sync_clock_and_zone(t_save, mono_save, utc.clone());

    // Save state.json to disk.
    let d1_lock = Arc::new(RwLock::new(d1));
    let saver = Saver::new(path.clone(), d1_lock.clone());
    saver.save_sync(&d1_lock).unwrap();

    // Verify persisted baseline fields are written.
    let loaded = load(&path).unwrap();
    assert_eq!(loaded.last_wall, Some(t_save));
    assert_eq!(loaded.last_boot_id.as_deref(), Some("boot-42"));
    assert!(loaded.last_zone.is_some());
    if crate::STEADY_IS_BOOT_TIME {
        assert_eq!(loaded.last_mono, Some(mono_save));
    }

    // Restart Daemon on the SAME boot after a +2-hour wall-clock jump across midnight
    // (only 5s of monotonic time passed) AND a time-zone change (UTC -> UTC+5).
    let t_restart = t_save + 7205.0;
    let mono_restart = mono_save + 5.0;
    let mut d2 = Daemon::new(loaded.clone(), "boot-42".into(), Capabilities::all("test"));
    d2.sync_clock_and_zone(t_restart, mono_restart, east.clone());

    // Session deadline was shifted by +7200s so ~58m50s remain.
    let rem = d2.p.blocks[0].rt.session_until - t_restart;
    assert!(
        (rem - (3600.0 - 65.0 - 5.0)).abs() < 1e-6,
        "restarted daemon must preserve remaining session time, got {rem}"
    );
    assert!(d2.p.blocks[0].locked(t_restart, "boot-42"));
    // Break allowance carried over across both the midnight clock jump and the zone change.
    assert_eq!(d2.p.blocks[0].allowance_left(t_restart), 0.0);

    // Restarting on a DIFFERENT boot (real power-off for 2 hours) does not treat
    // elapsed wall time as a forward clock jump, but still detects the time-zone change.
    let mut d3 = Daemon::new(loaded, "boot-99".into(), Capabilities::all("test"));
    d3.sync_clock_and_zone(t_restart, 10.0, east);
    assert!(
        !d3.p.blocks[0].session_active(t_restart),
        "elapsed time across a real reboot should not be shifted forward"
    );

    pin_zone(system_zone());
}

#[test]
fn missing_primary_falls_back_to_backup_and_both_missing_is_fresh() {
    let path = temp("missing-primary");
    // Both state.json and state.json.bak absent -> fresh default state.
    let fresh = load(&path).unwrap();
    assert!(fresh.blocks.is_empty());
    assert_eq!(fresh.frozen_until, 0.0);

    // Commit state via Saver::save_sync, which writes both state.json and state.json.bak.
    let mut d = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    d.p.frozen_until = 123.0;
    d.dirty = true;
    let daemon = Arc::new(RwLock::new(d));
    let saver = Saver::new(path.clone(), daemon.clone());
    saver.save_sync(&daemon).unwrap();
    assert!(path.exists());
    assert!(backup(&path).exists());

    // Delete primary state.json; load must recover from state.json.bak.
    fs::remove_file(&path).unwrap();
    let recovered = load(&path).unwrap();
    assert_eq!(recovered.frozen_until, 123.0);
    assert!(path.exists(), "primary state.json restored from backup");
}

#[test]
fn rolling_backup_updates_on_every_commit_and_recovers_latest_on_corruption() {
    let path = temp("rolling-backup");
    let mut d = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    d.p.frozen_until = 10.0;
    d.dirty = true;
    let daemon = Arc::new(RwLock::new(d));
    let saver = Saver::new(path.clone(), daemon.clone());

    saver.save_sync(&daemon).unwrap();
    assert_eq!(load(&path).unwrap().frozen_until, 10.0);

    // Runtime mutation committed synchronously must also advance state.json.bak.
    {
        let mut st = daemon.write().unwrap();
        st.p.frozen_until = 77.0;
        st.dirty = true;
    }
    saver.save_sync(&daemon).unwrap();

    // Corrupt primary state.json -> must recover latest committed value (77.0).
    fs::write(&path, "{ corrupt json").unwrap();
    let recovered = load(&path).unwrap();
    assert_eq!(recovered.frozen_until, 77.0);
    assert!(path.with_extension("json.corrupt").exists());
}

#[test]
fn save_sync_reports_error_and_keeps_dirty_when_write_fails() {
    let parent = temp("sync-err").with_file_name("no-such-dir");
    let path = parent.join("state.json");
    let mut d = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    d.p.frozen_until = 55.0;
    d.dirty = true;
    let daemon = Arc::new(RwLock::new(d));
    let saver = Saver::new(path.clone(), daemon.clone());

    assert!(saver.save_sync(&daemon).is_err());
    assert!(daemon.read().unwrap().dirty);

    // Once directory exists, subsequent save_sync succeeds.
    fs::create_dir(&parent).unwrap();
    saver.save_sync(&daemon).unwrap();
    assert!(!daemon.read().unwrap().dirty);
    assert_eq!(load(&path).unwrap().frozen_until, 55.0);
}

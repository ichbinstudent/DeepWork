use super::*;
use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::{Capabilities, Request};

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
    let loaded = load(&copy("state-0.1.0.json")).unwrap();
    assert!(loaded.recovery.is_none());
    let v010 = loaded.persisted;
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
    let clean = load(&path).unwrap();
    assert_eq!(clean.persisted.frozen_until, 5.0); // also makes the backup
    assert!(clean.recovery.is_none());
    fs::write(&path, "{ broken").unwrap();
    let recovered = load(&path).unwrap();
    assert_eq!(recovered.persisted.frozen_until, 5.0);
    let corrupt_file = path.with_extension("json.corrupt");
    assert!(corrupt_file.exists());
    let notice = recovered.recovery.expect("expected recovery notice");
    assert_eq!(notice.outcome, StateRecoveryOutcome::RestoredFromBackup);
    assert_eq!(
        notice.corrupt_path.as_deref(),
        Some(corrupt_file.to_string_lossy().as_ref())
    );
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
    assert!(load(&temp("missing")).unwrap().persisted.blocks.is_empty());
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
    daemon.runtime_dirty = true;
    let daemon = RwLock::new(daemon);
    let mut last_save = Instant::now();
    let before = last_save;

    assert!(save_if_needed(&path, &daemon, &mut last_save).is_err());
    assert_eq!(last_save, before);
    {
        let mut state = daemon.write().unwrap();
        assert!(state.runtime_dirty);
        state.p.frozen_until = 10.0;
    }

    fs::create_dir(&parent).unwrap();
    save_if_needed(&path, &daemon, &mut last_save).unwrap();
    assert!(!daemon.read().unwrap().runtime_dirty);
    assert_eq!(load(&path).unwrap().persisted.frozen_until, 10.0);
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
    assert!(
        !config_path(&path).exists() && !runtime_path(&path).exists() && !path.exists(),
        "clean daemon must not write state files"
    );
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
    assert!(!runtime_path(&path).exists(), "stats_dirty should wait 30s");
    assert!(daemon.read().unwrap().stats_dirty);

    last_save = Instant::now() - Duration::from_secs(31);
    save_if_needed(&path, &daemon, &mut last_save).unwrap();
    assert!(
        runtime_path(&path).exists(),
        "stats_dirty should save runtime.json after 30s"
    );
    assert!(
        !config_path(&path).exists(),
        "stats_dirty must never write config.json"
    );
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
    d.runtime_dirty = true;
    let daemon = Arc::new(RwLock::new(d));

    let saver = Saver::new(path.clone(), daemon.clone());
    // First attempt fails because parent dir does not exist; worker re-marks runtime_dirty.
    saver.save_if_needed(&daemon);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !daemon.read().unwrap().runtime_dirty && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(daemon.read().unwrap().runtime_dirty);

    // Create parent dir, update state, and flush cleanly.
    fs::create_dir(&parent).unwrap();
    {
        let mut st = daemon.write().unwrap();
        st.runtime_dirty = false;
        st.stats_dirty = true;
        st.p.frozen_until = 99.0;
    }
    saver.flush(&daemon);
    assert!(!daemon.read().unwrap().runtime_dirty);
    assert!(!daemon.read().unwrap().stats_dirty);
    assert_eq!(load(&path).unwrap().persisted.frozen_until, 99.0);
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
                pomodoro: None,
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
    let loaded = load(&path).unwrap().persisted;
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
fn restart_on_different_boot_backward_clock_jump_preserves_scheduled_block_and_freeze() {
    use deepwork_core::model::{
        BlockConfig, DAY, STRICT_UNDO_GRACE, Settings, WEEK_MINUTES, fixed_zone, minute_of_week_in,
        pin_zone, system_zone,
    };
    use deepwork_core::protocol::Request;

    let path = temp("restart-backward-clock-sync");
    let utc = fixed_zone(0);
    // Align to an exact minute boundary at 12:00 UTC so m - 60..m + 60 fits cleanly within the week.
    let base = 1_800_000_000.0 - (1_800_000_000.0 % DAY) + 12.0 * 3600.0;
    let m = minute_of_week_in(base, &utc).floor() as u32;
    assert!(m >= 60 && m + 120 <= WEEK_MINUTES);
    let window = vec![[m - 30, m + 60]]; // 90-minute window, 60m remaining at `base`
    let mono0 = 5_000.0;

    // First daemon run on boot-42: configure an active scheduled Strict block and scheduled freeze.
    let mut d1 = Daemon::new(
        Persisted::default(),
        "boot-42".into(),
        Capabilities::all("Linux"),
    );
    d1.sync_clock_and_zone(base, mono0, utc.clone());
    let id: String = serde_json::from_value(
        d1.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Scheduled Focus".into(),
                    websites: vec!["reddit.com".into()],
                    schedule: window.clone(),
                    schedule_enabled: true,
                    lock: LockKind::Strict,
                    ..Default::default()
                },
                password: None,
            },
            base,
        )
        .data,
    )
    .unwrap();
    assert!(
        d1.handle(
            Request::SetSettings {
                settings: Settings {
                    freeze_schedule: window,
                    freeze_schedule_enabled: true,
                    ..Settings::default()
                },
            },
            base,
        )
        .ok
    );

    // Advance past undo grace so the block is armed and both schedules are active before saving.
    let t_save = base + STRICT_UNDO_GRACE + 5.0;
    let mono_save = mono0 + STRICT_UNDO_GRACE + 5.0;
    d1.sync_clock_and_zone(t_save, mono_save, utc.clone());
    let plan_before = d1.tick(t_save, 1.0, 1.0);
    assert!(plan_before.domains.contains("reddit.com"));
    assert!(plan_before.frozen);
    let expected_rem = (base + 60.0 * 60.0) - t_save;

    let d1_lock = Arc::new(RwLock::new(d1));
    let saver = Saver::new(path.clone(), d1_lock.clone());
    saver.save_sync(&d1_lock).unwrap();
    let loaded = load(&path).unwrap().persisted;

    // Restart on a DIFFERENT boot with the wall clock set 3 hours backward (before the schedule).
    let t_restart = t_save - 3.0 * 3600.0;
    let mut d2 = Daemon::new(loaded, "boot-99".into(), Capabilities::all("Linux"));
    d2.sync_clock_and_zone(t_restart, 10.0, utc);

    let plan_after = d2.tick(t_restart, 1.0, 1.0);
    assert!(
        plan_after.domains.contains("reddit.com"),
        "scheduled block must remain enforcing after cross-restart backward jump"
    );
    assert!(
        !d2.handle(Request::StopBlock { id: id.clone() }, t_restart)
            .ok,
        "scheduled block must remain locked after cross-restart backward jump"
    );
    assert!(
        ((d2.p.blocks[0].rt.session_until - t_restart) - expected_rem).abs() < 2.0,
        "scheduled block session_until should preserve remaining time, got {}",
        d2.p.blocks[0].rt.session_until - t_restart
    );
    assert!(
        plan_after.frozen,
        "scheduled freeze must remain active after cross-restart backward jump"
    );
    assert!(
        ((d2.p.frozen_until - t_restart) - expected_rem).abs() < 2.0,
        "scheduled freeze should preserve remaining time, got {}",
        d2.p.frozen_until - t_restart
    );

    // Both expire once the remaining scheduled duration elapses.
    let t_expired = t_restart + expected_rem + 60.0;
    let plan_expired = d2.tick(t_expired, expected_rem + 60.0, expected_rem + 60.0);
    assert!(plan_expired.domains.is_empty());
    assert!(!plan_expired.frozen);
    assert!(d2.handle(Request::StopBlock { id }, t_expired).ok);

    pin_zone(system_zone());
}

#[test]
fn missing_primary_falls_back_to_backup_and_both_missing_is_fresh() {
    let path = temp("missing-primary");
    let rt_file = runtime_path(&path);
    // All state files absent -> fresh default state.
    let fresh = load(&path).unwrap();
    assert!(fresh.recovery.is_none());
    assert!(fresh.persisted.blocks.is_empty());
    assert_eq!(fresh.persisted.frozen_until, 0.0);

    // Commit runtime state via Saver::save_sync, which writes runtime.json and runtime.json.bak.
    let mut d = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    d.p.frozen_until = 123.0;
    d.runtime_dirty = true;
    let daemon = Arc::new(RwLock::new(d));
    let saver = Saver::new(path.clone(), daemon.clone());
    saver.save_sync(&daemon).unwrap();
    assert!(rt_file.exists());
    assert!(backup(&rt_file).exists());

    // Delete primary runtime.json; load must recover from runtime.json.bak.
    fs::remove_file(&rt_file).unwrap();
    let recovered = load(&path).unwrap();
    assert_eq!(recovered.persisted.frozen_until, 123.0);
    assert_eq!(
        recovered.recovery.as_ref().map(|r| r.outcome),
        Some(StateRecoveryOutcome::RestoredFromBackup)
    );
    assert!(
        rt_file.exists(),
        "primary runtime.json restored from backup"
    );
}

#[test]
fn rolling_backup_updates_on_every_commit_and_recovers_latest_on_corruption() {
    let path = temp("rolling-backup");
    let rt_file = runtime_path(&path);
    let mut d = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    d.p.frozen_until = 10.0;
    d.runtime_dirty = true;
    let daemon = Arc::new(RwLock::new(d));
    let saver = Saver::new(path.clone(), daemon.clone());

    saver.save_sync(&daemon).unwrap();
    assert_eq!(load(&path).unwrap().persisted.frozen_until, 10.0);

    // Runtime mutation committed synchronously must also advance runtime.json.bak.
    {
        let mut st = daemon.write().unwrap();
        st.p.frozen_until = 77.0;
        st.runtime_dirty = true;
    }
    saver.save_sync(&daemon).unwrap();

    // Corrupt primary runtime.json -> must recover latest committed value (77.0).
    fs::write(&rt_file, "{ corrupt json").unwrap();
    let recovered = load(&path).unwrap();
    assert_eq!(recovered.persisted.frozen_until, 77.0);
    assert!(rt_file.with_extension("json.corrupt").exists());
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
    d.runtime_dirty = true;
    let daemon = Arc::new(RwLock::new(d));
    let saver = Saver::new(path.clone(), daemon.clone());

    assert!(saver.save_sync(&daemon).is_err());
    assert!(daemon.read().unwrap().runtime_dirty);

    // Once directory exists, subsequent save_sync succeeds.
    fs::create_dir(&parent).unwrap();
    saver.save_sync(&daemon).unwrap();
    assert!(!daemon.read().unwrap().runtime_dirty);
    assert_eq!(load(&path).unwrap().persisted.frozen_until, 55.0);
}

#[test]
fn create_and_update_write_config_while_runtime_and_stats_write_only_runtime() {
    let path = temp("split-domain-writes");
    let cfg_file = config_path(&path);
    let rt_file = runtime_path(&path);
    let now = 1_700_000_000.0;

    let daemon = Arc::new(RwLock::new(Daemon::new_at(
        Persisted {
            last_zone: Some(PersistedZone::from_zone(
                &deepwork_core::model::system_zone(),
                now,
            )),
            ..Persisted::default()
        },
        "boot-1".into(),
        Capabilities::all("test"),
        now,
    )));
    let saver = Saver::new(path.clone(), daemon.clone());

    // CreateBlock writes config.json only.
    let cfg = BlockConfig {
        name: "Work".into(),
        websites: vec!["example.com".into()],
        lock: LockKind::None,
        allowance_minutes: 10,
        ..Default::default()
    };
    let created = daemon.write().unwrap().handle(
        Request::CreateBlock {
            config: cfg.clone(),
            password: None,
        },
        now,
    );
    assert!(created.ok, "{:?}", created.error);
    let id = created.data.as_str().unwrap().to_string();
    saver.save_sync(&daemon).unwrap();
    assert!(cfg_file.exists(), "CreateBlock must write config.json");
    assert!(
        !rt_file.exists(),
        "CreateBlock without protect_until must not write runtime.json"
    );

    // UpdateBlock updates config.json only.
    let mut updated_cfg = cfg;
    updated_cfg.websites.push("news.ycombinator.com".into());
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(
                Request::UpdateBlock {
                    id: id.clone(),
                    config: updated_cfg,
                    password: None,
                },
                now,
            )
            .ok
    );
    saver.save_sync(&daemon).unwrap();
    assert!(!rt_file.exists());
    let cfg_seq_after_update = daemon.read().unwrap().config_save_seq;
    let cfg_bytes_before = fs::read(&cfg_file).unwrap();
    #[cfg(unix)]
    let cfg_ino_before = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&cfg_file).unwrap().ino()
    };

    // StartBlock, TakeBreak, StopBlock (after exit cooldown), Freeze, and update_stats
    // must update ONLY runtime.json and never rewrite config.json.
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 30,
                    pomodoro: None,
                },
                now,
            )
            .ok
    );
    saver.save_sync(&daemon).unwrap();
    assert!(rt_file.exists());

    // TakeBreak (two calls because LockKind::None has a 30s per-action exit cooldown).
    let _ = daemon.write().unwrap().handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 2,
        },
        now + 1.0,
    );
    saver.save_sync(&daemon).unwrap();
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(
                Request::TakeBreak {
                    id: id.clone(),
                    minutes: 2,
                },
                now + 32.0,
            )
            .ok
    );
    saver.save_sync(&daemon).unwrap();

    // StopBlock (two calls because LockKind::None has a 30s per-action exit cooldown).
    let _ = daemon
        .write()
        .unwrap()
        .handle(Request::StopBlock { id: id.clone() }, now + 33.0);
    saver.save_sync(&daemon).unwrap();
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(Request::StopBlock { id: id.clone() }, now + 64.0)
            .ok
    );
    saver.save_sync(&daemon).unwrap();

    assert!(
        daemon
            .write()
            .unwrap()
            .handle(Request::Freeze { minutes: 5 }, now + 65.0)
            .ok
    );
    saver.save_sync(&daemon).unwrap();

    // Advance stats via tick (enforcing or frozen) and flush after 30s.
    daemon.write().unwrap().tick(now + 66.0, 1.0, 1.0);
    assert!(daemon.read().unwrap().stats_dirty);
    assert!(!daemon.read().unwrap().config_dirty);
    let mut old_last = Instant::now() - Duration::from_secs(31);
    save_if_needed(&path, &daemon, &mut old_last).unwrap();

    // Regression check: none of the runtime/stats mutations touched config.json.
    assert_eq!(
        daemon.read().unwrap().config_save_seq,
        cfg_seq_after_update,
        "runtime/stats mutations must not trigger config.json saves"
    );
    assert_eq!(fs::read(&cfg_file).unwrap(), cfg_bytes_before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            fs::metadata(&cfg_file).unwrap().ino(),
            cfg_ino_before,
            "config.json must not be rewritten by runtime or stats saves"
        );
    }

    let loaded = load(&path).unwrap().persisted;
    assert_eq!(loaded.blocks.len(), 1);
    assert_eq!(loaded.blocks[0].config.websites.len(), 2);
    assert!(loaded.frozen_until > now);
    assert!(!loaded.stats.is_empty());
}

#[test]
fn split_files_recover_from_corrupt_or_missing_primary_and_refuse_newer_format() {
    let path = temp("split-recovery");
    let cfg_file = config_path(&path);
    let rt_file = runtime_path(&path);
    let now = 1_700_000_000.0;

    let daemon = Arc::new(RwLock::new(Daemon::new_at(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
        now,
    )));
    let saver = Saver::new(path.clone(), daemon.clone());
    let created = daemon.write().unwrap().handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Deep".into(),
                websites: vec!["example.com".into()],
                lock: LockKind::Strict,
                ..Default::default()
            },
            password: None,
        },
        now,
    );
    let id = created.data.as_str().unwrap().to_string();
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(
                Request::StartBlock {
                    id,
                    minutes: 20,
                    pomodoro: None
                },
                now
            )
            .ok
    );
    saver.save_sync(&daemon).unwrap();
    let good_cfg = fs::read(&cfg_file).unwrap();
    let good_rt = fs::read(&rt_file).unwrap();

    // Corrupt config.json -> recovers from config.json.bak and writes config.json.corrupt.
    fs::write(&cfg_file, "{ corrupt config").unwrap();
    let recovered = load(&path).unwrap();
    assert_eq!(recovered.persisted.blocks.len(), 1);
    assert_eq!(recovered.persisted.blocks[0].config.name, "Deep");
    assert!(recovered.persisted.blocks[0].rt.session_until > now);
    assert!(cfg_file.with_extension("json.corrupt").exists());
    assert_eq!(
        recovered.recovery.as_ref().map(|r| r.outcome),
        Some(StateRecoveryOutcome::RestoredFromBackup)
    );

    // Missing config.json -> recovers from config.json.bak and restores config.json.
    fs::remove_file(&cfg_file).unwrap();
    let recovered = load(&path).unwrap();
    assert_eq!(recovered.persisted.blocks.len(), 1);
    assert!(cfg_file.exists());
    assert_eq!(
        recovered.recovery.as_ref().map(|r| r.outcome),
        Some(StateRecoveryOutcome::RestoredFromBackup)
    );

    // Corrupt runtime.json -> recovers from runtime.json.bak and writes runtime.json.corrupt.
    fs::write(&rt_file, "{ corrupt runtime").unwrap();
    let recovered = load(&path).unwrap();
    assert_eq!(recovered.persisted.blocks.len(), 1);
    assert!(recovered.persisted.blocks[0].rt.session_until > now);
    assert!(rt_file.with_extension("json.corrupt").exists());
    assert_eq!(
        recovered.recovery.as_ref().map(|r| r.outcome),
        Some(StateRecoveryOutcome::RestoredFromBackup)
    );

    // Missing runtime.json -> recovers from runtime.json.bak and restores runtime.json.
    fs::remove_file(&rt_file).unwrap();
    let recovered = load(&path).unwrap();
    assert!(recovered.persisted.blocks[0].rt.session_until > now);
    assert!(rt_file.exists());
    assert_eq!(
        recovered.recovery.as_ref().map(|r| r.outcome),
        Some(StateRecoveryOutcome::RestoredFromBackup)
    );

    // Newer STATE_FORMAT in config.json is refused without overwriting config.json.bak.
    fs::write(&cfg_file, format!(r#"{{"format": {}}}"#, STATE_FORMAT + 1)).unwrap();
    assert!(load(&path).unwrap_err().contains("newer version"));
    assert_eq!(fs::read(backup(&cfg_file)).unwrap(), good_cfg);
    fs::write(&cfg_file, &good_cfg).unwrap();

    // Newer STATE_FORMAT in runtime.json is refused without overwriting runtime.json.bak.
    fs::write(&rt_file, format!(r#"{{"format": {}}}"#, STATE_FORMAT + 1)).unwrap();
    assert!(load(&path).unwrap_err().contains("newer version"));
    assert_eq!(fs::read(backup(&rt_file)).unwrap(), good_rt);
}

#[test]
fn load_for_cleanup_fails_closed_for_split_files() {
    let path = temp("split-cleanup");
    let cfg_file = config_path(&path);
    let rt_file = runtime_path(&path);

    // Valid config + corrupt runtime without backup -> fail closed, no writes.
    fs::write(&cfg_file, r#"{"format": 1, "blocks": []}"#).unwrap();
    fs::write(&rt_file, "{ broken").unwrap();
    assert!(load_for_cleanup(&path).is_err());
    assert!(!rt_file.with_extension("json.corrupt").exists());

    // Corrupt config without backup + valid runtime -> fail closed.
    fs::write(&rt_file, r#"{"format": 1, "frozen_until": 0.0}"#).unwrap();
    fs::write(&cfg_file, "{ broken").unwrap();
    assert!(load_for_cleanup(&path).is_err());
    assert!(!cfg_file.with_extension("json.corrupt").exists());

    // Missing runtime.json with valid runtime.json.bak -> succeeds without restoring primary.
    fs::write(&cfg_file, r#"{"format": 1, "blocks": []}"#).unwrap();
    fs::remove_file(&rt_file).unwrap();
    fs::write(backup(&rt_file), r#"{"format": 1, "frozen_until": 42.0}"#).unwrap();
    assert_eq!(load_for_cleanup(&path).unwrap().frozen_until, 42.0);
    assert!(!rt_file.exists());

    // Missing runtime.json with corrupt runtime.json.bak -> fail closed.
    fs::write(backup(&rt_file), "{ broken").unwrap();
    assert!(load_for_cleanup(&path).is_err());
}

#[test]
fn reconciles_orphan_runtime_and_missing_runtime_entries_on_load() {
    let path = temp("reconcile");
    let cfg_file = config_path(&path);
    let rt_file = runtime_path(&path);

    let cfg = PersistedConfig {
        format: STATE_FORMAT,
        blocks: vec![
            BlockDef {
                id: "b1".into(),
                config: Arc::new(BlockConfig {
                    name: "First".into(),
                    ..Default::default()
                }),
                password_hash: String::new(),
            },
            BlockDef {
                id: "b2".into(),
                config: Arc::new(BlockConfig {
                    name: "Second".into(),
                    ..Default::default()
                }),
                password_hash: String::new(),
            },
        ],
        ..Default::default()
    };
    let mut rt_blocks = BTreeMap::new();
    rt_blocks.insert(
        "b1".into(),
        BlockRuntime {
            session_until: 500.0,
            ..Default::default()
        },
    );
    rt_blocks.insert(
        "orphan".into(),
        BlockRuntime {
            session_until: 999.0,
            ..Default::default()
        },
    );
    let rt = PersistedRuntime {
        format: STATE_FORMAT,
        blocks: rt_blocks,
        frozen_until: 12.0,
        ..Default::default()
    };
    fs::write(&cfg_file, serde_json::to_vec(&cfg).unwrap()).unwrap();
    fs::write(&rt_file, serde_json::to_vec(&rt).unwrap()).unwrap();

    let loaded = load(&path).unwrap().persisted;
    assert_eq!(loaded.blocks.len(), 2);
    assert_eq!(loaded.blocks[0].id, "b1");
    assert_eq!(loaded.blocks[0].rt.session_until, 500.0);
    assert_eq!(loaded.blocks[1].id, "b2");
    assert_eq!(loaded.blocks[1].rt, BlockRuntime::default());
    assert_eq!(loaded.frozen_until, 12.0);
}

#[test]
fn partial_migration_from_legacy_state_preserves_both_halves() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let path = temp("partial-migration");
    fs::copy(dir.join("state-0.1.0.json"), &path).unwrap();

    let loaded = load(&path).unwrap().persisted;
    assert_eq!(loaded.blocks.len(), 2);

    // Perform a runtime-only mutation (Freeze) and commit: only runtime.json is written.
    let daemon = Arc::new(RwLock::new(Daemon::new(
        loaded,
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    let saver = Saver::new(path.clone(), daemon.clone());
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(Request::Freeze { minutes: 5 }, 1_800_000_000.0)
            .ok
    );
    saver.save_sync(&daemon).unwrap();
    assert!(!config_path(&path).exists());
    assert!(runtime_path(&path).exists());

    // Reloading must preserve both the legacy blocks from state.json and the new freeze from runtime.json.
    let reloaded = load(&path).unwrap().persisted;
    assert_eq!(reloaded.blocks.len(), 2);
    assert!(reloaded.frozen_until > 1_800_000_000.0);
}

#[test]
fn large_blocklist_50k_domains_runtime_and_stats_saves_stay_compact_and_share_arcs() {
    let path = temp("large-50k");
    let cfg_file = config_path(&path);
    let rt_file = runtime_path(&path);
    let now = 1_700_000_000.0;

    // 3 locked blocks totaling 50,000 domains (respecting MAX_WEBSITES = 20_000 per block).
    let mut blocks = Vec::new();
    let mut idx = 0usize;
    for (b_i, count) in [20_000usize, 20_000, 10_000].into_iter().enumerate() {
        let mut websites = Vec::with_capacity(count);
        for _ in 0..count {
            websites.push(format!("domain-{idx:05}.example.com"));
            idx += 1;
        }
        let mut b = Block::new(BlockConfig {
            name: format!("Block {b_i}"),
            websites,
            lock: LockKind::Strict,
            allowance_minutes: 15,
            ..Default::default()
        });
        b.rt.session_start = now - 120.0;
        b.rt.session_until = now + 3600.0;
        blocks.push(b);
    }
    let first_id = blocks[0].id.clone();

    let persisted = Persisted {
        format: STATE_FORMAT,
        blocks,
        ..Default::default()
    };
    let daemon = Arc::new(RwLock::new(Daemon::new_at(
        persisted,
        "boot-1".into(),
        Capabilities::all("test"),
        now,
    )));

    // Populate lock_order with all 50,000 locked domains.
    daemon.write().unwrap().tick(now + 1.0, 1.0, 1.0);
    {
        let d = daemon.read().unwrap();
        assert_eq!(d.p.lock_order.len(), 50_000);
        // Verify snapshot_config shares Arc pointers without deep-cloning 50k domains.
        let cfg_snap = snapshot_config(&d);
        assert!(Arc::ptr_eq(&d.p.lock_order, &cfg_snap.lock_order));
        for (orig, snap) in d.p.blocks.iter().zip(cfg_snap.blocks.iter()) {
            assert!(Arc::ptr_eq(&orig.config, &snap.config));
        }
    }

    // Initial commit writes both config.json and runtime.json.
    let saver = Saver::new(path.clone(), daemon.clone());
    saver.save_sync(&daemon).unwrap();
    let cfg_len = fs::metadata(&cfg_file).unwrap().len();
    assert!(
        cfg_len > 1_000_000,
        "expected multi-megabyte config.json at 50k domains, got {cfg_len} bytes"
    );
    let cfg_seq_before = daemon.read().unwrap().config_save_seq;

    // 30-second stats_dirty flush must write < 64 KiB total across runtime.json + .bak
    // and must not touch config.json.
    daemon.write().unwrap().tick(now + 2.0, 1.0, 1.0);
    let mut old_last = Instant::now() - Duration::from_secs(31);
    save_if_needed(&path, &daemon, &mut old_last).unwrap();
    let rt_total_bytes =
        fs::metadata(&rt_file).unwrap().len() + fs::metadata(backup(&rt_file)).unwrap().len();
    assert!(
        rt_total_bytes < 64 * 1024,
        "30s stats_dirty save wrote {rt_total_bytes} bytes (>= 64 KiB)"
    );
    assert_eq!(daemon.read().unwrap().config_save_seq, cfg_seq_before);

    // Runtime save_sync mutations (StartBlock, TakeBreak, Freeze) must write < 64 KiB
    // and must not trigger config.json writes.
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(
                Request::StartBlock {
                    id: first_id.clone(),
                    minutes: 90,
                    pomodoro: None,
                },
                now + 3.0,
            )
            .ok
    );
    saver.save_sync(&daemon).unwrap();
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(
                Request::TakeBreak {
                    id: first_id,
                    minutes: 2,
                },
                now + 4.0,
            )
            .ok
    );
    saver.save_sync(&daemon).unwrap();
    assert!(
        daemon
            .write()
            .unwrap()
            .handle(Request::Freeze { minutes: 5 }, now + 5.0)
            .ok
    );
    saver.save_sync(&daemon).unwrap();

    let rt_total_bytes =
        fs::metadata(&rt_file).unwrap().len() + fs::metadata(backup(&rt_file)).unwrap().len();
    assert!(
        rt_total_bytes < 64 * 1024,
        "runtime save_sync wrote {rt_total_bytes} bytes (>= 64 KiB)"
    );
    assert_eq!(daemon.read().unwrap().config_save_seq, cfg_seq_before);

    // Measure take_snapshot write-lock time for both runtime-only and config-dirty at 50k domains.
    {
        let mut d = daemon.write().unwrap();
        d.runtime_dirty = true;
    }
    let t0 = Instant::now();
    let rt_snap = take_snapshot(&daemon, Instant::now(), false).unwrap();
    let rt_snap_us = t0.elapsed().as_micros();
    assert!(rt_snap.config.is_none());
    assert!(rt_snap.runtime.is_some());

    {
        let mut d = daemon.write().unwrap();
        d.config_dirty = true;
    }
    let t1 = Instant::now();
    let cfg_snap = take_snapshot(&daemon, Instant::now(), false).unwrap();
    let cfg_snap_us = t1.elapsed().as_micros();
    assert!(cfg_snap.config.is_some());
    assert!(cfg_snap.runtime.is_none());
    eprintln!(
        "50k-domain benchmark: config.json={} bytes, runtime+bak={} bytes, \
         runtime take_snapshot={} us, config take_snapshot={} us",
        cfg_len, rt_total_bytes, rt_snap_us, cfg_snap_us
    );
}

#[test]
fn config_write_failure_prevents_runtime_write_ahead_of_config() {
    let path = temp("config-before-runtime");
    let cfg_file = config_path(&path);
    let rt_file = runtime_path(&path);
    // Make config.json a directory so writing config.json fails.
    fs::create_dir(&cfg_file).unwrap();

    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    d.p.frozen_until = 999.0;
    d.config_dirty = true;
    d.runtime_dirty = true;
    let daemon = Arc::new(RwLock::new(d));
    let saver = Saver::new(path.clone(), daemon.clone());

    assert!(saver.save_sync(&daemon).is_err());
    assert!(
        !rt_file.exists(),
        "runtime.json must not be committed when config.json fails"
    );
    let st = daemon.read().unwrap();
    assert!(st.config_dirty);
    assert!(st.runtime_dirty);
}

#[test]
fn load_reports_recovery_metadata_for_all_four_fallback_branches_and_none_when_clean() {
    // Clean load with no files -> None.
    let fresh = load(&temp("rec-fresh")).unwrap();
    assert!(fresh.recovery.is_none());

    // Clean load with valid primary -> None.
    let clean_path = temp("rec-clean");
    fs::write(&clean_path, r#"{"blocks": [], "frozen_until": 4.0}"#).unwrap();
    let clean = load(&clean_path).unwrap();
    assert_eq!(clean.persisted.frozen_until, 4.0);
    assert!(clean.recovery.is_none());

    // Branch 1: Missing primary, valid backup -> RestoredFromBackup, no corrupt_path.
    let missing_valid = temp("rec-missing-valid");
    fs::write(
        backup(&missing_valid),
        r#"{"blocks": [], "frozen_until": 11.0}"#,
    )
    .unwrap();
    let b1 = load(&missing_valid).unwrap();
    assert_eq!(b1.persisted.frozen_until, 11.0);
    let r1 = b1.recovery.expect("missing primary + valid backup notice");
    assert_eq!(r1.outcome, StateRecoveryOutcome::RestoredFromBackup);
    assert!(r1.corrupt_path.is_none());
    assert!(!r1.reason.contains("serde"));

    // Branch 2: Missing primary, corrupt backup -> ResetToEmpty, no corrupt_path.
    let missing_corrupt = temp("rec-missing-corrupt");
    fs::write(backup(&missing_corrupt), "{ not json").unwrap();
    let b2 = load(&missing_corrupt).unwrap();
    assert!(b2.persisted.blocks.is_empty());
    let r2 = b2
        .recovery
        .expect("missing primary + corrupt backup notice");
    assert_eq!(r2.outcome, StateRecoveryOutcome::ResetToEmpty);
    assert!(r2.corrupt_path.is_none());
    assert!(!r2.reason.contains("serde"));

    // Branch 3: Corrupt primary, valid backup -> RestoredFromBackup, corrupt_path preserved.
    let corrupt_valid = temp("rec-corrupt-valid");
    fs::write(&corrupt_valid, "{ broken primary").unwrap();
    fs::write(
        backup(&corrupt_valid),
        r#"{"blocks": [], "frozen_until": 22.0}"#,
    )
    .unwrap();
    let b3 = load(&corrupt_valid).unwrap();
    assert_eq!(b3.persisted.frozen_until, 22.0);
    let expected_corrupt_3 = corrupt_valid.with_extension("json.corrupt");
    assert!(expected_corrupt_3.exists());
    let r3 = b3.recovery.expect("corrupt primary + valid backup notice");
    assert_eq!(r3.outcome, StateRecoveryOutcome::RestoredFromBackup);
    assert_eq!(
        r3.corrupt_path.as_deref(),
        Some(expected_corrupt_3.to_string_lossy().as_ref())
    );
    assert!(!r3.reason.contains("serde"));

    // Branch 4: Corrupt primary, unusable backup -> ResetToEmpty, corrupt_path preserved.
    let corrupt_unusable = temp("rec-corrupt-unusable");
    fs::write(&corrupt_unusable, "{ broken primary").unwrap();
    fs::write(backup(&corrupt_unusable), "{ broken backup").unwrap();
    let b4 = load(&corrupt_unusable).unwrap();
    assert!(b4.persisted.blocks.is_empty());
    let expected_corrupt_4 = corrupt_unusable.with_extension("json.corrupt");
    assert!(expected_corrupt_4.exists());
    let r4 = b4
        .recovery
        .expect("corrupt primary + unusable backup notice");
    assert_eq!(r4.outcome, StateRecoveryOutcome::ResetToEmpty);
    assert_eq!(
        r4.corrupt_path.as_deref(),
        Some(expected_corrupt_4.to_string_lossy().as_ref())
    );
    assert!(!r4.reason.contains("serde"));
}

#[test]
fn sessions_persist_in_dedicated_file_without_bloating_runtime_json() {
    use deepwork_core::protocol::{SessionRecord, SessionTrigger};

    let path = temp("sessions-separate");
    let mut daemon = Daemon::new(
        Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    );
    for i in 0..1_000u32 {
        daemon.sessions.push(SessionRecord {
            id: format!("sess-{i}"),
            block_id: "blk-1".into(),
            block_name: "Deep Work".into(),
            trigger: SessionTrigger::Manual,
            start_ts: 1_800_000_000.0 + i as f64 * 60.0,
            end_ts: Some(1_800_000_000.0 + i as f64 * 60.0 + 30.0),
            focus_seconds: 30.0,
            blocked_count: 1,
            note: "Focused session note".into(),
        });
    }
    daemon.sessions_dirty = true;
    daemon.runtime_dirty = true;

    let daemon = Arc::new(RwLock::new(daemon));
    Saver::new(path.clone(), Arc::clone(&daemon)).flush(&daemon);

    let sess_file = sessions_path(&path);
    assert!(sess_file.exists(), "sessions.json should be created");
    let runtime_bytes = fs::metadata(runtime_path(&path)).unwrap().len();
    assert!(
        runtime_bytes < 64 * 1024,
        "runtime.json ({runtime_bytes} bytes) must stay well under 64 KiB budget"
    );

    let loaded = load(&path).unwrap();
    assert_eq!(loaded.sessions.len(), 1_000);
    assert_eq!(loaded.sessions[0].id, "sess-0");
    assert_eq!(loaded.sessions[999].note, "Focused session note");
}

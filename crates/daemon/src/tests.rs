use super::*;

#[test]
fn allow_user_keeps_other_settings() {
    let dir = std::env::temp_dir().join(format!("dw-allow-{}", std::process::id()));
    let path = dir.join("config.json");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(&path, r#"{"allowed_users": [1000], "other": true}"#).unwrap();
    let me = if cfg!(windows) {
        "S-1-5-21-1-2-3-1001"
    } else {
        "1001"
    };
    allow_user(&path, me).unwrap();
    allow_user(&path, me).unwrap(); // only once
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(v["other"], true);
    let list = v["allowed_users"].as_array().unwrap();
    if cfg!(windows) {
        // Bare numbers (old style) are dropped on Windows.
        assert_eq!(list, &[serde_json::json!(me)]);
        assert!(allow_user(&path, "1001").is_err());
    } else {
        assert_eq!(list, &[serde_json::json!(1000), serde_json::json!(1001)]);
    }
    assert_eq!(allowed_users(&path).len(), list.len());
    // A broken, empty or missing file lets only administrators in.
    fs::write(&path, "{ nope").unwrap();
    assert_eq!(allowed_users(&path), vec![]);
    fs::write(&path, r#"{"allowed_users": []}"#).unwrap();
    assert_eq!(allowed_users(&path), vec![]);
    fs::write(&path, "{}").unwrap();
    assert_eq!(allowed_users(&path), vec![]);
    fs::remove_file(&path).unwrap();
    assert_eq!(allowed_users(&path), vec![]);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn writes_never_follow_foreign_links() {
    use std::os::unix::fs::symlink;
    let dir = std::env::temp_dir().join(format!("dw-links-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // The test's folder isn't root's, so links in it are not followed.
    assert!(!admin_only(&dir));
    let target = dir.join("target");
    fs::write(&target, "precious").unwrap();

    // A link at the file itself is replaced, the target left alone.
    let file = dir.join("policies.json");
    symlink(&target, &file).unwrap();
    assert!(read_managed(&file).is_err());
    write_atomic(&file, b"{}", 0o644).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "precious");
    assert!(
        !fs::symlink_metadata(&file)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(read_managed(&file).unwrap(), "{}");

    // So is a link planted where the temporary file goes.
    let tmp = dir.join(".policies.json.deepwork-tmp");
    symlink(&target, &tmp).unwrap();
    write_atomic(&file, b"[]", 0o644).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "precious");
    assert_eq!(fs::read_to_string(&file).unwrap(), "[]");
    assert!(!tmp.exists());

    // The in-place fallback doesn't follow links either.
    symlink(&target, dir.join("link")).unwrap();
    assert!(rewrite_in_place(&dir.join("link"), b"x").is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "precious");

    // Root's own folders are trusted, also before they exist; /tmp is not.
    assert!(admin_only(Path::new("/")));
    assert!(admin_only(Path::new("/nonexistent-deepwork/x")));
    assert!(!admin_only(Path::new("/tmp")));
    let _ = fs::remove_dir_all(&dir);
}

/// A replaced file's labels go to the new one (tested with a user
/// attribute: setting security labels needs root).
#[cfg(target_os = "linux")]
#[test]
fn replacements_keep_labels() {
    use std::os::unix::ffi::OsStrExt;
    let dir = std::env::temp_dir().join(format!("dw-labels-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let old = dir.join("hosts");
    fs::write(&old, "old").unwrap();
    let path = std::ffi::CString::new(old.as_os_str().as_bytes()).unwrap();
    let name = c"user.deepwork-test";
    // SAFETY: nul-terminated strings and a buffer of the size given.
    let set = unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), b"lbl".as_ptr().cast(), 3, 0) };
    if set != 0 {
        eprintln!("skipped: no extended attributes here");
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    let new = fs::File::create(dir.join("new")).unwrap();
    copy_xattrs(&old, &new, &[name, c"user.not-there"]);
    let new = std::ffi::CString::new(dir.join("new").as_os_str().as_bytes()).unwrap();
    let mut buf = [0u8; 16];
    // SAFETY: as above.
    let n = unsafe { libc::getxattr(new.as_ptr(), name.as_ptr(), buf.as_mut_ptr().cast(), 16) };
    assert_eq!(&buf[..usize::try_from(n).unwrap()], b"lbl");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn startup_enforcement_runs_immediately_without_waiting() {
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    use deepwork_core::model::{Block, BlockConfig};

    struct StopOnApply(Arc<AtomicBool>);

    impl browser::PolicyStore for StopOnApply {
        fn apply(
            &self,
            _domains: &[String],
            _allowed: Option<&[String]>,
            _exceptions: &[String],
        ) -> std::io::Result<()> {
            self.0.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    let root = std::env::temp_dir().join(format!("dw-startup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("etc")).unwrap();
    fs::create_dir_all(root.join("state")).unwrap();

    let opts = Options {
        root: root.clone(),
        state_dir: root.join("state"),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    };
    let applied = Arc::new(AtomicBool::new(false));
    let mut plat = platform::unsupported(&opts);
    plat.browsers = Some(browser::Layout {
        chromium: &[],
        chromium_store: Some(Box::new(StopOnApply(Arc::clone(&applied)))),
        firefox: None,
    });
    let mut enforcer = Enforcer::new(plat, &opts);

    let now = deepwork_core::now();
    let mut block = Block::new(BlockConfig {
        name: "Focus".into(),
        websites: vec!["example.com".into()],
        ..BlockConfig::default()
    });
    block.rt.session_start = now - 5.0;
    block.rt.session_until = now + 300.0;

    let persisted = state::Persisted {
        blocks: vec![block],
        ..state::Persisted::default()
    };
    let daemon = Arc::new(RwLock::new(Daemon::new(
        persisted,
        enforcer.boot_id(),
        enforcer.capabilities(),
    )));
    let saver = persist::Saver::new(opts.state_dir.join("state.json"), Arc::clone(&daemon));

    let started = Instant::now();
    run_enforcement_loop(
        &daemon,
        &mut enforcer,
        &saver,
        || applied.load(Ordering::SeqCst),
        Duration::from_millis(100),
    );
    let elapsed = started.elapsed();

    assert!(
        applied.load(Ordering::SeqCst),
        "first apply should have run"
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "first enforcement tick waited too long: {elapsed:?}"
    );

    let _ = fs::remove_dir_all(&root);
}

/// The service starts before anyone signs in, so what a session supports has to
/// be looked up again later.
#[test]
fn capabilities_follow_the_session() {
    struct Session(Arc<AtomicBool>);

    impl platform::WindowGuard for Session {
        fn available(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        fn close_matching(&mut self, _rules: &[(String, String)]) -> Vec<platform::WindowClose> {
            Vec::new()
        }
        fn supports_foreground_pids(&self) -> bool {
            self.available()
        }
    }

    let root = std::env::temp_dir().join(format!("dw-session-caps-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("state")).unwrap();
    let opts = Options {
        root: root.clone(),
        state_dir: root.join("state"),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    };
    let signed_in = Arc::new(AtomicBool::new(false));
    let mut plat = platform::unsupported(&opts);
    plat.windows = Some(Box::new(Session(Arc::clone(&signed_in))));
    let mut enforcer = Enforcer::new(plat, &opts);
    let daemon = Arc::new(RwLock::new(Daemon::new(
        state::Persisted::default(),
        enforcer.boot_id(),
        enforcer.capabilities(),
    )));
    let saver = persist::Saver::new(opts.state_dir.join("state.json"), Arc::clone(&daemon));
    let mut tick = |expected: bool| {
        let called = std::sync::atomic::AtomicUsize::new(0);
        run_enforcement_loop(
            &daemon,
            &mut enforcer,
            &saver,
            || called.fetch_add(1, Ordering::SeqCst) >= 1,
            Duration::ZERO,
        );
        let d = daemon.read().unwrap();
        assert_eq!(d.caps.window_titles, expected);
        assert_eq!(d.caps.foreground_metering, expected);
    };
    tick(false);
    signed_in.store(true, Ordering::SeqCst);
    tick(true);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cleanup_enforces_locks_and_recovery_policy() {
    use deepwork_core::model::{Block, BlockConfig, LockKind, system_zone};

    let dir = std::env::temp_dir().join(format!("dw-cleanup-policy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let state_file = dir.join("state.json");
    let now = 1_000.0;
    let mono = 100.0;
    let zone = system_zone();

    // Missing state file: allowed.
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", false, false).is_ok()
    );

    // Unlocked block: allowed.
    let mut unlocked = Block::new(BlockConfig {
        lock: LockKind::None,
        ..BlockConfig::default()
    });
    unlocked.rt.session_until = now + 600.0;
    let p_unlocked = state::Persisted {
        blocks: vec![unlocked],
        ..state::Persisted::default()
    };
    fs::write(&state_file, serde_json::to_vec(&p_unlocked).unwrap()).unwrap();
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", false, false).is_ok()
    );

    // Active locked block: refused normally and refused with --force-recovery outside rescue.
    let mut locked = Block::new(BlockConfig {
        name: "Focus".into(),
        lock: LockKind::Strict,
        ..BlockConfig::default()
    });
    locked.rt.session_until = now + 600.0;
    let p_locked = state::Persisted {
        blocks: vec![locked],
        ..state::Persisted::default()
    };
    fs::write(&state_file, serde_json::to_vec(&p_locked).unwrap()).unwrap();
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", false, false)
            .is_err()
    );
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", true, false).is_err()
    );
    // Allowed with --force-recovery in rescue environment, or after expiry.
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", true, true).is_ok()
    );
    assert!(
        check_cleanup_allowed(
            &state_file,
            now + 700.0,
            mono + 700.0,
            zone.clone(),
            "boot-1",
            false,
            false
        )
        .is_ok()
    );

    // Active freeze: refused normally and with --force-recovery outside rescue; allowed in rescue.
    let p_frozen = state::Persisted {
        frozen_until: now + 300.0,
        ..state::Persisted::default()
    };
    fs::write(&state_file, serde_json::to_vec(&p_frozen).unwrap()).unwrap();
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", false, false)
            .is_err()
    );
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", true, false).is_err()
    );
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", true, true).is_ok()
    );

    // Corrupt state.json without usable backup: fails closed unless --force-recovery in rescue.
    fs::write(&state_file, "{ corrupt").unwrap();
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", false, false)
            .is_err()
    );
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", true, false).is_err()
    );
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", true, true).is_ok()
    );

    // Corrupt state.json with a locked backup: still fails closed.
    fs::write(
        state_file.with_extension("json.bak"),
        serde_json::to_vec(&p_locked).unwrap(),
    )
    .unwrap();
    assert!(
        check_cleanup_allowed(&state_file, now, mono, zone.clone(), "boot-1", false, false)
            .is_err()
    );
    assert!(check_cleanup_allowed(&state_file, now, mono, zone, "boot-1", true, false).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cleanup_reconciles_clock_jumps_time_zones_and_cross_boot_fallback() {
    use deepwork_core::model::{
        Block, BlockConfig, LockKind, Settings, WEEK_MINUTES, fixed_zone, minute_of_week_in,
        pin_zone, system_zone,
    };

    let dir = std::env::temp_dir().join(format!("dw-cleanup-clock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let state_file = dir.join("state.json");

    // Wednesday 12:00:00 UTC in 2026.
    let t0 = 1_767_787_200.0;
    let mono0 = 5_000.0;
    let utc = fixed_zone(0);
    let east = fixed_zone(5 * 3600);
    let mow_utc = minute_of_week_in(t0, &utc).floor() as u32;
    assert!(mow_utc >= 120 && mow_utc + 120 <= WEEK_MINUTES);
    let window = vec![[mow_utc - 60, mow_utc + 60]];

    // 1. Forward wall-clock jump on the same boot does not bypass an active locked session
    //    and leaves state.json untouched on disk.
    let mut session_block = Block::new(BlockConfig {
        name: "Session".into(),
        lock: LockKind::Strict,
        ..BlockConfig::default()
    });
    session_block.rt.session_start = t0 - 120.0;
    session_block.rt.session_until = t0 + 1_800.0;
    let p_session = state::Persisted {
        blocks: vec![session_block],
        last_wall: Some(t0),
        last_mono: Some(mono0),
        last_boot_id: Some("boot-1".into()),
        last_zone: Some(state::PersistedZone::from_zone(&utc, t0)),
        ..state::Persisted::default()
    };
    let raw_bytes = serde_json::to_vec(&p_session).unwrap();
    fs::write(&state_file, &raw_bytes).unwrap();
    let jumped_forward = t0 + 7_205.0;
    let mono_after_5s = mono0 + 5.0;
    if STEADY_IS_BOOT_TIME {
        assert!(
            check_cleanup_allowed(
                &state_file,
                jumped_forward,
                mono_after_5s,
                utc.clone(),
                "boot-1",
                false,
                false,
            )
            .is_err(),
            "forward clock jump on same boot must not bypass locked session"
        );
        // Refused cleanup must remain read-only on disk.
        assert_eq!(fs::read(&state_file).unwrap(), raw_bytes);
    }

    // Cross-boot fallback: on a different boot, elapsed forward wall time past session
    // expiry is not treated as a forward clock jump.
    assert!(
        check_cleanup_allowed(
            &state_file,
            jumped_forward,
            10.0,
            utc.clone(),
            "boot-2",
            false,
            false,
        )
        .is_ok(),
        "elapsed time across a different boot should allow cleanup after expiry"
    );

    // 2. Forward and backward clock jumps during an active scheduled block.
    let sched_block = Block::new(BlockConfig {
        name: "Scheduled".into(),
        lock: LockKind::Strict,
        schedule: window.clone(),
        schedule_enabled: true,
        ..BlockConfig::default()
    });
    let p_sched = state::Persisted {
        blocks: vec![sched_block],
        last_wall: Some(t0),
        last_mono: Some(mono0),
        last_boot_id: Some("boot-1".into()),
        last_zone: Some(state::PersistedZone::from_zone(&utc, t0)),
        ..state::Persisted::default()
    };
    fs::write(&state_file, serde_json::to_vec(&p_sched).unwrap()).unwrap();
    if STEADY_IS_BOOT_TIME {
        assert!(
            check_cleanup_allowed(
                &state_file,
                jumped_forward,
                mono_after_5s,
                utc.clone(),
                "boot-1",
                false,
                false,
            )
            .is_err(),
            "forward clock jump must not bypass active scheduled block"
        );
    }
    let jumped_backward = t0 - 7_200.0;
    assert!(
        check_cleanup_allowed(
            &state_file,
            jumped_backward,
            mono_after_5s,
            utc.clone(),
            "boot-1",
            false,
            false,
        )
        .is_err(),
        "backward clock jump on same boot must not bypass active scheduled block"
    );
    assert!(
        check_cleanup_allowed(
            &state_file,
            jumped_backward,
            10.0,
            utc.clone(),
            "boot-2",
            false,
            false,
        )
        .is_err(),
        "backward clock jump across boots must not bypass active scheduled block"
    );

    // 3. Time zone change during an active scheduled locked block.
    //    Window is active at t0 in UTC, inactive at t0 in UTC+5.
    assert!(
        check_cleanup_allowed(
            &state_file,
            t0 + 5.0,
            mono_after_5s,
            east.clone(),
            "boot-1",
            false,
            false,
        )
        .is_err(),
        "time zone change must not bypass active scheduled block"
    );
    // Also holds across a different boot.
    assert!(
        check_cleanup_allowed(
            &state_file,
            t0 + 5.0,
            10.0,
            east.clone(),
            "boot-2",
            false,
            false,
        )
        .is_err(),
        "time zone change across boots must not bypass active scheduled block"
    );

    // 4. Time zone change and clock jumps during an active scheduled freeze.
    let p_freeze_sched = state::Persisted {
        settings: Settings {
            freeze_schedule: window,
            freeze_schedule_enabled: true,
            ..Settings::default()
        },
        last_wall: Some(t0),
        last_mono: Some(mono0),
        last_boot_id: Some("boot-1".into()),
        last_zone: Some(state::PersistedZone::from_zone(&utc, t0)),
        ..state::Persisted::default()
    };
    fs::write(&state_file, serde_json::to_vec(&p_freeze_sched).unwrap()).unwrap();
    assert!(
        check_cleanup_allowed(
            &state_file,
            t0 + 5.0,
            mono_after_5s,
            east.clone(),
            "boot-1",
            false,
            false,
        )
        .is_err(),
        "time zone change must not bypass active scheduled freeze"
    );
    assert!(
        check_cleanup_allowed(
            &state_file,
            jumped_backward,
            10.0,
            utc.clone(),
            "boot-2",
            false,
            false,
        )
        .is_err(),
        "backward clock jump must not bypass active scheduled freeze"
    );
    if STEADY_IS_BOOT_TIME {
        assert!(
            check_cleanup_allowed(
                &state_file,
                jumped_forward,
                mono_after_5s,
                utc,
                "boot-1",
                false,
                false,
            )
            .is_err(),
            "forward clock jump must not bypass active scheduled freeze"
        );
    }

    pin_zone(system_zone());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rescue_cmdline_detection() {
    assert!(!is_rescue_cmdline(
        "BOOT_IMAGE=/vmlinuz root=/dev/sda1 ro quiet splash"
    ));
    assert!(!is_rescue_cmdline("root=/dev/nvme0n1p1 loglevel=3"));
    assert!(is_rescue_cmdline(
        "BOOT_IMAGE=/vmlinuz root=/dev/sda1 systemd.unit=rescue.target"
    ));
    assert!(is_rescue_cmdline(
        "BOOT_IMAGE=/vmlinuz systemd.unit=emergency.target"
    ));
    assert!(is_rescue_cmdline("root=/dev/sda1 single"));
    assert!(is_rescue_cmdline("root=/dev/sda1 rescue"));
    assert!(is_rescue_cmdline("root=/dev/sda1 emergency"));
    assert!(is_rescue_cmdline("root=/dev/sda1 init=/bin/sh"));
    assert!(is_rescue_cmdline("root=/dev/sda1 1"));
    assert!(!is_rescue_cmdline("root=/dev/sda1 rescue_mode=0"));
}

fn test_defaults() -> platform::Paths {
    platform::Paths {
        state_dir: PathBuf::from("/var/lib/deepwork"),
        config: PathBuf::from("/etc/deepwork/config.json"),
    }
}

#[test]
fn parse_cli_args_defaults_to_serve() {
    let action = parse_cli_args(std::iter::empty::<&str>(), test_defaults()).unwrap();
    let CliAction::Serve {
        opts,
        config_path,
        socket,
    } = action
    else {
        panic!("expected Serve action, got {action:?}");
    };
    assert_eq!(opts.root, PathBuf::from("/"));
    assert_eq!(opts.state_dir, PathBuf::from("/var/lib/deepwork"));
    assert!(!opts.sandbox);
    assert!(!opts.force_net);
    assert_eq!(opts.filter_uid_min, platform::DEFAULT_UID_MIN);
    assert_eq!(opts.filter_ports, (0, 0));
    assert_eq!(config_path, PathBuf::from("/etc/deepwork/config.json"));
    assert_eq!(socket, PathBuf::from(DEFAULT_SOCKET));
}

#[test]
fn parse_cli_args_ignores_service_flag_and_parses_serve_flags() {
    let action = parse_cli_args(
        [
            "--service",
            "--net",
            "--filter-uid-min",
            "2000",
            "--proxy-ports",
            "8443,8080",
            "--socket",
            "/run/custom.sock",
        ],
        test_defaults(),
    )
    .unwrap();
    let CliAction::Serve {
        opts,
        config_path,
        socket,
    } = action
    else {
        panic!("expected Serve action, got {action:?}");
    };
    assert!(opts.force_net);
    assert_eq!(opts.filter_uid_min, 2000);
    assert_eq!(opts.filter_ports, (8443, 8080));
    assert_eq!(config_path, PathBuf::from("/etc/deepwork/config.json"));
    assert_eq!(socket, PathBuf::from("/run/custom.sock"));
}

#[test]
fn parse_cli_args_sandbox_overrides_paths_and_respects_socket_order() {
    // --sandbox alone sets root, state_dir, config_path, and default sandbox socket.
    let action = parse_cli_args(["--sandbox", "/tmp/dw-sb"], test_defaults()).unwrap();
    let CliAction::Serve {
        opts,
        config_path,
        socket,
    } = action
    else {
        panic!("expected Serve action, got {action:?}");
    };
    assert!(opts.sandbox);
    assert_eq!(opts.root, PathBuf::from("/tmp/dw-sb"));
    assert_eq!(opts.state_dir, PathBuf::from("/tmp/dw-sb/state"));
    assert_eq!(config_path, PathBuf::from("/tmp/dw-sb/config.json"));
    assert_eq!(socket, PathBuf::from("/tmp/dw-sb/deepwork.sock"));

    // --socket before --sandbox keeps the explicit socket.
    let action = parse_cli_args(
        ["--socket", "/tmp/explicit.sock", "--sandbox", "/tmp/dw-sb"],
        test_defaults(),
    )
    .unwrap();
    let CliAction::Serve {
        opts,
        config_path,
        socket,
    } = action
    else {
        panic!("expected Serve action, got {action:?}");
    };
    assert!(opts.sandbox);
    assert_eq!(opts.state_dir, PathBuf::from("/tmp/dw-sb/state"));
    assert_eq!(config_path, PathBuf::from("/tmp/dw-sb/config.json"));
    assert_eq!(socket, PathBuf::from("/tmp/explicit.sock"));

    // --socket after --sandbox overrides the sandbox default socket.
    let action = parse_cli_args(
        ["--sandbox", "/tmp/dw-sb", "--socket", "/tmp/after.sock"],
        test_defaults(),
    )
    .unwrap();
    let CliAction::Serve { socket, .. } = action else {
        panic!("expected Serve action, got {action:?}");
    };
    assert_eq!(socket, PathBuf::from("/tmp/after.sock"));
}

#[test]
fn parse_cli_args_one_shot_commands_and_version_short_circuit() {
    // --allow-user with --sandbox preserves sandbox state_dir and config_path.
    let action = parse_cli_args(
        ["--sandbox", "/tmp/dw-sb", "--allow-user", "1001"],
        test_defaults(),
    )
    .unwrap();
    let CliAction::AllowUser {
        opts,
        config_path,
        id,
    } = action
    else {
        panic!("expected AllowUser action, got {action:?}");
    };
    assert!(opts.sandbox);
    assert_eq!(opts.state_dir, PathBuf::from("/tmp/dw-sb/state"));
    assert_eq!(config_path, PathBuf::from("/tmp/dw-sb/config.json"));
    assert_eq!(id, "1001");

    // --cleanup with and without --force-recovery.
    let action = parse_cli_args(["--cleanup"], test_defaults()).unwrap();
    let CliAction::Cleanup {
        opts,
        force_recovery,
    } = action
    else {
        panic!("expected Cleanup action, got {action:?}");
    };
    assert!(!opts.sandbox);
    assert!(!force_recovery);

    let action = parse_cli_args(["--cleanup", "--force-recovery"], test_defaults()).unwrap();
    let CliAction::Cleanup { force_recovery, .. } = action else {
        panic!("expected Cleanup action, got {action:?}");
    };
    assert!(force_recovery);

    // --version short-circuits immediately before trailing arguments or validation.
    assert!(matches!(
        parse_cli_args(["--version"], test_defaults()),
        Ok(CliAction::Version)
    ));
    assert!(matches!(
        parse_cli_args(
            ["--force-recovery", "--version", "--unknown-flag"],
            test_defaults(),
        ),
        Ok(CliAction::Version)
    ));
}

#[test]
fn parse_cli_args_rejects_invalid_flags_and_values() {
    // Unknown flag.
    assert_eq!(
        parse_cli_args(["--bogus"], test_defaults()).unwrap_err(),
        CliError::Usage
    );

    // Missing required values.
    for flag in [
        "--allow-user",
        "--sandbox",
        "--socket",
        "--filter-uid-min",
        "--proxy-ports",
    ] {
        assert_eq!(
            parse_cli_args([flag], test_defaults()).unwrap_err(),
            CliError::Usage,
            "expected usage error for missing value after {flag}"
        );
    }

    // Invalid --filter-uid-min values.
    for bad in ["-1", "abc", "99999999999999"] {
        assert_eq!(
            parse_cli_args(["--filter-uid-min", bad], test_defaults()).unwrap_err(),
            CliError::Usage,
            "expected usage error for --filter-uid-min {bad}"
        );
    }

    // Invalid --proxy-ports values.
    for bad in ["8443", "8443,", ",8080", "abc,8080", "8443,70000", "1,2,3"] {
        assert_eq!(
            parse_cli_args(["--proxy-ports", bad], test_defaults()).unwrap_err(),
            CliError::Usage,
            "expected usage error for --proxy-ports {bad}"
        );
    }

    // --force-recovery without --cleanup returns a specific message error.
    assert_eq!(
        parse_cli_args(["--force-recovery"], test_defaults()).unwrap_err(),
        CliError::Message("--force-recovery may only be used with --cleanup")
    );
}

#[test]
fn format_startup_banner_lists_only_unavailable_capabilities() {
    use deepwork_core::protocol::Capabilities;

    let all = Capabilities {
        os: "linux".into(),
        websites: true,
        website_allowlist: true,
        website_allowlist_network: true,
        browser_policies: true,
        chromium_policies: true,
        firefox_policies: true,
        apps: true,
        app_allowlist: true,
        window_titles: true,
        encrypted_dns: true,
        https_filter: true,
        tunnels: true,
        freeze: true,
        restart_lock: true,
        hardcore: true,
        usage_limit_apps: true,
        usage_limit_websites: true,
        idle_detection: true,
        foreground_metering: true,
    };
    assert_eq!(
        format_startup_banner(&all, Path::new("/run/deepwork.sock")),
        format!(
            "deepwork: daemon {} running on linux, socket /run/deepwork.sock",
            deepwork_core::VERSION
        )
    );

    let partial = Capabilities {
        apps: false,
        https_filter: false,
        hardcore: false,
        ..all
    };
    assert_eq!(
        format_startup_banner(&partial, Path::new("/tmp/dw.sock")),
        format!(
            "deepwork: daemon {} running on linux, socket /tmp/dw.sock (not available here: apps, HTTPS filter, hardcore)",
            deepwork_core::VERSION
        )
    );
}

#[test]
fn enforcement_loop_skips_user_activity_when_idle_and_resumes_when_rule_activates() {
    use std::sync::atomic::AtomicUsize;

    use deepwork_core::model::{Block, BlockConfig};

    struct CountingActivitySystem {
        hosts: PathBuf,
        calls: Arc<AtomicUsize>,
    }

    impl platform::System for CountingActivitySystem {
        fn hosts_file(&self) -> Option<PathBuf> {
            Some(self.hosts.clone())
        }

        fn supports_idle_detection(&self) -> bool {
            true
        }

        fn user_activity(&self) -> Option<platform::UserActivity> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Some(platform::UserActivity {
                locked: false,
                idle_for: Some(Duration::ZERO),
            })
        }
    }

    let root = std::env::temp_dir().join(format!("dw-activity-gate-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("etc")).unwrap();
    fs::create_dir_all(root.join("state")).unwrap();

    let opts = Options {
        root: root.clone(),
        state_dir: root.join("state"),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    };
    let activity_calls = Arc::new(AtomicUsize::new(0));
    let mut plat = platform::unsupported(&opts);
    plat.system = Box::new(CountingActivitySystem {
        hosts: opts.root.join("etc/hosts"),
        calls: Arc::clone(&activity_calls),
    });
    let mut enforcer = Enforcer::new(plat, &opts);

    let daemon = Arc::new(RwLock::new(Daemon::new(
        state::Persisted::default(),
        enforcer.boot_id(),
        enforcer.capabilities(),
    )));
    let saver = persist::Saver::new(opts.state_dir.join("state.json"), Arc::clone(&daemon));

    // Helper: run `n` ticks of run_enforcement_loop (each single-tick call
    // executes one full loop iteration and exits at the first sleep check).
    let run_ticks = |n: usize, enforcer: &mut Enforcer| {
        for _ in 0..n {
            let called = AtomicUsize::new(0);
            run_enforcement_loop(
                &daemon,
                enforcer,
                &saver,
                || called.fetch_add(1, Ordering::SeqCst) >= 1,
                Duration::ZERO,
            );
        }
    };

    // 1. Idle daemon (no blocks, no freeze, no usage limits): 0 user_activity() calls.
    run_ticks(3, &mut enforcer);
    assert_eq!(
        activity_calls.load(Ordering::SeqCst),
        0,
        "idle daemon must skip user_activity()"
    );

    // 2. Inactive block (configured but not enforcing and no usage limit): still 0 calls.
    let now = deepwork_core::now();
    let inactive = Block::new(BlockConfig {
        name: "Inactive".into(),
        websites: vec!["example.com".into()],
        ..BlockConfig::default()
    });
    daemon.write().unwrap().p.blocks.push(inactive);
    run_ticks(2, &mut enforcer);
    assert_eq!(
        activity_calls.load(Ordering::SeqCst),
        0,
        "inactive block must skip user_activity()"
    );

    // 3. Enforcing block activates: resumes immediately on the very first tick.
    {
        let mut d = daemon.write().unwrap();
        let b = &mut d.p.blocks[0];
        b.rt.session_start = now - 5.0;
        b.rt.session_until = now + 300.0;
    }
    run_ticks(2, &mut enforcer);
    assert_eq!(
        activity_calls.load(Ordering::SeqCst),
        2,
        "enforcing block must resume user_activity() immediately"
    );

    // 4. Block goes on break: skipped again.
    {
        let mut d = daemon.write().unwrap();
        let b = &mut d.p.blocks[0];
        b.rt.pause_until = now + 60.0;
    }
    run_ticks(2, &mut enforcer);
    assert_eq!(
        activity_calls.load(Ordering::SeqCst),
        2,
        "block on break must skip user_activity()"
    );

    // 5. Block stops, freeze activates: resumes immediately.
    {
        let mut d = daemon.write().unwrap();
        d.p.blocks.clear();
        d.p.frozen_until = now + 300.0;
    }
    run_ticks(1, &mut enforcer);
    assert_eq!(
        activity_calls.load(Ordering::SeqCst),
        3,
        "active freeze must call user_activity() immediately"
    );

    // 6. Freeze ends, usage-limited block activates: resumes immediately.
    {
        let mut d = daemon.write().unwrap();
        d.p.frozen_until = 0.0;
        d.p.blocks.push(Block::new(BlockConfig {
            name: "Limited".into(),
            websites: vec!["example.com".into()],
            usage_limit_enabled: true,
            usage_limit_minutes: 30,
            ..BlockConfig::default()
        }));
    }
    run_ticks(1, &mut enforcer);
    assert_eq!(
        activity_calls.load(Ordering::SeqCst),
        4,
        "usage-limited block must call user_activity() immediately"
    );

    // 7. All rules cleared: skipped again.
    daemon.write().unwrap().p.blocks.clear();
    run_ticks(2, &mut enforcer);
    assert_eq!(
        activity_calls.load(Ordering::SeqCst),
        4,
        "clearing all rules must stop calling user_activity()"
    );

    let _ = fs::remove_dir_all(&root);
}

use super::*;

#[test]
fn add_arguments() {
    let cfg = parse_add(
        "Social",
        &[
            "--lock",
            "strict",
            "list:social",
            "https://www.Reddit.com/r/x",
        ],
    )
    .unwrap();
    assert_eq!(cfg.lock, LockKind::Strict);
    assert_eq!(cfg.lists, ["social"]);
    assert_eq!(cfg.websites, ["reddit.com"]);
    assert_eq!(
        parse_add("DefaultLock", &["example.com"]).unwrap().lock,
        LockKind::Random
    );
    assert_eq!(
        parse_add("Unlocked", &["--lock", "none", "example.com"])
            .unwrap()
            .lock,
        LockKind::None
    );
    assert!(parse_add("x", &[]).is_err());
    assert!(parse_add("x", &["list:nope"]).is_err());
    assert_eq!(parse_add("x", &["@chat"]).unwrap().lists, ["chat"]);
    assert!(parse_add("x", &["--lock", "hardcore", "a.com"]).is_err());
    const ONLY_1: &str = if cfg!(target_os = "linux") {
        "/usr/bin/project-meta"
    } else {
        "project-meta"
    };
    const ONLY_2: &str = if cfg!(target_os = "linux") {
        "/usr/bin/alacritty"
    } else {
        "alacritty"
    };
    let only = parse_add(
        "Focus",
        &[&format!("only:{ONLY_1}"), &format!("only:{ONLY_2}")],
    )
    .unwrap();
    assert_eq!(only.app_mode, AppMode::Allow);
    assert_eq!(only.apps, [ONLY_1, ONLY_2]);
    assert!(parse_add("x", &["app:steam", &format!("only:{ONLY_1}")]).is_err());

    #[cfg(target_os = "linux")]
    {
        assert!(parse_add("Focus", &["only:project-meta"]).is_err());
        assert!(parse_add("Focus", &["only:cmd:project-meta"]).is_err());
        assert!(parse_add("Focus", &["only:/usr/bin/../bin/firefox"]).is_err());
        assert!(parse_add("Games", &["app:steam", "app:cmd:net.minecraft.client"]).is_ok());
    }
}

#[test]
fn locked_exit_code_three_state_contract() {
    use deepwork_core::client::ClientError;
    use deepwork_core::protocol::Status;

    let mut status = Status::default();
    assert_eq!(locked_exit_code(Ok(status.clone()), 100.0), 1);

    status.frozen_until = 200.0;
    assert_eq!(locked_exit_code(Ok(status.clone()), 100.0), 0);
    assert_eq!(locked_exit_code(Ok(status.clone()), 250.0), 1);

    status.frozen_until = 0.0;
    status.blocks.push(BlockStatus {
        id: "b1".into(),
        config: BlockConfig::default(),
        has_password: false,
        active: true,
        enforcing: true,
        locked: true,
        on_break: false,
        paused: false,
        session_until: 200.0,
        window_start: Some(0.0),
        window_end: Some(200.0),
        pause_until: 0.0,
        break_cooldown_until: 0.0,
        pomodoro: None,
        allowance_left: 0.0,
        lock_reason: Some(LockKind::Strict),
        protected: false,
        effective_website_count: 0,
        effective_app_count: 0,
        exit_cooldown_until: 0.0,
    });
    assert_eq!(locked_exit_code(Ok(status.clone()), 100.0), 0);

    status.blocks[0].locked = false;
    assert_eq!(locked_exit_code(Ok(status), 100.0), 1);

    assert_eq!(
        locked_exit_code(
            Err(ClientError::Unavailable("the service isn't running".into())),
            100.0
        ),
        2
    );
    assert_eq!(
        locked_exit_code(Err(ClientError::Protocol("bad reply".into())), 100.0),
        2
    );
}

#[test]
fn export_arguments() {
    assert_eq!(
        parse_export_args(&[]).unwrap(),
        ExportArgs {
            include_stats: false,
            output: None,
        }
    );
    assert_eq!(
        parse_export_args(&["--include-stats", "backup.json"]).unwrap(),
        ExportArgs {
            include_stats: true,
            output: Some("backup.json".into()),
        }
    );
    assert_eq!(
        parse_export_args(&["-", "--include-stats"]).unwrap(),
        ExportArgs {
            include_stats: true,
            output: Some("-".into()),
        }
    );
    assert!(parse_export_args(&["--unknown"]).is_err());
    assert!(parse_export_args(&["a.json", "b.json"]).is_err());
}

#[test]
fn import_arguments() {
    assert_eq!(
        parse_import_args(&["backup.json"]).unwrap(),
        ImportArgs {
            mode: ImportMode::Merge,
            include_stats: false,
            input: "backup.json".into(),
        }
    );
    assert_eq!(
        parse_import_args(&["--mode", "replace", "--include-stats", "-"]).unwrap(),
        ImportArgs {
            mode: ImportMode::Replace,
            include_stats: true,
            input: "-".into(),
        }
    );
    assert_eq!(
        parse_import_args(&["backup.json", "--mode", "merge"]).unwrap(),
        ImportArgs {
            mode: ImportMode::Merge,
            include_stats: false,
            input: "backup.json".into(),
        }
    );
    assert!(parse_import_args(&[]).is_err());
    assert!(parse_import_args(&["--mode", "invalid", "backup.json"]).is_err());
    assert!(parse_import_args(&["--nope", "backup.json"]).is_err());
    assert!(parse_import_args(&["a.json", "b.json"]).is_err());
}

#[test]
fn bounded_bundle_reader_enforces_size_and_json() {
    let valid =
        br#"{"format_version":1,"blocks":[],"settings":{"block_doh":true,"https_filter":false}}"#;
    let bundle = read_bounded_bundle(&valid[..]).unwrap();
    assert_eq!(bundle.format_version, 1);

    assert!(read_bounded_bundle(&b"not json"[..]).is_err());

    let oversized = vec![b' '; MAX_IPC_FRAME + 1];
    let err = read_bounded_bundle(oversized.as_slice()).unwrap_err();
    assert!(err.contains("4 MiB"), "unexpected error: {err}");
}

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
fn freeze_arguments() {
    assert_eq!(parse_freeze(&["15"]), Ok((15, false)));
    assert_eq!(parse_freeze(&["15", "--yes"]), Ok((15, true)));
    assert_eq!(parse_freeze(&["--yes", "15"]), Ok((15, true)));
    assert!(parse_freeze(&[]).is_err());
    assert!(parse_freeze(&["--yes"]).is_err());
    assert!(parse_freeze(&["abc"]).is_err());
    assert!(parse_freeze(&["15", "20"]).is_err());
    assert!(parse_freeze(&["--force", "15"]).is_err());
    assert!(USAGE.contains("freeze [--yes] <min>"));
}

#[test]
fn freeze_confirmation() {
    // --yes skips confirmation even without a TTY.
    let mut out = Vec::new();
    let mut input: &[u8] = b"";
    assert_eq!(
        confirm_freeze(30, true, false, &mut input, &mut out),
        Ok(true)
    );
    assert!(out.is_empty());

    // Non-TTY without --yes is rejected.
    let mut out = Vec::new();
    let mut input: &[u8] = b"y\n";
    let err = confirm_freeze(30, false, false, &mut input, &mut out).unwrap_err();
    assert!(err.contains("--yes"), "unexpected error: {err}");

    // Interactive TTY prompt shows formatted duration and accepts y/yes.
    for reply in [
        b"y\n".as_slice(),
        b"YES\r\n".as_slice(),
        b"  yes \n".as_slice(),
    ] {
        let mut out = Vec::new();
        let mut reader = reply;
        assert_eq!(
            confirm_freeze(90, false, true, &mut reader, &mut out),
            Ok(true)
        );
        let prompt = String::from_utf8(out).unwrap();
        assert!(
            prompt.contains(&format_duration(90.0 * 60.0)),
            "prompt missing formatted duration: {prompt}"
        );
    }

    // Declining or empty input returns Ok(false).
    for reply in [b"n\n".as_slice(), b"\n".as_slice(), b"nope\n".as_slice()] {
        let mut out = Vec::new();
        let mut reader = reply;
        assert_eq!(
            confirm_freeze(15, false, true, &mut reader, &mut out),
            Ok(false)
        );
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

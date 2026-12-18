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
fn paste_detector_allows_human_typing_and_rejects_pastes() {
    let mut detector = PasteDetector::default();
    let start = Instant::now();

    // Human-paced single characters (80ms apart) are accepted.
    for (i, b) in b"AbCdEfGh".iter().enumerate() {
        let t = start + Duration::from_millis(80 * i as u64);
        assert!(detector.check_chunk(&[*b], t).is_ok());
    }

    // Multi-character chunk in a single read is rejected as a paste.
    assert!(
        detector
            .check_chunk(b"pasted", start + Duration::from_secs(1))
            .is_err()
    );

    // Bracketed paste sequence is rejected.
    assert!(
        detector
            .check_chunk(b"\x1b[200~abc", start + Duration::from_secs(2))
            .is_err()
    );

    // Rapid single-byte burst (4 chars within 12ms gaps) is rejected.
    let mut burst = PasteDetector::default();
    let t0 = Instant::now();
    assert!(burst.check_chunk(b"a", t0).is_ok());
    assert!(
        burst
            .check_chunk(b"b", t0 + Duration::from_millis(2))
            .is_ok()
    );
    assert!(
        burst
            .check_chunk(b"c", t0 + Duration::from_millis(4))
            .is_ok()
    );
    assert!(
        burst
            .check_chunk(b"d", t0 + Duration::from_millis(6))
            .is_err()
    );
}

#[test]
fn process_random_chunk_handles_typing_backspace_enter_and_cancel() {
    let mut detector = PasteDetector::default();
    let mut answer = String::new();
    let mut out = Vec::new();
    let t0 = Instant::now();

    assert!(!process_random_chunk(b"a", t0, &mut detector, &mut answer, &mut out).unwrap());
    assert!(
        !process_random_chunk(
            b"b",
            t0 + Duration::from_millis(100),
            &mut detector,
            &mut answer,
            &mut out
        )
        .unwrap()
    );
    assert!(
        !process_random_chunk(
            &[0x7f],
            t0 + Duration::from_millis(200),
            &mut detector,
            &mut answer,
            &mut out
        )
        .unwrap()
    );
    assert!(
        !process_random_chunk(
            b"c",
            t0 + Duration::from_millis(300),
            &mut detector,
            &mut answer,
            &mut out
        )
        .unwrap()
    );
    assert!(
        process_random_chunk(
            b"\r",
            t0 + Duration::from_millis(400),
            &mut detector,
            &mut answer,
            &mut out
        )
        .unwrap()
    );
    assert_eq!(answer, "ac");

    // Ctrl+C cancels cleanly.
    let mut det2 = PasteDetector::default();
    let mut ans2 = String::new();
    let err = process_random_chunk(&[0x03], t0, &mut det2, &mut ans2, &mut out).unwrap_err();
    assert!(err.contains("cancelled"));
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
        exit_cooldown_until: 0.0,
        pomodoro: None,
        allowance_left: 0.0,
        lock_reason: Some(LockKind::Strict),
        protected: false,
        effective_website_count: 0,
        effective_app_count: 0,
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

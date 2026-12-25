use super::*;

fn format_status_line(b: &BlockStatus, now: f64) -> String {
    format_status_lines(std::slice::from_ref(b), now).remove(0)
}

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
    assert_eq!(cfg.websites, ["reddit.com/r/x"]);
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
    assert_eq!(
        parse_add("x", &["a.com", "--app", "steam"]).unwrap_err(),
        "unknown add option “--app”"
    );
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
        let sandbox = parse_add(
            "FocusSandbox",
            &[
                "only:flatpak:org.mozilla.firefox",
                "only:snap:obsidian_obsidian",
            ],
        )
        .unwrap();
        assert_eq!(sandbox.app_mode, AppMode::Allow);
        assert_eq!(
            sandbox.apps,
            ["flatpak:org.mozilla.firefox", "snap:obsidian_obsidian"]
        );
        assert!(parse_add("Focus", &["only:flatpak:firefox"]).is_err());
        assert!(parse_add("Focus", &["only:snap:obsidian"]).is_err());
        assert!(parse_add("Focus", &["only:project-meta"]).is_err());
        assert!(parse_add("Focus", &["only:cmd:project-meta"]).is_err());
        assert!(parse_add("Focus", &["only:/usr/bin/../bin/firefox"]).is_err());
        assert!(parse_add("Games", &["app:steam", "app:cmd:net.minecraft.client"]).is_ok());
    }
}

#[test]
fn freeze_arguments() {
    assert_eq!(parse_freeze(&["15"]), Ok((DurationArg::Minutes(15), false)));
    assert_eq!(
        parse_freeze(&["15", "--yes"]),
        Ok((DurationArg::Minutes(15), true))
    );
    assert_eq!(
        parse_freeze(&["--yes", "15"]),
        Ok((DurationArg::Minutes(15), true))
    );
    assert_eq!(
        parse_freeze(&["--until", "23:30"]),
        Ok((DurationArg::Until("23:30".into()), false))
    );
    assert_eq!(
        parse_freeze(&["--yes", "--until=2026-06-15T23:30"]),
        Ok((DurationArg::Until("2026-06-15T23:30".into()), true))
    );
    assert_eq!(
        parse_freeze(&["-y", "--yes", "15"]),
        Ok((DurationArg::Minutes(15), true))
    );
    assert!(parse_freeze(&[]).is_err());
    assert!(parse_freeze(&["--yes"]).is_err());
    assert_eq!(
        parse_freeze(&["abc"]).unwrap_err(),
        "minutes must be a number"
    );
    assert!(parse_freeze(&["15", "20"]).is_err());
    assert_eq!(
        parse_freeze(&["15", "--until", "23:30"]).unwrap_err(),
        "specify either minutes or --until, not both"
    );
    assert_eq!(
        parse_freeze(&["--until"]).unwrap_err(),
        "--until requires a time (HH:MM or YYYY-MM-DDTHH:MM)"
    );
    assert_eq!(
        parse_freeze(&["--until="]).unwrap_err(),
        "--until requires a time (HH:MM or YYYY-MM-DDTHH:MM)"
    );
    assert_eq!(
        parse_freeze(&["--until", "23:00", "--until=23:30"]).unwrap_err(),
        "usage: deepworkctl freeze [--yes] (<min> | --until <HH:MM|YYYY-MM-DDTHH:MM>)"
    );
    assert_eq!(
        parse_freeze(&["--force", "15"]).unwrap_err(),
        "unknown flag “--force” (expected --yes or --until)"
    );
    assert_eq!(
        parse_freeze(&["--at", "14:00", "15"]).unwrap_err(),
        "unknown flag “--at” (expected --yes or --until)"
    );
    assert!(USAGE.contains("freeze [--yes] <min>"));
    assert!(USAGE.contains("freeze [--yes] --until"));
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
fn cooldown_add_and_start_flags() {
    let cfg = parse_add(
        "Deep",
        &["--lock", "cooldown", "--cooldown", "20", "reddit.com"],
    )
    .unwrap();
    assert_eq!(cfg.lock, LockKind::Cooldown);
    assert_eq!(cfg.cooldown_minutes, 20);
    assert!(parse_add("Deep", &["--lock", "cooldown", "--cooldown", "2", "a.com"]).is_err());
    assert!(
        parse_add(
            "Deep",
            &["--lock", "cooldown", "--cooldown", "180", "a.com"]
        )
        .is_err()
    );

    assert_eq!(
        parse_start(&["Focus", "60"]).unwrap(),
        StartArgs {
            key: "Focus",
            at: None,
            target: DurationArg::Minutes(60),
            yes: false,
        }
    );
    assert_eq!(
        parse_start(&["Focus", "60", "--yes"]).unwrap(),
        StartArgs {
            key: "Focus",
            at: None,
            target: DurationArg::Minutes(60),
            yes: true,
        }
    );
    assert_eq!(
        parse_start(&["-y", "Focus", "45"]).unwrap(),
        StartArgs {
            key: "Focus",
            at: None,
            target: DurationArg::Minutes(45),
            yes: true,
        }
    );
    assert_eq!(
        parse_start(&["Focus", "--until", "17:00"]).unwrap(),
        StartArgs {
            key: "Focus",
            at: None,
            target: DurationArg::Until("17:00".into()),
            yes: false,
        }
    );
    assert_eq!(
        parse_start(&["Focus", "--until=2026-06-16T09:00", "--yes"]).unwrap(),
        StartArgs {
            key: "Focus",
            at: None,
            target: DurationArg::Until("2026-06-16T09:00".into()),
            yes: true,
        }
    );
    assert_eq!(
        parse_start(&["-y", "--yes", "Focus", "45"]).unwrap(),
        StartArgs {
            key: "Focus",
            at: None,
            target: DurationArg::Minutes(45),
            yes: true,
        }
    );
    assert!(parse_start(&["Focus"]).is_err());
    assert_eq!(
        parse_start(&["Focus", "abc"]).unwrap_err(),
        "minutes must be a number"
    );
    assert_eq!(
        parse_start(&["Focus", "60", "--until", "17:00"]).unwrap_err(),
        "specify either minutes or --until, not both"
    );
    assert_eq!(
        parse_start(&["Focus", "--until"]).unwrap_err(),
        "--until requires a time (HH:MM or YYYY-MM-DDTHH:MM)"
    );
    assert_eq!(
        parse_start(&["Focus", "--until="]).unwrap_err(),
        "--until requires a time (HH:MM or YYYY-MM-DDTHH:MM)"
    );
    assert_eq!(
        parse_start(&["Focus", "--until", "17:00", "--until=18:00"]).unwrap_err(),
        "usage: deepworkctl start <block> [--at <HH:MM|YYYY-MM-DDTHH:MM>] (<min> | --until <HH:MM|YYYY-MM-DDTHH:MM>) [--yes]"
    );
    assert_eq!(
        parse_start(&["Focus", "--force", "60"]).unwrap_err(),
        "unknown flag “--force” (expected --yes, --at, or --until)"
    );
}

#[test]
fn until_resolution_handles_today_tomorrow_extensions_and_freeze_limit() {
    use deepwork_core::model::fixed_zone;

    let zone = fixed_zone(0);
    // 2026-06-15 14:00:00 UTC
    let now_ts = 1_781_532_000.0;
    let inactive = sample_block("b1", "Work");

    // Future time today (17:00) -> 180 minutes.
    assert_eq!(
        resolve_start_minutes(
            &DurationArg::Until("17:00".into()),
            &inactive,
            now_ts,
            &zone
        )
        .unwrap(),
        180
    );

    // Past time today (09:00) -> rolls to tomorrow 09:00 -> 19 hours = 1140 minutes.
    assert_eq!(
        resolve_start_minutes(
            &DurationArg::Until("09:00".into()),
            &inactive,
            now_ts,
            &zone
        )
        .unwrap(),
        1140
    );

    // Active block ending at 16:00 rejects 15:30 and 16:00, accepts 16:30.
    let mut active = sample_block("b2", "Focus");
    active.active = true;
    active.session_until = now_ts + 120.0 * 60.0; // 16:00
    assert!(
        resolve_start_minutes(&DurationArg::Until("15:30".into()), &active, now_ts, &zone).is_err()
    );
    assert!(
        resolve_start_minutes(&DurationArg::Until("16:00".into()), &active, now_ts, &zone).is_err()
    );
    assert_eq!(
        resolve_start_minutes(&DurationArg::Until("16:30".into()), &active, now_ts, &zone).unwrap(),
        150
    );

    // Freeze --until accepts within 12 hours and rejects > 12 hours.
    assert_eq!(
        resolve_freeze_minutes(&DurationArg::Until("23:30".into()), now_ts, &zone).unwrap(),
        570
    );
    // 09:00 tomorrow is 19 hours away -> exceeds 12h freeze limit.
    let err =
        resolve_freeze_minutes(&DurationArg::Until("09:00".into()), now_ts, &zone).unwrap_err();
    assert!(err.contains("12 hours"), "unexpected error: {err}");
}

#[test]
fn strict_confirmation_prompt_requires_explicit_yes() {
    let block = BlockStatus {
        id: "b1".into(),
        config: BlockConfig {
            name: "StrictWork".into(),
            lock: LockKind::Strict,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = Vec::new();
    let mut no = std::io::Cursor::new(b"\n");
    assert!(!confirm_strict_start(&block, 60, 1_700_000_000.0, &mut no, &mut out).unwrap());
    let prompt = String::from_utf8(out).unwrap();
    assert!(prompt.contains("StrictWork"));
    assert!(prompt.contains("60-second undo grace"));

    let mut out2 = Vec::new();
    let mut yes = std::io::Cursor::new(b"yes\n");
    assert!(confirm_strict_start(&block, 60, 1_700_000_000.0, &mut yes, &mut out2).unwrap());
}

#[test]
fn confirmation_prompt_suffixes_and_case_insensitive_strict_replies() {
    // Freeze prompts end with " [y/N] " (no colon).
    let mut out = Vec::new();
    let mut input: &[u8] = b"n\n";
    assert_eq!(
        confirm_freeze(15, false, true, &mut input, &mut out),
        Ok(false)
    );
    let freeze_prompt = String::from_utf8(out).unwrap();
    assert!(
        freeze_prompt.ends_with(" [y/N] "),
        "expected freeze prompt suffix ` [y/N] `, got: {freeze_prompt:?}"
    );
    assert!(!freeze_prompt.ends_with("[y/N]: "));

    let mut out = Vec::new();
    let mut input: &[u8] = b"n\n";
    assert_eq!(
        confirm_freeze_schedule_action(
            "Skip next freeze?",
            "skip the next freeze",
            false,
            true,
            &mut input,
            &mut out,
        ),
        Ok(false)
    );
    let schedule_action_prompt = String::from_utf8(out).unwrap();
    assert_eq!(schedule_action_prompt, "Skip next freeze? [y/N] ");

    // Strict start and schedule prompts end with " [y/N]: " (with colon) and accept
    // case-insensitive y/yes replies.
    let block = BlockStatus {
        id: "b1".into(),
        config: BlockConfig {
            name: "StrictWork".into(),
            lock: LockKind::Strict,
            ..Default::default()
        },
        ..Default::default()
    };
    for (reply, expected) in [
        ("Y\n", true),
        ("YES\r\n", true),
        ("  Yes \n", true),
        ("n\n", false),
        ("\n", false),
        ("nope\n", false),
    ] {
        let mut start_out = Vec::new();
        let mut start_in = std::io::Cursor::new(reply.as_bytes());
        assert_eq!(
            confirm_strict_start(&block, 60, 1_700_000_000.0, &mut start_in, &mut start_out)
                .unwrap(),
            expected,
            "unexpected strict start result for {reply:?}"
        );
        let start_prompt = String::from_utf8(start_out).unwrap();
        assert!(
            start_prompt.ends_with("Confirm start? [y/N]: "),
            "expected strict start suffix, got: {start_prompt:?}"
        );

        let mut sched_out = Vec::new();
        let mut sched_in = std::io::Cursor::new(reply.as_bytes());
        assert_eq!(
            confirm_strict_schedule(
                &block,
                1_700_000_000.0,
                1_700_003_600.0,
                &mut sched_in,
                &mut sched_out,
            )
            .unwrap(),
            expected,
            "unexpected strict schedule result for {reply:?}"
        );
        let sched_prompt = String::from_utf8(sched_out).unwrap();
        assert!(
            sched_prompt.ends_with("Confirm schedule? [y/N]: "),
            "expected strict schedule suffix, got: {sched_prompt:?}"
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
        session_locked: true,
        settings_locked: true,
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
        ..Default::default()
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

#[test]
fn bounded_bundle_reader_falls_back_to_cold_turkey_and_leechblock() {
    let ctb = br#"{
        "name": "Social",
        "web": ["reddit.com", "@@docs.reddit.com", "youtube.com/shorts"],
        "win": ["Discord"],
        "apps": ["steam"],
        "schedule": [{"day": "mon"}]
    }"#;
    let loaded = read_bounded_bundle(&ctb[..]).expect("Cold Turkey .ctb should import");
    assert_eq!(loaded.blocks.len(), 1);
    assert_eq!(
        loaded.blocks[0].config.websites,
        vec!["reddit.com", "youtube.com/shorts"]
    );
    assert_eq!(
        loaded.blocks[0].config.website_exceptions,
        vec!["docs.reddit.com"]
    );
    assert_eq!(loaded.blocks[0].config.window_titles, vec!["Discord"]);
    assert_eq!(loaded.blocks[0].config.apps, vec!["steam"]);
    let summary = loaded
        .competitor
        .expect("competitor summary should be populated");
    assert_eq!(summary.format, lists::CompetitorFormat::ColdTurkey);
    assert_eq!(summary.imported_domains, 2);
    assert_eq!(summary.imported_exceptions, 1);
    assert_eq!(summary.imported_window_titles, 1);
    assert_eq!(summary.imported_apps, 1);
    assert_eq!(summary.imported_usage_limits, 0);
    assert_eq!(summary.skipped_rules, 1);
    assert_eq!(
        format_competitor_import_note(&summary),
        "Converted from Cold Turkey Blocker: 2 domains, 1 exception, 1 window title, 1 app, 1 unsupported rule skipped"
    );

    let lb =
        b"setName1=News\nsites1=cnn.com bbc.com +docs.bbc.com\nlimitMins1=30\ntimes1=0900-1700\n";
    let loaded = read_bounded_bundle(&lb[..]).expect("LeechBlockOptions.txt should import");
    assert_eq!(loaded.blocks.len(), 1);
    assert_eq!(loaded.blocks[0].config.name, "News");
    assert_eq!(loaded.blocks[0].config.websites, vec!["cnn.com", "bbc.com"]);
    assert_eq!(
        loaded.blocks[0].config.website_exceptions,
        vec!["docs.bbc.com"]
    );
    assert!(loaded.blocks[0].config.usage_limit_enabled);
    assert_eq!(loaded.blocks[0].config.usage_limit_minutes, 30);
    let summary = loaded.competitor.expect("LeechBlock summary");
    assert_eq!(summary.format, lists::CompetitorFormat::LeechBlock);
    assert_eq!(
        format_competitor_import_note(&summary),
        "Converted from LeechBlock NG: 2 domains, 1 exception, 1 usage limit, 1 unsupported rule skipped"
    );

    // Native ExportBundle takes precedence and has no competitor summary.
    let native = br#"{"format_version":1,"blocks":[]}"#;
    let loaded = read_bounded_bundle(&native[..]).unwrap();
    assert!(loaded.competitor.is_none());

    // Malformed native ExportBundle reports invalid backup JSON.
    let bad_native = br#"{"format_version":1,"blocks":"oops"}"#;
    let err = read_bounded_bundle(&bad_native[..]).unwrap_err();
    assert!(err.contains("invalid backup JSON"), "unexpected: {err}");
}

fn sample_block(id: &str, name: &str) -> BlockStatus {
    BlockStatus {
        id: id.into(),
        config: BlockConfig {
            name: name.into(),
            ..BlockConfig::default()
        },
        ..BlockStatus::default()
    }
}

#[test]
fn help_dispatch_and_usage_text() {
    for args in [&["--help"][..], &["-h"], &["help"]] {
        assert_eq!(usage_for(args).as_deref(), Ok(USAGE));
    }

    let unknown = usage_for(&["bogus"]).unwrap_err();
    assert!(unknown.contains("unknown command “bogus”"), "{unknown}");
    assert!(usage_for(&["help", "bogus"]).is_err());
    let wrong = usage_for(&["stop"]).unwrap_err();
    assert!(
        wrong.contains("wrong arguments for “stop”\nusage:\n  deepworkctl stop <block>"),
        "{wrong}"
    );

    // Help for one command, with every form of it.
    for args in [&["start", "--help"][..], &["help", "start"]] {
        let help = usage_for(args).unwrap();
        assert_eq!(help.matches("  deepworkctl start <block>").count(), 3);
        assert!(help.contains("start a block now"), "{help}");
        assert!(!help.contains("cancel-scheduled"), "{help}");
    }
    let list = usage_for(&["list", "-h"]).unwrap();
    assert!(list.contains("list refresh") && !list.contains("deepworkctl lists"));
    assert!(usage_for(&["doctor", "--help"]).is_ok());

    assert!(USAGE.contains("random-text, password, or cooldown lock"));
    assert!(USAGE.contains("--help"));
}

#[test]
fn hints_can_be_pasted_into_a_shell() {
    assert_eq!(shell_quote("Social"), "Social");
    assert_eq!(shell_quote("My games"), "\"My games\"");
    assert_eq!(shell_quote(""), "\"\"");
    #[cfg(unix)]
    {
        assert_eq!(shell_quote("$HOME & co"), "'$HOME & co'");
        assert_eq!(shell_quote("Don't! ever"), r"'Don'\''t! ever'");
    }

    let blocks = [
        sample_block("id1", "My games"),
        sample_block("id2", "Social"),
        sample_block("id3", "social"),
    ];
    assert_eq!(block_key(&blocks, "My games", "id1"), "\"My games\"");
    assert_eq!(block_key(&blocks, "Social", "id2"), "id2");
}

#[test]
fn status_lines_up_names_and_states() {
    let now = 1_000.0;
    let mut long = sample_block("id1", "Deep focus and some more writing");
    long.config.websites = vec!["reddit.com".into()];
    long.config.apps = vec!["steam".into(), "discord".into()];
    let mut active = sample_block("id2", "Work");
    active.active = true;
    active.window_end = Some(now + 7_800.0);
    let lines = format_status_lines(&[long, active], now);
    assert!(
        lines[0].contains("  1 website, 2 apps   [id1]"),
        "{lines:?}"
    );
    assert!(lines[1].contains("  blocks nothing   [id2]"), "{lines:?}");
    let column = |line: &str, text: &str| line[..line.find(text).unwrap()].chars().count();
    assert_eq!(column(&lines[0], "off"), column(&lines[1], "active, 2 h"));
    assert_eq!(
        column(&lines[0], "1 website"),
        column(&lines[1], "blocks nothing")
    );
}

#[test]
fn status_shows_how_much_of_a_usage_limit_is_left() {
    let now = 1_000.0;
    let mut b = sample_block("id1", "Videos");
    b.usage_left = 1_800.0;
    assert!(!format_status_line(&b, now).contains("usage limit"));

    b.config.usage_limit_enabled = true;
    b.config.usage_limit_minutes = 60;
    let line = format_status_line(&b, now);
    assert!(line.contains("off (usage limit: 30 min left)"), "{line}");

    b.active = true;
    b.window_end = Some(now + 7_800.0);
    b.usage_left = 0.0;
    b.usage_exhausted = true;
    let line = format_status_line(&b, now);
    assert!(line.contains("left (usage limit reached)"), "{line}");
}

#[test]
fn filter_lists_line_up_with_custom_ones() {
    let built_in = format_filter_lists(&[]);
    assert_eq!(built_in.len(), deepwork_core::lists::LISTS.len());
    assert!(built_in.iter().all(|l| !l.contains(" 0 ")), "{built_in:?}");
    let custom = deepwork_core::model::CustomList {
        id: "my-very-long-list-id".into(),
        name: "Mine".into(),
        websites: vec!["reddit.com".into()],
        ..Default::default()
    };
    let lines = format_filter_lists(&[custom]);
    assert_eq!(lines[built_in.len() + 1], "Custom lists:");
    assert!(lines.last().unwrap().ends_with("1 website"), "{lines:?}");
}

#[test]
fn unlock_prompt_selects_password_or_random_text() {
    let mut pw = sample_block("b1", "Work");
    pw.locked = true;
    pw.config.lock = LockKind::Password;
    pw.lock_reason = Some(LockKind::Password);
    assert_eq!(
        unlock_prompt(&pw, UnlockScope::Session, ""),
        UnlockPrompt::Masked(
            "Password to unlock the running session for “Work” (5 minutes): ".into()
        )
    );
    assert_eq!(
        unlock_prompt(&pw, UnlockScope::Settings, ""),
        UnlockPrompt::Masked("Password to unlock settings for “Work” (15 minutes): ".into())
    );

    let mut pw_fallback = sample_block("b2", "Focus");
    pw_fallback.locked = true;
    pw_fallback.config.lock = LockKind::Password;
    pw_fallback.lock_reason = None;
    assert_eq!(
        unlock_prompt(&pw_fallback, UnlockScope::Session, ""),
        UnlockPrompt::Masked(
            "Password to unlock the running session for “Focus” (5 minutes): ".into()
        )
    );

    let mut rand = sample_block("b3", "Social");
    rand.locked = true;
    rand.config.lock = LockKind::Random;
    rand.lock_reason = Some(LockKind::Random);
    assert_eq!(
        unlock_prompt(&rand, UnlockScope::Session, "abc-123"),
        UnlockPrompt::Visible(
            "Type this text to unlock the running session for “Social” (5 minutes):\n\nabc-123\n"
                .into()
        )
    );
    assert_eq!(
        unlock_prompt(&rand, UnlockScope::Settings, "abc-123"),
        UnlockPrompt::Visible(
            "Type this text to unlock settings for “Social” (15 minutes):\n\nabc-123\n".into()
        )
    );
}

#[test]
fn unlock_messages_reflect_scope_grace_and_active_state() {
    assert_eq!(
        format_unlock_success("Focus", UnlockScope::Session),
        "Unlocked the running session for “Focus” for 5 minutes"
    );
    assert_eq!(
        format_unlock_success("Focus", UnlockScope::Settings),
        "Unlocked settings for “Focus” for 15 minutes"
    );

    assert_eq!(
        format_cooldown_command("Focus", UnlockScope::Session),
        "deepworkctl unlock Focus session"
    );
    assert_eq!(
        format_cooldown_command("Focus", UnlockScope::Settings),
        "deepworkctl unlock Focus settings"
    );

    let now = 1_700_000_000.0;
    let unlock_at = now + 15.0 * 60.0;

    // Active block requesting session cooldown mentions blocking stays active and exact command.
    let mut active_block = sample_block("b1", "Focus");
    active_block.active = true;
    active_block.cooldown_unlock_at = unlock_at;
    let active_req =
        format_cooldown_requested(&active_block, "Focus", UnlockScope::Session, unlock_at);
    assert!(active_req.contains("the running session"), "{active_req}");
    assert!(active_req.contains("5 minutes"), "{active_req}");
    assert!(active_req.contains("Blocking stays active"), "{active_req}");
    assert!(
        active_req.contains("deepworkctl unlock Focus session"),
        "{active_req}"
    );

    let active_pending = format_cooldown_pending(&active_block, "Focus", UnlockScope::Session, now);
    assert!(
        active_pending.contains("the running session"),
        "{active_pending}"
    );
    assert!(
        active_pending.contains("Blocking stays active"),
        "{active_pending}"
    );
    assert!(
        active_pending.contains("deepworkctl unlock Focus session"),
        "{active_pending}"
    );

    // Idle block requesting settings cooldown does not claim blocking stays active and includes `settings`.
    let mut idle_block = sample_block("b2", "Protected");
    idle_block.active = false;
    idle_block.protected = true;
    idle_block.cooldown_unlock_at = unlock_at;
    let idle_req =
        format_cooldown_requested(&idle_block, "Protected", UnlockScope::Settings, unlock_at);
    assert!(idle_req.contains("settings"), "{idle_req}");
    assert!(idle_req.contains("15 minutes"), "{idle_req}");
    assert!(idle_req.contains("Settings stay locked"), "{idle_req}");
    assert!(!idle_req.contains("Blocking stays active"), "{idle_req}");
    assert!(
        idle_req.contains("deepworkctl unlock Protected settings"),
        "{idle_req}"
    );

    let idle_pending =
        format_cooldown_pending(&idle_block, "Protected", UnlockScope::Settings, now);
    assert!(idle_pending.contains("settings"), "{idle_pending}");
    assert!(
        idle_pending.contains("Settings stay locked"),
        "{idle_pending}"
    );
    assert!(
        !idle_pending.contains("Blocking stays active"),
        "{idle_pending}"
    );
    assert!(
        idle_pending.contains("deepworkctl unlock Protected settings"),
        "{idle_pending}"
    );
}

#[test]
fn start_feedback_messages() {
    let now = 1_000.0;

    // Newly started block.
    let before = sample_block("b1", "Social");
    let mut after = before.clone();
    after.active = true;
    after.session_until = now + 1800.0;
    after.window_end = Some(now + 1800.0);
    assert_eq!(
        format_start_message(&before, Some(&after), 30, now),
        "Started “Social” for 30 min"
    );

    // Already active block extended to a longer window.
    let mut active_before = sample_block("b1", "Social");
    active_before.active = true;
    active_before.session_until = now + 1800.0;
    active_before.window_end = Some(now + 1800.0);

    let mut extended_after = active_before.clone();
    extended_after.session_until = now + 5400.0;
    extended_after.window_end = Some(now + 5400.0);
    assert_eq!(
        format_start_message(&active_before, Some(&extended_after), 90, now),
        "Extended “Social” (1 h 30 min left)"
    );

    // Already active block requested with a shorter duration remains unchanged.
    assert_eq!(
        format_start_message(&active_before, Some(&active_before), 10, now),
        "“Social” is already active (30 min left; unchanged)"
    );
}

#[test]
fn status_formatting_breaks_and_lock_kinds() {
    let now = 1_000.0;

    // Manual break shows remaining duration from pause_until.
    let mut manual_break = sample_block("b1", "Work");
    manual_break.active = true;
    manual_break.on_break = true;
    manual_break.paused = true;
    manual_break.pause_until = now + 300.0;
    let line = format_status_line(&manual_break, now);
    assert!(line.contains("on break, 5 min left"), "got: {line}");
    assert!(!line.contains("(lock:"), "got: {line}");

    // Pomodoro break shows remaining duration from pomodoro tuple.
    let mut pomo_break = sample_block("b2", "Study");
    pomo_break.active = true;
    pomo_break.on_break = true;
    pomo_break.pomodoro = Some((true, 180.0));
    let line = format_status_line(&pomo_break, now);
    assert!(line.contains("on break, 3 min left"), "got: {line}");

    // Overlapping manual + pomodoro break picks the longer remaining duration.
    let mut both_breaks = sample_block("b3", "Deep");
    both_breaks.active = true;
    both_breaks.on_break = true;
    both_breaks.paused = true;
    both_breaks.pause_until = now + 600.0;
    both_breaks.pomodoro = Some((true, 120.0));
    let line = format_status_line(&both_breaks, now);
    assert!(line.contains("on break, 10 min left"), "got: {line}");

    // Every lock kind is displayed when locked.
    for (kind, expected) in [
        (LockKind::Random, "(lock: random)"),
        (LockKind::Password, "(lock: password)"),
        (LockKind::Restart, "(lock: restart)"),
        (LockKind::Strict, "(lock: strict)"),
        (LockKind::Hardcore, "(lock: hardcore)"),
    ] {
        let mut b = sample_block("b-lock", "Locked");
        b.active = true;
        b.locked = true;
        b.window_end = Some(now + 900.0);
        b.lock_reason = Some(kind);
        let line = format_status_line(&b, now);
        assert!(line.contains("🔒"), "got: {line}");
        assert!(line.contains(expected), "expected {expected} in: {line}");

        // Falls back to config.lock when lock_reason is None.
        b.lock_reason = None;
        b.config.lock = kind;
        let line = format_status_line(&b, now);
        assert!(line.contains(expected), "expected {expected} in: {line}");
    }
}

#[test]
fn find_matches_exact_id_and_rejects_duplicate_names() {
    let blocks = vec![
        sample_block("id-1", "Social"),
        sample_block("id-2", "social"),
        sample_block("id-3", "Work"),
    ];

    // Exact ID succeeds even when names are duplicated.
    assert_eq!(find(&blocks, "id-1").unwrap().id, "id-1");
    assert_eq!(find(&blocks, "id-2").unwrap().id, "id-2");

    // Unique case-insensitive name succeeds.
    assert_eq!(find(&blocks, "work").unwrap().id, "id-3");

    // Ambiguous case-insensitive name returns an error listing all matching IDs.
    let err = find(&blocks, "Social").unwrap_err();
    assert!(err.contains("id-1"), "got: {err}");
    assert!(err.contains("id-2"), "got: {err}");

    // Unknown key returns an error.
    let missing = find(&blocks, "nope").unwrap_err();
    assert!(missing.contains("no such block"), "got: {missing}");
}

#[test]
fn cli_exit_constructors_format_codes_and_messages() {
    assert_eq!(
        CliExit::fail("something broke"),
        CliExit {
            code: 1,
            message: Some("deepworkctl: something broke".into()),
        }
    );
    assert_eq!(
        CliExit::raw(1, "Cancelled."),
        CliExit {
            code: 1,
            message: Some("Cancelled.".into()),
        }
    );
    assert_eq!(
        CliExit::silent(2),
        CliExit {
            code: 2,
            message: None,
        }
    );
}

#[test]
fn run_dispatches_offline_commands_and_argument_errors() {
    let client = Client::new("/nonexistent/deepworkctl-unit-test.sock");

    // Help, version, and lists succeed without contacting the daemon.
    for argv in [
        &["--help"][..],
        &["-h"][..],
        &["help"][..],
        &["--version"][..],
        &["version"][..],
        &["lists"][..],
    ] {
        assert_eq!(run(&client, argv), Ok(()), "expected Ok for {argv:?}");
    }

    // Unknown commands and missing required positional arguments exit with code 2.
    for argv in [
        &["bogus"][..],
        &["stop"][..],
        &["delete"][..],
        &["cancel-unlock"][..],
        &["unlock"][..],
        &["help", "extra"][..],
    ] {
        let exit = run(&client, argv).expect_err("wrong arguments");
        assert_eq!(exit.code, 2, "expected exit 2 for {argv:?}");
        assert!(exit.message.is_some(), "expected a message for {argv:?}");
    }

    // `locked` exits with code 2 when the daemon cannot be reached.
    assert_eq!(run(&client, &["locked"]), Err(CliExit::silent(2)));

    // Subcommand argument validation failures exit with code 1 and prefixed message.
    for (argv, expected_substr) in [
        (&["start"][..], "usage: deepworkctl start"),
        (&["start", "Focus", "notanumber"][..], "minutes must be"),
        (&["add", "Empty"][..], "name at least one"),
        (&["add", "Bad", "--lock", "bogus", "a.com"][..], "--lock"),
        (&["freeze"][..], "usage: deepworkctl freeze"),
        (&["freeze", "--nope", "10"][..], "unknown flag"),
        (&["export", "--nope"][..], "unknown export option"),
        (&["import"][..], "import requires a file path"),
    ] {
        let err = run(&client, argv).unwrap_err();
        assert_eq!(err.code, 1, "expected exit 1 for {argv:?}");
        let msg = err.message.expect("expected error message");
        assert!(
            msg.starts_with("deepworkctl: "),
            "missing prefix for {argv:?}: {msg}"
        );
        assert!(
            msg.contains(expected_substr),
            "expected {expected_substr:?} in {msg:?} for {argv:?}"
        );
    }
}

#[test]
fn handle_cooldown_result_branches_cleanly() {
    // Success returns Ok(()) without triggering cooldown reporting.
    let mut called = false;
    assert_eq!(
        handle_cooldown_result(Ok(()), "Stopped", "Social", |_| called = true),
        Ok(())
    );
    assert!(!called);

    // Cooldown refusal invokes on_cooldown with the daemon message and returns silent exit 1.
    let mut captured = None;
    let err = handle_cooldown_result(
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message: "cooldown active".into(),
        }),
        "Stopped",
        "Social",
        |msg| captured = Some(msg.to_string()),
    )
    .unwrap_err();
    assert_eq!(captured.as_deref(), Some("cooldown active"));
    assert_eq!(err, CliExit::silent(1));

    // Other refused errors (different code or no code) return prefixed CliExit::fail(1).
    for other in [
        ClientError::Refused {
            code: Some(ErrorCode::Locked),
            message: "block is locked".into(),
        },
        ClientError::Refused {
            code: None,
            message: "refused".into(),
        },
        ClientError::ServiceNotRunning,
    ] {
        let mut called = false;
        let expected = CliExit::fail(&other);
        let err =
            handle_cooldown_result(Err(other), "Deleted", "Social", |_| called = true).unwrap_err();
        assert!(!called);
        assert_eq!(err, expected);
    }
}

#[cfg(unix)]
#[test]
fn run_stop_and_delete_handle_success_and_cooldown_refusal_in_process() {
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    use deepwork_core::protocol::{Request, Response, Status};

    fn with_mock_daemon(cooldown_refuse: bool, f: impl FnOnce(&Client)) {
        let sock_path = std::env::temp_dir().join(format!(
            "deepworkctl-unit-{}-{:?}-{}.sock",
            std::process::id(),
            thread::current().id(),
            cooldown_refuse
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock socket");
        listener
            .set_nonblocking(true)
            .expect("set_nonblocking on listener");

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut line = String::new();
                        while reader.read_line(&mut line).unwrap_or(0) > 0 {
                            let req: Request = serde_json::from_str(&line).unwrap();
                            let resp = match req {
                                Request::Status { .. } => {
                                    let mut blk = sample_block("blk-1", "Social");
                                    blk.active = true;
                                    let start = now() + 3600.0;
                                    blk.upcoming_sessions = vec![[start, start + 1800.0]];
                                    if cooldown_refuse {
                                        blk.exit_cooldown_until = now() + 300.0;
                                    }
                                    Response::ok(Status {
                                        version: "test".into(),
                                        blocks: vec![blk],
                                        ..Default::default()
                                    })
                                }
                                Request::StopBlock { .. }
                                | Request::DeleteBlock { .. }
                                | Request::CancelScheduledSession { .. } => {
                                    if cooldown_refuse {
                                        Response::refusal(
                                            ErrorCode::Cooldown,
                                            "wait for exit cooldown",
                                        )
                                    } else {
                                        Response::ok(())
                                    }
                                }
                                _ => Response::err("unexpected request"),
                            };
                            let mut out = serde_json::to_vec(&resp).unwrap();
                            out.push(b'\n');
                            let _ = stream.write_all(&out);
                            line.clear();
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let client = Client::new(sock_path.to_string_lossy().into_owned());
        f(&client);
        drop(client);

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = std::fs::remove_file(&sock_path);
    }

    with_mock_daemon(false, |client| {
        assert_eq!(run(client, &["stop", "Social"]), Ok(()));
        assert_eq!(run(client, &["delete", "Social"]), Ok(()));
        assert_eq!(
            run(client, &["cancel-scheduled", "Social", "--yes"]),
            Ok(())
        );
    });

    with_mock_daemon(true, |client| {
        assert_eq!(run(client, &["stop", "Social"]), Err(CliExit::silent(1)));
        assert_eq!(run(client, &["delete", "Social"]), Err(CliExit::silent(1)));
        assert_eq!(
            run(client, &["cancel-scheduled", "Social", "-y"]),
            Err(CliExit::silent(1))
        );
    });
}

#[test]
fn clone_arguments_and_config_building() {
    assert_eq!(parse_clone(&["Social"]), Ok(("Social", None)));
    assert_eq!(
        parse_clone(&["Social", "Social Weekend"]),
        Ok(("Social", Some("Social Weekend")))
    );
    assert!(parse_clone(&[]).is_err());
    assert!(parse_clone(&["Social", "Copy", "Extra"]).is_err());
    assert!(parse_clone(&["Social", "   "]).is_err());
    assert!(USAGE.contains("clone <block> [new-name]"));

    let mut source = sample_block("blk-1", "Social");
    source.config.websites = vec!["reddit.com".into()];
    source.config.apps = vec!["steam".into()];
    source.config.lists = vec!["social".into()];
    source.config.lock = LockKind::Strict;
    source.config.protect_until = 2_000_000_000.0;

    let copy = build_clone_config(&source.config, &[source.clone()], None);
    assert_eq!(copy.name, "Social (Copy)");
    assert_eq!(copy.protect_until, 0.0);
    assert_eq!(copy.websites, ["reddit.com"]);
    assert_eq!(copy.apps, ["steam"]);
    assert_eq!(copy.lists, ["social"]);
    assert_eq!(copy.lock, LockKind::Strict);

    let copy2 = build_clone_config(
        &source.config,
        &[source.clone(), sample_block("blk-2", "Social (Copy)")],
        None,
    );
    assert_eq!(copy2.name, "Social (Copy 2)");

    let renamed = build_clone_config(&source.config, &[source.clone()], Some("Weekend Social"));
    assert_eq!(renamed.name, "Weekend Social");
    assert_eq!(renamed.protect_until, 0.0);
}

#[cfg(unix)]
#[test]
fn clone_command_creates_duplicated_block_against_mock_daemon() {
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    use deepwork_core::protocol::{Request, Response, Status};

    let sock_path = std::env::temp_dir().join(format!(
        "deepworkctl-clone-test-{}-{:?}.sock",
        std::process::id(),
        thread::current().id()
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let created: Arc<Mutex<Vec<BlockConfig>>> = Arc::new(Mutex::new(Vec::new()));
    let created_srv = Arc::clone(&created);

    let handle = thread::spawn(move || {
        let mut source = sample_block("blk-1", "Social");
        source.config.websites = vec!["reddit.com".into()];
        source.config.lock = LockKind::Random;
        source.config.protect_until = 2_000_000_000.0;
        let mut blocks = vec![source];

        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let req: Request = serde_json::from_str(&line).unwrap();
                        let resp = match req {
                            Request::Status { .. } => Response::ok(Status {
                                version: "test".into(),
                                blocks: blocks.clone(),
                                ..Default::default()
                            }),
                            Request::CreateBlock { config, .. } => {
                                let new_id = format!("blk-{}", blocks.len() + 1);
                                let mut created_blk = sample_block(&new_id, &config.name);
                                created_blk.config = config.clone();
                                blocks.push(created_blk);
                                created_srv.lock().unwrap().push(config);
                                Response::ok(new_id)
                            }
                            _ => Response::err("unexpected request"),
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        let _ = stream.write_all(&out);
                        line.clear();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let client = Client::new(sock_path.to_string_lossy().into_owned());
    assert_eq!(run(&client, &["clone", "Social"]), Ok(()));
    assert_eq!(run(&client, &["clone", "Social", "Weekend"]), Ok(()));
    assert!(run(&client, &["clone", "Missing"]).is_err());
    drop(client);

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    let _ = std::fs::remove_file(&sock_path);

    let created = created.lock().unwrap();
    assert_eq!(created.len(), 2);
    assert_eq!(created[0].name, "Social (Copy)");
    assert_eq!(created[0].protect_until, 0.0);
    assert_eq!(created[0].websites, ["reddit.com"]);
    assert_eq!(created[1].name, "Weekend");
    assert_eq!(created[1].protect_until, 0.0);
}

#[test]
fn break_arguments_and_usage_text() {
    assert_eq!(parse_break(&["Social", "5"]), Ok(("Social", 5)));
    assert_eq!(parse_break(&["b1", "30"]), Ok(("b1", 30)));
    assert!(parse_break(&[]).is_err());
    assert!(parse_break(&["Social"]).is_err());
    assert!(parse_break(&["Social", "5", "extra"]).is_err());
    assert!(parse_break(&["Social", "0"]).is_err());
    assert!(parse_break(&["Social", "-5"]).is_err());
    assert!(parse_break(&["Social", "abc"]).is_err());

    assert!(USAGE.contains("break <block> <min>"));
    assert!(USAGE.contains("end-break <block>"));
}

#[test]
fn break_and_end_break_feedback_messages() {
    let now = 1_000.0;
    let mut before = sample_block("b1", "Social");
    before.active = true;
    before.config.allowance_minutes = 15;
    before.allowance_left = 900.0;

    // Normal break reports granted duration and remaining daily allowance.
    let mut after = before.clone();
    after.on_break = true;
    after.paused = true;
    after.pause_until = now + 600.0;
    after.allowance_left = 300.0;
    assert_eq!(
        format_break_message(&before, Some(&after), 10, now),
        "Taking a 10 min break from “Social” (5 min left today)"
    );

    // Clamped break reports actual granted duration from pause_until, not raw input.
    let mut clamped = before.clone();
    clamped.on_break = true;
    clamped.paused = true;
    clamped.pause_until = now + 300.0;
    clamped.allowance_left = 0.0;
    assert_eq!(
        format_break_message(&before, Some(&clamped), 15, now),
        "Taking a 5 min break from “Social” (0 s left today)"
    );

    // Fallback when refreshed block status is unavailable.
    assert_eq!(
        format_break_message(&before, None, 5, now),
        "Taking a 5 min break from “Social”"
    );

    // End-break feedback includes refunded remaining allowance.
    let mut resumed = before.clone();
    resumed.allowance_left = 720.0;
    assert_eq!(
        format_end_break_message(&after, Some(&resumed)),
        "Ended break for “Social” (12 min left today)"
    );
    assert_eq!(
        format_end_break_message(&after, None),
        "Ended break for “Social”"
    );
}

#[test]
fn status_formatting_break_allowance_and_cooldown() {
    let now = 1_000.0;

    // Block without break allowance stays unchanged.
    let mut no_allowance = sample_block("b0", "Plain");
    no_allowance.active = true;
    no_allowance.window_end = Some(now + 1800.0);
    let line = format_status_line(&no_allowance, now);
    assert!(!line.contains("break"), "got: {line}");

    // Active allowance shows remaining daily break allowance.
    let mut with_allowance = sample_block("b1", "Social");
    with_allowance.active = true;
    with_allowance.window_end = Some(now + 1800.0);
    with_allowance.config.allowance_minutes = 30;
    with_allowance.allowance_left = 900.0;
    let line = format_status_line(&with_allowance, now);
    assert!(line.contains("(break: 15 min left)"), "got: {line}");

    // Exhausted allowance (0s or below 60s minimum charge) reports none left.
    with_allowance.allowance_left = 0.0;
    let line = format_status_line(&with_allowance, now);
    assert!(line.contains("(break: none left)"), "got: {line}");

    with_allowance.allowance_left = 30.0;
    let line = format_status_line(&with_allowance, now);
    assert!(line.contains("(break: none left)"), "got: {line}");

    // Active break cooldown takes precedence over remaining allowance.
    with_allowance.allowance_left = 600.0;
    with_allowance.break_cooldown_until = now + 240.0;
    let line = format_status_line(&with_allowance, now);
    assert!(line.contains("(break cooldown: 4 min left)"), "got: {line}");
    assert!(!line.contains("(break: 10 min left)"), "got: {line}");

    // Currently paused block does not append allowance or break cooldown.
    with_allowance.on_break = true;
    with_allowance.paused = true;
    with_allowance.pause_until = now + 300.0;
    let line = format_status_line(&with_allowance, now);
    assert!(line.contains("on break, 5 min left"), "got: {line}");
    assert!(!line.contains("break cooldown"), "got: {line}");
    assert!(!line.contains("(break:"), "got: {line}");

    // Cooldown unlock transitions directly to claimable at unlock_at even when cooldown_claim_until == 0.0.
    let mut cd = sample_block("b2", "Deep");
    cd.active = true;
    cd.window_end = Some(now + 1800.0);
    cd.cooldown_unlock_at = now + 60.0;
    cd.cooldown_claim_until = 0.0;
    let pending_line = format_status_line(&cd, now);
    assert!(
        pending_line.contains("(cooldown: 1 min left)"),
        "got: {pending_line}"
    );
    let ready_line = format_status_line(&cd, now + 60.0);
    assert!(
        ready_line.contains("(cooldown ready: 5 min to confirm)"),
        "got: {ready_line}"
    );
    let expired_line = format_status_line(
        &cd,
        now + 60.0 + deepwork_core::model::COOLDOWN_CLAIM_WINDOW,
    );
    assert!(!expired_line.contains("cooldown"), "got: {expired_line}");
}

#[test]
fn run_dispatches_break_and_end_break_argument_errors() {
    let client = Client::new("/nonexistent/deepworkctl-unit-test.sock");

    for argv in [&["end-break"][..], &["end-break", "Social", "extra"]] {
        let exit = run(&client, argv).expect_err("wrong arguments");
        assert_eq!(exit.code, 2, "for {argv:?}");
    }

    for (argv, expected_substr) in [
        (&["break"][..], "usage: deepworkctl break"),
        (&["break", "Social"][..], "usage: deepworkctl break"),
        (&["break", "Social", "0"][..], "positive number"),
        (&["break", "Social", "abc"][..], "positive number"),
    ] {
        let err = run(&client, argv).unwrap_err();
        assert_eq!(err.code, 1, "expected exit 1 for {argv:?}");
        let msg = err.message.expect("expected error message");
        assert!(
            msg.contains(expected_substr),
            "expected {expected_substr:?} in {msg:?} for {argv:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn run_break_and_end_break_in_process() {
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    use deepwork_core::protocol::{Request, Response, Status};

    struct MockState {
        block: BlockStatus,
        take_break_err: Option<(Option<ErrorCode>, String)>,
        end_break_called: bool,
    }

    fn with_mock_break_daemon(initial: MockState, f: impl FnOnce(&Client, &Arc<Mutex<MockState>>)) {
        let sock_path = std::env::temp_dir().join(format!(
            "deepworkctl-break-unit-{}-{:?}-{}.sock",
            std::process::id(),
            thread::current().id(),
            now().to_bits(),
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock socket");
        listener
            .set_nonblocking(true)
            .expect("set_nonblocking on listener");

        let state = Arc::new(Mutex::new(initial));
        let state_bg = state.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut line = String::new();
                        while reader.read_line(&mut line).unwrap_or(0) > 0 {
                            let req: Request = serde_json::from_str(&line).unwrap();
                            let resp = {
                                let mut st = state_bg.lock().unwrap();
                                match req {
                                    Request::Status { .. } => Response::ok(Status {
                                        version: "test".into(),
                                        now: 1_000.0,
                                        blocks: vec![st.block.clone()],
                                        ..Default::default()
                                    }),
                                    Request::TakeBreak { minutes, .. } => {
                                        if let Some((code, ref msg)) = st.take_break_err {
                                            Response::refusal(code, msg.clone())
                                        } else {
                                            let grant = (minutes as f64 * 60.0)
                                                .min(st.block.allowance_left);
                                            st.block.on_break = true;
                                            st.block.paused = true;
                                            st.block.pause_until = 1_000.0 + grant;
                                            st.block.allowance_left -= grant;
                                            Response::ok(())
                                        }
                                    }
                                    Request::EndBreak { .. } => {
                                        st.end_break_called = true;
                                        st.block.on_break = false;
                                        st.block.paused = false;
                                        st.block.pause_until = 0.0;
                                        Response::ok(())
                                    }
                                    _ => Response::err("unexpected request"),
                                }
                            };
                            let mut out = serde_json::to_vec(&resp).unwrap();
                            out.push(b'\n');
                            let _ = stream.write_all(&out);
                            line.clear();
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let client = Client::new(sock_path.to_string_lossy().into_owned());
        f(&client, &state);
        drop(client);

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = std::fs::remove_file(&sock_path);
    }

    // 1. Successful break followed by end-break.
    let mut blk = sample_block("blk-1", "Social");
    blk.active = true;
    blk.config.allowance_minutes = 15;
    blk.allowance_left = 600.0;
    with_mock_break_daemon(
        MockState {
            block: blk.clone(),
            take_break_err: None,
            end_break_called: false,
        },
        |client, state| {
            // Requesting 15 min when only 10 min left succeeds (clamped on daemon).
            assert_eq!(run(client, &["break", "Social", "15"]), Ok(()));
            assert!(state.lock().unwrap().block.paused);

            // Ending the active manual break succeeds.
            assert_eq!(run(client, &["end-break", "Social"]), Ok(()));
            assert!(state.lock().unwrap().end_break_called);
            assert!(!state.lock().unwrap().block.paused);
        },
    );

    // 2. end-break when not paused fails cleanly without calling EndBreak.
    with_mock_break_daemon(
        MockState {
            block: blk.clone(),
            take_break_err: None,
            end_break_called: false,
        },
        |client, state| {
            let err = run(client, &["end-break", "Social"]).unwrap_err();
            assert_eq!(err.code, 1);
            assert!(
                err.message.unwrap().contains("not on a manual break"),
                "expected clear non-paused message"
            );
            assert!(!state.lock().unwrap().end_break_called);
        },
    );

    // 3. Daemon refusal (e.g. break cooldown or inactive block) exits with code 1.
    with_mock_break_daemon(
        MockState {
            block: blk.clone(),
            take_break_err: Some((
                Some(ErrorCode::Locked),
                "Wait 4 minutes before taking another break.".into(),
            )),
            end_break_called: false,
        },
        |client, _| {
            let err = run(client, &["break", "Social", "5"]).unwrap_err();
            assert_eq!(err.code, 1);
            assert!(
                err.message
                    .unwrap()
                    .contains("Wait 4 minutes before taking another break.")
            );
        },
    );

    // 4. Exit cooldown refusal exits with silent code 1 (message printed by report_cooldown).
    let mut exit_cd_blk = blk;
    exit_cd_blk.exit_cooldown_until = now() + 300.0;
    with_mock_break_daemon(
        MockState {
            block: exit_cd_blk,
            take_break_err: Some((
                Some(ErrorCode::Cooldown),
                "Taking a break from “Social” requires a 60-second cooldown.".into(),
            )),
            end_break_called: false,
        },
        |client, _| {
            assert_eq!(
                run(client, &["break", "Social", "5"]),
                Err(CliExit::silent(1))
            );
        },
    );
}

#[test]
fn pause_schedule_cli_parsing_and_status_display() {
    let t = 1_794_214_500.0;
    let (key, until, spec) = parse_pause_schedule(&["Work", "2h"], t).unwrap();
    assert_eq!(key, "Work");
    assert_eq!(until, t + 7200.0);
    assert_eq!(spec, "2h");

    let (key2, _until2, spec2) = parse_pause_schedule(&["Work", "2026-11-10", "09:00"], t).unwrap();
    assert_eq!(key2, "Work");
    assert_eq!(spec2, "2026-11-10 09:00");

    assert!(parse_pause_schedule(&["Work"], t).is_err());

    let mut b = sample_block("id-sched", "Work");
    b.config.schedule_enabled = true;
    b.config.schedule = vec![[540, 1020]];
    b.schedule_paused_until = t + 3600.0;
    let idle_line = format_status_line(&b, t);
    assert!(
        idle_line.contains("schedule paused until"),
        "expected paused schedule state in: {idle_line}"
    );

    b.active = true;
    b.window_end = Some(t + 1800.0);
    let active_line = format_status_line(&b, t);
    assert!(
        active_line.contains("schedule paused until"),
        "expected paused schedule note on active line: {active_line}"
    );

    assert!(USAGE.contains("pause-schedule"));
    assert!(USAGE.contains("skip-next"));
    assert!(USAGE.contains("resume-schedule"));
}

#[test]
fn freeze_schedule_subcommands_parse_and_validate() {
    assert_eq!(parse_freeze_cmd(&["show"]), Ok(FreezeCmd::Show));
    assert_eq!(parse_freeze_cmd(&["enable"]), Ok(FreezeCmd::Enable));
    assert_eq!(
        parse_freeze_cmd(&["disable"]),
        Ok(FreezeCmd::Disable { yes: false })
    );
    assert_eq!(
        parse_freeze_cmd(&["disable", "--yes"]),
        Ok(FreezeCmd::Disable { yes: true })
    );
    assert_eq!(
        parse_freeze_cmd(&["disable", "-y"]),
        Ok(FreezeCmd::Disable { yes: true })
    );
    assert_eq!(
        parse_freeze_cmd(&["clear"]),
        Ok(FreezeCmd::Clear { yes: false })
    );
    assert_eq!(
        parse_freeze_cmd(&["clear", "--yes"]),
        Ok(FreezeCmd::Clear { yes: true })
    );
    assert_eq!(
        parse_freeze_cmd(&["skip"]),
        Ok(FreezeCmd::Skip { yes: false })
    );
    assert_eq!(
        parse_freeze_cmd(&["skip", "--yes"]),
        Ok(FreezeCmd::Skip { yes: true })
    );
    assert_eq!(
        parse_freeze_cmd(&["resume"]),
        Ok(FreezeCmd::Resume { yes: false })
    );
    assert_eq!(
        parse_freeze_cmd(&["resume", "--yes"]),
        Ok(FreezeCmd::Resume { yes: true })
    );
    assert_eq!(
        parse_freeze_cmd(&["resume", "-y"]),
        Ok(FreezeCmd::Resume { yes: true })
    );
    assert_eq!(
        parse_freeze_cmd(&["--yes", "30"]),
        Ok(FreezeCmd::Now {
            target: DurationArg::Minutes(30),
            yes: true
        })
    );
    assert_eq!(
        parse_freeze_cmd(&["--yes", "--until", "23:30"]),
        Ok(FreezeCmd::Now {
            target: DurationArg::Until("23:30".into()),
            yes: true
        })
    );

    // Overnight bedtime schedule on weekdays wraps onto the next day.
    let set_cmd = parse_freeze_cmd(&["set", "--enable", "--yes", "mon-fri:23:00-07:00"]).unwrap();
    match set_cmd {
        FreezeCmd::Set {
            ranges,
            enable,
            yes,
        } => {
            assert!(enable);
            assert!(yes);
            assert!(!ranges.is_empty());
            // Mon 23:00-24:00 -> [1380, 1440], Tue 00:00-07:00 -> [1440, 1860], merged as [1380, 1860].
            assert!(ranges.contains(&[1380, 1860]), "got: {ranges:?}");
        }
        other => panic!("expected Set, got {other:?}"),
    }

    // Invalid >12h window rejected at parse time.
    assert!(parse_freeze_cmd(&["set", "mon:08:00-21:00"]).is_err());
    // Invalid <30m gap rejected at parse time.
    assert!(parse_freeze_cmd(&["set", "mon:08:00-10:00", "mon:10:15-12:00"]).is_err());
    // Missing specs rejected.
    assert!(parse_freeze_cmd(&["set"]).is_err());
    // Extra args on simple subcommands rejected.
    assert!(parse_freeze_cmd(&["skip", "extra"]).is_err());
    assert!(parse_freeze_cmd(&["resume", "extra"]).is_err());
    assert!(parse_freeze_cmd(&["disable", "extra"]).is_err());
    assert!(parse_freeze_cmd(&["clear", "extra"]).is_err());
    assert!(USAGE.contains("freeze show"));
    assert!(USAGE.contains("freeze skip [--yes]"));
    assert!(USAGE.contains("freeze resume [--yes]"));
    assert!(USAGE.contains("freeze disable [--yes]"));
    assert!(USAGE.contains("freeze clear [--yes]"));
}

#[test]
fn freeze_schedule_confirmation_helper() {
    // --yes skips prompt even without a TTY.
    let mut out = Vec::new();
    let mut input: &[u8] = b"";
    assert_eq!(
        confirm_freeze_schedule_action(
            "Skip next freeze?",
            "skip the next freeze",
            true,
            false,
            &mut input,
            &mut out,
        ),
        Ok(true)
    );
    assert!(out.is_empty());

    // Without a TTY and without --yes fails cleanly.
    let mut out = Vec::new();
    let mut input: &[u8] = b"y\n";
    let err = confirm_freeze_schedule_action(
        "Skip next freeze?",
        "skip the next freeze",
        false,
        false,
        &mut input,
        &mut out,
    )
    .unwrap_err();
    assert!(err.contains("--yes"), "unexpected error: {err}");
    assert!(
        err.contains("skip the next freeze"),
        "unexpected error: {err}"
    );

    // With a TTY, "y"/"yes" confirms and "n"/empty declines.
    for (line, expected) in [
        ("y\n", true),
        ("YES\n", true),
        ("n\n", false),
        ("\n", false),
    ] {
        let mut out = Vec::new();
        let mut input = line.as_bytes();
        assert_eq!(
            confirm_freeze_schedule_action(
                "Disable freeze schedule?",
                "disable the freeze schedule",
                false,
                true,
                &mut input,
                &mut out,
            ),
            Ok(expected)
        );
        let prompt = String::from_utf8(out).unwrap();
        assert!(prompt.contains("[y/N]"), "missing prompt: {prompt}");
    }
}

#[test]
fn status_prints_recovery_warning_above_empty_state_and_shows_corrupt_path() {
    let clean = Status::default();
    let mut clean_buf = Vec::new();
    write_status(&clean, 1_000.0, &mut clean_buf).unwrap();
    let clean_out = String::from_utf8(clean_buf).unwrap();
    assert!(!clean_out.contains("Warning:"));
    assert!(clean_out.contains("No blocks yet."));

    let recovered = Status {
        state_recovery: Some(StateRecoveryStatus {
            outcome: StateRecoveryOutcome::ResetToEmpty,
            reason: "Saved state could not be read and no usable backup was found, so DeepWork started without saved blocks.".into(),
            corrupt_path: Some("/var/lib/deepwork/state.json.corrupt".into()),
        }),
        ..Default::default()
    };
    let mut rec_buf = Vec::new();
    write_status(&recovered, 1_000.0, &mut rec_buf).unwrap();
    let rec_out = String::from_utf8(rec_buf).unwrap();
    let warn_pos = rec_out.find("Warning:").expect("expected Warning line");
    let corrupt_pos = rec_out
        .find("/var/lib/deepwork/state.json.corrupt")
        .expect("expected corrupt path");
    let empty_pos = rec_out
        .find("No blocks yet.")
        .expect("expected empty state line");
    assert!(warn_pos < corrupt_pos);
    assert!(corrupt_pos < empty_pos);
    assert!(rec_out.contains("deepworkctl dismiss-recovery"));
    assert!(USAGE.contains("dismiss-recovery"));
}

#[cfg(unix)]
#[test]
fn run_dismiss_recovery_and_status_dismiss_flag() {
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    use deepwork_core::protocol::{Request, Response, Status};

    let sock_path = std::env::temp_dir().join(format!(
        "deepworkctl-recovery-unit-{}-{:?}-{}.sock",
        std::process::id(),
        thread::current().id(),
        now().to_bits(),
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).expect("bind mock socket");
    listener.set_nonblocking(true).expect("set_nonblocking");

    let recovery = Arc::new(Mutex::new(Some(StateRecoveryStatus {
        outcome: StateRecoveryOutcome::RestoredFromBackup,
        reason: "Saved state could not be read, so DeepWork restored the previous backup.".into(),
        corrupt_path: Some("/tmp/state.json.corrupt".into()),
    })));
    let recovery_bg = recovery.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let req: Request = serde_json::from_str(&line).unwrap();
                        let resp = match req {
                            Request::Status { .. } => Response::ok(Status {
                                version: "test".into(),
                                now: 1_000.0,
                                state_recovery: recovery_bg.lock().unwrap().clone(),
                                ..Default::default()
                            }),
                            Request::DismissStateRecovery => {
                                *recovery_bg.lock().unwrap() = None;
                                Response::ok(())
                            }
                            _ => Response::err("unexpected request"),
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        let _ = stream.write_all(&out);
                        line.clear();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let client = Client::new(sock_path.to_string_lossy().into_owned());
    assert!(client.status().unwrap().state_recovery.is_some());
    assert_eq!(run(&client, &["dismiss-recovery"]), Ok(()));
    assert!(client.status().unwrap().state_recovery.is_none());

    // Re-arm and verify `status --dismiss-recovery` clears it too.
    *recovery.lock().unwrap() = Some(StateRecoveryStatus {
        outcome: StateRecoveryOutcome::ResetToEmpty,
        reason: "Saved state was missing and its backup could not be read.".into(),
        corrupt_path: None,
    });
    assert_eq!(run(&client, &["status", "--dismiss-recovery"]), Ok(()));
    assert!(client.status().unwrap().state_recovery.is_none());

    drop(client);
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    let _ = std::fs::remove_file(&sock_path);
}

#[test]
fn add_accepts_custom_list_reference() {
    let cfg = parse_add("Focus", &["list:custom:abc123"]).unwrap();
    assert_eq!(cfg.lists, ["custom:abc123"]);
    let cfg2 = parse_add("Focus2", &["@custom:abc123"]).unwrap();
    assert_eq!(cfg2.lists, ["custom:abc123"]);
    assert!(parse_add("Bad", &["list:custom:"]).is_err());
}

#[test]
fn parse_list_subcommands_cover_create_edit_delete_refresh() {
    use crate::custom_lists::{ListCmd, parse_list_cmd};

    assert!(matches!(
        parse_list_cmd(&[
            "create",
            "Distractions",
            "reddit.com",
            "--url",
            "https://example.com/list.txt",
        ]),
        Ok(ListCmd::Create {
            name,
            domains,
            file: None,
            url: Some(url),
        }) if name == "Distractions"
            && domains == vec!["reddit.com"]
            && url == "https://example.com/list.txt"
    ));

    assert!(matches!(
        parse_list_cmd(&[
            "edit",
            "Distractions",
            "--name",
            "News",
            "--add",
            "lobste.rs",
            "--remove",
            "reddit.com",
            "--clear-url",
        ]),
        Ok(ListCmd::Edit {
            key,
            name: Some(name),
            add,
            remove,
            clear_url: true,
            url: None,
            file: None,
            merge_only: false,
        }) if key == "Distractions"
            && name == "News"
            && add == vec!["lobste.rs"]
            && remove == vec!["reddit.com"]
    ));

    assert!(matches!(
        parse_list_cmd(&["delete", "custom:abc123"]),
        Ok(ListCmd::Delete { key }) if key == "custom:abc123"
    ));

    assert!(matches!(
        parse_list_cmd(&["refresh", "Distractions", "--merge"]),
        Ok(ListCmd::Refresh {
            key,
            merge_only: true,
            url: None,
        }) if key == "Distractions"
    ));

    assert!(matches!(parse_list_cmd(&[]), Ok(ListCmd::Show)));
    assert!(parse_list_cmd(&["create"]).is_err());
    assert!(parse_list_cmd(&["edit", "x", "--url", "https://a.com", "--clear-url"]).is_err());
}

#[cfg(unix)]
#[test]
fn custom_list_cli_round_trip_with_mock_daemon() {
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use deepwork_core::model::CustomList;
    use deepwork_core::protocol::{Request, Response, Status};

    let sock_path = std::env::temp_dir().join(format!(
        "deepworkctl-custom-list-{}-{:?}-{}.sock",
        std::process::id(),
        thread::current().id(),
        now().to_bits(),
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).expect("bind mock socket");
    listener.set_nonblocking(true).expect("set_nonblocking");

    let lists: Arc<Mutex<Vec<CustomList>>> = Arc::new(Mutex::new(Vec::new()));
    let lists_bg = lists.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let req: Request = serde_json::from_str(&line).unwrap();
                        let resp = match req {
                            Request::Status { .. } => Response::ok(Status {
                                version: "test".into(),
                                now: 1_000.0,
                                custom_lists: lists_bg.lock().unwrap().clone(),
                                ..Default::default()
                            }),
                            Request::CreateCustomList { mut list } => {
                                if list.id.is_empty() {
                                    list.id = "custom:test1".into();
                                }
                                let id = list.id.clone();
                                lists_bg.lock().unwrap().push(list);
                                Response::ok(id)
                            }
                            Request::UpdateCustomList { id, list, .. } => {
                                let mut guard = lists_bg.lock().unwrap();
                                if let Some(slot) = guard.iter_mut().find(|l| l.id == id) {
                                    *slot = list;
                                    Response::ok(())
                                } else {
                                    Response::err("not found")
                                }
                            }
                            Request::DeleteCustomList { id } => {
                                lists_bg.lock().unwrap().retain(|l| l.id != id);
                                Response::ok(())
                            }
                            _ => Response::err("unexpected request"),
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        let _ = stream.write_all(&out);
                        line.clear();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let client = Client::new(sock_path.to_string_lossy().into_owned());
    assert_eq!(
        run(&client, &["list", "create", "News", "news.ycombinator.com"]),
        Ok(())
    );
    assert_eq!(lists.lock().unwrap().len(), 1);
    assert_eq!(
        lists.lock().unwrap()[0].websites,
        vec!["news.ycombinator.com"]
    );

    assert_eq!(
        run(&client, &["list", "edit", "News", "--add", "lobste.rs"]),
        Ok(())
    );
    assert_eq!(
        lists.lock().unwrap()[0].websites,
        vec!["news.ycombinator.com", "lobste.rs"]
    );

    assert_eq!(run(&client, &["lists"]), Ok(()));
    assert_eq!(run(&client, &["list", "delete", "News"]), Ok(()));
    assert!(lists.lock().unwrap().is_empty());

    drop(client);
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    let _ = std::fs::remove_file(&sock_path);
}

#[test]
fn commitment_locked_status_formatting_and_locked_exit() {
    let now = 1_700_000_000.0;
    let mut b = sample_block("b1", "Deep");
    b.config.lock = LockKind::Strict;
    b.locked = true;
    b.settings_locked = true;
    b.commitment_locked = true;
    b.lock_reason = Some(LockKind::Strict);
    b.next_sched_start = Some(now + 240.0);

    let line = format_status_line(&b, now);
    assert!(line.contains("🔒"), "{line}");
    assert!(line.contains("starts in 4 min (committed)"), "{line}");
    assert!(line.contains("(lock: strict)"), "{line}");

    let status = Status {
        version: "test".into(),
        blocks: vec![b],
        ..Default::default()
    };
    assert_eq!(locked_exit_code(Ok(status), now), 0);
}

#[cfg(unix)]
#[test]
fn pause_schedule_and_skip_next_handle_commitment_locked_refusal() {
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    use deepwork_core::protocol::{Request, Response, Status};

    let sock_path = std::env::temp_dir().join(format!(
        "deepworkctl-commit-lock-test-{}-{:?}.sock",
        std::process::id(),
        thread::current().id()
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        let mut blk = sample_block("b1", "Deep");
        blk.config.lock = LockKind::Strict;
        blk.locked = true;
        blk.settings_locked = true;
        blk.commitment_locked = true;
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let req: Request = serde_json::from_str(&line).unwrap();
                        let resp = match req {
                            Request::Status { .. } => Response::ok(Status {
                                version: "test".into(),
                                blocks: vec![blk.clone()],
                                ..Default::default()
                            }),
                            Request::PauseSchedule { .. } | Request::SkipNextSchedule { .. } => {
                                Response::refusal(
                                    ErrorCode::Locked,
                                    "“Deep” starts in 3 minutes and is committed.",
                                )
                            }
                            _ => Response::err("unexpected request"),
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        let _ = stream.write_all(&out);
                        line.clear();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let client = Client::new(sock_path.to_string_lossy().into_owned());
    assert_eq!(
        run(&client, &["skip-next", "Deep"]),
        Err(CliExit::silent(1))
    );
    assert_eq!(
        run(&client, &["pause-schedule", "Deep", "2h"]),
        Err(CliExit::silent(1))
    );

    drop(client);
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    let _ = std::fs::remove_file(&sock_path);
}

#[test]
fn start_at_and_cancel_scheduled_cli_parsing_and_formatting() {
    use deepwork_core::model::fixed_zone;

    assert_eq!(
        parse_start(&["Focus", "--at", "2026-12-22T09:00", "120"]).unwrap(),
        StartArgs {
            key: "Focus",
            at: Some("2026-12-22T09:00".into()),
            target: DurationArg::Minutes(120),
            yes: false,
        }
    );
    assert_eq!(
        parse_start(&["Focus", "--at=14:00", "--until", "15:30", "--yes"]).unwrap(),
        StartArgs {
            key: "Focus",
            at: Some("14:00".into()),
            target: DurationArg::Until("15:30".into()),
            yes: true,
        }
    );
    assert_eq!(
        parse_start(&["Focus", "--at"]).unwrap_err(),
        "--at requires a time (HH:MM or YYYY-MM-DDTHH:MM)"
    );
    assert_eq!(
        parse_start(&["Focus", "--at="]).unwrap_err(),
        "--at requires a time (HH:MM or YYYY-MM-DDTHH:MM)"
    );
    assert_eq!(
        parse_start(&["Focus", "--at", "14:00", "--at=15:00", "60"]).unwrap_err(),
        "usage: deepworkctl start <block> [--at <HH:MM|YYYY-MM-DDTHH:MM>] (<min> | --until <HH:MM|YYYY-MM-DDTHH:MM>) [--yes]"
    );

    let zone = fixed_zone(0);
    // 2026-06-15 14:00:00 UTC
    let now_ts = 1_781_532_000.0;
    let (s, e) =
        resolve_scheduled_window("15:00", &DurationArg::Minutes(90), now_ts, &zone).unwrap();
    assert_eq!(s, now_ts + 3600.0);
    assert_eq!(e, s + 5400.0);

    // --at with ISO date + --until HH:MM resolves --until relative to start_ts.
    let (s2, e2) = resolve_scheduled_window(
        "2026-06-16T09:00",
        &DurationArg::Until("11:00".into()),
        now_ts,
        &zone,
    )
    .unwrap();
    assert_eq!(e2 - s2, 7200.0);

    // Past explicit --at is rejected.
    assert!(
        resolve_scheduled_window("2026-06-15T13:00", &DurationArg::Minutes(30), now_ts, &zone)
            .is_err()
    );

    // cancel-scheduled parsing.
    assert_eq!(
        parse_cancel_scheduled(&["Focus"]).unwrap(),
        CancelScheduledArgs {
            key: "Focus",
            at: None,
            yes: false,
        }
    );
    assert_eq!(
        parse_cancel_scheduled(&["Focus", "--yes"]).unwrap(),
        CancelScheduledArgs {
            key: "Focus",
            at: None,
            yes: true,
        }
    );
    assert_eq!(
        parse_cancel_scheduled(&["-y", "Focus"]).unwrap(),
        CancelScheduledArgs {
            key: "Focus",
            at: None,
            yes: true,
        }
    );
    assert_eq!(
        parse_cancel_scheduled(&["Focus", "--at", "14:00"]).unwrap(),
        CancelScheduledArgs {
            key: "Focus",
            at: Some("14:00".into()),
            yes: false,
        }
    );
    assert_eq!(
        parse_cancel_scheduled(&["Focus", "--at=14:00", "-y"]).unwrap(),
        CancelScheduledArgs {
            key: "Focus",
            at: Some("14:00".into()),
            yes: true,
        }
    );
    assert_eq!(
        parse_cancel_scheduled(&["-y", "--yes", "Focus"]).unwrap(),
        CancelScheduledArgs {
            key: "Focus",
            at: None,
            yes: true,
        }
    );
    assert_eq!(
        parse_cancel_scheduled(&["Focus", "--at"]).unwrap_err(),
        "--at requires a time (HH:MM or YYYY-MM-DDTHH:MM)"
    );
    assert_eq!(
        parse_cancel_scheduled(&["Focus", "--at="]).unwrap_err(),
        "--at requires a time (HH:MM or YYYY-MM-DDTHH:MM)"
    );
    assert_eq!(
        parse_cancel_scheduled(&["Focus", "--at", "14:00", "--at=15:00"]).unwrap_err(),
        "usage: deepworkctl cancel-scheduled <block> [--at <HH:MM|YYYY-MM-DDTHH:MM>] [--yes]"
    );
    assert_eq!(
        parse_cancel_scheduled(&["Focus", "--force"]).unwrap_err(),
        "unknown flag “--force” (expected --at or --yes)"
    );
    assert_eq!(
        parse_cancel_scheduled(&["Focus", "--until", "15:00"]).unwrap_err(),
        "unknown flag “--until” (expected --at or --yes)"
    );
    assert!(parse_cancel_scheduled(&["--yes"]).is_err());
    assert!(parse_cancel_scheduled(&[]).is_err());
    assert!(USAGE.contains("cancel-scheduled <block> [--at <HH:MM|YYYY-MM-DDTHH:MM>] [--yes]"));

    // cancel-scheduled confirmation prompt handling.
    let mut out = Vec::new();
    let mut input: &[u8] = b"";
    assert_eq!(
        confirm_cancel_scheduled("Focus", s, true, false, &mut input, &mut out),
        Ok(true)
    );
    assert!(out.is_empty());

    let mut out = Vec::new();
    let mut input: &[u8] = b"y\n";
    let err = confirm_cancel_scheduled("Focus", s, false, false, &mut input, &mut out).unwrap_err();
    assert!(err.contains("--yes"), "unexpected error: {err}");

    let mut out = Vec::new();
    let mut input: &[u8] = b"yes\n";
    assert_eq!(
        confirm_cancel_scheduled("Focus", s, false, true, &mut input, &mut out),
        Ok(true)
    );
    let prompt = String::from_utf8(out).unwrap();
    assert!(prompt.contains("Focus"), "prompt missing block: {prompt}");
    assert!(
        prompt.contains(&deepwork_core::format_time(s)),
        "prompt missing time: {prompt}"
    );

    let mut out = Vec::new();
    let mut input: &[u8] = b"n\n";
    assert_eq!(
        confirm_cancel_scheduled("Focus", s, false, true, &mut input, &mut out),
        Ok(false)
    );

    // cancel-scheduled cooldown retry command formatting.
    assert_eq!(
        format_cancel_scheduled_retry_args("Focus", None, false),
        "Focus"
    );
    assert_eq!(
        format_cancel_scheduled_retry_args("Focus", Some("14:00"), false),
        "Focus --at 14:00"
    );
    assert_eq!(
        format_cancel_scheduled_retry_args("Focus", Some("14:00"), true),
        "Focus --at 14:00 --yes"
    );
    assert_eq!(
        format_cancel_scheduled_retry_args("Focus", None, true),
        "Focus --yes"
    );

    // Strict schedule confirmation prompt.
    let strict_block = BlockStatus {
        id: "b1".into(),
        config: BlockConfig {
            name: "StrictWork".into(),
            lock: LockKind::Strict,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = Vec::new();
    let mut yes = std::io::Cursor::new(b"y\n");
    assert!(confirm_strict_schedule(&strict_block, s, e, &mut yes, &mut out).unwrap());
    let prompt = String::from_utf8(out).unwrap();
    assert!(prompt.contains("Scheduling"));
    assert!(prompt.contains("StrictWork"));

    // Status formatting displays upcoming one-off sessions.
    let mut b = sample_block("b1", "Work");
    b.upcoming_sessions = vec![[s, e]];
    let line = format_status_line(&b, now_ts);
    assert!(
        line.contains("scheduled:"),
        "expected upcoming session in status line: {line}"
    );
}

#[test]
fn status_and_events_argument_parsing() {
    assert_eq!(
        parse_status_args(&[]),
        Ok(StatusArgs {
            json: false,
            dismiss_recovery: false,
        })
    );
    assert_eq!(
        parse_status_args(&["--json"]),
        Ok(StatusArgs {
            json: true,
            dismiss_recovery: false,
        })
    );
    assert_eq!(
        parse_status_args(&["--dismiss-recovery", "--json"]),
        Ok(StatusArgs {
            json: true,
            dismiss_recovery: true,
        })
    );
    assert!(parse_status_args(&["--bogus"]).is_err());

    assert_eq!(
        parse_events_args(&[]),
        Ok(EventsArgs {
            json: false,
            since: None,
            follow: false,
        })
    );
    assert_eq!(
        parse_events_args(&["--json", "--since", "42", "--follow"]),
        Ok(EventsArgs {
            json: true,
            since: Some(42),
            follow: true,
        })
    );
    assert_eq!(
        parse_events_args(&["--since=0", "-f"]),
        Ok(EventsArgs {
            json: false,
            since: Some(0),
            follow: true,
        })
    );
    assert!(parse_events_args(&["--since"]).is_err());
    assert!(parse_events_args(&["--since", "not-a-number"]).is_err());
    assert!(parse_events_args(&["--since=abc"]).is_err());
    assert!(parse_events_args(&["--unknown"]).is_err());
    assert!(USAGE.contains("status [--json] [--dismiss-recovery]"));
    assert!(USAGE.contains("events [--json] [--since <seq>] [--follow]"));
}

#[test]
fn status_json_and_events_formatting() {
    use deepwork_core::protocol::Event;

    let status = Status {
        version: "0.4.0".into(),
        now: 1_800_000_000.0,
        blocks: vec![sample_block("b1", "Deep Work")],
        ..Default::default()
    };
    let mut buf = Vec::new();
    write_status_json(&status, &mut buf).unwrap();
    let parsed: Status = serde_json::from_slice(&buf).unwrap();
    assert_eq!(parsed.version, "0.4.0");
    assert_eq!(parsed.blocks.len(), 1);
    assert_eq!(parsed.blocks[0].id, "b1");
    assert_eq!(parsed.blocks[0].config.name, "Deep Work");

    let ev = Event {
        seq: 12,
        ts: 1_800_000_123.0,
        kind: "block_started".into(),
        title: "Deep Work is on".into(),
        body: "Time to focus.".into(),
        block_id: Some("b1".into()),
        block_name: Some("Deep Work".into()),
    };
    let mut json_buf = Vec::new();
    write_event(&ev, true, &mut json_buf).unwrap();
    let json_str = String::from_utf8(json_buf).unwrap();
    assert_eq!(json_str.lines().count(), 1);
    let parsed_ev: Event = serde_json::from_str(json_str.trim()).unwrap();
    assert_eq!(parsed_ev, ev);

    let mut text_buf = Vec::new();
    write_event(&ev, false, &mut text_buf).unwrap();
    let text_str = String::from_utf8(text_buf).unwrap();
    assert!(text_str.contains("#12"));
    assert!(text_str.contains("block_started"));
    assert!(text_str.contains("Deep Work (b1)"));
}

#[cfg(unix)]
#[test]
fn events_follow_skips_history_and_reconnects_after_daemon_restart() {
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::thread;

    use deepwork_core::protocol::{Event, Request, Response};

    let sock_path = std::env::temp_dir().join(format!(
        "deepworkctl-events-follow-test-{}-{:?}.sock",
        std::process::id(),
        thread::current().id()
    ));
    let _ = std::fs::remove_file(&sock_path);

    let shared_events: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(vec![Event {
        seq: 10,
        ts: 1_800_000_000.0,
        kind: "block_started".into(),
        title: "Old is on".into(),
        body: "Historical".into(),
        block_id: Some("old".into()),
        block_name: Some("Old".into()),
    }]));

    let phase = Arc::new(AtomicUsize::new(0));
    let stop_server = Arc::new(AtomicBool::new(false));
    let stop_client = Arc::new(AtomicBool::new(false));

    let sock_server = sock_path.clone();
    let events_server = Arc::clone(&shared_events);
    let phase_server = Arc::clone(&phase);
    let stop_server_bg = Arc::clone(&stop_server);
    let stop_client_bg = Arc::clone(&stop_client);

    let server = thread::spawn(move || {
        let mut listener = Some(UnixListener::bind(&sock_server).unwrap());
        listener.as_ref().unwrap().set_nonblocking(true).unwrap();
        let mut polls = 0usize;

        while !stop_server_bg.load(Ordering::Relaxed) {
            if let Some(ref l) = listener {
                match l.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) > 0 {
                            let req: Request = serde_json::from_str(&line).unwrap();
                            let resp = match req {
                                Request::Events { since } => {
                                    let list: Vec<Event> = events_server
                                        .lock()
                                        .unwrap()
                                        .iter()
                                        .filter(|e| e.seq > since)
                                        .cloned()
                                        .collect();
                                    Response::ok(list)
                                }
                                _ => Response::err("unexpected"),
                            };
                            let mut out = serde_json::to_vec(&resp).unwrap();
                            out.push(b'\n');
                            let _ = stream.write_all(&out);
                        }
                        polls += 1;
                        match polls {
                            1 => {
                                // After initial baseline poll, push a live event seq 11.
                                events_server.lock().unwrap().push(Event {
                                    seq: 11,
                                    ts: 1_800_000_010.0,
                                    kind: "block_started".into(),
                                    title: "Live is on".into(),
                                    body: "Time to focus.".into(),
                                    block_id: Some("b-live".into()),
                                    block_name: Some("Live".into()),
                                });
                            }
                            2 => {
                                // Simulate daemon shutdown & restart with seq reset to 1.
                                drop(listener.take());
                                let _ = std::fs::remove_file(&sock_server);
                                phase_server.store(1, Ordering::SeqCst);
                                thread::sleep(Duration::from_millis(40));
                                *events_server.lock().unwrap() = vec![Event {
                                    seq: 1,
                                    ts: 1_800_000_050.0,
                                    kind: "block_ended".into(),
                                    title: "Restarted is off".into(),
                                    body: "Distractions are unblocked.".into(),
                                    block_id: Some("b-restart".into()),
                                    block_name: Some("Restarted".into()),
                                }];
                                let rebound = UnixListener::bind(&sock_server).unwrap();
                                rebound.set_nonblocking(true).unwrap();
                                listener = Some(rebound);
                            }
                            3 => {
                                stop_client_bg.store(true, Ordering::SeqCst);
                            }
                            _ => {}
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    });

    let client = Client::new(sock_path.to_string_lossy().into_owned());
    let mut output = Vec::new();
    let res = run_events(
        &client,
        EventsArgs {
            json: true,
            since: None,
            follow: true,
        },
        &mut output,
        Duration::from_millis(10),
        Some(&stop_client),
    );
    assert_eq!(res, Ok(()));

    stop_server.store(true, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_file(&sock_path);

    let text = String::from_utf8(output).unwrap();
    let streamed: Vec<Event> = text
        .lines()
        .map(|l| serde_json::from_str::<Event>(l).unwrap())
        .collect();
    assert_eq!(
        streamed.len(),
        2,
        "expected 2 live events, got: {streamed:?}"
    );
    assert_eq!(streamed[0].seq, 11);
    assert_eq!(streamed[0].block_id.as_deref(), Some("b-live"));
    assert_eq!(streamed[1].seq, 1);
    assert_eq!(streamed[1].kind, "block_ended");
    assert_eq!(streamed[1].block_id.as_deref(), Some("b-restart"));
}

#[test]
fn diagnostics_usage_and_offline_output() {
    assert!(USAGE.contains("diagnostics"));
    assert!(USAGE.contains("doctor"));

    let missing_path = std::env::temp_dir().join(format!(
        "deepworkctl-diag-missing-{}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&missing_path);
    let client = Client::new(missing_path.to_string_lossy().into_owned());

    let mut out = Vec::new();
    let res = write_diagnostics(&client, || "stub log line".to_string(), &mut out);
    assert_eq!(res, Ok(()));

    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("DeepWork diagnostics"));
    assert!(text.contains(&format!("OS: {}", std::env::consts::OS)));
    assert!(text.contains(&format!("App version: {}", deepwork_core::VERSION)));
    assert!(text.contains("Service version: unavailable"));
    assert!(text.contains("Connection error:"));
    assert!(text.contains("Recent service logs:\nstub log line"));

    // Empty log collector output falls back to platform hint.
    let mut out_fallback = Vec::new();
    let res = write_diagnostics(&client, String::new, &mut out_fallback);
    assert_eq!(res, Ok(()));
    let fallback_text = String::from_utf8(out_fallback).unwrap();
    assert!(fallback_text.contains(deepwork_core::diagnostics::platform_log_hint()));
}

#[cfg(unix)]
#[test]
fn diagnostics_online_includes_status_logs_and_excludes_blocks() {
    use deepwork_core::protocol::{Capabilities, Request, Response};
    use std::io::Write as _;
    use std::os::unix::net::UnixListener;
    use std::thread;

    let sock_path = std::env::temp_dir().join(format!(
        "deepworkctl-diag-online-{}-{}.sock",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();

    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut reader = io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let req: Request = serde_json::from_str(&line).unwrap();
            let resp = match req {
                Request::Status { .. } => {
                    let mut block = sample_block("blk-private", "Secret Block Name");
                    block.config.websites = vec!["private-site.example".into()];
                    let status = Status {
                        version: "0.4.2".into(),
                        capabilities: Capabilities::all("Linux"),
                        blocks: vec![block],
                        ..Default::default()
                    };
                    Response::ok(serde_json::to_value(status).unwrap())
                }
                _ => Response::err("unexpected"),
            };
            let mut out = serde_json::to_vec(&resp).unwrap();
            out.push(b'\n');
            let _ = stream.write_all(&out);
        }
    });

    let client = Client::new(sock_path.to_string_lossy().into_owned());
    let mut out = Vec::new();
    let res = write_diagnostics(&client, || "daemon started ok".to_string(), &mut out);
    assert_eq!(res, Ok(()));
    let _ = server.join();
    let _ = std::fs::remove_file(&sock_path);

    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("OS: Linux"));
    assert!(text.contains("Service version: 0.4.2"));
    assert!(!text.contains("Connection error:"));
    assert!(text.contains("Recent service logs:\ndaemon started ok"));
    assert!(!text.contains("Secret Block Name"));
    assert!(!text.contains("private-site.example"));
    assert!(!text.contains("blk-private"));
}

#[test]
fn format_list_cooldown_lines_includes_countdown_and_merge_tip() {
    use crate::custom_lists::format_list_cooldown_lines;
    use deepwork_core::model::ExitCooldownAction;

    let mut b1 = sample_block("blk-1", "Focus A");
    b1.config.lists = vec!["custom:news".into()];
    b1.exit_cooldown_until = 1_060.0;
    b1.exit_cooldown_action = Some(ExitCooldownAction::Update);

    let mut b2 = sample_block("blk-2", "Focus B");
    b2.config.lists = vec!["custom:news".into()];
    b2.exit_cooldown_until = 1_090.0;
    b2.exit_cooldown_action = Some(ExitCooldownAction::Update);

    let edit_lines = format_list_cooldown_lines(
        &[b1.clone(), b2.clone()],
        "custom:news",
        "deepworkctl list edit News ...",
        "Weakening “Focus A” requires a 60-second cooldown.",
        true,
        1_000.0,
    );
    assert_eq!(edit_lines.len(), 3);
    assert!(edit_lines[0].contains("Weakening “Focus A”"));
    assert!(edit_lines[1].contains("Exit ready at"));
    assert!(edit_lines[1].contains("Run `deepworkctl list edit News ...` again then to confirm."));
    assert!(edit_lines[2].contains("--merge"));

    let delete_lines = format_list_cooldown_lines(
        &[b1, b2],
        "custom:news",
        "deepworkctl list delete News",
        "Weakening “Focus A” requires a 60-second cooldown.",
        false,
        1_000.0,
    );
    assert_eq!(delete_lines.len(), 2);
    assert!(delete_lines[1].contains("Run `deepworkctl list delete News` again then to confirm."));
}

#[cfg(unix)]
#[test]
fn custom_list_commands_handle_cooldown_refusal() {
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use crate::custom_lists::submit_list_refresh;
    use deepwork_core::model::{CustomList, ExitCooldownAction};
    use deepwork_core::protocol::{Request, Response, Status};

    let sock_path = std::env::temp_dir().join(format!(
        "deepworkctl-list-cooldown-{}-{:?}-{}.sock",
        std::process::id(),
        thread::current().id(),
        now().to_bits(),
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).expect("bind mock socket");
    listener.set_nonblocking(true).expect("set_nonblocking");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let req: Request = serde_json::from_str(&line).unwrap();
                        let resp = match req {
                            Request::Status { .. } => {
                                let mut blk = sample_block("blk-1", "Focus");
                                blk.active = true;
                                blk.config.lists = vec!["custom:news".into()];
                                blk.exit_cooldown_until = now() + 60.0;
                                blk.exit_cooldown_action = Some(ExitCooldownAction::Update);
                                Response::ok(Status {
                                    version: "test".into(),
                                    now: now(),
                                    blocks: vec![blk],
                                    custom_lists: vec![CustomList {
                                        id: "custom:news".into(),
                                        name: "News".into(),
                                        websites: vec![
                                            "news.ycombinator.com".into(),
                                            "lobste.rs".into(),
                                        ],
                                        source_url: Some("https://example.com/news.txt".into()),
                                        last_refreshed: None,
                                    }],
                                    ..Default::default()
                                })
                            }
                            Request::UpdateCustomList { .. } | Request::DeleteCustomList { .. } => {
                                Response::refusal(
                                    ErrorCode::Cooldown,
                                    "Weakening “Focus” requires a 60-second cooldown.",
                                )
                            }
                            _ => Response::err("unexpected request"),
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        let _ = stream.write_all(&out);
                        line.clear();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let client = Client::new(sock_path.to_string_lossy().into_owned());

    // `list edit` handles ErrorCode::Cooldown via silent exit 1 (after printing cooldown report).
    assert_eq!(
        run(&client, &["list", "edit", "News", "--remove", "lobste.rs"]),
        Err(CliExit::silent(1))
    );

    // `list delete` handles ErrorCode::Cooldown via silent exit 1.
    assert_eq!(
        run(&client, &["list", "delete", "News"]),
        Err(CliExit::silent(1))
    );

    // `list refresh` submission handles ErrorCode::Cooldown via silent exit 1.
    let existing = CustomList {
        id: "custom:news".into(),
        name: "News".into(),
        websites: vec!["news.ycombinator.com".into(), "lobste.rs".into()],
        source_url: Some("https://example.com/news.txt".into()),
        last_refreshed: None,
    };
    let updated = CustomList {
        websites: vec!["news.ycombinator.com".into()],
        ..existing.clone()
    };
    assert_eq!(
        submit_list_refresh(
            &client,
            "News",
            &existing,
            updated,
            "https://example.com/news.txt",
            1,
            0,
            false,
        ),
        Err(CliExit::silent(1))
    );

    drop(client);
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    let _ = std::fs::remove_file(&sock_path);
}

#[test]
fn write_status_prints_browser_policy_and_net_error_warnings_and_omits_when_clean() {
    use deepwork_core::protocol::{BrowserPolicyStatus, NetStatus};

    // Clean status omits any warning lines.
    let clean = Status::default();
    let mut clean_buf = Vec::new();
    write_status(&clean, 1_000.0, &mut clean_buf).unwrap();
    let clean_out = String::from_utf8(clean_buf).unwrap();
    assert!(!clean_out.contains("Warning:"));

    // Active browser policy warnings and net.error all appear above blocks.
    let warned = Status {
        browser_policies: BrowserPolicyStatus {
            error: Some("permission denied".into()),
            firefox_skipped_non_admin: true,
            firefox_restart_required: true,
            chromium_blocked_truncated: 3,
            chromium_allowed_truncated: 1,
            firefox_blocked_truncated: 2,
            firefox_allowed_truncated: 0,
            firefox_exceptions_suppressed: 1,
            ..Default::default()
        },
        net: NetStatus {
            error: Some("nftables failed".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buf = Vec::new();
    write_status(&warned, 1_000.0, &mut buf).unwrap();
    let out = String::from_utf8(buf).unwrap();
    assert!(out.contains("Warning: Browser policy update failed: permission denied"));
    assert!(out.contains("Warning: Firefox was skipped"));
    assert!(out.contains("Warning: Restart Firefox to apply the updated website block."));
    assert!(out.contains(
        "Warning: Chromium domain limit reached (3 blocked domains and 1 allowed domain"
    ));
    assert!(out.contains("Warning: Firefox domain limit reached (2 blocked domains"));
    assert!(out.contains("Warning: Stricter Firefox rules active (1 exception was suppressed"));
    assert!(out.contains("Warning: Website protection error: nftables failed"));
    let warn_pos = out.find("Warning:").unwrap();
    let empty_pos = out.find("No blocks yet.").unwrap();
    assert!(warn_pos < empty_pos);
}

#[cfg(unix)]
#[test]
fn cmd_start_prints_active_browser_policy_and_net_warnings() {
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    use deepwork_core::protocol::{BrowserPolicyStatus, NetStatus, Request, Response, Status};

    let sock_path = std::env::temp_dir().join(format!(
        "deepworkctl-start-warn-{}-{:?}-{}.sock",
        std::process::id(),
        thread::current().id(),
        now().to_bits(),
    ));
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).expect("bind mock socket");
    listener.set_nonblocking(true).expect("set_nonblocking");

    let started = Arc::new(AtomicBool::new(false));
    let started_bg = Arc::clone(&started);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    while !stop_bg.load(Ordering::Relaxed) {
                        match reader.read_line(&mut line) {
                            Ok(0) => break,
                            Ok(_) => {}
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                                ) =>
                            {
                                continue;
                            }
                            Err(_) => break,
                        }
                        let req: Request = serde_json::from_str(&line).unwrap();
                        let resp = match req {
                            Request::Status { .. } => {
                                let is_started = started_bg.load(Ordering::SeqCst);
                                let mut blk = BlockStatus {
                                    id: "blk-1".into(),
                                    config: BlockConfig {
                                        name: "Focus".into(),
                                        websites: vec!["example.com".into()],
                                        lock: LockKind::None,
                                        ..Default::default()
                                    },
                                    active: is_started,
                                    enforcing: is_started,
                                    ..Default::default()
                                };
                                if is_started {
                                    blk.session_until = 2_800.0;
                                }
                                let status = Status {
                                    now: 1_000.0,
                                    blocks: vec![blk],
                                    browser_policies: if is_started {
                                        BrowserPolicyStatus {
                                            firefox_restart_required: true,
                                            ..Default::default()
                                        }
                                    } else {
                                        Default::default()
                                    },
                                    net: if is_started {
                                        NetStatus {
                                            error: Some("firewall down".into()),
                                            ..Default::default()
                                        }
                                    } else {
                                        Default::default()
                                    },
                                    ..Default::default()
                                };
                                Response::ok(status)
                            }
                            Request::StartBlock { .. } => {
                                started_bg.store(true, Ordering::SeqCst);
                                Response::ok(())
                            }
                            _ => Response::err("unexpected request"),
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        let _ = stream.write_all(&out);
                        line.clear();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let client = Client::new(sock_path.to_string_lossy().into_owned());
    let mut out = Vec::new();
    crate::commands::cmd_start_to(&client, &["Focus", "30"], &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("Started “Focus”"),
        "unexpected output: {text}"
    );
    assert!(
        text.contains("Warning: Restart Firefox to apply the updated website block."),
        "missing Firefox restart warning: {text}"
    );
    assert!(
        text.contains("Warning: Website protection error: firewall down"),
        "missing net error warning: {text}"
    );

    drop(client);
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    let _ = std::fs::remove_file(&sock_path);
}

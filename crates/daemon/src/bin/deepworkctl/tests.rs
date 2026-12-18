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

    assert_eq!(parse_start(&["Focus", "60"]).unwrap(), ("Focus", 60, false));
    assert_eq!(
        parse_start(&["Focus", "60", "--yes"]).unwrap(),
        ("Focus", 60, true)
    );
    assert_eq!(
        parse_start(&["-y", "Focus", "45"]).unwrap(),
        ("Focus", 45, true)
    );
    assert!(parse_start(&["Focus"]).is_err());
    assert!(parse_start(&["Focus", "abc"]).is_err());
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

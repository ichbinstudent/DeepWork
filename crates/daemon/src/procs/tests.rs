use super::*;

#[test]
fn rule_matching() {
    let p = Proc {
        pid: 42,
        comm: "Discord".into(),
        exe: "/opt/discord/Discord".into(),
        argv0: "/opt/discord/Discord".into(),
        app_id: Some("com.discordapp.Discord".into()),
        ..Default::default()
    };
    assert!(matches("discord", &p));
    assert!(matches("com.discordapp.discord", &p));
    assert!(matches("/opt/discord/Discord", &p));
    assert!(!matches("disc", &p));
    let java = Proc {
        comm: "java".into(),
        cmdline: "/usr/bin/java -Xmx4G -cp a.jar net.minecraft.client.main.Main --username x"
            .into(),
        ..Default::default()
    };
    assert!(matches("cmd:net.minecraft.client.main.Main", &java));
    assert!(matches("cmd:NET.MINECRAFT.client", &java));
    assert!(!matches("cmd:net.fabricmc.loader", &java));
    assert!(!matches("java.minecraft", &java));
    let long = Proc {
        comm: "steamwebhelper_".into(),
        ..Default::default()
    };
    assert!(matches("steamwebhelper_long", &long));
    let win = Proc {
        comm: "Discord.exe".into(),
        exe: r"C:\Users\a\AppData\Local\Discord\app-1.0\Discord.exe".into(),
        ..Default::default()
    };
    assert!(matches("discord", &win));
    assert!(matches(
        r"C:\Users\a\AppData\Local\Discord\app-1.0\Discord.exe",
        &win
    ));
    assert!(matches(
        r"c:\users\A\appdata\local\discord\app-1.0\discord.exe",
        &win
    ));
    assert!(!matches("discord.ex", &win));
}

/// A fake process table that records what was closed.
struct Fake(
    Vec<Proc>,
    std::sync::Arc<std::sync::Mutex<Vec<(u32, bool)>>>,
);
impl ProcessTable for Fake {
    fn list(&self) -> Vec<Proc> {
        self.0.clone()
    }
    fn terminate(&self, processes: &[Proc], force: bool) {
        let mut log = self.1.lock().unwrap();
        log.extend(processes.iter().map(|p| (p.pid, force)));
    }
}

/// Build a [`Killer`] with a synthetic `own_pid` that cannot collide with the
/// low fake PIDs used in unit tests (inside fresh containers the test runner's
/// real PID is often in `10..=100`).
fn fake_killer(table: Fake) -> Killer {
    let mut k = Killer::new(Box::new(table));
    k.own_pid = u32::MAX;
    k
}

#[test]
fn killer_spares_privileged_and_protected() {
    let p = |pid, comm: &str, privileged| Proc {
        pid,
        comm: comm.into(),
        exe: format!("/usr/bin/{comm}"),
        system_exe: true,
        privileged,
        start_time: 1,
        ..Default::default()
    };
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let table = Fake(
        vec![
            p(10, "steam", false),
            p(11, "steam", true),
            p(12, "deepwork", false),
        ],
        log.clone(),
    );
    let mut k = fake_killer(table);
    let rules = AppRules {
        block: vec![
            ("steam".to_string(), "Games".to_string()),
            ("deepwork".to_string(), "X".to_string()),
        ],
        ..Default::default()
    };
    let reported = k.enforce(&rules);
    assert_eq!(reported, vec![("steam".to_string(), "Games".to_string())]);
    assert_eq!(*log.lock().unwrap(), vec![(10, false)]);
}

/// A blocked program can't hide behind a protected name: the name it
/// gives itself doesn't count, and neither does a protected file name
/// on a copy a user made.
#[test]
fn protected_names_cant_be_borrowed() {
    const SHELL: &str = if cfg!(windows) { "cmd" } else { "bash" };
    let p = |pid, comm: &str, exe: &str, system_exe| Proc {
        pid,
        comm: comm.into(),
        exe: exe.into(),
        system_exe,
        cmdline: format!("{exe} net.minecraft.client.main.Main"),
        start_time: 1,
        ..Default::default()
    };
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let table = Fake(
        vec![
            // renamed itself with prctl(PR_SET_NAME)
            p(20, SHELL, "/usr/lib/jvm/bin/java", true),
            // a copy of the game named like a shell
            p(21, SHELL, &format!("/home/a/.local/bin/{SHELL}"), false),
            // an installed game started under the app id "bash"
            Proc {
                app_id: Some(if cfg!(windows) { "x" } else { SHELL }.into()),
                ..p(23, "game", "/usr/bin/game", true)
            },
            // a real shell whose command line happens to match
            p(22, SHELL, &format!("/usr/bin/{SHELL}"), true),
        ],
        log.clone(),
    );
    let mut k = fake_killer(table);
    let rules = AppRules {
        block: vec![(
            "cmd:net.minecraft.client.main.Main".to_string(),
            "Games".to_string(),
        )],
        ..Default::default()
    };
    k.enforce(&rules);
    assert_eq!(
        *log.lock().unwrap(),
        vec![(20, false), (21, false), (23, false)]
    );
}

/// A block that allows only some apps closes every other app, but leaves
/// the desktop and the system alone. An allowed app's processes and what
/// it starts may run.
#[test]
fn allow_only_closes_every_other_app() {
    let p = |pid, ppid, comm: &str, unit: Option<&str>| Proc {
        pid,
        ppid,
        comm: comm.into(),
        exe: format!("/usr/bin/{comm}"),
        system_exe: true,
        app_id: unit.map(|u| u.split('-').nth(2).unwrap_or(u).to_string()),
        app_unit: unit.map(str::to_string),
        start_time: 1,
        ..Default::default()
    };
    const SHELL: &str = if cfg!(windows) { "cmd" } else { "bash" };
    let processes = vec![
        p(2, 1, "gnome-shell", None),
        p(3, 1, "ibus-daemon", None),
        p(
            10,
            2,
            "project-meta",
            Some("app-gnome-project-meta-10.scope"),
        ),
        p(
            11,
            10,
            "project-meta",
            Some("app-gnome-project-meta-10.scope"),
        ),
        // moved to a unit of its own, still started by the app
        p(12, 11, "helper", Some("app-project-meta-99.scope")),
        // left behind in the app's unit after its parent quit
        p(13, 1, "worker", Some("app-gnome-project-meta-10.scope")),
        p(20, 2, "firefox", Some("app-gnome-firefox-20.scope")),
        p(21, 20, "firefox", Some("app-gnome-firefox-20.scope")),
        p(30, 2, "alacritty", Some("app-gnome-Alacritty-30.scope")),
        p(31, 30, SHELL, Some("app-gnome-Alacritty-30.scope")),
        // blocked by name, even where it's allowed
        p(40, 2, "steam", Some("app-gnome-steam-40.scope")),
    ];
    let run = |allowed: &[&str]| {
        let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let mut k = fake_killer(Fake(processes.clone(), log.clone()));
        let rules = AppRules {
            block: vec![("steam".to_string(), "Games".to_string())],
            allow_only: vec![(
                allowed.iter().map(|a| a.to_string()).collect(),
                "Heptabase only".to_string(),
            )],
        };
        let reported = k.enforce(&rules);
        let closed: Vec<u32> = log.lock().unwrap().iter().map(|(pid, _)| *pid).collect();
        (closed, reported)
    };
    let allow_rule = |name: &str| {
        if cfg!(target_os = "linux") {
            format!("/usr/bin/{name}")
        } else {
            name.to_string()
        }
    };
    let (closed, reported) = run(&[&allow_rule("project-meta")]);
    assert_eq!(closed, vec![20, 21, 30, 40]);
    assert_eq!(
        reported,
        vec![
            ("firefox".to_string(), "Heptabase only".to_string()),
            ("Alacritty".to_string(), "Heptabase only".to_string()),
            ("steam".to_string(), "Games".to_string()),
        ]
    );
    // The desktop starts every app, but allowing it allows none of them.
    let (closed, _) = run(&[&allow_rule("project-meta"), &allow_rule("gnome-shell")]);
    assert_eq!(closed, vec![20, 21, 30, 40]);
    // An allowed terminal keeps what runs in it; a blocked name stays blocked.
    let (closed, _) = run(&[
        &allow_rule("project-meta"),
        &allow_rule("alacritty"),
        &allow_rule("steam"),
    ]);
    assert_eq!(closed, vec![20, 21, 40]);

    // Spoofing comm or argv0 must not spare a disallowed app.
    let mut spoof = p(50, 2, "project-meta", Some("app-gnome-firefox-50.scope"));
    spoof.exe = "/usr/lib/firefox/firefox".into();
    spoof.argv0 = "project-meta".into();
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(vec![spoof], log.clone()));
    let rules = AppRules {
        allow_only: vec![(vec![allow_rule("project-meta")], "Focus".to_string())],
        ..Default::default()
    };
    k.enforce(&rules);
    assert_eq!(*log.lock().unwrap(), vec![(50, false)]);
}

/// On Linux, allow-only rules must bind strictly to canonical root-owned
/// executable paths and reject cgroup `app_id`, basename, non-root copy,
/// and `cmd:` spoofing vectors.
#[cfg(target_os = "linux")]
#[test]
fn linux_allow_only_rejects_spoofing_vectors() {
    let mk = |pid, ppid, exe: &str, system_exe, app_id: &str, unit: &str, cmdline: &str| Proc {
        pid,
        ppid,
        comm: basename(exe).into(),
        exe: exe.into(),
        system_exe,
        argv0: exe.into(),
        cmdline: cmdline.into(),
        app_id: Some(app_id.into()),
        app_unit: Some(unit.into()),
        start_time: 1,
        ..Default::default()
    };

    let processes = vec![
        // 1. Disallowed binary in a forged user systemd scope matching an allowed app_id.
        mk(
            10,
            2,
            "/usr/bin/game",
            true,
            "firefox",
            "app-gnome-firefox-10.scope",
            "/usr/bin/game",
        ),
        // 2. Disallowed binary copied into a user-writable directory with the same basename.
        mk(
            20,
            2,
            "/home/user/.local/bin/firefox",
            false,
            "firefox",
            "app-gnome-firefox-20.scope",
            "/home/user/.local/bin/firefox",
        ),
        // 3. Non-root-owned binary even if exe path matches the rule; its child in the same
        //    unit must also not be exempted.
        mk(
            30,
            2,
            "/usr/bin/firefox",
            false,
            "firefox",
            "app-gnome-firefox-30.scope",
            "/usr/bin/firefox",
        ),
        mk(
            31,
            30,
            "/usr/bin/game",
            true,
            "firefox",
            "app-gnome-firefox-30.scope",
            "/usr/bin/game",
        ),
        // 4. Disallowed process launched with command-line arguments matching an allow rule.
        mk(
            40,
            2,
            "/usr/bin/game",
            true,
            "game",
            "app-gnome-game-40.scope",
            "/usr/bin/game --fake /usr/bin/firefox",
        ),
        // 5. Legitimate root-owned binary whose canonical /proc/<pid>/exe matches the rule,
        //    plus its child process in the same unit.
        mk(
            50,
            2,
            "/usr/bin/firefox",
            true,
            "firefox",
            "app-gnome-firefox-50.scope",
            "/usr/bin/firefox",
        ),
        mk(
            51,
            50,
            "/usr/lib/firefox/web-content",
            true,
            "firefox",
            "app-gnome-firefox-50.scope",
            "/usr/lib/firefox/web-content",
        ),
    ];

    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(processes.clone(), log.clone()));
    let rules = AppRules {
        allow_only: vec![(
            vec![
                "/usr/bin/firefox".to_string(),
                // Legacy / non-canonical rules must never match on Linux.
                "firefox".to_string(),
                "cmd:--fake".to_string(),
                "cmd:/usr/bin/firefox".to_string(),
                "/usr/bin/../bin/game".to_string(),
            ],
            "Focus".to_string(),
        )],
        ..Default::default()
    };
    k.enforce(&rules);
    let closed: Vec<u32> = log.lock().unwrap().iter().map(|(pid, _)| *pid).collect();
    assert_eq!(closed, vec![10, 20, 30, 31, 40]);

    // Verify block-list matching (AppMode::Block) still retains broad matching on comm,
    // argv0, cmdline, basename, and app_id.
    let block_log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(
        vec![
            mk(
                60,
                2,
                "/home/user/renamed",
                false,
                "com.discordapp.Discord",
                "app-flatpak-com.discordapp.Discord-60.scope",
                "/home/user/renamed",
            ),
            mk(
                61,
                2,
                "/home/user/other",
                false,
                "other",
                "app-gnome-other-61.scope",
                "/home/user/other --game-arg",
            ),
        ],
        block_log.clone(),
    ));
    let block_rules = AppRules {
        block: vec![
            ("com.discordapp.Discord".to_string(), "Chat".to_string()),
            ("cmd:--game-arg".to_string(), "Games".to_string()),
        ],
        ..Default::default()
    };
    k.enforce(&block_rules);
    let blocked: Vec<u32> = block_log
        .lock()
        .unwrap()
        .iter()
        .map(|(pid, _)| *pid)
        .collect();
    assert_eq!(blocked, vec![60, 61]);
}

#[test]
fn compiled_block_rules_match_all_rule_kinds() {
    let processes = vec![
        // Name + .exe stripping via comm
        Proc {
            pid: 10,
            comm: "Discord.exe".into(),
            exe: "/opt/other/bin".into(),
            start_time: 1,
            ..Default::default()
        },
        // Name matched via argv0 basename only
        Proc {
            pid: 11,
            comm: "wrapper".into(),
            exe: "/usr/bin/wrapper".into(),
            argv0: "/opt/apps/Spotify.EXE".into(),
            start_time: 1,
            ..Default::default()
        },
        // app_id match (exact lowercase, no .exe stripping)
        Proc {
            pid: 12,
            comm: "electron".into(),
            exe: "/usr/lib/electron/electron".into(),
            app_id: Some("com.slack.Slack".into()),
            start_time: 1,
            ..Default::default()
        },
        // app_id must NOT match if .exe would need to be stripped
        Proc {
            pid: 13,
            comm: "other".into(),
            exe: "/usr/bin/other".into(),
            app_id: Some("notepad.exe".into()),
            start_time: 1,
            ..Default::default()
        },
        // 15-byte truncated Linux comm
        Proc {
            pid: 14,
            comm: "steamwebhelper_".into(),
            exe: "/usr/bin/helper".into(),
            start_time: 1,
            ..Default::default()
        },
        // Multi-byte UTF-8 rule name where byte 15 is inside a char (must not panic)
        Proc {
            pid: 15,
            comm: "aaaaaaaaaaaaaaé".into(),
            exe: "/usr/bin/utf8app".into(),
            start_time: 1,
            ..Default::default()
        },
        // Case-sensitive POSIX path (matches exe)
        Proc {
            pid: 16,
            comm: "bin".into(),
            exe: "/opt/Games/Launcher".into(),
            start_time: 1,
            ..Default::default()
        },
        // Wrong case for POSIX path on non-macOS
        Proc {
            pid: 17,
            comm: "bin".into(),
            exe: "/opt/games/launcher".into(),
            start_time: 1,
            ..Default::default()
        },
        // Case-insensitive Windows path (matches argv0)
        Proc {
            pid: 18,
            comm: "bin".into(),
            exe: "/usr/bin/wine".into(),
            argv0: r"c:\Program Files\Game\Play.EXE".into(),
            start_time: 1,
            ..Default::default()
        },
        // cmd: needle match
        Proc {
            pid: 19,
            comm: "java".into(),
            exe: "/usr/bin/java".into(),
            cmdline: "/usr/bin/java -jar Net.Minecraft.Client.jar".into(),
            start_time: 1,
            ..Default::default()
        },
        // Unmatched process (empty cmd: must not match)
        Proc {
            pid: 20,
            comm: "editor".into(),
            exe: "/usr/bin/editor".into(),
            cmdline: "/usr/bin/editor notes.txt".into(),
            start_time: 1,
            ..Default::default()
        },
    ];

    let rules = AppRules {
        block: vec![
            ("discord".into(), "Chat".into()),
            ("spotify".into(), "Music".into()),
            ("COM.SLACK.SLACK".into(), "Work".into()),
            ("notepad".into(), "Notes".into()),
            ("steamwebhelper_long".into(), "Games".into()),
            ("aaaaaaaaaaaaaaé".into(), "Utf8".into()),
            ("/opt/Games/Launcher".into(), "PosixPath".into()),
            (r"C:\Program Files\Game\play.exe".into(), "WinPath".into()),
            ("cmd:".into(), "EmptyCmd".into()),
            ("cmd:net.minecraft.client".into(), "Minecraft".into()),
        ],
        ..Default::default()
    };

    // Verify compiled matching matches linear matches() for every process.
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(processes.clone(), log.clone()));
    let reported = k.enforce(&rules);
    let closed: Vec<u32> = log.lock().unwrap().iter().map(|(pid, _)| *pid).collect();

    let expected_closed: Vec<u32> = processes
        .iter()
        .filter(|p| rules.block.iter().any(|(r, _)| matches(r, p)))
        .map(|p| p.pid)
        .collect();
    assert_eq!(closed, expected_closed);
    if cfg!(target_os = "macos") {
        assert_eq!(closed, vec![10, 11, 12, 14, 15, 16, 17, 18, 19]);
    } else {
        assert_eq!(closed, vec![10, 11, 12, 14, 15, 16, 18, 19]);
    }
    assert!(reported.contains(&("discord".into(), "Chat".into())));
    assert!(reported.contains(&("SLACK".into(), "Work".into())));
    assert!(reported.contains(&("Launcher".into(), "PosixPath".into())));
    assert!(reported.contains(&("play.exe".into(), "WinPath".into())));
    assert!(reported.contains(&("java (net.minecraft.client)".into(), "Minecraft".into())));
}

#[test]
fn overlapping_block_rules_preserve_first_match_precedence() {
    // Process matches: cmd: rule (idx 0), name rule (idx 1), truncated comm (idx 2),
    // app_id (idx 3), path (idx 4).
    let p_cmd_first = Proc {
        pid: 100,
        comm: "steamwebhelper_".into(),
        exe: "/opt/steam/steamwebhelper".into(),
        argv0: "/opt/steam/steamwebhelper".into(),
        cmdline: "/opt/steam/steamwebhelper --special-flag".into(),
        app_id: Some("com.valvesoftware.Steam".into()),
        start_time: 1,
        ..Default::default()
    };
    let rules_cmd_first = AppRules {
        block: vec![
            ("cmd:special-flag".into(), "FirstCmd".into()),
            ("steamwebhelper".into(), "SecondName".into()),
            ("steamwebhelper_long".into(), "ThirdTrunc".into()),
            ("com.valvesoftware.steam".into(), "FourthAppId".into()),
            ("/opt/steam/steamwebhelper".into(), "FifthPath".into()),
        ],
        ..Default::default()
    };
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(vec![p_cmd_first.clone()], log));
    assert_eq!(
        k.enforce(&rules_cmd_first),
        vec![("steamwebhelper_ (special-flag)".into(), "FirstCmd".into())]
    );

    // Reverse order: path (idx 0) beats app_id (idx 1), truncated comm (idx 2),
    // duplicate name (idx 3 & 4), and cmd: (idx 5).
    let rules_path_first = AppRules {
        block: vec![
            ("/opt/steam/steamwebhelper".into(), "FirstPath".into()),
            ("com.valvesoftware.steam".into(), "SecondAppId".into()),
            ("steamwebhelper_long".into(), "ThirdTrunc".into()),
            ("steamwebhelper.exe".into(), "FourthExe".into()),
            ("steamwebhelper".into(), "FifthName".into()),
            ("cmd:special-flag".into(), "SixthCmd".into()),
        ],
        ..Default::default()
    };
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(vec![p_cmd_first], log));
    assert_eq!(
        k.enforce(&rules_path_first),
        vec![("steamwebhelper".into(), "FirstPath".into())]
    );

    // Duplicate normalized name rules keep the first entry's block and display name.
    let p_dup = Proc {
        pid: 101,
        comm: "steam".into(),
        exe: "/usr/bin/steam".into(),
        start_time: 1,
        ..Default::default()
    };
    let rules_dup = AppRules {
        block: vec![
            ("Steam.exe".into(), "FirstBlock".into()),
            ("steam".into(), "SecondBlock".into()),
        ],
        ..Default::default()
    };
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(vec![p_dup], log));
    assert_eq!(
        k.enforce(&rules_dup),
        vec![("Steam.exe".into(), "FirstBlock".into())]
    );
}

#[test]
fn compiled_allow_only_rules_and_spoofing_protection() {
    let unit = |name: &str, pid: u32| Some(format!("app-gnome-{name}-{pid}.scope"));
    let processes = vec![
        // Allowed via exe basename (.exe stripped) on non-Linux
        Proc {
            pid: 10,
            ppid: 1,
            comm: "renamed".into(),
            exe: "/opt/notes/Notes.exe".into(),
            system_exe: true,
            app_unit: unit("notes", 10),
            start_time: 1,
            ..Default::default()
        },
        // Allowed via app_id on non-Linux
        Proc {
            pid: 11,
            ppid: 1,
            comm: "electron".into(),
            exe: "/usr/lib/electron/electron".into(),
            system_exe: true,
            app_id: Some("md.obsidian.Obsidian".into()),
            app_unit: unit("obsidian", 11),
            start_time: 1,
            ..Default::default()
        },
        // Allowed via exact POSIX exe path (root-owned on Linux)
        Proc {
            pid: 12,
            ppid: 1,
            comm: "tool".into(),
            exe: "/opt/work/CustomTool".into(),
            system_exe: true,
            app_unit: unit("tool", 12),
            start_time: 1,
            ..Default::default()
        },
        // Allowed via case-insensitive Windows exe path on non-Linux
        Proc {
            pid: 13,
            ppid: 1,
            comm: "winapp".into(),
            exe: r"c:\Work\Allowed.exe".into(),
            system_exe: true,
            app_unit: unit("winapp", 13),
            start_time: 1,
            ..Default::default()
        },
        // Allowed via cmd: needle on non-Linux
        Proc {
            pid: 14,
            ppid: 1,
            comm: "python3".into(),
            exe: "/usr/bin/python3".into(),
            system_exe: true,
            cmdline: "/usr/bin/python3 /opt/work/StudyApp.py".into(),
            app_unit: unit("study", 14),
            start_time: 1,
            ..Default::default()
        },
        // Spoofed comm + argv0 path must NOT be spared
        Proc {
            pid: 15,
            ppid: 1,
            comm: "notes".into(),
            exe: "/usr/bin/game".into(),
            system_exe: true,
            argv0: "/opt/work/CustomTool".into(),
            app_unit: unit("game", 15),
            start_time: 1,
            ..Default::default()
        },
        // Spoofed argv0 basename must NOT be spared
        Proc {
            pid: 16,
            ppid: 1,
            comm: "game2".into(),
            exe: "/usr/bin/game2".into(),
            system_exe: true,
            argv0: "/opt/notes/Notes.exe".into(),
            app_unit: unit("game2", 16),
            start_time: 1,
            ..Default::default()
        },
    ];

    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(processes, log.clone()));
    let rules = AppRules {
        allow_only: vec![(
            vec![
                "notes".into(),
                "MD.OBSIDIAN.OBSIDIAN".into(),
                "/opt/work/CustomTool".into(),
                r"C:\WORK\ALLOWED.EXE".into(),
                "cmd:studyapp.py".into(),
                "cmd:".into(),
            ],
            "Focus".into(),
        )],
        ..Default::default()
    };
    k.enforce(&rules);
    let closed: Vec<u32> = log.lock().unwrap().iter().map(|(pid, _)| *pid).collect();
    if cfg!(target_os = "linux") {
        assert_eq!(closed, vec![10, 11, 13, 14, 15, 16]);
    } else {
        assert_eq!(closed, vec![15, 16]);
    }
}

#[test]
fn killer_caches_recompiles_and_clears_compiled_rules() {
    let processes = vec![
        Proc {
            pid: 10,
            comm: "steam".into(),
            exe: "/usr/bin/steam".into(),
            start_time: 1,
            ..Default::default()
        },
        Proc {
            pid: 11,
            comm: "discord".into(),
            exe: "/usr/bin/discord".into(),
            start_time: 1,
            ..Default::default()
        },
    ];
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(processes, log.clone()));

    let rules_a = AppRules {
        block: vec![("steam".into(), "Games".into())],
        ..Default::default()
    };
    assert!(k.cached_rules.is_none());
    let r1 = k.enforce(&rules_a);
    assert_eq!(r1, vec![("steam".into(), "Games".into())]);
    assert!(k.cached_rules.is_some());

    // Calling again with equal rules reuses cache and does not re-report.
    let ptr_before = std::ptr::from_ref(&k.cached_rules.as_ref().unwrap().1);
    let r2 = k.enforce(&rules_a);
    assert!(r2.is_empty());
    let ptr_after = std::ptr::from_ref(&k.cached_rules.as_ref().unwrap().1);
    assert_eq!(ptr_before, ptr_after);

    // Changing rules recompiles and blocks the newly targeted app.
    let rules_b = AppRules {
        block: vec![("discord".into(), "Chat".into())],
        ..Default::default()
    };
    let r3 = k.enforce(&rules_b);
    assert_eq!(r3, vec![("discord".into(), "Chat".into())]);
    assert_eq!(k.cached_rules.as_ref().unwrap().0, rules_b);

    // Empty rules clears cached_rules and pending.
    let r4 = k.enforce(&AppRules::default());
    assert!(r4.is_empty());
    assert!(k.cached_rules.is_none());
    assert!(k.pending.is_empty());
}

#[test]
fn killer_spares_own_pid() {
    let own = std::process::id();
    let other = own.checked_add(1).unwrap_or(own - 1);
    let mk = |pid| Proc {
        pid,
        comm: "steam".into(),
        exe: "/usr/bin/steam".into(),
        start_time: 1,
        ..Default::default()
    };
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = Killer::new(Box::new(Fake(vec![mk(own), mk(other)], log.clone())));
    let rules = AppRules {
        block: vec![("steam".into(), "Games".into())],
        ..Default::default()
    };
    k.enforce(&rules);
    assert_eq!(*log.lock().unwrap(), vec![(other, false)]);
}

#[test]
fn enforce_and_meter_reports_all_metered_blocks_without_terminating() {
    let processes = vec![
        Proc {
            pid: 10,
            comm: "discord".into(),
            exe: "/usr/bin/discord".into(),
            start_time: 1,
            ..Default::default()
        },
        Proc {
            pid: 11,
            comm: "steam".into(),
            exe: "/usr/bin/steam".into(),
            start_time: 1,
            ..Default::default()
        },
    ];
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(processes, log.clone()));

    let enforce = AppRules {
        block: vec![("steam".into(), "BlockedGames".into())],
        ..Default::default()
    };
    let meter = MeterAppRules {
        block: vec![
            ("b1".into(), vec!["discord".into()]),
            ("b2".into(), vec!["DISCORD".into()]),
            ("b3".into(), vec!["spotify".into()]),
        ],
        ..Default::default()
    };

    let (reported, active) = k.enforce_and_meter(&enforce, &meter, None);
    // Only the enforced app (steam) was terminated; discord was metered only.
    assert_eq!(*log.lock().unwrap(), vec![(11, false)]);
    assert_eq!(reported, vec![("steam".into(), "BlockedGames".into())]);
    assert!(active.contains("b1"));
    assert!(active.contains("b2"));
    assert!(!active.contains("b3"));

    // Metering without any enforce rules also works and touches no processes.
    log.lock().unwrap().clear();
    let (reported2, active2) = k.enforce_and_meter(&AppRules::default(), &meter, None);
    assert!(reported2.is_empty());
    assert!(log.lock().unwrap().is_empty());
    assert!(active2.contains("b1"));
    assert!(active2.contains("b2"));
    assert!(!active2.contains("b3"));
}

#[test]
fn enforce_and_meter_filters_by_foreground_pid_and_app_unit_while_blocking_background_apps() {
    let processes = vec![
        Proc {
            pid: 10,
            comm: "discord".into(),
            exe: "/usr/bin/discord".into(),
            app_unit: Some("app-discord.scope".into()),
            start_time: 1,
            ..Default::default()
        },
        Proc {
            pid: 11,
            comm: "discord-gpu".into(),
            exe: "/usr/bin/discord-gpu".into(),
            app_unit: Some("app-discord.scope".into()),
            start_time: 1,
            ..Default::default()
        },
        Proc {
            pid: 20,
            comm: "spotify".into(),
            exe: "/usr/bin/spotify".into(),
            app_unit: Some("app-spotify.scope".into()),
            start_time: 1,
            ..Default::default()
        },
        Proc {
            pid: 30,
            comm: "steam".into(),
            exe: "/usr/bin/steam".into(),
            app_unit: Some("app-steam.scope".into()),
            start_time: 1,
            ..Default::default()
        },
    ];
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(processes, log.clone()));

    let enforce = AppRules {
        block: vec![("steam".into(), "BlockedGames".into())],
        ..Default::default()
    };
    let meter = MeterAppRules {
        block: vec![
            ("b_discord".into(), vec!["discord".into()]),
            ("b_spotify".into(), vec!["spotify".into()]),
        ],
        ..Default::default()
    };

    // Foreground PID 11 shares app_unit with discord (PID 10), so discord is
    // metered while background spotify is paused; blocked background steam is
    // still terminated.
    let fg_discord_helper = HashSet::from([11]);
    let (reported, active) = k.enforce_and_meter(&enforce, &meter, Some(&fg_discord_helper));
    assert_eq!(*log.lock().unwrap(), vec![(30, false)]);
    assert_eq!(reported, vec![("steam".into(), "BlockedGames".into())]);
    assert_eq!(active, HashSet::from(["b_discord".to_string()]));

    // Direct foreground PID match meters spotify only.
    let fg_spotify = HashSet::from([20]);
    let (_, active_spotify) = k.enforce_and_meter(&AppRules::default(), &meter, Some(&fg_spotify));
    assert_eq!(active_spotify, HashSet::from(["b_spotify".to_string()]));

    // Empty foreground PID set (e.g. desktop background focused) meters nothing
    // while still terminating blocked background apps.
    log.lock().unwrap().clear();
    let fg_empty = HashSet::new();
    let (_, active_empty) = k.enforce_and_meter(&enforce, &meter, Some(&fg_empty));
    assert!(active_empty.is_empty());
    assert_eq!(*log.lock().unwrap(), vec![(30, false)]);

    // `None` falls back to process-table metering (both apps metered).
    let (_, active_fallback) = k.enforce_and_meter(&AppRules::default(), &meter, None);
    assert_eq!(
        active_fallback,
        HashSet::from(["b_discord".to_string(), "b_spotify".to_string()])
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_allow_only_verified_flatpak_and_snap_rules() {
    let mk = |pid,
              ppid,
              exe: &str,
              system_exe,
              app_id: &str,
              unit: &str,
              verified: Option<&str>,
              mnt_ns: Option<u64>| Proc {
        pid,
        ppid,
        comm: basename(exe).into(),
        exe: exe.into(),
        system_exe,
        argv0: exe.into(),
        cmdline: exe.into(),
        app_id: Some(app_id.into()),
        app_unit: Some(unit.into()),
        verified_sandbox_id: verified.map(str::to_string),
        mnt_ns,
        start_time: 1,
        ..Default::default()
    };

    const FP_NS: u64 = 4026532001;
    const SNAP_NS: u64 = 4026532002;
    const HOST_NS: u64 = 4026531840;

    let processes = vec![
        // 1. Verified system Flatpak app + child process in the same mount namespace.
        mk(
            100,
            2,
            "/app/lib/firefox/firefox",
            true,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-100.scope",
            Some("flatpak:org.mozilla.firefox"),
            Some(FP_NS),
        ),
        mk(
            101,
            100,
            "/app/lib/firefox/web-content",
            true,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-100.scope",
            None,
            Some(FP_NS),
        ),
        // 2. Verified Snap app + child process in the same mount namespace.
        mk(
            200,
            2,
            "/snap/obsidian/42/obsidian",
            true,
            "obsidian_obsidian",
            "snap.obsidian.obsidian-200.scope",
            Some("snap:obsidian_obsidian"),
            Some(SNAP_NS),
        ),
        mk(
            201,
            200,
            "/snap/obsidian/42/helper",
            true,
            "obsidian_obsidian",
            "snap.obsidian.obsidian-200.scope",
            None,
            Some(SNAP_NS),
        ),
        // 3. Spoofed Flatpak scope (same app_id, no verified_sandbox_id) -> must be closed.
        mk(
            300,
            2,
            "/home/user/game",
            false,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-300.scope",
            None,
            Some(HOST_NS),
        ),
        // 4. Spoofed Snap scope (same app_id, no verified_sandbox_id) -> must be closed.
        mk(
            301,
            2,
            "/usr/bin/game",
            true,
            "obsidian_obsidian",
            "snap.obsidian.obsidian-301.scope",
            None,
            Some(HOST_NS),
        ),
        // 5. Verified Flatpak app that is NOT in the allowlist -> must be closed.
        mk(
            302,
            2,
            "/app/bin/discord",
            true,
            "com.discordapp.Discord",
            "app-flatpak-com.discordapp.Discord-302.scope",
            Some("flatpak:com.discordapp.Discord"),
            Some(4026532003),
        ),
        // 6. Existing canonical root-owned path rule still works alongside sandbox rules.
        mk(
            400,
            2,
            "/usr/bin/alacritty",
            true,
            "Alacritty",
            "app-gnome-Alacritty-400.scope",
            None,
            Some(HOST_NS),
        ),
    ];

    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(processes, log.clone()));
    let rules = AppRules {
        allow_only: vec![(
            vec![
                "/usr/bin/alacritty".to_string(),
                "flatpak:org.mozilla.firefox".to_string(),
                "snap:obsidian_obsidian".to_string(),
            ],
            "Focus".to_string(),
        )],
        ..Default::default()
    };
    k.enforce(&rules);
    let closed: Vec<u32> = log.lock().unwrap().iter().map(|(pid, _)| *pid).collect();
    assert_eq!(closed, vec![300, 301, 302]);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_sandbox_scope_rejects_unverified_siblings_and_mnt_ns_escapes() {
    let mk = |pid,
              ppid,
              exe: &str,
              system_exe,
              app_id: &str,
              unit: &str,
              verified: Option<&str>,
              mnt_ns: Option<u64>| Proc {
        pid,
        ppid,
        comm: basename(exe).into(),
        exe: exe.into(),
        system_exe,
        argv0: exe.into(),
        cmdline: exe.into(),
        app_id: Some(app_id.into()),
        app_unit: Some(unit.into()),
        verified_sandbox_id: verified.map(str::to_string),
        mnt_ns,
        start_time: 1,
        ..Default::default()
    };

    const FP_NS: u64 = 4026532100;
    const SNAP_NS: u64 = 4026532200;
    const HOST_NS: u64 = 4026531840;
    const SPOOF_NS: u64 = 4026539999;

    let processes = vec![
        // Legitimate verified Flatpak parent + grandchild chain in the same mount namespace.
        mk(
            1000,
            2,
            "/app/lib/firefox/firefox",
            true,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-1000.scope",
            Some("flatpak:org.mozilla.firefox"),
            Some(FP_NS),
        ),
        mk(
            1001,
            1000,
            "/usr/bin/python3",
            true,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-1000.scope",
            None,
            Some(FP_NS),
        ),
        mk(
            1002,
            1001,
            "/usr/bin/python3",
            true,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-1000.scope",
            None,
            Some(FP_NS),
        ),
        // Unverified sibling in the SAME Flatpak scope (different parent) -> MUST BE TERMINATED.
        mk(
            5001,
            2,
            "/home/user/blocked-marker",
            false,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-1000.scope",
            None,
            Some(HOST_NS),
        ),
        // Unverified child of verified Flatpak parent in a DIFFERENT mount namespace -> MUST BE TERMINATED.
        mk(
            5002,
            1000,
            "/home/user/blocked-marker",
            false,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-1000.scope",
            None,
            Some(SPOOF_NS),
        ),
        // Unverified child of verified Flatpak parent with missing mnt_ns -> MUST BE TERMINATED.
        mk(
            5003,
            1000,
            "/home/user/blocked-marker",
            false,
            "org.mozilla.firefox",
            "app-flatpak-org.mozilla.firefox-1000.scope",
            None,
            None,
        ),
        // Legitimate verified Snap parent + child in the same mount namespace.
        mk(
            2000,
            2,
            "/snap/obsidian/42/obsidian",
            true,
            "obsidian_obsidian",
            "snap.obsidian.obsidian-2000.scope",
            Some("snap:obsidian_obsidian"),
            Some(SNAP_NS),
        ),
        mk(
            2001,
            2000,
            "/usr/bin/env",
            true,
            "obsidian_obsidian",
            "snap.obsidian.obsidian-2000.scope",
            None,
            Some(SNAP_NS),
        ),
        // Unverified sibling in the SAME Snap scope -> MUST BE TERMINATED.
        mk(
            6001,
            2,
            "/home/user/blocked-marker",
            false,
            "obsidian_obsidian",
            "snap.obsidian.obsidian-2000.scope",
            None,
            Some(HOST_NS),
        ),
        // Child of verified Snap parent in a DIFFERENT mount namespace -> MUST BE TERMINATED.
        mk(
            6002,
            2000,
            "/usr/bin/game",
            true,
            "obsidian_obsidian",
            "snap.obsidian.obsidian-2000.scope",
            None,
            Some(HOST_NS),
        ),
    ];

    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = fake_killer(Fake(processes, log.clone()));
    let rules = AppRules {
        allow_only: vec![(
            vec![
                "flatpak:org.mozilla.firefox".to_string(),
                "snap:obsidian_obsidian".to_string(),
            ],
            "Focus".to_string(),
        )],
        ..Default::default()
    };
    k.enforce(&rules);
    let closed: Vec<u32> = log.lock().unwrap().iter().map(|(pid, _)| *pid).collect();
    assert_eq!(closed, vec![5001, 5002, 5003, 6001, 6002]);
}

#[test]
fn is_exempt_process_covers_safety_rules() {
    const OWN_PID: u32 = 4242;
    const SHELL: &str = if cfg!(windows) { "cmd.exe" } else { "bash" };

    // PID 0 and PID 1 are always exempt.
    assert!(is_exempt_process(
        &Proc {
            pid: 0,
            exe: "/usr/bin/game".into(),
            ..Default::default()
        },
        OWN_PID
    ));
    assert!(is_exempt_process(
        &Proc {
            pid: 1,
            exe: "/usr/bin/game".into(),
            ..Default::default()
        },
        OWN_PID
    ));

    // Own daemon PID and privileged processes are always exempt.
    assert!(is_exempt_process(
        &Proc {
            pid: OWN_PID,
            exe: "/usr/bin/game".into(),
            ..Default::default()
        },
        OWN_PID
    ));
    assert!(is_exempt_process(
        &Proc {
            pid: 100,
            privileged: true,
            exe: "/usr/bin/game".into(),
            ..Default::default()
        },
        OWN_PID
    ));

    // Protected executable is exempt only when system_exe is true.
    assert!(is_exempt_process(
        &Proc {
            pid: 101,
            exe: format!("/usr/bin/{SHELL}"),
            system_exe: true,
            ..Default::default()
        },
        OWN_PID
    ));
    assert!(!is_exempt_process(
        &Proc {
            pid: 102,
            exe: format!("/home/user/{SHELL}"),
            system_exe: false,
            ..Default::default()
        },
        OWN_PID
    ));

    // Protected app_id spares a system_exe process only on Windows.
    let app_id_proc = Proc {
        pid: 103,
        exe: "/usr/bin/game".into(),
        system_exe: true,
        app_id: Some(SHELL.into()),
        ..Default::default()
    };
    assert_eq!(is_exempt_process(&app_id_proc, OWN_PID), cfg!(windows));

    // Regular unprivileged user process is not exempt.
    assert!(!is_exempt_process(
        &Proc {
            pid: 104,
            comm: SHELL.into(),
            exe: "/usr/bin/game".into(),
            system_exe: true,
            ..Default::default()
        },
        OWN_PID
    ));
}

#[test]
fn lazy_normalized_reuses_precomputed_and_caches_owned() {
    let p = Proc {
        pid: 50,
        comm: "Discord.EXE".into(),
        exe: r"C:\Apps\Discord\Discord.exe".into(),
        argv0: r"C:\Apps\Discord\Launcher.EXE".into(),
        cmdline: "Discord.exe --Start-Minimized".into(),
        app_id: Some("com.discordapp.Discord".into()),
        ..Default::default()
    };

    // Precomputed reference is returned directly without allocating owned.
    let pre = NormalizedProc::new(&p, true, true);
    let mut from_pre = LazyNormalized::new(Some(&pre), false, false);
    assert!(std::ptr::eq(from_pre.get(&p), &pre));
    assert!(from_pre.owned.is_none());

    // Without precomputed, owned starts None, initializes lazily once, and reuses the same value.
    let mut lazy = LazyNormalized::new(None, true, true);
    assert!(lazy.owned.is_none());
    let first_ptr = std::ptr::from_ref(lazy.get(&p));
    assert!(lazy.owned.is_some());
    let second = lazy.get(&p);
    assert_eq!(first_ptr, std::ptr::from_ref(second));
    assert_eq!(second.comm_lower, "discord.exe");
    assert_eq!(second.comm_name(), "discord");
    assert_eq!(second.exe_name, "discord");
    assert_eq!(second.argv0_name, "launcher");
    assert_eq!(
        second.app_id_lower.as_deref(),
        Some("com.discordapp.discord")
    );
    assert_eq!(
        second.exe_lower.as_deref(),
        Some(r"c:\apps\discord\discord.exe")
    );
    assert_eq!(
        second.argv0_lower.as_deref(),
        Some(r"c:\apps\discord\launcher.exe")
    );
    assert_eq!(
        second.cmdline_lower.as_deref(),
        Some("discord.exe --start-minimized")
    );

    // Optional fields stay None when needs_ci_paths and needs_cmdline are false.
    let mut minimal = LazyNormalized::new(None, false, false);
    let norm = minimal.get(&p);
    assert!(norm.exe_lower.is_none());
    assert!(norm.argv0_lower.is_none());
    assert!(norm.cmdline_lower.is_none());
}

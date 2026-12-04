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
    let mut k = Killer::new(Box::new(table));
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
    let mut k = Killer::new(Box::new(table));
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
        let mut k = Killer::new(Box::new(Fake(processes.clone(), log.clone())));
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
    let (closed, reported) = run(&["project-meta"]);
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
    let (closed, _) = run(&["project-meta", "gnome-shell"]);
    assert_eq!(closed, vec![20, 21, 30, 40]);
    // An allowed terminal keeps what runs in it; a blocked name stays blocked.
    let (closed, _) = run(&["project-meta", "alacritty", "steam"]);
    assert_eq!(closed, vec![20, 21, 40]);

    // Spoofing comm or argv0 must not spare a disallowed app.
    let mut spoof = p(50, 2, "project-meta", Some("app-gnome-firefox-50.scope"));
    spoof.exe = "/usr/lib/firefox/firefox".into();
    spoof.argv0 = "project-meta".into();
    let log = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let mut k = Killer::new(Box::new(Fake(vec![spoof], log.clone())));
    let rules = AppRules {
        allow_only: vec![(vec!["project-meta".to_string()], "Focus".to_string())],
        ..Default::default()
    };
    k.enforce(&rules);
    assert_eq!(*log.lock().unwrap(), vec![(50, false)]);
}

use super::*;

#[test]
fn cuts_only_peoples_web_connections() {
    let listing = "\
0      0      10.0.0.5:52360 203.0.113.7:443 uid:1000 ino:1 sk:1 cgroup:/user.slice <->
0      0      10.0.0.5:52361 203.0.113.7:443 timer:(keepalive,24sec,0) uid:1001 ino:2 sk:2 <->
0      0      10.0.0.5:52362 203.0.113.7:443 ino:3 sk:3 cgroup:/system.slice/apt.service <->
0      0      10.0.0.5:52363 203.0.113.7:443 uid:110 ino:4 sk:4 <->
0      0      10.0.0.5:52364 203.0.113.9:443 uid:1000 ino:5 sk:5 <->
0      0      10.0.0.5:52365 203.0.113.7:8080 uid:1000 ino:6 sk:6 <->
0      0      10.0.0.5:22    203.0.113.7:51234 ino:7 sk:7 <->
0      0      [2001:db8::5]:40000 [2001:db8::7]:80 uid:1000 ino:8 sk:8 <->
0      0      [::ffff:10.0.0.5]:40001 [::ffff:203.0.113.7]:443 uid:1000 ino:9 sk:9 <->
garbage
";
    let ips: HashSet<IpAddr> = ["203.0.113.7", "2001:db8::7"]
        .iter()
        .map(|ip| ip.parse().unwrap())
        .collect();
    let cut = web_connections(listing, &ips, 1000);
    let peers: Vec<(&str, &str)> = cut.iter().map(|(l, p)| (l.as_str(), p.as_str())).collect();
    assert_eq!(
        peers,
        [
            ("10.0.0.5:52360", "203.0.113.7:443"),
            ("10.0.0.5:52361", "203.0.113.7:443"),
            ("[2001:db8::5]:40000", "[2001:db8::7]:80"),
            ("[::ffff:10.0.0.5]:40001", "[::ffff:203.0.113.7]:443"),
        ]
    );
}

#[test]
fn parses_loginctl_session_listing_and_properties() {
    let listing = "\
  1  1000 alice seat0 tty2
  2  1000 alice -     pts/0

  c1 1001 bob   seat0
";
    assert_eq!(parse_session_ids(listing), ["1", "2", "c1"]);
    assert!(parse_session_ids("   \n\n").is_empty());

    let wayland = SessionInfo::parse("Type=wayland\nState=active\nLockedHint=yes\n");
    assert_eq!(
        wayland,
        SessionInfo {
            session_type: "wayland".into(),
            state: "active".into(),
            locked_hint: true,
            idle_hint: false,
            idle_since_hint_monotonic: 0,
        }
    );
    assert!(wayland.is_active_graphical());

    let idle_session = SessionInfo::parse(
        "Type=wayland\nState=active\nLockedHint=no\nIdleHint=yes\nIdleSinceHintMonotonic=500000000\n",
    );
    assert_eq!(
        idle_session,
        SessionInfo {
            session_type: "wayland".into(),
            state: "active".into(),
            locked_hint: false,
            idle_hint: true,
            idle_since_hint_monotonic: 500_000_000,
        }
    );

    let x11_inactive = SessionInfo::parse("Type=x11\nState=online\nLockedHint=no\n");
    assert!(!x11_inactive.is_active_graphical());

    let ssh = SessionInfo::parse("Type=tty\nState=active\nLockedHint=no\n");
    assert!(!ssh.is_active_graphical());
}

#[test]
fn summarizes_logind_sessions_for_idle_and_lock_state() {
    let now_usec = 700_000_000; // 700s

    // Non-graphical sessions only -> None (cannot determine desktop activity).
    let tty_only = vec![SessionInfo::parse(
        "Type=tty\nState=active\nLockedHint=no\nIdleHint=no\n",
    )];
    assert_eq!(summarize_sessions_activity(&tty_only, now_usec), None);

    // Active unlocked Wayland session, not idle -> active with 0s idle.
    let active = vec![SessionInfo::parse(
        "Type=wayland\nState=active\nLockedHint=no\nIdleHint=no\nIdleSinceHintMonotonic=0\n",
    )];
    assert_eq!(
        summarize_sessions_activity(&active, now_usec),
        Some(UserActivity {
            locked: false,
            idle_for: Some(Duration::ZERO),
        })
    );

    // Active unlocked X11 session idle for 200 seconds.
    let idle = vec![SessionInfo::parse(
        "Type=x11\nState=active\nLockedHint=no\nIdleHint=yes\nIdleSinceHintMonotonic=500000000\n",
    )];
    assert_eq!(
        summarize_sessions_activity(&idle, now_usec),
        Some(UserActivity {
            locked: false,
            idle_for: Some(Duration::from_secs(200)),
        })
    );

    // Active graphical session with LockedHint=yes -> locked.
    let locked = vec![SessionInfo::parse(
        "Type=wayland\nState=active\nLockedHint=yes\nIdleHint=no\n",
    )];
    assert_eq!(
        summarize_sessions_activity(&locked, now_usec),
        Some(UserActivity {
            locked: true,
            idle_for: None,
        })
    );

    // Graphical session in online (background VT) state -> treated as locked.
    let vt_away = vec![SessionInfo::parse(
        "Type=x11\nState=online\nLockedHint=no\nIdleHint=no\n",
    )];
    assert_eq!(
        summarize_sessions_activity(&vt_away, now_usec),
        Some(UserActivity {
            locked: true,
            idle_for: None,
        })
    );

    // Multiple active graphical sessions: unlocked active session wins.
    let mixed = vec![
        SessionInfo::parse("Type=x11\nState=active\nLockedHint=yes\nIdleHint=yes\n"),
        SessionInfo::parse(
            "Type=wayland\nState=active\nLockedHint=no\nIdleHint=yes\nIdleSinceHintMonotonic=650000000\n",
        ),
    ];
    assert_eq!(
        summarize_sessions_activity(&mixed, now_usec),
        Some(UserActivity {
            locked: false,
            idle_for: Some(Duration::from_secs(50)),
        })
    );
}

#[test]
fn verifies_active_graphical_sessions_locked() {
    // Zero sessions (headless) succeeds cleanly.
    assert!(verify_sessions_locked(&[]).is_ok());

    // Only non-graphical SSH/TTY sessions succeeds cleanly.
    let headless = vec![(
        "2".into(),
        SessionInfo::parse("Type=tty\nState=active\nLockedHint=no\n"),
    )];
    assert!(verify_sessions_locked(&headless).is_ok());

    // Locked active graphical session succeeds.
    let locked = vec![(
        "1".into(),
        SessionInfo::parse("Type=wayland\nState=active\nLockedHint=yes\n"),
    )];
    assert!(verify_sessions_locked(&locked).is_ok());

    // Unlocked active graphical session returns an error naming the session.
    let mixed = vec![
        (
            "1".into(),
            SessionInfo::parse("Type=x11\nState=active\nLockedHint=yes\n"),
        ),
        (
            "3".into(),
            SessionInfo::parse("Type=wayland\nState=active\nLockedHint=no\n"),
        ),
        (
            "4".into(),
            SessionInfo::parse("Type=tty\nState=active\nLockedHint=no\n"),
        ),
    ];
    let err = verify_sessions_locked(&mixed).unwrap_err();
    assert!(
        err.contains("3"),
        "error should mention unlocked session: {err}"
    );
    assert!(
        !err.contains("1"),
        "error should not mention locked session: {err}"
    );
    assert!(
        !err.contains("4"),
        "error should not mention tty session: {err}"
    );
}

#[test]
fn sandbox_linux_system_reports_can_lock_and_succeeds() {
    let sys = LinuxSystem::new(PathBuf::from("/nonexistent/etc/hosts"), false, 1000);
    assert!(sys.can_lock_screen());
    assert!(sys.lock_screen().is_ok());
}

struct BlockingSocketCutter {
    gate: Arc<(Mutex<bool>, Condvar)>,
    entered: Arc<(Mutex<bool>, Condvar)>,
    active_scans: Arc<std::sync::atomic::AtomicUsize>,
    max_concurrent: Arc<std::sync::atomic::AtomicUsize>,
    total_scans: Arc<std::sync::atomic::AtomicUsize>,
    killed_filters: Arc<Mutex<Vec<String>>>,
    listing: String,
}

impl BlockingSocketCutter {
    fn new(listing: impl Into<String>) -> Self {
        Self {
            gate: Arc::new((Mutex::new(false), Condvar::new())),
            entered: Arc::new((Mutex::new(false), Condvar::new())),
            active_scans: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            max_concurrent: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total_scans: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            killed_filters: Arc::new(Mutex::new(Vec::new())),
            listing: listing.into(),
        }
    }
}

impl SocketCutter for BlockingSocketCutter {
    fn list_established(&self) -> Result<String, String> {
        use std::sync::atomic::Ordering;
        let cur = self.active_scans.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
        self.total_scans.fetch_add(1, Ordering::SeqCst);
        {
            let mut e = self.entered.0.lock().unwrap();
            *e = true;
            self.entered.1.notify_all();
        }
        let mut open = self.gate.0.lock().unwrap();
        while !*open {
            open = self.gate.1.wait(open).unwrap();
        }
        self.active_scans.fetch_sub(1, Ordering::SeqCst);
        Ok(self.listing.clone())
    }

    fn kill_chunk(&self, filter: &str) {
        self.killed_filters.lock().unwrap().push(filter.to_string());
    }
}

#[test]
fn cut_connections_is_non_blocking_coalesces_scans_and_stops_cleanly() {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    let listing = "\
0 0 10.0.0.5:52360 203.0.113.7:443 uid:1000 ino:1 sk:1 <->
0 0 10.0.0.5:52361 203.0.113.8:443 uid:1000 ino:2 sk:2 <->
";
    let cutter = BlockingSocketCutter::new(listing);
    let gate = Arc::clone(&cutter.gate);
    let entered = Arc::clone(&cutter.entered);
    let max_concurrent = Arc::clone(&cutter.max_concurrent);
    let total_scans = Arc::clone(&cutter.total_scans);
    let killed_filters = Arc::clone(&cutter.killed_filters);

    let sys = LinuxSystem::with_cutter("/tmp/hosts".into(), 1000, Box::new(cutter));
    let live = Arc::clone(&sys.cut_worker.as_ref().unwrap().live_workers);
    assert_eq!(live.load(Ordering::SeqCst), 1);

    let ip1: IpAddr = "203.0.113.7".parse().unwrap();
    let ip2: IpAddr = "203.0.113.8".parse().unwrap();

    let start = Instant::now();
    sys.cut_connections(&[ip1]);
    assert!(
        start.elapsed() < Duration::from_millis(50),
        "cut_connections must return immediately"
    );

    // Wait until worker is inside list_established.
    {
        let mut e = entered.0.lock().unwrap();
        while !*e {
            e = entered.1.wait(e).unwrap();
        }
    }

    // Overlapping calls must coalesce into one follow-up scan without blocking.
    let overlap_start = Instant::now();
    for _ in 0..5 {
        sys.cut_connections(&[ip2]);
    }
    assert!(overlap_start.elapsed() < Duration::from_millis(50));

    // Release gate and wait for worker to finish.
    {
        let mut open = gate.0.lock().unwrap();
        *open = true;
        gate.1.notify_all();
    }
    sys.cut_worker.as_ref().unwrap().wait_idle();

    assert_eq!(
        max_concurrent.load(Ordering::SeqCst),
        1,
        "at most one ss -tnHe scan may run at a time"
    );
    assert_eq!(
        total_scans.load(Ordering::SeqCst),
        2,
        "5 overlapping calls should coalesce into a single follow-up scan"
    );
    let filters = killed_filters.lock().unwrap();
    assert_eq!(filters.len(), 2);
    assert!(filters[0].contains("203.0.113.7:443"));
    assert!(filters[1].contains("203.0.113.8:443"));

    drop(sys);
    assert_eq!(live.load(Ordering::SeqCst), 0);
}

#[test]
fn enforcer_tick_stays_under_50ms_when_all_linux_subprocesses_stall() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use crate::enforcer::Enforcer;
    use crate::platform::{NetWant, Options, Platform, ProcessTable};
    use crate::procs::Proc;
    use crate::state::Plan;

    struct SlowFirewall(Duration);
    impl net::Firewall for SlowFirewall {
        fn matches(&self, _cfg: &netfilter::Config, _want: NetWant) -> bool {
            std::thread::sleep(self.0);
            true
        }
        fn apply(&self, _cfg: &netfilter::Config, _want: NetWant) -> Result<(), String> {
            std::thread::sleep(self.0);
            Ok(())
        }
        fn remove(&self) {}
    }

    struct SlowRunner(Duration);
    impl hardcore::CmdRunner for SlowRunner {
        fn run(&self, _cmd: &str, _args: &[&str]) -> Result<(), String> {
            std::thread::sleep(self.0);
            Ok(())
        }
    }

    struct SlowCutter(Duration);
    impl SocketCutter for SlowCutter {
        fn list_established(&self) -> Result<String, String> {
            std::thread::sleep(self.0);
            Ok(String::new())
        }
        fn kill_chunk(&self, _filter: &str) {}
    }

    struct CountingSystem {
        inner: LinuxSystem,
        locks: Arc<AtomicUsize>,
    }
    impl System for CountingSystem {
        fn hosts_file(&self) -> Option<PathBuf> {
            self.inner.hosts_file()
        }
        fn cut_connections(&self, ips: &[IpAddr]) {
            self.inner.cut_connections(ips);
        }
        fn can_lock_screen(&self) -> bool {
            true
        }
        fn lock_screen(&self) -> Result<(), String> {
            self.locks.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct CountingProcs {
        lists: Arc<AtomicUsize>,
    }
    impl ProcessTable for CountingProcs {
        fn list(&self) -> Vec<Proc> {
            self.lists.fetch_add(1, Ordering::SeqCst);
            vec![]
        }
        fn terminate(&self, _processes: &[Proc], _force: bool) {}
    }

    let dir = std::env::temp_dir().join(format!(
        "dw-linux-enforcer-timing-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("etc/sudoers.d")).unwrap();
    fs::create_dir_all(dir.join("state")).unwrap();
    fs::write(dir.join("etc/hosts"), "127.0.0.1 localhost\n").unwrap();
    fs::write(dir.join("etc/sudoers"), "root ALL=(ALL:ALL) ALL\n").unwrap();
    fs::write(dir.join("etc/shadow"), "root:!locked:19000::::::\n").unwrap();

    let stall = Duration::from_millis(400);
    let opts = Options {
        root: dir.clone(),
        state_dir: dir.join("state"),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    };
    let locks = Arc::new(AtomicUsize::new(0));
    let lists = Arc::new(AtomicUsize::new(0));

    let net = net::LinuxNet::with_firewall(&opts, Box::new(SlowFirewall(stall)));
    let admin = hardcore::Hardcore::with_runner(
        hardcore::Paths::new(&opts.root, &opts.state_dir),
        true,
        Box::new(SlowRunner(stall)),
    );
    let sys = LinuxSystem::with_cutter(
        opts.root.join("etc/hosts"),
        1000,
        Box::new(SlowCutter(stall)),
    );

    let platform = Platform {
        os: "Linux",
        system: Box::new(CountingSystem {
            inner: sys,
            locks: Arc::clone(&locks),
        }),
        browsers: None,
        processes: Some(Box::new(CountingProcs {
            lists: Arc::clone(&lists),
        })),
        windows: None,
        net: Some(Box::new(net)),
        admin: Some(Box::new(admin)),
    };

    let mut enforcer = Enforcer::new(platform, &opts);
    let plan = Plan {
        block_doh: true,
        block_tunnels: true,
        hardcore_until: 9_999_999_999.0,
        frozen: true,
        apps: crate::procs::AppRules {
            block: vec![("discord".into(), "Focus".into())],
            allow_only: vec![],
        },
        ..Default::default()
    };

    // Simulate 3 consecutive enforcement ticks while all background subprocesses
    // are stalled for 400ms each (> 1200ms total synchronous work).
    for tick in 0..3 {
        let start = Instant::now();
        let _outcome = enforcer.apply(&plan);
        let _net_status = enforcer.net_status();
        let _hc_status = enforcer.hardcore_status();
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(50),
            "tick {tick} took {elapsed:?} (expected < 50ms despite {stall:?} subprocess stalls)"
        );
    }

    // Screen lock and process enforcement must have executed on schedule.
    assert!(locks.load(Ordering::SeqCst) >= 1, "lock_screen must run");
    assert_eq!(
        lists.load(Ordering::SeqCst),
        3,
        "killer.enforce must run every tick"
    );

    // Cleanup and drop must complete cleanly without hanging.
    let cleanup_start = Instant::now();
    enforcer.cleanup().unwrap();
    drop(enforcer);
    assert!(
        cleanup_start.elapsed() < Duration::from_secs(3),
        "cleanup and drop should complete within bounded time"
    );

    let _ = fs::remove_dir_all(&dir);
}

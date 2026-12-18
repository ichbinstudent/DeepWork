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
        }
    );
    assert!(wayland.is_active_graphical());

    let x11_inactive = SessionInfo::parse("Type=x11\nState=online\nLockedHint=no\n");
    assert!(!x11_inactive.is_active_graphical());

    let ssh = SessionInfo::parse("Type=tty\nState=active\nLockedHint=no\n");
    assert!(!ssh.is_active_graphical());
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
    let sys = LinuxSystem {
        hosts: PathBuf::from("/nonexistent/etc/hosts"),
        run: false,
        uid_min: 1000,
    };
    assert!(sys.can_lock_screen());
    assert!(sys.lock_screen().is_ok());
}

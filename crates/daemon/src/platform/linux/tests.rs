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

    // Spoofable IdleHint / IdleSinceHintMonotonic properties are ignored.
    let idle_session = SessionInfo::parse(
        "Type=wayland\nState=active\nLockedHint=no\nIdleHint=yes\nIdleSinceHintMonotonic=500000000\n",
    );
    assert_eq!(
        idle_session,
        SessionInfo {
            session_type: "wayland".into(),
            state: "active".into(),
            locked_hint: false,
        }
    );

    let x11_inactive = SessionInfo::parse("Type=x11\nState=online\nLockedHint=no\n");
    assert!(!x11_inactive.is_active_graphical());

    let ssh = SessionInfo::parse("Type=tty\nState=active\nLockedHint=no\n");
    assert!(!ssh.is_active_graphical());
}

#[test]
fn input_monitor_device_filtering_and_trust_checks() {
    use std::path::Path;

    // Event device naming.
    assert!(input::is_event_device_name("event0"));
    assert!(input::is_event_device_name("event42"));
    assert!(!input::is_event_device_name("event"));
    assert!(!input::is_event_device_name("event0a"));
    assert!(!input::is_event_device_name("mice"));
    assert!(!input::is_event_device_name("mouse0"));

    // Trust checks: only root-owned, non-world-writable char devices.
    assert!(input::is_trusted_device_stat(libc::S_IFCHR | 0o660, 0));
    assert!(input::is_trusted_device_stat(libc::S_IFCHR | 0o600, 0));
    assert!(!input::is_trusted_device_stat(libc::S_IFCHR | 0o660, 1000));
    assert!(!input::is_trusted_device_stat(libc::S_IFCHR | 0o666, 0));
    assert!(!input::is_trusted_device_stat(libc::S_IFREG | 0o600, 0));
    assert!(!input::is_trusted_device_stat(libc::S_IFIFO | 0o600, 0));

    // Virtual uinput rejection vs physical & Bluetooth uhid acceptance.
    assert!(input::is_virtual_uinput_device(input::BUS_VIRTUAL, None));
    assert!(input::is_virtual_uinput_device(
        0x03, // spoofed BUS_USB on uinput
        Some(Path::new("/sys/devices/virtual/input/input9")),
    ));
    assert!(!input::is_virtual_uinput_device(
        0x03,
        Some(Path::new(
            "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/input/input3"
        )),
    ));
    assert!(!input::is_virtual_uinput_device(
        0x05, // BUS_BLUETOOTH via uhid
        Some(Path::new(
            "/sys/devices/virtual/misc/uhid/0005:046D:B35B.0001/input/input7"
        )),
    ));

    let set_bit = |mask: &mut [u8], bit: usize| {
        mask[bit / 8] |= 1u8 << (bit % 8);
    };

    // Keyboard capability accepted.
    let mut ev = [0u8; input::EV_BITS_LEN];
    let mut key = [0u8; input::KEY_BITS_LEN];
    let rel = [0u8; input::REL_BITS_LEN];
    let abs = [0u8; input::ABS_BITS_LEN];
    set_bit(&mut ev, input::EV_KEY as usize);
    set_bit(&mut key, input::KEY_SPACE);
    assert!(input::is_keyboard_or_pointer_caps(&ev, &key, &rel, &abs));

    // Power-button-only device rejected (KEY_POWER = 116).
    let mut power_key = [0u8; input::KEY_BITS_LEN];
    set_bit(&mut power_key, 116);
    assert!(!input::is_keyboard_or_pointer_caps(
        &ev, &power_key, &rel, &abs
    ));

    // Relative mouse accepted.
    let mut rel_ev = [0u8; input::EV_BITS_LEN];
    let mut rel_axes = [0u8; input::REL_BITS_LEN];
    set_bit(&mut rel_ev, input::EV_REL as usize);
    set_bit(&mut rel_axes, input::REL_X);
    assert!(input::is_keyboard_or_pointer_caps(
        &rel_ev,
        &[0u8; input::KEY_BITS_LEN],
        &rel_axes,
        &abs,
    ));

    // Multi-touch touchpad accepted.
    let mut abs_ev = [0u8; input::EV_BITS_LEN];
    let mut abs_axes = [0u8; input::ABS_BITS_LEN];
    set_bit(&mut abs_ev, input::EV_ABS as usize);
    set_bit(&mut abs_axes, input::ABS_MT_POSITION_X);
    set_bit(&mut abs_axes, input::ABS_MT_POSITION_Y);
    assert!(input::is_keyboard_or_pointer_caps(
        &abs_ev,
        &[0u8; input::KEY_BITS_LEN],
        &rel,
        &abs_axes,
    ));

    // Real user event types vs non-user feedback events.
    assert!(input::is_user_input_event(input::EV_KEY));
    assert!(input::is_user_input_event(input::EV_REL));
    assert!(input::is_user_input_event(input::EV_ABS));
    assert!(!input::is_user_input_event(0x00)); // EV_SYN
    assert!(!input::is_user_input_event(0x11)); // EV_LED
    assert!(!input::is_user_input_event(0x12)); // EV_SND
}

fn make_test_pipe() -> (std::os::fd::OwnedFd, std::os::fd::OwnedFd) {
    use std::os::fd::FromRawFd;
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: pipe2 writes two valid fds into `fds`.
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    // SAFETY: both fds were just created by pipe2.
    unsafe {
        (
            std::os::fd::OwnedFd::from_raw_fd(fds[0]),
            std::os::fd::OwnedFd::from_raw_fd(fds[1]),
        )
    }
}

fn write_input_event(write_fd: &std::os::fd::OwnedFd, type_: u16, code: u16, value: i32) {
    use std::os::fd::AsRawFd;
    let ev = input::InputEvent {
        time: libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        type_,
        code,
        value,
    };
    let size = std::mem::size_of::<input::InputEvent>();
    // SAFETY: ev is a valid repr(C) struct and write_fd is an open pipe write end.
    let written = unsafe {
        libc::write(
            write_fd.as_raw_fd(),
            (&ev as *const input::InputEvent).cast::<libc::c_void>(),
            size,
        )
    };
    assert_eq!(written as usize, size);
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    pred()
}

#[test]
fn input_monitor_tracks_real_events_ignores_non_input_handles_unplug_hotplug_and_shutdown() {
    use std::sync::atomic::Ordering;

    let (read1, write1) = make_test_pipe();
    let monitor = input::InputMonitor::with_test_fds(vec![read1]);
    let live = monitor.live_workers();
    assert_eq!(live.load(Ordering::SeqCst), 1);

    let sys = LinuxSystem::with_input_monitor(PathBuf::from("/nonexistent/etc/hosts"), monitor);
    assert!(sys.supports_idle_detection());

    // Backdate last input to 0 (always strictly before current CLOCK_MONOTONIC,
    // even on freshly booted CI VMs with uptime < 300s) and verify both
    // arbitrary 300s idle calculation via activity_at and live user_activity().
    let baseline_mono = monotonic_micros();
    let monitor_ref = sys.input_monitor.as_ref().unwrap();
    monitor_ref.set_last_input_mono_usec_for_test(0);

    let idle_300s = monitor_ref
        .activity_at(300_000_000)
        .expect("device is monitored");
    assert!(
        !idle_300s.locked,
        "Linux input monitor must never set locked=true"
    );
    assert_eq!(idle_300s.idle_for, Some(Duration::from_secs(300)));

    let idle = sys.user_activity().expect("device is monitored");
    assert!(
        !idle.locked,
        "Linux input monitor must never set locked=true"
    );
    assert!(
        idle.idle_for.unwrap() >= Duration::from_micros(baseline_mono),
        "live idle_for should reflect elapsed CLOCK_MONOTONIC since last input: {idle:?}"
    );

    // Non-user events (EV_SYN, EV_LED) must NOT reset the idle timer.
    write_input_event(&write1, 0x00, 0, 0);
    write_input_event(&write1, 0x11, 0, 1);
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(
        monitor_ref.last_input_mono_usec_for_test(),
        0,
        "EV_SYN/EV_LED must not update last_input_mono_usec"
    );
    let still_idle = sys.user_activity().unwrap();
    assert!(
        still_idle.idle_for.unwrap() >= Duration::from_micros(baseline_mono),
        "EV_SYN/EV_LED must not reset idle duration: {still_idle:?}"
    );

    // Real keyboard event (EV_KEY) resets idle_for near zero.
    write_input_event(&write1, input::EV_KEY, 30, 1);
    assert!(
        wait_until(Duration::from_secs(2), || {
            monitor_ref.last_input_mono_usec_for_test() >= baseline_mono
                && sys
                    .user_activity()
                    .and_then(|a| a.idle_for)
                    .is_some_and(|d| d < Duration::from_secs(5))
        }),
        "EV_KEY should reset idle_for"
    );

    // Real pointer movement (EV_REL) also resets idle_for.
    monitor_ref.set_last_input_mono_usec_for_test(0);
    write_input_event(&write1, input::EV_REL, 0, 4);
    assert!(
        wait_until(Duration::from_secs(2), || {
            monitor_ref.last_input_mono_usec_for_test() >= baseline_mono
                && sys
                    .user_activity()
                    .and_then(|a| a.idle_for)
                    .is_some_and(|d| d < Duration::from_secs(5))
        }),
        "EV_REL should reset idle_for"
    );

    // Unplugging the last device (EOF/EPOLLHUP) drops watched count to 0 and
    // returns None (fails closed as active instead of freezing at a stale timestamp).
    drop(write1);
    assert!(
        wait_until(Duration::from_secs(2), || !sys.supports_idle_detection()),
        "unplugging last device must clear has_devices"
    );
    assert_eq!(sys.user_activity(), None);

    // Hot-plugging a new device restores monitoring and resets idle_for to 0.
    monitor_ref.set_last_input_mono_usec_for_test(0);
    let (read2, write2) = make_test_pipe();
    monitor_ref.inject_fd_for_test(read2);
    assert!(
        wait_until(Duration::from_secs(2), || sys.supports_idle_detection()),
        "hot-plugged device must restore idle detection"
    );
    assert!(
        monitor_ref.last_input_mono_usec_for_test() >= baseline_mono,
        "hot-plugging first device must refresh last_input_mono_usec"
    );
    let resumed = sys.user_activity().unwrap();
    assert!(!resumed.locked);
    assert!(resumed.idle_for.unwrap() < Duration::from_secs(5));

    // EV_ABS on the hot-plugged device also refreshes activity.
    monitor_ref.set_last_input_mono_usec_for_test(0);
    write_input_event(&write2, input::EV_ABS, 0, 128);
    assert!(
        wait_until(Duration::from_secs(2), || {
            monitor_ref.last_input_mono_usec_for_test() >= baseline_mono
                && sys
                    .user_activity()
                    .and_then(|a| a.idle_for)
                    .is_some_and(|d| d < Duration::from_secs(5))
        }),
        "EV_ABS on hot-plugged device should reset idle_for"
    );

    // Dropping LinuxSystem stops the background monitor cleanly.
    drop(sys);
    drop(write2);
    assert_eq!(live.load(Ordering::SeqCst), 0);
}

#[test]
fn linux_system_fails_closed_when_input_devices_unavailable_ignoring_logind() {
    let dir = std::env::temp_dir().join(format!(
        "dw-empty-input-{}-{}",
        std::process::id(),
        std::time::Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    // Even when loginctl_ok is true, without trusted /dev/input/event* devices
    // LinuxSystem::user_activity must return None (fail closed as active).
    let monitor = input::InputMonitor::with_dirs(dir.clone(), dir.join("sysfs"));
    let sys = LinuxSystem::with_input_monitor(PathBuf::from("/nonexistent/etc/hosts"), monitor);
    assert!(!sys.supports_idle_detection());
    assert_eq!(sys.user_activity(), None);

    drop(sys);
    let _ = fs::remove_dir_all(&dir);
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
    assert!(sys.cut_worker.is_none(), "sandbox must not spawn CutWorker");
    assert!(
        sys.lock_worker.is_none(),
        "sandbox must not spawn LockWorker"
    );
    assert!(
        sys.input_monitor.is_none(),
        "sandbox must not spawn InputMonitor"
    );
    assert!(!sys.supports_idle_detection());
    assert_eq!(sys.user_activity(), None);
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
    /// The addresses HTTP/3 was refused to, and an empty list for each time
    /// that ended.
    http3: Arc<Mutex<Vec<Vec<IpAddr>>>>,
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
            http3: Arc::new(Mutex::new(Vec::new())),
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

    fn refuse_http3(&self, ips: &HashSet<IpAddr>, uid_min: u32) {
        assert_eq!(uid_min, 1000);
        self.http3
            .lock()
            .unwrap()
            .push(ips.iter().copied().collect());
    }

    fn allow_http3(&self) {
        self.http3.lock().unwrap().push(vec![]);
    }
}

#[test]
fn http3_is_refused_with_each_cut_until_a_site_is_unblocked() {
    let cutter = BlockingSocketCutter::new("");
    *cutter.gate.0.lock().unwrap() = true;
    let http3 = Arc::clone(&cutter.http3);
    let scans = Arc::clone(&cutter.total_scans);
    let sys = LinuxSystem::with_cutter("/tmp/hosts".into(), 1000, Box::new(cutter));
    let ip: IpAddr = "203.0.113.7".parse().unwrap();
    let cut = |ips: &[IpAddr]| {
        sys.cut_connections(ips);
        sys.cut_worker.as_ref().unwrap().wait_idle();
    };

    // Nothing was refused yet, so there is nothing to end.
    cut(&[]);
    assert!(http3.lock().unwrap().is_empty());

    cut(&[ip]);
    cut(&[ip]);
    cut(&[]);
    cut(&[]);
    assert_eq!(*http3.lock().unwrap(), [vec![ip], vec![ip], vec![]]);
    assert_eq!(scans.load(std::sync::atomic::Ordering::SeqCst), 2);

    cut(&[ip]);
    drop(sys);
    assert_eq!(http3.lock().unwrap().last(), Some(&vec![]), "ends too");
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
fn enforcer_tick_does_not_block_when_all_linux_subprocesses_stall() {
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
        fn hides_names(&self) -> bool {
            std::thread::sleep(self.0);
            true
        }
        fn hide_names(&self, _names: &[String], _uid_min: u32) -> Result<(), String> {
            std::thread::sleep(self.0);
            Ok(())
        }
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
        fn refuse_http3(&self, _ips: &HashSet<IpAddr>, _uid_min: u32) {
            std::thread::sleep(self.0);
        }
        fn allow_http3(&self) {}
    }

    struct SlowSessionLocker(Duration);
    impl SessionLocker for SlowSessionLocker {
        fn run_loginctl(&self, args: &[&str]) -> Result<String, String> {
            std::thread::sleep(self.0);
            match args.first().copied() {
                Some("list-sessions") => Ok("  1  1000 alice seat0 tty2\n".into()),
                Some("show-session") => {
                    Ok("Id=1\nType=wayland\nState=active\nLockedHint=yes\n".into())
                }
                _ => Ok(String::new()),
            }
        }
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
            self.inner.can_lock_screen()
        }
        fn lock_screen(&self) -> Result<(), String> {
            self.locks.fetch_add(1, Ordering::SeqCst);
            self.inner.lock_screen()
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
    let sys = LinuxSystem::with_workers(
        opts.root.join("etc/hosts"),
        1000,
        Box::new(SlowCutter(stall)),
        Box::new(SlowSessionLocker(stall)),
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
    // Any single synchronous stall would exceed `stall` (400ms); using `stall / 2`
    // (200ms) still catches synchronous blocking while tolerating parallel CI
    // CPU/fsync contention on tick 0.
    let max_tick = stall / 2;
    for tick in 0..3 {
        let start = Instant::now();
        let _outcome = enforcer.apply(&plan);
        let _net_status = enforcer.net_status();
        let _hc_status = enforcer.hardcore_status();
        let elapsed = start.elapsed();
        assert!(
            elapsed < max_tick,
            "tick {tick} took {elapsed:?} (expected < {max_tick:?} despite {stall:?} subprocess stalls)"
        );
    }

    // Screen lock and process enforcement must have executed on schedule.
    assert!(locks.load(Ordering::SeqCst) >= 1, "lock_screen must run");
    assert_eq!(
        lists.load(Ordering::SeqCst),
        3,
        "killer.enforce must run every tick"
    );

    // Cleanup and drop must complete cleanly without hanging. They wait for six
    // tools one after the other; the rest is room for a busy CI machine.
    let bound = stall * 6 + Duration::from_secs(10);
    let cleanup_start = Instant::now();
    enforcer.cleanup().unwrap();
    drop(enforcer);
    assert!(
        cleanup_start.elapsed() < bound,
        "cleanup and drop should complete within {bound:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parses_batched_show_session_outputs_defensively() {
    // Zero sessions -> empty result, passes verification.
    let empty = parse_batched_sessions("   \n\n", &[]);
    assert!(empty.is_empty());
    assert!(verify_sessions_locked(&empty).is_ok());

    // Single session with Id=.
    let single =
        parse_batched_sessions("Id=1\nType=wayland\nState=active\nLockedHint=yes\n", &["1"]);
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].0, "1");
    assert!(single[0].1.is_active_graphical());
    assert!(single[0].1.locked_hint);
    assert!(verify_sessions_locked(&single).is_ok());

    // Multiple mixed graphical and TTY sessions, all active graphical locked.
    let mixed_locked = parse_batched_sessions(
        "\
Id=1
Type=x11
State=active
LockedHint=yes

Id=2
Type=tty
State=active
LockedHint=no

Id=c1
Type=wayland
State=active
LockedHint=yes
",
        &["1", "2", "c1"],
    );
    assert_eq!(mixed_locked.len(), 3);
    assert_eq!(mixed_locked[0].0, "1");
    assert_eq!(mixed_locked[1].0, "2");
    assert_eq!(mixed_locked[2].0, "c1");
    assert!(verify_sessions_locked(&mixed_locked).is_ok());

    // Unlocked active graphical session is reported by its session ID.
    let mixed_unlocked = parse_batched_sessions(
        "\
Id=1
Type=x11
State=active
LockedHint=yes

Id=3
Type=wayland
State=active
LockedHint=no

Id=4
Type=tty
State=active
LockedHint=no
",
        &["1", "3", "4"],
    );
    let err = verify_sessions_locked(&mixed_unlocked).unwrap_err();
    assert!(err.contains("3"), "expected session 3 in error: {err}");
    assert!(
        !err.contains("1"),
        "locked session 1 should not be in: {err}"
    );
    assert!(!err.contains("4"), "tty session 4 should not be in: {err}");

    // Session 2 exited between list-sessions and show-session: Id= preserves alignment.
    let exited_mid_cycle = parse_batched_sessions(
        "\
Id=1
Type=x11
State=active
LockedHint=yes

Id=3
Type=wayland
State=active
LockedHint=no
",
        &["1", "2", "3"],
    );
    assert_eq!(exited_mid_cycle.len(), 2);
    assert_eq!(exited_mid_cycle[0].0, "1");
    assert_eq!(exited_mid_cycle[1].0, "3");
    let err = verify_sessions_locked(&exited_mid_cycle).unwrap_err();
    assert!(err.contains("3"), "expected session 3 in error: {err}");

    // Missing Id= in a block must not drop an active unlocked graphical session.
    let missing_id_single =
        parse_batched_sessions("Type=wayland\nState=active\nLockedHint=no\n", &["7"]);
    assert_eq!(missing_id_single.len(), 1);
    assert_eq!(missing_id_single[0].0, "7");
    let err = verify_sessions_locked(&missing_id_single).unwrap_err();
    assert!(
        err.contains("7"),
        "expected fallback session 7 in error: {err}"
    );

    // Missing Id= when a session also exited still keeps the unlocked block for verification.
    let missing_id_partial = parse_batched_sessions(
        "\
Id=2
Type=x11
State=active
LockedHint=yes

Type=wayland
State=active
LockedHint=no
",
        &["1", "2", "3"],
    );
    assert_eq!(missing_id_partial.len(), 2);
    assert_eq!(missing_id_partial[0].0, "2");
    assert!(
        verify_sessions_locked(&missing_id_partial).is_err(),
        "unlocked graphical session without Id= must still fail verification"
    );
}

struct BlockingSessionLocker {
    gate: Arc<(Mutex<bool>, Condvar)>,
    entered: Arc<(Mutex<bool>, Condvar)>,
    active_cycles: Arc<std::sync::atomic::AtomicUsize>,
    max_concurrent: Arc<std::sync::atomic::AtomicUsize>,
    total_cycles: Arc<std::sync::atomic::AtomicUsize>,
}

impl BlockingSessionLocker {
    fn new() -> Self {
        Self {
            gate: Arc::new((Mutex::new(false), Condvar::new())),
            entered: Arc::new((Mutex::new(false), Condvar::new())),
            active_cycles: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            max_concurrent: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total_cycles: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
}

impl SessionLocker for BlockingSessionLocker {
    fn run_loginctl(&self, args: &[&str]) -> Result<String, String> {
        use std::sync::atomic::Ordering;
        match args.first().copied() {
            Some("lock-sessions") => {
                let cur = self.active_cycles.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
                self.total_cycles.fetch_add(1, Ordering::SeqCst);
                {
                    let mut e = self.entered.0.lock().unwrap();
                    *e = true;
                    self.entered.1.notify_all();
                }
                let mut open = self.gate.0.lock().unwrap();
                while !*open {
                    open = self.gate.1.wait(open).unwrap();
                }
                self.active_cycles.fetch_sub(1, Ordering::SeqCst);
                Ok(String::new())
            }
            Some("list-sessions") => Ok("  1  1000 alice seat0 tty2\n".into()),
            Some("show-session") => Ok("Id=1\nType=wayland\nState=active\nLockedHint=yes\n".into()),
            _ => Ok(String::new()),
        }
    }
}

#[test]
fn lock_screen_is_non_blocking_coalesces_ticks_and_stops_cleanly() {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    let locker = BlockingSessionLocker::new();
    let gate = Arc::clone(&locker.gate);
    let entered = Arc::clone(&locker.entered);
    let max_concurrent = Arc::clone(&locker.max_concurrent);
    let total_cycles = Arc::clone(&locker.total_cycles);

    let sys = LinuxSystem::with_locker("/tmp/hosts".into(), Box::new(locker));
    let live = Arc::clone(&sys.lock_worker.as_ref().unwrap().live_workers);
    assert_eq!(live.load(Ordering::SeqCst), 1);

    let start = Instant::now();
    assert!(sys.lock_screen().is_ok());
    assert!(
        start.elapsed() < Duration::from_millis(50),
        "lock_screen must return immediately"
    );

    // Wait until worker is inside lock-sessions.
    {
        let mut e = entered.0.lock().unwrap();
        while !*e {
            e = entered.1.wait(e).unwrap();
        }
    }

    // Overlapping freeze ticks must coalesce into one follow-up cycle without blocking.
    let overlap_start = Instant::now();
    for _ in 0..5 {
        assert!(sys.lock_screen().is_ok());
    }
    assert!(overlap_start.elapsed() < Duration::from_millis(50));

    // Release gate and wait for worker to finish.
    {
        let mut open = gate.0.lock().unwrap();
        *open = true;
        gate.1.notify_all();
    }
    sys.lock_worker.as_ref().unwrap().wait_idle();

    assert_eq!(
        max_concurrent.load(Ordering::SeqCst),
        1,
        "at most one lock cycle may run at a time"
    );
    assert_eq!(
        total_cycles.load(Ordering::SeqCst),
        2,
        "5 overlapping calls should coalesce into a single follow-up cycle"
    );

    drop(sys);
    assert_eq!(live.load(Ordering::SeqCst), 0);
}

#[test]
fn lock_worker_surfaces_error_transitions_and_recovery_through_enforcer() {
    use crate::enforcer::Enforcer;
    use crate::platform::{Options, Platform};

    enum Mode {
        Unlocked,
        Timeout,
        Locked,
    }

    struct ScriptedLocker {
        mode: Arc<Mutex<Mode>>,
    }

    impl SessionLocker for ScriptedLocker {
        fn run_loginctl(&self, args: &[&str]) -> Result<String, String> {
            let mode = self.mode.lock().unwrap();
            match (&*mode, args.first().copied()) {
                (Mode::Timeout, Some("lock-sessions")) => Err("loginctl timed out after 5s".into()),
                (_, Some("lock-sessions")) => Ok(String::new()),
                (_, Some("list-sessions")) => Ok("  3  1000 alice seat0 tty2\n".into()),
                (Mode::Unlocked, Some("show-session")) => {
                    Ok("Id=3\nType=wayland\nState=active\nLockedHint=no\n".into())
                }
                (Mode::Locked, Some("show-session")) => {
                    Ok("Id=3\nType=wayland\nState=active\nLockedHint=yes\n".into())
                }
                _ => Ok(String::new()),
            }
        }
    }

    let mode = Arc::new(Mutex::new(Mode::Unlocked));
    let sys = LinuxSystem::with_locker(
        PathBuf::from("/nonexistent/etc/hosts"),
        Box::new(ScriptedLocker {
            mode: Arc::clone(&mode),
        }),
    );

    let dir = std::env::temp_dir().join(format!("dw-linux-lock-errors-{}", std::process::id()));
    let opts = Options {
        root: dir.clone(),
        state_dir: dir.join("state"),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    };
    let mut enforcer = Enforcer::new(
        Platform {
            os: "Linux",
            system: Box::new(LinuxSystem::new(dir.join("etc/hosts"), false, 1000)),
            browsers: None,
            processes: None,
            windows: None,
            net: None,
            admin: None,
        },
        &opts,
    );

    // Tick 0: enqueues first lock cycle, returns initial Ok(()).
    assert_eq!(enforcer.record_lock_result(sys.lock_screen()), None);
    sys.lock_worker.as_ref().unwrap().wait_idle();

    // Tick 1: surfaces unlocked session error once.
    let err1 = enforcer
        .record_lock_result(sys.lock_screen())
        .expect("first failure should surface")
        .to_string();
    assert!(err1.contains("3"), "expected session 3 in error: {err1}");
    sys.lock_worker.as_ref().unwrap().wait_idle();

    // Tick 2: identical error is deduplicated.
    assert_eq!(enforcer.record_lock_result(sys.lock_screen()), None);
    sys.lock_worker.as_ref().unwrap().wait_idle();

    // Switch to timeout error -> surfaces on transition.
    *mode.lock().unwrap() = Mode::Timeout;
    let _ = sys.lock_screen();
    sys.lock_worker.as_ref().unwrap().wait_idle();
    assert_eq!(
        enforcer.record_lock_result(sys.lock_screen()),
        Some("loginctl timed out after 5s")
    );
    sys.lock_worker.as_ref().unwrap().wait_idle();

    // Recovery -> clears last_lock_error.
    *mode.lock().unwrap() = Mode::Locked;
    let _ = sys.lock_screen();
    sys.lock_worker.as_ref().unwrap().wait_idle();
    assert_eq!(enforcer.record_lock_result(sys.lock_screen()), None);
    sys.lock_worker.as_ref().unwrap().wait_idle();

    // Failing again after recovery surfaces the error once more.
    *mode.lock().unwrap() = Mode::Unlocked;
    let _ = sys.lock_screen();
    sys.lock_worker.as_ref().unwrap().wait_idle();
    assert!(
        enforcer.record_lock_result(sys.lock_screen()).is_some(),
        "failure after recovery must surface again"
    );
}

#[test]
fn lock_screen_batches_show_session_into_at_most_one_call() {
    struct RecordingLocker {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        session_count: usize,
    }

    impl SessionLocker for RecordingLocker {
        fn run_loginctl(&self, args: &[&str]) -> Result<String, String> {
            self.calls
                .lock()
                .unwrap()
                .push(args.iter().map(|s| (*s).to_string()).collect());
            match args.first().copied() {
                Some("lock-sessions") => Ok(String::new()),
                Some("list-sessions") => {
                    let mut listing = String::new();
                    for i in 1..=self.session_count {
                        listing.push_str(&format!("  s{i}  1000 alice seat0 tty{i}\n"));
                    }
                    Ok(listing)
                }
                Some("show-session") => {
                    let mut out = String::new();
                    for i in 1..=self.session_count {
                        if i > 1 {
                            out.push('\n');
                        }
                        out.push_str(&format!(
                            "Id=s{i}\nType=wayland\nState=active\nLockedHint=yes\n"
                        ));
                    }
                    Ok(out)
                }
                _ => Ok(String::new()),
            }
        }
    }

    for &n in &[0usize, 1, 10, 50] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let sys = LinuxSystem::with_locker(
            PathBuf::from("/nonexistent/etc/hosts"),
            Box::new(RecordingLocker {
                calls: Arc::clone(&calls),
                session_count: n,
            }),
        );

        assert!(sys.lock_screen().is_ok());
        sys.lock_worker.as_ref().unwrap().wait_idle();
        // Verify the completed cycle succeeded (no verification error).
        assert!(sys.lock_screen().is_ok());
        sys.lock_worker.as_ref().unwrap().wait_idle();

        let recorded = calls.lock().unwrap();
        // Two lock cycles ran; inspect the first cycle's calls.
        let expected_per_cycle = if n == 0 { 2 } else { 3 };
        assert_eq!(
            recorded.len(),
            expected_per_cycle * 2,
            "for N={n} sessions, each cycle must spawn exactly {expected_per_cycle} subprocesses"
        );
        let first_cycle = &recorded[..expected_per_cycle];
        assert_eq!(first_cycle[0], vec!["lock-sessions"]);
        assert_eq!(
            first_cycle[1],
            vec!["list-sessions", "--no-legend", "--no-pager"]
        );

        let show_calls: Vec<&Vec<String>> = first_cycle
            .iter()
            .filter(|c| c.first().map(String::as_str) == Some("show-session"))
            .collect();
        if n == 0 {
            assert_eq!(show_calls.len(), 0, "0 sessions must not call show-session");
        } else {
            assert_eq!(
                show_calls.len(),
                1,
                "N={n} sessions must batch into a single show-session call"
            );
            for i in 1..=n {
                let id = format!("s{i}");
                assert!(
                    show_calls[0].contains(&id),
                    "batched show-session call missing session {id}"
                );
            }
            assert!(show_calls[0].ends_with(&[
                "-p".to_string(),
                "Id".to_string(),
                "-p".to_string(),
                "Type".to_string(),
                "-p".to_string(),
                "State".to_string(),
                "-p".to_string(),
                "LockedHint".to_string(),
                "--no-pager".to_string(),
            ]));
        }
    }
}

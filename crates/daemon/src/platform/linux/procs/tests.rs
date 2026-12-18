use super::*;

#[test]
fn reads_own_process() {
    let me = read_proc(std::process::id(), 1000).unwrap();
    assert!(!me.comm.is_empty() && me.start_time > 0);
    assert!(
        ProcFs::new(1000, "/nonexistent".into())
            .list()
            .iter()
            .any(|p| p.pid == me.pid)
    );
}

#[test]
fn only_peoples_accounts_are_closable() {
    assert!(is_user_account(1000, 1000));
    assert!(is_user_account(60_001, 1000)); // systemd-homed
    assert!(is_user_account(1_234_567, 1000)); // directory services
    for service in [0, 33, 999, 61_184, 65_534, 65_535] {
        assert!(!is_user_account(service, 1000), "{service}");
    }
    // Tests that filter every user still never touch root.
    assert!(is_user_account(5, 0) && !is_user_account(0, 0));
}

/// A program can make itself non-dumpable, which turns the files in its
/// `/proc` folder root's; the folder itself must still say whose it is.
#[test]
fn non_dumpable_programs_stay_their_users() {
    struct Child(libc::pid_t);
    impl Drop for Child {
        fn drop(&mut self) {
            // SAFETY: our own child.
            unsafe {
                libc::kill(self.0, libc::SIGKILL);
                libc::waitpid(self.0, std::ptr::null_mut(), 0);
            }
        }
    }
    let me = unsafe { libc::getuid() };
    // SAFETY: the child only makes system calls until it is killed.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        unsafe {
            libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
            loop {
                libc::pause();
            }
        }
    }
    let child = Child(pid);
    let base = format!("/proc/{}", child.0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while me != 0 && fs::metadata(format!("{base}/status")).unwrap().uid() != 0 {
        assert!(std::time::Instant::now() < deadline, "still dumpable");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(fs::metadata(&base).unwrap().uid(), me);
}

#[test]
fn autostart_clears_app_unit_only_for_system_exe() {
    let autostart: HashSet<String> = ["nm-applet".to_string()].into_iter().collect();

    // Unprivileged binary spoofing an /etc/xdg/autostart app_id must keep its app_unit
    // so allow-only blocks still terminate it.
    let mut spoofed = Proc {
        pid: 100,
        exe: "/home/user/.local/bin/game".into(),
        system_exe: false,
        app_id: Some("nm-applet".into()),
        app_unit: Some("app-gnome-nm-applet-100.scope".into()),
        ..Default::default()
    };
    clear_autostart_unit(&mut spoofed, &autostart);
    assert_eq!(
        spoofed.app_unit.as_deref(),
        Some("app-gnome-nm-applet-100.scope")
    );

    // Genuine root-owned autostart binary clears its app_unit.
    let mut real = Proc {
        pid: 101,
        exe: "/usr/bin/nm-applet".into(),
        system_exe: true,
        app_id: Some("nm-applet".into()),
        app_unit: Some("app-gnome-nm-applet-101.scope".into()),
        ..Default::default()
    };
    clear_autostart_unit(&mut real, &autostart);
    assert_eq!(real.app_unit, None);
}

#[test]
fn read_proc_verifies_canonical_exe_and_root_ownership() {
    // Our own test binary is built in target/ and owned by the current user (not root
    // in normal unprivileged test runs).
    let me = read_proc(std::process::id(), 1000).unwrap();
    assert!(
        deepwork_core::model::is_canonical_linux_path(&me.exe),
        "expected canonical exe path, got {:?}",
        me.exe
    );
    let my_exe_uid = fs::metadata("/proc/self/exe").unwrap().uid();
    assert_eq!(me.system_exe, my_exe_uid == 0);

    // A root-owned system binary reports system_exe == true and its canonical path.
    let sleep_bin = fs::canonicalize("/bin/sleep")
        .or_else(|_| fs::canonicalize("/usr/bin/sleep"))
        .expect("sleep binary present");
    let mut child = std::process::Command::new(&sleep_bin)
        .arg("30")
        .spawn()
        .expect("spawn sleep");
    let info = read_proc(child.id(), 1000).expect("read_proc on sleep");
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(info.exe, sleep_bin.to_str().unwrap());
    assert!(info.system_exe, "expected root-owned sleep binary");
}

struct Sleeper {
    pid: libc::pid_t,
    uid: u32,
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        // SAFETY: our own child; harmless if it was already reaped.
        unsafe {
            libc::kill(self.pid, libc::SIGKILL);
            libc::waitpid(self.pid, std::ptr::null_mut(), 0);
        }
    }
}

impl Sleeper {
    fn spawn() -> Self {
        // SAFETY: plain syscall.
        let me = unsafe { libc::getuid() };
        let target_uid = if me == 0 { 1000 } else { me };
        // SAFETY: the child only makes async-signal-safe syscalls until killed.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_DFL);
                if me == 0 {
                    libc::setuid(target_uid);
                }
                loop {
                    libc::pause();
                }
            }
        }
        let child = Self {
            pid,
            uid: target_uid,
        };
        let base = format!("/proc/{pid}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while fs::metadata(&base).map(|m| m.uid()).ok() != Some(target_uid) {
            assert!(
                std::time::Instant::now() < deadline,
                "child did not reach expected uid {target_uid}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child
    }

    fn proc(&self) -> Proc {
        let pid = self.pid as u32;
        let (uid, ppid, start_time) =
            read_proc_identity(pid).expect("child process identity should be readable from /proc");
        assert_eq!(uid, self.uid);
        assert!(start_time > 0);
        Proc {
            pid,
            ppid,
            start_time,
            ..Default::default()
        }
    }

    fn wait_exit(&self, timeout: std::time::Duration) -> Option<libc::c_int> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let mut status: libc::c_int = 0;
            // SAFETY: our own child.
            let ret = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
            if ret == self.pid {
                return Some(status);
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

#[test]
fn terminate_kills_matching_process() {
    let child = Sleeper::spawn();
    let proc = child.proc();
    let table = ProcFs::new(child.uid, "/nonexistent".into());

    table.terminate(&[proc], false);

    let status = child
        .wait_exit(std::time::Duration::from_secs(5))
        .expect("child should be terminated when start_time and uid match");
    assert!(libc::WIFSIGNALED(status));
    assert_eq!(libc::WTERMSIG(status), libc::SIGTERM);
}

#[test]
fn terminate_skips_mismatched_start_time() {
    let child = Sleeper::spawn();
    let mut proc = child.proc();
    let table = ProcFs::new(child.uid, "/nonexistent".into());

    proc.start_time = proc.start_time.wrapping_add(1);
    table.terminate(&[proc.clone()], true);

    proc.start_time = 0;
    table.terminate(&[proc], true);

    assert!(
        child
            .wait_exit(std::time::Duration::from_millis(100))
            .is_none(),
        "child should remain alive when start_time mismatches or is zero"
    );
}

#[test]
fn terminate_skips_non_user_uid() {
    let child = Sleeper::spawn();
    let proc = child.proc();
    let table = ProcFs::new(child.uid.saturating_add(1), "/nonexistent".into());

    table.terminate(&[proc], true);

    assert!(
        child
            .wait_exit(std::time::Duration::from_millis(100))
            .is_none(),
        "child should remain alive when is_user_account rejects its uid"
    );
}

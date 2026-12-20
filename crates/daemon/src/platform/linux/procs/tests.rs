use std::ffi::CString;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

use super::*;

struct Child(libc::pid_t);

impl Child {
    fn pid(&self) -> u32 {
        self.0 as u32
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        // SAFETY: our own child.
        unsafe {
            libc::kill(self.0, libc::SIGKILL);
            libc::waitpid(self.0, std::ptr::null_mut(), 0);
        }
    }
}

/// Returns a `uid_min` such that `is_user_account(getuid(), uid_min)` is true
/// for any non-root user (falling back to `1000` when invoked as root).
fn test_uid_min() -> u32 {
    // SAFETY: plain system call.
    let me = unsafe { libc::getuid() };
    if me == 0 || is_user_account(me, 1000) {
        1000
    } else {
        me
    }
}

/// Runs `f` directly when already non-root, or re-execs this exact test as
/// UID/GID 1000 when running as root (e.g. in CI containers where
/// `CAP_SYS_PTRACE` is dropped, so a root parent cannot read `/proc/<pid>/exe`
/// of a non-root child). Re-execing is thread-safe in the parallel test runner
/// and ensures the reader and its forked child share UID 1000 and are dumpable.
fn run_as_user(test_name: &str, f: impl FnOnce()) {
    // SAFETY: plain system call.
    if unsafe { libc::getuid() } != 0 {
        f();
        return;
    }
    let prefix = module_path!().split_once("::").map_or("", |(_, rest)| rest);
    let full_name = format!("{prefix}::{test_name}");
    let exe = std::env::current_exe().expect("current test binary");
    let output = Command::new(exe)
        .uid(1000)
        .gid(1000)
        .args(["--exact", &full_name, "--nocapture", "--test-threads=1"])
        .output()
        .expect("re-exec test as uid 1000");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "child test {full_name} failed (status: {}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status,
    );
}

fn wait_for_comm(pid: u32, expected: &str) {
    let path = format!("/proc/{pid}/comm");
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(&path).ok().as_deref().map(str::trim_end) != Some(expected) {
        assert!(Instant::now() < deadline, "comm never became {expected}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn spawn_paused_user_child() -> Child {
    // SAFETY: child only executes async-signal-safe syscalls.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        unsafe {
            loop {
                libc::pause();
            }
        }
    }
    Child(pid)
}

#[test]
fn reads_own_process() {
    let me = read_proc(std::process::id(), 1000).unwrap();
    assert!(!me.comm.is_empty() && me.start_time > 0);
    let listed = ProcFs::new(1000, "/nonexistent".into())
        .list()
        .iter()
        .any(|p| p.pid == me.pid);
    assert_eq!(listed, !me.privileged);
}

#[test]
fn parses_stat_fields() {
    let normal = "42 (firefox) S 10 42 42 0 -1 4194304 1 0 0 0 0 0 0 0 20 0 1 0 123456 0 0";
    assert_eq!(
        parse_stat(normal),
        Some(("firefox".to_string(), 10, 123_456))
    );

    let weird = "99 (Web (Content) 2) R 77 99 99 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 987654321 0";
    assert_eq!(
        parse_stat(weird),
        Some(("Web (Content) 2".to_string(), 77, 987_654_321))
    );

    assert_eq!(parse_stat("malformed"), None);
    assert_eq!(parse_stat("1 )("), None);
    assert_eq!(parse_stat("1 (short) S 2"), None);
}

#[test]
fn skips_privileged_uids_early() {
    let procfs = ProcFs::new(1000, "/nonexistent".into());
    let listed = procfs.list();
    assert!(listed.iter().all(|p| !p.privileged));
    if fs::metadata("/proc/1").is_ok_and(|m| m.uid() == 0) {
        assert!(!listed.iter().any(|p| p.pid == 1));
        assert!(!procfs.known.lock().unwrap().contains_key(&1));
    }

    let strict = ProcFs::new(u32::MAX, "/nonexistent".into());
    assert!(strict.list().is_empty());
    assert!(strict.known.lock().unwrap().is_empty());
}

#[test]
fn caches_reuses_refreshes_ppid_and_evicts_on_exit() {
    run_as_user("caches_reuses_refreshes_ppid_and_evicts_on_exit", || {
        let uid_min = test_uid_min();
        let child = spawn_paused_user_child();
        let cpid = child.pid();

        let procfs = ProcFs::new(uid_min, "/nonexistent".into());
        let first = procfs.list();
        assert!(first.iter().any(|p| p.pid == cpid));

        // Mutate cached metadata to verify the next tick reuses the cache entry
        // while still refreshing `ppid` from `/proc/<pid>/stat`.
        {
            let mut known = procfs.known.lock().unwrap();
            let entry = known.get_mut(&cpid).expect("child cached");
            entry.proc.exe = "cached-sentinel".to_string();
            entry.proc.ppid = 999_999;
        }

        let second = procfs.list();
        let p = second.iter().find(|p| p.pid == cpid).expect("child listed");
        assert_eq!(p.exe, "cached-sentinel");
        assert_eq!(p.ppid, std::process::id());

        drop(child);

        let third = procfs.list();
        assert!(!third.iter().any(|p| p.pid == cpid));
        assert!(!procfs.known.lock().unwrap().contains_key(&cpid));
    });
}

#[test]
fn refreshes_cache_on_comm_change() {
    run_as_user("refreshes_cache_on_comm_change", || {
        let uid_min = test_uid_min();
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: valid 2-element array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let new_name = CString::new("dw-renamed").unwrap();

        // SAFETY: child only calls async-signal-safe syscalls.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe {
                libc::close(fds[1]);
                let mut buf = [0u8; 1];
                libc::read(fds[0], buf.as_mut_ptr().cast(), 1);
                libc::close(fds[0]);
                libc::prctl(libc::PR_SET_NAME, new_name.as_ptr(), 0, 0, 0);
                loop {
                    libc::pause();
                }
            }
        }
        // SAFETY: closing unused read end in parent.
        unsafe { libc::close(fds[0]) };
        let child = Child(pid);
        let cpid = child.pid();

        let procfs = ProcFs::new(uid_min, "/nonexistent".into());
        assert!(procfs.list().iter().any(|p| p.pid == cpid));
        procfs
            .known
            .lock()
            .unwrap()
            .get_mut(&cpid)
            .unwrap()
            .proc
            .exe = "cached-sentinel".to_string();

        // Trigger `prctl(PR_SET_NAME)` in the child.
        // SAFETY: valid write end of pipe.
        unsafe {
            let byte = 1u8;
            libc::write(fds[1], (&raw const byte).cast(), 1);
            libc::close(fds[1]);
        }
        wait_for_comm(cpid, "dw-renamed");

        let refreshed = procfs.list();
        let p = refreshed
            .iter()
            .find(|p| p.pid == cpid)
            .expect("child listed");
        assert_eq!(p.comm, "dw-renamed");
        assert_ne!(p.exe, "cached-sentinel");
    });
}

#[test]
fn refreshes_cache_on_execve() {
    run_as_user("refreshes_cache_on_execve", || {
        let sleep_bin = ["/bin/sleep", "/usr/bin/sleep"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
            .expect("sleep binary available");
        let uid_min = test_uid_min();
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: valid 2-element array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let prog = CString::new(sleep_bin).unwrap();
        let arg = CString::new("60").unwrap();

        // SAFETY: child only calls async-signal-safe syscalls before execv.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe {
                libc::close(fds[1]);
                let mut buf = [0u8; 1];
                libc::read(fds[0], buf.as_mut_ptr().cast(), 1);
                libc::close(fds[0]);
                let argv = [prog.as_ptr(), arg.as_ptr(), std::ptr::null()];
                libc::execv(prog.as_ptr(), argv.as_ptr());
                libc::_exit(127);
            }
        }
        // SAFETY: closing unused read end in parent.
        unsafe { libc::close(fds[0]) };
        let child = Child(pid);
        let cpid = child.pid();

        let procfs = ProcFs::new(uid_min, "/nonexistent".into());
        assert!(procfs.list().iter().any(|p| p.pid == cpid));
        procfs
            .known
            .lock()
            .unwrap()
            .get_mut(&cpid)
            .unwrap()
            .proc
            .exe = "cached-sentinel".to_string();

        // Trigger `execv` in the child.
        // SAFETY: valid write end of pipe.
        unsafe {
            let byte = 1u8;
            libc::write(fds[1], (&raw const byte).cast(), 1);
            libc::close(fds[1]);
        }
        wait_for_comm(cpid, "sleep");

        let refreshed = procfs.list();
        let p = refreshed
            .iter()
            .find(|p| p.pid == cpid)
            .expect("child listed");
        assert_eq!(p.comm, "sleep");
        assert_ne!(p.exe, "cached-sentinel");
        assert!(
            p.cmdline.contains("60"),
            "unexpected cmdline: {}",
            p.cmdline
        );
    });
}

#[test]
fn refreshes_cache_on_execve_with_same_comm() {
    run_as_user("refreshes_cache_on_execve_with_same_comm", || {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        use std::process::Stdio;

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let sh_bin = ["/bin/sh", "/usr/bin/sh"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
            .expect("sh binary available");
        let canonical_sh = fs::canonicalize(sh_bin).expect("canonical sh");
        let sleep_bin = ["/bin/sleep", "/usr/bin/sleep"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
            .expect("sleep binary available");

        let tmp = TempDir(
            std::env::temp_dir().join(format!("deepwork-execve-same-comm-{}", std::process::id())),
        );
        let _ = fs::remove_dir_all(&tmp.0);
        fs::create_dir_all(&tmp.0).unwrap();

        // Copy root-owned `sleep` to a user-owned binary named `sh` so that
        // `exec`ing it from `/bin/sh` preserves pid, start_time, and comm ("sh")
        // while changing exe, system_exe, argv0, and cmdline.
        let user_bin = tmp.0.join("sh");
        fs::copy(sleep_bin, &user_bin).unwrap();
        fs::set_permissions(&user_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let canonical_user_bin = fs::canonicalize(&user_bin).unwrap();
        let user_bin_str = user_bin.to_str().unwrap().to_string();

        let mut child = Command::new(sh_bin)
            .args(["-c", "read _; exec \"$1\" 60", "_", &user_bin_str])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sh");
        let cpid = child.id();
        let mut stdin = child.stdin.take().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::read_link(format!("/proc/{cpid}/exe")).ok().as_deref()
            != Some(canonical_sh.as_path())
        {
            assert!(Instant::now() < deadline, "child never settled on sh");
            std::thread::sleep(Duration::from_millis(10));
        }

        let uid_min = test_uid_min();
        let procfs = ProcFs::new(uid_min, "/nonexistent".into());
        let first = procfs.list();
        let before = first
            .iter()
            .find(|p| p.pid == cpid)
            .expect("child listed before exec");
        assert_eq!(before.comm, "sh");
        assert_eq!(before.exe, canonical_sh.to_string_lossy());
        assert!(before.system_exe, "expected root-owned sh");
        let start_time = before.start_time;

        // Release `read _` so the child execs the user-owned `sh` copy in-place.
        writeln!(stdin).unwrap();
        stdin.flush().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::read_link(format!("/proc/{cpid}/exe")).ok().as_deref()
            != Some(canonical_user_bin.as_path())
        {
            assert!(Instant::now() < deadline, "child never exec'd user binary");
            std::thread::sleep(Duration::from_millis(10));
        }

        let second = procfs.list();
        let after = second
            .iter()
            .find(|p| p.pid == cpid)
            .expect("child listed after exec");
        assert_eq!(after.start_time, start_time);
        assert_eq!(after.comm, "sh");
        assert_eq!(after.exe, canonical_user_bin.to_string_lossy());
        assert!(
            !after.system_exe,
            "expected user-owned binary to clear system_exe"
        );
        assert_eq!(after.argv0, user_bin_str);
        assert_eq!(after.cmdline, format!("{user_bin_str} 60"));

        let _ = child.kill();
        let _ = child.wait();
    });
}

#[test]
fn refreshes_cache_on_execve_same_binary_new_cmdline() {
    run_as_user("refreshes_cache_on_execve_same_binary_new_cmdline", || {
        use std::io::Write;
        use std::process::Stdio;

        let sh_bin = ["/bin/sh", "/usr/bin/sh"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
            .expect("sh binary available");
        let canonical_sh = fs::canonicalize(sh_bin).expect("canonical sh");

        let script = format!("read _; exec {sh_bin} -c 'read _' _ second-marker");
        let mut child = Command::new(sh_bin)
            .args(["-c", &script, "_", "first-marker"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sh");
        let cpid = child.id();
        let mut stdin = child.stdin.take().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while !fs::read(format!("/proc/{cpid}/cmdline"))
            .map(|b| String::from_utf8_lossy(&b).contains("first-marker"))
            .unwrap_or(false)
        {
            assert!(
                Instant::now() < deadline,
                "child never showed first-marker in cmdline"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let uid_min = test_uid_min();
        let procfs = ProcFs::new(uid_min, "/nonexistent".into());
        let first = procfs.list();
        let before = first
            .iter()
            .find(|p| p.pid == cpid)
            .expect("child listed before exec");
        assert_eq!(before.comm, "sh");
        assert_eq!(before.exe, canonical_sh.to_string_lossy());
        assert!(before.cmdline.contains("first-marker"));
        let start_time = before.start_time;

        // Release the first `read _` while keeping stdin open so the second `read _` blocks.
        writeln!(stdin).unwrap();
        stdin.flush().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::read(format!("/proc/{cpid}/cmdline"))
            .map(|b| {
                let s = String::from_utf8_lossy(&b);
                s.contains("first-marker") || !s.contains("second-marker")
            })
            .unwrap_or(true)
        {
            assert!(
                Instant::now() < deadline,
                "child never exec'd with second-marker"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let second = procfs.list();
        let after = second
            .iter()
            .find(|p| p.pid == cpid)
            .expect("child listed after exec");
        assert_eq!(after.start_time, start_time);
        assert_eq!(after.comm, "sh");
        assert_eq!(after.exe, canonical_sh.to_string_lossy());
        assert!(
            after.cmdline.contains("second-marker"),
            "expected updated cmdline, got: {}",
            after.cmdline
        );
        assert!(
            !after.cmdline.contains("first-marker"),
            "expected stale cmdline to be replaced, got: {}",
            after.cmdline
        );

        let _ = child.kill();
        let _ = child.wait();
    });
}

#[test]
fn applies_autostart_masking_without_mutating_cache() {
    run_as_user("applies_autostart_masking_without_mutating_cache", || {
        let uid_min = test_uid_min();
        let child = spawn_paused_user_child();
        let cpid = child.pid();

        let dir =
            std::env::temp_dir().join(format!("deepwork-autostart-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let procfs = ProcFs::new(uid_min, dir.clone());
        assert!(procfs.list().iter().any(|p| p.pid == cpid));
        {
            let mut known = procfs.known.lock().unwrap();
            let entry = known.get_mut(&cpid).unwrap();
            entry.proc.system_exe = true;
            entry.proc.app_id = Some("org.example.Demo".to_string());
            entry.proc.app_unit = Some("app-org.example.Demo-1.scope".to_string());
        }

        let before = procfs.list();
        assert_eq!(
            before
                .iter()
                .find(|p| p.pid == cpid)
                .unwrap()
                .app_unit
                .as_deref(),
            Some("app-org.example.Demo-1.scope")
        );

        let desktop = dir.join("org.example.Demo.desktop");
        let prev_mtime = fs::metadata(&dir).unwrap().modified().ok();
        std::thread::sleep(Duration::from_millis(15));
        fs::write(&desktop, "[Desktop Entry]\n").unwrap();
        if fs::metadata(&dir).unwrap().modified().ok() == prev_mtime {
            *procfs.autostart_cache.lock().unwrap() = None;
        }

        let masked = procfs.list();
        assert_eq!(
            masked.iter().find(|p| p.pid == cpid).unwrap().app_unit,
            None
        );
        // Raw cached entry remains unmasked.
        assert_eq!(
            procfs
                .known
                .lock()
                .unwrap()
                .get(&cpid)
                .unwrap()
                .proc
                .app_unit
                .as_deref(),
            Some("app-org.example.Demo-1.scope")
        );

        let prev_mtime = fs::metadata(&dir).unwrap().modified().ok();
        std::thread::sleep(Duration::from_millis(15));
        fs::remove_file(&desktop).unwrap();
        if fs::metadata(&dir).unwrap().modified().ok() == prev_mtime {
            *procfs.autostart_cache.lock().unwrap() = None;
        }

        let unmasked = procfs.list();
        assert_eq!(
            unmasked
                .iter()
                .find(|p| p.pid == cpid)
                .unwrap()
                .app_unit
                .as_deref(),
            Some("app-org.example.Demo-1.scope")
        );

        let _ = fs::remove_dir_all(&dir);
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_list_ticks() {
    const TICKS: usize = 50;
    let uid_min = test_uid_min();

    let start_uncached = Instant::now();
    let mut uncached_count = 0usize;
    for _ in 0..TICKS {
        let dir = fs::read_dir("/proc").unwrap();
        uncached_count += dir
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter_map(|pid| read_proc(pid, uid_min))
            .count();
    }
    let uncached_elapsed = start_uncached.elapsed();

    let procfs = ProcFs::new(uid_min, "/nonexistent".into());
    let _ = procfs.list(); // warm cache
    let start_cached = Instant::now();
    let mut cached_count = 0usize;
    for _ in 0..TICKS {
        cached_count += procfs.list().len();
    }
    let cached_elapsed = start_cached.elapsed();

    eprintln!(
        "uncached ({TICKS} ticks, {uncached_count} procs): {uncached_elapsed:?} | cached ({TICKS} ticks, {cached_count} procs): {cached_elapsed:?} | speedup: {:.2}x",
        uncached_elapsed.as_secs_f64() / cached_elapsed.as_secs_f64()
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

#[test]
fn parses_flatpak_info_application_name() {
    let valid = "\
[Application]
name=org.mozilla.firefox
runtime=org.freedesktop.Platform/x86_64/23.08

[Instance]
name=ignored.other.Name
";
    assert_eq!(flatpak_info_app_name(valid), Some("org.mozilla.firefox"));

    let wrong_section = "\
[Instance]
name=org.mozilla.firefox
";
    assert_eq!(flatpak_info_app_name(wrong_section), None);
    assert_eq!(flatpak_info_app_name("[Application]\nname=\n"), None);
}

#[test]
fn verifies_flatpak_and_snap_sandboxes_from_mountinfo() {
    let base = std::env::temp_dir().join(format!(
        "deepwork-linux-proc-sandbox-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let uid = fs::metadata(&base).unwrap().uid();
    let wrong_uid = uid.wrapping_add(1);

    // --- Flatpak ---
    let fp_root = base.join("flatpak");
    let app_files = fp_root.join("app/org.mozilla.firefox/x86_64/stable/abcdef/files");
    fs::create_dir_all(&app_files).unwrap();
    let canonical_fp_root = fs::canonicalize(&fp_root).unwrap();
    let fp_root_str = canonical_fp_root.to_str().unwrap();

    let fp_info = "[Application]\nname=org.mozilla.firefox\n";
    let fp_mountinfo = format!(
        "50 40 8:1 {fp_root_str}/app/org.mozilla.firefox/x86_64/stable/abcdef/files /app ro,nosuid,nodev - ext4 /dev/sda1 rw\n"
    );
    assert!(verify_flatpak_sandbox(
        "org.mozilla.firefox",
        fp_info,
        &fp_mountinfo,
        &fp_root,
        Some(&app_files),
        uid,
    ));

    // Btrfs subvolume prefix in mountinfo root is stripped using super_options.
    let fp_btrfs_mountinfo = format!(
        "50 40 0:30 /@{fp_root_str}/app/org.mozilla.firefox/x86_64/stable/abcdef/files /app ro,nosuid,nodev - btrfs /dev/sda2 rw,subvol=/@\n"
    );
    assert!(verify_flatpak_sandbox(
        "org.mozilla.firefox",
        fp_info,
        &fp_btrfs_mountinfo,
        &fp_root,
        Some(&app_files),
        uid,
    ));

    // Wrong UID (simulating user-installed ~/.local/share/flatpak) fails.
    assert!(!verify_flatpak_sandbox(
        "org.mozilla.firefox",
        fp_info,
        &fp_mountinfo,
        &fp_root,
        Some(&app_files),
        wrong_uid,
    ));

    // Mismatched .flatpak-info name fails.
    assert!(!verify_flatpak_sandbox(
        "org.mozilla.firefox",
        "[Application]\nname=com.other.App\n",
        &fp_mountinfo,
        &fp_root,
        Some(&app_files),
        uid,
    ));

    // Untrusted tmpfs or spoofed prefix fails.
    let spoofed_tmpfs = format!(
        "50 40 0:99 {fp_root_str}/app/org.mozilla.firefox/x86_64/stable/abcdef/files /app ro - tmpfs tmpfs rw\n"
    );
    assert!(!verify_flatpak_sandbox(
        "org.mozilla.firefox",
        fp_info,
        &spoofed_tmpfs,
        &fp_root,
        Some(&app_files),
        uid,
    ));
    let spoofed_prefix = format!(
        "50 40 8:1 /tmp/fake{fp_root_str}/app/org.mozilla.firefox/x86_64/stable/abcdef/files /app ro - ext4 /dev/sda1 rw\n"
    );
    assert!(!verify_flatpak_sandbox(
        "org.mozilla.firefox",
        fp_info,
        &spoofed_prefix,
        &fp_root,
        Some(&app_files),
        uid,
    ));

    // Mismatched /proc/<pid>/root/app inode fails.
    let decoy_app = base.join("decoy-app");
    fs::create_dir_all(&decoy_app).unwrap();
    assert!(!verify_flatpak_sandbox(
        "org.mozilla.firefox",
        fp_info,
        &fp_mountinfo,
        &fp_root,
        Some(&decoy_app),
        uid,
    ));

    // --- Snap ---
    let snap_root = base.join("snap");
    let snap_rev = snap_root.join("obsidian/42");
    fs::create_dir_all(&snap_rev).unwrap();
    let canonical_snap_root = fs::canonicalize(&snap_root).unwrap();
    let snap_root_str = canonical_snap_root.to_str().unwrap();

    // Strict snap: squashfs `/` + squashfs `/snap/<pkg>/<rev>`.
    let strict_snap_mountinfo = format!(
        "10 1 7:1 / / ro,relatime - squashfs /dev/loop1 ro\n\
         20 10 7:2 / {snap_root_str}/obsidian/42 ro,nodev,relatime shared:2 - squashfs /dev/loop2 ro\n"
    );
    assert!(verify_snap_sandbox(
        "obsidian",
        "obsidian",
        "/usr/bin/env",
        false,
        &strict_snap_mountinfo,
        &snap_root,
        uid,
    ));

    // Classic snap: ext4 `/` + root-owned exe under snap mount + squashfs `/snap/<pkg>/<rev>`.
    let classic_snap_mountinfo = format!(
        "10 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n\
         20 10 7:2 / {snap_root_str}/obsidian/42 ro,nodev,relatime shared:2 - squashfs /dev/loop2 ro\n"
    );
    assert!(verify_snap_sandbox(
        "obsidian",
        "obsidian",
        &format!("{snap_root_str}/obsidian/42/obsidian"),
        true,
        &classic_snap_mountinfo,
        &snap_root,
        uid,
    ));

    // Spoofed user scope on a host where `/snap/obsidian/42` is mounted: ext4 `/` + non-snap exe -> REJECTED!
    assert!(!verify_snap_sandbox(
        "obsidian",
        "obsidian",
        "/usr/bin/game",
        true,
        &classic_snap_mountinfo,
        &snap_root,
        uid,
    ));
    // Non-root-owned exe even with matching path string -> REJECTED!
    assert!(!verify_snap_sandbox(
        "obsidian",
        "obsidian",
        &format!("{snap_root_str}/obsidian/42/obsidian"),
        false,
        &classic_snap_mountinfo,
        &snap_root,
        uid,
    ));
    // Non-squashfs mount at `/snap/obsidian/42` -> REJECTED!
    let fake_snap_fs = format!(
        "10 1 7:1 / / ro,relatime - squashfs /dev/loop1 ro\n\
         20 10 8:1 / {snap_root_str}/obsidian/42 ro,nodev,relatime - ext4 /dev/sda1 rw\n"
    );
    assert!(!verify_snap_sandbox(
        "obsidian",
        "obsidian",
        "/usr/bin/env",
        false,
        &fake_snap_fs,
        &snap_root,
        uid,
    ));
    // Wrong UID owner -> REJECTED!
    assert!(!verify_snap_sandbox(
        "obsidian",
        "obsidian",
        "/usr/bin/env",
        false,
        &strict_snap_mountinfo,
        &snap_root,
        wrong_uid,
    ));

    let _ = fs::remove_dir_all(&base);
}

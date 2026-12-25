use std::io::Write;
use std::os::unix::fs::symlink;
use std::process::{Command, Stdio};
use std::time::Instant;

use deepwork_core::model::is_canonical_linux_path;
use deepwork_core::testing::temp_dir;

use super::super::tests::{as_user, make_fifo, uid, wait_for};
use super::*;

fn table(uid_min: u32) -> ProcFs {
    ProcFs::new(uid_min, "/nonexistent".into())
}

fn find(table: &ProcFs, pid: u32) -> Option<Proc> {
    table.list().into_iter().find(|p| p.pid == pid)
}

/// A child process that does nothing, or only sets itself up before.
struct Idle(libc::pid_t);

impl Idle {
    fn new(set_up: impl FnOnce()) -> Self {
        // SAFETY: the child only makes system calls until it is killed.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            set_up();
            loop {
                // SAFETY: plain system call.
                unsafe { libc::pause() };
            }
        }
        Self(pid)
    }

    fn pid(&self) -> u32 {
        self.0.try_into().unwrap()
    }

    /// The signal that ended it.
    fn ended_by(&self) -> Option<i32> {
        let mut status = 0;
        // SAFETY: our own child.
        let pid = unsafe { libc::waitpid(self.0, &raw mut status, libc::WNOHANG) };
        (pid == self.0 && libc::WIFSIGNALED(status)).then(|| libc::WTERMSIG(status))
    }
}

impl Drop for Idle {
    fn drop(&mut self) {
        // SAFETY: our own child; harmless if it was already reaped.
        unsafe {
            libc::kill(self.0, libc::SIGKILL);
            libc::waitpid(self.0, std::ptr::null_mut(), 0);
        }
    }
}

#[test]
fn parses_stat_fields() {
    for (stat, expected) in [
        (
            "42 (firefox) S 10 42 42 0 -1 4194304 1 0 0 0 0 0 0 0 20 0 1 0 123456 0 0",
            Some(("firefox", 10, 123_456)),
        ),
        (
            "99 (Web (Content) 2) R 77 99 99 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 987654321 0",
            Some(("Web (Content) 2", 77, 987_654_321)),
        ),
        ("malformed", None),
        ("1 )(", None),
        ("1 (short) S 2", None),
    ] {
        let parsed = parse_stat(stat);
        let parsed = parsed
            .as_ref()
            .map(|(comm, ppid, start)| (comm.as_str(), *ppid, *start));
        assert_eq!(parsed, expected);
    }
}

#[test]
fn only_peoples_processes_are_listed() {
    for person in [1000, 60_001 /* systemd-homed */, 1_234_567] {
        assert!(is_user_account(person, 1000));
    }
    for service in [0, 33, 999, 61_184, 65_534, 65_535] {
        assert!(!is_user_account(service, 1000), "{service}");
    }
    // Tests that filter every user still never touch root.
    assert!(is_user_account(5, 0) && !is_user_account(0, 0));

    let table = table(1000);
    let listed = table.list();
    assert!(listed.iter().all(|p| !p.privileged && p.start_time > 0));
    if fs::metadata("/proc/1").unwrap().uid() == 0 {
        assert!(!listed.iter().any(|p| p.pid == 1));
    }
    assert!(self::table(u32::MAX).list().is_empty());
}

#[test]
fn processes_are_looked_up_again_when_they_change() {
    as_user(|| {
        let dir = temp_dir();
        let shell = fs::canonicalize("/bin/sh").unwrap();
        let shell = shell.to_str().unwrap();
        // Another program that is called `sh`, but not root's.
        let own = dir.join("sh").to_str().unwrap().to_string();
        fs::copy("/bin/sleep", &own).unwrap();
        let script = "read _; echo renamed > /proc/$$/comm; read _; exec /bin/sh -c \"$1\" _ $2";
        let then = "read _; exec \"$1\" 60";
        let mut child = Command::new("/bin/sh")
            .args(["-c", script, "_", then, &own])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let table = table(uid());
        let args = |parts: &[&str]| parts.join(" ");
        let first = args(&["/bin/sh -c", script, "_", then, &own]);
        let mut start_time = None;
        for (i, (comm, exe, cmdline)) in [
            ("sh", shell, first.clone()),
            ("renamed", shell, first),
            ("sh", shell, args(&["/bin/sh -c", then, "_", &own])),
            ("sh", &own, args(&[&own, "60"])),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                writeln!(input).unwrap();
            }
            let expected = (comm, exe, cmdline.as_str());
            let is_there = |p: &Proc| (p.comm.as_str(), p.exe.as_str(), &*p.cmdline) == expected;
            wait_for(|| find(&table, child.id()).is_some_and(|p| is_there(&p)));
            let p = find(&table, child.id()).unwrap();
            assert!(is_canonical_linux_path(&p.exe));
            assert_eq!(p.system_exe, exe != own);
            assert_eq!(Some(&*p.argv0), cmdline.split(' ').next());
            assert_eq!(*start_time.get_or_insert(p.start_time), p.start_time);
            assert_eq!(p.ppid, std::process::id());

            // Until then only its parent is looked up.
            let edit = |edit: fn(&mut Proc)| {
                edit(&mut table.known.lock().unwrap().get_mut(&child.id()).unwrap().1);
            };
            edit(|p| (p.exe, p.ppid) = ("remembered".into(), 9));
            let p = find(&table, child.id()).unwrap();
            assert_eq!((&*p.exe, p.ppid), ("remembered", std::process::id()));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(find(&table, child.id()).is_none());
        assert!(!table.known.lock().unwrap().contains_key(&child.id()));
    });
}

/// What the system starts at login isn't an app that somebody opened. Only an
/// administrator's program can be that, whatever id it has.
#[test]
fn autostart_programs_arent_apps() {
    as_user(|| {
        let child = Idle::new(|| {});
        let dir = temp_dir();
        let table = ProcFs::new(uid(), dir.to_path_buf());
        table.list();
        let edit = |edit: fn(&mut Proc)| {
            edit(&mut table.known.lock().unwrap().get_mut(&child.pid()).unwrap().1);
        };
        edit(|p| {
            p.system_exe = true;
            p.app_id = Some("org.example.Demo".into());
            p.app_unit = Some("app-org.example.Demo-1.scope".into());
        });
        let is_app = || find(&table, child.pid()).unwrap().app_unit.is_some();
        let desktop_file = dir.join("org.example.Demo.desktop");
        assert!(is_app());
        std::thread::sleep(std::time::Duration::from_millis(15));
        fs::write(&desktop_file, "[Desktop Entry]\n").unwrap();
        assert!(!is_app());
        edit(|p| p.system_exe = false);
        assert!(is_app());
        edit(|p| p.system_exe = true);
        std::thread::sleep(std::time::Duration::from_millis(15));
        fs::remove_file(&desktop_file).unwrap();
        assert!(is_app());
    });
}

/// A program can make itself non-dumpable, which turns the files in its
/// `/proc` folder root's; the folder itself still says whose it is.
#[test]
fn non_dumpable_programs_stay_their_users() {
    let child = Idle::new(|| {
        // SAFETY: plain system call.
        unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
    });
    wait_for(|| {
        fs::metadata(format!("/proc/{}/status", child.0))
            .unwrap()
            .uid()
            == 0
    });
    assert_eq!(identity(child.pid()).unwrap().uid, uid());
}

#[test]
fn only_the_listed_process_is_ended() {
    let user = if uid() == 0 { 1000 } else { uid() };
    let child = Idle::new(|| {
        // SAFETY: plain system calls.
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            libc::setuid(user);
        }
    });
    wait_for(|| identity(child.pid()).unwrap().uid == user);
    let start_time = identity(child.pid()).unwrap().start_time;
    // Another process that got the same id, an unknown one, and a service.
    for (start_time, uid_min) in [(start_time + 1, user), (0, user), (start_time, user + 1)] {
        let process = make!(Proc, pid: child.pid(), start_time: start_time);
        table(uid_min).terminate(&[process], true);
    }
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(child.ended_by(), None);
    let process = make!(Proc, pid: child.pid(), start_time: start_time);
    table(user).terminate(&[process], false);
    wait_for(|| child.ended_by() == Some(libc::SIGTERM));
}

#[test]
fn small_files_are_read_and_nothing_else() {
    let dir = temp_dir();
    let read = |path: &Path| read_small_file(path).map(|(_, content)| content);
    let start = Instant::now();
    let file = dir.join("file");
    for (size, fits) in [(10, true), (64 * 1024, true), (64 * 1024 + 1, false)] {
        let content = vec![b'x'; size];
        fs::write(&file, &content).unwrap();
        assert_eq!(read(&file), fits.then_some(content));
    }
    fs::write(&file, "x").unwrap();
    symlink(&file, dir.join("link")).unwrap();
    make_fifo(&dir.join("fifo"));
    for other in [
        dir.join("link"),
        dir.join("fifo"),
        dir.join("none"),
        "/dev/zero".into(),
    ] {
        assert_eq!(read(&other), None, "{other:?}");
    }
    assert_eq!(read(&dir), None);
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
}

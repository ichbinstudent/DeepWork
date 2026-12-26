use std::net::Shutdown;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread;

use deepwork_core::testing::{TempDir, rows, temp_dir};

use super::super::tests::{as_user, uid};
use super::*;

/// Linux never gives out process ids this high. The guard looks up the owner
/// of each window it closes, so a made-up id must not be a real process.
const NO_SUCH_PID: u32 = 1 << 23;

const ROOT: u32 = 0x100;
const XRES: u8 = 148;

/// What a pretend X server shows.
#[derive(Clone)]
struct Screen {
    /// Id, title and process of each window. An older program's title starts
    /// with `old:`.
    windows: Vec<(u32, &'static str, u32)>,
    /// `None` if there is no window manager that tells.
    active: Option<u32>,
    /// The version of X-Resource.
    xres: Option<(u16, u16)>,
    is_xwayland: bool,
    /// Accepts connections, but says nothing.
    hangs: bool,
}

const SCREEN: Screen = Screen {
    windows: vec![],
    active: Some(0),
    xres: Some((1, 2)),
    is_xwayland: false,
    hangs: false,
};

struct Server {
    path: PathBuf,
    log: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    fn start(path: PathBuf, screen: Screen) -> Self {
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let (log, stop): (Arc<Mutex<Vec<String>>>, Arc<AtomicBool>) = Default::default();
        let (thread_log, stopped) = (log.clone(), stop.clone());
        let thread = thread::spawn(move || {
            let mut clients = Vec::new();
            for client in listener.incoming().map_while(Result::ok) {
                if stopped.load(SeqCst) {
                    break;
                }
                let (stream, screen, log) = (
                    client.try_clone().unwrap(),
                    screen.clone(),
                    thread_log.clone(),
                );
                log.lock().unwrap().push("connected".into());
                clients.push((client, thread::spawn(move || screen.serve(stream, &log))));
            }
            for (client, thread) in clients {
                // What was sent before that is still answered.
                let _ = client.shutdown(Shutdown::Read);
                let _ = thread.join().unwrap();
            }
        });
        Self {
            path,
            log,
            stop,
            thread: Some(thread),
        }
    }

    /// What it was asked.
    fn stop(mut self) -> Vec<String> {
        self.end();
        std::mem::take(&mut *self.log.lock().unwrap())
    }

    fn end(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.store(true, SeqCst);
            let _ = UnixStream::connect(&self.path);
            let _ = fs::remove_file(&self.path);
            thread.join().unwrap();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.end();
    }
}

impl Screen {
    fn serve(&self, mut stream: UnixStream, log: &Mutex<Vec<String>>) -> io::Result<()> {
        const ATOMS: [&str; 6] = [
            "_NET_ACTIVE_WINDOW",
            "_NET_CLIENT_LIST",
            "_NET_CLOSE_WINDOW",
            "_NET_WM_NAME",
            "UTF8_STRING",
            "WM_NAME",
        ];
        let log = |text: String| log.lock().unwrap().push(text);
        let u16_at =
            |bytes: &[u8], at: usize| usize::from(bytes[at]) | usize::from(bytes[at + 1]) << 8;
        let mut hello = [0; 12];
        stream.read_exact(&mut hello)?;
        assert_eq!(hello[..6], [b'l', 0, 11, 0, 0, 0]);
        let mut auth = vec![0; padded(u16_at(&hello, 6)) + padded(u16_at(&hello, 8))];
        stream.read_exact(&mut auth)?;
        if !auth.is_empty() {
            log(String::from_utf8(auth).unwrap().replace('\0', " "));
        }
        if self.hangs {
            stream.read_exact(&mut hello)?;
        }
        // One screen, a vendor of 3 letters and 2 pixmap formats.
        let mut setup = vec![0; 32 + 4 + 16];
        (setup[16], setup[20], setup[21]) = (3, 1, 2);
        setup.extend(words(&[ROOT, 0]));
        stream
            .write_all(&[&[1, 0, 11, 0, 0, 0, (setup.len() / 4) as u8, 0], &setup[..]].concat())?;
        loop {
            let mut head = [0; 4];
            stream.read_exact(&mut head)?;
            let mut body = vec![0; u16_at(&head, 2) * 4 - 4];
            stream.read_exact(&mut body)?;
            let at = |i: usize| word(&body, i * 4).unwrap();
            let name = || String::from_utf8_lossy(&body[4..4 + body[0] as usize]).into_owned();
            // The second byte, the words after the length, and what follows.
            let (detail, fields, data) = match head[0] {
                INTERN_ATOM => {
                    log(format!("atom {}", name()));
                    let atom = ATOMS.iter().position(|atom| *atom == name());
                    let known = !(name() == "_NET_ACTIVE_WINDOW" && self.active.is_none());
                    (
                        0,
                        vec![atom.filter(|_| known).map_or(0, |atom| atom as u32 + 1)],
                        vec![],
                    )
                }
                QUERY_EXTENSION => {
                    log(format!("extension {}", name()));
                    let there = match &*name() {
                        "XWAYLAND" => self.is_xwayland,
                        name => name == "X-Resource" && self.xres.is_some(),
                    };
                    (0, vec![u32::from(there) | u32::from(XRES) << 8], vec![])
                }
                GET_PROPERTY => {
                    let window = self.windows.iter().find(|w| w.0 == at(0));
                    let title = window.map_or("", |w| w.1);
                    let old = title.strip_prefix("old:");
                    let (bits, value) = match ATOMS[at(1) as usize - 1] {
                        "_NET_ACTIVE_WINDOW" => (32, words(&[self.active.unwrap()])),
                        "_NET_CLIENT_LIST" => (
                            32,
                            self.windows
                                .iter()
                                .flat_map(|w| w.0.to_le_bytes())
                                .collect(),
                        ),
                        "_NET_WM_NAME" if old.is_none() => (8, title.as_bytes().to_vec()),
                        "WM_NAME" => (8, old.unwrap_or_default().into()),
                        _ => (0, vec![]),
                    };
                    let length = value.len() as u32 * 8 / u32::from(bits).max(1);
                    (bits, vec![0, 0, length], value)
                }
                SEND_EVENT => {
                    assert_eq!((at(0), at(1)), (ROOT, ROOT_EVENTS));
                    // A message about a window, 32 bits each, to close it, from
                    // a tool.
                    assert_eq!(body[8..12], [33, 32, 0, 0]);
                    assert_eq!([at(4), at(5), at(6)], [3, 0, 2]);
                    log(format!("close {:x}", at(3)));
                    continue;
                }
                XRES if head[1] == XRES_QUERY_VERSION => {
                    let (major, minor) = self.xres.unwrap();
                    (0, vec![u32::from(major) | u32::from(minor) << 16], vec![])
                }
                XRES => {
                    assert_eq!(
                        (head[1], at(0), at(2)),
                        (XRES_QUERY_CLIENT_IDS, 1, LOCAL_PID)
                    );
                    log(format!("process of {:x}", at(1)));
                    let pid = self.windows.iter().find(|w| w.0 == at(1)).map(|w| w.2);
                    // Another kind of id of 3 bytes comes first.
                    let mut ids = words(&[at(1), 1, 3, 0xaa_bb_cc]);
                    ids.extend(
                        pid.iter()
                            .flat_map(|pid| words(&[at(1), LOCAL_PID, 4, *pid])),
                    );
                    (0, vec![1 + u32::from(pid.is_some())], ids)
                }
                other => panic!("unexpected request {other}"),
            };
            let mut reply = vec![1, detail, 0, 0];
            reply.extend(words(&[data.len().div_ceil(4) as u32]));
            reply.extend(words(&fields));
            reply.resize(32, 0);
            reply.extend(&data);
            reply.resize(padded(reply.len()), 0);
            // An event that nobody asked for comes first.
            stream.write_all(&[&[2; 32], &reply[..]].concat())?;
        }
    }
}

struct Test {
    dir: TempDir,
    guard: X11WindowGuard,
}

impl Test {
    /// A guard for display `:5`.
    fn new() -> Self {
        let dir = temp_dir();
        let mut guard = X11WindowGuard::new(0);
        guard.sockets = dir.to_path_buf();
        guard.find = Box::new(|| vec![display(":5")]);
        Self { dir, guard }
    }

    fn serve(&self, screen: Screen) -> Server {
        Server::start(self.dir.join("X5"), screen)
    }

    /// The titles of the windows that it closes.
    fn close(&mut self) -> Vec<String> {
        let closed = self
            .guard
            .close_matching(&[("*sports*".into(), "Focus".into())]);
        assert!(
            closed
                .iter()
                .all(|w| w.rule == "*sports*" && w.block == "Focus")
        );
        closed.into_iter().map(|w| w.title).collect()
    }

    fn foreground(&mut self) -> Option<Vec<u32>> {
        self.guard
            .foreground_pids()
            .map(|pids| pids.into_iter().collect())
    }
}

fn display(name: &str) -> Display {
    Display::new(name, None, None).unwrap()
}

/// How often something is in a log.
fn count(log: &[String], text: &str) -> usize {
    log.iter().filter(|line| line.contains(text)).count()
}

#[test]
fn matching_windows_are_closed_over_one_connection() {
    let mut test = Test::new();
    let firefox = NO_SUCH_PID + 1;
    test.guard.own_pid = 9999;
    let server = test.serve(Screen {
        windows: vec![
            (0x301, "ESPN Sports Live - Firefox", firefox),
            (0x302, "Rust Docs - Firefox", firefox),
            (0x303, "DeepWork - *sports* settings", 9999),
            (0x304, "old:Sports Chat", NO_SUCH_PID + 2),
            (0x305, "", NO_SUCH_PID + 3),
        ],
        active: Some(0x302),
        ..SCREEN
    });
    for _ in 0..3 {
        assert_eq!(test.foreground(), Some(vec![firefox]));
        assert_eq!(test.close(), ["ESPN Sports Live - Firefox", "Sports Chat"]);
    }
    assert!(test.guard.available() && test.guard.supports_foreground_pids());
    // Everything about the server is asked once, and the processes only of
    // windows that matter. What a window says about its process doesn't count.
    let atoms = "_NET_ACTIVE_WINDOW _NET_CLIENT_LIST _NET_CLOSE_WINDOW WM_CHANGE_STATE _NET_WM_NAME UTF8_STRING WM_NAME";
    let mut expected = vec!["connected".to_string(), "extension XWAYLAND".into()];
    expected.extend(atoms.split(' ').map(|atom| format!("atom {atom}")));
    expected.push("extension X-Resource".into());
    for _ in 0..3 {
        let tick = [
            "process of 302",
            "process of 301",
            "process of 303",
            "process of 304",
            "close 301",
            "close 304",
        ];
        expected.extend(tick.map(String::from));
    }
    assert_eq!(server.stop(), expected);
}

/// Then all blocked programs count as used, not none.
#[test]
fn the_foreground_is_unknown_unless_the_server_is_sure() {
    let window = |pid| Screen {
        windows: vec![(0x301, "Sports", pid)],
        active: Some(0x301),
        ..SCREEN
    };
    for (screen, pids) in [
        (window(4242), Some(vec![4242])),
        (
            Screen {
                active: Some(0),
                ..window(4242)
            },
            Some(vec![]),
        ),
        (
            Screen {
                active: None,
                ..window(4242)
            },
            None,
        ),
        (
            Screen {
                xres: None,
                ..window(4242)
            },
            None,
        ),
        (
            Screen {
                xres: Some((1, 1)),
                ..window(4242)
            },
            None,
        ),
        (
            Screen {
                active: Some(0x302),
                ..window(4242)
            },
            None,
        ), // another computer's
        (window(u32::MAX), None),
    ] {
        let mut test = Test::new();
        let _server = test.serve(screen);
        assert_eq!(test.foreground(), pids);
    }
    let mut test = Test::new();
    assert_eq!(test.foreground(), None);
    test.guard.find = Box::new(Vec::new);
    assert_eq!(test.foreground(), None);
    // A window of an unknown program is closed, though.
    let mut test = Test::new();
    let server = test.serve(Screen {
        xres: None,
        ..window(1)
    });
    assert_eq!(test.close(), ["Sports"]);
    assert_eq!(count(&server.stop(), "close 301"), 1);
}

#[test]
fn a_restarted_server_is_found_again() {
    let mut test = Test::new();
    let window = |title, pid| Screen {
        windows: vec![(0x301, title, pid)],
        active: Some(0x301),
        ..SCREEN
    };
    let first = test.serve(window("Editor", NO_SUCH_PID + 1));
    assert_eq!(test.foreground(), Some(vec![NO_SUCH_PID + 1]));
    assert_eq!(count(&first.stop(), "connected"), 1);
    let second = test.serve(window("Sports Stream", NO_SUCH_PID + 2));
    assert_eq!(test.foreground(), Some(vec![NO_SUCH_PID + 2]));
    assert!(
        test.guard.displays.is_none(),
        "there may be other displays, too"
    );
    assert_eq!(test.close(), ["Sports Stream"]);
    assert_eq!(count(&second.stop(), "connected"), 1);
    // One that is gone for good.
    assert_eq!(test.foreground(), None);
    assert!(test.guard.connections.is_empty() && test.close().is_empty());
}

#[test]
fn a_server_that_hangs_is_left_alone_for_a_while() {
    let mut test = Test::new();
    test.guard.timeout = Duration::from_millis(80);
    test.guard.backoff = Duration::from_millis(250);
    let hanging = test.serve(Screen {
        hangs: true,
        ..SCREEN
    });
    assert_eq!(test.foreground(), None);
    let paused = Instant::now();
    assert_eq!(test.foreground(), None);
    assert!(test.close().is_empty());
    assert!(paused.elapsed() < Duration::from_millis(40));
    assert_eq!(count(&hanging.stop(), "connected"), 1);
    let _server = test.serve(SCREEN);
    thread::sleep(Duration::from_millis(270));
    assert_eq!(test.foreground(), Some(vec![]));
}

/// KWin and GNOME Shell make the socket and start XWayland on a connection:
/// the display isn't X11, and has to be left alone once that's known.
#[test]
fn xwayland_is_recognized_and_left_alone() {
    for (uid, name, expected) in [
        (0, "Xwayland", Some(true)),
        (0, "Xorg", Some(false)),
        (0, "Xvfb", Some(false)),
        (1000, "Xwayland", Some(false)),
        (0, "kwin_wayland", None),
    ] {
        assert_eq!(is_xwayland(uid, name), expected);
    }
    let mut test = Test::new();
    assert!(!test.guard.available());
    let xwayland = test.serve(Screen {
        is_xwayland: true,
        ..SCREEN
    });
    for _ in 0..2 {
        assert!(!test.guard.available());
        assert_eq!(test.foreground(), None);
        assert!(test.close().is_empty());
    }
    assert_eq!(count(&xwayland.stop(), "connected"), 1);
    // An X server that starts later at the same place is found.
    let _server = test.serve(SCREEN);
    assert!(test.guard.available());
    assert_eq!(test.foreground(), Some(vec![]));
}

#[test]
fn displays_come_from_the_environment_or_from_programs() {
    // Of `DISPLAY`, `WAYLAND_DISPLAY` and `XDG_SESSION_TYPE`.
    let table = "
        :0        |           | x11     | 0
        :1.0      |           |         | 1
        :0        | wayland-0 | wayland | none
        :0        | wayland-0 |         | none
        :0        |           | Wayland | none
                  |           | tty     | none
        remote:0  |           | x11     | none
                  |           |         | no session";
    for [name, wayland, session, expected] in rows(table) {
        let displays = own_display(|variable| {
            let value = match variable {
                "DISPLAY" => name,
                "WAYLAND_DISPLAY" => wayland,
                "XDG_SESSION_TYPE" => session,
                _ => "/tmp/cookies",
            };
            Some(value.to_string())
        });
        let text = displays.map_or("no session".into(), |displays| {
            assert!(
                displays
                    .iter()
                    .all(|d| d.xauthority == Some("/tmp/cookies".into()))
            );
            displays
                .first()
                .map_or("none".into(), |display| display.number.clone())
        });
        assert_eq!(text, expected, "{name} {wayland} {session}");
    }
    for (name, number) in [
        (":99.0", Some("99")),
        ("unix:2", Some("2")),
        ("remote:0", None),
        ("", None),
        (":x", None),
    ] {
        let display = Display::new(name, None, None);
        assert_eq!(display.as_ref().map(|d| &*d.number), number);
    }
}

#[test]
fn peoples_displays_come_with_their_cookies() {
    as_user(|| {
        let dir = temp_dir();
        let home = dir.to_str().unwrap();
        fs::write(dir.join(".Xauthority"), "").unwrap();
        // A program that claims to be on Wayland can't hide a display.
        for (i, environment) in [
            "DISPLAY=:10 XDG_SESSION_TYPE=x11 HOME=~",
            "DISPLAY=:10.0 HOME=~",
            "DISPLAY=:11 HOME=~",
            "DISPLAY=:11 XAUTHORITY=/tmp/named",
            "DISPLAY=:20 WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland HOME=~",
            "DISPLAY=:21 HOME=/nonexistent",
            "WAYLAND_DISPLAY=wayland-0 HOME=~",
        ]
        .iter()
        .enumerate()
        {
            let process = dir.join(format!("{}", 100 + i));
            fs::create_dir(&process).unwrap();
            let environment = environment.replace('~', home).replace(' ', "\0");
            fs::write(process.join("environ"), environment).unwrap();
        }
        let cookies = Some(dir.join(".Xauthority"));
        let expected = [
            ("10", cookies.clone()),
            ("11", Some("/tmp/named".into())),
            ("20", cookies),
            ("21", None),
        ];
        let expected = expected.map(|(number, xauthority)| Display {
            number: number.into(),
            xauthority,
            uid: Some(uid()),
        });
        assert_eq!(peoples_displays(&dir, 0), expected);
        assert!(peoples_displays(&dir, uid() + 1).is_empty());
    });
}

/// `.Xauthority` entries with number, name and cookie.
fn cookies(entries: &[[&str; 3]]) -> Vec<u8> {
    let mut data = Vec::new();
    for [number, name, cookie] in entries {
        data.extend(256u16.to_be_bytes());
        for text in ["host", number, name, cookie] {
            data.extend((text.len() as u16).to_be_bytes());
            data.extend(text.as_bytes());
        }
    }
    data
}

#[test]
fn a_display_gets_its_own_cookie_from_its_users_file() {
    let entries = [
        ["", COOKIE, "for any display"],
        ["0", "XDM-AUTHORIZATION-1", "another kind"],
        ["0", COOKIE, "cookie0"],
        ["1", COOKIE, "cookie1"],
    ];
    let data = cookies(&entries);
    let find = |display| find_cookie(&data, display).map(|c| String::from_utf8(c).unwrap());
    assert_eq!(
        ["0", "1", "2"].map(find),
        [Some("cookie0".into()), Some("cookie1".into()), None]
    );
    assert_eq!(find_cookie(&data[..data.len() - 1], "1"), None);

    as_user(|| {
        let dir = temp_dir();
        let (file, link) = (dir.join("cookies"), dir.join("link"));
        fs::write(&file, cookies(&[["5", COOKIE, "canary-cookie"]])).unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let read = |path: &Path, uid| {
            let display = Display {
                uid,
                ..display(":5")
            };
            read_cookie(path, &display).is_some()
        };
        assert!(read(&file, Some(uid())) && read(&file, None));
        assert!(!read(&file, Some(uid() + 1)), "another user's");
        assert!(!read(&link, Some(uid())) && !read(&link, None));

        // It only goes to a server of the same user, or root's.
        let mut test = Test::new();
        let server = test.serve(SCREEN);
        for (user, answer) in [(uid() + 1, None), (uid(), Some(vec![]))] {
            let display = Display {
                xauthority: Some(file.clone()),
                uid: Some(user),
                ..display(":5")
            };
            test.guard.find = Box::new(move || vec![display.clone()]);
            test.guard.displays = None;
            assert_eq!(test.foreground(), answer);
        }
        assert_eq!(
            count(&server.stop(), &format!("{COOKIE}  canary-cookie")),
            1
        );
    });
}

/// A program can call itself anything. Only root's programs are what their file
/// name says.
#[test]
fn programs_that_pretend_to_be_part_of_the_desktop_arent_protected() {
    as_user(|| {
        let mut guard = X11WindowGuard::new(uid());
        guard.own_pid = 4;
        assert!(guard.is_protected(1) && guard.is_protected(4));
        assert!(!guard.is_protected(NO_SUCH_PID));
        let dir = temp_dir();
        let run = |guard: &X11WindowGuard, path: &Path| {
            let mut child = Command::new(path).stdin(Stdio::piped()).spawn().unwrap();
            let protected = guard.is_protected(child.id());
            let name = fs::read_to_string(format!("/proc/{}/comm", child.id())).unwrap();
            child.kill().unwrap();
            child.wait().unwrap();
            (name.trim().to_string(), protected)
        };
        // The short name is a link's, or it's a copy that belongs to the user.
        let (link, copy) = (dir.join("systemd"), dir.join("gnome-shell"));
        std::os::unix::fs::symlink("/bin/cat", &link).unwrap();
        fs::copy("/bin/cat", &copy).unwrap();
        assert_eq!(run(&guard, &link), ("systemd".into(), false));
        assert_eq!(run(&guard, &copy), ("gnome-shell".into(), false));
        let shell = fs::canonicalize("/bin/bash").unwrap();
        assert_eq!(run(&guard, &shell), ("bash".into(), true));
        // Services are never closed.
        guard.uid_min = uid() + 1;
        assert_eq!(run(&guard, &copy), ("gnome-shell".into(), true));
    });
}

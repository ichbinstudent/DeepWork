use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use super::*;

/// Runs `f` directly when already non-root, or re-execs this exact test as
/// UID/GID 1000 when running as root (e.g. in CI containers). This ensures
/// user-account discovery, non-root `.Xauthority` UID checks, and `SO_PEERCRED`
/// mismatch checks are exercised under a non-root UID rather than skipped or
/// bypassed by root exceptions.
fn run_as_user(test_name: &str, f: impl FnOnce()) {
    if current_euid() != 0 {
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

#[test]
fn env_session_classification_distinguishes_x11_from_wayland() {
    assert_eq!(
        classify_env_session(
            Some(":0"),
            None,
            Some("x11"),
            Some(PathBuf::from("/tmp/xauth"))
        ),
        Some(Some(X11Target {
            display: ":0".into(),
            xauthority: Some(PathBuf::from("/tmp/xauth")),
            uid: None,
        }))
    );
    // Wayland with XWayland DISPLAY must report unavailable (None), not X11.
    assert_eq!(
        classify_env_session(Some(":0"), Some("wayland-0"), Some("wayland"), None),
        Some(None)
    );
    assert_eq!(
        classify_env_session(Some(":0"), Some("wayland-0"), None, None),
        Some(None)
    );
    assert_eq!(
        classify_env_session(Some(":0"), None, Some("wayland"), None),
        Some(None)
    );
    // Empty environment defers to /proc discovery.
    assert_eq!(classify_env_session(None, None, None, None), None);
}

#[test]
fn parse_environ_extracts_x11_and_ignores_wayland_env_vars() {
    let x11_env = b"DISPLAY=:1\0XDG_SESSION_TYPE=x11\0XAUTHORITY=/run/user/1000/xauth\0";
    assert_eq!(
        parse_environ_x11_target(x11_env),
        Some(X11Target {
            display: ":1".into(),
            xauthority: Some(PathBuf::from("/run/user/1000/xauth")),
            uid: None,
        })
    );

    // Client-controlled WAYLAND_DISPLAY / XDG_SESSION_TYPE must not suppress DISPLAY;
    // XWayland exclusion is enforced by inspecting the X server peer on the socket.
    let wayland_env = b"DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0XDG_SESSION_TYPE=wayland\0";
    assert_eq!(
        parse_environ_x11_target(wayland_env),
        Some(X11Target {
            display: ":0".into(),
            xauthority: None,
            uid: None,
        })
    );
    assert_eq!(
        parse_environ_x11_target(b"WAYLAND_DISPLAY=wayland-0\0"),
        None
    );
}

#[test]
fn display_socket_path_parses_local_displays() {
    assert_eq!(
        display_socket_path(":0"),
        Some(PathBuf::from("/tmp/.X11-unix/X0"))
    );
    assert_eq!(
        display_socket_path(":99.0"),
        Some(PathBuf::from("/tmp/.X11-unix/X99"))
    );
    assert_eq!(
        display_socket_path("unix:2"),
        Some(PathBuf::from("/tmp/.X11-unix/X2"))
    );
    assert_eq!(display_socket_path("remote:0"), None);
    assert_eq!(display_socket_path(""), None);
}

#[test]
fn xauthority_cookie_parser_matches_display_number() {
    let mut raw = Vec::new();
    let push_entry = |buf: &mut Vec<u8>, num: &[u8], name: &[u8], cookie: &[u8]| {
        buf.extend_from_slice(&256u16.to_be_bytes()); // FamilyLocal
        buf.extend_from_slice(&4u16.to_be_bytes());
        buf.extend_from_slice(b"host");
        buf.extend_from_slice(&(num.len() as u16).to_be_bytes());
        buf.extend_from_slice(num);
        buf.extend_from_slice(&(name.len() as u16).to_be_bytes());
        buf.extend_from_slice(name);
        buf.extend_from_slice(&(cookie.len() as u16).to_be_bytes());
        buf.extend_from_slice(cookie);
    };
    push_entry(&mut raw, b"0", b"MIT-MAGIC-COOKIE-1", b"cookie0000000000");
    push_entry(&mut raw, b"1", b"MIT-MAGIC-COOKIE-1", b"cookie1111111111");

    let auth = parse_xauthority_cookie(&raw, "1").unwrap();
    assert_eq!(auth.name, b"MIT-MAGIC-COOKIE-1");
    assert_eq!(auth.data, b"cookie1111111111");
    assert!(parse_xauthority_cookie(&raw, "2").is_none());
}

#[derive(Clone)]
struct MockXResConfig {
    present: bool,
    major_opcode: u8,
    version: (u16, u16),
    /// Map from window XID -> optional list of `(mask, value_bytes)` entries returned by `XResQueryClientIds`.
    client_ids: HashMap<u32, Vec<(u32, Vec<u8>)>>,
}

impl Default for MockXResConfig {
    fn default() -> Self {
        Self {
            present: true,
            major_opcode: 148,
            version: (1, 2),
            client_ids: HashMap::new(),
        }
    }
}

fn xres_pid_entries(pid: u32) -> Vec<(u32, Vec<u8>)> {
    vec![(
        XRES_CLIENT_ID_MASK_LOCAL_CLIENT_PID,
        pid.to_le_bytes().to_vec(),
    )]
}

fn handle_mock_xres_request(
    s: &mut std::os::unix::net::UnixStream,
    xres: &MockXResConfig,
    minor_opcode: u8,
    rest: &[u8],
) {
    match minor_opcode {
        XRES_OP_QUERY_VERSION => {
            let mut reply = [0u8; 32];
            reply[0] = 1;
            reply[8..10].copy_from_slice(&xres.version.0.to_le_bytes());
            reply[10..12].copy_from_slice(&xres.version.1.to_le_bytes());
            s.write_all(&reply).unwrap();
        }
        XRES_OP_QUERY_CLIENT_IDS => {
            let num_specs = u32::from_le_bytes(rest[0..4].try_into().unwrap());
            assert_eq!(num_specs, 1);
            let xid = u32::from_le_bytes(rest[4..8].try_into().unwrap());
            let mask = u32::from_le_bytes(rest[8..12].try_into().unwrap());
            assert_eq!(mask, XRES_CLIENT_ID_MASK_LOCAL_CLIENT_PID);

            let entries = xres.client_ids.get(&xid).cloned().unwrap_or_default();
            let mut payload = Vec::new();
            for (entry_mask, val) in &entries {
                payload.extend_from_slice(&xid.to_le_bytes());
                payload.extend_from_slice(&entry_mask.to_le_bytes());
                payload.extend_from_slice(&(val.len() as u32).to_le_bytes());
                payload.extend_from_slice(val);
                payload.resize(payload.len() + pad4_delta(val.len()), 0);
            }
            let mut reply = vec![0u8; 32 + payload.len()];
            reply[0] = 1;
            reply[4..8].copy_from_slice(&((payload.len() / 4) as u32).to_le_bytes());
            reply[8..12].copy_from_slice(&(entries.len() as u32).to_le_bytes());
            reply[32..].copy_from_slice(&payload);
            s.write_all(&reply).unwrap();
        }
        other => panic!("unexpected XRes minor opcode {other}"),
    }
}

fn spawn_mock_active_window_server(
    sock_path: &Path,
    active_window: Option<u32>,
    spoofed_wm_pid: Option<u32>,
    xres: MockXResConfig,
) -> thread::JoinHandle<()> {
    let listener = UnixListener::bind(sock_path).unwrap();
    thread::spawn(move || {
        const ROOT: u32 = 0x100;
        const ATOM_ACTIVE_WINDOW: u32 = 200;
        const ATOM_NET_WM_PID: u32 = 201;

        let (mut s, _) = listener.accept().unwrap();
        let mut init = [0u8; 12];
        s.read_exact(&mut init).unwrap();
        assert_eq!(init[0], b'l');

        let mut setup = vec![0u8; 8 + 32 + 4];
        setup[0] = 1;
        let words = ((setup.len() - 8) / 4) as u16;
        setup[6..8].copy_from_slice(&words.to_le_bytes());
        setup[8 + 20] = 1; // 1 screen
        setup[8 + 32..8 + 36].copy_from_slice(&ROOT.to_le_bytes());
        s.write_all(&setup).unwrap();

        let mut atoms = HashMap::new();
        if active_window.is_some() {
            atoms.insert("_NET_ACTIVE_WINDOW", ATOM_ACTIVE_WINDOW);
        }
        atoms.insert("_NET_WM_PID", ATOM_NET_WM_PID);

        loop {
            let mut head = [0u8; 4];
            if s.read_exact(&mut head).is_err() {
                break;
            }
            let opcode = head[0];
            let minor = head[1];
            let req_words = u16::from_le_bytes([head[2], head[3]]) as usize;
            let mut rest = vec![0u8; req_words * 4 - 4];
            s.read_exact(&mut rest).unwrap();
            match opcode {
                OPCODE_INTERN_ATOM => {
                    let name_len = u16::from_le_bytes([rest[0], rest[1]]) as usize;
                    let name = std::str::from_utf8(&rest[4..4 + name_len]).unwrap();
                    let atom = *atoms.get(name).unwrap_or(&0);
                    let mut reply = [0u8; 32];
                    reply[0] = 1;
                    reply[8..12].copy_from_slice(&atom.to_le_bytes());
                    s.write_all(&reply).unwrap();
                }
                OPCODE_QUERY_EXTENSION => {
                    let name_len = u16::from_le_bytes([rest[0], rest[1]]) as usize;
                    let name = std::str::from_utf8(&rest[4..4 + name_len]).unwrap();
                    let mut reply = [0u8; 32];
                    reply[0] = 1;
                    if name == XRES_EXTENSION_NAME && xres.present {
                        reply[8] = 1;
                        reply[9] = xres.major_opcode;
                    }
                    s.write_all(&reply).unwrap();
                }
                OPCODE_GET_PROPERTY => {
                    let win = u32::from_le_bytes(rest[0..4].try_into().unwrap());
                    let prop = u32::from_le_bytes(rest[4..8].try_into().unwrap());
                    let (fmt, val_len, data): (u8, u32, Vec<u8>) = match (win, prop) {
                        (ROOT, ATOM_ACTIVE_WINDOW) => match active_window {
                            Some(w) => (32, 1, w.to_le_bytes().to_vec()),
                            None => (0, 0, Vec::new()),
                        },
                        (_, ATOM_NET_WM_PID) => match spoofed_wm_pid {
                            Some(p) => (32, 1, p.to_le_bytes().to_vec()),
                            None => (0, 0, Vec::new()),
                        },
                        _ => (0, 0, Vec::new()),
                    };
                    let padded = pad4(data.len());
                    let mut reply = vec![0u8; 32 + padded];
                    reply[0] = 1;
                    reply[1] = fmt;
                    reply[4..8].copy_from_slice(&((padded / 4) as u32).to_le_bytes());
                    reply[16..20].copy_from_slice(&val_len.to_le_bytes());
                    reply[32..32 + data.len()].copy_from_slice(&data);
                    s.write_all(&reply).unwrap();
                }
                op if xres.present && op == xres.major_opcode => {
                    handle_mock_xres_request(&mut s, &xres, minor, &rest);
                }
                other => panic!("unexpected X11 opcode {other}"),
            }
        }
    })
}

#[test]
fn mock_x11_server_closes_only_matching_non_protected_windows() {
    let dir = std::env::temp_dir().join(format!("deepwork-x11-test-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let sock_path = dir.join("X99");
    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();

    const ROOT: u32 = 0x100;
    const WIN_SPORTS: u32 = 0x201; // UTF-8 _NET_WM_NAME match (spoofs _NET_WM_PID = 9999)
    const WIN_DOCS: u32 = 0x202; // non-matching window of same browser
    const WIN_PROTECTED: u32 = 0x203; // protected PID via XRes even though title matches
    const WIN_LEGACY: u32 = 0x204; // WM_NAME fallback match

    const ATOM_CLIENT_LIST: u32 = 100;
    const ATOM_CLOSE_WINDOW: u32 = 101;
    const ATOM_NET_WM_NAME: u32 = 102;
    const ATOM_UTF8_STRING: u32 = 103;
    const ATOM_WM_NAME: u32 = 104;
    const ATOM_NET_WM_PID: u32 = 105;

    let xres = MockXResConfig {
        client_ids: HashMap::from([
            (WIN_SPORTS, xres_pid_entries(2001)),
            (WIN_DOCS, xres_pid_entries(2001)),
            (WIN_PROTECTED, xres_pid_entries(9999)),
            (WIN_LEGACY, xres_pid_entries(2002)),
        ]),
        ..MockXResConfig::default()
    };

    let closed_windows: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let closed_server = Arc::clone(&closed_windows);

    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        // Read 12-byte setup header + auth.
        let mut init = [0u8; 12];
        s.read_exact(&mut init).unwrap();
        let name_len = usize::from(u16::from_le_bytes([init[6], init[7]]));
        let data_len = usize::from(u16::from_le_bytes([init[8], init[9]]));
        let mut auth_buf = vec![0u8; pad4(name_len) + pad4(data_len)];
        if !auth_buf.is_empty() {
            s.read_exact(&mut auth_buf).unwrap();
        }
        // Send Setup success with 1 screen (root = ROOT) and 0 pixmap formats.
        let mut body = vec![0u8; 32 + 40];
        body[20] = 1; // 1 screen
        body[21] = 0; // 0 formats
        body[32..36].copy_from_slice(&ROOT.to_le_bytes());
        let mut head = [0u8; 8];
        head[0] = 1; // Success
        head[6..8].copy_from_slice(&((body.len() / 4) as u16).to_le_bytes());
        s.write_all(&head).unwrap();
        s.write_all(&body).unwrap();

        let atoms: HashMap<&str, u32> = HashMap::from([
            ("_NET_CLIENT_LIST", ATOM_CLIENT_LIST),
            ("_NET_CLOSE_WINDOW", ATOM_CLOSE_WINDOW),
            ("_NET_WM_NAME", ATOM_NET_WM_NAME),
            ("UTF8_STRING", ATOM_UTF8_STRING),
            ("WM_NAME", ATOM_WM_NAME),
            ("_NET_WM_PID", ATOM_NET_WM_PID),
        ]);

        let mut req_head = [0u8; 4];
        while s.read_exact(&mut req_head).is_ok() {
            let opcode = req_head[0];
            let minor = req_head[1];
            let words = usize::from(u16::from_le_bytes([req_head[2], req_head[3]]));
            let mut rest = vec![0u8; words * 4 - 4];
            s.read_exact(&mut rest).unwrap();
            match opcode {
                OPCODE_INTERN_ATOM => {
                    let nlen = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                    let name = std::str::from_utf8(&rest[4..4 + nlen]).unwrap_or("");
                    assert_ne!(
                        name, "_NET_WM_PID",
                        "close_matching_windows must not trust _NET_WM_PID"
                    );
                    let atom = atoms.get(name).copied().unwrap_or(0);
                    let mut reply = [0u8; 32];
                    reply[0] = 1;
                    reply[8..12].copy_from_slice(&atom.to_le_bytes());
                    s.write_all(&reply).unwrap();
                }
                OPCODE_QUERY_EXTENSION => {
                    let nlen = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                    let name = std::str::from_utf8(&rest[4..4 + nlen]).unwrap_or("");
                    let mut reply = [0u8; 32];
                    reply[0] = 1;
                    if name == XRES_EXTENSION_NAME && xres.present {
                        reply[8] = 1;
                        reply[9] = xres.major_opcode;
                    }
                    s.write_all(&reply).unwrap();
                }
                OPCODE_GET_PROPERTY => {
                    let win = u32::from_le_bytes(rest[0..4].try_into().unwrap());
                    let prop = u32::from_le_bytes(rest[4..8].try_into().unwrap());
                    let (fmt, val_len, data): (u8, u32, Vec<u8>) = match (win, prop) {
                        (ROOT, ATOM_CLIENT_LIST) => {
                            let wins = [WIN_SPORTS, WIN_DOCS, WIN_PROTECTED, WIN_LEGACY];
                            let mut bytes = Vec::new();
                            for w in wins {
                                bytes.extend_from_slice(&w.to_le_bytes());
                            }
                            (32, wins.len() as u32, bytes)
                        }
                        // Even if WIN_SPORTS spoofs _NET_WM_PID to the protected PID,
                        // close_matching_windows must use XRes instead.
                        (WIN_SPORTS, ATOM_NET_WM_PID) => (32, 1, 9999u32.to_le_bytes().to_vec()),
                        (WIN_SPORTS, ATOM_NET_WM_NAME) => {
                            let t = b"ESPN Sports Live - Firefox";
                            (8, t.len() as u32, t.to_vec())
                        }
                        (WIN_DOCS, ATOM_NET_WM_NAME) => {
                            let t = b"Rust Docs - Firefox";
                            (8, t.len() as u32, t.to_vec())
                        }
                        (WIN_PROTECTED, ATOM_NET_WM_NAME) => {
                            let t = b"DeepWork - *sports* settings";
                            (8, t.len() as u32, t.to_vec())
                        }
                        (WIN_LEGACY, ATOM_NET_WM_NAME) => (0, 0, Vec::new()),
                        (WIN_LEGACY, ATOM_WM_NAME) => {
                            let t = b"Legacy Sports Chat";
                            (8, t.len() as u32, t.to_vec())
                        }
                        _ => (0, 0, Vec::new()),
                    };
                    let padded = pad4(data.len());
                    let mut reply = vec![0u8; 32 + padded];
                    reply[0] = 1;
                    reply[1] = fmt;
                    reply[4..8].copy_from_slice(&((padded / 4) as u32).to_le_bytes());
                    reply[16..20].copy_from_slice(&val_len.to_le_bytes());
                    reply[32..32 + data.len()].copy_from_slice(&data);
                    s.write_all(&reply).unwrap();
                }
                OPCODE_SEND_EVENT => {
                    let ev = &rest[8..40];
                    assert_eq!(ev[0], CLIENT_MESSAGE_EVENT);
                    assert_eq!(ev[1], 32);
                    let target_win = u32::from_le_bytes(ev[4..8].try_into().unwrap());
                    let msg_type = u32::from_le_bytes(ev[8..12].try_into().unwrap());
                    assert_eq!(msg_type, ATOM_CLOSE_WINDOW);
                    closed_server.lock().unwrap().push(target_win);
                }
                op if xres.present && op == xres.major_opcode => {
                    handle_mock_xres_request(&mut s, &xres, minor, &rest);
                }
                other => panic!("unexpected X11 opcode {other}"),
            }
        }
    });

    let mut conn = X11Connection::connect(&sock_path, None, None).unwrap();
    let rules = vec![("*sports*".to_string(), "Focus".to_string())];
    let closed = conn
        .close_matching_windows(&rules, |pid| pid == 9999)
        .unwrap();
    drop(conn);
    server.join().unwrap();

    assert_eq!(
        closed,
        vec![
            WindowClose {
                title: "ESPN Sports Live - Firefox".into(),
                rule: "*sports*".into(),
                block: "Focus".into(),
            },
            WindowClose {
                title: "Legacy Sports Chat".into(),
                rule: "*sports*".into(),
                block: "Focus".into(),
            },
        ]
    );
    assert_eq!(
        *closed_windows.lock().unwrap(),
        vec![WIN_SPORTS, WIN_LEGACY]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mock_x11_server_resolves_active_window_pid_via_xres_and_ignores_spoofed_wm_pid() {
    let dir = std::env::temp_dir().join(format!(
        "deepwork-x11-active-pid-test-{}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&dir);
    let sock_path = dir.join("X98");
    let _ = fs::remove_file(&sock_path);

    const WIN_ACTIVE: u32 = 0x301;
    let xres = MockXResConfig {
        client_ids: HashMap::from([(
            WIN_ACTIVE,
            vec![
                // Unrelated entry with non-4-byte length to verify padding/skipping.
                (0x1, vec![0xaa, 0xbb, 0xcc]),
                (
                    XRES_CLIENT_ID_MASK_LOCAL_CLIENT_PID,
                    4242u32.to_le_bytes().to_vec(),
                ),
            ],
        )]),
        ..MockXResConfig::default()
    };
    // Even with _NET_WM_PID spoofed to 1, active_window_pid must return the XRes PID (4242).
    let server = spawn_mock_active_window_server(&sock_path, Some(WIN_ACTIVE), Some(1), xres);

    let mut conn = X11Connection::connect(&sock_path, None, None).unwrap();
    assert_eq!(
        conn.active_window_pid().unwrap(),
        ActiveWindowPid::Pid(4242)
    );
    drop(conn);
    server.join().unwrap();

    // When no X11 targets exist (e.g. Wayland / headless), X11WindowGuard
    // reports unavailable and falls back cleanly with None.
    let mut guard = X11WindowGuard::new(u32::MAX);
    guard.cached_targets = Some((Instant::now(), Vec::new()));
    assert_eq!(guard.foreground_pids(), None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn foreground_pids_fails_closed_when_active_window_pid_cannot_be_authenticated() {
    let dir = std::env::temp_dir().join(format!(
        "deepwork-x11-fail-closed-test-{}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&dir);

    const WIN_ACTIVE: u32 = 0x401;

    // 1. Active window exists and XRes returns a valid local PID -> Some({4242}).
    let sock_ok = dir.join("X1");
    let _ = fs::remove_file(&sock_ok);
    let srv_ok = spawn_mock_active_window_server(
        &sock_ok,
        Some(WIN_ACTIVE),
        Some(1),
        MockXResConfig {
            client_ids: HashMap::from([(WIN_ACTIVE, xres_pid_entries(4242))]),
            ..MockXResConfig::default()
        },
    );
    assert_eq!(
        collect_foreground_pids([(sock_ok, None, None)]),
        Some(HashSet::from([4242]))
    );
    srv_ok.join().unwrap();

    // 2. No active window (_NET_ACTIVE_WINDOW == 0) -> Some(empty).
    let sock_none = dir.join("X2");
    let _ = fs::remove_file(&sock_none);
    let srv_none =
        spawn_mock_active_window_server(&sock_none, Some(0), None, MockXResConfig::default());
    assert_eq!(
        collect_foreground_pids([(sock_none, None, None)]),
        Some(HashSet::new())
    );
    srv_none.join().unwrap();

    // 3. Active window exists, X-Resource extension absent -> None (fail closed).
    let sock_no_xres = dir.join("X3");
    let _ = fs::remove_file(&sock_no_xres);
    let srv_no_xres = spawn_mock_active_window_server(
        &sock_no_xres,
        Some(WIN_ACTIVE),
        Some(4242),
        MockXResConfig {
            present: false,
            ..MockXResConfig::default()
        },
    );
    assert_eq!(collect_foreground_pids([(sock_no_xres, None, None)]), None);
    srv_no_xres.join().unwrap();

    // 4. Active window exists, X-Resource version < 1.2 -> None (fail closed).
    let sock_old_xres = dir.join("X4");
    let _ = fs::remove_file(&sock_old_xres);
    let srv_old_xres = spawn_mock_active_window_server(
        &sock_old_xres,
        Some(WIN_ACTIVE),
        Some(4242),
        MockXResConfig {
            version: (1, 1),
            ..MockXResConfig::default()
        },
    );
    assert_eq!(collect_foreground_pids([(sock_old_xres, None, None)]), None);
    srv_old_xres.join().unwrap();

    // 5. Active window exists, XRes returns no LOCAL_CLIENT_PID (e.g. remote client) -> None.
    let sock_remote = dir.join("X5");
    let _ = fs::remove_file(&sock_remote);
    let srv_remote = spawn_mock_active_window_server(
        &sock_remote,
        Some(WIN_ACTIVE),
        Some(4242),
        MockXResConfig::default(),
    );
    assert_eq!(collect_foreground_pids([(sock_remote, None, None)]), None);
    srv_remote.join().unwrap();

    // 6. Active window exists, XRes returns invalid PID (u32::MAX / -1) -> None.
    let sock_invalid_pid = dir.join("X6");
    let _ = fs::remove_file(&sock_invalid_pid);
    let srv_invalid_pid = spawn_mock_active_window_server(
        &sock_invalid_pid,
        Some(WIN_ACTIVE),
        Some(4242),
        MockXResConfig {
            client_ids: HashMap::from([(WIN_ACTIVE, xres_pid_entries(u32::MAX))]),
            ..MockXResConfig::default()
        },
    );
    assert_eq!(
        collect_foreground_pids([(sock_invalid_pid, None, None)]),
        None
    );
    srv_invalid_pid.join().unwrap();

    // 7. _NET_ACTIVE_WINDOW atom unsupported -> None (fail closed).
    let sock_no_ewmh = dir.join("X7");
    let _ = fs::remove_file(&sock_no_ewmh);
    let srv_no_ewmh =
        spawn_mock_active_window_server(&sock_no_ewmh, None, None, MockXResConfig::default());
    assert_eq!(collect_foreground_pids([(sock_no_ewmh, None, None)]), None);
    srv_no_ewmh.join().unwrap();

    let _ = fs::remove_dir_all(&dir);
}

fn build_xauth_entry(num: &[u8], name: &[u8], cookie: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&256u16.to_be_bytes()); // FamilyLocal
    buf.extend_from_slice(&4u16.to_be_bytes());
    buf.extend_from_slice(b"host");
    buf.extend_from_slice(&(num.len() as u16).to_be_bytes());
    buf.extend_from_slice(num);
    buf.extend_from_slice(&(name.len() as u16).to_be_bytes());
    buf.extend_from_slice(name);
    buf.extend_from_slice(&(cookie.len() as u16).to_be_bytes());
    buf.extend_from_slice(cookie);
    buf
}

#[test]
fn parse_xauthority_cookie_rejects_empty_display_fallback() {
    let raw = build_xauth_entry(b"", b"MIT-MAGIC-COOKIE-1", b"wildcardcookie00");
    assert!(parse_xauthority_cookie(&raw, "0").is_none());
    assert!(parse_xauthority_cookie(&raw, "190").is_none());
}

#[test]
fn discover_proc_x11_targets_records_uid_and_resists_wayland_env_poisoning() {
    run_as_user(
        "discover_proc_x11_targets_records_uid_and_resists_wayland_env_poisoning",
        || {
            let uid = current_euid();
            let dir = std::env::temp_dir().join(format!(
                "deepwork-x11-proc-test-{}-{}",
                std::process::id(),
                uid
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("100")).unwrap();
            fs::create_dir_all(dir.join("101")).unwrap();
            fs::create_dir_all(dir.join("102")).unwrap();

            fs::write(
                dir.join("100/environ"),
                b"DISPLAY=:10\0XDG_SESSION_TYPE=x11\0XAUTHORITY=/tmp/xauth10\0",
            )
            .unwrap();
            // A malicious user process exporting WAYLAND_DISPLAY=poison alongside DISPLAY=:10
            // must NOT suppress :10 from /proc discovery.
            fs::write(
                dir.join("101/environ"),
                b"DISPLAY=:10\0WAYLAND_DISPLAY=poison\0XDG_SESSION_TYPE=wayland\0",
            )
            .unwrap();
            // Another display :20 with WAYLAND_DISPLAY is still discovered and later verified
            // against the listening X server peer process.
            fs::write(
                dir.join("102/environ"),
                b"DISPLAY=:20\0WAYLAND_DISPLAY=wayland-0\0",
            )
            .unwrap();

            let mut targets = discover_proc_x11_targets(&dir, 0);
            targets.sort_by(|a, b| a.display.cmp(&b.display));
            assert_eq!(
                targets,
                vec![
                    X11Target {
                        display: ":10".into(),
                        xauthority: Some(PathBuf::from("/tmp/xauth10")),
                        uid: Some(uid),
                    },
                    X11Target {
                        display: ":20".into(),
                        xauthority: None,
                        uid: Some(uid),
                    },
                ]
            );

            let _ = fs::remove_dir_all(&dir);
        },
    );
}

#[test]
fn read_xauthority_cookie_rejects_fifo_without_blocking() {
    let dir = std::env::temp_dir().join(format!("deepwork-x11-fifo-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let fifo_path = dir.join("hang.fifo");
    let c_path = std::ffi::CString::new(fifo_path.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);

    let start = Instant::now();
    let result = read_xauthority_cookie(&fifo_path, ":190", Some(current_euid()));
    assert!(result.is_none());
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "read_xauthority_cookie blocked on FIFO"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_xauthority_cookie_rejects_symlinks_oversized_and_uid_mismatch() {
    run_as_user(
        "read_xauthority_cookie_rejects_symlinks_oversized_and_uid_mismatch",
        || {
            let uid = current_euid();
            let dir = std::env::temp_dir().join(format!(
                "deepwork-x11-xauth-hardening-test-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();

            let valid_path = dir.join("valid.xauth");
            let valid_bytes = build_xauth_entry(b"190", b"MIT-MAGIC-COOKIE-1", b"canarycookie1234");
            fs::write(&valid_path, &valid_bytes).unwrap();

            // Owner-matched regular file succeeds.
            let auth = read_xauthority_cookie(&valid_path, ":190", Some(uid)).unwrap();
            assert_eq!(auth.data, b"canarycookie1234");

            // Symlink to a valid file must be rejected via O_NOFOLLOW.
            let link_path = dir.join("link.xauth");
            std::os::unix::fs::symlink(&valid_path, &link_path).unwrap();
            assert!(read_xauthority_cookie(&link_path, ":190", Some(uid)).is_none());
            assert!(read_xauthority_cookie(&link_path, ":190", None).is_none());

            // Oversized file (> MAX_XAUTH_BYTES) must be rejected.
            let big_path = dir.join("big.xauth");
            let mut big_bytes = valid_bytes.clone();
            big_bytes.resize((MAX_XAUTH_BYTES as usize) + 1, 0);
            fs::write(&big_path, &big_bytes).unwrap();
            assert!(read_xauthority_cookie(&big_path, ":190", Some(uid)).is_none());
            assert!(read_xauthority_cookie(&big_path, ":190", None).is_none());

            // Mismatched UID must be rejected (when the file is not root-owned in a safe dir).
            let other_uid = if uid == u32::MAX { 1 } else { uid + 1 };
            assert!(read_xauthority_cookie(&valid_path, ":190", Some(other_uid)).is_none());

            let _ = fs::remove_dir_all(&dir);
        },
    );
}

#[test]
fn x11_connect_refuses_to_send_cookie_on_peer_uid_mismatch() {
    run_as_user(
        "x11_connect_refuses_to_send_cookie_on_peer_uid_mismatch",
        || {
            let uid = current_euid();
            let dir = std::env::temp_dir()
                .join(format!("deepwork-x11-peercred-test-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let sock_path = dir.join("X190");
            let listener = UnixListener::bind(&sock_path).unwrap();

            let received = Arc::new(Mutex::new(Vec::<u8>::new()));
            let received_server = Arc::clone(&received);
            let server = thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf);
                *received_server.lock().unwrap() = buf;
            });

            let canary = X11Auth {
                name: b"MIT-MAGIC-COOKIE-1".to_vec(),
                data: b"canarycookie1234".to_vec(),
            };
            let mismatched_uid = if uid == u32::MAX { 1 } else { uid + 1 };
            let err = match X11Connection::connect(&sock_path, Some(&canary), Some(mismatched_uid))
            {
                Ok(_) => panic!("expected peer UID mismatch error"),
                Err(e) => e,
            };
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

            server.join().unwrap();
            assert!(
                received.lock().unwrap().is_empty(),
                "auth cookie must never be sent to an unverified peer"
            );

            let _ = fs::remove_dir_all(&dir);
        },
    );
}

#[derive(Default)]
struct MockX11Metrics {
    accept_count: usize,
    intern_atom_counts: HashMap<String, usize>,
    query_extension_count: usize,
    xres_query_version_count: usize,
    xres_client_id_queries: Vec<u32>,
    get_property_count: usize,
    closed_windows: Vec<u32>,
}

struct MockWindow {
    xid: u32,
    title: String,
    pid: u32,
}

/// Linux never gives out process ids this high. The guard looks up the owner
/// of each window it closes, so a made-up id must not be a real process.
const NO_SUCH_PID: u32 = 1 << 23;

fn spawn_instrumented_mock_x11_server(
    sock_path: &Path,
    active_window: u32,
    windows: Vec<MockWindow>,
    metrics: Arc<Mutex<MockX11Metrics>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> thread::JoinHandle<()> {
    let listener = UnixListener::bind(sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();

    thread::spawn(move || {
        const ROOT: u32 = 0x100;
        const ATOM_ACTIVE_WINDOW: u32 = 200;
        const ATOM_CLIENT_LIST: u32 = 201;
        const ATOM_CLOSE_WINDOW: u32 = 202;
        const ATOM_NET_WM_NAME: u32 = 203;
        const ATOM_UTF8_STRING: u32 = 204;
        const ATOM_WM_NAME: u32 = 205;
        const XRES_MAJOR: u8 = 148;

        let atoms: HashMap<&str, u32> = HashMap::from([
            ("_NET_ACTIVE_WINDOW", ATOM_ACTIVE_WINDOW),
            ("_NET_CLIENT_LIST", ATOM_CLIENT_LIST),
            ("_NET_CLOSE_WINDOW", ATOM_CLOSE_WINDOW),
            ("_NET_WM_NAME", ATOM_NET_WM_NAME),
            ("UTF8_STRING", ATOM_UTF8_STRING),
            ("WM_NAME", ATOM_WM_NAME),
        ]);
        let xres = MockXResConfig {
            present: true,
            major_opcode: XRES_MAJOR,
            version: (1, 2),
            client_ids: windows
                .iter()
                .map(|w| (w.xid, xres_pid_entries(w.pid)))
                .collect(),
        };

        while !stop.load(std::sync::atomic::Ordering::Acquire) {
            let mut s = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            s.set_nonblocking(false).unwrap();
            s.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
            metrics.lock().unwrap().accept_count += 1;

            let mut init = [0u8; 12];
            if s.read_exact(&mut init).is_err() {
                continue;
            }
            let name_len = usize::from(u16::from_le_bytes([init[6], init[7]]));
            let data_len = usize::from(u16::from_le_bytes([init[8], init[9]]));
            let mut auth_buf = vec![0u8; pad4(name_len) + pad4(data_len)];
            if !auth_buf.is_empty() && s.read_exact(&mut auth_buf).is_err() {
                continue;
            }

            let mut setup = vec![0u8; 8 + 32 + 4];
            setup[0] = 1;
            let words = ((setup.len() - 8) / 4) as u16;
            setup[6..8].copy_from_slice(&words.to_le_bytes());
            setup[8 + 20] = 1;
            setup[8 + 32..8 + 36].copy_from_slice(&ROOT.to_le_bytes());
            if s.write_all(&setup).is_err() {
                continue;
            }

            // Drain all already-buffered requests (including fire-and-forget
            // SendEvent messages) before exiting on `stop`, so a client that
            // writes a request, drops the socket, and immediately sets `stop`
            // never races with the server thread. Only check `stop` when the
            // socket is idle (WouldBlock / TimedOut).
            loop {
                let mut head = [0u8; 4];
                match s.read_exact(&mut head) {
                    Ok(()) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        if stop.load(std::sync::atomic::Ordering::Acquire) {
                            break;
                        }
                        continue;
                    }
                    Err(_) => break,
                }
                let opcode = head[0];
                let minor = head[1];
                let req_words = usize::from(u16::from_le_bytes([head[2], head[3]]));
                let mut rest = vec![0u8; req_words * 4 - 4];
                if s.read_exact(&mut rest).is_err() {
                    break;
                }
                match opcode {
                    OPCODE_INTERN_ATOM => {
                        let nlen = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                        let name = std::str::from_utf8(&rest[4..4 + nlen]).unwrap_or("");
                        *metrics
                            .lock()
                            .unwrap()
                            .intern_atom_counts
                            .entry(name.to_string())
                            .or_insert(0) += 1;
                        let atom = atoms.get(name).copied().unwrap_or(0);
                        let mut reply = [0u8; 32];
                        reply[0] = 1;
                        reply[8..12].copy_from_slice(&atom.to_le_bytes());
                        if s.write_all(&reply).is_err() {
                            break;
                        }
                    }
                    OPCODE_QUERY_EXTENSION => {
                        metrics.lock().unwrap().query_extension_count += 1;
                        let nlen = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                        let name = std::str::from_utf8(&rest[4..4 + nlen]).unwrap_or("");
                        let mut reply = [0u8; 32];
                        reply[0] = 1;
                        if name == XRES_EXTENSION_NAME {
                            reply[8] = 1;
                            reply[9] = XRES_MAJOR;
                        }
                        if s.write_all(&reply).is_err() {
                            break;
                        }
                    }
                    OPCODE_GET_PROPERTY => {
                        metrics.lock().unwrap().get_property_count += 1;
                        let win = u32::from_le_bytes(rest[0..4].try_into().unwrap());
                        let prop = u32::from_le_bytes(rest[4..8].try_into().unwrap());
                        let (fmt, val_len, data): (u8, u32, Vec<u8>) = match (win, prop) {
                            (ROOT, ATOM_ACTIVE_WINDOW) => {
                                (32, 1, active_window.to_le_bytes().to_vec())
                            }
                            (ROOT, ATOM_CLIENT_LIST) => {
                                let mut bytes = Vec::with_capacity(windows.len() * 4);
                                for w in &windows {
                                    bytes.extend_from_slice(&w.xid.to_le_bytes());
                                }
                                (32, windows.len() as u32, bytes)
                            }
                            (w_id, ATOM_NET_WM_NAME) => {
                                if let Some(w) = windows.iter().find(|w| w.xid == w_id) {
                                    let b = w.title.as_bytes();
                                    (8, b.len() as u32, b.to_vec())
                                } else {
                                    (0, 0, Vec::new())
                                }
                            }
                            _ => (0, 0, Vec::new()),
                        };
                        let padded = pad4(data.len());
                        let mut reply = vec![0u8; 32 + padded];
                        reply[0] = 1;
                        reply[1] = fmt;
                        reply[4..8].copy_from_slice(&((padded / 4) as u32).to_le_bytes());
                        reply[16..20].copy_from_slice(&val_len.to_le_bytes());
                        reply[32..32 + data.len()].copy_from_slice(&data);
                        if s.write_all(&reply).is_err() {
                            break;
                        }
                    }
                    OPCODE_SEND_EVENT => {
                        let ev = &rest[8..40];
                        let target_win = u32::from_le_bytes(ev[4..8].try_into().unwrap());
                        metrics.lock().unwrap().closed_windows.push(target_win);
                    }
                    op if op == XRES_MAJOR => {
                        if minor == XRES_OP_QUERY_VERSION {
                            metrics.lock().unwrap().xres_query_version_count += 1;
                        } else if minor == XRES_OP_QUERY_CLIENT_IDS {
                            let xid = u32::from_le_bytes(rest[4..8].try_into().unwrap());
                            metrics.lock().unwrap().xres_client_id_queries.push(xid);
                        }
                        handle_mock_xres_request(&mut s, &xres, minor, &rest);
                    }
                    other => panic!("unexpected X11 opcode {other}"),
                }
            }
        }
    })
}

#[test]
fn persistent_connection_reuses_socket_and_caches_atoms_across_ticks() {
    let dir =
        std::env::temp_dir().join(format!("deepwork-x11-persist-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let sock_path = dir.join("X50");

    let metrics = Arc::new(Mutex::new(MockX11Metrics::default()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let windows = vec![
        MockWindow {
            xid: 0x301,
            title: "Rust Docs - Firefox".into(),
            pid: NO_SUCH_PID + 4242,
        },
        MockWindow {
            xid: 0x302,
            title: "ESPN Sports Live - Firefox".into(),
            pid: NO_SUCH_PID + 4243,
        },
    ];
    let server = spawn_instrumented_mock_x11_server(
        &sock_path,
        0x301,
        windows,
        Arc::clone(&metrics),
        Arc::clone(&stop),
    );

    let mut guard = X11WindowGuard::new(0);
    guard.socket_dir = dir.clone();
    guard.test_targets = Some(vec![X11Target {
        display: ":50".into(),
        xauthority: None,
        uid: None,
    }]);

    let rules = vec![("*sports*".to_string(), "Focus".to_string())];
    for _ in 0..5 {
        assert_eq!(
            guard.foreground_pids(),
            Some(HashSet::from([NO_SUCH_PID + 4242]))
        );
        let closed = guard.close_matching(&rules);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].title, "ESPN Sports Live - Firefox");
    }

    drop(guard);
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();

    let m = metrics.lock().unwrap();
    assert_eq!(
        m.accept_count, 1,
        "consecutive foreground_pids and close_matching calls must reuse one UnixStream"
    );
    // XWAYLAND (this test isn't an X server by its name) and X-Resource.
    assert_eq!(m.query_extension_count, 2);
    assert_eq!(m.xres_query_version_count, 1);
    for atom in [
        "_NET_ACTIVE_WINDOW",
        "_NET_CLIENT_LIST",
        "_NET_CLOSE_WINDOW",
        "_NET_WM_NAME",
        "UTF8_STRING",
        "WM_NAME",
    ] {
        assert_eq!(
            m.intern_atom_counts.get(atom).copied().unwrap_or(0),
            1,
            "atom {atom} should be interned exactly once per connection"
        );
    }
    assert_eq!(
        m.intern_atom_counts
            .get("_NET_WM_PID")
            .copied()
            .unwrap_or(0),
        0,
        "_NET_WM_PID must never be interned"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn title_first_skips_pid_queries_for_non_matching_windows_but_protects_matching() {
    let dir = std::env::temp_dir().join(format!(
        "deepwork-x11-title-first-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let sock_path = dir.join("X51");

    const WIN_DOCS: u32 = 0x401;
    const WIN_NOTES: u32 = 0x402;
    const WIN_PROTECTED: u32 = 0x403;
    const WIN_SPORTS: u32 = 0x404;

    let metrics = Arc::new(Mutex::new(MockX11Metrics::default()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let windows = vec![
        MockWindow {
            xid: WIN_DOCS,
            title: "Rust Docs - Firefox".into(),
            pid: 2001,
        },
        MockWindow {
            xid: WIN_NOTES,
            title: "Meeting Notes".into(),
            pid: 2002,
        },
        MockWindow {
            xid: WIN_PROTECTED,
            title: "DeepWork - *sports* settings".into(),
            pid: 9999,
        },
        MockWindow {
            xid: WIN_SPORTS,
            title: "ESPN Sports Live - Firefox".into(),
            pid: 2003,
        },
    ];
    let server = spawn_instrumented_mock_x11_server(
        &sock_path,
        WIN_DOCS,
        windows,
        Arc::clone(&metrics),
        Arc::clone(&stop),
    );

    let mut conn = X11Connection::connect(&sock_path, None, None).unwrap();
    let rules = vec![("*sports*".to_string(), "Focus".to_string())];
    let checked_pids: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    let closed = conn
        .close_matching_windows(&rules, |pid| {
            checked_pids.lock().unwrap().push(pid);
            pid == 9999
        })
        .unwrap();

    drop(conn);
    stop.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap();

    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].title, "ESPN Sports Live - Firefox");
    assert_eq!(
        *checked_pids.lock().unwrap(),
        vec![9999, 2003],
        "is_pid_protected must only be called for title-matching windows"
    );

    let m = metrics.lock().unwrap();
    assert_eq!(
        m.xres_client_id_queries,
        vec![WIN_PROTECTED, WIN_SPORTS],
        "non-matching windows must not trigger XRes PID queries"
    );
    assert_eq!(m.closed_windows, vec![WIN_SPORTS]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn evicts_stale_connection_and_reconnects_cleanly_on_server_restart() {
    let dir = std::env::temp_dir().join(format!("deepwork-x11-evict-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let sock_path = dir.join("X52");

    // Server instance 1
    let metrics1 = Arc::new(Mutex::new(MockX11Metrics::default()));
    let stop1 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server1 = spawn_instrumented_mock_x11_server(
        &sock_path,
        0x501,
        vec![MockWindow {
            xid: 0x501,
            title: "Editor".into(),
            pid: NO_SUCH_PID + 1111,
        }],
        Arc::clone(&metrics1),
        Arc::clone(&stop1),
    );

    let mut guard = X11WindowGuard::new(0);
    guard.socket_dir = dir.clone();
    guard.test_targets = Some(vec![X11Target {
        display: ":52".into(),
        xauthority: None,
        uid: None,
    }]);

    assert_eq!(
        guard.foreground_pids(),
        Some(HashSet::from([NO_SUCH_PID + 1111]))
    );
    assert_eq!(guard.connections.len(), 1);

    // Shut down server 1 and replace the socket with server 2.
    stop1.store(true, std::sync::atomic::Ordering::Release);
    server1.join().unwrap();
    let _ = fs::remove_file(&sock_path);

    let metrics2 = Arc::new(Mutex::new(MockX11Metrics::default()));
    let stop2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server2 = spawn_instrumented_mock_x11_server(
        &sock_path,
        0x502,
        vec![MockWindow {
            xid: 0x502,
            title: "Sports Stream".into(),
            pid: NO_SUCH_PID + 2222,
        }],
        Arc::clone(&metrics2),
        Arc::clone(&stop2),
    );

    // Next call detects the closed server 1 socket, evicts the stale connection,
    // invalidates cached_targets, and reconnects cleanly to server 2.
    assert_eq!(
        guard.foreground_pids(),
        Some(HashSet::from([NO_SUCH_PID + 2222]))
    );
    assert!(
        guard.cached_targets.is_none(),
        "stale connection eviction should invalidate cached_targets"
    );

    // Follow-up close_matching reuses server 2's newly established connection.
    let closed = guard.close_matching(&[("*sports*".into(), "Focus".into())]);
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].title, "Sports Stream");

    drop(guard);
    stop2.store(true, std::sync::atomic::Ordering::Release);
    server2.join().unwrap();

    assert_eq!(metrics1.lock().unwrap().accept_count, 1);
    assert_eq!(metrics2.lock().unwrap().accept_count, 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn timeout_evicts_connection_and_backs_off_without_stalling_subsequent_ticks() {
    let dir =
        std::env::temp_dir().join(format!("deepwork-x11-backoff-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let sock_path = dir.join("X53");

    // Hung server accepts a connection and never writes a reply.
    let listener = UnixListener::bind(&sock_path).unwrap();
    let release_hung = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let release_hung_srv = Arc::clone(&release_hung);
    let hung_server = thread::spawn(move || {
        let (_s, _) = listener.accept().unwrap();
        while !release_hung_srv.load(std::sync::atomic::Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(10));
        }
    });

    let mut guard = X11WindowGuard::new(0);
    guard.socket_dir = dir.clone();
    guard.socket_timeout = Duration::from_millis(80);
    guard.reconnect_backoff_duration = Duration::from_millis(250);
    guard.test_targets = Some(vec![X11Target {
        display: ":53".into(),
        xauthority: None,
        uid: None,
    }]);

    // First call hits the socket timeout, evicts, and sets backoff.
    assert_eq!(guard.foreground_pids(), None);
    assert!(guard.connections.is_empty());
    assert!(guard.cached_targets.is_none());

    // Subsequent calls within the backoff window must return immediately without
    // blocking on the hung socket.
    let start = Instant::now();
    assert_eq!(guard.foreground_pids(), None);
    assert!(
        guard
            .close_matching(&[("*sports*".into(), "Focus".into())])
            .is_empty()
    );
    assert!(
        start.elapsed() < Duration::from_millis(40),
        "calls during timeout backoff must not block on the hung X11 socket (took {:?})",
        start.elapsed()
    );

    // Tear down hung server and start a healthy server; after backoff expires,
    // X11WindowGuard reconnects automatically.
    release_hung.store(true, std::sync::atomic::Ordering::Relaxed);
    hung_server.join().unwrap();
    let _ = fs::remove_file(&sock_path);

    let metrics = Arc::new(Mutex::new(MockX11Metrics::default()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let healthy_server = spawn_instrumented_mock_x11_server(
        &sock_path,
        0x601,
        vec![MockWindow {
            xid: 0x601,
            title: "Recovered".into(),
            pid: NO_SUCH_PID + 5555,
        }],
        Arc::clone(&metrics),
        Arc::clone(&stop),
    );

    thread::sleep(Duration::from_millis(270));
    assert_eq!(
        guard.foreground_pids(),
        Some(HashSet::from([NO_SUCH_PID + 5555]))
    );

    drop(guard);
    stop.store(true, std::sync::atomic::Ordering::Release);
    healthy_server.join().unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn single_pass_parse_environ_and_deduplicated_home_xauthority() {
    assert_eq!(
        parse_environ_display(
            b"DISPLAY=:1\0XDG_SESSION_TYPE=x11\0XAUTHORITY=/run/xauth\0HOME=/home/u\0"
        ),
        Some(EnvironDisplay {
            display: ":1".into(),
            xauthority: Some(PathBuf::from("/run/xauth")),
            home: Some(PathBuf::from("/home/u")),
        })
    );
    assert_eq!(
        parse_environ_display(b"DISPLAY=:2\0HOME=/home/u\0"),
        Some(EnvironDisplay {
            display: ":2".into(),
            xauthority: None,
            home: Some(PathBuf::from("/home/u")),
        })
    );
    assert_eq!(
        parse_environ_display(b"DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0XDG_SESSION_TYPE=wayland\0"),
        Some(EnvironDisplay {
            display: ":0".into(),
            xauthority: None,
            home: None,
        })
    );
    assert_eq!(parse_environ_display(b"WAYLAND_DISPLAY=wayland-0\0"), None);
    assert_eq!(parse_environ_display(b"HOME=/home/u\0"), None);

    run_as_user(
        "single_pass_parse_environ_and_deduplicated_home_xauthority",
        || {
            let uid = current_euid();
            let dir = std::env::temp_dir().join(format!(
                "deepwork-x11-single-pass-test-{}-{}",
                std::process::id(),
                uid
            ));
            let _ = fs::remove_dir_all(&dir);
            let proc_dir = dir.join("proc");
            let home_dir = dir.join("home");
            fs::create_dir_all(&home_dir).unwrap();
            let home_xauth = home_dir.join(".Xauthority");
            fs::write(&home_xauth, b"dummy").unwrap();

            for pid in ["200", "201", "202", "203", "204"] {
                fs::create_dir_all(proc_dir.join(pid)).unwrap();
            }

            // Two processes on :10 sharing the same HOME fallback without explicit XAUTHORITY.
            let env_home = format!("DISPLAY=:10\0HOME={}\0", home_dir.display());
            fs::write(proc_dir.join("200/environ"), &env_home).unwrap();
            fs::write(proc_dir.join("201/environ"), &env_home).unwrap();

            // Display :11 has one process with HOME only and one with explicit XAUTHORITY.
            fs::write(
                proc_dir.join("202/environ"),
                format!("DISPLAY=:11\0HOME={}\0", home_dir.display()),
            )
            .unwrap();
            fs::write(
                proc_dir.join("203/environ"),
                b"DISPLAY=:11\0XAUTHORITY=/tmp/explicit.xauth\0",
            )
            .unwrap();

            // Display :20 with WAYLAND_DISPLAY is still discovered (verified via socket peer).
            fs::write(
                proc_dir.join("204/environ"),
                format!(
                    "DISPLAY=:20\0WAYLAND_DISPLAY=wayland-0\0HOME={}\0",
                    home_dir.display()
                ),
            )
            .unwrap();

            let mut targets = discover_proc_x11_targets(&proc_dir, 0);
            targets.sort_by(|a, b| a.display.cmp(&b.display));
            assert_eq!(
                targets,
                vec![
                    X11Target {
                        display: ":10".into(),
                        xauthority: Some(home_xauth.clone()),
                        uid: Some(uid),
                    },
                    X11Target {
                        display: ":11".into(),
                        xauthority: Some(PathBuf::from("/tmp/explicit.xauth")),
                        uid: Some(uid),
                    },
                    X11Target {
                        display: ":20".into(),
                        xauthority: Some(home_xauth),
                        uid: Some(uid),
                    },
                ]
            );

            let _ = fs::remove_dir_all(&dir);
        },
    );
}

#[test]
fn steady_state_round_trips_stay_bounded_across_ten_ticks() {
    let dir = std::env::temp_dir().join(format!("deepwork-x11-bench-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let sock_path = dir.join("X54");

    let mut windows = Vec::with_capacity(10);
    for i in 0..9u32 {
        windows.push(MockWindow {
            xid: 0x700 + i,
            title: format!("Work Document {i}"),
            pid: NO_SUCH_PID + 3000 + i,
        });
    }
    windows.push(MockWindow {
        xid: 0x709,
        title: "ESPN Sports Live".into(),
        pid: NO_SUCH_PID + 3009,
    });

    let metrics = Arc::new(Mutex::new(MockX11Metrics::default()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server = spawn_instrumented_mock_x11_server(
        &sock_path,
        0x700,
        windows,
        Arc::clone(&metrics),
        Arc::clone(&stop),
    );

    let mut guard = X11WindowGuard::new(0);
    guard.socket_dir = dir.clone();
    guard.test_targets = Some(vec![X11Target {
        display: ":54".into(),
        xauthority: None,
        uid: None,
    }]);
    let rules = vec![("*sports*".to_string(), "Focus".to_string())];

    for _ in 0..10 {
        assert_eq!(
            guard.foreground_pids(),
            Some(HashSet::from([NO_SUCH_PID + 3000]))
        );
        let closed = guard.close_matching(&rules);
        assert_eq!(closed.len(), 1);
    }

    drop(guard);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    server.join().unwrap();

    let m = metrics.lock().unwrap();
    let total_interns: usize = m.intern_atom_counts.values().sum();
    // Over 10 ticks (10 windows, 1 matching, 9 non-matching):
    // - 1 socket connection (vs 20 before)
    // - 6 InternAtom total (vs 60 before)
    // - 2 QueryExtension + 1 XResQueryVersion (vs 20 + 20 before)
    // - 20 XResQueryClientIds = 1 active + 1 matching per tick (vs 110 before)
    // - 120 GetProperty = 1 active + 1 client_list + 10 titles per tick
    assert_eq!(m.accept_count, 1);
    assert_eq!(total_interns, 6);
    // XWAYLAND (this test isn't an X server by its name) and X-Resource.
    assert_eq!(m.query_extension_count, 2);
    assert_eq!(m.xres_query_version_count, 1);
    assert_eq!(m.xres_client_id_queries.len(), 20);
    assert_eq!(m.get_property_count, 120);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn xwayland_peer_detection_and_query_extension_fallback() {
    // Root-owned Xwayland binaries (including upgraded "(deleted)" binaries) are detected.
    assert!(is_xwayland_exe(0, Path::new("/usr/bin/Xwayland")));
    assert!(is_xwayland_exe(0, Path::new("/usr/libexec/Xwayland")));
    assert!(is_xwayland_exe(0, Path::new("/usr/bin/Xwayland (deleted)")));

    // Root/rootless Xorg and non-root binaries are not classified as Xwayland.
    assert!(!is_xwayland_exe(0, Path::new("/usr/lib/xorg/Xorg")));
    assert!(!is_xwayland_exe(0, Path::new("/usr/bin/Xvfb")));
    assert!(!is_xwayland_exe(1000, Path::new("/tmp/Xwayland")));

    let dir = std::env::temp_dir().join(format!(
        "deepwork-x11-xwayland-fallback-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let empty_proc = dir.join("empty-proc");
    fs::create_dir_all(&empty_proc).unwrap();

    // Missing /proc/<pid>/exe returns None so connect falls back to QueryExtension("XWAYLAND").
    assert_eq!(
        is_xwayland_server_pid(&empty_proc, std::process::id()),
        None
    );
    assert_eq!(is_xwayland_server_pid(Path::new("/proc"), 0), None);
    // A program that isn't an X server by its name (this test) can't tell either.
    assert_eq!(
        is_xwayland_server_pid(Path::new("/proc"), std::process::id()),
        None
    );

    // Spawn a mock X11 server that advertises XWAYLAND and verify fallback rejects it.
    let spawn_ext_server = |sock_path: &Path, advertise_xwayland: bool, connections: usize| {
        let listener = UnixListener::bind(sock_path).unwrap();
        thread::spawn(move || {
            for _ in 0..connections {
                let (mut s, _) = listener.accept().unwrap();
                let mut init = [0u8; 12];
                if s.read_exact(&mut init).is_err() {
                    continue;
                }
                let mut setup = vec![0u8; 8 + 32 + 4];
                setup[0] = 1;
                let words = ((setup.len() - 8) / 4) as u16;
                setup[6..8].copy_from_slice(&words.to_le_bytes());
                setup[8 + 20] = 1;
                setup[8 + 32..8 + 36].copy_from_slice(&0x100u32.to_le_bytes());
                if s.write_all(&setup).is_err() {
                    continue;
                }

                let mut head = [0u8; 4];
                while s.read_exact(&mut head).is_ok() {
                    let opcode = head[0];
                    let req_words = usize::from(u16::from_le_bytes([head[2], head[3]]));
                    let mut rest = vec![0u8; req_words * 4 - 4];
                    if s.read_exact(&mut rest).is_err() {
                        break;
                    }
                    match opcode {
                        OPCODE_QUERY_EXTENSION => {
                            let nlen = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                            let name = std::str::from_utf8(&rest[4..4 + nlen]).unwrap_or("");
                            let mut reply = [0u8; 32];
                            reply[0] = 1;
                            if name == XWAYLAND_EXTENSION_NAME && advertise_xwayland {
                                reply[8] = 1;
                                reply[9] = 150;
                            }
                            let _ = s.write_all(&reply);
                        }
                        OPCODE_INTERN_ATOM => {
                            let mut reply = [0u8; 32];
                            reply[0] = 1;
                            let _ = s.write_all(&reply);
                        }
                        other => panic!("unexpected opcode {other}"),
                    }
                }
            }
        })
    };

    let sock_wl = dir.join("X60");
    let srv_wl = spawn_ext_server(&sock_wl, true, 1);
    let err = match X11Connection::connect_with_timeout_in(
        &sock_wl,
        None,
        None,
        SOCKET_TIMEOUT,
        &empty_proc,
    ) {
        Ok(_) => panic!("expected XWayland display to be rejected via XWAYLAND extension"),
        Err(e) => e,
    };
    assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    srv_wl.join().unwrap();

    // KWin and GNOME Shell make the socket and start XWayland on a connection:
    // the display isn't X11, and has to be left alone once that's known.
    let sock_kwin = dir.join("X62");
    // `available` looks at the other end first, then asks the server.
    let srv_kwin = spawn_ext_server(&sock_kwin, true, 2);
    let mut guard = X11WindowGuard::new(0);
    guard.socket_dir = dir.clone();
    fs::remove_file(&sock_wl).unwrap();
    guard.test_targets = Some(vec![X11Target {
        display: ":62".into(),
        xauthority: None,
        uid: None,
    }]);
    assert!(!guard.available());
    srv_kwin.join().unwrap();
    assert!(guard.only_xwayland());
    assert!(!guard.available());
    assert_eq!(guard.foreground_pids(), None);
    fs::remove_file(&sock_kwin).unwrap();

    // An X server that starts later at the same place is found.
    let srv_x11 = spawn_ext_server(&sock_kwin, false, 2);
    assert!(guard.available());
    srv_x11.join().unwrap();

    let sock_xorg = dir.join("X61");
    let srv_xorg = spawn_ext_server(&sock_xorg, false, 1);
    let conn =
        X11Connection::connect_with_timeout_in(&sock_xorg, None, None, SOCKET_TIMEOUT, &empty_proc)
            .expect("native X11 display without XWAYLAND extension should connect");
    drop(conn);
    srv_xorg.join().unwrap();

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn is_pid_protected_rejects_comm_and_user_owned_exe_spoofing() {
    // Pure executable check requires root ownership (uid == 0).
    assert!(is_protected_exe(0, Path::new("/usr/lib/systemd/systemd")));
    assert!(is_protected_exe(0, Path::new("/usr/bin/gnome-shell")));
    assert!(is_protected_exe(
        0,
        Path::new("/usr/bin/deepwork-daemon (deleted)")
    ));
    assert!(!is_protected_exe(1000, Path::new("/tmp/systemd")));
    assert!(!is_protected_exe(1000, Path::new("/home/u/gnome-shell")));
    assert!(!is_protected_exe(0, Path::new("/usr/bin/firefox")));

    run_as_user(
        "is_pid_protected_rejects_comm_and_user_owned_exe_spoofing",
        || {
            let own_pid = std::process::id();
            let uid_min = current_euid();
            assert!(is_pid_protected(1, own_pid, uid_min));
            assert!(is_pid_protected(own_pid, own_pid, uid_min));

            let sleep_bin = ["/bin/sleep", "/usr/bin/sleep"]
                .into_iter()
                .find(|p| Path::new(p).exists())
                .expect("sleep binary present");

            let dir = std::env::temp_dir().join(format!(
                "deepwork-x11-exe-spoof-test-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("comm-spoof")).unwrap();
            fs::create_dir_all(dir.join("exe-spoof")).unwrap();

            // 1. Child process whose /proc/<pid>/comm is "systemd" (while /proc/<pid>/exe
            //    resolves to the real sleep binary) must NOT be protected.
            let comm_symlink = dir.join("comm-spoof/systemd");
            std::os::unix::fs::symlink(sleep_bin, &comm_symlink).unwrap();
            let mut comm_child = Command::new(&comm_symlink)
                .arg("30")
                .spawn()
                .expect("spawn comm-spoofing child");
            let comm_pid = comm_child.id();
            let comm_val = fs::read_to_string(format!("/proc/{comm_pid}/comm")).unwrap_or_default();
            assert_eq!(comm_val.trim(), "systemd");
            assert!(
                !is_pid_protected(comm_pid, own_pid, uid_min),
                "spoofed /proc/<pid>/comm = \"systemd\" must not grant protection"
            );
            let _ = comm_child.kill();
            let _ = comm_child.wait();

            // 2. Child process running a user-owned binary named "systemd" must NOT be protected.
            let fake_systemd = dir.join("exe-spoof/systemd");
            fs::copy(sleep_bin, &fake_systemd).unwrap();
            let mut exe_child = Command::new(&fake_systemd)
                .arg("30")
                .spawn()
                .expect("spawn user-owned systemd binary");
            let exe_pid = exe_child.id();
            assert!(
                !is_pid_protected(exe_pid, own_pid, uid_min),
                "user-owned binary named \"systemd\" must not grant protection"
            );
            let _ = exe_child.kill();
            let _ = exe_child.wait();
            let _ = fs::remove_dir_all(&dir);
        },
    );
}

#[test]
fn close_matching_windows_fails_closed_when_xres_absent_and_ignores_spoofed_wm_pid() {
    let dir = std::env::temp_dir().join(format!(
        "deepwork-x11-no-xres-close-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let sock_path = dir.join("X62");
    let listener = UnixListener::bind(&sock_path).unwrap();

    const ROOT: u32 = 0x100;
    const WIN_SPOOFED: u32 = 0x202;
    const ATOM_CLIENT_LIST: u32 = 100;
    const ATOM_CLOSE_WINDOW: u32 = 101;
    const ATOM_NET_WM_NAME: u32 = 102;
    const ATOM_UTF8_STRING: u32 = 103;
    const ATOM_NET_WM_PID: u32 = 105;

    let closed_windows: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let closed_server = Arc::clone(&closed_windows);

    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut init = [0u8; 12];
        s.read_exact(&mut init).unwrap();
        let mut setup = vec![0u8; 8 + 32 + 4];
        setup[0] = 1;
        let words = ((setup.len() - 8) / 4) as u16;
        setup[6..8].copy_from_slice(&words.to_le_bytes());
        setup[8 + 20] = 1;
        setup[8 + 32..8 + 36].copy_from_slice(&ROOT.to_le_bytes());
        s.write_all(&setup).unwrap();

        let atoms: HashMap<&str, u32> = HashMap::from([
            ("_NET_CLIENT_LIST", ATOM_CLIENT_LIST),
            ("_NET_CLOSE_WINDOW", ATOM_CLOSE_WINDOW),
            ("_NET_WM_NAME", ATOM_NET_WM_NAME),
            ("UTF8_STRING", ATOM_UTF8_STRING),
            ("_NET_WM_PID", ATOM_NET_WM_PID),
        ]);

        let mut head = [0u8; 4];
        while s.read_exact(&mut head).is_ok() {
            let opcode = head[0];
            let words = usize::from(u16::from_le_bytes([head[2], head[3]]));
            let mut rest = vec![0u8; words * 4 - 4];
            s.read_exact(&mut rest).unwrap();
            match opcode {
                OPCODE_INTERN_ATOM => {
                    let nlen = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                    let name = std::str::from_utf8(&rest[4..4 + nlen]).unwrap_or("");
                    assert_ne!(name, "_NET_WM_PID");
                    let atom = atoms.get(name).copied().unwrap_or(0);
                    let mut reply = [0u8; 32];
                    reply[0] = 1;
                    reply[8..12].copy_from_slice(&atom.to_le_bytes());
                    s.write_all(&reply).unwrap();
                }
                OPCODE_QUERY_EXTENSION => {
                    // X-Resource absent (present = 0).
                    let mut reply = [0u8; 32];
                    reply[0] = 1;
                    s.write_all(&reply).unwrap();
                }
                OPCODE_GET_PROPERTY => {
                    let win = u32::from_le_bytes(rest[0..4].try_into().unwrap());
                    let prop = u32::from_le_bytes(rest[4..8].try_into().unwrap());
                    let (fmt, val_len, data): (u8, u32, Vec<u8>) = match (win, prop) {
                        (ROOT, ATOM_CLIENT_LIST) => (32, 1, WIN_SPOOFED.to_le_bytes().to_vec()),
                        (WIN_SPOOFED, ATOM_NET_WM_NAME) => {
                            let t = b"Blocked Target Window";
                            (8, t.len() as u32, t.to_vec())
                        }
                        (WIN_SPOOFED, ATOM_NET_WM_PID) => (32, 1, 1u32.to_le_bytes().to_vec()),
                        _ => (0, 0, Vec::new()),
                    };
                    let padded = pad4(data.len());
                    let mut reply = vec![0u8; 32 + padded];
                    reply[0] = 1;
                    reply[1] = fmt;
                    reply[4..8].copy_from_slice(&((padded / 4) as u32).to_le_bytes());
                    reply[16..20].copy_from_slice(&val_len.to_le_bytes());
                    reply[32..32 + data.len()].copy_from_slice(&data);
                    s.write_all(&reply).unwrap();
                }
                OPCODE_SEND_EVENT => {
                    let ev = &rest[8..40];
                    let target_win = u32::from_le_bytes(ev[4..8].try_into().unwrap());
                    closed_server.lock().unwrap().push(target_win);
                }
                other => panic!("unexpected opcode {other}"),
            }
        }
    });

    let mut conn = X11Connection::connect(&sock_path, None, None).unwrap();
    let rules = vec![("*Blocked Target*".to_string(), "Strict".to_string())];
    let closed = conn.close_matching_windows(&rules, |pid| pid == 1).unwrap();
    drop(conn);
    server.join().unwrap();

    assert_eq!(closed.len(), 1);
    assert_eq!(*closed_windows.lock().unwrap(), vec![WIN_SPOOFED]);

    let _ = fs::remove_dir_all(&dir);
}

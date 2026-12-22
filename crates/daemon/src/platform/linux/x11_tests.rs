use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

use super::*;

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
fn parse_environ_skips_wayland_and_extracts_x11() {
    let x11_env = b"DISPLAY=:1\0XDG_SESSION_TYPE=x11\0XAUTHORITY=/run/user/1000/xauth\0";
    assert_eq!(
        parse_environ_x11_target(x11_env),
        Some(X11Target {
            display: ":1".into(),
            xauthority: Some(PathBuf::from("/run/user/1000/xauth")),
        })
    );

    let wayland_env = b"DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0XDG_SESSION_TYPE=wayland\0";
    assert_eq!(parse_environ_x11_target(wayland_env), None);
    assert_eq!(xwayland_display(wayland_env).as_deref(), Some(":0"));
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

    let mut conn = X11Connection::connect(&sock_path, None).unwrap();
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

    let mut conn = X11Connection::connect(&sock_path, None).unwrap();
    assert_eq!(
        conn.active_window_pid().unwrap(),
        ActiveWindowPid::Pid(4242)
    );
    drop(conn);
    server.join().unwrap();

    // When no X11 targets exist (e.g. Wayland / headless), X11WindowGuard
    // reports unavailable and falls back cleanly with None.
    let mut guard = X11WindowGuard {
        uid_min: u32::MAX,
        own_pid: std::process::id(),
        cached_targets: Some((Instant::now(), Vec::new())),
    };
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
        collect_foreground_pids([(sock_ok, None)]),
        Some(HashSet::from([4242]))
    );
    srv_ok.join().unwrap();

    // 2. No active window (_NET_ACTIVE_WINDOW == 0) -> Some(empty).
    let sock_none = dir.join("X2");
    let _ = fs::remove_file(&sock_none);
    let srv_none =
        spawn_mock_active_window_server(&sock_none, Some(0), None, MockXResConfig::default());
    assert_eq!(
        collect_foreground_pids([(sock_none, None)]),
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
    assert_eq!(collect_foreground_pids([(sock_no_xres, None)]), None);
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
    assert_eq!(collect_foreground_pids([(sock_old_xres, None)]), None);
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
    assert_eq!(collect_foreground_pids([(sock_remote, None)]), None);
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
    assert_eq!(collect_foreground_pids([(sock_invalid_pid, None)]), None);
    srv_invalid_pid.join().unwrap();

    // 7. _NET_ACTIVE_WINDOW atom unsupported -> None (fail closed).
    let sock_no_ewmh = dir.join("X7");
    let _ = fs::remove_file(&sock_no_ewmh);
    let srv_no_ewmh =
        spawn_mock_active_window_server(&sock_no_ewmh, None, None, MockXResConfig::default());
    assert_eq!(collect_foreground_pids([(sock_no_ewmh, None)]), None);
    srv_no_ewmh.join().unwrap();

    let _ = fs::remove_dir_all(&dir);
}

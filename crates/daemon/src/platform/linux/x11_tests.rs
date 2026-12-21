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

#[test]
fn mock_x11_server_closes_only_matching_non_protected_windows() {
    let dir = std::env::temp_dir().join(format!("deepwork-x11-test-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let sock_path = dir.join("X99");
    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();

    const ROOT: u32 = 0x100;
    const WIN_SPORTS: u32 = 0x201; // UTF-8 _NET_WM_NAME match
    const WIN_DOCS: u32 = 0x202; // non-matching window of same browser
    const WIN_PROTECTED: u32 = 0x203; // protected PID even though title matches
    const WIN_LEGACY: u32 = 0x204; // WM_NAME fallback match

    const ATOM_CLIENT_LIST: u32 = 100;
    const ATOM_CLOSE_WINDOW: u32 = 101;
    const ATOM_NET_WM_NAME: u32 = 102;
    const ATOM_UTF8_STRING: u32 = 103;
    const ATOM_WM_NAME: u32 = 104;
    const ATOM_NET_WM_PID: u32 = 105;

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
            let words = usize::from(u16::from_le_bytes([req_head[2], req_head[3]]));
            let mut rest = vec![0u8; words * 4 - 4];
            s.read_exact(&mut rest).unwrap();
            match opcode {
                OPCODE_INTERN_ATOM => {
                    let nlen = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                    let name = std::str::from_utf8(&rest[4..4 + nlen]).unwrap_or("");
                    let atom = atoms.get(name).copied().unwrap_or(0);
                    let mut reply = [0u8; 32];
                    reply[0] = 1;
                    reply[8..12].copy_from_slice(&atom.to_le_bytes());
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
                        (WIN_SPORTS, ATOM_NET_WM_PID) => (32, 1, 2001u32.to_le_bytes().to_vec()),
                        (WIN_DOCS, ATOM_NET_WM_PID) => (32, 1, 2001u32.to_le_bytes().to_vec()),
                        (WIN_PROTECTED, ATOM_NET_WM_PID) => (32, 1, 9999u32.to_le_bytes().to_vec()),
                        (WIN_LEGACY, ATOM_NET_WM_PID) => (32, 1, 2002u32.to_le_bytes().to_vec()),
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
fn mock_x11_server_resolves_active_window_pid() {
    let dir = std::env::temp_dir().join(format!(
        "deepwork-x11-active-pid-test-{}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&dir);
    let sock_path = dir.join("X98");
    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();

    const ROOT: u32 = 0x100;
    const WIN_ACTIVE: u32 = 0x301;
    const ATOM_ACTIVE_WINDOW: u32 = 200;
    const ATOM_NET_WM_PID: u32 = 201;

    let server = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut init = [0u8; 12];
        s.read_exact(&mut init).unwrap();
        assert_eq!(init[0], b'l');

        // Minimal successful Setup reply with 1 screen whose root is ROOT.
        let mut setup = vec![0u8; 8 + 32 + 4];
        setup[0] = 1;
        let words = ((setup.len() - 8) / 4) as u16;
        setup[6..8].copy_from_slice(&words.to_le_bytes());
        setup[8 + 20] = 1; // 1 screen
        setup[8 + 32..8 + 36].copy_from_slice(&ROOT.to_le_bytes());
        s.write_all(&setup).unwrap();

        let mut atoms = HashMap::new();
        atoms.insert("_NET_ACTIVE_WINDOW", ATOM_ACTIVE_WINDOW);
        atoms.insert("_NET_WM_PID", ATOM_NET_WM_PID);

        loop {
            let mut head = [0u8; 4];
            if s.read_exact(&mut head).is_err() {
                break;
            }
            let opcode = head[0];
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
                OPCODE_GET_PROPERTY => {
                    let win = u32::from_le_bytes(rest[0..4].try_into().unwrap());
                    let prop = u32::from_le_bytes(rest[4..8].try_into().unwrap());
                    let (fmt, val_len, data): (u8, u32, Vec<u8>) = match (win, prop) {
                        (ROOT, ATOM_ACTIVE_WINDOW) => (32, 1, WIN_ACTIVE.to_le_bytes().to_vec()),
                        (WIN_ACTIVE, ATOM_NET_WM_PID) => (32, 1, 4242u32.to_le_bytes().to_vec()),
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
                other => panic!("unexpected X11 opcode {other}"),
            }
        }
    });

    let mut conn = X11Connection::connect(&sock_path, None).unwrap();
    assert_eq!(conn.active_window_pid().unwrap(), Some(4242));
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

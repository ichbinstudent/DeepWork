use super::*;

#[test]
fn who_may_connect() {
    let uid = |u| Some(Caller::Uid(u));
    assert!(permitted(Some(&Caller::Admin), Some(&[])));
    assert!(permitted(uid(1000).as_ref(), Some(&[UserId::Uid(1000)])));
    assert!(!permitted(uid(1001).as_ref(), Some(&[UserId::Uid(1000)])));
    assert!(permitted(uid(1001).as_ref(), None));
    assert!(!permitted(None, None));

    // Windows: the whole SID counts, not just its last number.
    let me = "S-1-5-21-1-2-3-1001";
    let allowed: Vec<UserId> = serde_json::from_str(&format!("[\"{me}\", 1000]")).unwrap();
    assert!(permitted(
        Some(&Caller::Sid(me.to_lowercase())),
        Some(&allowed)
    ));
    assert!(!permitted(
        Some(&Caller::Sid("S-1-5-21-9-9-9-1001".into())),
        Some(&allowed)
    ));
    assert!(!permitted(
        Some(&Caller::Sid("S-1-5-21-1-2-3-1000".into())),
        Some(&allowed)
    ));
}

/// Garbage and mangled requests get answers, never a crash, and the
/// service keeps working.
#[test]
fn survives_garbage_and_mangled_requests() {
    use deepwork_core::protocol::Capabilities;
    let daemon = Arc::new(Mutex::new(Daemon::new(
        crate::state::Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    )));
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let samples = [
        r#"{"cmd":"create_block","config":{"name":"x","websites":["a.com"],"lock":"strict"},"password":null}"#,
        r#"{"cmd":"update_block","id":"x","config":{"name":"y","apps":["firefox"]},"password":"p"}"#,
        r#"{"cmd":"start_block","id":"x","minutes":5}"#,
        r#"{"cmd":"unlock","id":"x","response":"abc"}"#,
        r#"{"cmd":"take_break","id":"x","minutes":4294967295}"#,
        r#"{"cmd":"set_settings","settings":{}}"#,
        r#"{"cmd":"freeze","minutes":1}"#,
        r#"{"cmd":"events","since":0}"#,
        r#"{"cmd":"stats","days":4000000000}"#,
    ];
    let junk = b"{}[]\":,0123456789-.eE ntrufalsxyz\\\x00\xff\n";
    for i in 0..3_000 {
        let mut req: Vec<u8> = if i % 3 == 0 {
            (0..next() % 120).map(|_| (next() % 256) as u8).collect()
        } else {
            let mut r = samples[(next() % samples.len() as u64) as usize]
                .as_bytes()
                .to_vec();
            for _ in 0..1 + next() % 4 {
                let at = (next() % r.len() as u64) as usize;
                r[at] = junk[(next() % junk.len() as u64) as usize];
            }
            r
        };
        req.push(b'\n');
        let mut out = Vec::new();
        handle_conn(&req[..], &mut out, daemon.clone(), true);
    }
    // Real requests with silly values are answered too.
    for s in samples {
        let mut out = Vec::new();
        handle_conn(format!("{s}\n").as_bytes(), &mut out, daemon.clone(), true);
        assert!(!out.is_empty(), "{s}");
    }
    let mut out = Vec::new();
    handle_conn(&b"{\"cmd\":\"status\"}\n"[..], &mut out, daemon, true);
    assert!(String::from_utf8_lossy(&out).contains("\"ok\":true"));
}

#[test]
fn refuses_strangers_and_huge_requests() {
    use deepwork_core::protocol::Capabilities;
    let daemon = Arc::new(Mutex::new(Daemon::new(
        crate::state::Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    )));
    // Not permitted: one refusal, without waiting for a request.
    let mut out = Vec::new();
    handle_conn(std::io::empty(), &mut out, daemon.clone(), false);
    assert!(String::from_utf8_lossy(&out).contains("not allowed"));

    let mut out = Vec::new();
    let huge = vec![b'x'; MAX_REQUEST + 10];
    handle_conn(&huge[..], &mut out, daemon.clone(), true);
    assert!(String::from_utf8_lossy(&out).contains("too large"));

    let mut out = Vec::new();
    handle_conn(&b"{\"cmd\":\"ping\"}\n"[..], &mut out, daemon, true);
    assert!(String::from_utf8_lossy(&out).contains("\"ok\":true"));
}

/// One user can't keep other users out, and users can't keep administrators
/// out.
#[test]
fn connections_are_shared_fairly() {
    let slots: &'static Slots = Box::leak(Box::new(Slots::new()));
    let take = |caller: &Caller| slots.take(caller);
    let mut held = vec![];
    for _ in 0..MAX_PER_USER {
        held.push(take(&Caller::Uid(1)).unwrap());
    }
    assert!(take(&Caller::Uid(1)).is_none());
    assert!(take(&Caller::Sid("S-1-5-21-1".into())).is_some());
    held.pop();
    held.push(take(&Caller::Uid(1)).unwrap());

    let mut uid = 2;
    while let Some(slot) = take(&Caller::Uid(uid)) {
        held.push(slot);
        uid += 1;
    }
    assert_eq!(held.len(), MAX_CONNECTIONS - KEPT_FOR_ADMINS);
    for _ in 0..KEPT_FOR_ADMINS {
        held.push(take(&Caller::Admin).unwrap());
    }
    assert!(take(&Caller::Admin).is_none());
    drop(held);
    assert!(slots.0.lock().unwrap().is_empty());
}

#[test]
fn slim_status_omits_large_website_lists_on_the_wire() {
    use deepwork_core::model::BlockConfig;
    use deepwork_core::protocol::{Capabilities, Status};

    let daemon = Arc::new(Mutex::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    {
        let mut d = daemon.lock().unwrap();
        for b in 0..2 {
            let websites = (0..10_000)
                .map(|i| format!("site-{b}-{i:05}.example.com"))
                .collect();
            let r = d.handle(
                Request::CreateBlock {
                    config: BlockConfig {
                        name: format!("Block {b}"),
                        websites,
                        ..Default::default()
                    },
                    password: None,
                },
                1_800_000_000.0,
            );
            assert!(r.ok, "{:?}", r.error);
        }
    }

    // Full status contains all 20,000 websites.
    let mut full_out = Vec::new();
    handle_conn(
        &b"{\"cmd\":\"status\"}\n"[..],
        &mut full_out,
        daemon.clone(),
        true,
    );
    assert!(full_out.len() > 400_000, "full_out={}", full_out.len());
    let full: Response<Status> = serde_json::from_slice(&full_out).unwrap();
    assert!(full.ok);
    assert!(!full.data.configs_omitted);
    let ver = full.data.config_version;
    assert_eq!(full.data.blocks.len(), 2);
    assert_eq!(full.data.blocks[0].effective_website_count, 10_000);
    assert_eq!(full.data.blocks[1].effective_website_count, 10_000);

    // Matching known_config_version drops wire size under 2,000 bytes.
    let req = format!("{{\"cmd\":\"status\",\"known_config_version\":{ver}}}\n");
    let mut slim_out = Vec::new();
    handle_conn(req.as_bytes(), &mut slim_out, daemon, true);
    assert!(
        slim_out.len() < 2_000,
        "expected slim status < 2000 bytes, got {}",
        slim_out.len()
    );
    assert!(
        !std::str::from_utf8(&slim_out)
            .unwrap()
            .contains("example.com")
    );
    let slim: Response<Status> = serde_json::from_slice(&slim_out).unwrap();
    assert!(slim.ok);
    assert!(slim.data.configs_omitted);
    assert_eq!(slim.data.blocks[0].effective_website_count, 10_000);
    assert_eq!(slim.data.blocks[1].effective_website_count, 10_000);
}

#[cfg(unix)]
#[test]
fn status_ipc_roundtrip_20k_websites() {
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use deepwork_core::client::Client;
    use deepwork_core::model::BlockConfig;
    use deepwork_core::protocol::Capabilities;

    let daemon = Arc::new(Mutex::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    {
        let mut d = daemon.lock().unwrap();
        for b in 0..2 {
            let websites = (0..10_000)
                .map(|i| format!("site-{b}-{i:05}.example.com"))
                .collect();
            let r = d.handle(
                Request::CreateBlock {
                    config: BlockConfig {
                        name: format!("Block {b}"),
                        websites,
                        ..Default::default()
                    },
                    password: None,
                },
                1_800_000_000.0,
            );
            assert!(r.ok, "{:?}", r.error);
        }
    }

    let sock = std::env::temp_dir().join(format!(
        "deepwork-bench-{}-{}.sock",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let daemon_srv = daemon.clone();
    let srv = std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if stop_srv.load(Ordering::Relaxed) {
                break;
            }
            let r = stream.try_clone().unwrap();
            handle_conn(r, stream, daemon_srv.clone(), true);
        }
    });

    let client = Client::new(sock.to_string_lossy().into_owned());

    // Measure full-config round-trip.
    let mut full_times = Vec::with_capacity(25);
    let mut ver = 0;
    for _ in 0..25 {
        let t0 = Instant::now();
        let s = client.status().unwrap();
        full_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert!(!s.configs_omitted);
        assert_eq!(s.blocks.len(), 2);
        assert_eq!(s.blocks[0].config.websites.len(), 10_000);
        ver = s.config_version;
    }
    full_times.sort_by(f64::total_cmp);

    // Measure steady-state slim round-trip.
    let mut slim_times = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let s = client.status_since(Some(ver)).unwrap();
        slim_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert!(s.configs_omitted);
        assert_eq!(s.config_version, ver);
        assert_eq!(s.blocks[0].effective_website_count, 10_000);
        assert_eq!(s.blocks[1].effective_website_count, 10_000);
    }
    slim_times.sort_by(f64::total_cmp);

    let full_wire = daemon.lock().unwrap().handle_to_wire(
        Request::Status {
            known_config_version: None,
        },
        1_800_000_000.0,
    );
    let slim_wire = daemon.lock().unwrap().handle_to_wire(
        Request::Status {
            known_config_version: Some(ver),
        },
        1_800_000_000.0,
    );
    assert!(slim_wire.len() < 2_000);
    eprintln!(
        "20k-website IPC: full_wire_bytes={} full_median_ms={:.3} slim_wire_bytes={} slim_median_ms={:.3}",
        full_wire.len(),
        full_times[full_times.len() / 2],
        slim_wire.len(),
        slim_times[slim_times.len() / 2],
    );

    drop(client);
    stop.store(true, Ordering::Relaxed);
    let _ = std::os::unix::net::UnixStream::connect(&sock);
    srv.join().unwrap();
    let _ = std::fs::remove_file(&sock);
}

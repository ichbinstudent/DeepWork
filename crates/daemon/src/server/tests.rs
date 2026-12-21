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
    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    )));
    let limiter = HashRateLimiter::new(HASH_BURST, HASH_REFILL_INTERVAL);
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
        handle_conn_with_limiter(
            &req[..],
            &mut out,
            daemon.clone(),
            Some(Caller::Admin),
            true,
            &limiter,
        );
    }
    // Real requests with silly values are answered too.
    for s in samples {
        let mut out = Vec::new();
        handle_conn_with_limiter(
            format!("{s}\n").as_bytes(),
            &mut out,
            daemon.clone(),
            Some(Caller::Admin),
            true,
            &limiter,
        );
        assert!(!out.is_empty(), "{s}");
    }
    let mut out = Vec::new();
    handle_conn_with_limiter(
        &b"{\"cmd\":\"status\"}\n"[..],
        &mut out,
        daemon,
        Some(Caller::Admin),
        true,
        &limiter,
    );
    assert!(String::from_utf8_lossy(&out).contains("\"ok\":true"));
}

#[test]
fn refuses_strangers_and_huge_requests() {
    use deepwork_core::protocol::Capabilities;
    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        String::new(),
        Capabilities::all("test"),
    )));
    // Not permitted: one refusal, without waiting for a request.
    let mut out = Vec::new();
    handle_conn(std::io::empty(), &mut out, daemon.clone(), None, false);
    let resp: Response = serde_json::from_slice(&out).unwrap();
    assert!(!resp.ok);
    assert_eq!(resp.error_code, Some(ErrorCode::Unauthorized));
    assert!(resp.error.as_deref().unwrap_or("").contains("not allowed"));

    let mut out = Vec::new();
    let huge = vec![b'x'; MAX_REQUEST + 10];
    handle_conn(
        &huge[..],
        &mut out,
        daemon.clone(),
        Some(Caller::Admin),
        true,
    );
    assert!(String::from_utf8_lossy(&out).contains("too large"));

    let mut out = Vec::new();
    handle_conn(
        &b"{\"cmd\":\"ping\"}\n"[..],
        &mut out,
        daemon,
        Some(Caller::Admin),
        true,
    );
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

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    {
        let mut d = daemon.write().unwrap();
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
        Some(Caller::Admin),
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
    handle_conn(
        req.as_bytes(),
        &mut slim_out,
        daemon,
        Some(Caller::Admin),
        true,
    );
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

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    {
        let mut d = daemon.write().unwrap();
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
            handle_conn(r, stream, daemon_srv.clone(), Some(Caller::Admin), true);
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

    let full_wire = daemon.write().unwrap().handle_to_wire(
        Request::Status {
            known_config_version: None,
        },
        1_800_000_000.0,
    );
    let slim_wire = daemon.write().unwrap().handle_to_wire(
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

fn send_req(
    daemon: &Arc<RwLock<Daemon>>,
    caller: Caller,
    limiter: &HashRateLimiter,
    req: &Request,
) -> Response {
    let mut input = serde_json::to_vec(req).unwrap();
    input.push(b'\n');
    let mut out = Vec::new();
    handle_conn_with_limiter(
        &input[..],
        &mut out,
        daemon.clone(),
        Some(caller),
        true,
        limiter,
    );
    serde_json::from_slice(&out).unwrap()
}

#[test]
fn password_hash_rate_limiter_is_per_caller_and_refills() {
    let limiter = HashRateLimiter::new(3, Duration::from_secs(2));
    let start = Instant::now();
    let u1 = Caller::Uid(1000);
    let u2 = Caller::Uid(1001);

    // Caller u1 consumes its burst.
    assert!(limiter.check_at(&u1, start));
    assert!(limiter.check_at(&u1, start));
    assert!(limiter.check_at(&u1, start));
    assert!(!limiter.check_at(&u1, start));

    // Other callers and Admin are unaffected.
    assert!(limiter.check_at(&Caller::Admin, start));
    assert!(limiter.check_at(&u2, start));

    // After one refill interval, u1 gets one token back.
    assert!(limiter.check_at(&u1, start + Duration::from_secs(2)));
    assert!(!limiter.check_at(&u1, start + Duration::from_secs(2)));
}

#[test]
fn rate_limit_rejects_password_burst_without_blocking_other_callers() {
    use deepwork_core::model::{BlockConfig, LockKind};
    use deepwork_core::protocol::Capabilities;

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    let limiter = HashRateLimiter::new(1, Duration::from_secs(60));
    let pw_cfg = BlockConfig {
        name: "Pw".into(),
        websites: vec!["example.com".into()],
        lock: LockKind::Password,
        ..Default::default()
    };

    // First password-bearing create for Uid(1000) succeeds.
    let r1 = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::CreateBlock {
            config: pw_cfg.clone(),
            password: Some("secret-one".into()),
        },
    );
    assert!(r1.ok, "{:?}", r1.error);

    // Second immediate password-bearing create for Uid(1000) is rate-limited.
    let r2 = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::CreateBlock {
            config: pw_cfg.clone(),
            password: Some("secret-two".into()),
        },
    );
    assert!(!r2.ok);
    assert!(
        r2.error
            .as_deref()
            .unwrap_or("")
            .contains("Too many password changes")
    );

    // Non-password requests for Uid(1000) still succeed.
    let r3 = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::CreateBlock {
            config: BlockConfig {
                name: "NoPw".into(),
                websites: vec!["example.com".into()],
                lock: LockKind::None,
                ..Default::default()
            },
            password: None,
        },
    );
    assert!(r3.ok, "{:?}", r3.error);

    // Caller::Admin is not throttled by Uid(1000).
    let r4 = send_req(
        &daemon,
        Caller::Admin,
        &limiter,
        &Request::CreateBlock {
            config: pw_cfg,
            password: Some("admin-secret".into()),
        },
    );
    assert!(r4.ok, "{:?}", r4.error);
}

#[test]
fn update_block_enforces_password_rate_limit_and_empty_password_bypass() {
    use deepwork_core::model::{BlockConfig, LockKind};
    use deepwork_core::protocol::Capabilities;

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    let limiter = HashRateLimiter::new(1, Duration::from_secs(60));
    let mut cfg = BlockConfig {
        name: "Editable".into(),
        websites: vec!["example.com".into()],
        lock: LockKind::None,
        ..Default::default()
    };

    // Empty password on CreateBlock does not consume a rate-limiter token.
    let created = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::CreateBlock {
            config: cfg.clone(),
            password: Some(String::new()),
        },
    );
    assert!(created.ok, "{:?}", created.error);
    let id = created.data.as_str().unwrap().to_string();

    // Empty password on UpdateBlock also does not consume a token.
    cfg.websites.push("example.org".into());
    let empty_update = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::UpdateBlock {
            id: id.clone(),
            config: cfg.clone(),
            password: Some(String::new()),
        },
    );
    assert!(empty_update.ok, "{:?}", empty_update.error);

    // First non-empty password UpdateBlock consumes Uid(1000)'s single token and succeeds.
    cfg.lock = LockKind::Password;
    let first_pw_update = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::UpdateBlock {
            id: id.clone(),
            config: cfg.clone(),
            password: Some("secret-one".into()),
        },
    );
    assert!(first_pw_update.ok, "{:?}", first_pw_update.error);

    // Second immediate non-empty password UpdateBlock is throttled.
    let throttled_update = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::UpdateBlock {
            id: id.clone(),
            config: cfg.clone(),
            password: Some("secret-two".into()),
        },
    );
    assert!(!throttled_update.ok);
    assert!(
        throttled_update
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Too many password changes")
    );

    // Empty password on UpdateBlock still bypasses the exhausted bucket.
    cfg.websites.push("example.net".into());
    let bypass_update = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::UpdateBlock {
            id: id.clone(),
            config: cfg.clone(),
            password: Some(String::new()),
        },
    );
    assert!(bypass_update.ok, "{:?}", bypass_update.error);

    // Caller::Admin is unaffected by Uid(1000)'s exhausted bucket.
    let admin_update = send_req(
        &daemon,
        Caller::Admin,
        &limiter,
        &Request::UpdateBlock {
            id,
            config: cfg,
            password: Some("admin-secret".into()),
        },
    );
    assert!(admin_update.ok, "{:?}", admin_update.error);
}

#[test]
fn take_non_empty_password_clears_empty_and_non_empty_fields() {
    use deepwork_core::model::BlockConfig;

    let mut create_empty = Request::CreateBlock {
        config: BlockConfig::default(),
        password: Some(String::new()),
    };
    assert_eq!(take_non_empty_password(&mut create_empty), None);
    assert!(matches!(
        create_empty,
        Request::CreateBlock { password: None, .. }
    ));

    let mut update_empty = Request::UpdateBlock {
        id: "b1".into(),
        config: BlockConfig::default(),
        password: Some(String::new()),
    };
    assert_eq!(take_non_empty_password(&mut update_empty), None);
    assert!(matches!(
        update_empty,
        Request::UpdateBlock { password: None, .. }
    ));

    let mut update_pw = Request::UpdateBlock {
        id: "b1".into(),
        config: BlockConfig::default(),
        password: Some("secret".into()),
    };
    assert_eq!(
        take_non_empty_password(&mut update_pw).as_deref(),
        Some("secret")
    );
    assert!(matches!(
        update_pw,
        Request::UpdateBlock { password: None, .. }
    ));
}

#[test]
fn concurrent_reads_stay_fast_during_password_operations() {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicBool, Ordering};

    use deepwork_core::model::{BlockConfig, LockKind};
    use deepwork_core::protocol::Capabilities;

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    let limiter = Arc::new(HashRateLimiter::new(10, Duration::from_secs(1)));

    let create = send_req(
        &daemon,
        Caller::Admin,
        &limiter,
        &Request::CreateBlock {
            config: BlockConfig {
                name: "Work".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Password,
                ..Default::default()
            },
            password: Some("correct-pass".into()),
        },
    );
    assert!(create.ok);
    let id = create.data.as_str().unwrap().to_string();
    assert!(
        send_req(
            &daemon,
            Caller::Admin,
            &limiter,
            &Request::StartBlock {
                id: id.clone(),
                minutes: 30,
                pomodoro: None,
            },
        )
        .ok
    );
    // Prime time zone once so subsequent Status polls take the shared read path.
    assert!(
        send_req(
            &daemon,
            Caller::Admin,
            &limiter,
            &Request::Status {
                known_config_version: None,
            },
        )
        .ok
    );

    let done = Arc::new(AtomicBool::new(false));
    let start_barrier = Arc::new(Barrier::new(3));

    let d1 = daemon.clone();
    let l1 = limiter.clone();
    let b1 = start_barrier.clone();
    let id1 = id.clone();
    let unlock_thread = std::thread::spawn(move || {
        b1.wait();
        let t0 = Instant::now();
        let resp = send_req(
            &d1,
            Caller::Uid(1000),
            &l1,
            &Request::Unlock {
                id: id1,
                response: "wrong-pass".into(),
                scope: deepwork_core::protocol::UnlockScope::Session,
            },
        );
        let elapsed = t0.elapsed();
        assert!(!resp.ok);
        elapsed
    });

    let d2 = daemon.clone();
    let l2 = limiter.clone();
    let b2 = start_barrier.clone();
    let create_thread = std::thread::spawn(move || {
        b2.wait();
        let t0 = Instant::now();
        let resp = send_req(
            &d2,
            Caller::Uid(1001),
            &l2,
            &Request::CreateBlock {
                config: BlockConfig {
                    name: "Other".into(),
                    websites: vec!["news.ycombinator.com".into()],
                    lock: LockKind::Password,
                    ..Default::default()
                },
                password: Some("another-pass".into()),
            },
        );
        let elapsed = t0.elapsed();
        assert!(resp.ok, "{:?}", resp.error);
        elapsed
    });

    let d3 = daemon.clone();
    let l3 = limiter.clone();
    let done3 = done.clone();
    let poll_thread = std::thread::spawn(move || {
        start_barrier.wait();
        let mut status_latencies = Vec::new();
        let mut worst_in_flight_read = Duration::ZERO;
        let mut in_flight_cycles = 0usize;
        while !done3.load(Ordering::Acquire) || status_latencies.len() < 20 {
            let started_in_flight = !done3.load(Ordering::Acquire);

            let t0 = Instant::now();
            let resp = send_req(
                &d3,
                Caller::Admin,
                &l3,
                &Request::Status {
                    known_config_version: None,
                },
            );
            let status_elapsed = t0.elapsed();
            assert!(resp.ok);
            status_latencies.push(status_elapsed);

            assert!(send_req(&d3, Caller::Admin, &l3, &Request::Ping).ok);

            let t_events = Instant::now();
            assert!(send_req(&d3, Caller::Admin, &l3, &Request::Events { since: 0 }).ok);
            let events_elapsed = t_events.elapsed();

            let t_stats = Instant::now();
            assert!(
                send_req(
                    &d3,
                    Caller::Admin,
                    &l3,
                    &Request::Stats {
                        days: 7,
                        start_date: None,
                        end_date: None,
                        block_id: None,
                    }
                )
                .ok
            );
            let stats_elapsed = t_stats.elapsed();

            if started_in_flight {
                worst_in_flight_read = worst_in_flight_read
                    .max(status_elapsed)
                    .max(events_elapsed)
                    .max(stats_elapsed);
            }
            if !done3.load(Ordering::Acquire) {
                in_flight_cycles += 1;
            }
        }
        (status_latencies, worst_in_flight_read, in_flight_cycles)
    });

    let unlock_dur = unlock_thread.join().unwrap();
    let create_dur = create_thread.join().unwrap();
    done.store(true, Ordering::Release);
    let (mut latencies, worst_in_flight_read, in_flight_cycles) = poll_thread.join().unwrap();
    let min_pw_dur = unlock_dur.min(create_dur);

    // 1. Structural concurrency: multiple full read cycles must complete while
    //    password hashing/verification is still in flight.
    assert!(
        in_flight_cycles >= 10,
        "expected >= 10 read cycles to complete while password ops were in flight, got {in_flight_cycles} \
         (unlock={unlock_dur:?}, create={create_dur:?})"
    );

    // 2. Non-blocking guarantee: no in-flight read may stall for a significant
    //    fraction of a password operation. Comparing against `min_pw_dur / 2`
    //    self-calibrates across debug/release builds and loaded CI runners while
    //    still catching any regression that holds the write lock across PBKDF2.
    let stall_limit = min_pw_dur / 2;
    assert!(
        worst_in_flight_read < stall_limit,
        "in-flight read stalled for {worst_in_flight_read:?} (limit {stall_limit:?}, \
         unlock={unlock_dur:?}, create={create_dur:?})"
    );

    // 3. Steady-state speed: median Status latency stays low without being
    //    tripped by occasional OS scheduler preemptions under parallel `cargo test`.
    latencies.sort();
    let median = latencies[latencies.len() / 2];
    let median_limit = Duration::from_millis(50).min(min_pw_dur / 10);
    assert!(
        median < median_limit,
        "Status median latency {median:?} exceeded {median_limit:?} across {} samples \
         (unlock={unlock_dur:?}, create={create_dur:?})",
        latencies.len()
    );
}

#[test]
fn parallel_wrong_unlocks_enforce_backoff_without_bypass() {
    use std::sync::Barrier;

    use deepwork_core::model::{BlockConfig, LockKind};
    use deepwork_core::protocol::Capabilities;

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    let limiter = Arc::new(HashRateLimiter::new(10, Duration::from_secs(1)));

    let create = send_req(
        &daemon,
        Caller::Admin,
        &limiter,
        &Request::CreateBlock {
            config: BlockConfig {
                name: "Locked".into(),
                websites: vec!["reddit.com".into()],
                lock: LockKind::Password,
                ..Default::default()
            },
            password: Some("right-password".into()),
        },
    );
    let id = create.data.as_str().unwrap().to_string();
    assert!(
        send_req(
            &daemon,
            Caller::Admin,
            &limiter,
            &Request::StartBlock {
                id: id.clone(),
                minutes: 30,
                pomodoro: None,
            },
        )
        .ok
    );

    // 4 wrong guesses leave 1 free guess before exponential backoff activates.
    for _ in 0..4 {
        let r = send_req(
            &daemon,
            Caller::Uid(1000),
            &limiter,
            &Request::Unlock {
                id: id.clone(),
                response: "wrong".into(),
                scope: deepwork_core::protocol::UnlockScope::Session,
            },
        );
        assert_eq!(r.error.as_deref(), Some("Wrong password"));
    }

    // 6 simultaneous wrong guesses race on the 5th attempt: only one may run
    // PBKDF2 and trigger the 5-second backoff; the others are rejected immediately.
    let barrier = Arc::new(Barrier::new(6));
    let mut handles = Vec::new();
    for _ in 0..6 {
        let d = daemon.clone();
        let l = limiter.clone();
        let b = barrier.clone();
        let id = id.clone();
        handles.push(std::thread::spawn(move || {
            b.wait();
            send_req(
                &d,
                Caller::Uid(1000),
                &l,
                &Request::Unlock {
                    id,
                    response: "wrong".into(),
                    scope: deepwork_core::protocol::UnlockScope::Session,
                },
            )
        }));
    }
    let mut backoff_triggered = 0;
    let mut in_progress_rejected = 0;
    for h in handles {
        let r = h.join().unwrap();
        assert!(!r.ok);
        let msg = r.error.unwrap_or_default();
        if msg.contains("Try again in 5 seconds") {
            backoff_triggered += 1;
        } else if msg.contains("already in progress") || msg.contains("Too many wrong passwords") {
            in_progress_rejected += 1;
        } else {
            panic!("unexpected unlock error: {msg}");
        }
    }
    assert_eq!(backoff_triggered, 1);
    assert_eq!(in_progress_rejected, 5);

    // Even the right password is now blocked by backoff.
    let r = send_req(
        &daemon,
        Caller::Uid(1000),
        &limiter,
        &Request::Unlock {
            id,
            response: "right-password".into(),
            scope: deepwork_core::protocol::UnlockScope::Session,
        },
    );
    assert!(!r.ok);
    assert!(
        r.error
            .as_deref()
            .unwrap_or("")
            .contains("Too many wrong passwords")
    );
}

#[test]
fn password_create_update_and_unlock_over_ipc() {
    use deepwork_core::model::{BlockConfig, LockKind};
    use deepwork_core::protocol::Capabilities;

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    let limiter = HashRateLimiter::new(10, Duration::from_secs(1));

    let cfg = BlockConfig {
        name: "PwBlock".into(),
        websites: vec!["example.com".into()],
        lock: LockKind::Password,
        ..Default::default()
    };
    let created = send_req(
        &daemon,
        Caller::Admin,
        &limiter,
        &Request::CreateBlock {
            config: cfg.clone(),
            password: Some("pass-v1".into()),
        },
    );
    assert!(created.ok);
    let id = created.data.as_str().unwrap().to_string();

    // Update password while unlocked.
    let updated = send_req(
        &daemon,
        Caller::Admin,
        &limiter,
        &Request::UpdateBlock {
            id: id.clone(),
            config: cfg.clone(),
            password: Some("pass-v2".into()),
        },
    );
    assert!(updated.ok, "{:?}", updated.error);

    // Invalid update (unknown block) discards pre-hashed password cleanly.
    let missing = send_req(
        &daemon,
        Caller::Admin,
        &limiter,
        &Request::UpdateBlock {
            id: "does-not-exist".into(),
            config: cfg,
            password: Some("unused".into()),
        },
    );
    assert!(!missing.ok);

    // Start block: old password fails, new password unlocks.
    assert!(
        send_req(
            &daemon,
            Caller::Admin,
            &limiter,
            &Request::StartBlock {
                id: id.clone(),
                minutes: 30,
                pomodoro: None,
            },
        )
        .ok
    );
    assert!(
        !send_req(
            &daemon,
            Caller::Admin,
            &limiter,
            &Request::Unlock {
                id: id.clone(),
                response: "pass-v1".into(),
                scope: deepwork_core::protocol::UnlockScope::Session,
            },
        )
        .ok
    );
    assert!(
        send_req(
            &daemon,
            Caller::Admin,
            &limiter,
            &Request::Unlock {
                id,
                response: "pass-v2".into(),
                scope: deepwork_core::protocol::UnlockScope::Session,
            },
        )
        .ok
    );
}

#[test]
fn ipc_dispatch_compensates_clock_jump_before_next_tick() {
    use deepwork_core::model::{BlockConfig, LockKind, fixed_zone};
    use deepwork_core::protocol::{Capabilities, Status, UnlockScope};

    let utc = fixed_zone(0);
    let t0 = 1_800_000_000.0;
    let mono0 = 10_000.0;

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-ipc".into(),
        Capabilities::all("test"),
    )));
    let limiter = HashRateLimiter::new(HASH_BURST, HASH_REFILL_INTERVAL);

    let dispatch = |req: Request, wall: f64, mono: f64| -> Response {
        let z = utc.clone();
        let wire =
            dispatch_request_with_clock(req, &daemon, None, Some(&Caller::Admin), &limiter, || {
                (wall, mono, z.clone())
            });
        serde_json::from_slice(&wire).unwrap()
    };

    // Initialize baselines and create a strict block + a password-locked block.
    daemon
        .write()
        .unwrap()
        .sync_clock_and_zone(t0, mono0, utc.clone());

    let strict_cfg = BlockConfig {
        name: "Strict".into(),
        websites: vec!["reddit.com".into()],
        lock: LockKind::Strict,
        ..Default::default()
    };
    let strict_id: String = serde_json::from_value(
        dispatch(
            Request::CreateBlock {
                config: strict_cfg.clone(),
                password: None,
            },
            t0,
            mono0,
        )
        .data,
    )
    .unwrap();
    assert!(
        dispatch(
            Request::StartBlock {
                id: strict_id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            t0,
            mono0,
        )
        .ok
    );

    let pw_cfg = BlockConfig {
        name: "Pw".into(),
        websites: vec!["news.ycombinator.com".into()],
        lock: LockKind::Password,
        ..Default::default()
    };
    let pw_id: String = serde_json::from_value(
        dispatch(
            Request::CreateBlock {
                config: pw_cfg,
                password: Some("correct-pass".into()),
            },
            t0,
            mono0,
        )
        .data,
    )
    .unwrap();
    assert!(
        dispatch(
            Request::StartBlock {
                id: pw_id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            t0,
            mono0,
        )
        .ok
    );

    // Advance past the 60s Strict undo grace window so the strict block is armed and locked.
    let t1 = t0 + 65.0;
    let mono1 = mono0 + 65.0;

    // Exhaust free guesses so password backoff (5s) is active.
    for _ in 0..5 {
        let r = dispatch(
            Request::Unlock {
                id: pw_id.clone(),
                response: "wrong".into(),
                scope: UnlockScope::Session,
            },
            t1,
            mono1,
        );
        assert!(!r.ok);
    }

    // Confirm read-only Status needs no clock sync when clock advances normally.
    assert!(
        !daemon
            .read()
            .unwrap()
            .needs_clock_sync(t1 + 0.5, mono1 + 0.5)
    );

    // Jump wall clock forward by +20 minutes (past both the 10-min session and 5s backoff)
    // while monotonic time only advances 0.5s — BEFORE any tick runs!
    let jumped_wall = t1 + 1200.5;
    let jumped_mono = mono1 + 0.5;

    assert!(
        daemon
            .read()
            .unwrap()
            .needs_clock_sync(jumped_wall, jumped_mono)
    );

    // StopBlock must be refused because the session deadline was shifted before evaluation.
    let stop_res = dispatch(
        Request::StopBlock {
            id: strict_id.clone(),
        },
        jumped_wall,
        jumped_mono,
    );
    assert!(!stop_res.ok, "StopBlock must be refused after clock jump");

    // DeleteBlock must be refused.
    let del_res = dispatch(
        Request::DeleteBlock {
            id: strict_id.clone(),
        },
        jumped_wall + 0.1,
        jumped_mono + 0.1,
    );
    assert!(!del_res.ok, "DeleteBlock must be refused after clock jump");

    // UpdateBlock (weakening by removing websites) must be refused.
    let mut weakened = strict_cfg;
    weakened.websites.clear();
    let upd_res = dispatch(
        Request::UpdateBlock {
            id: strict_id,
            config: weakened,
            password: None,
        },
        jumped_wall + 0.2,
        jumped_mono + 0.2,
    );
    assert!(!upd_res.ok, "UpdateBlock must be refused after clock jump");

    // Unlock must still be blocked by the shifted password backoff even with the right password.
    let unlock_res = dispatch(
        Request::Unlock {
            id: pw_id,
            response: "correct-pass".into(),
            scope: UnlockScope::Session,
        },
        jumped_wall + 0.3,
        jumped_mono + 0.3,
    );
    assert!(
        !unlock_res.ok,
        "Unlock must still enforce shifted password backoff"
    );
    assert!(
        unlock_res
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Too many wrong passwords"),
        "expected backoff error, got: {:?}",
        unlock_res.error
    );

    // Status reflects the shifted session_until.
    let status_wire = dispatch_request_with_clock(
        Request::Status {
            known_config_version: None,
        },
        &daemon,
        None,
        Some(&Caller::Admin),
        &limiter,
        || (jumped_wall + 0.4, jumped_mono + 0.4, utc.clone()),
    );
    let status: Response<Status> = serde_json::from_slice(&status_wire).unwrap();
    assert!(status.ok);
    assert!(status.data.blocks.iter().all(|b| b.locked && b.active));
}

#[test]
fn critical_ipc_mutations_commit_synchronously_before_reply() {
    use deepwork_core::model::{BlockConfig, LockKind, Settings};
    use deepwork_core::protocol::Capabilities;

    let dir = std::env::temp_dir().join(format!("dw-server-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    let config_path = crate::persist::config_path(&state_path);
    let config_backup = config_path.with_extension("json.bak");
    let runtime_path = crate::persist::runtime_path(&state_path);
    let runtime_backup = runtime_path.with_extension("json.bak");

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    let saver = Arc::new(crate::persist::Saver::new(
        state_path.clone(),
        daemon.clone(),
    ));

    let send_sync = |req: &Request| -> Response {
        let mut line = serde_json::to_vec(req).unwrap();
        line.push(b'\n');
        let mut out = Vec::new();
        handle_conn_with_saver(
            &line[..],
            &mut out,
            daemon.clone(),
            saver.clone(),
            Some(Caller::Admin),
            true,
        );
        serde_json::from_slice(&out).unwrap()
    };

    // CreateBlock commits immediately before reply.
    let cfg = BlockConfig {
        name: "Focus".into(),
        websites: vec!["example.com".into()],
        lock: LockKind::Password,
        allowance_minutes: 10,
        ..Default::default()
    };
    let created = send_sync(&Request::CreateBlock {
        config: cfg.clone(),
        password: Some("correct-horse".into()),
    });
    assert!(created.ok, "{:?}", created.error);
    let id = created.data.as_str().unwrap().to_string();
    assert!(config_path.exists());
    assert!(config_backup.exists());
    assert_eq!(
        crate::persist::load(&state_path)
            .unwrap()
            .persisted
            .blocks
            .len(),
        1
    );

    // StartBlock commits immediately before reply.
    assert!(
        send_sync(&Request::StartBlock {
            id: id.clone(),
            minutes: 30,
            pomodoro: None,
        })
        .ok
    );
    assert!(runtime_path.exists());
    assert!(runtime_backup.exists());
    let after_start = crate::persist::load(&state_path).unwrap().persisted;
    assert!(after_start.blocks[0].rt.session_until > 0.0);

    // TakeBreak and EndBreak commit immediately before reply.
    assert!(
        send_sync(&Request::TakeBreak {
            id: id.clone(),
            minutes: 2,
        })
        .ok
    );
    assert!(
        crate::persist::load(&state_path).unwrap().persisted.blocks[0]
            .rt
            .pause_until
            > 0.0
    );
    assert!(send_sync(&Request::EndBreak { id: id.clone() }).ok);
    assert_eq!(
        crate::persist::load(&state_path).unwrap().persisted.blocks[0]
            .rt
            .pause_until,
        0.0
    );

    // SetSettings commits immediately before reply.
    let settings = Settings {
        block_doh: true,
        ..Default::default()
    };
    assert!(send_sync(&Request::SetSettings { settings }).ok);
    assert!(
        crate::persist::load(&state_path)
            .unwrap()
            .persisted
            .settings
            .block_doh
    );

    // 5 failed password guesses commit backoff synchronously before each reply.
    for _ in 0..5 {
        let resp = send_sync(&Request::Unlock {
            id: id.clone(),
            response: "wrong-guess".into(),
            scope: deepwork_core::protocol::UnlockScope::Session,
        });
        assert!(!resp.ok);
    }
    let persisted_after_guesses = crate::persist::load(&state_path).unwrap().persisted;
    assert_eq!(persisted_after_guesses.guesses[&id].0, 5);

    // Simulate immediate daemon restart from state.json: backoff is enforced on next attempt.
    let mut restarted = Daemon::new(
        persisted_after_guesses,
        "boot-2".into(),
        Capabilities::all("test"),
    );
    let blocked = restarted.handle(
        Request::Unlock {
            id,
            response: "correct-horse".into(),
            scope: deepwork_core::protocol::UnlockScope::Session,
        },
        deepwork_core::now(),
    );
    assert!(!blocked.ok);
    assert!(
        blocked
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Too many wrong passwords"),
        "expected backoff after restart, got: {:?}",
        blocked.error
    );

    // Freeze commits immediately before reply.
    assert!(send_sync(&Request::Freeze { minutes: 5 }).ok);
    assert!(
        crate::persist::load(&state_path)
            .unwrap()
            .persisted
            .frozen_until
            > 0.0
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ipc_reports_error_when_synchronous_save_fails() {
    use deepwork_core::protocol::Capabilities;

    let missing_dir = std::env::temp_dir().join(format!(
        "dw-server-sync-fail-{}/nonexistent",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(missing_dir.parent().unwrap());
    let state_path = missing_dir.join("state.json");

    let daemon = Arc::new(RwLock::new(Daemon::new(
        crate::state::Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    )));
    let saver = Arc::new(crate::persist::Saver::new(state_path, daemon.clone()));

    let mut line = serde_json::to_vec(&Request::Freeze { minutes: 5 }).unwrap();
    line.push(b'\n');
    let mut out = Vec::new();
    handle_conn_with_saver(
        &line[..],
        &mut out,
        daemon.clone(),
        saver,
        Some(Caller::Admin),
        true,
    );
    let resp: Response = serde_json::from_slice(&out).unwrap();
    assert!(!resp.ok, "must not confirm unpersisted lock state");
    assert!(
        resp.error
            .as_deref()
            .unwrap_or_default()
            .contains("Could not save state"),
        "unexpected error: {:?}",
        resp.error
    );
    assert!(daemon.read().unwrap().runtime_dirty);
}

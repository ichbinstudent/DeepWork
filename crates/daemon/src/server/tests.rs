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
    assert!(String::from_utf8_lossy(&out).contains("not allowed"));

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
            },
        )
        .ok
    );
    // Prime time zone once so subsequent Status polls take the shared read path.
    assert!(send_req(&daemon, Caller::Admin, &limiter, &Request::Status).ok);

    let done = Arc::new(AtomicBool::new(false));
    let start_barrier = Arc::new(Barrier::new(3));

    let d1 = daemon.clone();
    let l1 = limiter.clone();
    let b1 = start_barrier.clone();
    let id1 = id.clone();
    let unlock_thread = std::thread::spawn(move || {
        b1.wait();
        let resp = send_req(
            &d1,
            Caller::Uid(1000),
            &l1,
            &Request::Unlock {
                id: id1,
                response: "wrong-pass".into(),
            },
        );
        assert!(!resp.ok);
    });

    let d2 = daemon.clone();
    let l2 = limiter.clone();
    let b2 = start_barrier.clone();
    let create_thread = std::thread::spawn(move || {
        b2.wait();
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
        assert!(resp.ok, "{:?}", resp.error);
    });

    let d3 = daemon.clone();
    let l3 = limiter.clone();
    let done3 = done.clone();
    let poll_thread = std::thread::spawn(move || {
        start_barrier.wait();
        let mut status_latencies = Vec::new();
        while !done3.load(Ordering::Acquire) || status_latencies.len() < 20 {
            let t0 = Instant::now();
            let resp = send_req(&d3, Caller::Admin, &l3, &Request::Status);
            let elapsed = t0.elapsed();
            assert!(resp.ok);
            status_latencies.push(elapsed);

            assert!(send_req(&d3, Caller::Admin, &l3, &Request::Ping).ok);
            assert!(send_req(&d3, Caller::Admin, &l3, &Request::Events { since: 0 }).ok);
            assert!(send_req(&d3, Caller::Admin, &l3, &Request::Stats { days: 7 }).ok);
        }
        status_latencies
    });

    unlock_thread.join().unwrap();
    create_thread.join().unwrap();
    done.store(true, Ordering::Release);
    let mut latencies = poll_thread.join().unwrap();
    latencies.sort();
    let p99_idx = ((latencies.len() * 99) / 100).min(latencies.len() - 1);
    let p99 = latencies[p99_idx];
    assert!(
        p99 < Duration::from_millis(5),
        "Status p99 latency {p99:?} exceeded 5 ms across {} samples",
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
            },
        )
        .ok
    );
}

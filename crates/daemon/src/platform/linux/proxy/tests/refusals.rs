use super::super::*;
use super::{LOCAL, drain, http_relay, pair, shared};

#[test]
fn tls_refuses_ech_when_blocking_and_allows_non_ech() {
    use crate::webfilter::tests::{client_hello, client_hello_with_ech};

    let upstream_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let dst = upstream_listener.local_addr().unwrap();
    upstream_listener.set_nonblocking(true).unwrap();

    // ECH handshakes (whether 0xfe0d comes before or after server_name) are
    // refused while blocking is active, even when the outer SNI is allowed.
    for ech_before_sni in [true, false] {
        let shared = shared();
        shared.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
        let (browser, client) = pair();
        let s = shared.clone();
        let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
        let hello = client_hello_with_ech("example.org", ech_before_sni);
        (&browser).write_all(&hello).unwrap();
        assert!(drain(&browser).is_empty());
        done.join().unwrap().unwrap();
        assert_eq!(
            shared.refused.load(Ordering::Relaxed),
            1,
            "ech_before_sni={ech_before_sni}"
        );
        assert_eq!(
            upstream_listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    // Non-ECH handshakes for an allowed site still succeed and reach upstream.
    upstream_listener.set_nonblocking(false).unwrap();
    let shared = shared();
    shared.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
    let hello = client_hello("example.org");
    (&browser).write_all(&hello).unwrap();
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got = vec![0u8; hello.len()];
    (&server).read_exact(&mut got).unwrap();
    assert_eq!(got, hello);
    assert_eq!(shared.refused.load(Ordering::Relaxed), 0);
    let _ = browser.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    done.join().unwrap().unwrap();

    // ECH handshakes are allowed when the blocklist is empty.
    let shared = Arc::new(Shared::new(vec![], 4));
    shared.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
    let hello = client_hello_with_ech("example.org", false);
    (&browser).write_all(&hello).unwrap();
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got = vec![0u8; hello.len()];
    (&server).read_exact(&mut got).unwrap();
    assert_eq!(got, hello);
    assert_eq!(shared.refused.load(Ordering::Relaxed), 0);
    let _ = browser.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    done.join().unwrap().unwrap();
}

#[test]
fn blocked_tls_and_http_enqueue_throttled_refusals() {
    use crate::webfilter::tests::client_hello;

    let meta = BlockMeta {
        block_name: "Deep Focus".into(),
        unblock_at: Some(deepwork_core::now() + 1800.0),
        break_available: true,
    };
    let shared = Arc::new(Shared::with_cooldown(vec![], 4, Duration::from_secs(30)));
    *shared.blocked.write().unwrap() = Arc::new(BlockedState {
        rules: WebRules {
            blocked: ["reddit.com".into(), "news.example".into()].into(),
            allowlists: vec![],
        },
        meta: HashMap::from([
            ("reddit.com".into(), meta.clone()),
            ("news.example".into(), meta.clone()),
        ]),
    });

    let dst: SocketAddr = "127.0.0.1:443".parse().unwrap();

    // 1. Blocked TLS SNI closes the socket without sending a page and enqueues a refusal.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
    (&browser)
        .write_all(&client_hello("old.reddit.com"))
        .unwrap();
    assert!(drain(&browser).is_empty());
    done.join().unwrap().unwrap();

    // Second request to another subdomain of reddit.com within the 30s cooldown is throttled.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
    (&browser)
        .write_all(&client_hello("www.reddit.com"))
        .unwrap();
    assert!(drain(&browser).is_empty());
    done.join().unwrap().unwrap();

    let events = shared.drain_refusals();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].host, "old.reddit.com");
    assert_eq!(events[0].meta.as_ref(), Some(&meta));
    assert!(shared.drain_refusals().is_empty());

    // 2. Blocked HTTP serves the enriched 403 block page and enqueues a refusal for a new domain.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, dst, &s));
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: news.example\r\n\r\n")
        .unwrap();
    let resp = String::from_utf8(drain(&browser)).unwrap();
    done.join().unwrap().unwrap();
    assert!(resp.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(resp.contains("news.example"));
    assert!(resp.contains("Deep Focus"));
    assert!(resp.contains("break is available in DeepWork"));

    let events = shared.drain_refusals();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].host, "news.example");
    assert_eq!(events[0].meta.as_ref(), Some(&meta));

    // Repeat HTTP hit to news.example within cooldown is still throttled.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, dst, &s));
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: news.example\r\n\r\n")
        .unwrap();
    let _ = drain(&browser);
    done.join().unwrap().unwrap();
    assert!(shared.drain_refusals().is_empty());
}

#[test]
fn refusal_tracker_respects_cooldown_and_bounds_queue() {
    let mut tracker = RefusalTracker::new(Duration::from_secs(30));
    let t0 = Instant::now();
    tracker.record_at(t0, "reddit.com", "www.reddit.com", None);
    tracker.record_at(
        t0 + Duration::from_secs(10),
        "reddit.com",
        "old.reddit.com",
        None,
    );
    assert_eq!(tracker.drain().len(), 1);

    // After cooldown expires, the same domain emits again.
    tracker.record_at(
        t0 + Duration::from_secs(31),
        "reddit.com",
        "reddit.com",
        None,
    );
    assert_eq!(tracker.drain().len(), 1);

    // Flood with many distinct domains: queue stays bounded at MAX_REFUSAL_EVENTS.
    for i in 0..(MAX_REFUSAL_EVENTS + 40) {
        let domain = format!("site{i}.example");
        tracker.record_at(t0, &domain, &domain, None);
    }
    let drained = tracker.drain();
    assert_eq!(drained.len(), MAX_REFUSAL_EVENTS);
    assert_eq!(drained.first().unwrap().host, "site40.example");
}

#[test]
fn tls_and_http_blocks_record_normalized_domains_and_exclude_doh_and_errors() {
    let shared = Arc::new(Shared::new(vec![], 8));
    *shared.blocked.write().unwrap() = Arc::new(BlockedState {
        rules: WebRules {
            blocked: [
                "reddit.com".to_string(),
                "youtube.com".to_string(),
                DOH_HOSTS[0].to_string(),
            ]
            .into(),
            allowlists: vec![],
        },
        meta: HashMap::new(),
    });
    let dst = SocketAddr::new(LOCAL, 443);

    // 1. TLS blocked subdomain -> normalized to "reddit.com".
    let (browser, client) = pair();
    (&browser)
        .write_all(&crate::webfilter::tests::client_hello("old.reddit.com"))
        .unwrap();
    let _ = browser.shutdown(Shutdown::Write);
    handle(client, Kind::Tls, dst, &shared).unwrap();
    assert!(drain(&browser).is_empty());

    // 2. TLS DoH host -> refused, but excluded from blocked_counts.
    let (browser, client) = pair();
    (&browser)
        .write_all(&crate::webfilter::tests::client_hello(DOH_HOSTS[0]))
        .unwrap();
    let _ = browser.shutdown(Shutdown::Write);
    handle(client, Kind::Tls, dst, &shared).unwrap();

    // 3. TLS ECH -> refused, but excluded from blocked_counts.
    let (browser, client) = pair();
    (&browser)
        .write_all(&crate::webfilter::tests::client_hello_with_ech(
            "reddit.com",
            false,
        ))
        .unwrap();
    let _ = browser.shutdown(Shutdown::Write);
    handle(client, Kind::Tls, dst, &shared).unwrap();

    // 4. TLS missing SNI (malformed/non-TLS bytes) -> refused, excluded from blocked_counts.
    let (browser, client) = pair();
    (&browser).write_all(b"\x17\x03\x03\x00\x01").unwrap();
    let _ = browser.shutdown(Shutdown::Write);
    handle(client, Kind::Tls, dst, &shared).unwrap();

    // 5. HTTP first request blocked subdomain -> normalized to "youtube.com".
    let (browser, client) = pair();
    (&browser)
        .write_all(b"GET /watch?v=123 HTTP/1.1\r\nHost: m.youtube.com\r\n\r\n")
        .unwrap();
    let _ = browser.shutdown(Shutdown::Write);
    handle(client, Kind::Http, SocketAddr::new(LOCAL, 80), &shared).unwrap();
    let resp = String::from_utf8_lossy(&drain(&browser)).into_owned();
    assert!(resp.starts_with("HTTP/1.1 403 Forbidden"));

    // 6. HTTP malformed request -> refused, excluded from blocked_counts.
    let (browser, client) = pair();
    (&browser).write_all(b"NOT_HTTP\r\n\r\n").unwrap();
    let _ = browser.shutdown(Shutdown::Write);
    handle(client, Kind::Http, SocketAddr::new(LOCAL, 80), &shared).unwrap();

    // All 6 were refused by the filter.
    assert_eq!(shared.refused.load(Ordering::Relaxed), 6);

    // Only the two matched user-configured domains were recorded.
    let counts = shared.drain_blocked_counts();
    assert_eq!(
        counts,
        BTreeMap::from([
            ("reddit.com".to_string(), 1),
            ("youtube.com".to_string(), 1)
        ])
    );
    // Draining resets the counts.
    assert!(shared.drain_blocked_counts().is_empty());
}

#[test]
fn http_keepalive_later_blocked_request_records_normalized_domain() {
    let ok = "GET / HTTP/1.1\r\nHost: example.org\r\n\r\n";
    let (browser, server, shared) = http_relay(ok);
    (&browser)
        .write_all(b"GET /r/rust HTTP/1.1\r\nHost: www.reddit.com\r\n\r\n")
        .unwrap();
    assert_eq!(drain(&server), ok.as_bytes());
    assert_eq!(shared.refused.load(Ordering::Relaxed), 1);
    assert_eq!(
        shared.drain_blocked_counts(),
        BTreeMap::from([("reddit.com".to_string(), 1)])
    );
}

#[test]
fn allowlist_excluded_domains_are_recorded_and_ip_literals_are_ignored() {
    let shared = Arc::new(Shared::new(vec![], 8));
    *shared.blocked.write().unwrap() = Arc::new(BlockedState {
        rules: WebRules {
            blocked: [DOH_HOSTS[0].to_string()].into(),
            allowlists: vec![["docs.rs".to_string()].into()],
        },
        meta: HashMap::new(),
    });
    let tls_dst = SocketAddr::new(LOCAL, 443);
    let http_dst = SocketAddr::new(LOCAL, 80);

    // TLS host not in allowlist -> refused and recorded normalized.
    let (browser, client) = pair();
    (&browser)
        .write_all(&crate::webfilter::tests::client_hello("News.Example."))
        .unwrap();
    let _ = browser.shutdown(Shutdown::Write);
    handle(client, Kind::Tls, tls_dst, &shared).unwrap();

    // HTTP bare IP not in allowlist -> refused, but not recorded as a domain.
    let (browser, client) = pair();
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .unwrap();
    let _ = browser.shutdown(Shutdown::Write);
    handle(client, Kind::Http, http_dst, &shared).unwrap();

    assert_eq!(shared.refused.load(Ordering::Relaxed), 2);
    assert_eq!(
        shared.drain_blocked_counts(),
        BTreeMap::from([("news.example".to_string(), 1)])
    );
}

#[test]
fn metered_tls_and_http_observe_hosts_without_blocking_and_respect_inactivity_timeout() {
    use crate::webfilter::tests::client_hello;

    let upstream_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let dst = upstream_listener.local_addr().unwrap();

    let shared = Arc::new(Shared::new(vec![], 4));
    shared
        .names
        .has_with("old.reddit.com", LOCAL, |_| vec![LOCAL]);
    shared
        .names
        .has_with("news.example", LOCAL, |_| vec![LOCAL]);
    shared.set_metered(HashMap::from([
        (
            "b-social".into(),
            WebRules {
                blocked: ["reddit.com".into()].into(),
                allowlists: vec![],
            },
        ),
        (
            "b-news".into(),
            WebRules {
                blocked: ["news.example".into()].into(),
                allowlists: vec![],
            },
        ),
    ]));

    // 1. TLS ClientHello for metered host is observed and relayed without refusal.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
    let hello = client_hello("old.reddit.com");
    (&browser).write_all(&hello).unwrap();
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got = vec![0u8; hello.len()];
    (&server).read_exact(&mut got).unwrap();
    assert_eq!(got, hello);
    assert_eq!(shared.refused.load(Ordering::Relaxed), 0);
    let active = shared.active_metered_blocks_at(Instant::now(), USAGE_INACTIVITY_TIMEOUT);
    assert!(active.contains("b-social"));
    assert!(!active.contains("b-news"));
    let _ = browser.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    done.join().unwrap().unwrap();

    // 2. HTTP request for metered host is observed and relayed without refusal.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, dst, &s));
    let req = b"GET / HTTP/1.1\r\nHost: news.example\r\n\r\n";
    (&browser).write_all(req).unwrap();
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got_http = vec![0u8; req.len()];
    (&server).read_exact(&mut got_http).unwrap();
    assert_eq!(got_http, req);
    assert_eq!(shared.refused.load(Ordering::Relaxed), 0);
    let active = shared.active_metered_blocks_at(Instant::now(), USAGE_INACTIVITY_TIMEOUT);
    assert!(active.contains("b-news"));
    let _ = browser.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    done.join().unwrap().unwrap();

    // 3. Inactivity timeout: active within 3 minutes, inactive after 3 minutes, resumes on traffic.
    let shared_time = Arc::new(Shared::new(vec![], 4));
    shared_time.set_metered(HashMap::from([(
        "b-social".into(),
        WebRules {
            blocked: ["reddit.com".into()].into(),
            allowlists: vec![],
        },
    )]));
    let t0 = Instant::now();
    shared_time.record_metered_host_at("www.reddit.com", t0);
    assert!(
        shared_time
            .active_metered_blocks_at(t0 + Duration::from_secs(179), USAGE_INACTIVITY_TIMEOUT)
            .contains("b-social")
    );
    assert!(
        !shared_time
            .active_metered_blocks_at(
                t0 + USAGE_INACTIVITY_TIMEOUT + Duration::from_secs(1),
                USAGE_INACTIVITY_TIMEOUT,
            )
            .contains("b-social")
    );

    // Resumed traffic activates metering again.
    let t1 = t0 + USAGE_INACTIVITY_TIMEOUT + Duration::from_secs(10);
    shared_time.record_metered_host_at("reddit.com", t1);
    assert!(
        shared_time
            .active_metered_blocks_at(t1 + Duration::from_secs(5), USAGE_INACTIVITY_TIMEOUT)
            .contains("b-social")
    );
}

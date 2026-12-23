use deepwork_core::doh::DOH_HOSTS;

use super::super::*;
use super::{LOCAL, drain, http_relay, pair, shared};
use crate::webfilter::AllowlistRule;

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
fn tls_refuses_ech_when_metering_and_allows_non_ech_metered() {
    use crate::webfilter::tests::{client_hello, client_hello_with_ech};

    let upstream_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let dst = upstream_listener.local_addr().unwrap();
    upstream_listener.set_nonblocking(true).unwrap();

    // ECH handshakes (whether 0xfe0d comes before or after server_name) are
    // refused while website metering is active even when blocked is empty.
    for ech_before_sni in [true, false] {
        let shared = Arc::new(Shared::new(vec![], 4));
        assert!(!shared.blocked().is_active());
        shared.set_metered(HashMap::from([(
            "b-metered".into(),
            WebRules {
                blocked: ["metered.example".into()].into(),
                allowlists: vec![],
            },
        )]));
        shared
            .names
            .has_with("outer-ech.example", LOCAL, |_| vec![LOCAL]);
        let (browser, client) = pair();
        let s = shared.clone();
        let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
        let hello = client_hello_with_ech("outer-ech.example", ech_before_sni);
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

    // Non-ECH handshakes for a metered site still relay and record usage.
    upstream_listener.set_nonblocking(false).unwrap();
    let shared = Arc::new(Shared::new(vec![], 4));
    assert!(!shared.blocked().is_active());
    shared.set_metered(HashMap::from([(
        "b-metered".into(),
        WebRules {
            blocked: ["metered.example".into()].into(),
            allowlists: vec![],
        },
    )]));
    shared
        .names
        .has_with("metered.example", LOCAL, |_| vec![LOCAL]);
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
    let hello = client_hello("metered.example");
    (&browser).write_all(&hello).unwrap();
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got = vec![0u8; hello.len()];
    (&server).read_exact(&mut got).unwrap();
    assert_eq!(got, hello);
    assert_eq!(shared.refused.load(Ordering::Relaxed), 0);
    let active = shared.active_metered_blocks_at(Instant::now(), USAGE_INACTIVITY_TIMEOUT);
    assert!(active.contains("b-metered"));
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
        ..BlockMeta::default()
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
        BlockedWebsiteCounts {
            domains: BTreeMap::from([
                ("reddit.com".to_string(), 1),
                ("youtube.com".to_string(), 1)
            ]),
            overflow: 0,
        }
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
        BlockedWebsiteCounts {
            domains: BTreeMap::from([("reddit.com".to_string(), 1)]),
            overflow: 0,
        }
    );
}

#[test]
fn allowlist_excluded_domains_are_recorded_and_ip_literals_are_ignored() {
    let shared = Arc::new(Shared::new(vec![], 8));
    *shared.blocked.write().unwrap() = Arc::new(BlockedState {
        rules: WebRules {
            blocked: [DOH_HOSTS[0].to_string()].into(),
            allowlists: vec![AllowlistRule {
                id: "docs-only".into(),
                domains: ["docs.rs".to_string()].into(),
                meta: BlockMeta {
                    block_name: "Docs Only".into(),
                    unblock_at: Some(deepwork_core::now() + 1800.0),
                    break_available: true,
                    ..BlockMeta::default()
                },
            }],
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
        BlockedWebsiteCounts {
            domains: BTreeMap::from([("news.example".to_string(), 1)]),
            overflow: 0,
        }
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

#[test]
fn match_host_resolves_allowlists_merges_overlaps_and_prefers_denylist() {
    let meta_a = BlockMeta {
        block_name: "Docs Session".into(),
        unblock_at: Some(1_700_001_800.0),
        break_available: true,
        ..BlockMeta::default()
    };
    let meta_b = BlockMeta {
        block_name: "Strict Study".into(),
        unblock_at: Some(1_700_003_600.0),
        break_available: false,
        ..BlockMeta::default()
    };
    let meta_deny = BlockMeta {
        block_name: "Social Ban".into(),
        unblock_at: Some(1_700_000_900.0),
        break_available: true,
        ..BlockMeta::default()
    };

    let state = BlockedState {
        rules: WebRules {
            blocked: ["reddit.com".into()].into(),
            allowlists: vec![
                AllowlistRule {
                    id: "b-strict".into(),
                    domains: ["rust-lang.org".into()].into(),
                    meta: meta_b.clone(),
                },
                AllowlistRule {
                    id: "a-docs".into(),
                    domains: ["docs.rs".into(), "rust-lang.org".into()].into(),
                    meta: meta_a.clone(),
                },
            ],
        },
        meta: HashMap::from([("reddit.com".into(), meta_deny.clone())]),
    };

    // Permitted by every allowlist and not denied -> None.
    assert_eq!(state.match_host("www.rust-lang.org"), None);

    // Permitted by a-docs, excluded only by b-strict -> only b-strict metadata & key.
    assert_eq!(
        state.match_host("api.docs.rs"),
        Some(HostMatch {
            rule: "allowlist:b-strict".into(),
            meta: Some(meta_b.clone()),
        })
    );

    // Excluded by both allowlists -> merged metadata (longest unblock, conservative break)
    // and sorted deterministic rule key regardless of allowlist vector order.
    assert_eq!(
        state.match_host("news.example"),
        Some(HostMatch {
            rule: "allowlist:a-docs,b-strict".into(),
            meta: Some(BlockMeta {
                block_name: "Strict Study".into(),
                unblock_at: Some(1_700_003_600.0),
                break_available: false,
                ..BlockMeta::default()
            }),
        })
    );

    // Explicitly denied AND excluded by allowlists -> denylist metadata and key win.
    assert_eq!(
        state.match_host("old.reddit.com"),
        Some(HostMatch {
            rule: "reddit.com".into(),
            meta: Some(meta_deny),
        })
    );
}

#[test]
fn refusal_tracker_throttles_distinct_hosts_under_same_allowlist_rule_key() {
    let mut tracker = RefusalTracker::new(REFUSAL_COOLDOWN);
    let t0 = Instant::now();
    let meta = BlockMeta {
        block_name: "Allowlist Focus".into(),
        unblock_at: Some(1_700_003_600.0),
        break_available: true,
        ..BlockMeta::default()
    };

    tracker.record_at(t0, "allowlist:focus-1", "cdn.example", Some(meta.clone()));
    tracker.record_at(
        t0 + Duration::from_secs(5),
        "allowlist:focus-1",
        "ads.other.example",
        Some(meta.clone()),
    );
    tracker.record_at(
        t0 + Duration::from_secs(29),
        "allowlist:focus-1",
        "tracker.third.example",
        Some(meta.clone()),
    );
    let events = tracker.drain();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].host, "cdn.example");
    assert_eq!(events[0].meta.as_ref(), Some(&meta));

    // After the 30-second cooldown, another host under the same allowlist emits again.
    tracker.record_at(
        t0 + Duration::from_secs(31),
        "allowlist:focus-1",
        "news.example",
        Some(meta.clone()),
    );
    let events = tracker.drain();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].host, "news.example");
}

#[test]
fn allowlist_http_tls_and_keepalive_refusals_include_metadata_and_throttle_by_rule() {
    use crate::webfilter::tests::client_hello;

    let meta_a = BlockMeta {
        block_name: "Docs Focus".into(),
        unblock_at: Some(deepwork_core::now() + 1800.0),
        break_available: true,
        ..BlockMeta::default()
    };
    let meta_b = BlockMeta {
        block_name: "Research Only".into(),
        unblock_at: Some(deepwork_core::now() + 3600.0),
        break_available: false,
        ..BlockMeta::default()
    };
    let meta_deny = BlockMeta {
        block_name: "Deny Social".into(),
        unblock_at: Some(deepwork_core::now() + 900.0),
        break_available: true,
        ..BlockMeta::default()
    };

    let shared = Arc::new(Shared::with_cooldown(vec![], 8, REFUSAL_COOLDOWN));
    *shared.blocked.write().unwrap() = Arc::new(BlockedState {
        rules: WebRules {
            blocked: ["reddit.com".into()].into(),
            allowlists: vec![
                AllowlistRule {
                    id: "allow-a".into(),
                    domains: ["docs.rs".into(), "example.org".into()].into(),
                    meta: meta_a.clone(),
                },
                AllowlistRule {
                    id: "allow-b".into(),
                    domains: ["example.org".into()].into(),
                    meta: meta_b.clone(),
                },
            ],
        },
        meta: HashMap::from([("reddit.com".into(), meta_deny.clone())]),
    });

    let http_dst = SocketAddr::new(LOCAL, 80);
    let tls_dst = SocketAddr::new(LOCAL, 443);

    // 1. HTTP request to docs.rs is excluded ONLY by allow-b -> block page & event show allow-b.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, http_dst, &s));
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: docs.rs\r\n\r\n")
        .unwrap();
    let resp = String::from_utf8(drain(&browser)).unwrap();
    done.join().unwrap().unwrap();
    assert!(resp.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(resp.contains("docs.rs"));
    assert!(resp.contains("Research Only"));
    assert!(!resp.contains("Docs Focus"));
    assert!(!resp.contains("break is available"));

    let events = shared.drain_refusals();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].host, "docs.rs");
    assert_eq!(events[0].meta.as_ref(), Some(&meta_b));

    // 2. Multiple distinct hosts excluded by BOTH allow-a and allow-b within 30s emit only ONE
    //    SiteBlockEvent (merged metadata), while blocked_counts still records every hostname.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, tls_dst, &s));
    (&browser)
        .write_all(&client_hello("first.blocked.example"))
        .unwrap();
    assert!(drain(&browser).is_empty());
    done.join().unwrap().unwrap();

    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, http_dst, &s));
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: second.blocked.example\r\n\r\n")
        .unwrap();
    let resp2 = String::from_utf8(drain(&browser)).unwrap();
    done.join().unwrap().unwrap();
    assert!(resp2.contains("Research Only"));

    // Keepalive subsequent HTTP request on an allowed connection to a third excluded host is also
    // throttled under the same allowlist rule key.
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let ok = "GET / HTTP/1.1\r\nHost: example.org\r\n\r\n";
    let mut gate = HttpGate::default();
    let mut out = vec![];
    gate.feed(ok.as_bytes(), &*shared.blocked(), &mut out)
        .unwrap();
    (&upstream).write_all(&out).unwrap();
    let s = shared.clone();
    let hosts = gate.first_hosts().to_vec();
    s.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
    let relay_done =
        std::thread::spawn(move || relay(client, upstream, Some(gate), LOCAL, hosts, &s));
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: third.blocked.example\r\n\r\n")
        .unwrap();
    assert_eq!(drain(&server), ok.as_bytes());
    relay_done.join().unwrap();

    let events = shared.drain_refusals();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].host, "first.blocked.example");
    assert_eq!(events[0].meta.as_ref(), Some(&meta_b));

    // 3. Explicit denylist host matches denylist first (separate cooldown key and denylist meta).
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, http_dst, &s));
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: www.reddit.com\r\n\r\n")
        .unwrap();
    let deny_resp = String::from_utf8(drain(&browser)).unwrap();
    done.join().unwrap().unwrap();
    assert!(deny_resp.contains("Deny Social"));
    assert!(deny_resp.contains("break is available in DeepWork"));

    let events = shared.drain_refusals();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].host, "www.reddit.com");
    assert_eq!(events[0].meta.as_ref(), Some(&meta_deny));

    // Per-hostname daily statistics still recorded every blocked host.
    assert_eq!(
        shared.drain_blocked_counts(),
        BlockedWebsiteCounts {
            domains: BTreeMap::from([
                ("docs.rs".into(), 1),
                ("first.blocked.example".into(), 1),
                ("reddit.com".into(), 1),
                ("second.blocked.example".into(), 1),
                ("third.blocked.example".into(), 1),
            ]),
            overflow: 0,
        }
    );
}

#[test]
fn http_proxy_redirects_to_unblocked_target_and_falls_back_on_blocked_target_and_tls_carries_message()
 {
    use crate::webfilter::tests::client_hello;

    let meta_redirect = BlockMeta {
        block_id: "b1".into(),
        block_name: "Work".into(),
        unblock_at: Some(deepwork_core::now() + 1800.0),
        break_available: false,
        message: Some("Back to tasks!".into()),
        redirect_url: Some("https://tasks.example.com/today".into()),
    };
    let meta_loop = BlockMeta {
        block_id: "b1".into(),
        block_name: "Work".into(),
        unblock_at: Some(deepwork_core::now() + 1800.0),
        break_available: false,
        message: Some("No redirect loop!".into()),
        redirect_url: Some("https://news.example/home".into()),
    };

    let shared = Arc::new(Shared::with_cooldown(vec![], 4, Duration::from_secs(0)));
    *shared.blocked.write().unwrap() = Arc::new(BlockedState {
        rules: WebRules {
            blocked: ["reddit.com".into(), "news.example".into()].into(),
            allowlists: vec![],
        },
        meta: HashMap::from([
            ("reddit.com".into(), meta_redirect.clone()),
            ("news.example".into(), meta_loop.clone()),
        ]),
    });

    let http_dst: SocketAddr = "127.0.0.1:80".parse().unwrap();
    let tls_dst: SocketAddr = "127.0.0.1:443".parse().unwrap();

    // 1. Plain HTTP to reddit.com -> 302 Found to unblocked tasks.example.com.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, http_dst, &s));
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: reddit.com\r\n\r\n")
        .unwrap();
    let resp = String::from_utf8(drain(&browser)).unwrap();
    done.join().unwrap().unwrap();
    assert!(resp.starts_with("HTTP/1.1 302 Found\r\n"));
    assert!(resp.contains("Location: https://tasks.example.com/today\r\n"));
    assert!(resp.contains("Cache-Control: no-store\r\n"));

    // 2. Plain HTTP to news.example whose redirect target is also blocked -> 403 block page with custom message.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, http_dst, &s));
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: news.example\r\n\r\n")
        .unwrap();
    let loop_resp = String::from_utf8(drain(&browser)).unwrap();
    done.join().unwrap().unwrap();
    assert!(loop_resp.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(loop_resp.contains("<p class=quote>No redirect loop!</p>"));

    // 3. HTTPS (TLS) to reddit.com -> closes without HTML/redirect, enqueues refusal with custom message.
    let _ = shared.drain_refusals();
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, tls_dst, &s));
    (&browser).write_all(&client_hello("reddit.com")).unwrap();
    assert!(drain(&browser).is_empty());
    done.join().unwrap().unwrap();
    let events = shared.drain_refusals();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].meta.as_ref().and_then(|m| m.message.as_deref()),
        Some("Back to tasks!")
    );
}

#[test]
fn allowlist_flood_caps_blocked_counts_and_aggregates_overflow() {
    let shared = Shared::new(vec![], 8);
    let rules = WebRules {
        blocked: HashSet::new(),
        allowlists: vec![AllowlistRule {
            id: "allow-1".into(),
            domains: ["docs.rs".to_string()].into(),
            meta: BlockMeta {
                block_id: "allow-1".into(),
                block_name: "Docs Only".into(),
                ..BlockMeta::default()
            },
        }],
    };

    for i in 0..10_000usize {
        shared.record_blocked_host(&format!("host-{i:05}.noise.example"), &rules, None);
    }

    // Existing key at the cap increments in place without adding to overflow.
    shared.record_blocked_host("host-00000.noise.example", &rules, None);

    // DoH hosts and IP literals are excluded from both domains and overflow even at the cap.
    shared.record_blocked_host(DOH_HOSTS[0], &rules, None);
    shared.record_blocked_host("127.0.0.1", &rules, None);
    shared.record_blocked_host("2001:db8::1", &rules, None);

    assert_eq!(
        shared.blocked_counts.lock().unwrap().domains.len(),
        MAX_BLOCKED_COUNT_DOMAINS
    );

    let drained = shared.drain_blocked_counts();
    assert_eq!(drained.domains.len(), MAX_BLOCKED_COUNT_DOMAINS);
    assert_eq!(drained.domains.get("host-00000.noise.example"), Some(&2));
    assert_eq!(drained.overflow, 10_000 - MAX_BLOCKED_COUNT_DOMAINS as u32);
    let total: u32 = drained.domains.values().copied().sum::<u32>() + drained.overflow;
    assert_eq!(total, 10_001);
    assert!(shared.drain_blocked_counts().is_empty());

    // Attributed flood preserves per-block overflow totals as well.
    for i in 0..10_000usize {
        shared.record_blocked_host(
            &format!("attr-{i:05}.noise.example"),
            &rules,
            Some("allow-1"),
        );
    }
    let attributed = shared.drain_blocked_counts_attributed();
    assert_eq!(attributed.domains.len(), MAX_BLOCKED_COUNT_DOMAINS);
    assert_eq!(
        attributed.overflow,
        10_000 - MAX_BLOCKED_COUNT_DOMAINS as u32
    );
    assert_eq!(
        attributed.overflow_by_block.get("allow-1"),
        Some(&(10_000 - MAX_BLOCKED_COUNT_DOMAINS as u32))
    );
    assert!(shared.drain_blocked_counts_attributed().is_empty());
}

#[test]
#[ignore]
fn bench_blocked_counts_flood() {
    use crate::state::{Daemon, Persisted};
    use deepwork_core::protocol::Capabilities;
    use std::time::Instant;

    let rules = WebRules {
        blocked: HashSet::new(),
        allowlists: vec![AllowlistRule {
            id: "allow-1".into(),
            domains: ["docs.rs".to_string()].into(),
            meta: BlockMeta {
                block_id: "allow-1".into(),
                block_name: "Docs Only".into(),
                ..BlockMeta::default()
            },
        }],
    };
    let t = 1_700_000_000.0;
    let _ = deepwork_core::model::today_key(t);

    for u in [10_000usize, 50_000usize] {
        let hosts: Vec<String> = (0..u)
            .map(|i| format!("host-{i:06}.noise.example"))
            .collect();
        let shared = Shared::new(vec![], 8);

        let t0 = Instant::now();
        for h in &hosts {
            shared.record_blocked_host(h, &rules, Some("allow-1"));
        }
        let record_dur = t0.elapsed();

        let peak_entries = shared.blocked_counts.lock().unwrap().domains.len();

        let t1 = Instant::now();
        let drained = shared.drain_blocked_counts_attributed();
        let drain_dur = t1.elapsed();

        let mut daemon = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
        let t2 = Instant::now();
        daemon.record_website_blocks_attributed(t, drained);
        let tick_dur = t2.elapsed();

        let day = daemon.p.stats.values().next().unwrap();
        println!(
            "AFTER U={u}: peak_entries={peak_entries} record={record_dur:?} drain={drain_dur:?} daemon_write_tick={tick_dur:?} day_total={} day_websites={}",
            day.blocked_websites,
            day.websites.len()
        );
    }
}

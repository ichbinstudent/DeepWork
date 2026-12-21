use std::collections::HashSet;

use super::super::*;
use super::{LOCAL, drain, http_relay, pair, shared};
use crate::webfilter::AllowlistRule;

#[test]
fn later_requests_on_a_connection_are_checked() {
    let ok = "GET / HTTP/1.1\r\nHost: example.org\r\n\r\n";
    let (browser, server, shared) = http_relay(ok);
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: old.reddit.com\r\n\r\n")
        .unwrap();
    assert_eq!(drain(&server), ok.as_bytes(), "only the allowed request");
    assert_eq!(shared.refused.load(Ordering::Relaxed), 1);
}

#[test]
fn websocket_follows_the_servers_answer() {
    let ws = "GET /chat HTTP/1.1\r\nHost: example.org\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    // Accepted: frames pass both ways.
    let (browser, server, _) = http_relay(ws);
    (&server)
        .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
        .unwrap();
    (&browser).write_all(b"\x01frame").unwrap();
    let mut buf = [0u8; 64];
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut got = vec![];
    while got.len() < ws.len() + 6 {
        let n = (&server).read(&mut buf).unwrap();
        assert!(n > 0);
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got, format!("{ws}\x01frame").as_bytes());

    // Refused: what follows must be checked requests again.
    let (browser, server, _) = http_relay(ws);
    (&browser)
        .write_all(b"GET / HTTP/1.1\r\nHost: reddit.com\r\n\r\n")
        .unwrap();
    (&server).write_all(b"HTTP/1.1 400 Nope\r\n\r\n").unwrap();
    assert_eq!(drain(&server), ws.as_bytes());
}

/// A connection is closed when its site gets blocked, wherever it goes.
#[test]
fn relays_end_when_their_site_is_blocked() {
    let shared = shared();
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || {
        relay(
            client,
            upstream,
            None,
            LOCAL,
            vec!["news.example".into()],
            &s,
        )
    });
    (&browser).write_all(b"hello").unwrap();
    let mut buf = [0u8; 5];
    (&server).read_exact(&mut buf).unwrap();
    let proxy = Proxy {
        shared: shared.clone(),
        ports: FilterPorts {
            v4: (0, 0),
            v6: None,
        },
    };
    proxy.set_blocked(
        WebRules {
            blocked: ["reddit.com".into(), "example".into()].into(),
            allowlists: vec![],
        },
        HashMap::new(),
    );
    done.join().unwrap();
    assert!(drain(&browser).is_empty());
    assert!(shared.relays().is_empty());
}

#[test]
fn listens_on_free_ports() {
    let p = Proxy::start(0, 0).unwrap();
    let ports = p.ports();
    assert_ne!(ports.v4.0, 0);
    assert_ne!(ports.v4.0, ports.v4.1);
    // Another program can't take them, and can't have taken them before.
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, ports.v4.0)).is_err());
    if let Some((tls, _)) = ports.v6 {
        assert!(TcpListener::bind((Ipv6Addr::LOCALHOST, tls)).is_err());
    }
    // An occupied port is an error, not a filter quietly missing.
    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    assert!(Proxy::start(port, 0).is_err());
}

#[test]
fn relay_shares_sockets_without_duplicating_descriptors() {
    let shared = shared();
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let client_fd = client.as_raw_fd();
    let upstream_fd = upstream.as_raw_fd();
    let s = shared.clone();
    let done = std::thread::spawn(move || {
        relay(
            client,
            upstream,
            None,
            LOCAL,
            vec!["news.example".into()],
            &s,
        )
    });

    // Wait until both directions are active by passing data both ways.
    (&browser).write_all(b"ping").unwrap();
    let mut buf = [0u8; 4];
    (&server).read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"ping");
    (&server).write_all(b"pong").unwrap();
    (&browser).read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"pong");

    {
        let relays = shared.relays();
        assert_eq!(relays.len(), 1);
        let relayed = relays.values().next().unwrap();
        assert_eq!(relayed.sockets[0].as_raw_fd(), client_fd);
        assert_eq!(relayed.sockets[1].as_raw_fd(), upstream_fd);
        // Forward pump, reverse pump, and Relayed.sockets share the same Arcs.
        assert_eq!(Arc::strong_count(&relayed.sockets[0]), 3);
        assert_eq!(Arc::strong_count(&relayed.sockets[1]), 3);
    }

    let proxy = Proxy {
        shared: shared.clone(),
        ports: FilterPorts {
            v4: (0, 0),
            v6: None,
        },
    };
    proxy.set_blocked(
        WebRules {
            blocked: ["news.example".into()].into(),
            allowlists: vec![],
        },
        HashMap::new(),
    );
    done.join().unwrap();
    assert!(drain(&browser).is_empty());
    assert!(drain(&server).is_empty());
    assert!(shared.relays().is_empty());
}

#[test]
fn relays_end_when_allowlist_excludes_their_site() {
    let shared = Arc::new(Shared::new(vec![], 4));
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || {
        relay(
            client,
            upstream,
            None,
            LOCAL,
            vec!["news.example".into()],
            &s,
        )
    });
    (&browser).write_all(b"hello").unwrap();
    let mut buf = [0u8; 5];
    (&server).read_exact(&mut buf).unwrap();
    let proxy = Proxy {
        shared: shared.clone(),
        ports: FilterPorts {
            v4: (0, 0),
            v6: None,
        },
    };
    proxy.set_blocked(
        WebRules {
            blocked: HashSet::new(),
            allowlists: vec![AllowlistRule {
                id: "allow-1".into(),
                domains: ["docs.rs".into()].into(),
                meta: BlockMeta {
                    block_name: "Docs Only".into(),
                    unblock_at: None,
                    break_available: false,
                    ..BlockMeta::default()
                },
            }],
        },
        HashMap::new(),
    );
    done.join().unwrap();
    assert!(drain(&browser).is_empty());
    assert!(shared.relays().is_empty());
}

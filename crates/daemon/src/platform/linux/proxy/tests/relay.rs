use super::super::*;
use super::{allowlist, drain, filter, get, http_relay, receive, relay, rules, send, shared};
use super::{pair, relayed};
use std::io::Write;

#[test]
fn later_requests_on_a_connection_are_checked() {
    let shared = shared();
    let (browser, server) = http_relay(&get("example.org"), &shared);
    (&browser).write_all(&get("old.reddit.com")).unwrap();
    assert_eq!(
        drain(&server),
        get("example.org"),
        "only the allowed request"
    );
    assert_eq!(shared.refused.load(Ordering::Relaxed), 1);
}

#[test]
fn websocket_follows_the_servers_answer() {
    let ws = b"GET /chat HTTP/1.1\r\nHost: example.org\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    // Accepted: frames pass both ways.
    let (browser, server) = http_relay(ws, &shared());
    (&server)
        .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
        .unwrap();
    receive(&server, ws);
    send(&browser, &server, b"\x01frame");

    // Refused: what follows must be checked requests again.
    let (browser, server) = http_relay(ws, &shared());
    (&browser).write_all(&get("reddit.com")).unwrap();
    (&server).write_all(b"HTTP/1.1 400 Nope\r\n\r\n").unwrap();
    assert_eq!(drain(&server), ws);
}

/// A connection is closed when its site gets blocked, wherever it goes, or
/// when a new allowlist doesn't have it.
#[test]
fn relays_end_when_their_site_is_blocked() {
    let docs = allowlist("allow-1", &["docs.rs"], &BlockMeta::default());
    let only_docs = WebRules {
        allowlists: vec![docs],
        ..rules(&[])
    };
    for blocked in [rules(&["reddit.com", "example"]), only_docs] {
        let shared = filter(4, rules(&[]), &[]);
        let (browser, server, done) = relayed("news.example", &shared);
        send(&browser, &server, b"hello");
        send(&server, &browser, b"world");
        assert_eq!(shared.active_relays(), 1);
        Proxy::update(&shared, blocked);
        done.join().unwrap();
        assert!(drain(&browser).is_empty());
        assert!(drain(&server).is_empty());
        assert_eq!(shared.active_relays(), 0);
    }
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
    use std::os::fd::AsRawFd;
    let shared = shared();
    let ((browser, client), (upstream, server)) = (pair(), pair());
    let fds = [client.as_raw_fd(), upstream.as_raw_fd()];
    let sockets = fds.map(|fd| std::fs::read_link(format!("/proc/self/fd/{fd}")).unwrap());
    let done = relay(client, upstream, None, vec!["news.example".into()], &shared);
    send(&browser, &server, b"ping");
    for socket in sockets {
        let fds = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
        let same = fds.filter(|fd| std::fs::read_link(fd.path()).is_ok_and(|to| to == socket));
        assert_eq!(same.count(), 1);
    }
    drop((browser, server));
    done.join().unwrap();
}

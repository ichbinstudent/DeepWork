use std::collections::HashSet;

use super::*;

const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn shared() -> Arc<Shared> {
    let shared = Shared::new(vec![], 4);
    *shared.blocked.write().unwrap() = Arc::new(BlockedState {
        rules: WebRules {
            blocked: ["reddit.com".to_string()].into(),
            allowlists: vec![],
        },
        meta: HashMap::new(),
    });
    Arc::new(shared)
}

/// A connected pair of sockets.
fn pair() -> (TcpStream, TcpStream) {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    (a, l.accept().unwrap().0)
}

/// Everything `s` receives until the other side closes or goes quiet.
fn drain(s: &TcpStream) -> Vec<u8> {
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut all = vec![];
    let _ = (&*s).read_to_end(&mut all);
    all
}

/// Relay a plain-HTTP connection whose first request (`first`) went
/// through; returns the browser's socket and the server's.
fn http_relay(first: &str) -> (TcpStream, TcpStream, Arc<Shared>) {
    let shared = shared();
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let mut gate = HttpGate::default();
    let mut out = vec![];
    gate.feed(first.as_bytes(), &*shared.blocked(), &mut out)
        .unwrap();
    (&upstream).write_all(&out).unwrap();
    let s = shared.clone();
    let hosts = gate.first_hosts().to_vec();
    // example.org's requests may go to 127.0.0.1 here.
    s.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
    std::thread::spawn(move || relay(client, upstream, Some(gate), LOCAL, hosts, &s));
    (browser, server, shared)
}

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

#[test]
fn connections_beyond_the_limit_are_refused() {
    let shared = shared();
    // One user gets 3 of the 4: never all of them.
    let a = Slot::take(&shared, 1000).unwrap();
    let _b = Slot::take(&shared, 1000).unwrap();
    let _c = Slot::take(&shared, 1000).unwrap();
    assert!(Slot::take(&shared, 1000).is_none());
    let _d = Slot::take(&shared, 1001).unwrap();
    assert!(Slot::take(&shared, 1001).is_none());
    drop(a);
    assert!(Slot::take(&shared, 1000).is_some());
}

#[test]
fn two_stage_slot_reservation_and_rollback() {
    let shared = shared(); // max = 4, per_user = 3

    // Unassigned global slot (e.g. unknown UID): increments total, leaves per_user empty,
    // and rolls back total cleanly on drop.
    let unknown = Slot::take_global(&shared).unwrap();
    {
        let slots = shared.slots.lock().unwrap();
        assert_eq!(slots.total, 1);
        assert!(slots.per_user.is_empty());
    }
    drop(unknown);
    {
        let slots = shared.slots.lock().unwrap();
        assert_eq!(slots.total, 0);
        assert!(slots.per_user.is_empty());
    }

    // Reserve and assign up to per_user limit (3) for uid 1000.
    let mut s1 = Slot::take_global(&shared).unwrap();
    assert!(s1.assign_user(1000));
    // Re-assigning an already-assigned slot is refused.
    assert!(!s1.assign_user(1000));
    let mut s2 = Slot::take_global(&shared).unwrap();
    assert!(s2.assign_user(1000));
    let mut s3 = Slot::take_global(&shared).unwrap();
    assert!(s3.assign_user(1000));

    // Fourth global slot succeeds (total = 4 <= max), but assigning uid 1000 fails
    // because per_user = 3 is exhausted.
    let mut over_user = Slot::take_global(&shared).unwrap();
    assert!(Slot::take_global(&shared).is_none()); // global limit exhausted
    assert!(!over_user.assign_user(1000));
    drop(over_user);

    // Dropping the failed per-user slot restored total to 3 without touching per_user[1000].
    {
        let slots = shared.slots.lock().unwrap();
        assert_eq!(slots.total, 3);
        assert_eq!(slots.per_user.get(&1000), Some(&3));
    }

    // Another user (1001) can still take the remaining global slot.
    let mut s4 = Slot::take_global(&shared).unwrap();
    assert!(s4.assign_user(1001));
    assert!(Slot::take_global(&shared).is_none());

    // Dropping all slots restores total to 0 and clears per_user map.
    drop(s1);
    drop(s2);
    drop(s3);
    drop(s4);
    {
        let slots = shared.slots.lock().unwrap();
        assert_eq!(slots.total, 0);
        assert!(slots.per_user.is_empty());
    }
}

#[test]
fn finds_whose_a_connection_is() {
    let table = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:0277 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1 1
   1: 0500000A:CB38 0100A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 2 1
";
    let from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let other: SocketAddr = "192.168.0.2:443".parse().unwrap();
    if cfg!(target_endian = "little") {
        assert_eq!(owner::owner_in(table, from, to), Some(1000));
        assert_eq!(owner::owner_in(table, from, other), None);
    }

    // A real connection, over IPv4 and IPv6.
    let me = unsafe { libc::getuid() };
    for at in ["127.0.0.1:0", "[::1]:0"] {
        let Ok(l) = TcpListener::bind(at) else {
            continue;
        };
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let found = owner::owner(c.local_addr().unwrap(), c.peer_addr().unwrap());
        assert_eq!(found, Some(me), "{at}");
    }
}

#[test]
fn owner_table_order_and_ipv6_matching() {
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let v6_from: SocketAddr = "[::1]:52024".parse().unwrap();
    let v6_to: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
    let mapped_from: SocketAddr = "[::ffff:10.0.0.5]:52024".parse().unwrap();
    let mapped_to: SocketAddr = "[::ffff:192.168.0.1]:443".parse().unwrap();

    // Address-family-aware table search ordering.
    assert_eq!(owner::tables_for(v6_from, v6_to), &["/proc/net/tcp6"]);
    assert_eq!(
        owner::tables_for(v4_from, v4_to),
        &["/proc/net/tcp", "/proc/net/tcp6"]
    );
    assert_eq!(
        owner::tables_for(mapped_from, mapped_to),
        &["/proc/net/tcp6", "/proc/net/tcp"]
    );
    assert!(owner::tables_for(v4_from, v6_to).is_empty());

    if cfg!(target_endian = "little") {
        let tcp6_table = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:CB38 B80D0120000000000000000001000000:01BB 01 00000000:00000000 00:00000000 00000000  1002        0 10 1
   1: 0000000000000000FFFF00000500000A:CB38 0000000000000000FFFF00000100A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1003        0 11 1
";
        let tcp4_table = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0500000A:CB38 0100A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1004        0 12 1
";
        // Native IPv6 match.
        assert_eq!(owner::owner_in(tcp6_table, v6_from, v6_to), Some(1002));
        // IPv4 query matching an IPv4-mapped IPv6 row in /proc/net/tcp6.
        assert_eq!(owner::owner_in(tcp6_table, v4_from, v4_to), Some(1003));
        // IPv4-mapped IPv6 query matching both /proc/net/tcp6 and /proc/net/tcp.
        assert_eq!(
            owner::owner_in(tcp6_table, mapped_from, mapped_to),
            Some(1003)
        );
        assert_eq!(
            owner::owner_in(tcp4_table, mapped_from, mapped_to),
            Some(1004)
        );

        // Buffered reader stops scanning immediately upon an early match.
        let mut big = String::from(tcp4_table);
        for i in 1..200 {
            big.push_str(&format!(
                "{i:4}: 0100007F:{i:04X} 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 {i} 1\n"
            ));
        }
        let mut cursor = io::Cursor::new(big.as_bytes());
        assert_eq!(
            owner::owner_in_reader(&mut cursor, v4_from, v4_to),
            Some(1004)
        );
        assert!(
            (cursor.position() as usize) < big.len(),
            "reader should stop after matching row without consuming remaining lines"
        );
    }
}

#[test]
fn names_must_lead_to_the_address() {
    let names = Names::default();
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let lookups = std::cell::Cell::new(0);
    let resolve = |_: &str| {
        lookups.set(lookups.get() + 1);
        vec![ip("192.0.2.1"), ip("2001:db8::1")]
    };
    assert!(names.has_with("example.org", ip("192.0.2.1"), resolve));
    assert!(names.has_with("example.org", ip("::ffff:192.0.2.1"), resolve));
    assert!(names.has_with("example.org", ip("2001:db8::1"), resolve));
    assert_eq!(lookups.get(), 1);
    // Another address: looked up again, but not over and over.
    assert!(!names.has_with("example.org", ip("198.51.100.7"), resolve));
    assert!(!names.has_with("example.org", ip("198.51.100.7"), resolve));
    assert_eq!(lookups.get(), 1);

    let shared = shared();
    // The system's resolver.
    assert!(shared.leads_to("localhost", LOCAL, false));
    assert!(!shared.leads_to("localhost", ip("192.0.2.1"), false));
    assert!(!shared.leads_to("no-such-name.invalid", ip("192.0.2.1"), false));
    // Addresses as names: HTTPS never, plain HTTP on a local network only.
    assert!(!shared.leads_to("192.168.1.1", ip("192.168.1.1"), false));
    assert!(shared.leads_to("192.168.1.1", ip("192.168.1.1"), true));
    assert!(shared.leads_to("[fe80::1]", ip("fe80::1"), true));
    assert!(!shared.leads_to("192.168.1.1", ip("192.168.1.2"), true));
    assert!(!shared.leads_to("203.0.113.9", ip("203.0.113.9"), true));
    // Nor in the other spellings the system's resolver takes.
    for other in ["2130706433", "0x7f000001", "127.1", "0177.0.0.1"] {
        for by_address in [false, true] {
            assert!(!shared.leads_to(other, LOCAL, by_address), "{other}");
        }
    }
}

#[test]
fn names_coalesces_concurrent_cold_lookups() {
    use std::sync::Barrier;
    use std::sync::atomic::AtomicUsize;

    let names = Arc::new(Names::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(16));
    let target: IpAddr = "192.0.2.10".parse().unwrap();

    let handles: Vec<_> = (0..16)
        .map(|_| {
            let names = Arc::clone(&names);
            let calls = Arc::clone(&calls);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                names.has_with("cdn.example.org", target, |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(25));
                    vec![target]
                })
            })
        })
        .collect();

    let results: Vec<bool> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(results, vec![true; 16]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn names_resolves_distinct_hosts_in_parallel() {
    use std::sync::Barrier;

    let names = Arc::new(Names::default());
    let in_resolve = Arc::new(Barrier::new(2));
    let ip_a: IpAddr = "192.0.2.1".parse().unwrap();
    let ip_b: IpAddr = "192.0.2.2".parse().unwrap();

    let n1 = Arc::clone(&names);
    let b1 = Arc::clone(&in_resolve);
    let t1 = std::thread::spawn(move || {
        n1.has_with("alpha.example.org", ip_a, |_| {
            b1.wait();
            vec![ip_a]
        })
    });

    let n2 = Arc::clone(&names);
    let b2 = Arc::clone(&in_resolve);
    let t2 = std::thread::spawn(move || {
        n2.has_with("beta.example.org", ip_b, |_| {
            b2.wait();
            vec![ip_b]
        })
    });

    assert!(t1.join().unwrap());
    assert!(t2.join().unwrap());
}

#[test]
fn names_wakes_waiters_when_leader_panics() {
    use std::sync::atomic::AtomicUsize;

    let names = Arc::new(Names::default());
    let target: IpAddr = "192.0.2.99".parse().unwrap();
    let (leader_entered_tx, leader_entered_rx) = mpsc::channel();
    let (release_panic_tx, release_panic_rx) = mpsc::channel();

    let n_leader = Arc::clone(&names);
    let leader = std::thread::spawn(move || {
        n_leader.has_with("panic.example.org", target, |_| {
            leader_entered_tx.send(()).unwrap();
            release_panic_rx.recv().unwrap();
            panic!("simulated resolver panic");
        })
    });

    // Wait until the leader owns the in-flight entry for panic.example.org.
    leader_entered_rx.recv().unwrap();

    let recovery_calls = Arc::new(AtomicUsize::new(0));
    let waiters: Vec<_> = (0..4)
        .map(|_| {
            let names = Arc::clone(&names);
            let recovery_calls = Arc::clone(&recovery_calls);
            std::thread::spawn(move || {
                names.has_with("panic.example.org", target, |_| {
                    recovery_calls.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(15));
                    vec![target]
                })
            })
        })
        .collect();

    // Give waiter threads a moment to block on the leader's Condvar, then panic.
    std::thread::sleep(Duration::from_millis(20));
    release_panic_tx.send(()).unwrap();

    assert!(leader.join().is_err(), "leader thread should have panicked");
    for waiter in waiters {
        assert!(waiter.join().unwrap());
    }
    assert_eq!(recovery_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn names_evicts_lru_instead_of_clearing_on_overflow() {
    use std::sync::atomic::AtomicUsize;

    let names = Names::default();
    let ip_for = |i: usize| IpAddr::V4(Ipv4Addr::new(10, 0, (i >> 8) as u8, (i & 0xff) as u8));

    for i in 0..sites::MAX_NAMES {
        let host = format!("host-{i}.example.org");
        let ip = ip_for(i);
        assert!(names.has_with(&host, ip, |_| vec![ip]));
    }
    assert_eq!(names.len(), sites::MAX_NAMES);

    // Touch host-0 so it becomes the most recently used entry and host-1 becomes LRU.
    let extra_calls = AtomicUsize::new(0);
    assert!(names.has_with("host-0.example.org", ip_for(0), |_| {
        extra_calls.fetch_add(1, Ordering::SeqCst);
        vec![ip_for(0)]
    }));
    assert_eq!(extra_calls.load(Ordering::SeqCst), 0);

    // Inserting entry 1,025 should evict only host-1 and keep cache size at MAX_NAMES.
    let overflow_ip = ip_for(sites::MAX_NAMES);
    assert!(names.has_with("host-1024.example.org", overflow_ip, |_| vec![overflow_ip]));
    assert_eq!(names.len(), sites::MAX_NAMES);
    assert!(!names.contains("host-1.example.org"));
    assert!(names.contains("host-1024.example.org"));

    // Hot entry host-0 and remaining entries stay cached with 0 extra resolver calls.
    assert!(names.has_with("host-0.example.org", ip_for(0), |_| {
        extra_calls.fetch_add(1, Ordering::SeqCst);
        vec![ip_for(0)]
    }));
    assert_eq!(extra_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn names_prunes_expired_entries_before_evicting_active() {
    use std::sync::atomic::AtomicUsize;

    let names = Names::default();
    let t0 = Instant::now();
    let ip_for = |i: usize| IpAddr::V4(Ipv4Addr::new(10, 1, (i >> 8) as u8, (i & 0xff) as u8));

    // Seed 4 entries at t0 that will expire past KEEP.
    let stale_count = 4;
    for i in 0..stale_count {
        let host = format!("stale-{i}.example.org");
        let ip = ip_for(i);
        assert!(names.has_with_clock(&host, ip, || t0, |_| vec![ip]));
    }

    // Advance past KEEP (which also exceeds RETRY) and fill the rest of the cache.
    let t1 = t0 + sites::KEEP + Duration::from_secs(1);
    let active_count = sites::MAX_NAMES - stale_count;
    for i in 0..active_count {
        let host = format!("active-{i}.example.org");
        let ip = ip_for(stale_count + i);
        assert!(names.has_with_clock(&host, ip, || t1, |_| vec![ip]));
    }
    assert_eq!(names.len(), sites::MAX_NAMES);

    // Insert one more entry at t1: all 4 expired entries should be pruned and
    // zero active entries should be evicted.
    let overflow_ip = ip_for(sites::MAX_NAMES);
    assert!(names.has_with_clock(
        "fresh.example.org",
        overflow_ip,
        || t1,
        |_| vec![overflow_ip]
    ));

    for i in 0..stale_count {
        assert!(!names.contains(&format!("stale-{i}.example.org")));
    }
    assert_eq!(names.len(), active_count + 1);
    assert!(names.contains("fresh.example.org"));

    let extra_calls = AtomicUsize::new(0);
    for i in 0..active_count {
        let host = format!("active-{i}.example.org");
        let ip = ip_for(stale_count + i);
        assert!(names.has_with_clock(
            &host,
            ip,
            || t1,
            |_| {
                extra_calls.fetch_add(1, Ordering::SeqCst);
                vec![ip]
            }
        ));
    }
    assert_eq!(extra_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn host_names_and_addresses() {
    for name in [
        "example.com",
        "example.com.",
        "localhost",
        "a_b.example.com",
        "xn--bcher-kva.example",
        "1.example",
        "4chan.org",
        "0xabc.example",
        "1e100.net",
    ] {
        assert!(sites::is_name(name), "{name}");
    }
    for address in [
        "",
        ".",
        "16843009",
        "0x1010101",
        "0x",
        "1.65793",
        "example.1",
        "1.1.1.1.",
        "fe80::1%eth0",
        "[fe80::1%25eth0]",
        "a b.example",
    ] {
        assert!(!sites::is_name(address), "{address}");
    }
}

#[test]
fn local_networks() {
    for local in [
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.0.1",
        "100.100.1.1",
        "fd00::1",
        "fe80::1",
    ] {
        assert!(sites::local_network(local.parse().unwrap()), "{local}");
    }
    for public in ["8.8.8.8", "100.128.0.1", "2001:4860::8888", "203.0.113.9"] {
        assert!(!sites::local_network(public.parse().unwrap()), "{public}");
    }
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
            allowlists: vec![["docs.rs".into()].into()],
        },
        HashMap::new(),
    );
    done.join().unwrap();
    assert!(drain(&browser).is_empty());
    assert!(shared.relays().is_empty());
}

#[test]
fn max_connections_respects_rlimit_nofile() {
    // Normal limits reserve 256 descriptors and budget 2 per connection.
    assert_eq!(max_connections_for(320), 32);
    assert_eq!(max_connections_for(512), 128);
    assert_eq!(max_connections_for(1024), 384);
    assert_eq!(max_connections_for(4096), 1920);
    // Upper bound is capped at 4096.
    assert_eq!(max_connections_for(10_000), 4096);
    assert_eq!(max_connections_for(usize::MAX), 4096);
    // Small limits never exceed RLIMIT_NOFILE.
    for files in [0, 1, 2, 10, 32, 63, 64, 128, 256, 319] {
        let max = max_connections_for(files);
        assert!(
            max * 2 <= files,
            "max_connections_for({files}) = {max} exceeds {files} descriptors"
        );
    }
    for files in [320, 512, 1024, 4096, 65536] {
        let max = max_connections_for(files);
        assert!(
            max * 2 + 256 <= files,
            "max_connections_for({files}) = {max} leaves less than 256 headroom"
        );
    }

    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
        0
    );
    let files = usize::try_from(limit.rlim_cur).unwrap_or(usize::MAX);
    let max = max_connections();
    assert!(max <= 4096);
    assert!(max * 2 <= files);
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

fn build_inet_diag_msg(
    seq: u32,
    family: u8,
    sport: u16,
    dport: u16,
    src: [u8; 16],
    dst: [u8; 16],
    uid: u32,
) -> Vec<u8> {
    let mut buf = vec![0u8; 16 + 72];
    let len = buf.len() as u32;
    buf[0..4].copy_from_slice(&len.to_ne_bytes());
    buf[4..6].copy_from_slice(&20u16.to_ne_bytes()); // SOCK_DIAG_BY_FAMILY
    buf[8..12].copy_from_slice(&seq.to_ne_bytes());
    let msg = &mut buf[16..];
    msg[0] = family;
    msg[1] = 1; // TCP_ESTABLISHED
    msg[4..6].copy_from_slice(&sport.to_be_bytes());
    msg[6..8].copy_from_slice(&dport.to_be_bytes());
    msg[8..24].copy_from_slice(&src);
    msg[24..40].copy_from_slice(&dst);
    msg[64..68].copy_from_slice(&uid.to_ne_bytes());
    buf
}

fn build_nlmsg_error(seq: u32, err: i32) -> Vec<u8> {
    let mut buf = vec![0u8; 20];
    let len = buf.len() as u32;
    buf[0..4].copy_from_slice(&len.to_ne_bytes());
    buf[4..6].copy_from_slice(&(libc::NLMSG_ERROR as u16).to_ne_bytes());
    buf[8..12].copy_from_slice(&seq.to_ne_bytes());
    buf[16..20].copy_from_slice(&err.to_ne_bytes());
    buf
}

#[test]
fn diag_queries_match_tables_for_order() {
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let v6_from: SocketAddr = "[::1]:52024".parse().unwrap();
    let v6_to: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
    let mapped_from: SocketAddr = "[::ffff:10.0.0.5]:52024".parse().unwrap();
    let mapped_to: SocketAddr = "[::ffff:192.168.0.1]:443".parse().unwrap();

    // Native IPv6: AF_INET6 only.
    let q_v6 = owner::diag_queries_for(v6_from, v6_to);
    assert_eq!(q_v6[0].unwrap().family, libc::AF_INET6 as u8);
    assert!(q_v6[1].is_none());

    // Canonical IPv4: AF_INET first, then IPv4-mapped AF_INET6.
    let q_v4 = owner::diag_queries_for(v4_from, v4_to);
    assert_eq!(q_v4[0].unwrap().family, libc::AF_INET as u8);
    assert_eq!(q_v4[1].unwrap().family, libc::AF_INET6 as u8);
    assert_eq!(&q_v4[0].unwrap().src[..4], &[10, 0, 0, 5]);
    assert_eq!(
        q_v4[1].unwrap().src,
        Ipv4Addr::new(10, 0, 0, 5).to_ipv6_mapped().octets()
    );

    // IPv4-mapped IPv6: AF_INET6 first, then AF_INET.
    let q_mapped = owner::diag_queries_for(mapped_from, mapped_to);
    assert_eq!(q_mapped[0].unwrap().family, libc::AF_INET6 as u8);
    assert_eq!(q_mapped[1].unwrap().family, libc::AF_INET as u8);

    // Mixed canonical families: no queries.
    let q_mixed = owner::diag_queries_for(v4_from, v6_to);
    assert!(q_mixed[0].is_none() && q_mixed[1].is_none());
}

#[test]
fn inet_diag_req_v2_serialization() {
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let q4 = owner::diag_queries_for(v4_from, v4_to)[0].unwrap();
    let raw = owner::encode_diag_req(&q4, 42);

    assert_eq!(raw.len(), 72);
    assert_eq!(u32::from_ne_bytes(raw[0..4].try_into().unwrap()), 72);
    assert_eq!(u16::from_ne_bytes(raw[4..6].try_into().unwrap()), 20); // SOCK_DIAG_BY_FAMILY
    assert_eq!(
        u16::from_ne_bytes(raw[6..8].try_into().unwrap()),
        libc::NLM_F_REQUEST as u16
    );
    assert_eq!(u32::from_ne_bytes(raw[8..12].try_into().unwrap()), 42);
    assert_eq!(u32::from_ne_bytes(raw[12..16].try_into().unwrap()), 0);

    // inet_diag_req_v2 header
    assert_eq!(raw[16], libc::AF_INET as u8);
    assert_eq!(raw[17], libc::IPPROTO_TCP as u8);
    assert_eq!(raw[18], 0);
    assert_eq!(raw[19], 0);
    assert_eq!(
        u32::from_ne_bytes(raw[20..24].try_into().unwrap()),
        u32::MAX
    );

    // inet_diag_sockid (big-endian ports + network-order addresses + NOCOOKIE)
    assert_eq!(u16::from_be_bytes(raw[24..26].try_into().unwrap()), 52024);
    assert_eq!(u16::from_be_bytes(raw[26..28].try_into().unwrap()), 443);
    assert_eq!(&raw[28..32], &[10, 0, 0, 5]);
    assert_eq!(&raw[32..44], &[0u8; 12]);
    assert_eq!(&raw[44..48], &[192, 168, 0, 1]);
    assert_eq!(&raw[48..60], &[0u8; 12]);
    assert_eq!(u32::from_ne_bytes(raw[60..64].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_ne_bytes(raw[64..68].try_into().unwrap()),
        u32::MAX
    );
    assert_eq!(
        u32::from_ne_bytes(raw[68..72].try_into().unwrap()),
        u32::MAX
    );

    // Zero-state dump probe request
    let probe = owner::encode_probe_req(libc::AF_INET as u8, 7);
    assert_eq!(
        u16::from_ne_bytes(probe[6..8].try_into().unwrap()),
        (libc::NLM_F_REQUEST | libc::NLM_F_ROOT | libc::NLM_F_MATCH) as u16
    );
    assert_eq!(u32::from_ne_bytes(probe[20..24].try_into().unwrap()), 0);
}

#[test]
fn inet_diag_msg_response_parsing() {
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let q4 = owner::diag_queries_for(v4_from, v4_to)[0].unwrap();

    // Exact IPv4 match (even with trailing netlink attributes).
    let mut ok_msg = build_inet_diag_msg(9, libc::AF_INET as u8, 52024, 443, q4.src, q4.dst, 1000);
    ok_msg.extend_from_slice(&[0u8; 16]);
    let total_len = ok_msg.len() as u32;
    ok_msg[0..4].copy_from_slice(&total_len.to_ne_bytes());
    assert_eq!(
        owner::parse_diag_response(&ok_msg, 9, &q4),
        Ok(owner::DiagResponse::Found(1000))
    );

    // Exact IPv6 match.
    let v6_from: SocketAddr = "[::1]:52024".parse().unwrap();
    let v6_to: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
    let q6 = owner::diag_queries_for(v6_from, v6_to)[0].unwrap();
    let ok_v6 = build_inet_diag_msg(11, libc::AF_INET6 as u8, 52024, 443, q6.src, q6.dst, 1002);
    assert_eq!(
        owner::parse_diag_response(&ok_v6, 11, &q6),
        Ok(owner::DiagResponse::Found(1002))
    );

    // Mismatched 4-tuple (port or address) must not return a UID.
    let wrong_port = build_inet_diag_msg(9, libc::AF_INET as u8, 52025, 443, q4.src, q4.dst, 1000);
    assert_eq!(
        owner::parse_diag_response(&wrong_port, 9, &q4),
        Ok(owner::DiagResponse::NotFound)
    );
    let mut wrong_dst = q4.dst;
    wrong_dst[3] = 2;
    let wrong_addr =
        build_inet_diag_msg(9, libc::AF_INET as u8, 52024, 443, q4.src, wrong_dst, 1000);
    assert_eq!(
        owner::parse_diag_response(&wrong_addr, 9, &q4),
        Ok(owner::DiagResponse::NotFound)
    );

    // Sequence mismatch and truncated messages are protocol desyncs.
    assert_eq!(
        owner::parse_diag_response(&ok_msg, 10, &q4),
        Err(owner::DiagError::ProtocolDesync)
    );
    assert_eq!(
        owner::parse_diag_response(&ok_msg[..12], 9, &q4),
        Err(owner::DiagError::ProtocolDesync)
    );
    assert_eq!(
        owner::parse_diag_response(&ok_msg[..40], 9, &q4),
        Err(owner::DiagError::ProtocolDesync)
    );

    // NLMSG_ERROR carries negative errno; 0 is unexpected desync.
    let enoent = build_nlmsg_error(9, -libc::ENOENT);
    assert_eq!(
        owner::parse_diag_response(&enoent, 9, &q4),
        Ok(owner::DiagResponse::KernelError(libc::ENOENT))
    );
    let ack = build_nlmsg_error(9, 0);
    assert_eq!(
        owner::parse_diag_response(&ack, 9, &q4),
        Err(owner::DiagError::ProtocolDesync)
    );
}

#[test]
fn diag_ipv4_mapped_ipv6_probing() {
    use std::sync::atomic::AtomicUsize;

    struct DualStackBackend {
        seen_families: Mutex<Vec<u8>>,
        probes: AtomicUsize,
    }

    impl owner::DiagBackend for DualStackBackend {
        fn query(&self, query: &owner::DiagQuery) -> Result<owner::DiagResponse, owner::DiagError> {
            self.seen_families.lock().unwrap().push(query.family);
            if query.family == libc::AF_INET as u8 {
                Ok(owner::DiagResponse::KernelError(libc::ENOENT))
            } else {
                Ok(owner::DiagResponse::Found(1003))
            }
        }

        fn probe(&self, _family: u8) -> Result<owner::DiagResponse, owner::DiagError> {
            self.probes.fetch_add(1, Ordering::Relaxed);
            Ok(owner::DiagResponse::Done)
        }
    }

    let backend = DualStackBackend {
        seen_families: Mutex::new(Vec::new()),
        probes: AtomicUsize::new(0),
    };
    let resolver = owner::OwnerResolver::new(backend);
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();

    let mut procfs_calls = 0;
    let uid = resolver.resolve_with(v4_from, v4_to, |_, _| {
        procfs_calls += 1;
        Some(9999)
    });
    assert_eq!(uid, Some(1003));
    assert_eq!(procfs_calls, 0);
    assert!(resolver.is_available());

    // Subsequent call skips capability probe since availability is now known.
    let uid2 = resolver.resolve_with(v4_from, v4_to, |_, _| {
        procfs_calls += 1;
        Some(9999)
    });
    assert_eq!(uid2, Some(1003));
    assert_eq!(procfs_calls, 0);
}

#[test]
fn diag_fallback_and_latching_on_unavailable_errors() {
    use std::sync::atomic::AtomicUsize;

    struct ErrorBackend {
        query_result: Result<owner::DiagResponse, owner::DiagError>,
        probe_result: Result<owner::DiagResponse, owner::DiagError>,
        query_calls: Arc<AtomicUsize>,
        probe_calls: Arc<AtomicUsize>,
    }

    impl owner::DiagBackend for ErrorBackend {
        fn query(
            &self,
            _query: &owner::DiagQuery,
        ) -> Result<owner::DiagResponse, owner::DiagError> {
            self.query_calls.fetch_add(1, Ordering::Relaxed);
            self.query_result
        }

        fn probe(&self, _family: u8) -> Result<owner::DiagResponse, owner::DiagError> {
            self.probe_calls.fetch_add(1, Ordering::Relaxed);
            self.probe_result
        }
    }

    let from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let to: SocketAddr = "192.168.0.1:443".parse().unwrap();

    let cases = [
        (
            Ok(owner::DiagResponse::KernelError(libc::ENOENT)),
            Ok(owner::DiagResponse::KernelError(libc::ENOENT)),
            1usize,
        ),
        (
            Ok(owner::DiagResponse::KernelError(libc::EACCES)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Ok(owner::DiagResponse::KernelError(libc::EPERM)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Ok(owner::DiagResponse::KernelError(libc::EPROTONOSUPPORT)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Ok(owner::DiagResponse::KernelError(libc::EAFNOSUPPORT)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Err(owner::DiagError::Open(libc::EACCES)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Err(owner::DiagError::Open(libc::EPROTONOSUPPORT)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
    ];

    for (query_result, probe_result, expected_probes) in cases {
        let query_calls = Arc::new(AtomicUsize::new(0));
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let resolver = owner::OwnerResolver::new(ErrorBackend {
            query_result,
            probe_result,
            query_calls: query_calls.clone(),
            probe_calls: probe_calls.clone(),
        });

        let mut procfs_calls = 0;
        let uid1 = resolver.resolve_with(from, to, |_, _| {
            procfs_calls += 1;
            Some(1000)
        });
        assert_eq!(uid1, Some(1000));
        assert_eq!(procfs_calls, 1);
        assert!(resolver.is_unavailable());
        assert_eq!(query_calls.load(Ordering::Relaxed), 1);
        assert_eq!(probe_calls.load(Ordering::Relaxed), expected_probes);

        // Second lookup must bypass netlink completely because fallback is latched.
        let uid2 = resolver.resolve_with(from, to, |_, _| {
            procfs_calls += 1;
            Some(1000)
        });
        assert_eq!(uid2, Some(1000));
        assert_eq!(procfs_calls, 2);
        assert_eq!(query_calls.load(Ordering::Relaxed), 1);
        assert_eq!(probe_calls.load(Ordering::Relaxed), expected_probes);
    }
}

#[test]
fn diag_pool_recovers_after_socket_error_and_desync() {
    use std::sync::atomic::AtomicUsize;

    static OPENED: AtomicUsize = AtomicUsize::new(0);
    static DROPPED: AtomicUsize = AtomicUsize::new(0);
    static NEXT_MODE: AtomicUsize = AtomicUsize::new(0);

    struct FakeSocket {
        id: usize,
    }

    impl Drop for FakeSocket {
        fn drop(&mut self) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl owner::DiagSocket for FakeSocket {
        fn open() -> Result<Self, owner::DiagError> {
            let id = OPENED.fetch_add(1, Ordering::Relaxed) + 1;
            Ok(Self { id })
        }

        fn query(
            &mut self,
            _query: &owner::DiagQuery,
        ) -> Result<owner::DiagResponse, owner::DiagError> {
            match NEXT_MODE.load(Ordering::Relaxed) {
                0 => Ok(owner::DiagResponse::Found(self.id as u32)),
                1 => Err(owner::DiagError::Io(libc::EIO)),
                _ => Err(owner::DiagError::ProtocolDesync),
            }
        }

        fn probe(&mut self, _family: u8) -> Result<owner::DiagResponse, owner::DiagError> {
            Ok(owner::DiagResponse::Done)
        }
    }

    OPENED.store(0, Ordering::Relaxed);
    DROPPED.store(0, Ordering::Relaxed);
    NEXT_MODE.store(0, Ordering::Relaxed);

    let pool = owner::DiagPool::<FakeSocket>::new(2);
    let q = owner::diag_queries_for(
        "10.0.0.5:52024".parse().unwrap(),
        "192.168.0.1:443".parse().unwrap(),
    )[0]
    .unwrap();

    // Two sequential healthy queries reuse the same socket (#1).
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Ok(owner::DiagResponse::Found(1))
    );
    assert_eq!(pool.idle_len(), 1);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Ok(owner::DiagResponse::Found(1))
    );
    assert_eq!(OPENED.load(Ordering::Relaxed), 1);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 0);

    // I/O error drops socket #1 instead of returning it to the pool.
    NEXT_MODE.store(1, Ordering::Relaxed);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Err(owner::DiagError::Io(libc::EIO))
    );
    assert_eq!(pool.idle_len(), 0);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 1);

    // Next healthy query opens a fresh socket (#2) and caches it.
    NEXT_MODE.store(0, Ordering::Relaxed);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Ok(owner::DiagResponse::Found(2))
    );
    assert_eq!(pool.idle_len(), 1);

    // Protocol desync drops socket #2, then a fresh socket (#3) recovers.
    NEXT_MODE.store(2, Ordering::Relaxed);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Err(owner::DiagError::ProtocolDesync)
    );
    assert_eq!(pool.idle_len(), 0);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 2);

    NEXT_MODE.store(0, Ordering::Relaxed);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Ok(owner::DiagResponse::Found(3))
    );
    assert_eq!(pool.idle_len(), 1);
}

#[test]
fn diag_enabled_does_not_scan_procfs_regression() {
    struct EnabledBackend {
        hit_port: u16,
    }

    impl owner::DiagBackend for EnabledBackend {
        fn query(&self, query: &owner::DiagQuery) -> Result<owner::DiagResponse, owner::DiagError> {
            if query.family == libc::AF_INET as u8 && query.sport == self.hit_port {
                Ok(owner::DiagResponse::Found(1000))
            } else {
                Ok(owner::DiagResponse::KernelError(libc::ENOENT))
            }
        }

        fn probe(&self, _family: u8) -> Result<owner::DiagResponse, owner::DiagError> {
            Ok(owner::DiagResponse::Done)
        }
    }

    let resolver = owner::OwnerResolver::new(EnabledBackend { hit_port: 52024 });
    let hit_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let miss_from: SocketAddr = "10.0.0.5:52025".parse().unwrap();
    let to: SocketAddr = "192.168.0.1:443".parse().unwrap();

    // Hit resolves via netlink without touching procfs.
    let uid = resolver.resolve_with(hit_from, to, |_, _| {
        panic!("procfs fallback must not run when NETLINK_SOCK_DIAG is enabled")
    });
    assert_eq!(uid, Some(1000));
    assert!(resolver.is_available());

    // Miss also stays on netlink and returns None (fail-closed) without scanning procfs.
    let miss = resolver.resolve_with(miss_from, to, |_, _| {
        panic!("procfs fallback must not run on miss when NETLINK_SOCK_DIAG is enabled")
    });
    assert_eq!(miss, None);
}

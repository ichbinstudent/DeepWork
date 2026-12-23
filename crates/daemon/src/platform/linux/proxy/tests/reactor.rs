use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::reactor::{IncomingConn, ReactorTimeouts, TestReactorPool, run_single};
use super::super::*;
use super::{LOCAL, drain, pair, shared};

fn process_thread_count() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Threads:") {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap();
        }
    }
    panic!("Threads: not found in /proc/self/status");
}

#[test]
fn partial_reads_tls_and_http_requests() {
    use crate::webfilter::tests::client_hello;

    let upstream_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let dst = upstream_listener.local_addr().unwrap();

    // 1. TLS ClientHello dripped 1 byte at a time reaches upstream intact.
    let shared = shared();
    shared.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
    let hello = client_hello("example.org");
    for &byte in &hello {
        (&browser).write_all(&[byte]).unwrap();
    }
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got = vec![0u8; hello.len()];
    (&server).read_exact(&mut got).unwrap();
    assert_eq!(got, hello);
    let _ = browser.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    done.join().unwrap().unwrap();

    // 2. HTTP first request + follow-up blocked request dripped in tiny chunks.
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, dst, &s));
    let req1 = b"GET /ok HTTP/1.1\r\nHost: example.org\r\n\r\n";
    for chunk in req1.chunks(3) {
        (&browser).write_all(chunk).unwrap();
    }
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got_req = vec![0u8; req1.len()];
    (&server).read_exact(&mut got_req).unwrap();
    assert_eq!(got_req, req1);

    let req2 = b"GET /bad HTTP/1.1\r\nHost: reddit.com\r\n\r\n";
    for chunk in req2.chunks(2) {
        (&browser).write_all(chunk).unwrap();
    }
    assert!(drain(&server).is_empty());
    done.join().unwrap().unwrap();
    assert_eq!(shared.refused.load(Ordering::Relaxed), 1);
}

#[test]
fn partial_writes_and_wouldblock_backpressure_drain_cleanly() {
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
            vec!["bulk.example".into()],
            &s,
        )
    });

    // Send 1 MiB from browser while server intentionally stalls reading first so
    // the kernel send buffer and the reactor's 32 KiB WriteQueue fill and apply
    // EPOLLIN backpressure, then resume reading and verify every byte arrives.
    let total = 1024 * 1024;
    let payload: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
    let expected = payload.clone();

    let writer = std::thread::spawn(move || {
        (&browser).write_all(&payload).unwrap();
        browser.shutdown(Shutdown::Write).unwrap();
        browser
    });

    // Hold off reading briefly so backpressure engages on the reactor.
    std::thread::sleep(Duration::from_millis(60));

    let mut received = Vec::with_capacity(total);
    let mut buf = [0u8; 4096];
    server
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    loop {
        let n = (&server).read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        received.extend_from_slice(&buf[..n]);
    }
    assert_eq!(received.len(), expected.len());
    assert_eq!(received, expected);

    let browser = writer.join().unwrap();
    let _ = server.shutdown(Shutdown::Write);
    assert!(drain(&browser).is_empty());
    done.join().unwrap();
    assert_eq!(shared.active_relays(), 0);
}

#[test]
fn half_close_propagates_shutdown_write_both_directions() {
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
            vec!["halfclose.example".into()],
            &s,
        )
    });

    // Client writes request and half-closes its write side.
    (&browser).write_all(b"request-body").unwrap();
    browser.shutdown(Shutdown::Write).unwrap();

    // Server reads until EOF on its read side, then still writes a full response.
    assert_eq!(drain(&server), b"request-body");
    (&server).write_all(b"response-body").unwrap();
    server.shutdown(Shutdown::Write).unwrap();

    // Client receives the full response and EOF, and the relay exits cleanly.
    assert_eq!(drain(&browser), b"response-body");
    done.join().unwrap();
    assert_eq!(shared.active_relays(), 0);
}

#[test]
fn handshake_timeout_closes_silent_client() {
    let shared = shared();
    let timeouts = ReactorTimeouts {
        handshake: Duration::from_millis(80),
        idle: Duration::from_secs(5),
    };
    let dst: SocketAddr = "127.0.0.1:443".parse().unwrap();

    for kind in [Kind::Tls, Kind::Http] {
        let (browser, client) = pair();
        let s = shared.clone();
        let started = Instant::now();
        let done = std::thread::spawn(move || {
            run_single(&s, IncomingConn::Handle { client, kind, dst }, timeouts)
        });
        assert!(drain(&browser).is_empty());
        done.join().unwrap().unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(60) && elapsed < Duration::from_secs(2),
            "unexpected handshake timeout duration for {kind:?}: {elapsed:?}"
        );
    }
}

#[test]
fn idle_timeout_closes_quiet_relay() {
    let shared = shared();
    let timeouts = ReactorTimeouts {
        handshake: Duration::from_secs(5),
        idle: Duration::from_millis(100),
    };
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let s = shared.clone();
    let started = Instant::now();
    let done = std::thread::spawn(move || {
        run_single(
            &s,
            IncomingConn::Relay {
                client,
                upstream,
                gate: None,
                dst_ip: LOCAL,
                hosts: vec!["idle.example".into()],
            },
            timeouts,
        )
    });

    // Pass one message so the relay is confirmed active, then go silent.
    (&browser).write_all(b"hi").unwrap();
    let mut buf = [0u8; 2];
    (&server).read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"hi");

    assert!(drain(&browser).is_empty());
    assert!(drain(&server).is_empty());
    done.join().unwrap().unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(80) && elapsed < Duration::from_secs(2),
        "unexpected idle timeout duration: {elapsed:?}"
    );
    assert_eq!(shared.active_relays(), 0);
}

#[test]
fn write_stall_timeout_closes_stalled_connection() {
    let shared = shared();
    let timeouts = ReactorTimeouts {
        handshake: Duration::from_secs(5),
        idle: Duration::from_millis(150),
    };
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || {
        run_single(
            &s,
            IncomingConn::Relay {
                client,
                upstream,
                gate: None,
                dst_ip: LOCAL,
                hosts: vec!["stall.example".into()],
            },
            timeouts,
        )
    });

    // Keep server unread while browser pushes data non-blocking until the kernel
    // send buffer + reactor WriteQueue fill up and stall.
    browser.set_nonblocking(true).unwrap();
    let chunk = vec![0x5Au8; 16 * 1024];
    for _ in 0..256 {
        match (&browser).write(&chunk) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(_) => break,
        }
    }

    // Even if server sends occasional reverse bytes, the stalled client->upstream
    // WriteQueue makes no progress for `idle` and must close the connection.
    let started = Instant::now();
    let _ = (&server).write_all(b"keepalive");
    done.join().unwrap().unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "write stall did not expire promptly: {elapsed:?}"
    );
    assert_eq!(shared.active_relays(), 0);
    drop(browser);
    drop(server);
}

#[test]
fn concurrent_set_blocked_teardown_closes_matching_and_keeps_others() {
    const PER_GROUP: usize = 32;
    let shared = Arc::new(Shared::new(vec![], 256));
    let pool = TestReactorPool::start(shared.clone(), 4, ReactorTimeouts::default()).unwrap();

    let mut blocked_pairs = Vec::with_capacity(PER_GROUP);
    let mut allowed_pairs = Vec::with_capacity(PER_GROUP);

    for _ in 0..PER_GROUP {
        let (browser, client) = pair();
        let (upstream, server) = pair();
        pool.submit(IncomingConn::Relay {
            client,
            upstream,
            gate: None,
            dst_ip: LOCAL,
            hosts: vec!["news.example".into()],
        });
        blocked_pairs.push((browser, server));

        let (browser, client) = pair();
        let (upstream, server) = pair();
        pool.submit(IncomingConn::Relay {
            client,
            upstream,
            gate: None,
            dst_ip: LOCAL,
            hosts: vec!["docs.rs".into()],
        });
        allowed_pairs.push((browser, server));
    }

    // Confirm all 64 relays are live.
    let mut buf = [0u8; 4];
    for (browser, server) in blocked_pairs.iter().chain(allowed_pairs.iter()) {
        (&*browser).write_all(b"ping").unwrap();
        (&*server).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");
    }
    assert_eq!(shared.active_relays(), PER_GROUP * 2);

    // Block news.example: eventfd wakes all reactors immediately.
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

    // All 32 news.example connections must close promptly.
    for (browser, server) in &blocked_pairs {
        assert!(drain(browser).is_empty());
        assert!(drain(server).is_empty());
    }

    // All 32 docs.rs connections must remain open and keep relaying.
    for (browser, server) in &allowed_pairs {
        (&*browser).write_all(b"live").unwrap();
        (&*server).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"live");
    }
    assert_eq!(shared.active_relays(), PER_GROUP);

    // Cleanly tear down remaining relays.
    for (browser, server) in &allowed_pairs {
        let _ = browser.shutdown(Shutdown::Both);
        let _ = server.shutdown(Shutdown::Both);
    }
    pool.shutdown();
    assert_eq!(shared.active_relays(), 0);
}

#[test]
fn thread_count_stays_constant_for_64_concurrent_relays() {
    const N: usize = 64;
    let shared = Arc::new(Shared::new(vec![], 256));
    let threads_before = process_thread_count();
    let pool = TestReactorPool::start(shared.clone(), 4, ReactorTimeouts::default()).unwrap();

    let mut pairs = Vec::with_capacity(N);
    for _ in 0..N {
        let (browser, client) = pair();
        let (upstream, server) = pair();
        pool.submit(IncomingConn::Relay {
            client,
            upstream,
            gate: None,
            dst_ip: LOCAL,
            hosts: vec!["scale.example".into()],
        });
        pairs.push((browser, server));
    }

    let mut buf = [0u8; 4];
    for (browser, server) in &pairs {
        (&*browser).write_all(b"echo").unwrap();
        (&*server).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"echo");
    }
    assert_eq!(shared.active_relays(), N);

    let threads_after = process_thread_count();
    let delta = threads_after.saturating_sub(threads_before);
    // Previously 64 relays spawned 128 OS threads; with epoll + lookup pool it
    // stays constant (at most 16 proxy threads total, regardless of N).
    assert!(
        delta <= 16,
        "thread count grew by {delta} for {N} concurrent relays (before={threads_before}, after={threads_after})"
    );

    for (browser, server) in &pairs {
        let _ = browser.shutdown(Shutdown::Both);
        let _ = server.shutdown(Shutdown::Both);
    }
    pool.shutdown();
    assert_eq!(shared.active_relays(), 0);
}

#[test]
fn dns_cache_miss_offloads_to_lookup_pool_for_tls_and_http() {
    use crate::webfilter::tests::client_hello;

    let upstream_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let dst = upstream_listener.local_addr().unwrap();

    // Cold Names cache (localhost is NOT pre-populated): both TLS and HTTP must
    // offload resolution to LookupPool and succeed without blocking the reactor.
    let shared = Arc::new(Shared::new(vec![], 8));

    // 1. TLS cold DNS lookup for "localhost".
    let (browser, client) = pair();
    let s = shared.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Tls, dst, &s));
    let hello = client_hello("localhost");
    (&browser).write_all(&hello).unwrap();
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got = vec![0u8; hello.len()];
    (&server).read_exact(&mut got).unwrap();
    assert_eq!(got, hello);
    let _ = browser.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    done.join().unwrap().unwrap();

    // 2. HTTP cold DNS lookup for "localhost" on a fresh Shared instance.
    let shared_http = Arc::new(Shared::new(vec![], 8));
    let (browser, client) = pair();
    let s = shared_http.clone();
    let done = std::thread::spawn(move || handle(client, Kind::Http, dst, &s));
    let req = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
    (&browser).write_all(req).unwrap();
    let (server, _) = upstream_listener.accept().unwrap();
    let mut got_req = vec![0u8; req.len()];
    (&server).read_exact(&mut got_req).unwrap();
    assert_eq!(got_req, req);
    let _ = browser.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    done.join().unwrap().unwrap();
}

use super::super::reactor::{Timeouts, run_single, start_pool};
use super::super::*;
use super::{answer, drain, filter, get, handle, pair, passes, relayed, rules, send, shared};
use crate::webfilter::tests::client_hello;
use std::io::Write;
use std::net::Shutdown;
use std::thread::spawn;

#[test]
fn partial_reads_tls_and_http_requests() {
    let shared = shared();
    shared
        .names
        .has_with("example.org", super::LOCAL, |_| vec![super::LOCAL]);
    passes(&shared, Kind::Tls, &client_hello("example.org"), 1);
    // A later request in pieces is checked too.
    let (browser, server) = passes(&shared, Kind::Http, &get("example.org"), 3);
    for piece in get("reddit.com").chunks(2) {
        let _ = (&browser).write_all(piece);
    }
    assert!(drain(&server).is_empty());
    assert_eq!(shared.refused.load(Ordering::Relaxed), 1);
}

#[test]
fn partial_writes_and_wouldblock_backpressure_drain_cleanly() {
    let shared = shared();
    let (browser, server, done) = relayed("bulk.example", &shared);
    let payload: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    let expected = payload.clone();
    let writer = spawn(move || {
        (&browser).write_all(&payload).unwrap();
        browser.shutdown(Shutdown::Write).unwrap();
        browser
    });
    // Don't read at first, so that the kernel's buffers and the queue fill up.
    std::thread::sleep(Duration::from_millis(60));
    assert!(drain(&server) == expected);
    let browser = writer.join().unwrap();
    let _ = server.shutdown(Shutdown::Write);
    assert!(drain(&browser).is_empty());
    done.join().unwrap();
    assert_eq!(shared.active_relays(), 0);
}

#[test]
fn half_close_propagates_shutdown_write_both_directions() {
    let shared = shared();
    let (browser, server, done) = relayed("halfclose.example", &shared);
    (&browser).write_all(b"request-body").unwrap();
    browser.shutdown(Shutdown::Write).unwrap();
    // The server reads to the end, and can still answer.
    assert_eq!(drain(&server), b"request-body");
    (&server).write_all(b"response-body").unwrap();
    server.shutdown(Shutdown::Write).unwrap();
    assert_eq!(drain(&browser), b"response-body");
    done.join().unwrap();
    assert_eq!(shared.active_relays(), 0);
}

fn timeouts(handshake: u64, idle: u64) -> Timeouts {
    let (handshake, idle) = (
        Duration::from_millis(handshake),
        Duration::from_millis(idle),
    );
    Timeouts { handshake, idle }
}

#[test]
fn handshake_timeout_closes_silent_client() {
    let shared = shared();
    let dst: SocketAddr = "127.0.0.1:443".parse().unwrap();
    for kind in [Kind::Tls, Kind::Http] {
        let (browser, client) = pair();
        let started = Instant::now();
        run_single(&shared, timeouts(80, 5000), |r, cx| {
            r.handle(client, kind, dst, cx)
        });
        assert!(drain(&browser).is_empty());
        let millis = started.elapsed().as_millis();
        assert!((60..2000).contains(&millis), "{kind:?}: {millis} ms");
    }
}

#[test]
fn idle_and_stalled_relays_are_closed() {
    for stalled in [false, true] {
        let shared = shared();
        let ((browser, client), (upstream, server)) = (pair(), pair());
        let relay = shared.clone();
        let done = spawn(move || {
            run_single(&relay, timeouts(5000, 150), |r, cx| {
                r.relay(client, upstream, None, vec!["idle.example".into()], cx);
            });
        });
        send(&browser, &server, b"hi");
        let started = Instant::now();
        if stalled {
            // The server doesn't read. Its own data doesn't keep the relay open.
            browser.set_nonblocking(true).unwrap();
            while (&browser).write(&[0x5A; 16 * 1024]).is_ok() {}
            let _ = (&server).write_all(b"keepalive");
        } else {
            assert!(drain(&browser).is_empty());
            assert!(drain(&server).is_empty());
        }
        done.join().unwrap();
        let millis = started.elapsed().as_millis();
        assert!((100..2000).contains(&millis), "{stalled}: {millis} ms");
        assert_eq!(shared.active_relays(), 0);
    }
}

fn thread_count() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

/// Many relays share a few threads, and a new rule closes only its own.
#[test]
fn concurrent_relays_share_threads_and_end_with_their_site() {
    const PER_SITE: usize = 32;
    let shared = filter(256, rules(&[]), &[]);
    let threads_before = thread_count();
    let (reactors, threads) = start_pool(vec![], &shared, 4).unwrap();
    let mut relays = [vec![], vec![]];
    for i in 0..PER_SITE * 2 {
        let ((browser, client), (upstream, server)) = (pair(), pair());
        let site = ["news.example", "docs.rs"][i % 2];
        reactors[i / 2 % 4]
            .send(move |r, cx| r.relay(client, upstream, None, vec![site.into()], cx));
        relays[i % 2].push((browser, server));
    }
    for (browser, server) in relays.iter().flatten() {
        send(browser, server, b"ping");
    }
    assert_eq!(shared.active_relays(), PER_SITE * 2);
    // Not two for each relay. Other tests have threads, too.
    assert!(thread_count().saturating_sub(threads_before) < PER_SITE * 2);

    Proxy::update(&shared, rules(&["news.example"]));
    let [news, docs] = relays;
    for (browser, server) in &news {
        assert!(drain(browser).is_empty() && drain(server).is_empty());
    }
    for (browser, server) in &docs {
        send(browser, server, b"live");
    }
    assert_eq!(shared.active_relays(), PER_SITE);
    shared.shutdown();
    threads
        .into_iter()
        .for_each(|thread| thread.join().unwrap());
    assert_eq!(shared.active_relays(), 0);
}

#[test]
fn dns_cache_miss_offloads_to_lookup_pool_for_tls_and_http() {
    for (kind, data) in [
        (Kind::Tls, client_hello("localhost")),
        (Kind::Http, get("localhost")),
    ] {
        // The cache doesn't know localhost yet.
        let shared = filter(8, rules(&[]), &[]);
        passes(&shared, kind, &data, 1000);
        assert_eq!(shared.refused.load(Ordering::Relaxed), 0);
        // A name that leads elsewhere is refused after the lookup.
        let other = String::from_utf8_lossy(&get("elsewhere.invalid")).into_owned();
        let data = match kind {
            Kind::Tls => client_hello("elsewhere.invalid"),
            Kind::Http => other.into(),
        };
        assert_eq!(answer(&shared, kind, &data), "");
        assert_eq!(shared.refused.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn connections_to_the_filter_itself_are_dropped() {
    let shared = Arc::new(Shared::new(vec![4443], 4));
    let (browser, client) = pair();
    handle(
        client,
        Kind::Tls,
        "127.0.0.1:4443".parse().unwrap(),
        &shared,
    )
    .join()
    .unwrap();
    assert!(drain(&browser).is_empty());
}

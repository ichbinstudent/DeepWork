use std::net::IpAddr;
use std::sync::Barrier;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

use super::super::*;
use super::{LOCAL, shared};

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

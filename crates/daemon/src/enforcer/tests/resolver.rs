use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::state::Plan;

use super::super::*;
use super::{Gate, TestHarness, plan_for, plan_with_domains};

#[test]
fn apply_does_not_block_on_slow_dns() {
    let gate = Gate::new();
    let _gate_guard = gate.guard();
    let lookup_gate = Arc::clone(&gate);
    let lookup: LookupFn = Arc::new(move |_| {
        lookup_gate.wait();
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]
    });

    let mut h = TestHarness::new(
        "nonblocking",
        lookup,
        RESOLVER_WORKERS,
        Duration::from_secs(2),
        Duration::from_secs(2),
    );
    let mut plan = plan_with_domains(&["example.com".into()]);
    plan.frozen = true;

    // `gate` remains closed across `apply`, so returning proves DNS does not block it.
    h.enforcer.apply(&plan);
    assert!(
        h.enforcer.dns_cut.deferred_hosts.is_some(),
        "DNS lookup should still be in-flight while gate is closed"
    );
    // Freeze screen lock must run immediately even while DNS is in-flight.
    assert_eq!(h.locks.load(Ordering::SeqCst), 1);

    gate.release();
}

#[test]
fn large_blocklist_tick_latency_caps_domains_and_bounds_concurrency() {
    let gate = Gate::new();
    let _gate_guard = gate.guard();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak_in_flight = Arc::new(AtomicUsize::new(0));
    let looked_up = Arc::new(Mutex::new(HashSet::new()));

    let lookup_gate = Arc::clone(&gate);
    let lookup_in_flight = Arc::clone(&in_flight);
    let lookup_peak = Arc::clone(&peak_in_flight);
    let lookup_seen = Arc::clone(&looked_up);
    let lookup: LookupFn = Arc::new(move |host| {
        let cur = lookup_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        lookup_peak.fetch_max(cur, Ordering::SeqCst);
        lookup_seen.lock().unwrap().insert(host.to_string());
        lookup_gate.wait();
        lookup_in_flight.fetch_sub(1, Ordering::SeqCst);
        let idx = host
            .trim_start_matches("www.")
            .trim_start_matches('d')
            .trim_end_matches(".example")
            .parse::<u8>()
            .unwrap_or(1);
        vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, idx.max(1)))]
    });

    let mut h = TestHarness::new(
        "benchmark-200",
        lookup,
        RESOLVER_WORKERS,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );

    let domains: Vec<String> = (0..200).map(|i| format!("d{i:03}.example")).collect();
    let plan = plan_with_domains(&domains);

    // Both the initial tick and a follow-up tick must return while the DNS gate is closed.
    h.enforcer.apply(&plan);
    h.enforcer.apply(&plan);
    assert!(
        h.enforcer.dns_cut.deferred_hosts.is_some(),
        "in-flight batch should remain deferred while gate is closed"
    );
    assert_eq!(
        h.enforcer.dns_cut.resolver.spawned_workers,
        RESOLVER_WORKERS
    );

    // Coalescing defers the entire `/etc/hosts` write until background DNS
    // resolution completes or `hosts_defer_deadline` expires, avoiding two
    // full writes and two `fsync` calls on block start.
    let initial_hosts = h.hosts_text();
    assert!(
        !initial_hosts.contains("0.0.0.0 d000.example"),
        "in-flight domain should be deferred on tick 1"
    );
    assert!(
        !initial_hosts.contains(&format!("0.0.0.0 d{:03}.example", MAX_RESOLVE_DOMAINS)),
        "block-start hosts write should be coalesced while deferral is active"
    );
    assert_eq!(
        h.flushes.load(Ordering::SeqCst),
        0,
        "no hosts write or DNS flush should occur before deferral ends"
    );

    // Release the gate and drive ticks until background resolution finishes.
    gate.release();
    let poll_start = Instant::now();
    while h.enforcer.dns_cut.deferred_hosts.is_some() {
        assert!(
            poll_start.elapsed() < Duration::from_secs(5),
            "background resolution did not complete in time"
        );
        std::thread::sleep(Duration::from_millis(25));
        h.enforcer.apply(&plan);
    }

    assert!(
        peak_in_flight.load(Ordering::SeqCst) <= RESOLVER_WORKERS,
        "peak concurrency exceeded RESOLVER_WORKERS"
    );

    // Only the first MAX_RESOLVE_DOMAINS in priority order (x2 for www.) were queried.
    let seen = looked_up.lock().unwrap();
    assert_eq!(seen.len(), MAX_RESOLVE_DOMAINS * 2);
    assert!(seen.contains("d000.example"));
    assert!(seen.contains("www.d000.example"));
    assert!(!seen.contains(&format!("d{:03}.example", MAX_RESOLVE_DOMAINS)));

    // Once finished, all 200 domains are written in a single coalesced pass.
    let final_hosts = h.hosts_text();
    assert!(final_hosts.contains("0.0.0.0 d000.example"));
    assert!(final_hosts.contains(&format!("0.0.0.0 d{:03}.example", MAX_RESOLVE_DOMAINS)));
    assert!(final_hosts.contains("0.0.0.0 d199.example"));
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);
    assert!(!h.all_cut_ips().is_empty());
}

#[test]
fn incremental_partial_draining_and_ip_filtering() {
    let wave2_gate = Gate::new();
    let gate_clone = Arc::clone(&wave2_gate);
    let lookup: LookupFn = Arc::new(move |host| match host {
        "fast.example" => vec![
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)),
        ],
        "slow.example" => {
            gate_clone.wait();
            vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 20))]
        }
        _ => vec![],
    });

    let mut h = TestHarness::new(
        "incremental",
        lookup,
        4,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let plan = plan_with_domains(&["fast.example".into(), "slow.example".into()]);

    h.enforcer.apply(&plan);

    // Wait for wave 1 (`fast.example`) to arrive while `slow.example` is still blocked.
    let fast_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10));
    let slow_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 20));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !h.all_cut_ips().contains(&fast_ip) {
        assert!(Instant::now() < deadline, "wave 1 IP was not drained");
        std::thread::sleep(Duration::from_millis(10));
        h.enforcer.apply(&plan);
    }

    // Loopback and unspecified addresses must be filtered out.
    let cut_after_wave1 = h.all_cut_ips();
    assert_eq!(cut_after_wave1, BTreeSet::from([fast_ip]));
    assert!(
        h.enforcer.dns_cut.deferred_hosts.is_some(),
        "hosts deferral should remain active while slow.example is in-flight"
    );

    // Release wave 2 and verify it is drained incrementally and flushes hosts.
    wave2_gate.release();
    let deadline = Instant::now() + Duration::from_secs(2);
    while h.enforcer.dns_cut.deferred_hosts.is_some() || !h.all_cut_ips().contains(&slow_ip) {
        assert!(Instant::now() < deadline, "wave 2 IP was not drained");
        std::thread::sleep(Duration::from_millis(10));
        h.enforcer.apply(&plan);
    }

    assert_eq!(h.all_cut_ips(), BTreeSet::from([fast_ip, slow_ip]));
    assert!(h.hosts_text().contains("0.0.0.0 fast.example"));
    assert!(h.hosts_text().contains("0.0.0.0 slow.example"));
}

#[test]
fn unblock_and_cleanup_cancel_in_flight_resolution() {
    let gate = Gate::new();
    let gate_clone = Arc::clone(&gate);
    let lookup: LookupFn = Arc::new(move |_| {
        gate_clone.wait();
        vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, 77))]
    });

    let mut h = TestHarness::new(
        "cancel-unblock",
        lookup,
        2,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let blocked = plan_with_domains(&["blocked.example".into()]);
    let empty = Plan::default();

    // Start blocking, then immediately unblock before lookup completes.
    h.enforcer.apply(&blocked);
    h.enforcer.apply(&empty);

    // Release the slow lookup and tick again; stale IPs must be discarded.
    gate.release();
    std::thread::sleep(Duration::from_millis(30));
    h.enforcer.apply(&empty);

    assert!(
        h.all_cut_ips().is_empty(),
        "unblocked domain's stale IP must never be cut"
    );

    // Also verify cleanup() cancels in-flight resolution.
    let gate2 = Gate::new();
    let gate2_clone = Arc::clone(&gate2);
    let lookup2: LookupFn = Arc::new(move |_| {
        gate2_clone.wait();
        vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, 88))]
    });
    let mut h2 = TestHarness::new(
        "cancel-cleanup",
        lookup2,
        2,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    h2.enforcer.apply(&blocked);
    h2.enforcer.cleanup().unwrap();
    gate2.release();
    std::thread::sleep(Duration::from_millis(30));
    h2.enforcer.apply(&empty);
    assert!(h2.all_cut_ips().is_empty());
}

#[test]
fn hosts_deferral_deadline_flushes_stalled_domains() {
    let gate = Gate::new();
    let gate_clone = Arc::clone(&gate);
    let lookup: LookupFn = Arc::new(move |_| {
        gate_clone.wait();
        vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 99))]
    });

    let mut h = TestHarness::new(
        "defer-deadline",
        lookup,
        2,
        Duration::from_millis(80),
        Duration::from_millis(80),
    );
    let plan = plan_with_domains(&["stalled.example".into()]);

    h.enforcer.apply(&plan);
    assert!(
        !h.hosts_text().contains("0.0.0.0 stalled.example"),
        "domain should be deferred initially"
    );

    std::thread::sleep(Duration::from_millis(100));
    h.enforcer.apply(&plan);
    assert!(
        h.hosts_text().contains("0.0.0.0 stalled.example"),
        "deferred domain must be flushed once hosts deferral deadline expires"
    );

    gate.release();
}

#[test]
fn repeated_submissions_supersede_without_spawning_extra_threads() {
    let lookup: LookupFn = Arc::new(|host| {
        std::thread::sleep(Duration::from_millis(15));
        if host.contains("latest") {
            vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 200))]
        } else {
            vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1))]
        }
    });

    let mut h = TestHarness::new(
        "supersede",
        lookup,
        RESOLVER_WORKERS,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );

    // Submit 15 successive domain additions; worker count must stay <= RESOLVER_WORKERS.
    let mut domains = Vec::new();
    for i in 0..15 {
        domains.push(format!("batch{i}.example"));
        let plan = plan_with_domains(&domains);
        h.enforcer.apply(&plan);
        assert!(h.enforcer.dns_cut.resolver.spawned_workers <= RESOLVER_WORKERS);
    }

    domains.push("latest.example".into());
    let final_plan = plan_with_domains(&domains);
    h.enforcer.apply(&final_plan);
    assert!(h.enforcer.dns_cut.resolver.spawned_workers <= RESOLVER_WORKERS);

    let latest_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 200));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !h.all_cut_ips().contains(&latest_ip) || h.enforcer.dns_cut.deferred_hosts.is_some() {
        assert!(Instant::now() < deadline, "latest batch did not finish");
        std::thread::sleep(Duration::from_millis(10));
        h.enforcer.apply(&final_plan);
    }

    assert!(h.hosts_text().contains("0.0.0.0 latest.example"));
    assert!(h.enforcer.dns_cut.resolver.spawned_workers <= RESOLVER_WORKERS);

    let live_workers = Arc::clone(&h.enforcer.dns_cut.resolver.live_workers);
    assert!(live_workers.load(Ordering::SeqCst) > 0);
    drop(h);

    let shutdown_deadline = Instant::now() + Duration::from_secs(1);
    while live_workers.load(Ordering::SeqCst) > 0 {
        assert!(
            Instant::now() < shutdown_deadline,
            "resolver worker threads did not exit cleanly after Enforcer drop"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn unblock_during_active_deferral_cancels_and_updates_hosts_immediately() {
    let gate = Gate::new();
    let _gate_guard = gate.guard();
    let lookup_gate = Arc::clone(&gate);
    let lookup: LookupFn = Arc::new(move |_| {
        lookup_gate.wait();
        vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, 42))]
    });

    let mut h = TestHarness::new(
        "unblock-during-deferral",
        lookup,
        2,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let original = b"127.0.0.1 localhost\n10.0.0.2 caf\xe9\n";
    fs::write(&h.hosts, original).unwrap();

    // First establish an existing blocked domain (wait for deferral to finish).
    let initial = plan_for(&["keep.example"], false);
    h.enforcer.apply(&initial);
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(2);
    while h.enforcer.dns_cut.deferred_hosts.is_some() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
        h.enforcer.apply(&initial);
    }
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);

    // Now start a new deferred batch with a fresh closed gate.
    let gate2 = Gate::new();
    let _gate2_guard = gate2.guard();
    let lookup_gate2 = Arc::clone(&gate2);
    h.enforcer.dns_cut.resolver = Resolver::new(
        Arc::new(move |_| {
            lookup_gate2.wait();
            vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, 43))]
        }),
        2,
        Duration::from_secs(5),
    );

    // Add a new domain: write is deferred while DNS is in-flight.
    h.enforcer
        .apply(&plan_for(&["keep.example", "new.example"], false));
    assert!(h.enforcer.dns_cut.deferred_hosts.is_some());
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);

    // Unblock `keep.example` while deferral is active: must cancel deferral
    // and strip/update `/etc/hosts` immediately on the same tick.
    h.enforcer.apply(&Plan::default());
    assert!(h.enforcer.dns_cut.deferred_hosts.is_none());
    assert_eq!(h.flushes.load(Ordering::SeqCst), 2);
    assert_eq!(fs::read(&h.hosts).unwrap(), original);

    gate2.release();
}

#[test]
fn block_start_with_doh_coalesces_to_single_write() {
    let gate = Gate::new();
    let _gate_guard = gate.guard();
    let lookup_gate = Arc::clone(&gate);
    let lookup: LookupFn = Arc::new(move |_| {
        lookup_gate.wait();
        vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, 55))]
    });

    let mut h = TestHarness::new(
        "coalesce-doh",
        lookup,
        RESOLVER_WORKERS,
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    fs::write(&h.hosts, "127.0.0.1 localhost\n").unwrap();

    let domains: Vec<String> = (0..150).map(|i| format!("s{i:03}.example")).collect();
    let mut plan = plan_with_domains(&domains);
    plan.block_doh = true;

    // Tick 1: both new domains and block_doh = true; write must be coalesced.
    h.enforcer.apply(&plan);
    assert!(h.enforcer.dns_cut.deferred_hosts.is_some());
    assert_eq!(h.flushes.load(Ordering::SeqCst), 0);

    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.enforcer.dns_cut.deferred_hosts.is_some() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
        h.enforcer.apply(&plan);
    }

    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);
    let text = h.hosts_text();
    assert!(text.contains("0.0.0.0 s000.example\n"));
    assert!(text.contains("0.0.0.0 s149.example\n"));
    assert!(text.contains("0.0.0.0 dns.google\n"));
}

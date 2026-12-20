use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::platform::{Options, Platform, System};
use crate::state::Plan;

use super::*;

struct FakeSystem {
    hosts: PathBuf,
    cuts: Arc<Mutex<Vec<Vec<IpAddr>>>>,
    flushes: Arc<AtomicUsize>,
    locks: Arc<AtomicUsize>,
    lock_result: Arc<Mutex<Result<(), String>>>,
}

impl System for FakeSystem {
    fn hosts_file(&self) -> Option<PathBuf> {
        Some(self.hosts.clone())
    }

    fn flush_dns(&self) {
        self.flushes.fetch_add(1, Ordering::SeqCst);
    }

    fn cut_connections(&self, ips: &[IpAddr]) {
        self.cuts.lock().unwrap().push(ips.to_vec());
    }

    fn can_lock_screen(&self) -> bool {
        true
    }

    fn lock_screen(&self) -> Result<(), String> {
        self.locks.fetch_add(1, Ordering::SeqCst);
        self.lock_result.lock().unwrap().clone()
    }
}

struct TestHarness {
    dir: PathBuf,
    hosts: PathBuf,
    cuts: Arc<Mutex<Vec<Vec<IpAddr>>>>,
    flushes: Arc<AtomicUsize>,
    locks: Arc<AtomicUsize>,
    lock_result: Arc<Mutex<Result<(), String>>>,
    enforcer: Enforcer,
}

impl TestHarness {
    fn new(
        name: &str,
        lookup: LookupFn,
        max_workers: usize,
        batch_deadline: Duration,
        hosts_defer_deadline: Duration,
    ) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "dw-enforcer-{name}-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hosts = dir.join("hosts");
        let cuts = Arc::new(Mutex::new(Vec::new()));
        let flushes = Arc::new(AtomicUsize::new(0));
        let locks = Arc::new(AtomicUsize::new(0));
        let lock_result = Arc::new(Mutex::new(Ok(())));
        let platform = Platform {
            os: "test",
            system: Box::new(FakeSystem {
                hosts: hosts.clone(),
                cuts: Arc::clone(&cuts),
                flushes: Arc::clone(&flushes),
                locks: Arc::clone(&locks),
                lock_result: Arc::clone(&lock_result),
            }),
            browsers: None,
            processes: None,
            net: None,
            admin: None,
        };
        let opts = Options {
            root: dir.clone(),
            state_dir: dir.join("state"),
            sandbox: true,
            force_net: false,
            filter_uid_min: 1000,
            filter_ports: (0, 0),
        };
        let resolver = Resolver::new(lookup, max_workers, batch_deadline);
        let enforcer = Enforcer::with_resolver(platform, &opts, resolver, hosts_defer_deadline);
        Self {
            dir,
            hosts,
            cuts,
            flushes,
            locks,
            lock_result,
            enforcer,
        }
    }

    /// Harness with an immediate no-op DNS lookup and zero deferral deadline,
    /// suitable for synchronous hosts-caching tests.
    fn immediate(name: &str) -> Self {
        Self::new(
            name,
            Arc::new(|_| vec![]),
            1,
            Duration::from_secs(1),
            Duration::ZERO,
        )
    }

    fn hosts_text(&self) -> String {
        fs::read_to_string(&self.hosts).unwrap_or_default()
    }

    fn all_cut_ips(&self) -> BTreeSet<IpAddr> {
        self.cuts
            .lock()
            .unwrap()
            .iter()
            .flat_map(|batch| batch.iter().copied())
            .collect()
    }
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn plan_with_domains(domains: &[String]) -> Plan {
    Plan {
        domains: domains.iter().cloned().collect(),
        priority: domains.to_vec(),
        ..Plan::default()
    }
}

fn plan_for(domains: &[&str], block_doh: bool) -> Plan {
    let priority: Vec<String> = domains.iter().map(|d| (*d).to_string()).collect();
    let set: BTreeSet<String> = priority.iter().cloned().collect();
    Plan {
        domains: set,
        priority,
        block_doh,
        ..Plan::default()
    }
}

#[test]
fn steady_state_skips_unchanged_hosts_reads() {
    let mut h = TestHarness::immediate("steady-state");
    fs::write(&h.hosts, "127.0.0.1 localhost\n").unwrap();

    let plan = plan_for(&["example.com"], true);
    h.enforcer.apply(&plan);
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);
    assert!(h.enforcer.cached_section.is_some());
    assert!(h.enforcer.last_hosts_stat.is_some());
    let written = h.hosts_text();
    assert!(written.contains("0.0.0.0 example.com\n"));
    assert!(written.contains("0.0.0.0 dns.google\n"));

    // On Unix, removing read permission leaves (len, mtime, ino) unchanged;
    // succeeding proves sync_hosts(false) skipped fs::read via the stat check.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&h.hosts, fs::Permissions::from_mode(0o000)).unwrap();
    }

    h.enforcer.last_hosts_check = Instant::now() - Duration::from_secs(10);
    h.enforcer.apply(&plan);
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);
    assert!(!h.enforcer.sync_hosts(false).unwrap());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&h.hosts, fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn external_edit_and_deletion_are_recovered() {
    let mut h = TestHarness::immediate("external-edit");
    fs::write(&h.hosts, "127.0.0.1 localhost\n").unwrap();

    let plan = plan_for(&["example.com"], false);
    h.enforcer.apply(&plan);
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);

    // Externally strip our section from the hosts file.
    fs::write(&h.hosts, "127.0.0.1 localhost\n10.0.0.1 nas\n").unwrap();
    h.enforcer.last_hosts_check = Instant::now() - Duration::from_secs(10);
    h.enforcer.apply(&plan);
    assert_eq!(h.flushes.load(Ordering::SeqCst), 2);
    let restored = h.hosts_text();
    assert!(restored.contains("10.0.0.1 nas\n"));
    assert!(restored.contains("0.0.0.0 example.com\n"));

    // Externally delete the hosts file; stat miss falls back to full sync.
    fs::remove_file(&h.hosts).unwrap();
    h.enforcer.last_hosts_check = Instant::now() - Duration::from_secs(10);
    h.enforcer.apply(&plan);
    assert_eq!(h.flushes.load(Ordering::SeqCst), 3);
    assert!(h.hosts_text().contains("0.0.0.0 example.com\n"));
}

#[test]
fn plan_change_rebuilds_cache_and_updates_hosts() {
    let mut h = TestHarness::immediate("plan-change");
    fs::write(&h.hosts, "127.0.0.1 localhost\n").unwrap();

    h.enforcer.apply(&plan_for(&["a.com"], false));
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);
    let content = h.hosts_text();
    assert!(content.contains("0.0.0.0 a.com\n"));
    assert!(!content.contains("0.0.0.0 dns.google\n"));

    h.enforcer.apply(&plan_for(&["b.com"], true));
    assert_eq!(h.flushes.load(Ordering::SeqCst), 2);
    let content = h.hosts_text();
    assert!(!content.contains("0.0.0.0 a.com\n"));
    assert!(content.contains("0.0.0.0 b.com\n"));
    assert!(content.contains("0.0.0.0 dns.google\n"));
}

#[test]
fn cleanup_clears_cache_and_strips_section() {
    let mut h = TestHarness::immediate("cleanup");
    let base = "127.0.0.1 localhost\n";
    fs::write(&h.hosts, base).unwrap();

    let plan = plan_for(&["example.com"], true);
    h.enforcer.apply(&plan);
    assert!(hosts::has_section(&h.hosts_text()));
    assert!(h.enforcer.cached_section.is_some());
    assert!(h.enforcer.last_hosts_stat.is_some());

    h.enforcer.cleanup().unwrap();
    assert!(h.enforcer.cached_section.is_none());
    assert!(h.enforcer.last_hosts_stat.is_none());
    assert_eq!(h.hosts_text(), base);

    // Re-applying the same plan after cleanup rebuilds and rewrites immediately.
    h.enforcer.apply(&plan);
    assert!(hosts::has_section(&h.hosts_text()));
}

#[test]
fn idle_plan_preserves_non_utf8_hosts_and_caches_stat() {
    let mut h = TestHarness::immediate("idle");
    let original = b"127.0.0.1 localhost\n10.0.0.2 caf\xe9 # Latin-1\n";
    fs::write(&h.hosts, original).unwrap();

    h.enforcer.apply(&Plan::default());
    assert_eq!(h.flushes.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&h.hosts).unwrap(), original);
    assert!(h.enforcer.last_hosts_stat.is_some());
    assert!(!h.enforcer.sync_hosts(false).unwrap());
}

/// Simple latch to hold mock DNS lookups until a test releases them.
struct Gate {
    open: Mutex<bool>,
    cvar: Condvar,
}

/// Releases a [`Gate`] on drop so panicking tests cannot leak blocked workers.
struct GateGuard(Arc<Gate>);

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(false),
            cvar: Condvar::new(),
        })
    }

    fn guard(self: &Arc<Self>) -> GateGuard {
        GateGuard(Arc::clone(self))
    }

    fn wait(&self) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        while !*open {
            open = self.cvar.wait(open).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn release(&self) {
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cvar.notify_all();
    }
}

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
        h.enforcer.deferred_hosts.is_some(),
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
        h.enforcer.deferred_hosts.is_some(),
        "in-flight batch should remain deferred while gate is closed"
    );
    assert_eq!(h.enforcer.resolver.spawned_workers, RESOLVER_WORKERS);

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
    while h.enforcer.deferred_hosts.is_some() {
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
        h.enforcer.deferred_hosts.is_some(),
        "hosts deferral should remain active while slow.example is in-flight"
    );

    // Release wave 2 and verify it is drained incrementally and flushes hosts.
    wave2_gate.release();
    let deadline = Instant::now() + Duration::from_secs(2);
    while h.enforcer.deferred_hosts.is_some() || !h.all_cut_ips().contains(&slow_ip) {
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
        assert!(h.enforcer.resolver.spawned_workers <= RESOLVER_WORKERS);
    }

    domains.push("latest.example".into());
    let final_plan = plan_with_domains(&domains);
    h.enforcer.apply(&final_plan);
    assert!(h.enforcer.resolver.spawned_workers <= RESOLVER_WORKERS);

    let latest_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 200));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !h.all_cut_ips().contains(&latest_ip) || h.enforcer.deferred_hosts.is_some() {
        assert!(Instant::now() < deadline, "latest batch did not finish");
        std::thread::sleep(Duration::from_millis(10));
        h.enforcer.apply(&final_plan);
    }

    assert!(h.hosts_text().contains("0.0.0.0 latest.example"));
    assert!(h.enforcer.resolver.spawned_workers <= RESOLVER_WORKERS);

    let live_workers = Arc::clone(&h.enforcer.resolver.live_workers);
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

struct CountingStore(Arc<AtomicUsize>);

impl crate::browser::PolicyStore for CountingStore {
    fn apply(&self, _domains: &[String], _allowed: Option<&[String]>) -> std::io::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn toggling_doh_with_unchanged_priority_skips_browser_policies() {
    let root = std::env::temp_dir().join(format!("dw-enforcer-doh-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("etc")).unwrap();
    fs::create_dir_all(root.join("state")).unwrap();

    let opts = Options {
        root: root.clone(),
        state_dir: root.join("state"),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let mut plat = crate::platform::unsupported(&opts);
    plat.browsers = Some(crate::browser::Layout {
        chromium: &[],
        chromium_store: Some(Box::new(CountingStore(Arc::clone(&calls)))),
        firefox: None,
    });
    let resolver = Resolver::new(Arc::new(|_| vec![]), 1, Duration::from_secs(1));
    let mut enforcer = Enforcer::with_resolver(plat, &opts, resolver, Duration::ZERO);

    let mut plan = plan_for(&["blocked.invalid"], false);
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let hosts_before = fs::read_to_string(root.join("etc/hosts")).unwrap();
    assert!(hosts_before.contains("blocked.invalid"));
    assert!(!hosts_before.contains(DOH_HOSTS[0]));

    // Toggle block_doh on without changing priority: hosts updates, browser policies do not.
    plan.block_doh = true;
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let hosts_doh = fs::read_to_string(root.join("etc/hosts")).unwrap();
    assert!(hosts_doh.contains(DOH_HOSTS[0]));

    // Toggle block_doh off without changing priority: still no browser policy write.
    plan.block_doh = false;
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let hosts_off = fs::read_to_string(root.join("etc/hosts")).unwrap();
    assert!(!hosts_off.contains(DOH_HOSTS[0]));

    // Changing priority triggers a browser policy update.
    plan.domains.insert("second.invalid".to_string());
    plan.priority.push("second.invalid".to_string());
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn freeze_lock_errors_surface_on_transitions_and_clear_on_recovery() {
    let mut h = TestHarness::immediate("lock-errors");
    let frozen = Plan {
        frozen: true,
        ..Plan::default()
    };

    // First failure records the error and emits once.
    *h.lock_result.lock().unwrap() = Err("no locker".into());
    h.enforcer.apply(&frozen);
    assert_eq!(h.locks.load(Ordering::SeqCst), 1);
    assert_eq!(h.enforcer.last_lock_error.as_deref(), Some("no locker"));

    // Repeating the same error suppresses duplicate log output.
    assert_eq!(h.enforcer.record_lock_result(Err("no locker".into())), None);
    // A different error message surfaces on transition.
    assert_eq!(
        h.enforcer.record_lock_result(Err("loginctl failed".into())),
        Some("loginctl failed")
    );
    assert_eq!(
        h.enforcer.last_lock_error.as_deref(),
        Some("loginctl failed")
    );

    // Retry after 2s with recovery clears last_lock_error.
    *h.lock_result.lock().unwrap() = Ok(());
    h.enforcer.last_lock = Some(Instant::now() - Duration::from_secs(3));
    h.enforcer.apply(&frozen);
    assert_eq!(h.locks.load(Ordering::SeqCst), 2);
    assert_eq!(h.enforcer.last_lock_error, None);

    // Failing again after recovery emits again.
    assert_eq!(
        h.enforcer.record_lock_result(Err("no locker".into())),
        Some("no locker")
    );

    // Thawing resets last_lock and last_lock_error so a new freeze locks immediately.
    h.enforcer.apply(&Plan::default());
    assert!(h.enforcer.last_lock.is_none());
    assert!(h.enforcer.last_lock_error.is_none());

    *h.lock_result.lock().unwrap() = Err("still broken".into());
    h.enforcer.apply(&frozen);
    assert_eq!(h.locks.load(Ordering::SeqCst), 3);
    assert_eq!(h.enforcer.last_lock_error.as_deref(), Some("still broken"));
}

struct FlakyStore {
    calls: Arc<AtomicUsize>,
    fail_remaining: Arc<AtomicUsize>,
}

impl crate::browser::PolicyStore for FlakyStore {
    fn apply(&self, _domains: &[String], _allowed: Option<&[String]>) -> std::io::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let prev = self
            .fail_remaining
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        if prev.is_ok() {
            return Err(std::io::Error::other("injected policy I/O error"));
        }
        Ok(())
    }
}

const ENFORCER_TEST_CHROMIUM: &[crate::browser::ChromiumFlavor] =
    &[crate::browser::ChromiumFlavor {
        dir: "/etc/opt/chrome/policies/managed",
        markers: &[],
    }];

#[test]
fn browser_policies_retry_after_error_and_recover_external_edits() {
    let root = std::env::temp_dir().join(format!(
        "dw-enforcer-policies-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("etc")).unwrap();
    fs::create_dir_all(root.join("state")).unwrap();

    let opts = Options {
        root: root.clone(),
        state_dir: root.join("state"),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let fail_remaining = Arc::new(AtomicUsize::new(1));
    let mut plat = crate::platform::unsupported(&opts);
    plat.browsers = Some(crate::browser::Layout {
        chromium: ENFORCER_TEST_CHROMIUM,
        chromium_store: Some(Box::new(FlakyStore {
            calls: Arc::clone(&calls),
            fail_remaining: Arc::clone(&fail_remaining),
        })),
        firefox: Some(("/etc/firefox/policies/policies.json", &[])),
    });
    let resolver = Resolver::new(Arc::new(|_| vec![]), 1, Duration::from_secs(1));
    let mut enforcer = Enforcer::with_resolver(plat, &opts, resolver, Duration::ZERO);

    let chrome_file = root
        .join("etc/opt/chrome/policies/managed")
        .join(crate::browser::POLICY_FILE);
    let firefox_file = root.join("etc/firefox/policies/policies.json");

    let plan = plan_for(&["example.com"], false);

    // Tick 1: PolicyStore fails, marking policies_dirty while Chromium & Firefox still write.
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(enforcer.policies_dirty);
    assert!(
        fs::read_to_string(&chrome_file)
            .unwrap()
            .contains("example.com")
    );
    assert!(
        fs::read_to_string(&firefox_file)
            .unwrap()
            .contains("example.com")
    );

    // Tick 2: Same plan, before 5s interval — retries automatically because policies_dirty is set.
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(!enforcer.policies_dirty);

    // Tick 3: Steady state within 5s interval — does not invoke Policies::apply.
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Externally edit both Chromium and Firefox policy files, then trigger the 5s periodic check.
    fs::write(&chrome_file, r#"{"URLBlocklist": []}"#).unwrap();
    fs::write(&firefox_file, r#"{"policies": {}}"#).unwrap();
    enforcer.last_policies_check = Instant::now() - Duration::from_secs(6);
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert!(
        fs::read_to_string(&chrome_file)
            .unwrap()
            .contains("example.com")
    );
    assert!(
        fs::read_to_string(&firefox_file)
            .unwrap()
            .contains("example.com")
    );

    // Externally delete Chromium policy file and verify next periodic check restores it.
    fs::remove_file(&chrome_file).unwrap();
    enforcer.last_policies_check = Instant::now() - Duration::from_secs(6);
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert!(
        fs::read_to_string(&chrome_file)
            .unwrap()
            .contains("example.com")
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn capabilities_distinguish_network_chromium_and_firefox_coverage() {
    use crate::browser::{Layout, PolicyStore};
    use deepwork_core::protocol::WebsiteAllowlistCoverage;

    struct DummyStore;
    impl PolicyStore for DummyStore {
        fn apply(&self, _domains: &[String], _allowed: Option<&[String]>) -> std::io::Result<()> {
            Ok(())
        }
    }

    let make_enforcer = |os: &'static str, browsers: Option<Layout>| {
        let dir = std::env::temp_dir().join(format!("dw-caps-{os}-{}", std::process::id()));
        let platform = Platform {
            os,
            system: Box::new(FakeSystem {
                hosts: dir.join("hosts"),
                cuts: Arc::new(Mutex::new(Vec::new())),
                flushes: Arc::new(AtomicUsize::new(0)),
                locks: Arc::new(AtomicUsize::new(0)),
                lock_result: Arc::new(Mutex::new(Ok(()))),
            }),
            browsers,
            processes: None,
            net: None,
            admin: None,
        };
        let opts = Options {
            root: dir.clone(),
            state_dir: dir.join("state"),
            sandbox: true,
            force_net: false,
            filter_uid_min: 1000,
            filter_ports: (0, 0),
        };
        Enforcer::new(platform, &opts)
    };

    // macOS-style layout: Firefox only, no Chromium, no network filter.
    let mac = make_enforcer(
        "macOS",
        Some(Layout {
            chromium: &[],
            chromium_store: None,
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        }),
    );
    let mac_caps = mac.capabilities();
    assert!(mac_caps.browser_policies);
    assert!(!mac_caps.chromium_policies);
    assert!(mac_caps.firefox_policies);
    assert!(mac_caps.website_allowlist);
    assert!(!mac_caps.website_allowlist_network);
    assert!(!mac_caps.https_filter);
    assert_eq!(
        mac_caps.website_allowlist_coverage(),
        WebsiteAllowlistCoverage::BrowserOnly
    );

    // Windows-style layout: Chromium PolicyStore + Firefox, no network filter.
    let win = make_enforcer(
        "Windows",
        Some(Layout {
            chromium: &[],
            chromium_store: Some(Box::new(DummyStore)),
            firefox: Some(("/etc/firefox/policies/policies.json", &[])),
        }),
    );
    let win_caps = win.capabilities();
    assert!(win_caps.browser_policies);
    assert!(win_caps.chromium_policies);
    assert!(win_caps.firefox_policies);
    assert!(win_caps.website_allowlist);
    assert!(!win_caps.website_allowlist_network);
    assert_eq!(
        win_caps.website_allowlist_coverage(),
        WebsiteAllowlistCoverage::BrowserOnly
    );
}

#[test]
fn non_utf8_hosts_preserved_across_block_doh_toggle_and_unblock() {
    let mut h = TestHarness::immediate("non-utf8-roundtrip");
    let original = b"127.0.0.1 localhost\n10.0.0.2 caf\xe9 # Latin-1 \xff\n";
    fs::write(&h.hosts, original).unwrap();

    // Block a domain without DoH.
    h.enforcer.apply(&plan_for(&["example.com"], false));
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);
    let blocked = fs::read(&h.hosts).unwrap();
    assert!(blocked.starts_with(original));
    assert!(hosts::has_section_bytes(&blocked));

    // Toggle DoH on immediately on tick 1 without new deferred domains.
    h.enforcer.apply(&plan_for(&["example.com"], true));
    assert_eq!(h.flushes.load(Ordering::SeqCst), 2);
    let with_doh = fs::read(&h.hosts).unwrap();
    assert!(with_doh.starts_with(original));
    assert!(
        with_doh
            .windows(b"0.0.0.0 dns.google\n".len())
            .any(|w| w == b"0.0.0.0 dns.google\n")
    );

    // Unblock everything and confirm every non-managed byte is intact.
    h.enforcer.apply(&Plan::default());
    assert_eq!(h.flushes.load(Ordering::SeqCst), 3);
    assert_eq!(fs::read(&h.hosts).unwrap(), original);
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
    while h.enforcer.deferred_hosts.is_some() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
        h.enforcer.apply(&initial);
    }
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);

    // Now start a new deferred batch with a fresh closed gate.
    let gate2 = Gate::new();
    let _gate2_guard = gate2.guard();
    let lookup_gate2 = Arc::clone(&gate2);
    h.enforcer.resolver = Resolver::new(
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
    assert!(h.enforcer.deferred_hosts.is_some());
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);

    // Unblock `keep.example` while deferral is active: must cancel deferral
    // and strip/update `/etc/hosts` immediately on the same tick.
    h.enforcer.apply(&Plan::default());
    assert!(h.enforcer.deferred_hosts.is_none());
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
    assert!(h.enforcer.deferred_hosts.is_some());
    assert_eq!(h.flushes.load(Ordering::SeqCst), 0);

    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.enforcer.deferred_hosts.is_some() {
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

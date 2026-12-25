use std::fs;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::state::Plan;

use super::super::*;
use super::web_rules::RecordingNet;
use super::{TestHarness, plan_for};

#[test]
fn steady_state_skips_unchanged_hosts_reads() {
    let mut h = TestHarness::immediate("steady-state");
    fs::write(&h.hosts, "127.0.0.1 localhost\n").unwrap();

    let plan = plan_for(&["example.com"], true);
    h.enforcer.apply(&plan);
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);
    assert!(h.enforcer.hosts.cached_section.is_some());
    assert!(h.enforcer.hosts.last_hosts_stat.is_some());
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

    h.enforcer.hosts.last_hosts_check = Instant::now() - Duration::from_secs(10);
    h.enforcer.apply(&plan);
    assert_eq!(h.flushes.load(Ordering::SeqCst), 1);
    assert!(!h.enforcer.hosts.sync_hosts(false).unwrap());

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
    h.enforcer.hosts.last_hosts_check = Instant::now() - Duration::from_secs(10);
    h.enforcer.apply(&plan);
    assert_eq!(h.flushes.load(Ordering::SeqCst), 2);
    let restored = h.hosts_text();
    assert!(restored.contains("10.0.0.1 nas\n"));
    assert!(restored.contains("0.0.0.0 example.com\n"));

    // Externally delete the hosts file; stat miss falls back to full sync.
    fs::remove_file(&h.hosts).unwrap();
    h.enforcer.hosts.last_hosts_check = Instant::now() - Duration::from_secs(10);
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
    assert!(h.enforcer.hosts.cached_section.is_some());
    assert!(h.enforcer.hosts.last_hosts_stat.is_some());

    h.enforcer.cleanup().unwrap();
    assert!(h.enforcer.hosts.cached_section.is_none());
    assert!(h.enforcer.hosts.last_hosts_stat.is_none());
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
    assert!(h.enforcer.hosts.last_hosts_stat.is_some());
    assert!(!h.enforcer.hosts.sync_hosts(false).unwrap());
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
fn names_in_the_hosts_file_are_hidden_from_other_lookups() {
    let mut h = TestHarness::immediate("hidden-names");
    fs::write(&h.hosts, "127.0.0.1 localhost\n").unwrap();
    let net = RecordingNet::default();
    let hidden = Arc::clone(&net.hidden);
    h.enforcer.platform.net = Some(Box::new(net));
    let last = || hidden.lock().unwrap().last().cloned().unwrap();
    let plan = plan_for(&["b.example", "a.example"], true);

    h.enforcer.apply(&plan);
    let names = last();
    let at = |name: &str| names.iter().position(|n| n == name).unwrap();
    assert!(at("dns.google") < at("b.example"));
    assert!(at("m.b.example") < at("www.a.example"), "{names:?}");
    let hosts = h.hosts_text();
    for name in &names {
        assert!(hosts.contains(&format!("0.0.0.0 {name}\n")), "{name}");
    }
    let calls = hidden.lock().unwrap().len();
    h.enforcer.apply(&plan);
    assert_eq!(hidden.lock().unwrap().len(), calls, "nothing changed");

    h.enforcer.apply(&plan_for(&[], false));
    assert_eq!(last(), [""; 0]);
}

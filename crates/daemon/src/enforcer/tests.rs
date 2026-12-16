use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::platform::System;

struct MockSystem {
    hosts: PathBuf,
    flushes: Arc<AtomicUsize>,
}

impl System for MockSystem {
    fn hosts_file(&self) -> Option<PathBuf> {
        Some(self.hosts.clone())
    }

    fn flush_dns(&self) {
        self.flushes.fetch_add(1, Ordering::Relaxed);
    }
}

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dw-enforcer-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_enforcer(dir: &Path) -> (Enforcer, PathBuf, Arc<AtomicUsize>) {
    let hosts = dir.join("hosts");
    let flushes = Arc::new(AtomicUsize::new(0));
    let platform = Platform {
        os: "test",
        system: Box::new(MockSystem {
            hosts: hosts.clone(),
            flushes: Arc::clone(&flushes),
        }),
        browsers: None,
        processes: None,
        net: None,
        admin: None,
    };
    let opts = Options {
        root: dir.to_path_buf(),
        state_dir: dir.to_path_buf(),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    };
    (Enforcer::new(platform, &opts), hosts, flushes)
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
    let dir = test_dir("steady-state");
    let (mut enforcer, hosts, flushes) = test_enforcer(&dir);
    fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();

    let plan = plan_for(&["example.com"], true);
    enforcer.apply(&plan);
    assert_eq!(flushes.load(Ordering::Relaxed), 1);
    assert!(enforcer.cached_section.is_some());
    assert!(enforcer.last_hosts_stat.is_some());
    let written = fs::read_to_string(&hosts).unwrap();
    assert!(written.contains("0.0.0.0 example.com\n"));
    assert!(written.contains("0.0.0.0 dns.google\n"));

    // On Unix, removing read permission leaves (len, mtime, ino) unchanged;
    // succeeding proves sync_hosts(false) skipped fs::read via the stat check.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hosts, fs::Permissions::from_mode(0o000)).unwrap();
    }

    enforcer.last_hosts_check = Instant::now() - Duration::from_secs(10);
    enforcer.apply(&plan);
    assert_eq!(flushes.load(Ordering::Relaxed), 1);
    assert!(!enforcer.sync_hosts(false).unwrap());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hosts, fs::Permissions::from_mode(0o644)).unwrap();
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn external_edit_and_deletion_are_recovered() {
    let dir = test_dir("external-edit");
    let (mut enforcer, hosts, flushes) = test_enforcer(&dir);
    fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();

    let plan = plan_for(&["example.com"], false);
    enforcer.apply(&plan);
    assert_eq!(flushes.load(Ordering::Relaxed), 1);

    // Externally strip our section from the hosts file.
    fs::write(&hosts, "127.0.0.1 localhost\n10.0.0.1 nas\n").unwrap();
    enforcer.last_hosts_check = Instant::now() - Duration::from_secs(10);
    enforcer.apply(&plan);
    assert_eq!(flushes.load(Ordering::Relaxed), 2);
    let restored = fs::read_to_string(&hosts).unwrap();
    assert!(restored.contains("10.0.0.1 nas\n"));
    assert!(restored.contains("0.0.0.0 example.com\n"));

    // Externally delete the hosts file; stat miss falls back to full sync.
    fs::remove_file(&hosts).unwrap();
    enforcer.last_hosts_check = Instant::now() - Duration::from_secs(10);
    enforcer.apply(&plan);
    assert_eq!(flushes.load(Ordering::Relaxed), 3);
    assert!(
        fs::read_to_string(&hosts)
            .unwrap()
            .contains("0.0.0.0 example.com\n")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn plan_change_rebuilds_cache_and_updates_hosts() {
    let dir = test_dir("plan-change");
    let (mut enforcer, hosts, flushes) = test_enforcer(&dir);
    fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();

    enforcer.apply(&plan_for(&["a.com"], false));
    assert_eq!(flushes.load(Ordering::Relaxed), 1);
    let content = fs::read_to_string(&hosts).unwrap();
    assert!(content.contains("0.0.0.0 a.com\n"));
    assert!(!content.contains("0.0.0.0 dns.google\n"));

    enforcer.apply(&plan_for(&["b.com"], true));
    assert_eq!(flushes.load(Ordering::Relaxed), 2);
    let content = fs::read_to_string(&hosts).unwrap();
    assert!(!content.contains("0.0.0.0 a.com\n"));
    assert!(content.contains("0.0.0.0 b.com\n"));
    assert!(content.contains("0.0.0.0 dns.google\n"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cleanup_clears_cache_and_strips_section() {
    let dir = test_dir("cleanup");
    let (mut enforcer, hosts, _flushes) = test_enforcer(&dir);
    let base = "127.0.0.1 localhost\n";
    fs::write(&hosts, base).unwrap();

    let plan = plan_for(&["example.com"], true);
    enforcer.apply(&plan);
    assert!(hosts::has_section(&fs::read_to_string(&hosts).unwrap()));
    assert!(enforcer.cached_section.is_some());
    assert!(enforcer.last_hosts_stat.is_some());

    enforcer.cleanup().unwrap();
    assert!(enforcer.cached_section.is_none());
    assert!(enforcer.last_hosts_stat.is_none());
    assert_eq!(fs::read_to_string(&hosts).unwrap(), base);

    // Re-applying the same plan after cleanup rebuilds and rewrites immediately.
    enforcer.apply(&plan);
    assert!(hosts::has_section(&fs::read_to_string(&hosts).unwrap()));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn idle_plan_preserves_non_utf8_hosts_and_caches_stat() {
    let dir = test_dir("idle");
    let (mut enforcer, hosts, flushes) = test_enforcer(&dir);
    let original = b"127.0.0.1 localhost\n10.0.0.2 caf\xe9 # Latin-1\n";
    fs::write(&hosts, original).unwrap();

    enforcer.apply(&Plan::default());
    assert_eq!(flushes.load(Ordering::Relaxed), 0);
    assert_eq!(fs::read(&hosts).unwrap(), original);
    assert!(enforcer.last_hosts_stat.is_some());
    assert!(!enforcer.sync_hosts(false).unwrap());

    let _ = fs::remove_dir_all(&dir);
}

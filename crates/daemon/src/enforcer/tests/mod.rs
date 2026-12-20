use std::collections::BTreeSet;
use std::fs;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::platform::{Options, Platform, System};
use crate::state::Plan;

use super::*;

mod capabilities;
mod freeze;
mod hosts_sync;
mod policies;
mod resolver;
mod web_rules;

pub(super) struct FakeSystem {
    pub(super) hosts: PathBuf,
    pub(super) cuts: Arc<Mutex<Vec<Vec<IpAddr>>>>,
    pub(super) flushes: Arc<AtomicUsize>,
    pub(super) locks: Arc<AtomicUsize>,
    pub(super) lock_result: Arc<Mutex<Result<(), String>>>,
}

impl Default for FakeSystem {
    fn default() -> Self {
        Self {
            hosts: PathBuf::new(),
            cuts: Arc::new(Mutex::new(Vec::new())),
            flushes: Arc::new(AtomicUsize::new(0)),
            locks: Arc::new(AtomicUsize::new(0)),
            lock_result: Arc::new(Mutex::new(Ok(()))),
        }
    }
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

pub(super) struct TestHarness {
    pub(super) dir: PathBuf,
    pub(super) hosts: PathBuf,
    pub(super) cuts: Arc<Mutex<Vec<Vec<IpAddr>>>>,
    pub(super) flushes: Arc<AtomicUsize>,
    pub(super) locks: Arc<AtomicUsize>,
    pub(super) lock_result: Arc<Mutex<Result<(), String>>>,
    pub(super) enforcer: Enforcer,
}

impl TestHarness {
    pub(super) fn new(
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
        let fake = FakeSystem {
            hosts: hosts.clone(),
            ..Default::default()
        };
        let cuts = Arc::clone(&fake.cuts);
        let flushes = Arc::clone(&fake.flushes);
        let locks = Arc::clone(&fake.locks);
        let lock_result = Arc::clone(&fake.lock_result);
        let platform = Platform {
            os: "test",
            system: Box::new(fake),
            browsers: None,
            processes: None,
            windows: None,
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
    pub(super) fn immediate(name: &str) -> Self {
        Self::new(
            name,
            Arc::new(|_| vec![]),
            1,
            Duration::from_secs(1),
            Duration::ZERO,
        )
    }

    pub(super) fn hosts_text(&self) -> String {
        fs::read_to_string(&self.hosts).unwrap_or_default()
    }

    pub(super) fn all_cut_ips(&self) -> BTreeSet<IpAddr> {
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

pub(super) fn plan_with_domains(domains: &[String]) -> Plan {
    Plan {
        domains: domains.iter().cloned().collect(),
        priority: domains.to_vec(),
        ..Plan::default()
    }
}

pub(super) fn plan_for(domains: &[&str], block_doh: bool) -> Plan {
    let priority: Vec<String> = domains.iter().map(|d| (*d).to_string()).collect();
    let set: BTreeSet<String> = priority.iter().cloned().collect();
    Plan {
        domains: set,
        priority,
        block_doh,
        ..Plan::default()
    }
}

/// Simple latch to hold mock DNS lookups until a test releases them.
pub(super) struct Gate {
    open: Mutex<bool>,
    cvar: Condvar,
}

/// Releases a [`Gate`] on drop so panicking tests cannot leak blocked workers.
pub(super) struct GateGuard(Arc<Gate>);

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl Gate {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(false),
            cvar: Condvar::new(),
        })
    }

    pub(super) fn guard(self: &Arc<Self>) -> GateGuard {
        GateGuard(Arc::clone(self))
    }

    pub(super) fn wait(&self) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        while !*open {
            open = self.cvar.wait(open).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(super) fn release(&self) {
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cvar.notify_all();
    }
}

#[derive(Default)]
pub(super) struct CountingStore(pub(super) Arc<AtomicUsize>);

impl crate::browser::PolicyStore for CountingStore {
    fn apply(
        &self,
        _domains: &[String],
        _allowed: Option<&[String]>,
        _exceptions: &[String],
    ) -> std::io::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct FlakyStore {
    pub(super) calls: Arc<AtomicUsize>,
    pub(super) fail_remaining: Arc<AtomicUsize>,
}

impl crate::browser::PolicyStore for FlakyStore {
    fn apply(
        &self,
        _domains: &[String],
        _allowed: Option<&[String]>,
        _exceptions: &[String],
    ) -> std::io::Result<()> {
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

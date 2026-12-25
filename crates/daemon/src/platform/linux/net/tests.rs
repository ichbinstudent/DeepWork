use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::netfilter;
use super::*;
use crate::platform::Options;

struct MockFirewallState {
    live_json: Mutex<Option<String>>,
    names: Mutex<Option<Vec<String>>>,
    hides: AtomicUsize,
    applies: AtomicUsize,
    removes: AtomicUsize,
}

struct MockFirewall(Arc<MockFirewallState>);

impl MockFirewall {
    fn new() -> (Self, Arc<MockFirewallState>) {
        let state = Arc::new(MockFirewallState {
            live_json: Mutex::new(None),
            names: Mutex::new(None),
            hides: AtomicUsize::new(0),
            applies: AtomicUsize::new(0),
            removes: AtomicUsize::new(0),
        });
        (Self(Arc::clone(&state)), state)
    }
}

impl Firewall for MockFirewall {
    fn matches(&self, cfg: &netfilter::Config, want: NetWant) -> bool {
        match self.0.live_json.lock().unwrap().as_deref() {
            Some(json) => netfilter::matches_json(json, cfg, want),
            None => !want.any(),
        }
    }

    fn apply(&self, cfg: &netfilter::Config, want: NetWant) -> Result<(), String> {
        self.0.applies.fetch_add(1, Ordering::SeqCst);
        let mut live = self.0.live_json.lock().unwrap();
        if want.any() {
            *live = Some(netfilter::tests::mock_nft_json(cfg, want).to_string());
        } else {
            *live = None;
        }
        Ok(())
    }

    fn remove(&self) {
        self.0.removes.fetch_add(1, Ordering::SeqCst);
        *self.0.live_json.lock().unwrap() = None;
    }

    fn hides_names(&self) -> bool {
        self.0.names.lock().unwrap().is_some()
    }

    fn hide_names(&self, names: &[String], uid_min: u32) -> Result<(), String> {
        assert_eq!(uid_min, test_opts().filter_uid_min);
        self.0.hides.fetch_add(1, Ordering::SeqCst);
        *self.0.names.lock().unwrap() = (!names.is_empty()).then(|| names.to_vec());
        Ok(())
    }
}

fn test_opts() -> Options {
    Options {
        root: "/".into(),
        state_dir: "/tmp".into(),
        sandbox: true,
        force_net: false,
        filter_uid_min: 1000,
        filter_ports: (0, 0),
    }
}

#[test]
fn startup_defers_firewall_cleanup_to_first_apply() {
    let (fw, state) = MockFirewall::new();
    // Simulate a leftover table from a previous daemon instance.
    *state.live_json.lock().unwrap() =
        Some(r#"{"nftables": [{"table": {"family": "inet", "name": "deepwork"}}]}"#.into());

    let mut net = LinuxNet::with_firewall(&test_opts(), Box::new(fw));
    // Constructing LinuxNet must not eagerly delete `inet deepwork`.
    assert_eq!(state.removes.load(Ordering::SeqCst), 0);
    assert_eq!(state.applies.load(Ordering::SeqCst), 0);
    assert!(state.live_json.lock().unwrap().is_some());

    // First apply with an idle plan removes the leftover table.
    net.apply(NetWant::default());
    net.wait_idle();
    assert_eq!(state.applies.load(Ordering::SeqCst), 1);
    assert!(state.live_json.lock().unwrap().is_none());

    // Subsequent idle applies are no-ops.
    net.apply(NetWant::default());
    net.wait_idle();
    assert_eq!(state.applies.load(Ordering::SeqCst), 1);
}

#[test]
fn apply_detects_flushed_or_altered_chains_and_reapplies_ruleset() {
    let (fw, state) = MockFirewall::new();
    let mut net = LinuxNet::with_firewall(&test_opts(), Box::new(fw));
    net.start_proxy();
    assert!(net.proxy.is_some(), "loopback proxy should start in test");
    let tls_port = net.proxy.as_ref().unwrap().ports().v4.0;

    let want = NetWant {
        doh: true,
        filter: true,
        tunnels: true,
    };

    // Initial apply installs the full ruleset.
    net.apply(want);
    net.wait_idle();
    assert_eq!(state.applies.load(Ordering::SeqCst), 1);

    // Recheck after >10s with intact ruleset does not reapply.
    net.last_check = Instant::now() - Duration::from_secs(11);
    net.apply(want);
    net.wait_idle();
    assert_eq!(state.applies.load(Ordering::SeqCst), 1);

    // Flush `guard` chain while keeping `table inet deepwork` and `chain guard`.
    {
        let mut live = state.live_json.lock().unwrap();
        let mut v: serde_json::Value = serde_json::from_str(live.as_deref().unwrap()).unwrap();
        v["nftables"]
            .as_array_mut()
            .unwrap()
            .retain(|e| e.pointer("/rule/chain").and_then(|c| c.as_str()) != Some("guard"));
        *live = Some(v.to_string());
    }
    net.last_check = Instant::now() - Duration::from_secs(11);
    net.apply(want);
    net.wait_idle();
    assert_eq!(
        state.applies.load(Ordering::SeqCst),
        2,
        "flushed guard chain must trigger atomic reapply"
    );

    // Alter redirect port inside `web_redirect` while keeping `table inet deepwork`.
    {
        let mut live = state.live_json.lock().unwrap();
        let mutated = live
            .as_deref()
            .unwrap()
            .replace(&tls_port.to_string(), "65432");
        *live = Some(mutated);
    }
    net.last_check = Instant::now() - Duration::from_secs(11);
    net.apply(want);
    net.wait_idle();
    assert_eq!(
        state.applies.load(Ordering::SeqCst),
        3,
        "altered web_redirect port must trigger atomic reapply"
    );
}

struct BlockingFirewallState {
    gate: (Mutex<bool>, Condvar),
    entered: (Mutex<bool>, Condvar),
    applied: Mutex<Vec<NetWant>>,
    removes: AtomicUsize,
    fail_with: Mutex<Option<String>>,
}

struct BlockingFirewall(Arc<BlockingFirewallState>);

impl BlockingFirewall {
    fn new() -> (Self, Arc<BlockingFirewallState>) {
        let state = Arc::new(BlockingFirewallState {
            gate: (Mutex::new(false), Condvar::new()),
            entered: (Mutex::new(false), Condvar::new()),
            applied: Mutex::new(Vec::new()),
            removes: AtomicUsize::new(0),
            fail_with: Mutex::new(None),
        });
        (Self(Arc::clone(&state)), state)
    }

    fn wait_gate(&self) {
        {
            let mut e = self.0.entered.0.lock().unwrap();
            *e = true;
            self.0.entered.1.notify_all();
        }
        let mut open = self.0.gate.0.lock().unwrap();
        while !*open {
            open = self.0.gate.1.wait(open).unwrap();
        }
    }
}

impl Firewall for BlockingFirewall {
    fn matches(&self, _cfg: &netfilter::Config, _want: NetWant) -> bool {
        self.wait_gate();
        true
    }

    fn apply(&self, _cfg: &netfilter::Config, want: NetWant) -> Result<(), String> {
        self.wait_gate();
        self.0.applied.lock().unwrap().push(want);
        if let Some(err) = self.0.fail_with.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(())
    }

    fn remove(&self) {
        self.0.removes.fetch_add(1, Ordering::SeqCst);
    }

    fn hides_names(&self) -> bool {
        true
    }

    fn hide_names(&self, _names: &[String], _uid_min: u32) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn apply_is_non_blocking_coalesces_transitions_and_publishes_status() {
    let (fw, state) = BlockingFirewall::new();
    let mut net = LinuxNet::with_firewall(&test_opts(), Box::new(fw));
    let live = Arc::clone(&net.live_workers);
    assert_eq!(live.load(Ordering::SeqCst), 1);

    let first = NetWant {
        doh: true,
        filter: false,
        tunnels: false,
    };
    let start = Instant::now();
    net.apply(first);
    assert!(
        start.elapsed() < Duration::from_millis(50),
        "LinuxNet::apply must return immediately"
    );

    // Wait until worker is blocked inside firewall.apply(first).
    {
        let mut e = state.entered.0.lock().unwrap();
        while !*e {
            e = state.entered.1.wait(e).unwrap();
        }
    }

    // Status remains non-blocking while worker is blocked.
    let status_start = Instant::now();
    let mid_status = net.status();
    assert!(status_start.elapsed() < Duration::from_millis(50));
    assert!(!mid_status.doh_blocked);

    // Fire rapid state transitions; intermediate states must coalesce to the latest.
    let middle = NetWant {
        doh: true,
        filter: true,
        tunnels: false,
    };
    let final_want = NetWant {
        doh: false,
        filter: false,
        tunnels: true,
    };
    let rapid_start = Instant::now();
    net.apply(middle);
    net.apply(NetWant {
        doh: true,
        filter: true,
        tunnels: true,
    });
    net.apply(final_want);
    assert!(
        rapid_start.elapsed() < Duration::from_millis(50),
        "rapid coalesced applies must not block"
    );

    // Release gate and wait for worker to finish.
    {
        let mut open = state.gate.0.lock().unwrap();
        *open = true;
        state.gate.1.notify_all();
    }
    net.wait_idle();

    let history = state.applied.lock().unwrap().clone();
    assert_eq!(
        history,
        vec![first, final_want],
        "intermediate transitions should coalesce to latest NetWant"
    );
    let status = net.status();
    assert!(!status.doh_blocked);
    assert!(status.tunnels_blocked);
    assert!(status.error.is_none());

    // Timeout / error is surfaced via firewall_error snapshot.
    *state.fail_with.lock().unwrap() = Some("nft timed out after 5s".into());
    net.apply(first);
    net.wait_idle();
    let err_status = net.status();
    assert!(
        err_status
            .error
            .as_deref()
            .is_some_and(|e| e.contains("nft timed out")),
        "expected timeout error in status, got {:?}",
        err_status.error
    );

    // Cleanup runs synchronously and clears state.
    net.cleanup();
    assert_eq!(state.removes.load(Ordering::SeqCst), 1);
    assert!(net.status().error.is_none());

    // Dropping LinuxNet stops and joins its worker thread cleanly.
    drop(net);
    assert_eq!(live.load(Ordering::SeqCst), 0);
}

#[test]
fn hidden_names_come_back_when_somebody_removed_the_rules() {
    let (fw, state) = MockFirewall::new();
    let mut net = LinuxNet::with_firewall(&test_opts(), Box::new(fw));
    let idle = NetWant::default();
    let hides = || state.hides.load(Ordering::SeqCst);
    let live = || state.names.lock().unwrap().clone();
    let check = |net: &mut LinuxNet| {
        net.last_names_check = Instant::now() - RECHECK - Duration::from_secs(1);
        net.apply(idle);
        net.wait_idle();
    };

    // Works without any other protection being on.
    let names = vec!["example.com".to_string(), "www.example.com".to_string()];
    net.hide_names(names.clone());
    net.apply(idle);
    net.wait_idle();
    assert_eq!((hides(), live().as_ref()), (1, Some(&names)));
    check(&mut net);
    assert_eq!(hides(), 1, "still there");
    *state.names.lock().unwrap() = None;
    net.apply(idle);
    net.wait_idle();
    assert_eq!(hides(), 1, "checked only now and then");
    check(&mut net);
    assert_eq!((hides(), live().as_ref()), (2, Some(&names)));

    net.hide_names(Vec::new());
    net.wait_idle();
    assert_eq!((hides(), live()), (3, None));
    check(&mut net);
    assert_eq!(hides(), 3, "nothing to look after");

    net.hide_names(names);
    net.cleanup();
    assert_eq!(live(), None);
    check(&mut net);
    assert_eq!(live(), None);
}

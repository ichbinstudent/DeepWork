use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::netfilter;
use super::*;
use crate::platform::Options;

struct MockFirewallState {
    live_json: Mutex<Option<String>>,
    applies: AtomicUsize,
    removes: AtomicUsize,
}

struct MockFirewall(Arc<MockFirewallState>);

impl MockFirewall {
    fn new() -> (Self, Arc<MockFirewallState>) {
        let state = Arc::new(MockFirewallState {
            live_json: Mutex::new(None),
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
    assert_eq!(state.applies.load(Ordering::SeqCst), 1);
    assert!(state.live_json.lock().unwrap().is_none());

    // Subsequent idle applies are no-ops.
    net.apply(NetWant::default());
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
    assert_eq!(state.applies.load(Ordering::SeqCst), 1);

    // Recheck after >10s with intact ruleset does not reapply.
    net.last_check = Instant::now() - Duration::from_secs(11);
    net.apply(want);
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
    assert_eq!(
        state.applies.load(Ordering::SeqCst),
        3,
        "altered web_redirect port must trigger atomic reapply"
    );
}

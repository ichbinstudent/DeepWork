use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use crate::platform::{NetGuard, NetWant, Options, Platform};
use crate::state::{Plan, PlanAllowlist};
use crate::webfilter::{AllowlistRule, BlockMeta, WebRules};

use super::*;

type SetBlockedCall = (WebRules, HashMap<String, BlockMeta>);

#[derive(Default)]
pub(super) struct RecordingNet {
    calls: Arc<Mutex<Vec<SetBlockedCall>>>,
    pub(super) hidden: Arc<Mutex<Vec<Vec<String>>>>,
}

impl NetGuard for RecordingNet {
    fn supported(&self) -> NetWant {
        NetWant {
            doh: true,
            filter: true,
            tunnels: true,
        }
    }

    fn apply(&mut self, _want: NetWant) {}

    fn set_blocked(&mut self, rules: WebRules, meta: HashMap<String, BlockMeta>) {
        self.calls.lock().unwrap().push((rules, meta));
    }

    fn hide_names(&mut self, names: Vec<String>) {
        self.hidden.lock().unwrap().push(names);
    }

    fn status(&self) -> NetStatus {
        NetStatus::default()
    }

    fn cleanup(&mut self) {}
}

#[test]
fn enforcer_forwards_allowlist_rules_and_updates_on_metadata_changes() {
    let dir = std::env::temp_dir().join(format!(
        "dw-enforcer-webrules-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let net = RecordingNet::default();
    let calls = Arc::clone(&net.calls);
    let platform = Platform {
        os: "test",
        system: Box::new(FakeSystem {
            hosts: dir.join("hosts"),
            ..Default::default()
        }),
        browsers: None,
        processes: None,
        windows: None,
        net: Some(Box::new(net)),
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
    let resolver = Resolver::new(Arc::new(|_| Vec::new()), 1, Duration::from_millis(50));
    let mut enforcer =
        Enforcer::with_resolver(platform, &opts, resolver, Duration::from_millis(50));

    let meta_initial = BlockMeta {
        block_name: "Docs Focus".into(),
        unblock_at: Some(1_700_003_600.0),
        break_available: true,
        ..BlockMeta::default()
    };
    let mut plan = Plan {
        allow_domains: vec![PlanAllowlist {
            block_id: "block-allow-1".into(),
            domains: BTreeSet::from(["docs.rs".into()]),
            rules: BTreeSet::from(["docs.rs".into()]),
            meta: meta_initial.clone(),
        }],
        https_filter: true,
        block_doh: true,
        ..Plan::default()
    };

    // 1. First apply sends structured AllowlistRule to NetGuard::set_blocked.
    enforcer.apply(&plan);
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(
            recorded[0].0.allowlists,
            vec![AllowlistRule {
                id: "block-allow-1".into(),
                domains: ["docs.rs".into()].into(),
                meta: meta_initial.clone(),
            }]
        );
    }

    // 2. Identical plan does not trigger a redundant set_blocked update.
    enforcer.apply(&plan);
    assert_eq!(calls.lock().unwrap().len(), 1);

    // 3. Changing allowlist metadata (break_available / unblock_at) while domains
    //    stay the same triggers a new NetGuard::set_blocked update.
    let meta_updated = BlockMeta {
        block_name: "Docs Focus".into(),
        unblock_at: Some(1_700_005_400.0),
        break_available: false,
        ..BlockMeta::default()
    };
    plan.allow_domains[0].meta = meta_updated.clone();
    enforcer.apply(&plan);
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[1].0.allowlists[0].meta, meta_updated);
    }

    // 4. Draining blocked website counts returns empty BlockedWebsiteCounts by default.
    assert!(enforcer.drain_blocked_websites().is_empty());
    assert!(enforcer.drain_blocked_websites_attributed().is_empty());

    let _ = fs::remove_dir_all(&dir);
}

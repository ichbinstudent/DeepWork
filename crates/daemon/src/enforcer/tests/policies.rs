use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::platform::Options;

use super::super::*;
use super::{CountingStore, FlakyStore, plan_for};

const ENFORCER_TEST_CHROMIUM: &[crate::browser::ChromiumFlavor] =
    &[crate::browser::ChromiumFlavor {
        name: "Chrome",
        dir: "/etc/opt/chrome/policies/managed",
        markers: &[],
    }];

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
    let store = CountingStore::default();
    let calls = Arc::clone(&store.0);
    let mut plat = crate::platform::unsupported(&opts);
    plat.browsers = Some(crate::browser::Layout {
        chromium: &[],
        chromium_store: Some(Box::new(store)),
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
    let store = FlakyStore {
        fail_remaining: Arc::new(AtomicUsize::new(1)),
        ..Default::default()
    };
    let calls = Arc::clone(&store.calls);
    let mut plat = crate::platform::unsupported(&opts);
    plat.browsers = Some(crate::browser::Layout {
        chromium: ENFORCER_TEST_CHROMIUM,
        chromium_store: Some(Box::new(store)),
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
    assert!(enforcer.policies.policies_dirty);
    let err_status = enforcer.browser_policy_status();
    assert!(
        err_status
            .error
            .as_deref()
            .is_some_and(|e| e.contains("injected policy I/O error")),
        "expected captured policy write error, got {:?}",
        err_status.error
    );
    assert!(err_status.firefox_restart_required);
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
    assert!(!enforcer.policies.policies_dirty);
    let ok_status = enforcer.browser_policy_status();
    assert!(ok_status.error.is_none());
    assert!(ok_status.firefox_restart_required);

    // Tick 3: Steady state within 5s interval — does not invoke Policies::apply.
    enforcer.apply(&plan);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Externally edit both Chromium and Firefox policy files, then trigger the 5s periodic check.
    fs::write(&chrome_file, r#"{"URLBlocklist": []}"#).unwrap();
    fs::write(&firefox_file, r#"{"policies": {}}"#).unwrap();
    enforcer.policies.last_policies_check = Instant::now() - Duration::from_secs(6);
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
    enforcer.policies.last_policies_check = Instant::now() - Duration::from_secs(6);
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
fn apply_shared_preserves_retries_periodic_checks_and_change_detection() {
    let root = std::env::temp_dir().join(format!(
        "dw-enforcer-apply-shared-{}-{}",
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
    let store = FlakyStore {
        fail_remaining: Arc::new(AtomicUsize::new(1)),
        ..Default::default()
    };
    let calls = Arc::clone(&store.calls);
    let mut plat = crate::platform::unsupported(&opts);
    plat.browsers = Some(crate::browser::Layout {
        chromium: ENFORCER_TEST_CHROMIUM,
        chromium_store: Some(Box::new(store)),
        firefox: Some(("/etc/firefox/policies/policies.json", &[])),
    });
    let resolver = Resolver::new(Arc::new(|_| vec![]), 1, Duration::from_secs(1));
    let mut enforcer = Enforcer::with_resolver(plat, &opts, resolver, Duration::ZERO);

    let hosts_file = root.join("etc/hosts");
    let chrome_file = root
        .join("etc/opt/chrome/policies/managed")
        .join(crate::browser::POLICY_FILE);

    let plan_a = Arc::new(plan_for(&["example.com"], false));

    // Tick 1: Initial apply_shared runs diff_plan, writes hosts, and PolicyStore fails
    // (marking policies_dirty = true).
    enforcer.apply_shared(&plan_a);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(enforcer.policies.policies_dirty);
    assert!(
        fs::read_to_string(&hosts_file)
            .unwrap()
            .contains("example.com")
    );
    assert!(
        enforcer
            .plan_snapshot
            .last_plan
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(p, &plan_a))
    );

    // Tick 2: Same Arc<Plan> short-circuits diff_plan, yet still retries failed browser policy
    // because policies_dirty is true.
    enforcer.apply_shared(&plan_a);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(!enforcer.policies.policies_dirty);

    // Tick 3: Same Arc<Plan> in steady state skips policy apply.
    enforcer.apply_shared(&plan_a);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Tamper with both hosts and browser policy files, advance timers past 5s, and call
    // apply_shared with the same Arc<Plan> — periodic checks must still restore both files.
    fs::write(&hosts_file, "127.0.0.1 localhost\n").unwrap();
    fs::write(&chrome_file, r#"{"URLBlocklist": []}"#).unwrap();
    enforcer.hosts.last_hosts_check = Instant::now() - Duration::from_secs(6);
    enforcer.policies.last_policies_check = Instant::now() - Duration::from_secs(6);
    enforcer.apply_shared(&plan_a);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert!(
        fs::read_to_string(&hosts_file)
            .unwrap()
            .contains("example.com")
    );
    assert!(
        fs::read_to_string(&chrome_file)
            .unwrap()
            .contains("example.com")
    );

    // A new Arc<Plan> with changed domains is detected and applied.
    let plan_b = Arc::new(plan_for(&["example.com", "second.invalid"], false));
    enforcer.apply_shared(&plan_b);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert!(
        fs::read_to_string(&hosts_file)
            .unwrap()
            .contains("second.invalid")
    );
    assert!(
        fs::read_to_string(&chrome_file)
            .unwrap()
            .contains("second.invalid")
    );

    // Interleaving `&Plan` apply() clears last_plan so a subsequent apply_shared(&plan_b)
    // does not skip diff_plan and properly restores plan_b.
    let plan_c = plan_for(&["third.invalid"], false);
    enforcer.apply(&plan_c);
    assert!(enforcer.plan_snapshot.last_plan.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    assert!(
        fs::read_to_string(&hosts_file)
            .unwrap()
            .contains("third.invalid")
    );

    enforcer.apply_shared(&plan_b);
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    let hosts_restored = fs::read_to_string(&hosts_file).unwrap();
    assert!(hosts_restored.contains("second.invalid"));
    assert!(!hosts_restored.contains("third.invalid"));

    // cleanup() clears last_plan so a subsequent apply_shared(&plan_b) re-applies cleanly.
    enforcer.cleanup().unwrap();
    assert!(enforcer.plan_snapshot.last_plan.is_none());
    enforcer.apply_shared(&plan_b);
    assert!(
        fs::read_to_string(&hosts_file)
            .unwrap()
            .contains("second.invalid")
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn reconcile_browser_policies_clears_firefox_restart_after_process_exit() {
    use std::sync::Mutex;

    use crate::platform::ProcessTable;
    use crate::procs::Proc;

    struct SharedProcs {
        procs: Arc<Mutex<Vec<Proc>>>,
        calls: Arc<AtomicUsize>,
    }

    impl ProcessTable for SharedProcs {
        fn list(&self) -> Vec<Proc> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.procs.lock().unwrap().clone()
        }

        fn terminate(&self, _processes: &[Proc], _force: bool) {}
    }

    let root = std::env::temp_dir().join(format!(
        "dw-enforcer-ff-restart-{}-{}",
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
    let procs_state = Arc::new(Mutex::new(vec![Proc {
        pid: 4242,
        start_time: 777,
        comm: "firefox".into(),
        exe: "/usr/lib/firefox/firefox".into(),
        ..Default::default()
    }]));
    let list_calls = Arc::new(AtomicUsize::new(0));
    let mut plat = crate::platform::unsupported(&opts);
    plat.browsers = Some(crate::browser::Layout {
        chromium: &[],
        chromium_store: None,
        firefox: Some(("/etc/firefox/policies/policies.json", &[])),
    });
    plat.processes = Some(Box::new(SharedProcs {
        procs: Arc::clone(&procs_state),
        calls: Arc::clone(&list_calls),
    }));

    let resolver = Resolver::new(Arc::new(|_| vec![]), 1, Duration::from_secs(1));
    let mut enforcer = Enforcer::with_resolver(plat, &opts, resolver, Duration::ZERO);
    let plan = plan_for(&["example.com"], false);

    // Tick 1: policies.json written while Firefox is running -> restart_required = true.
    enforcer.apply(&plan);
    assert!(enforcer.browser_policy_status().firefox_restart_required);
    assert_eq!(list_calls.load(Ordering::SeqCst), 1);

    // Tick 2: within 5s interval -> no extra ProcessTable::list() scan.
    enforcer.apply(&plan);
    assert_eq!(list_calls.load(Ordering::SeqCst), 1);

    // Firefox restarts (old PID exits, new PID starts); next 5s periodic reconciliation clears flag.
    *procs_state.lock().unwrap() = vec![Proc {
        pid: 5353,
        start_time: 999,
        comm: "firefox".into(),
        exe: "/usr/lib/firefox/firefox".into(),
        ..Default::default()
    }];
    enforcer.policies.last_policies_check = Instant::now() - Duration::from_secs(6);
    enforcer.apply(&plan);
    assert!(!enforcer.browser_policy_status().firefox_restart_required);
    assert_eq!(list_calls.load(Ordering::SeqCst), 2);

    // Subsequent 5s periodic check while already enforcing does not scan processes.
    enforcer.policies.last_policies_check = Instant::now() - Duration::from_secs(6);
    enforcer.apply(&plan);
    assert_eq!(list_calls.load(Ordering::SeqCst), 2);

    let _ = fs::remove_dir_all(&root);
}

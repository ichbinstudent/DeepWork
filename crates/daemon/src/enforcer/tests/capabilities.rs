use crate::platform::{Options, Platform};

use super::super::*;
use super::FakeSystem;

#[test]
fn capabilities_distinguish_network_chromium_and_firefox_coverage() {
    use crate::browser::{Layout, PolicyStore};
    use deepwork_core::protocol::WebsiteAllowlistCoverage;

    #[derive(Default)]
    struct DummyStore;
    impl PolicyStore for DummyStore {
        fn apply(
            &self,
            _domains: &[String],
            _allowed: Option<&[String]>,
            _exceptions: &[String],
        ) -> std::io::Result<()> {
            Ok(())
        }
    }

    let make_enforcer = |os: &'static str, browsers: Option<Layout>| {
        let dir = std::env::temp_dir().join(format!("dw-caps-{os}-{}", std::process::id()));
        let platform = Platform {
            os,
            system: Box::new(FakeSystem {
                hosts: dir.join("hosts"),
                ..Default::default()
            }),
            browsers,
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
fn enforcer_enforces_window_titles_with_throttled_reporting() {
    use crate::platform::{WindowClose, WindowGuard};
    use crate::state::Plan;

    struct FakeWindowGuard {
        available: bool,
        calls: usize,
    }
    impl WindowGuard for FakeWindowGuard {
        fn available(&self) -> bool {
            self.available
        }
        fn close_matching(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
            self.calls += 1;
            rules
                .iter()
                .map(|(rule, block)| WindowClose {
                    title: "ESPN Sports - Firefox".into(),
                    rule: rule.clone(),
                    block: block.clone(),
                })
                .collect()
        }
    }

    let dir = std::env::temp_dir().join(format!("dw-win-guard-{}", std::process::id()));
    let platform = Platform {
        os: "Linux",
        system: Box::new(FakeSystem {
            hosts: dir.join("hosts"),
            ..Default::default()
        }),
        browsers: None,
        processes: None,
        windows: Some(Box::new(FakeWindowGuard {
            available: true,
            calls: 0,
        })),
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
    let mut enforcer = Enforcer::new(platform, &opts);
    assert!(enforcer.capabilities().window_titles);

    let plan = Plan {
        window_titles: vec![("*sports*".into(), "Focus".into())],
        ..Default::default()
    };
    let first = enforcer.apply(&plan);
    assert_eq!(first.window_closes.len(), 1);
    assert_eq!(first.window_closes[0].title, "ESPN Sports - Firefox");

    // Second immediate tick is throttled (same rule + title within 10s).
    let second = enforcer.apply(&plan);
    assert!(second.window_closes.is_empty());

    // Clearing rules resets the throttle cache.
    let empty_plan = Plan::default();
    assert!(enforcer.apply(&empty_plan).window_closes.is_empty());
    let third = enforcer.apply(&plan);
    assert_eq!(third.window_closes.len(), 1);

    // Unavailable WindowGuard reports window_titles: false.
    let unavailable = Enforcer::new(
        Platform {
            os: "Linux",
            system: Box::new(FakeSystem {
                hosts: dir.join("hosts"),
                ..Default::default()
            }),
            browsers: None,
            processes: None,
            windows: Some(Box::new(FakeWindowGuard {
                available: false,
                calls: 0,
            })),
            net: None,
            admin: None,
        },
        &opts,
    );
    assert!(!unavailable.capabilities().window_titles);
}

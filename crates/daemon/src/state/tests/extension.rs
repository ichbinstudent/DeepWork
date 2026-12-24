use deepwork_core::protocol::ExtensionState;

use super::super::extension::{EXTENSION_HEARTBEAT_TTL, EXTENSION_RENDER_DEDUP_WINDOW};
use super::*;

#[test]
fn extension_state_exposes_rules_meta_and_updates_connection_status() {
    let mut cfg = BlockConfig {
        name: "Deep Focus".into(),
        websites: vec!["reddit.com".into(), "youtube.com/shorts".into()],
        block_message: "Back to work!".into(),
        redirect_url: "https://docs.rs".into(),
        allowance_minutes: 10,
        ..Default::default()
    };
    cfg.website_exceptions = vec!["reddit.com/r/rust".into()];

    let (mut d, id) = daemon_with(cfg, None);
    let r = d.handle(
        Request::StartBlock {
            id,
            minutes: 30,
            pomodoro: None,
        },
        T,
    );
    assert!(r.ok);
    let plan = d.tick(T, 0.0, 0.0);
    assert!(!plan.defer_firefox_url_filter);
    assert!(!d.status(T).extension.connected);

    // Extension polls read-only state as Chromium.
    let resp = d.handle(
        Request::ExtensionState {
            browser: Some("chromium".into()),
            version: Some("0.4.0".into()),
        },
        T + 1.0,
    );
    assert!(resp.ok);
    let state: ExtensionState = serde_json::from_value(resp.data).unwrap();
    assert!(state.active);
    assert!(state.blocked_rules.contains(&"reddit.com".to_string()));
    assert!(
        state
            .blocked_rules
            .contains(&"youtube.com/shorts".to_string())
    );
    assert_eq!(state.exceptions, vec!["reddit.com/r/rust".to_string()]);
    let meta = state.domain_meta.get("reddit.com").unwrap();
    assert_eq!(meta.block_name, "Deep Focus");
    assert_eq!(meta.message.as_deref(), Some("Back to work!"));
    assert_eq!(meta.redirect_url.as_deref(), Some("https://docs.rs"));
    assert!(meta.break_available);
    assert!(meta.unblock_at.is_some());
    assert!(state.rule_meta.contains_key("youtube.com/shorts"));

    // Status reflects the connected Chromium extension; Firefox's filter stays.
    let status = d.status(T + 2.0);
    assert!(status.extension.connected);
    assert_eq!(status.extension.browsers, vec!["Chromium".to_string()]);
    assert_eq!(status.extension.version.as_deref(), Some("0.4.0"));

    let plan2 = d.tick(T + 2.0, 0.0, 0.0);
    assert!(!plan2.defer_firefox_url_filter);

    // The connection ends with the heartbeat. Only a Firefox one defers its filter.
    let expired = T + 1.0 + EXTENSION_HEARTBEAT_TTL + 1.0;
    let status_expired = d.status(expired);
    assert!(!status_expired.extension.connected);
    assert!(status_expired.extension.browsers.is_empty());
    let plan3 = d.tick(expired, 0.0, 0.0);
    assert!(!plan3.defer_firefox_url_filter);
    let resp = d.handle(
        Request::ExtensionState {
            browser: Some("firefox".into()),
            version: None,
        },
        expired,
    );
    assert!(resp.ok);
    assert!(d.tick(expired, 0.0, 0.0).defer_firefox_url_filter);
}

#[test]
fn extension_status_names_each_connected_browser() {
    let (mut d, _) = daemon_with(BlockConfig::default(), None);
    let mut report = |browser: Option<&str>, at: f64| {
        let request = Request::ExtensionState {
            browser: browser.map(Into::into),
            version: None,
        };
        assert!(d.handle(request, at).ok);
        d.status(at).extension
    };
    // An unknown browser is connected, but has no name to show.
    let unknown = report(None, T);
    assert!(unknown.connected && unknown.browsers.is_empty());
    report(Some("edge"), T + 1.0);
    assert_eq!(report(Some("chrome"), T + 2.0).browsers, ["Chrome", "Edge"]);
    let later = T + 2.0 + EXTENSION_HEARTBEAT_TTL;
    let status = report(Some("Chrome"), later);
    assert_eq!(status.browsers, ["Chrome"]);
    assert_eq!(status.last_seen_secs, later as u64);
}

#[test]
fn extension_block_rendered_suppresses_duplicate_site_block_notifications() {
    let cfg = BlockConfig {
        name: "Social".into(),
        websites: vec!["reddit.com".into()],
        ..Default::default()
    };
    let (mut d, id) = daemon_with(cfg, None);
    let r = d.handle(
        Request::StartBlock {
            id,
            minutes: 15,
            pomodoro: None,
        },
        T,
    );
    assert!(r.ok);
    d.tick(T, 0.0, 0.0);

    // Extension reports rendering an in-tab block page for www.reddit.com.
    let ack = d.handle(
        Request::ExtensionBlockRendered {
            host: "www.reddit.com".into(),
            browser: Some("firefox".into()),
            version: Some("0.4.0".into()),
        },
        T + 1.0,
    );
    assert!(ack.ok);

    // Proxy refusal for reddit.com (and www.reddit.com) within the dedup window is suppressed.
    let before_events = d.events.len();
    d.record_site_blocks(
        T + 2.0,
        vec![
            SiteBlockEvent {
                host: "reddit.com".into(),
                meta: Some(BlockMeta {
                    block_name: "Social".into(),
                    ..BlockMeta::default()
                }),
            },
            SiteBlockEvent {
                host: "news.ycombinator.com".into(),
                meta: Some(BlockMeta {
                    block_name: "Social".into(),
                    ..BlockMeta::default()
                }),
            },
        ],
    );
    let added: Vec<_> = d.events.iter().skip(before_events).collect();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].kind, "site_blocked");
    assert!(added[0].title.contains("news.ycombinator.com"));

    // After the dedup window expires, reddit.com notifications are emitted again.
    let after_window = T + 1.0 + EXTENSION_RENDER_DEDUP_WINDOW + 1.0;
    let before_expired = d.events.len();
    d.record_site_blocks(
        after_window,
        vec![SiteBlockEvent {
            host: "reddit.com".into(),
            meta: None,
        }],
    );
    assert_eq!(d.events.len(), before_expired + 1);
}

#[test]
fn url_patterns_export_to_extension_state_without_leaking_to_hosts_sni_or_browser_policies() {
    let cfg = BlockConfig {
        name: "PatternOnly".into(),
        url_patterns: vec![r"/reddit\.com\/r\/news/".into(), "*gambling*".into()],
        url_pattern_exceptions: vec![r"/reddit\.com\/r\/news\/wiki/".into()],
        block_message: "Pattern blocked".into(),
        ..Default::default()
    };
    let (mut d, id) = daemon_with(cfg, None);
    let r = d.handle(
        Request::StartBlock {
            id,
            minutes: 20,
            pomodoro: None,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);

    let plan = d.tick(T, 0.0, 0.0);
    // Strict enforcement isolation: url_patterns must NEVER enter domains, priority,
    // browser_priority, browser_exceptions, or website metering.
    assert!(plan.domains.is_empty());
    assert!(plan.priority.is_empty());
    assert!(plan.browser_priority.is_empty());
    assert!(plan.browser_exceptions.is_empty());
    assert!(plan.meter_websites.is_empty());
    assert!(!plan.https_filter);
    assert_eq!(
        plan.extension_url_patterns,
        vec![
            r"/reddit\.com\/r\/news/".to_string(),
            "*gambling*".to_string()
        ]
    );
    assert_eq!(
        plan.extension_url_pattern_exceptions,
        vec![r"/reddit\.com\/r\/news\/wiki/".to_string()]
    );

    let resp = d.handle(
        Request::ExtensionState {
            browser: Some("chromium".into()),
            version: Some("0.4.3".into()),
        },
        T + 1.0,
    );
    assert!(resp.ok);
    let state: ExtensionState = serde_json::from_value(resp.data).unwrap();
    assert!(state.active);
    assert!(state.blocked_rules.is_empty());
    assert_eq!(state.url_patterns, plan.extension_url_patterns);
    assert_eq!(
        state.url_pattern_exceptions,
        plan.extension_url_pattern_exceptions
    );
    let meta = state.rule_meta.get("*gambling*").unwrap();
    assert_eq!(meta.block_name, "PatternOnly");
    assert_eq!(meta.message.as_deref(), Some("Pattern blocked"));
}

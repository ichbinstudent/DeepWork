use deepwork_core::protocol::ExtensionState;

use super::super::extension::{EXTENSION_HEARTBEAT_TTL, EXTENSION_RENDER_DEDUP_WINDOW};
use super::*;

/// The extension of a browser asks what is blocked.
#[track_caller]
fn poll(d: &mut Daemon, browser: Option<&str>, now: f64) -> ExtensionState {
    let request = Request::ExtensionState {
        browser: browser.map(Into::into),
        version: browser.map(|_| "0.4.0".into()),
    };
    serde_json::from_value(d.ok(request, now)).unwrap()
}

#[test]
fn blocked_sites_and_their_blocks() {
    let mut d = one(make!(
        BlockConfig, name: "Deep Focus", websites: ["reddit.com", "youtube.com/shorts"],
        website_exceptions: ["reddit.com/r/rust"], block_message: "Back to work!",
        redirect_url: "https://docs.rs", allowance_minutes: 10,
    ));
    d.ok(Request::start(ID, 30), T);
    // Only an extension in Firefox takes over the work of its filter.
    let defers = |d: &mut Daemon, now| d.step(now).defer_firefox_url_filter;
    assert!(!defers(&mut d, T));
    assert!(!d.status(T).extension.connected);

    let state = poll(&mut d, Some("chromium"), T);
    assert!(state.active);
    for rule in ["reddit.com", "youtube.com/shorts"] {
        assert!(state.blocked_rules.contains(&rule.to_string()));
    }
    assert_eq!(state.exceptions, ["reddit.com/r/rust"]);
    assert!(state.rule_meta.contains_key("youtube.com/shorts"));
    let meta = &state.domain_meta["reddit.com"];
    assert_eq!(meta.block_name, "Deep Focus");
    assert_eq!(meta.message.as_deref(), Some("Back to work!"));
    assert_eq!(meta.redirect_url.as_deref(), Some("https://docs.rs"));
    assert!(meta.break_available && meta.unblock_at.is_some());

    let status = d.status(T + 1.0).extension;
    assert!(status.connected);
    assert_eq!(status.browsers, ["Chromium"]);
    assert_eq!(status.version.as_deref(), Some("0.4.0"));
    assert!(!defers(&mut d, T + 1.0));

    // It's gone when it stops asking.
    let later = T + EXTENSION_HEARTBEAT_TTL + 1.0;
    let status = d.status(later).extension;
    assert!(!status.connected && status.browsers.is_empty());
    assert!(!defers(&mut d, later));
    poll(&mut d, Some("firefox"), later);
    assert!(defers(&mut d, later));
}

#[test]
fn every_connected_browser_is_named() {
    let mut d = Daemon::fresh();
    let mut status = |browser, now| {
        poll(&mut d, browser, now);
        d.status(now).extension
    };
    // An unknown browser is connected, but has no name to show.
    let unknown = status(None, T);
    assert!(unknown.connected && unknown.browsers.is_empty());
    status(Some("edge"), T + 1.0);
    let both = status(Some("chrome"), T + 2.0);
    assert_eq!(both.browsers, ["Chrome", "Edge"]);
    let later = T + 2.0 + EXTENSION_HEARTBEAT_TTL;
    let one = status(Some("Chrome"), later);
    assert_eq!(one.browsers, ["Chrome"]);
    assert_eq!(one.last_seen_secs, later as u64);
}

#[test]
fn the_oldest_connected_extension_tells_the_version() {
    let d = Daemon::fresh();
    let status = |browser, version, now| {
        d.extension()
            .record_heartbeat(Some(browser), Some(version), now);
        d.status(now).extension
    };
    assert!(status("chrome", "0.6.0", T).is_too_old_for_coach());
    let both = status("firefox", "0.10.0", T + 1.0);
    assert_eq!(both.version.as_deref(), Some("0.6.0"));
    assert!(both.is_too_old_for_coach());
    // The one in Chrome after the restart.
    let both = status("chrome", "0.7.0", T + 2.0);
    assert_eq!(both.version.as_deref(), Some("0.7.0"));
    assert!(!both.is_too_old_for_coach());
    let one = status("firefox", "0.10.0", T + 3.0 + EXTENSION_HEARTBEAT_TTL);
    assert_eq!(one.version.as_deref(), Some("0.10.0"));
}

/// A block page in the browser replaces the notification for a while.
#[test]
fn block_pages_replace_notifications() {
    let mut d = one(sites());
    let rendered = Request::ExtensionBlockRendered {
        host: "www.reddit.com".into(),
        browser: Some("firefox".into()),
        version: None,
    };
    d.ok(rendered, T);
    let mut refused = |hosts: &[&str], now| {
        let refusals = hosts.iter().map(|host| SiteBlockEvent {
            host: host.to_string(),
            meta: None,
        });
        d.record_site_blocks(now, refusals.collect());
        let events = d.events.drain(..).map(|event| event.title);
        events.collect::<Vec<_>>()
    };
    let shown = refused(&["reddit.com", "news.example"], T + 1.0);
    assert_eq!(shown, ["news.example is blocked"]);
    let shown = refused(&["reddit.com"], T + EXTENSION_RENDER_DEDUP_WINDOW + 1.0);
    assert_eq!(shown, ["reddit.com is blocked"]);
}

/// Only the extension can apply patterns; nothing else may get them.
#[test]
fn patterns_are_for_the_extension() {
    let patterns = [r"/reddit\.com\/r\/news/", "*gambling*"];
    let exceptions = [r"/reddit\.com\/r\/news\/wiki/"];
    let mut d = one(make!(
        BlockConfig, name: "Patterns", url_patterns: patterns,
        url_pattern_exceptions: exceptions, block_message: "Pattern blocked",
    ));
    d.ok(Request::start(ID, 20), T);
    let plan = d.step(T);
    assert!(plan.domains.is_empty() && plan.priority.is_empty());
    assert!(plan.browser_priority.is_empty() && plan.browser_exceptions.is_empty());
    assert!(plan.meter_websites.is_empty() && !plan.https_filter);
    assert_eq!(plan.extension_url_patterns, patterns);
    assert_eq!(plan.extension_url_pattern_exceptions, exceptions);

    let state = poll(&mut d, Some("chromium"), T);
    assert!(state.active && state.blocked_rules.is_empty());
    assert_eq!(state.url_patterns, patterns);
    assert_eq!(state.url_pattern_exceptions, exceptions);
    let meta = &state.rule_meta["*gambling*"];
    assert_eq!(meta.block_name, "Patterns");
    assert_eq!(meta.message.as_deref(), Some("Pattern blocked"));
}

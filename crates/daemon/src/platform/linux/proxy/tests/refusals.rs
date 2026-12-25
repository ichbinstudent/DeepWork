use super::super::*;
use super::{LOCAL, allowlist, answer, drain, filter, get, http_relay, passes, rules, shared};
use crate::webfilter::tests::{client_hello, client_hello_with_ech};
use deepwork_core::doh::DOH_HOSTS;
use std::io::Write;

fn refused(shared: &Shared) -> u64 {
    shared.refused.load(Ordering::Relaxed)
}

fn meta(name: &str, minutes: f64, break_available: bool) -> BlockMeta {
    let unblock_at = Some(deepwork_core::now() + minutes * 60.0);
    make!(BlockMeta, block_name: name, unblock_at: unblock_at, break_available: break_available)
}

#[track_caller]
fn assert_counts(shared: &Shared, domains: &[&str]) {
    let counts = shared.drain_blocked_counts();
    assert_eq!(counts.overflow, 0);
    let counted = counts.domains.iter().map(|((d, _), n)| (d.as_str(), *n));
    let expected = domains.iter().map(|d| (*d, 1));
    assert_eq!(counted.collect::<Vec<_>>(), expected.collect::<Vec<_>>());
    // Draining resets the counts.
    assert!(shared.drain_blocked_counts().is_empty());
}

/// The only refusal since the last call is one of `host`.
#[track_caller]
fn assert_refusal(shared: &Shared, host: &str, meta: &BlockMeta) {
    let expected = SiteBlockEvent {
        host: host.into(),
        meta: Some(meta.clone()),
    };
    assert_eq!(shared.drain_refusals(), [expected]);
}

fn metering(sites: &[(&str, &str)]) -> Arc<Shared> {
    let shared = filter(4, WebRules::default(), &[]);
    assert!(!shared.blocked().is_active());
    let sites = sites
        .iter()
        .map(|(id, site)| (id.to_string(), rules(&[site])));
    shared.set_metered(sites.collect());
    shared
}

#[test]
fn tls_refuses_ech_when_blocking_or_metering_and_allows_other_connections() {
    let new = |metered: bool| {
        let shared = if metered {
            metering(&[("b-metered", "metered.example")])
        } else {
            shared()
        };
        for host in ["example.org", "metered.example"] {
            shared.names.has_with(host, LOCAL, |_| vec![LOCAL]);
        }
        shared
    };
    for metered in [false, true] {
        // ECH handshakes (whether 0xfe0d comes before or after server_name) are
        // refused, even when the outer SNI is allowed.
        for ech_before_sni in [true, false] {
            let shared = new(metered);
            let hello = client_hello_with_ech("example.org", ech_before_sni);
            assert_eq!(answer(&shared, Kind::Tls, &hello), "");
            assert_eq!(refused(&shared), 1, "ech_before_sni={ech_before_sni}");
        }
        // Without it an allowed site is reached, and its use measured.
        let shared = new(metered);
        let host = if metered {
            "metered.example"
        } else {
            "example.org"
        };
        let _open = passes(&shared, Kind::Tls, &client_hello(host), 1000);
        assert_eq!(refused(&shared), 0);
        let active = shared.active_metered_blocks_at(Instant::now(), USAGE_INACTIVITY_TIMEOUT);
        assert_eq!(active.contains("b-metered"), metered);
    }

    // ECH handshakes are allowed when nothing is blocked or measured.
    let shared = filter(4, WebRules::default(), &[]);
    shared.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
    passes(
        &shared,
        Kind::Tls,
        &client_hello_with_ech("example.org", false),
        1000,
    );
    assert_eq!(refused(&shared), 0);
}

#[test]
fn blocked_tls_and_http_enqueue_throttled_refusals() {
    let meta = meta("Deep Focus", 30.0, true);
    let blocked = rules(&["reddit.com", "news.example"]);
    let shared = filter(
        4,
        blocked,
        &[("reddit.com", &meta), ("news.example", &meta)],
    );

    // A blocked TLS server name gets no page. Another subdomain is throttled.
    for host in ["old.reddit.com", "www.reddit.com"] {
        assert_eq!(answer(&shared, Kind::Tls, &client_hello(host)), "");
    }
    assert_refusal(&shared, "old.reddit.com", &meta);

    // Blocked HTTP gets the enriched 403 block page.
    let page = answer(&shared, Kind::Http, &get("news.example"));
    assert!(page.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    for text in [
        "news.<wbr>example",
        "Deep Focus",
        "take a break in DeepWork",
    ] {
        assert!(page.contains(text), "{text}: {page}");
    }
    assert_refusal(&shared, "news.example", &meta);
    answer(&shared, Kind::Http, &get("news.example"));
    assert!(shared.drain_refusals().is_empty());
}

#[test]
fn refusal_tracker_respects_cooldown_and_bounds_queue() {
    let mut tracker = RefusalTracker::new(Duration::from_secs(30));
    let start = Instant::now();
    let info = meta("Allowlist Focus", 30.0, true);
    // Hosts under the same rule, such as an allowlist, share a cooldown.
    for (after, host, emitted) in [
        (0, "cdn.example", true),
        (5, "ads.other.example", false),
        (29, "tracker.third.example", false),
        (31, "news.example", true),
    ] {
        let now = start + Duration::from_secs(after);
        tracker.record_at(now, "allowlist:focus-1", host, Some(info.clone()));
        let expected = SiteBlockEvent {
            host: host.into(),
            meta: Some(info.clone()),
        };
        assert_eq!(
            tracker.drain(),
            if emitted { vec![expected] } else { vec![] }
        );
    }

    // Flood with many distinct domains: queue stays bounded at MAX_REFUSAL_EVENTS.
    for i in 0..(MAX_REFUSAL_EVENTS + 40) {
        let domain = format!("site{i}.example");
        tracker.record_at(start, &domain, &domain, None);
    }
    let drained = tracker.drain();
    assert_eq!(drained.len(), MAX_REFUSAL_EVENTS);
    assert_eq!(drained[0].host, "site40.example");
}

#[test]
fn tls_and_http_blocks_record_normalized_domains_and_exclude_doh_and_errors() {
    let shared = filter(8, rules(&["reddit.com", "youtube.com", DOH_HOSTS[0]]), &[]);
    assert_eq!(
        answer(&shared, Kind::Tls, &client_hello("old.reddit.com")),
        ""
    );
    let page = answer(&shared, Kind::Http, &get("m.youtube.com"));
    assert!(page.starts_with("HTTP/1.1 403 Forbidden"));

    // Refused, but not a visit to a blocked site: a DNS-over-HTTPS server, a
    // hidden or missing name, and something that isn't HTTP.
    answer(&shared, Kind::Tls, &client_hello(DOH_HOSTS[0]));
    answer(
        &shared,
        Kind::Tls,
        &client_hello_with_ech("reddit.com", false),
    );
    answer(&shared, Kind::Tls, b"\x17\x03\x03\x00\x01");
    answer(&shared, Kind::Http, b"NOT_HTTP\r\n\r\n");
    assert_eq!(refused(&shared), 6);
    assert_counts(&shared, &["reddit.com", "youtube.com"]);
}

#[test]
fn http_keepalive_later_blocked_request_records_normalized_domain() {
    let shared = shared();
    let (browser, server) = http_relay(&get("example.org"), &shared);
    (&browser).write_all(&get("www.reddit.com")).unwrap();
    assert_eq!(drain(&server), get("example.org"));
    assert_eq!(refused(&shared), 1);
    assert_counts(&shared, &["reddit.com"]);
}

#[test]
fn allowlist_excluded_domains_are_recorded_and_ip_literals_are_ignored() {
    let docs = allowlist("docs-only", &["docs.rs"], &meta("Docs Only", 30.0, true));
    let blocked = WebRules {
        allowlists: vec![docs],
        ..rules(&[DOH_HOSTS[0]])
    };
    let shared = filter(8, blocked, &[]);
    answer(&shared, Kind::Tls, &client_hello("News.Example."));
    answer(&shared, Kind::Http, &get("127.0.0.1"));
    assert_eq!(refused(&shared), 2);
    assert_counts(&shared, &["news.example"]);
}

#[test]
fn metered_tls_and_http_observe_hosts_without_blocking_and_respect_inactivity_timeout() {
    let shared = metering(&[("b-social", "reddit.com"), ("b-news", "news.example")]);
    let active = |at: Instant| {
        let blocks = shared.active_metered_blocks_at(at, USAGE_INACTIVITY_TIMEOUT);
        ["b-social", "b-news"].map(|id| blocks.contains(id))
    };
    for host in ["old.reddit.com", "news.example"] {
        shared.names.has_with(host, LOCAL, |_| vec![LOCAL]);
    }
    passes(&shared, Kind::Tls, &client_hello("old.reddit.com"), 1000);
    assert_eq!(active(Instant::now()), [true, false]);
    passes(&shared, Kind::Http, &get("news.example"), 1000);
    assert_eq!(active(Instant::now()), [true, true]);
    assert_eq!(refused(&shared), 0);

    // Active for 3 minutes, then not until there is traffic again.
    let start = Instant::now() + USAGE_INACTIVITY_TIMEOUT * 10;
    shared.record_metered(&["www.reddit.com"], start);
    assert_eq!(active(start + Duration::from_secs(179)), [true, false]);
    assert_eq!(
        active(start + USAGE_INACTIVITY_TIMEOUT + Duration::from_secs(1)),
        [false, false]
    );
    let later = start + USAGE_INACTIVITY_TIMEOUT + Duration::from_secs(10);
    shared.record_metered(&["reddit.com"], later);
    assert_eq!(active(later + Duration::from_secs(5)), [true, false]);
}

#[test]
fn match_host_resolves_allowlists_merges_overlaps_and_prefers_denylist() {
    let (docs, strict) = (
        meta("Docs Session", 30.0, true),
        meta("Strict Study", 60.0, false),
    );
    let deny = meta("Social Ban", 15.0, true);
    let allowlists = vec![
        allowlist("b-strict", &["rust-lang.org"], &strict),
        allowlist("a-docs", &["docs.rs", "rust-lang.org"], &docs),
    ];
    let rules = WebRules {
        allowlists,
        ..rules(&["reddit.com"])
    };
    let state = BlockedState {
        rules,
        meta: HashMap::from([("reddit.com".into(), deny.clone())]),
    };
    let found = |host| state.match_host(host).map(|m| (m.rule, m.meta.unwrap()));

    // Permitted by every allowlist and not denied.
    assert_eq!(found("www.rust-lang.org"), None);
    // Excluded only by b-strict.
    assert_eq!(
        found("api.docs.rs"),
        Some(("allowlist:b-strict".into(), strict.clone()))
    );
    // Excluded by both: a sorted key, the later end, and a break only if both allow it.
    assert_eq!(
        found("news.example"),
        Some(("allowlist:a-docs,b-strict".into(), strict))
    );
    // Denied and excluded: the denylist wins.
    assert_eq!(found("old.reddit.com"), Some(("reddit.com".into(), deny)));
}

#[test]
fn allowlist_http_tls_and_keepalive_refusals_include_metadata_and_throttle_by_rule() {
    let (docs, research) = (
        meta("Docs Focus", 30.0, true),
        meta("Research Only", 60.0, false),
    );
    let deny = meta("Deny Social", 15.0, true);
    let allowlists = vec![
        allowlist("allow-a", &["docs.rs", "example.org"], &docs),
        allowlist("allow-b", &["example.org"], &research),
    ];
    let rules = WebRules {
        allowlists,
        ..rules(&["reddit.com"])
    };
    let shared = filter(8, rules, &[("reddit.com", &deny)]);

    // docs.rs is excluded only by allow-b.
    let page = answer(&shared, Kind::Http, &get("docs.rs"));
    assert!(page.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(page.contains("docs.<wbr>rs") && page.contains("Research Only"));
    assert!(!page.contains("Docs Focus") && !page.contains("take a break"));
    assert_refusal(&shared, "docs.rs", &research);

    // Several hosts excluded by both allowlists within 30 seconds cause one event,
    // also a later request on an allowed connection.
    answer(&shared, Kind::Tls, &client_hello("first.blocked.example"));
    let page = answer(&shared, Kind::Http, &get("second.blocked.example"));
    assert!(page.contains("Research Only"));
    let (browser, server) = http_relay(&get("example.org"), &shared);
    (&browser).write_all(&get("third.blocked.example")).unwrap();
    assert_eq!(drain(&server), get("example.org"));
    assert_refusal(&shared, "first.blocked.example", &research);

    // A denied host has its own cooldown and metadata.
    let page = answer(&shared, Kind::Http, &get("www.reddit.com"));
    assert!(page.contains("Deny Social") && page.contains("take a break in DeepWork"));
    assert_refusal(&shared, "www.reddit.com", &deny);

    // The statistics still have every host.
    let blocked = [
        "first.blocked.example",
        "second.blocked.example",
        "third.blocked.example",
    ];
    assert_counts(
        &shared,
        &[&["docs.rs", "reddit.com"], &blocked[..]].concat(),
    );
}

#[test]
fn http_redirects_to_unblocked_target_and_falls_back_on_blocked_target_and_tls_carries_message() {
    let with = |message: &str, target: &str| {
        make!(
            BlockMeta, ..meta("Work", 30.0, false), block_id: "b1",
            message: Some(message.into()), redirect_url: Some(target.into()),
        )
    };
    let redirect = with("Back to tasks!", "https://tasks.example.com/today");
    let circle = with("No redirect loop!", "https://news.example/home");
    let blocked = rules(&["reddit.com", "news.example"]);
    let shared = filter(
        4,
        blocked,
        &[("reddit.com", &redirect), ("news.example", &circle)],
    );

    let page = answer(&shared, Kind::Http, &get("reddit.com"));
    assert!(page.starts_with("HTTP/1.1 302 Found\r\n"));
    assert!(page.contains("Location: https://tasks.example.com/today\r\n"));
    assert!(page.contains("Cache-Control: no-store\r\n"));
    assert_refusal(&shared, "reddit.com", &redirect);

    // The redirect's target is blocked too.
    let page = answer(&shared, Kind::Http, &get("news.example"));
    assert!(page.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(page.contains("<p class=quote>No redirect loop!</p>"));
    assert_refusal(&shared, "news.example", &circle);

    // HTTPS gets no page and no redirect, but the event has the message.
    let shared = filter(4, rules(&["reddit.com"]), &[("reddit.com", &redirect)]);
    assert_eq!(answer(&shared, Kind::Tls, &client_hello("reddit.com")), "");
    assert_refusal(&shared, "reddit.com", &redirect);
}

#[test]
fn allowlist_flood_caps_blocked_counts_and_aggregates_overflow() {
    const FLOOD: u32 = 10_000;
    const OVERFLOW: u32 = FLOOD - MAX_BLOCKED_COUNT_DOMAINS as u32;
    let shared = Shared::new(vec![], 8);
    let docs = allowlist("allow-1", &["docs.rs"], &BlockMeta::default());
    let rules = WebRules {
        allowlists: vec![docs],
        ..rules(&[])
    };
    let flood = |block: Option<&str>| {
        for i in 0..FLOOD {
            shared.record_blocked_host(&format!("host-{i:05}.noise.example"), &rules, block);
        }
    };
    flood(None);
    // An existing key still counts at the cap. DoH hosts and IP addresses never do.
    for host in [
        "host-00000.noise.example",
        DOH_HOSTS[0],
        "127.0.0.1",
        "2001:db8::1",
    ] {
        shared.record_blocked_host(host, &rules, None);
    }
    let drained = shared.drain_blocked_counts();
    assert_eq!(drained.domains.len(), MAX_BLOCKED_COUNT_DOMAINS);
    assert_eq!(
        drained.domains[&("host-00000.noise.example".into(), None)],
        2
    );
    assert_eq!(drained.overflow, OVERFLOW);
    assert_eq!(
        drained.domains.values().sum::<u32>() + drained.overflow,
        FLOOD + 1
    );
    assert!(shared.drain_blocked_counts().is_empty());

    // The overflow of each block is known as well.
    flood(Some("allow-1"));
    let drained = shared.drain_blocked_counts();
    assert_eq!(drained.domains.len(), MAX_BLOCKED_COUNT_DOMAINS);
    assert_eq!(drained.overflow, OVERFLOW);
    assert_eq!(drained.overflow_by_block["allow-1"], OVERFLOW);
    assert!(shared.drain_blocked_counts().is_empty());
}

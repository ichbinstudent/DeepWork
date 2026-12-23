use std::collections::BTreeSet;

use super::*;
use crate::model::{normalize_app, normalize_domain};

#[test]
fn builtin_lists_are_valid() {
    let mut ids = BTreeSet::new();
    for l in LISTS {
        assert!(ids.insert(l.id), "duplicate list id {}", l.id);
        assert!(
            !l.websites.is_empty() || !l.apps.is_empty(),
            "{} is empty",
            l.id
        );
        let mut seen = BTreeSet::new();
        for w in l.websites {
            assert_eq!(normalize_domain(w).as_deref(), Ok(*w), "{}: {w}", l.id);
            assert!(seen.insert(*w), "{}: duplicate {w}", l.id);
        }
        let mut seen = BTreeSet::new();
        for a in l.apps {
            assert_eq!(
                normalize_app(a.rule).as_deref(),
                Ok(a.rule),
                "{}: {}",
                l.id,
                a.rule
            );
            assert!(
                seen.insert(a.rule.to_lowercase()),
                "{}: duplicate {}",
                l.id,
                a.rule
            );
            let label = a.label.expect("built-in app rule should have a label");
            assert!(!label.trim().is_empty(), "{}: empty label", l.id);
            assert!(
                !label.contains('_'),
                "{}: label should not be an AppX family ID: {label}",
                l.id
            );
        }
    }
}

#[test]
fn windows_appx_ids_are_only_targeted_at_windows() {
    for l in LISTS {
        for os in [TargetOs::Linux, TargetOs::MacOs] {
            for a in l.apps_for(os) {
                // Windows Store package family names end in `_<13-char publisher id>`.
                let is_appx = a
                    .rule
                    .rsplit_once('_')
                    .is_some_and(|(prefix, suffix)| prefix.contains('.') && suffix.len() == 13);
                assert!(
                    !is_appx,
                    "{} exposes Windows AppX ID {} on {os:?}",
                    l.id, a.rule
                );
            }
        }
    }
    let social = get("social").expect("social list");
    let linux_rules: Vec<&str> = social.apps_for(TargetOs::Linux).map(|a| a.rule).collect();
    assert!(linux_rules.contains(&"tokodon"));
    assert!(!linux_rules.contains(&"BytedancePte.Ltd.TikTok_6yccndn6064se"));
    let win_rules: Vec<&str> = social.apps_for(TargetOs::Windows).map(|a| a.rule).collect();
    assert!(win_rules.contains(&"BytedancePte.Ltd.TikTok_6yccndn6064se"));
    assert!(!win_rules.contains(&"org.kde.tokodon"));
}

#[test]
fn parses_common_formats() {
    let text = "\
# a hosts file
127.0.0.1 localhost
0.0.0.0 ads.example.com tracker.example.com
::1 ip6-localhost
||adblock.example^
||withopts.example^$third-party
@@||allowed.example^
! adblock comment
https://www.Some-Site.org/path
*.wild.example
plain.example.net   # trailing comment
not a domain
";
    let (domains, skipped) = parse_domain_list(text);
    assert_eq!(
        domains,
        vec![
            "ads.example.com",
            "tracker.example.com",
            "adblock.example",
            "withopts.example",
            "some-site.org",
            "wild.example",
            "plain.example.net"
        ]
    );
    // localhost line, ip6-localhost line, allow rule, "not a domain"
    assert_eq!(skipped, 4);
}

#[test]
fn parses_large_mixed_list_preserving_order_dedup_and_skipped() {
    let mut text = String::new();
    text.push_str("# header comment\n");
    text.push_str("[Adblock Plus 2.0]\n");
    text.push_str("! comment line\n");
    for i in 0..25_000 {
        if i % 5 == 0 {
            text.push_str(&format!("0.0.0.0 Tracker-{i}.Example.COM\n"));
        } else if i % 5 == 1 {
            text.push_str(&format!("||tracker-{i}.example.com^$third-party\n"));
        } else if i % 5 == 2 {
            text.push_str(&format!(
                "127.0.0.1 tracker-{i}.example.com duplicate-{}.example.com\n",
                i / 5
            ));
        } else if i % 5 == 3 {
            text.push_str(&format!("https://www.tracker-{i}.example.com/path?x=1\n"));
        } else {
            text.push_str(&format!("*.tracker-{i}.example.com # inline comment\n"));
        }
        // Interleave case-insensitive duplicates and skipped lines.
        if i % 100 == 0 {
            text.push_str(&format!("0.0.0.0 tracker-{i}.example.com\n"));
            text.push_str("@@||allowed.example.com^\n");
            text.push_str("0.0.0.0 localhost\n");
            text.push_str("invalid_token_only\n");
        }
    }

    let (domains, skipped) = parse_domain_list(&text);
    // 25_000 unique tracker-* domains + 5_000 unique duplicate-* domains.
    assert_eq!(domains.len(), 30_000);
    assert_eq!(domains[0], "tracker-0.example.com");
    assert_eq!(domains[1], "tracker-1.example.com");
    assert_eq!(domains[2], "tracker-2.example.com");
    assert_eq!(domains[3], "duplicate-0.example.com");
    assert_eq!(domains[4], "tracker-3.example.com");
    assert_eq!(domains[5], "tracker-4.example.com");
    // 250 groups * 3 skipped lines each (allow rule, localhost, invalid_token_only)
    assert_eq!(skipped, 750);
    // All returned domains must be unique and already normalized.
    let unique: BTreeSet<&str> = domains.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), domains.len());
}

#[test]
fn parse_domain_list_with_exceptions_supports_cold_turkey_and_leechblock() {
    let text = "\
# Mixed list with hosts, Adblock, Cold Turkey @@, and LeechBlock +domain
127.0.0.1 localhost
0.0.0.0 ads.example.com tracker.example.com
||adblock.example^$third-party
@@docs.reddit.com
@@||allowed.example^
+mail.google.com
+*.sub.allowed.org
https://www.root-only.org/
youtube.com/shorts
reddit.com/r/*
@@youtube.com/@mitocw
+reddit.com/r/rust
example.com/watch?v=123
youtube.com/shorts#fragment
chrome://settings
file:///etc/hosts
printer.local
sub.localhost
/regex.*pattern/
*wildcard*
plain.example.net # trailing comment
plain.example.net
+mail.google.com
! adblock comment
[Adblock Plus 2.0]
not a domain
";
    let parsed = parse_domain_list_with_exceptions(text);
    assert_eq!(
        parsed.domains,
        vec![
            "ads.example.com",
            "tracker.example.com",
            "adblock.example",
            "root-only.org",
            "youtube.com/shorts",
            "reddit.com/r/*",
            "example.com/watch?v=123",
            "plain.example.net",
        ]
    );
    assert_eq!(
        parsed.exceptions,
        vec![
            "docs.reddit.com",
            "allowed.example",
            "mail.google.com",
            "sub.allowed.org",
            "youtube.com/@mitocw",
            "reddit.com/r/rust",
        ]
    );
    // Skipped: localhost, youtube.com/shorts#fragment, chrome://settings, file:///etc/hosts,
    // printer.local, sub.localhost, /regex.*pattern/, *wildcard*, not a domain
    assert_eq!(parsed.skipped, 9);
}

#[test]
fn parse_domain_list_with_exceptions_preserves_040_path_rules_with_zero_skipped() {
    let text = "youtube.com/shorts\nreddit.com/r/*\n@@youtube.com/@mitocw\n";
    let parsed = parse_domain_list_with_exceptions(text);
    assert_eq!(parsed.domains, vec!["youtube.com/shorts", "reddit.com/r/*"]);
    assert_eq!(parsed.exceptions, vec!["youtube.com/@mitocw"]);
    assert_eq!(parsed.skipped, 0);
}

#[test]
fn parse_competitor_import_cold_turkey_single_block() {
    let ctb = br#"{
        "name": "Social & Video",
        "type": "blacklist",
        "web": [
            "reddit.com",
            "*.twitter.com",
            "@@docs.reddit.com",
            "youtube.com/shorts/*",
            "/.*gaming.*/",
            "chrome://extensions",
            "reddit.com"
        ],
        "exceptions": [
            "mail.google.com",
            "@@docs.reddit.com",
            "reddit.com/r/rust"
        ],
        "win": ["Discord", "Steam", "ab"],
        "windowTitles": ["*YouTube*", "discord"],
        "apps": ["C:\\Program Files\\Steam\\steam.exe", "deepwork-daemon"],
        "schedule": [{"day": "mon", "start": "09:00"}],
        "folders": ["C:\\Games"]
    }"#;

    let imported = parse_competitor_import(ctb).expect("Cold Turkey .ctb should parse");
    assert_eq!(imported.format, CompetitorFormat::ColdTurkey);
    assert_eq!(imported.imported_domains, 3);
    assert_eq!(imported.imported_exceptions, 3);
    assert_eq!(imported.imported_window_titles, 3);
    assert_eq!(imported.imported_apps, 1);
    assert_eq!(imported.imported_usage_limits, 0);
    // Skipped: /.*gaming.*/, chrome://extensions, "ab" (short title), "deepwork-daemon" (protected app),
    // 1 schedule, 1 folder = 6
    assert_eq!(imported.skipped_rules, 6);
    assert_eq!(imported.bundle.format_version, EXPORT_FORMAT_VERSION);
    assert_eq!(imported.bundle.blocks.len(), 1);
    let block = &imported.bundle.blocks[0];
    assert_eq!(block.config.name, "Social & Video");
    assert_eq!(block.config.website_mode, WebsiteMode::Block);
    assert_eq!(
        block.config.websites,
        vec!["reddit.com", "twitter.com", "youtube.com/shorts/*"]
    );
    assert_eq!(
        block.config.website_exceptions,
        vec!["docs.reddit.com", "mail.google.com", "reddit.com/r/rust"]
    );
    assert_eq!(
        block.config.window_titles,
        vec!["Discord", "Steam", "*YouTube*"]
    );
    assert_eq!(
        block.config.apps,
        vec!["C:\\Program Files\\Steam\\steam.exe"]
    );
    crate::model::validate_config_at(block.config.clone(), 0.0)
        .expect("imported Cold Turkey block must pass daemon validation");
}

#[test]
fn parse_competitor_import_cold_turkey_apps_and_window_titles_only_block() {
    let ctb = br#"{
        "name": "Gaming Apps",
        "windowTitles": ["*Steam*", "Epic Games"],
        "apps": ["steam", "lutris"]
    }"#;

    let imported = parse_competitor_import(ctb)
        .expect("Cold Turkey block with only apps/window titles should parse");
    assert_eq!(imported.format, CompetitorFormat::ColdTurkey);
    assert_eq!(imported.bundle.blocks.len(), 1);
    assert_eq!(imported.imported_domains, 0);
    assert_eq!(imported.imported_exceptions, 0);
    assert_eq!(imported.imported_window_titles, 2);
    assert_eq!(imported.imported_apps, 2);
    assert_eq!(imported.skipped_rules, 0);
    let block = &imported.bundle.blocks[0];
    assert!(block.config.websites.is_empty());
    assert_eq!(block.config.window_titles, vec!["*Steam*", "Epic Games"]);
    assert_eq!(block.config.apps, vec!["steam", "lutris"]);
    crate::model::validate_config_at(block.config.clone(), 0.0)
        .expect("apps/window-titles-only block must pass daemon validation");
}

#[test]
fn parse_competitor_import_cold_turkey_multi_block_and_whitelist() {
    let ctb = br#"{
        "blocks": {
            "Distractions": {
                "web": ["facebook.com", "@@developers.facebook.com"]
            },
            "Work Allowlist": {
                "type": "whitelist",
                "web": ["docs.rs", "github.com"],
                "exceptions": ["ignored.example.com"]
            }
        }
    }"#;

    let imported = parse_competitor_import(ctb).expect("multi-block Cold Turkey should parse");
    assert_eq!(imported.format, CompetitorFormat::ColdTurkey);
    assert_eq!(imported.bundle.blocks.len(), 2);
    assert_eq!(imported.imported_domains, 3);
    assert_eq!(imported.imported_exceptions, 1);
    assert_eq!(imported.skipped_rules, 1);
    let allow_block = imported
        .bundle
        .blocks
        .iter()
        .find(|b| b.config.name == "Work Allowlist")
        .expect("Work Allowlist block");
    assert_eq!(allow_block.config.website_mode, WebsiteMode::Allow);
    assert_eq!(allow_block.config.websites, vec!["docs.rs", "github.com"]);
    assert!(allow_block.config.website_exceptions.is_empty());
}

#[test]
fn parse_competitor_import_leechblock_options() {
    let options = b"\xEF\xBB\xBFnumSets=5\r\n\
setName1=Social Media\r\n\
sites1=facebook.com *.reddit.com +developers.facebook.com +reddit.com/r/rust youtube.com/shorts/* *\r\n\
times1=0900-1700\r\n\
limitMins1=30\r\n\
regexpBlock1=.*shorts.*\r\n\
setName2=Unused Set\r\n\
sites2=\r\n\
times2=0900-1700\r\n\
limitMins2=15\r\n\
setName3=\r\n\
sites3=news.ycombinator.com +docs.ycombinator.com\r\n\
limitMins3=2000\r\n\
limitPeriod3=86400\r\n\
regexpAllow3=^https://ok\\.example/\r\n\
setName4=Hourly Limit\r\n\
sites4=twitch.tv\r\n\
limitMins4=15\r\n\
limitPeriod4=3600\r\n\
setName5=Invalid Limit\r\n\
sites5=vimeo.com\r\n\
limitMins5=not-a-number\r\n";

    let imported = parse_competitor_import(options).expect("LeechBlockOptions.txt should parse");
    assert_eq!(imported.format, CompetitorFormat::LeechBlock);
    assert_eq!(imported.bundle.blocks.len(), 4);
    assert_eq!(imported.imported_domains, 6);
    assert_eq!(imported.imported_exceptions, 3);
    assert_eq!(imported.imported_usage_limits, 2);
    // Set 1 skipped: *, times1, regexpBlock1 = 3
    // Set 2 unused (sites2 empty) -> 0
    // Set 3 skipped: regexpAllow3 = 1 (limitMins3=2000 with limitPeriod3=86400 clamped to 1440)
    // Set 4 skipped: hourly limitPeriod4=3600 -> 1
    // Set 5 skipped: invalid limitMins5 -> 1
    assert_eq!(imported.skipped_rules, 6);

    let b1 = &imported.bundle.blocks[0];
    assert_eq!(b1.config.name, "Social Media");
    assert_eq!(
        b1.config.websites,
        vec!["facebook.com", "reddit.com", "youtube.com/shorts/*"]
    );
    assert_eq!(
        b1.config.website_exceptions,
        vec!["developers.facebook.com", "reddit.com/r/rust"]
    );
    assert!(b1.config.usage_limit_enabled);
    assert_eq!(b1.config.usage_limit_minutes, 30);

    let b2 = &imported.bundle.blocks[1];
    assert_eq!(b2.config.name, "LeechBlock Set 3");
    assert_eq!(b2.config.websites, vec!["news.ycombinator.com"]);
    assert_eq!(b2.config.website_exceptions, vec!["docs.ycombinator.com"]);
    assert!(b2.config.usage_limit_enabled);
    assert_eq!(b2.config.usage_limit_minutes, 24 * 60);

    let b3 = &imported.bundle.blocks[2];
    assert_eq!(b3.config.name, "Hourly Limit");
    assert!(!b3.config.usage_limit_enabled);
    assert_eq!(b3.config.usage_limit_minutes, 0);

    let b4 = &imported.bundle.blocks[3];
    assert_eq!(b4.config.name, "Invalid Limit");
    assert!(!b4.config.usage_limit_enabled);
    assert_eq!(b4.config.usage_limit_minutes, 0);

    for b in &imported.bundle.blocks {
        crate::model::validate_config_at(b.config.clone(), 0.0)
            .expect("imported LeechBlock block must pass daemon validation");
    }
}

#[test]
fn parse_competitor_import_rejects_malformed_and_unknown_inputs() {
    assert!(parse_competitor_import(b"not json or leechblock").is_err());
    assert!(parse_competitor_import(br#"{"foo": "bar"}"#).is_err());
    // Native ExportBundle (even malformed) must not be misidentified as Cold Turkey.
    assert!(parse_competitor_import(br#"{"format_version": 1, "web": ["a.com"]}"#).is_err());
    // Competitor export with only unsupported rules returns an error.
    let only_unsupported = br#"{"name": "Empty", "web": ["chrome://settings", "/regex/"]}"#;
    let err = parse_competitor_import(only_unsupported).unwrap_err();
    assert!(
        err.contains("2 unsupported rules skipped"),
        "unexpected: {err}"
    );
}

#[test]
fn parse_website_import_bytes_flattens_ctb_and_falls_back_to_text() {
    let ctb = br#"{
        "name": "Social",
        "web": ["reddit.com", "@@docs.reddit.com", "youtube.com/shorts", "/regex/"],
        "windowTitles": ["Discord"],
        "apps": ["steam"]
    }"#;
    let parsed = parse_website_import_bytes(ctb);
    assert_eq!(parsed.domains, vec!["reddit.com", "youtube.com/shorts"]);
    assert_eq!(parsed.exceptions, vec!["docs.reddit.com"]);
    assert_eq!(parsed.skipped, 1);
    assert_eq!(parsed.ignored_window_titles, 1);
    assert_eq!(parsed.ignored_apps, 1);
    assert_eq!(parsed.ignored_usage_limits, 0);

    let lb = b"setName1=Video\nsites1=youtube.com/shorts\nlimitMins1=20\n";
    let parsed = parse_website_import_bytes(lb);
    assert_eq!(parsed.domains, vec!["youtube.com/shorts"]);
    assert!(parsed.exceptions.is_empty());
    assert_eq!(parsed.skipped, 0);
    assert_eq!(parsed.ignored_usage_limits, 1);

    let text = b"example.com\n+allowed.example.com\n@@other.example.com\n";
    let parsed = parse_website_import_bytes(text);
    assert_eq!(parsed.domains, vec!["example.com"]);
    assert_eq!(
        parsed.exceptions,
        vec!["allowed.example.com", "other.example.com"]
    );
    assert_eq!(parsed.skipped, 0);
    assert_eq!(parsed.ignored_window_titles, 0);
    assert_eq!(parsed.ignored_apps, 0);
    assert_eq!(parsed.ignored_usage_limits, 0);
}

#[test]
fn validate_remote_list_url_accepts_https_and_rejects_unsafe() {
    assert_eq!(
        validate_remote_list_url("  https://example.com/hosts.txt  ")
            .unwrap()
            .normalized,
        "https://example.com/hosts.txt"
    );
    assert_eq!(
        validate_remote_list_url("https://blocklist.example.org:8443/list.txt?v=1")
            .unwrap()
            .normalized,
        "https://blocklist.example.org:8443/list.txt?v=1"
    );

    for bad in [
        "",
        "http://example.com/hosts.txt",
        "file:///etc/hosts",
        "ftp://example.com/hosts.txt",
        "https://user:pass@example.com/hosts.txt",
        "https://example.com/has space.txt",
        "https://localhost/hosts.txt",
        "https://sub.localhost/hosts.txt",
        "https://printer.local/hosts.txt",
        "https://127.0.0.1/hosts.txt",
        "https://169.254.169.254/latest/meta-data",
        "https://0.0.0.0/hosts.txt",
        "https://[::1]/hosts.txt",
        "https://[fe80::1]/hosts.txt",
        "https://[::ffff:127.0.0.1]/hosts.txt",
        "https://example.com:99999/hosts.txt",
        "https:///no-host.txt",
    ] {
        assert!(
            validate_remote_list_url(bad).is_err(),
            "expected URL to be rejected: {bad}"
        );
    }
}

#[test]
fn is_forbidden_ip_blocks_loopback_link_local_and_unspecified() {
    use std::net::IpAddr;

    for ip in [
        "127.0.0.1",
        "127.255.0.1",
        "169.254.169.254",
        "0.0.0.0",
        "::1",
        "::",
        "fe80::1",
        "febf::1234",
        "::ffff:127.0.0.1",
        "::ffff:169.254.1.1",
    ] {
        let addr: IpAddr = ip.parse().unwrap();
        assert!(is_forbidden_ip(addr), "expected forbidden IP: {ip}");
    }

    for ip in [
        "93.184.216.34",
        "1.1.1.1",
        "2606:2800:220:1:248:1893:25c8:1946",
    ] {
        let addr: IpAddr = ip.parse().unwrap();
        assert!(!is_forbidden_ip(addr), "expected allowed IP: {ip}");
    }
}

#[test]
fn read_bounded_enforces_byte_limit() {
    let exact = vec![b'a'; 16];
    assert_eq!(read_bounded(&exact[..], 16).unwrap(), exact);

    let under = b"example.com\n";
    assert_eq!(read_bounded(&under[..], 16).unwrap(), under);

    let over = [b'a'; 17];
    let err = read_bounded(&over[..], 16).unwrap_err();
    assert!(err.contains("size limit"), "unexpected error: {err}");
}

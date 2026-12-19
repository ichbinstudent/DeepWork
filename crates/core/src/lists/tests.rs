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

use super::*;
use crate::model::normalize_app;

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

use super::super::*;
use super::{MON, block, ts};

#[test]
fn skip_suppresses_schedule() {
    let mut b = block(BlockConfig {
        schedule: vec![[0, WEEK_MINUTES]],
        schedule_enabled: true,
        ..Default::default()
    });
    let now = ts(2026, 11, MON, 12, 0);
    assert!(b.enforcing(now));
    b.rt.skip_until = now + 60.0;
    assert!(!b.enforcing(now));
    assert!(b.enforcing(now + 61.0));
}

#[test]
fn pomodoro_cycles() {
    let mut b = block(BlockConfig {
        break_every: 25,
        break_length: 5,
        ..Default::default()
    });
    b.rt.session_start = 0.0 + 1.0;
    b.rt.session_until = 1.0 + 7200.0;
    assert_eq!(b.pomodoro(1.0 + 60.0), Some((false, 24.0 * 60.0)));
    assert!(b.on_break(1.0 + 26.0 * 60.0));
    assert!(!b.enforcing(1.0 + 26.0 * 60.0));
    assert!(b.enforcing(1.0 + 31.0 * 60.0));
}

#[test]
fn allowance_accounting() {
    let mut b = block(BlockConfig {
        allowance_minutes: 10,
        ..Default::default()
    });
    let now = ts(2026, 11, MON, 12, 0);
    assert_eq!(b.allowance_left(now), 600.0);
    b.rt.allowance_used.insert(today_key(now), 540.0);
    assert_eq!(b.allowance_left(now), 60.0);
    assert_eq!(b.allowance_left(now + DAY), 600.0);
}

#[test]
fn filter_lists() {
    let base = validate_config(BlockConfig {
        websites: vec!["reddit.com".into(), "example.org".into()],
        lists: vec!["social".into()],
        ..Default::default()
    })
    .unwrap();
    assert!(base.effective_websites().contains("instagram.com"));
    assert!(base.effective_websites().contains("example.org"));
    assert!(!base.blocks_nothing());
    assert!(
        validate_config(BlockConfig {
            lists: vec!["nope".into()],
            ..Default::default()
        })
        .is_err()
    );
    // reddit.com is still covered by the social list, so dropping it is fine
    let mut w = base.clone();
    w.websites = vec!["example.org".into()];
    assert!(weakening_reasons(&base, &w, false).is_empty());
    // dropping the list is not
    let mut w = base.clone();
    w.lists.clear();
    assert_eq!(
        weakening_reasons(&base, &w, false),
        vec!["remove websites", "remove applications"]
    );
    // adding one is
    let mut w = base.clone();
    w.lists.push("games".into());
    assert!(weakening_reasons(&base, &w, false).is_empty());
    assert!(w.effective_apps().iter().any(|a| a == "steam"));
}

#[test]
fn block_config_defaults_to_random_lock_and_preserves_persisted_none() {
    assert_eq!(BlockConfig::default().lock, LockKind::Random);

    let explicit_none: BlockConfig =
        serde_json::from_str(r#"{"name":"Unlocked","lock":"none"}"#).unwrap();
    assert_eq!(explicit_none.lock, LockKind::None);

    let legacy_omitted: BlockConfig = serde_json::from_str(r#"{"name":"Legacy"}"#).unwrap();
    assert_eq!(legacy_omitted.lock, LockKind::None);
    assert_eq!(legacy_omitted.website_mode, WebsiteMode::Block);
    assert!(legacy_omitted.website_exceptions.is_empty());
}

#[test]
fn website_allowlist_and_exceptions_behavior() {
    // Allowlist mode with empty domain list still blocks (does not count as empty).
    let empty_allow = BlockConfig {
        website_mode: WebsiteMode::Allow,
        websites: vec![],
        ..Default::default()
    };
    assert!(!empty_allow.blocks_nothing());
    assert!(empty_allow.effective_websites().is_empty());
    assert_eq!(empty_allow.allowed_websites(), Some(&[][..]));

    // Allowlist mode keeps included filter list websites in effective_websites (denied).
    let allow_with_list = BlockConfig {
        website_mode: WebsiteMode::Allow,
        websites: vec!["docs.rs".into(), "rust-lang.org".into()],
        lists: vec!["social".into()],
        ..Default::default()
    };
    let eff = allow_with_list.effective_websites();
    assert!(!eff.contains("docs.rs"));
    assert!(eff.contains("instagram.com"));

    // Block mode subtracts website_exceptions (including subdomains) from filter lists.
    let social_with_exception = BlockConfig {
        website_mode: WebsiteMode::Block,
        lists: vec!["social".into()],
        website_exceptions: vec!["instagram.com".into()],
        ..Default::default()
    };
    let eff = social_with_exception.effective_websites();
    assert!(!eff.contains("instagram.com"));
    assert!(eff.contains("facebook.com"));

    // Hardcore blocks never allow website_exceptions to exclude HARDCORE_LIST domains.
    let vpn_domain = crate::lists::get(HARDCORE_LIST).unwrap().websites[0];
    let hardcore = BlockConfig {
        lock: LockKind::Hardcore,
        website_mode: WebsiteMode::Block,
        lists: vec!["social".into()],
        website_exceptions: vec![vpn_domain.into(), "instagram.com".into()],
        ..Default::default()
    };
    let eff = hardcore.effective_websites();
    assert!(
        eff.contains(vpn_domain),
        "hardcore VPN domain must remain blocked"
    );
    assert!(
        !eff.contains("instagram.com"),
        "non-hardcore exception still applies"
    );
}

#[test]
fn effective_websites_handles_subdomain_exceptions_and_hardcore_lists() {
    let vpn_domain = crate::lists::get(HARDCORE_LIST).unwrap().websites[0];
    let cfg = BlockConfig {
        lock: LockKind::Hardcore,
        website_mode: WebsiteMode::Block,
        websites: vec![
            "example.com".into(),
            "sub.example.com".into(),
            "deep.sub.example.com".into(),
            "notexample.com".into(),
            format!("sub.{vpn_domain}"),
        ],
        lists: vec!["social".into()],
        website_exceptions: vec!["example.com".into(), vpn_domain.into()],
        ..Default::default()
    };

    let eff = cfg.effective_websites();
    assert!(!eff.contains("example.com"));
    assert!(!eff.contains("sub.example.com"));
    assert!(!eff.contains("deep.sub.example.com"));
    assert!(eff.contains("notexample.com"));
    assert!(eff.contains(vpn_domain));
    assert!(!eff.contains(&format!("sub.{vpn_domain}")));
    assert!(eff.contains("facebook.com"));
}

#[test]
fn blocks_nothing_matches_effective_sets_across_modes_exceptions_and_hardcore() {
    let assert_matches_reference = |label: &str, cfg: &BlockConfig| {
        let expected = cfg.effective_websites().is_empty()
            && cfg.allowed_websites().is_none()
            && cfg.effective_apps().is_empty()
            && cfg.allowed_apps().is_none();
        assert_eq!(cfg.blocks_nothing(), expected, "mismatch for case: {label}");
    };

    // Empty default block blocks nothing.
    let empty = BlockConfig::default();
    assert!(empty.blocks_nothing());
    assert_matches_reference("empty default", &empty);

    // Empty allowlists still block everything not listed.
    let empty_web_allow = BlockConfig {
        website_mode: WebsiteMode::Allow,
        ..Default::default()
    };
    assert!(!empty_web_allow.blocks_nothing());
    assert_matches_reference("empty website allowlist", &empty_web_allow);

    let empty_app_allow = BlockConfig {
        app_mode: AppMode::Allow,
        ..Default::default()
    };
    assert!(!empty_app_allow.blocks_nothing());
    assert_matches_reference("empty app allowlist", &empty_app_allow);

    let empty_both_allow = BlockConfig {
        website_mode: WebsiteMode::Allow,
        app_mode: AppMode::Allow,
        ..Default::default()
    };
    assert!(!empty_both_allow.blocks_nothing());
    assert_matches_reference("empty website and app allowlist", &empty_both_allow);

    // Websites all covered by website_exceptions (exact and subdomain) -> blocks nothing.
    let all_excepted = BlockConfig {
        websites: vec![
            "example.com".into(),
            "sub.example.com".into(),
            "news.org".into(),
        ],
        website_exceptions: vec!["example.com".into(), "news.org".into()],
        ..Default::default()
    };
    assert!(all_excepted.blocks_nothing());
    assert_matches_reference("all websites excepted", &all_excepted);

    // Hardcore lock ignores website_exceptions for HARDCORE_LIST, so it still blocks.
    let all_excepted_hardcore = BlockConfig {
        lock: LockKind::Hardcore,
        ..all_excepted.clone()
    };
    assert!(!all_excepted_hardcore.blocks_nothing());
    assert_matches_reference(
        "all websites excepted with hardcore",
        &all_excepted_hardcore,
    );

    // Partially excepted websites still block.
    let partially_excepted = BlockConfig {
        websites: vec!["example.com".into(), "other.com".into()],
        website_exceptions: vec!["example.com".into()],
        ..Default::default()
    };
    assert!(!partially_excepted.blocks_nothing());
    assert_matches_reference("partially excepted websites", &partially_excepted);

    // All websites excepted but an app is configured -> still blocks.
    let excepted_with_app = BlockConfig {
        apps: vec!["steam".into()],
        ..all_excepted.clone()
    };
    assert!(!excepted_with_app.blocks_nothing());
    assert_matches_reference("excepted websites with app", &excepted_with_app);

    // Unknown filter list id -> blocks nothing.
    let unknown_list = BlockConfig {
        lists: vec!["nonexistent-list-id".into()],
        ..Default::default()
    };
    assert!(unknown_list.blocks_nothing());
    assert_matches_reference("unknown filter list", &unknown_list);

    // Every built-in filter list with all of its websites excepted (normal & hardcore).
    for list in crate::lists::LISTS {
        let exceptions: Vec<String> = list.websites.iter().map(|s| (*s).to_string()).collect();
        let cfg = BlockConfig {
            lists: vec![list.id.into()],
            website_exceptions: exceptions.clone(),
            ..Default::default()
        };
        assert_matches_reference(&format!("list {} excepted normal", list.id), &cfg);
        assert_eq!(cfg.blocks_nothing(), list.apps.is_empty());

        let hardcore_cfg = BlockConfig {
            lock: LockKind::Hardcore,
            ..cfg
        };
        assert_matches_reference(
            &format!("list {} excepted hardcore", list.id),
            &hardcore_cfg,
        );
        assert!(!hardcore_cfg.blocks_nothing());
    }
}

#[test]
fn path_exceptions_keep_parent_domain_in_effective_websites_and_blocks_nothing_false() {
    let cfg = BlockConfig {
        websites: vec!["youtube.com".into(), "reddit.com/r/all".into()],
        website_exceptions: vec!["youtube.com/@mitocw".into()],
        ..Default::default()
    };
    let eff = cfg.effective_websites();
    assert!(eff.contains("youtube.com"));
    assert!(eff.contains("reddit.com/r/all"));
    assert!(!cfg.blocks_nothing());

    // A bare domain exception still excludes path rules under that domain.
    let excluded_path = BlockConfig {
        websites: vec!["reddit.com/r/all".into()],
        website_exceptions: vec!["reddit.com".into()],
        ..Default::default()
    };
    assert!(excluded_path.effective_websites().is_empty());
    assert!(excluded_path.blocks_nothing());
}

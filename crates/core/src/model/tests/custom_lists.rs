use super::*;

fn sample_custom_list(id: &str, websites: &[&str]) -> CustomList {
    CustomList {
        id: id.into(),
        name: "My List".into(),
        websites: websites.iter().map(|s| (*s).into()).collect(),
        source_url: None,
        last_refreshed: None,
    }
}

#[test]
fn custom_list_validation_normalizes_and_checks_constraints() {
    let raw = CustomList {
        id: new_custom_list_id(),
        name: "  News & Feeds  ".into(),
        websites: vec![
            "https://www.Example.COM/".into(),
            "example.com".into(),
            "news.ycombinator.com".into(),
        ],
        source_url: Some("  https://example.com/list.txt ".into()),
        last_refreshed: Some(1_700_000_000.0),
    };
    assert!(is_custom_list_id(&raw.id));
    let clean = validate_custom_list(raw).unwrap();
    assert_eq!(clean.name, "News & Feeds");
    assert_eq!(clean.websites, vec!["example.com", "news.ycombinator.com"]);
    assert_eq!(
        clean.source_url.as_deref(),
        Some("https://example.com/list.txt")
    );

    // Rejects missing custom: prefix.
    let bad_id = sample_custom_list("social", &["example.com"]);
    assert!(validate_custom_list(bad_id).is_err());

    // Blank name defaults to "Untitled list".
    let mut blank_name = sample_custom_list("custom:abc123", &["example.com"]);
    blank_name.name = "   ".into();
    assert_eq!(
        validate_custom_list(blank_name).unwrap().name,
        "Untitled list"
    );

    // Rejects non-HTTPS source URL.
    let mut bad_url = sample_custom_list("custom:abc123", &["example.com"]);
    bad_url.source_url = Some("http://example.com/list.txt".into());
    assert!(validate_custom_list(bad_url).is_err());

    // Blank source URL normalizes to None.
    let mut blank_url = sample_custom_list("custom:abc123", &["example.com"]);
    blank_url.source_url = Some("   ".into());
    assert_eq!(validate_custom_list(blank_url).unwrap().source_url, None);
}

#[test]
fn custom_lists_resolve_in_block_validation_and_effective_websites() {
    let custom = vec![sample_custom_list(
        "custom:distractions",
        &["news.ycombinator.com", "lobste.rs"],
    )];

    let cfg = BlockConfig {
        name: "Focus".into(),
        lists: vec!["custom:distractions".into()],
        websites: vec!["reddit.com".into()],
        ..Default::default()
    };

    // Without custom lists, validation rejects the unknown list id.
    assert!(validate_config_with_lists_at(cfg.clone(), &[], 0.0).is_err());

    // With custom lists, validation succeeds and resolves effective websites.
    let valid = validate_config_with_lists_at(cfg, &custom, 0.0).unwrap();
    assert!(!valid.blocks_nothing_with(&custom));
    let expected: std::collections::BTreeSet<String> =
        ["lobste.rs", "news.ycombinator.com", "reddit.com"]
            .into_iter()
            .map(String::from)
            .collect();
    assert_eq!(valid.effective_websites_with(&custom), expected);

    // A block referencing only an empty custom list blocks nothing.
    let empty_custom = vec![sample_custom_list("custom:empty", &[])];
    let empty_cfg = BlockConfig {
        name: "Empty".into(),
        lists: vec!["custom:empty".into()],
        ..Default::default()
    };
    let valid_empty = validate_config_with_lists_at(empty_cfg, &empty_custom, 0.0).unwrap();
    assert!(valid_empty.blocks_nothing_with(&empty_custom));
}

#[test]
fn custom_list_weakening_detects_removals_and_allows_additions() {
    let old_list = sample_custom_list("custom:news", &["a.com", "b.com"]);
    let added = sample_custom_list("custom:news", &["a.com", "b.com", "c.com"]);
    let removed = sample_custom_list("custom:news", &["a.com"]);

    let cfg = BlockConfig {
        name: "News".into(),
        lists: vec!["custom:news".into()],
        ..Default::default()
    };
    let old_lists = vec![old_list];
    let added_lists = vec![added];
    let removed_lists = vec![removed];

    assert!(!custom_list_update_weakens_block(
        &cfg,
        &old_lists,
        &added_lists
    ));
    assert!(custom_list_update_weakens_block(
        &cfg,
        &old_lists,
        &removed_lists
    ));

    // If the removed domain is also directly listed on the block, it is not weakened.
    let cfg_with_direct = BlockConfig {
        name: "News".into(),
        lists: vec!["custom:news".into()],
        websites: vec!["b.com".into()],
        ..Default::default()
    };
    assert!(!custom_list_update_weakens_block(
        &cfg_with_direct,
        &old_lists,
        &removed_lists
    ));
}

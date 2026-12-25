use super::*;

fn list(id: &str, websites: &[&str]) -> CustomList {
    let websites = websites.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    make!(CustomList, id: id, name: "My List", websites: websites)
}

#[test]
fn custom_lists_are_cleaned_up() {
    let valid = |json: &str| validate_custom_list(changed(&list("custom:abc", &["a.com"]), json));
    let clean = valid(
        r#""name": "  News & Feeds  ", "websites": ["https://www.A.COM/", "a.com", "b.org"],
           "source_url": "  https://a.com/list.txt ", "last_refreshed": 1.0"#,
    );
    let clean = clean.unwrap();
    assert_eq!(
        (clean.name.as_str(), clean.websites),
        ("News & Feeds", vec!["a.com".into(), "b.org".into()])
    );
    assert_eq!(clean.source_url.as_deref(), Some("https://a.com/list.txt"));
    assert_eq!(valid(r#""name": "  ""#).unwrap().name, "Untitled list");
    assert_eq!(valid(r#""source_url": "  ""#).unwrap().source_url, None);
    assert!(valid(r#""source_url": "http://a.com/list.txt""#).is_err());

    assert!(is_custom_list_id(&new_custom_list_id()));
    assert!(valid(r#""id": "social""#).is_err());
}

#[test]
fn blocks_with_custom_lists() {
    let lists = [
        list("custom:news", &["a.com", "b.org"]),
        list("custom:empty", &[]),
    ];
    let valid = |lists: &[CustomList], json: &str| {
        validate_config_with_lists_at(changed(&BlockConfig::default(), json), lists, 0.0)
    };
    let news = r#""lists": ["custom:news"], "websites": ["reddit.com"]"#;
    assert!(valid(&[], news).is_err());
    let news = valid(&lists, news).unwrap();
    assert!(!news.blocks_nothing_with(&lists));
    assert!(
        news.effective_websites_with(&lists)
            .iter()
            .eq(["a.com", "b.org", "reddit.com"])
    );
    assert!(
        valid(&lists, r#""lists": ["custom:empty"]"#)
            .unwrap()
            .blocks_nothing_with(&lists)
    );
}

#[test]
fn shorter_custom_lists_weaken_blocks() {
    let weaker = |websites: &[&str], own: &[&str]| {
        let own = own.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let config = make!(BlockConfig, lists: ["custom:news"], websites: own);
        let old = [list("custom:news", &["a.com", "b.org"])];
        custom_list_update_weakens_block(&config, &old, &[list("custom:news", websites)])
    };
    assert!(!weaker(&["a.com", "b.org", "c.net"], &[]));
    assert!(weaker(&["a.com"], &[]));
    // Unless the block has the website itself.
    assert!(!weaker(&["a.com"], &["b.org"]));
}

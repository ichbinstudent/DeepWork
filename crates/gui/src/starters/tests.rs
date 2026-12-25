use std::collections::BTreeSet;

use deepwork_core::lists;
use deepwork_core::model::{COLORS, LockKind};
use deepwork_core::protocol::Capabilities;

use super::*;

#[test]
fn all_starter_list_ids_exist_in_builtin_lists() {
    assert!(
        (3..=4).contains(&STARTERS.len()),
        "expected 3 to 4 starter templates, found {}",
        STARTERS.len()
    );
    let mut ids = BTreeSet::new();
    for t in STARTERS {
        assert!(!t.id.is_empty(), "starter id must not be empty");
        assert!(ids.insert(t.id), "duplicate starter id '{}'", t.id);
        assert!(
            !t.name.is_empty(),
            "starter '{}' name must not be empty",
            t.id
        );
        assert!(
            !t.description.is_empty(),
            "starter '{}' description must not be empty",
            t.id
        );
        assert!(
            COLORS.contains(&t.color),
            "starter '{}' uses unknown color '{}'",
            t.id,
            t.color
        );
        assert!(
            !t.lists.is_empty(),
            "starter '{}' must reference at least one filter list",
            t.id
        );
        let mut seen_lists = BTreeSet::new();
        for list_id in t.lists {
            assert!(
                lists::get(list_id).is_some(),
                "starter '{}' references unknown filter list '{}'",
                t.id,
                list_id
            );
            assert!(
                seen_lists.insert(*list_id),
                "starter '{}' duplicates filter list '{}'",
                t.id,
                list_id
            );
        }
    }
}

#[test]
fn starter_block_config_uses_unlocked_list_references() {
    for t in STARTERS {
        let cfg = t.to_block_config();
        assert_eq!(cfg.name, t.name);
        assert_eq!(cfg.color, t.color);
        assert_eq!(
            cfg.lock,
            LockKind::None,
            "starter '{}' must default to LockKind::None",
            t.id
        );
        assert!(
            cfg.websites.is_empty(),
            "starter '{}' should reference lists instead of raw websites",
            t.id
        );
        assert!(
            cfg.apps.is_empty(),
            "starter '{}' should reference lists instead of raw apps",
            t.id
        );
        let expected_lists: Vec<String> = t.lists.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(cfg.lists, expected_lists);
        assert!(
            !cfg.blocks_nothing_with(&[]),
            "starter '{}' must block at least one website or app",
            t.id
        );
    }
}

#[test]
fn starter_summaries_and_availability_respect_capabilities() {
    let full = Capabilities::all("Linux");
    let full_templates = available_templates(&full);
    assert_eq!(full_templates.len(), STARTERS.len());

    let distractions = STARTERS.iter().find(|t| t.id == "distractions").unwrap();
    let d_cfg = distractions.to_block_config();
    let d_summary = distractions.summary(&full);
    assert!(
        d_summary.contains(&format!("{} website", d_cfg.effective_websites().len())),
        "expected website count in '{d_summary}'"
    );
    assert!(
        d_summary.contains(&format!(
            "· {} app",
            d_cfg.counted_apps(TargetOs::current()).len()
        )),
        "expected app count in '{d_summary}'"
    );

    // Websites-only OS: Offline Writing (browsers app-only) is excluded,
    // and remaining summaries omit app counts.
    let web_only = Capabilities {
        websites: true,
        apps: false,
        ..Capabilities::all("macOS")
    };
    let web_templates = available_templates(&web_only);
    assert!(web_templates.iter().all(|t| t.id != "offline_writing"));
    assert_eq!(web_templates.len(), 3);
    for t in web_templates {
        let summary = t.summary(&web_only);
        assert!(
            summary.contains("website"),
            "expected websites in '{summary}'"
        );
        assert!(!summary.contains("app"), "unexpected apps in '{summary}'");
    }

    // Apps-only OS: Offline Writing is included and summaries omit websites.
    let apps_only = Capabilities {
        websites: false,
        apps: true,
        ..Capabilities::all("test")
    };
    let app_templates = available_templates(&apps_only);
    assert!(app_templates.iter().any(|t| t.id == "offline_writing"));
    for t in app_templates {
        let summary = t.summary(&apps_only);
        assert!(summary.contains("app"), "expected apps in '{summary}'");
        assert!(
            !summary.contains("website"),
            "unexpected websites in '{summary}'"
        );
    }

    // Neither supported: no templates available.
    let none = Capabilities {
        websites: false,
        apps: false,
        ..Capabilities::all("test")
    };
    assert!(available_templates(&none).is_empty());
}

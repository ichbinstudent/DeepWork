use super::*;

#[test]
fn app_modes_keep_separate_drafts() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            apps: vec!["steam".into()],
            ..Default::default()
        },
        false,
    );
    assert!(draft.set_app_mode(AppMode::Allow));
    assert!(draft.config.apps.is_empty());
    const ALLOW_UPPER: &str = if cfg!(target_os = "linux") {
        "/usr/bin/Heptabase"
    } else {
        "Heptabase"
    };
    const ALLOW_LOWER: &str = if cfg!(target_os = "linux") {
        "/usr/bin/heptabase"
    } else {
        "heptabase"
    };
    draft.add_apps(&[ALLOW_UPPER.into()]).unwrap();
    draft.add_apps(&[ALLOW_LOWER.into()]).unwrap();
    assert!(draft.set_app_mode(AppMode::Block));
    assert_eq!(draft.config.apps, ["steam"]);
    assert!(draft.set_app_mode(AppMode::Allow));
    assert_eq!(draft.config.apps, [ALLOW_UPPER]);
}

#[test]
fn locked_app_drafts_allow_only_edits_that_keep_the_lock() {
    for mode in [AppMode::Block, AppMode::Allow] {
        let mut draft = BlockDraft::new(
            BlockConfig {
                apps: vec!["steam".into()],
                app_mode: mode,
                ..Default::default()
            },
            true,
        );
        let other_mode = if mode == AppMode::Allow {
            AppMode::Block
        } else {
            AppMode::Allow
        };
        assert!(!draft.set_app_mode(other_mode));
        assert_eq!(draft.config.app_mode, mode);
        if mode == AppMode::Allow {
            assert!(draft.add_apps(&["heptabase".into()]).is_err());
            draft.remove_app("steam");
            assert!(draft.config.apps.is_empty());
        } else {
            draft.remove_app("steam");
            assert_eq!(draft.config.apps, ["steam"]);
            draft.add_apps(&["heptabase".into()]).unwrap();
            draft.remove_app("heptabase");
            assert_eq!(draft.config.apps, ["steam"]);
        }
    }
}

#[test]
fn locked_website_drafts_keep_original_sites_and_reject_invalid_batches() {
    let mut draft = BlockDraft::new(
        BlockConfig {
            websites: vec!["example.com".into()],
            ..Default::default()
        },
        true,
    );
    draft.remove_site("example.com");
    draft.clear_sites();
    assert_eq!(draft.config.websites, ["example.com"]);
    assert!(draft.add_sites("example.org !!!!").is_err());
    assert_eq!(draft.config.websites, ["example.com"]);
    assert_eq!(
        draft.import_sites(vec![
            "example.org".into(),
            "example.org".into(),
            "example.com".into()
        ]),
        (1, 0)
    );
    draft.remove_site("example.org");
    assert_eq!(draft.config.websites, ["example.com"]);
}

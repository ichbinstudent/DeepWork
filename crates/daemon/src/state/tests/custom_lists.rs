use super::*;
use deepwork_core::model::{CustomList, MAX_WEBSITES};
use deepwork_core::protocol::ErrorCode;

fn make_daemon() -> Daemon {
    Daemon::fresh()
}

fn create_list(d: &mut Daemon, name: &str, websites: &[&str], url: Option<&str>) -> CustomList {
    let r = d.ok(
        Request::create_list(CustomList {
            id: String::new(),
            name: name.into(),
            websites: websites.iter().map(|s| (*s).into()).collect(),
            source_url: url.map(Into::into),
            last_refreshed: url.map(|_| T),
        }),
        T,
    );
    let id = r.as_str().unwrap().to_string();
    d.p.custom_lists
        .iter()
        .find(|l| l.id == id)
        .cloned()
        .unwrap()
}

fn create_block(d: &mut Daemon, cfg: BlockConfig) -> String {
    let r = d.ok(Request::create(cfg), T);
    r.as_str().unwrap().to_string()
}

#[test]
fn custom_list_shared_by_two_blocks_propagates_updates_to_plan() {
    let mut d = make_daemon();
    let list = create_list(
        &mut d,
        "Distractions",
        &["news.ycombinator.com", "lobste.rs"],
        Some("https://example.com/distractions.txt"),
    );
    assert!(list.id.starts_with("custom:"));

    let b1 = create_block(
        &mut d,
        make!(BlockConfig, name: "Work", lists: [list.id.clone()], lock: LockKind::None),
    );
    let b2 = create_block(
        &mut d,
        make!(
            BlockConfig, name: "Study", lists: [list.id.clone()], websites: ["reddit.com"],
            lock: LockKind::None,
        ),
    );

    d.ok(Request::start(&b1, 30), T);
    let plan = d.step(T);
    assert!(plan.domains.contains("news.ycombinator.com"));
    assert!(plan.domains.contains("lobste.rs"));
    assert!(!plan.domains.contains("slashdot.org"));

    let st: Status = serde_json::from_value(d.handle(Request::status(), T).data).unwrap();
    assert_eq!(st.custom_lists.len(), 1);
    assert_eq!(
        st.blocks
            .iter()
            .find(|b| b.id == b1)
            .unwrap()
            .effective_website_count,
        2
    );
    assert_eq!(
        st.blocks
            .iter()
            .find(|b| b.id == b2)
            .unwrap()
            .effective_website_count,
        3
    );

    // Update the custom list and verify both blocks and active plan reflect the change.
    let mut updated = list.clone();
    updated.websites.push("slashdot.org".into());
    d.ok(Request::update_list(&list.id, updated), T + 10.0);

    let plan2 = d.step(T + 10.0);
    assert!(plan2.domains.contains("slashdot.org"));

    let st2: Status = serde_json::from_value(d.handle(Request::status(), T + 10.0).data).unwrap();
    assert_eq!(
        st2.blocks
            .iter()
            .find(|b| b.id == b1)
            .unwrap()
            .effective_website_count,
        3
    );
    assert_eq!(
        st2.blocks
            .iter()
            .find(|b| b.id == b2)
            .unwrap()
            .effective_website_count,
        4
    );
}

#[test]
fn locked_block_prevents_custom_list_delete_and_domain_removal_but_allows_merge() {
    let mut d = make_daemon();
    let list = create_list(&mut d, "LockedList", &["a.com", "b.com"], None);

    let b1 = create_block(
        &mut d,
        make!(BlockConfig, name: "StrictWork", lists: [list.id.clone()], lock: LockKind::Strict),
    );
    d.ok(Request::start(b1, 60), T);

    // Past the strict undo grace window, the block is locked.
    let locked_t = T + STRICT_UNDO_GRACE + 10.0;

    // Deleting the list while attached to a locked block must fail with ErrorCode::Locked.
    d.refuse(Request::delete_list(&list.id), locked_t, ErrorCode::Locked);

    // Replacing with fewer domains must fail with ErrorCode::Locked.
    d.refuse(
        Request::update_list(
            &list.id,
            CustomList {
                id: list.id.clone(),
                name: "LockedList".into(),
                websites: vec!["a.com".into(), "c.com".into()],
                source_url: None,
                last_refreshed: None,
            },
        ),
        locked_t,
        ErrorCode::Locked,
    );

    // Additive merge_only preserves existing b.com while adding c.com.
    d.ok(
        Request::UpdateCustomList {
            id: list.id.clone(),
            list: CustomList {
                id: list.id.clone(),
                name: "LockedList".into(),
                websites: vec!["a.com".into(), "c.com".into()],
                source_url: None,
                last_refreshed: Some(locked_t + 10.0),
            },
            merge_only: true,
        },
        locked_t + 10.0,
    );
    let saved = d.p.custom_lists.iter().find(|l| l.id == list.id).unwrap();
    assert_eq!(saved.websites, ["a.com", "b.com", "c.com"]);
}

#[test]
fn deleting_custom_list_strips_reference_from_unlocked_blocks() {
    let mut d = make_daemon();
    let list = create_list(&mut d, "Temp", &["a.com"], None);
    let b1 = create_block(
        &mut d,
        make!(
            BlockConfig, name: "Unlocked", lists: [list.id.clone()], websites: ["b.com"],
            lock: LockKind::None,
        ),
    );

    d.ok(Request::delete_list(&list.id), T);

    let st: Status = serde_json::from_value(d.handle(Request::status(), T).data).unwrap();
    assert!(st.custom_lists.is_empty());
    let blk = st.blocks.iter().find(|b| b.id == b1).unwrap();
    assert!(blk.config.lists.is_empty());
    assert_eq!(blk.effective_website_count, 1);
}

#[test]
fn custom_lists_enforce_max_websites_and_total_cap() {
    let mut d = make_daemon();

    // Exceeding MAX_WEBSITES in a single custom list is rejected.
    let too_many: Vec<String> = (0..=MAX_WEBSITES)
        .map(|i| format!("s{i}.example.com"))
        .collect();
    d.refuse(
        Request::create_list(CustomList {
            id: String::new(),
            name: "Huge".into(),
            websites: too_many,
            source_url: None,
            last_refreshed: None,
        }),
        T,
        (),
    );

    // Create custom lists up to MAX_TOTAL_WEBSITES and verify the next overflow is rejected.
    let half = MAX_WEBSITES;
    let mut created = 0usize;
    let mut idx = 0usize;
    while created + half <= MAX_TOTAL_WEBSITES {
        let sites: Vec<String> = (0..half)
            .map(|i| format!("l{idx}-{i}.example.com"))
            .collect();
        d.ok(
            Request::create_list(CustomList {
                id: String::new(),
                name: format!("List {idx}"),
                websites: sites,
                source_url: None,
                last_refreshed: None,
            }),
            T,
        );
        created += half;
        idx += 1;
    }

    let overflow = MAX_TOTAL_WEBSITES - created + 1;
    let extra_sites: Vec<String> = (0..overflow)
        .map(|i| format!("overflow-{i}.example.com"))
        .collect();
    d.refuse(
        Request::create_list(CustomList {
            id: String::new(),
            name: "Overflow".into(),
            websites: extra_sites,
            source_url: None,
            last_refreshed: None,
        }),
        T,
        &*MAX_TOTAL_WEBSITES.to_string(),
    );
}

#[test]
fn persist_config_backward_compat_and_round_trip() {
    use std::sync::{Arc, RwLock};

    use crate::persist::{PersistedConfig, Saver, load};

    // Old config.json without custom_lists deserializes cleanly.
    let old_json = r#"{"blocks":[],"settings":{}}"#;
    let old_cfg: PersistedConfig = serde_json::from_str(old_json).unwrap();
    assert!(old_cfg.custom_lists.is_empty());

    // Round-trip save & load preserves custom_lists.
    let dir = std::env::temp_dir().join(format!(
        "deepwork-custom-list-persist-{}-{}",
        std::process::id(),
        T.to_bits()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");

    let mut d = make_daemon();
    let list = create_list(
        &mut d,
        "Persisted",
        &["example.com"],
        Some("https://example.com/list.txt"),
    );

    let shared = Arc::new(RwLock::new(d));
    let saver = Saver::new(state_path.clone(), shared.clone());
    saver.save_sync(&shared).unwrap();
    drop(saver);

    let loaded = load(&state_path).unwrap();
    assert_eq!(loaded.persisted.custom_lists, vec![list]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_and_import_round_trip_custom_lists() {
    let mut d = make_daemon();
    let list = create_list(
        &mut d,
        "Feeds",
        &["news.ycombinator.com", "lobste.rs"],
        Some("https://example.com/feeds.txt"),
    );
    create_block(
        &mut d,
        make!(BlockConfig, name: "Focus", lists: [list.id.clone()], lock: LockKind::None),
    );

    let exp = d.ok(
        Request::ExportConfig {
            include_stats: false,
        },
        T,
    );
    let bundle: ExportBundle = serde_json::from_value(exp).unwrap();
    assert_eq!(bundle.custom_lists.len(), 1);
    assert_eq!(bundle.custom_lists[0].id, list.id);

    // Import into a fresh daemon in Merge mode.
    let mut d2 = make_daemon();
    let imp = d2.ok(Request::import(bundle.clone(), ImportMode::Merge, false), T);
    let report: ImportReport = serde_json::from_value(imp).unwrap();
    assert_eq!(report.custom_lists_added, 1);
    assert_eq!(report.blocks_added, 1);

    let st: Status = serde_json::from_value(d2.handle(Request::status(), T).data).unwrap();
    assert_eq!(st.custom_lists.len(), 1);
    assert_eq!(st.blocks.len(), 1);
    assert_eq!(st.blocks[0].effective_website_count, 2);

    // Re-importing identical bundle in Merge mode skips unchanged custom list.
    let imp_same = d2.ok(
        Request::import(bundle.clone(), ImportMode::Merge, false),
        T + 5.0,
    );
    let report_same: ImportReport = serde_json::from_value(imp_same).unwrap();
    assert_eq!(report_same.custom_lists_skipped, 1);

    // Re-importing a modified bundle in Merge mode updates the existing custom list.
    let mut updated_bundle = bundle.clone();
    updated_bundle.custom_lists[0]
        .websites
        .push("slashdot.org".into());
    let imp2 = d2.ok(
        Request::import(updated_bundle, ImportMode::Merge, false),
        T + 10.0,
    );
    let report2: ImportReport = serde_json::from_value(imp2).unwrap();
    assert_eq!(report2.custom_lists_updated, 1);

    // Re-importing in Replace mode replaces cleanly.
    let imp3 = d2.ok(
        Request::import(bundle, ImportMode::Replace, false),
        T + 20.0,
    );
    let report3: ImportReport = serde_json::from_value(imp3).unwrap();
    assert_eq!(report3.custom_lists_added, 1);
}

#[test]
fn active_unlocked_block_requires_exit_cooldown_for_weakening_custom_list_edit_and_delete() {
    let mut d = make_daemon();
    let list = create_list(&mut d, "Social", &["reddit.com", "x.com"], None);
    let empty_list = create_list(&mut d, "Empty", &[], None);

    let b_id = create_block(
        &mut d,
        make!(
            BlockConfig, name: "Focus", lists: [list.id.clone(), empty_list.id.clone()],
            lock: LockKind::None,
        ),
    );
    d.ok(Request::start(&b_id, 30), T);

    // 1. Additive / non-weakening edit succeeds immediately without cooldown.
    let mut add_only = list.clone();
    add_only.websites.push("news.ycombinator.com".into());
    d.ok(Request::update_list(&list.id, add_only.clone()), T + 5.0);

    // Additive --merge edit also succeeds immediately without cooldown.
    let mut merge_req = list.clone();
    merge_req.websites = vec!["lobste.rs".into()];
    d.ok(
        Request::UpdateCustomList {
            id: list.id.clone(),
            list: merge_req,
            merge_only: true,
        },
        T + 6.0,
    );

    // Deleting an empty custom list does not weaken the block and needs no cooldown.
    d.ok(Request::delete_list(&empty_list.id), T + 7.0);

    // 2. Removing a site from the list arms a 60s exit cooldown.
    let mut weakened = list.clone();
    weakened.websites = vec!["reddit.com".into()];
    d.refuse(
        Request::update_list(&list.id, weakened.clone()),
        T + 10.0,
        ErrorCode::Cooldown,
    );
    assert!(
        d.p.blocks[0]
            .rt
            .exit_cooldowns
            .contains_key(&ExitCooldownAction::Update)
    );

    // Too early -> still refused with Cooldown.
    d.refuse(
        Request::update_list(&list.id, weakened.clone()),
        T + 10.0 + EXIT_COOLDOWN_SECONDS - 1.0,
        ErrorCode::Cooldown,
    );

    // After 60s -> succeeds and clears the exit cooldown.
    d.ok(
        Request::update_list(&list.id, weakened),
        T + 10.0 + EXIT_COOLDOWN_SECONDS,
    );
    assert!(
        !d.p.blocks[0]
            .rt
            .exit_cooldowns
            .contains_key(&ExitCooldownAction::Update)
    );

    // 3. Deleting the non-empty custom list also requires an exit cooldown.
    let t_del = T + 100.0;
    d.refuse(Request::delete_list(&list.id), t_del, ErrorCode::Cooldown);

    d.ok(
        Request::delete_list(&list.id),
        t_del + EXIT_COOLDOWN_SECONDS,
    );
    assert!(d.p.custom_lists.is_empty());
    assert!(
        !d.p.blocks[0]
            .rt
            .exit_cooldowns
            .contains_key(&ExitCooldownAction::Update)
    );
}

#[test]
fn custom_list_shared_by_multiple_active_unlocked_blocks_arms_all_cooldowns_in_one_pass() {
    let mut d = make_daemon();
    let list = create_list(&mut d, "Shared", &["reddit.com", "x.com"], None);
    let b1 = create_block(
        &mut d,
        make!(BlockConfig, name: "Work A", lists: [list.id.clone()], lock: LockKind::None),
    );
    let b2 = create_block(
        &mut d,
        make!(BlockConfig, name: "Work B", lists: [list.id.clone()], lock: LockKind::None),
    );
    for id in [&b1, &b2] {
        d.ok(Request::start(id, 30), T);
    }

    let mut weakened = list.clone();
    weakened.websites = vec!["reddit.com".into()];
    d.refuse(
        Request::update_list(&list.id, weakened.clone()),
        T + 10.0,
        ErrorCode::Cooldown,
    );

    // Both blocks must be armed in the same pass so retrying after 60s succeeds immediately.
    for id in [&b1, &b2] {
        let b = d.p.blocks.iter().find(|b| b.id == *id).unwrap();
        assert!(
            b.rt.exit_cooldowns
                .contains_key(&ExitCooldownAction::Update),
            "expected cooldown armed on {id}"
        );
    }

    d.ok(
        Request::update_list(&list.id, weakened),
        T + 10.0 + EXIT_COOLDOWN_SECONDS,
    );
    for id in [&b1, &b2] {
        let b = d.p.blocks.iter().find(|b| b.id == *id).unwrap();
        assert!(
            !b.rt
                .exit_cooldowns
                .contains_key(&ExitCooldownAction::Update),
            "expected cooldown cleared on {id}"
        );
    }
}

#[test]
fn usage_metering_unlocked_block_requires_exit_cooldown_for_custom_list_edit_and_delete() {
    let mut d = make_daemon();
    let list = create_list(&mut d, "Metered", &["reddit.com", "x.com"], None);
    let _b_id = create_block(
        &mut d,
        make!(
            BlockConfig, name: "Daily Limit", lists: [list.id.clone()], lock: LockKind::None,
            usage_limit_enabled: true, usage_limit_minutes: 30,
        ),
    );
    let zone = d.effective_zone();
    d.p.blocks[0]
        .rt
        .usage_used
        .insert(deepwork_core::model::today_key_in(T, &zone), 120.0);
    assert!(!d.p.blocks[0].in_window(T));
    assert!(d.p.blocks[0].usage_metering_protected_in(T, &zone));

    let mut weakened = list.clone();
    weakened.websites = vec!["reddit.com".into()];
    d.refuse(
        Request::update_list(&list.id, weakened.clone()),
        T + 5.0,
        ErrorCode::Cooldown,
    );

    d.ok(
        Request::update_list(&list.id, weakened),
        T + 5.0 + EXIT_COOLDOWN_SECONDS,
    );

    let t_del = T + 100.0;
    d.refuse(Request::delete_list(&list.id), t_del, ErrorCode::Cooldown);

    d.ok(
        Request::delete_list(&list.id),
        t_del + EXIT_COOLDOWN_SECONDS,
    );
}

#[test]
fn pinned_timezone_enforces_exit_cooldown_for_custom_list_and_block_delete() {
    let east = fixed_zone(utc_offset(&system_zone(), T) + 5 * 3600);
    let m = deepwork_core::model::minute_of_week_in(T, &east) as u32;
    assert!(m >= 60 && m + 60 <= WEEK_MINUTES);

    let mut d = make_daemon();
    let list = create_list(&mut d, "Pinned", &["reddit.com", "x.com"], None);
    let b_id = create_block(
        &mut d,
        make!(
            BlockConfig, name: "Scheduled", lists: [list.id.clone()],
            schedule: [[m - 60, m + 60]], schedule_enabled: true, lock: LockKind::None,
        ),
    );
    assert!(d.p.blocks[0].sched_window_in(T, &east).is_some());
    assert!(d.p.blocks[0].sched_window(T).is_none());
    d.zone = Some(east);

    // Weakening the custom list must enforce cooldown under the pinned zone.
    let mut weakened = list.clone();
    weakened.websites = vec!["reddit.com".into()];
    d.refuse(
        Request::update_list(&list.id, weakened),
        T + 1.0,
        ErrorCode::Cooldown,
    );

    // Direct block deletion (via require_exit_cooldown) must also honor the pinned zone.
    d.refuse(Request::delete(b_id), T + 2.0, ErrorCode::Cooldown);
}

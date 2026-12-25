use super::*;
use crate::persist::{PersistedConfig, Saver, load};
use deepwork_core::model::{MAX_WEBSITES, today_key_in};
use std::sync::RwLock;

fn list(name: &str, websites: &[&str]) -> CustomList {
    let websites: Vec<_> = websites.iter().map(|site| site.to_string()).collect();
    make!(CustomList, name: name, websites: websites)
}

/// A service with a list and one block that uses it.
fn with_list(websites: &[&str], config: BlockConfig) -> (Daemon, CustomList) {
    let mut d = Daemon::fresh();
    let list = make!(
        CustomList, ..list("Feeds", websites), source_url: Some("https://example.com/a.txt".into()),
        last_refreshed: Some(T),
    );
    let id = d.id(Request::create_list(list), T);
    assert!(id.starts_with("custom:"));
    d.ok(
        Request::create(make!(BlockConfig, ..config, lists: [id])),
        T,
    );
    d.p.blocks[0].id = ID.into();
    d.plan_dirty = true;
    let list = d.p.custom_lists[0].clone();
    (d, list)
}

/// The list with other websites.
fn change(list: &CustomList, websites: &[&str]) -> CustomList {
    CustomList {
        websites: self::list("", websites).websites,
        ..list.clone()
    }
}

fn update(list: &CustomList, websites: &[&str]) -> Request {
    Request::update_list(&list.id, change(list, websites))
}

/// Adds websites to a list.
fn extend(list: &CustomList, websites: &[&str]) -> Request {
    let (id, list) = (list.id.clone(), change(list, websites));
    Request::UpdateCustomList {
        id,
        list,
        merge_only: true,
    }
}

fn open(config: BlockConfig) -> BlockConfig {
    with_lock(config, LockKind::None)
}

#[test]
fn all_blocks_with_a_list_follow_it() {
    let (mut d, list) = with_list(
        &["news.ycombinator.com", "lobste.rs"],
        open(BlockConfig::default()),
    );
    let study = make!(BlockConfig, ..open(sites()), lists: [list.id.clone()]);
    d.ok(Request::create(study), T);
    d.ok(Request::start(ID, 30), T);
    let counts = |d: &Daemon| {
        let status = d.status(T);
        assert_eq!(status.custom_lists.len(), 1);
        [0, 1].map(|i| status.blocks[i].effective_website_count)
    };
    assert!(
        d.step(T)
            .domains
            .iter()
            .eq(["lobste.rs", "news.ycombinator.com"])
    );
    assert_eq!(counts(&d), [2, 3]);
    d.ok(extend(&list, &["slashdot.org"]), T + 10.0);
    assert!(d.step(T + 10.0).domains.contains("slashdot.org"));
    assert_eq!(counts(&d), [3, 4]);

    // A deleted one is taken out of them.
    let (mut d, list) = with_list(&["a.com"], open(sites()));
    d.ok(Request::delete_list(&list.id), T);
    assert!(d.status(T).custom_lists.is_empty() && d.cfg().lists.is_empty());
    assert_eq!(d.block(T).effective_website_count, 1);
}

#[test]
fn lists_of_a_locked_block_can_only_grow() {
    let (mut d, list) = with_list(&["a.com", "b.com"], with_lock(sites(), LockKind::Strict));
    d.ok(Request::start(ID, 60), T);
    let now = T + STRICT_UNDO_GRACE + 10.0;
    d.refuse(Request::delete_list(&list.id), now, Locked);
    d.refuse(update(&list, &["a.com", "c.com"]), now, Locked);
    d.ok(extend(&list, &["a.com", "c.com"]), now);
    assert_eq!(d.p.custom_lists[0].websites, ["a.com", "b.com", "c.com"]);
}

#[test]
fn lists_have_a_limit() {
    let mut d = Daemon::fresh();
    let mut create = |name: &str, n: usize| {
        let websites: Vec<_> = (0..n).map(|i| format!("{name}-{i}.example.com")).collect();
        d.handle(
            Request::create_list(make!(CustomList, name: name, websites: websites)),
            T,
        )
    };
    assert!(!create("huge", MAX_WEBSITES + 1).ok);
    for i in 0..MAX_TOTAL_WEBSITES / MAX_WEBSITES {
        assert!(create(&format!("list{i}"), MAX_WEBSITES).ok);
    }
    let error = create("last", MAX_TOTAL_WEBSITES % MAX_WEBSITES + 1)
        .error
        .unwrap();
    assert!(error.contains(&MAX_TOTAL_WEBSITES.to_string()), "{error}");
}

#[test]
fn lists_are_saved() {
    let old: PersistedConfig = serde_json::from_str(r#"{"blocks":[],"settings":{}}"#).unwrap();
    assert!(old.custom_lists.is_empty());
    let dir = deepwork_core::testing::temp_dir();
    let path = dir.join("state.json");
    let (d, list) = with_list(&["example.com"], sites());
    let shared = Arc::new(RwLock::new(d));
    Saver::new(path.clone(), shared.clone())
        .save_sync(&shared)
        .unwrap();
    assert_eq!(load(&path).unwrap().persisted.custom_lists, [list]);
}

#[test]
fn lists_are_exported_and_imported() {
    let (mut d, list) = with_list(
        &["news.ycombinator.com", "lobste.rs"],
        open(BlockConfig::default()),
    );
    let export = d.ok(
        Request::ExportConfig {
            include_stats: false,
        },
        T,
    );
    let bundle: ExportBundle = serde_json::from_value(export).unwrap();
    assert_eq!(bundle.custom_lists, [list]);
    let mut more = bundle.clone();
    more.custom_lists[0].websites.push("slashdot.org".into());

    let mut d = Daemon::fresh();
    for (i, (request, expected)) in [
        (merge(bundle.clone()), [1, 0, 0]),
        (merge(bundle.clone()), [0, 1, 0]),
        (merge(more), [0, 0, 1]),
        (replace(bundle), [1, 0, 0]),
    ]
    .into_iter()
    .enumerate()
    {
        let report: ImportReport = serde_json::from_value(d.ok(request, T + i as f64)).unwrap();
        let ImportReport {
            custom_lists_added,
            custom_lists_skipped,
            custom_lists_updated,
            ..
        } = report;
        assert_eq!(
            [
                custom_lists_added,
                custom_lists_skipped,
                custom_lists_updated
            ],
            expected,
            "{i}"
        );
        assert_eq!((d.p.blocks.len(), d.p.custom_lists.len()), (1, 1));
        let count = if i == 2 { 3 } else { 2 };
        assert_eq!(d.block(T).effective_website_count, count);
    }
}

/// A list that an active block uses can't be weakened right away either.
#[test]
fn weakening_a_list_takes_a_while() {
    let armed = |d: &Daemon| -> Vec<bool> {
        let blocks = d.p.blocks.iter();
        blocks
            .map(|b| {
                b.rt.exit_cooldowns
                    .contains_key(&ExitCooldownAction::Update)
            })
            .collect()
    };
    let both = &["reddit.com", "x.com"];
    let (mut d, list) = with_list(both, open(BlockConfig::default()));
    let empty = d.id(Request::create_list(self::list("Empty", &[])), T);
    let second = make!(
        BlockConfig, ..open(BlockConfig::default()), name: "B",
        lists: [list.id.clone(), empty.clone()],
    );
    let second = d.id(Request::create(second), T);
    for id in [ID, &second] {
        d.ok(Request::start(id, 30), T);
    }
    // These take nothing away.
    d.ok(
        update(&list, &["reddit.com", "x.com", "news.ycombinator.com"]),
        T + 5.0,
    );
    d.ok(extend(&list, &["lobste.rs"]), T + 6.0);
    d.ok(Request::delete_list(empty), T + 7.0);
    // The wait is for all blocks at once.
    let ready = T + 10.0 + EXIT_COOLDOWN_SECONDS;
    for now in [T + 10.0, ready - 1.0] {
        d.refuse(update(&list, &["reddit.com"]), now, Cooldown);
        assert_eq!(armed(&d), [true, true]);
    }
    d.ok(update(&list, &["reddit.com"]), ready);
    assert_eq!(armed(&d), [false, false]);
    d.refuse(Request::delete_list(&list.id), T + 100.0, Cooldown);
    d.ok(
        Request::delete_list(&list.id),
        T + 100.0 + EXIT_COOLDOWN_SECONDS,
    );
    assert!(d.p.custom_lists.is_empty());
    assert_eq!(armed(&d), [false, false]);

    // The same while a block counts the time, or runs only in the chosen zone.
    let (mut d, list) = with_list(both, open(limited(BlockConfig::default(), 30)));
    let zone = d.effective_zone();
    d.rt().usage_used.insert(today_key_in(T, &zone), 120.0);
    assert!(!d.p.blocks[0].in_window(T));
    assert!(d.p.blocks[0].usage_metering_protected_in(T, &zone));
    d.refuse(update(&list, &["reddit.com"]), T + 5.0, Cooldown);
    d.ok(
        update(&list, &["reddit.com"]),
        T + 5.0 + EXIT_COOLDOWN_SECONDS,
    );
    d.refuse(Request::delete_list(&list.id), T + 100.0, Cooldown);
    d.ok(
        Request::delete_list(&list.id),
        T + 100.0 + EXIT_COOLDOWN_SECONDS,
    );

    let east = fixed_zone(utc_offset(&system_zone(), T) + 5 * 3600);
    let m = minute_of_week_in(T, &east) as u32;
    let pinned = make!(BlockConfig, schedule: [[m - 60, m + 60]], schedule_enabled: true);
    let (mut d, list) = with_list(both, open(pinned));
    assert!(d.p.blocks[0].sched_window_in(T, &east).is_some());
    assert!(d.p.blocks[0].sched_window(T).is_none());
    d.zone = Some(east);
    d.refuse(update(&list, &["reddit.com"]), T + 1.0, Cooldown);
    d.refuse(Request::delete(ID), T + 2.0, Cooldown);
}

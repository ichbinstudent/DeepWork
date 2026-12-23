use super::*;

#[test]
fn kills_are_counted() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    d.record_kills(
        T,
        vec![
            ("steam".into(), "Games".into()),
            ("steam".into(), "Games".into()),
        ],
    );
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.blocked_apps, 2);
    assert_eq!(day.apps["steam"], 2);
    let ev: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 1 }, T).data).unwrap();
    assert_eq!(ev.len(), 1);
}

#[test]
fn update_stats_tracks_stats_dirty() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::None,
            ..sites()
        },
        None,
    );
    d.config_dirty = false;
    d.runtime_dirty = false;
    d.stats_dirty = false;

    // Idle tick does not mark stats_dirty.
    d.tick(T, 1.0, 1.0);
    assert!(!d.stats_dirty);

    // Active enforcing tick increments focus_seconds and marks stats_dirty.
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 10,
                pomodoro: None
            },
            T
        )
        .ok
    );
    d.config_dirty = false;
    d.runtime_dirty = false;
    d.stats_dirty = false;
    d.tick(T + 1.0, 1.0, 1.0);
    assert!(d.stats_dirty);
    assert!(!d.config_dirty);
    assert!(!d.runtime_dirty);

    // Trimming old stats marks stats_dirty even when idle.
    let mut idle = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    for i in 0..405 {
        idle.p
            .stats
            .insert(today_key(T - (i as f64) * DAY), DayStats::default());
    }
    idle.tick(T, 1.0, 1.0);
    assert!(idle.stats_dirty);
}

#[test]
fn website_blocks_are_counted_capped_and_mark_stats_dirty() {
    use crate::platform::BlockedWebsiteCounts;

    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    assert!(!d.config_dirty);
    assert!(!d.runtime_dirty);
    assert!(!d.stats_dirty);

    // Zero counts are ignored and do not mark stats_dirty.
    d.record_website_blocks(
        T,
        BlockedWebsiteCounts {
            domains: BTreeMap::from([("reddit.com".into(), 0)]),
            overflow: 0,
        },
    );
    assert!(!d.config_dirty);
    assert!(!d.runtime_dirty);
    assert!(!d.stats_dirty);
    assert!(d.p.stats.is_empty());

    // Fill up to the 100-domain per-day cap.
    let mut batch = BTreeMap::new();
    for i in 0..MAX_STATS_WEBSITES_PER_DAY {
        batch.insert(format!("site-{i:03}.example"), 1);
    }
    d.record_website_blocks(
        T,
        BlockedWebsiteCounts {
            domains: batch,
            overflow: 0,
        },
    );
    assert!(
        !d.config_dirty && !d.runtime_dirty,
        "website blocks should use stats_dirty, not config_dirty/runtime_dirty"
    );
    assert!(d.stats_dirty);

    // 101st distinct domain still increments blocked_websites total, but does not grow map.
    // Existing domain continues incrementing its per-domain tally.
    d.record_website_blocks(
        T,
        BlockedWebsiteCounts {
            domains: BTreeMap::from([
                ("overflow.example".into(), 5),
                ("site-000.example".into(), 3),
            ]),
            overflow: 0,
        },
    );
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.websites.len(), MAX_STATS_WEBSITES_PER_DAY);
    assert!(!day.websites.contains_key("overflow.example"));
    assert_eq!(day.websites["site-000.example"], 4);
    assert_eq!(day.blocked_websites, MAX_STATS_WEBSITES_PER_DAY as u32 + 8);

    // Persisted state round-trips through JSON (daemon restart).
    let json = serde_json::to_vec_pretty(&d.p).unwrap();
    let reloaded: Persisted = serde_json::from_slice(&json).unwrap();
    let reloaded_day = &reloaded.stats[&today_key(T)];
    assert_eq!(reloaded_day.blocked_websites, day.blocked_websites);
    assert_eq!(reloaded_day.websites, day.websites);
}

#[test]
fn website_blocks_overflow_updates_totals_and_dirty_flag() {
    use crate::platform::{AttributedBlockedWebsiteCounts, BlockedWebsiteCounts};

    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));

    // Empty batch with overflow == 0 leaves stats_dirty false and creates no DayStats.
    d.record_website_blocks(T, BlockedWebsiteCounts::default());
    assert!(!d.stats_dirty);
    assert!(d.p.stats.is_empty());

    // Overflow-only batch increments day.blocked_websites and marks stats_dirty.
    d.record_website_blocks(
        T,
        BlockedWebsiteCounts {
            domains: BTreeMap::new(),
            overflow: 42,
        },
    );
    assert!(d.stats_dirty);
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.blocked_websites, 42);
    assert!(day.websites.is_empty());

    // Batch representing 10,000 blocked allowlist hostnames (100 tracked + 9,900 overflow).
    d.stats_dirty = false;
    let domains: BTreeMap<String, u32> = (0..MAX_STATS_WEBSITES_PER_DAY)
        .map(|i| (format!("site-{i:03}.example"), 1))
        .collect();
    d.record_website_blocks(
        T,
        BlockedWebsiteCounts {
            domains,
            overflow: 10_000 - MAX_STATS_WEBSITES_PER_DAY as u32,
        },
    );
    assert!(d.stats_dirty);
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.blocked_websites, 10_042);
    assert_eq!(day.websites.len(), MAX_STATS_WEBSITES_PER_DAY);

    // Attributed overflow increments per-block totals and open session count.
    let (mut d_attr, id) = daemon_with(
        BlockConfig {
            name: "Allowlist".into(),
            lock: LockKind::None,
            ..sites()
        },
        None,
    );
    assert!(
        d_attr
            .handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 30,
                    pomodoro: None,
                },
                T,
            )
            .ok
    );
    d_attr.tick(T, 0.0, 0.0);
    d_attr.stats_dirty = false;
    d_attr.record_website_blocks_attributed(
        T + 1.0,
        AttributedBlockedWebsiteCounts {
            domains: BTreeMap::from([(("docs.example".into(), Some(id.clone())), 2)]),
            overflow: 500,
            overflow_by_block: BTreeMap::from([(id.clone(), 500)]),
        },
    );
    assert!(d_attr.stats_dirty);
    let day = &d_attr.p.stats[&today_key(T + 1.0)];
    assert_eq!(day.blocked_websites, 502);
    assert_eq!(day.blocks[&id].blocked_websites, 502);
    let session = d_attr.sessions.iter().find(|s| s.block_id == id).unwrap();
    assert_eq!(session.blocked_count, 502);
}

#[test]
fn concurrent_block_transitions_emit_distinct_sequence_numbers() {
    let b1 = Block::new(BlockConfig {
        name: "First".into(),
        websites: vec!["example.com".into()],
        ..Default::default()
    });
    let b2 = Block::new(BlockConfig {
        name: "Second".into(),
        websites: vec!["example.org".into()],
        ..Default::default()
    });
    let id1 = b1.id.clone();
    let id2 = b2.id.clone();
    let mut d = Daemon::new(
        Persisted {
            blocks: vec![b1, b2],
            ..Default::default()
        },
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id1,
                minutes: 10,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2,
                minutes: 10,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 1.0, 1.0);
    assert_eq!(d.events.len(), 2);
    assert_eq!(d.events[0].kind, "block_started");
    assert_eq!(d.events[1].kind, "block_started");
    assert_ne!(d.events[0].seq, d.events[1].seq);
}

#[test]
fn record_site_blocks_emits_events_and_respects_max_events() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    d.record_site_blocks(
        T,
        vec![
            SiteBlockEvent {
                host: "reddit.com".into(),
                meta: Some(BlockMeta {
                    block_name: "Deep Focus".into(),
                    unblock_at: Some(T + 1800.0),
                    break_available: true,
                    ..BlockMeta::default()
                }),
            },
            SiteBlockEvent {
                host: "example.com".into(),
                meta: None,
            },
        ],
    );

    let events: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 0 }, T).data).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "site_blocked");
    assert_eq!(events[0].title, "reddit.com is blocked");
    assert!(events[0].body.contains("Blocked by “Deep Focus”"));
    assert!(events[0].body.contains("30 min"));
    assert!(events[0].body.contains("break available"));
    assert_eq!(events[1].kind, "site_blocked");
    assert_eq!(events[1].title, "example.com is blocked");
    assert_eq!(events[1].body, "Blocked by DeepWork.");

    // Pushing beyond MAX_EVENTS keeps the queue bounded at MAX_EVENTS.
    let burst: Vec<SiteBlockEvent> = (0..(MAX_EVENTS + 25))
        .map(|i| SiteBlockEvent {
            host: format!("site{i}.example"),
            meta: None,
        })
        .collect();
    d.record_site_blocks(T + 1.0, burst);
    let events: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 0 }, T + 1.0).data).unwrap();
    assert_eq!(events.len(), MAX_EVENTS);
    assert_eq!(
        events.last().unwrap().title,
        format!("site{}.example is blocked", MAX_EVENTS + 24)
    );
}

#[test]
fn record_site_blocks_formats_single_and_merged_allowlist_metadata() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    let single_meta = BlockMeta {
        block_name: "Docs Only".into(),
        unblock_at: Some(T + 1800.0),
        break_available: true,
        ..BlockMeta::default()
    };
    let mut merged_meta = single_meta.clone();
    merged_meta.merge(&BlockMeta {
        block_name: "Strict Study".into(),
        unblock_at: Some(T + 3600.0),
        break_available: false,
        ..BlockMeta::default()
    });

    d.record_site_blocks(
        T,
        vec![
            SiteBlockEvent {
                host: "news.example".into(),
                meta: Some(single_meta),
            },
            SiteBlockEvent {
                host: "social.example".into(),
                meta: Some(merged_meta),
            },
        ],
    );

    let events: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 0 }, T).data).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "site_blocked");
    assert_eq!(events[0].title, "news.example is blocked");
    assert!(events[0].body.contains("Blocked by “Docs Only”"));
    assert!(events[0].body.contains("30 min"));
    assert!(events[0].body.contains("break available"));

    assert_eq!(events[1].kind, "site_blocked");
    assert_eq!(events[1].title, "social.example is blocked");
    assert!(events[1].body.contains("Blocked by “Strict Study”"));
    assert!(events[1].body.contains("1 h 00 min"));
    assert!(!events[1].body.contains("break available"));
    assert_ne!(events[1].body, "Blocked by DeepWork.");
}

#[test]
fn record_site_blocks_includes_custom_message_in_notification_body() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    d.record_site_blocks(
        T,
        vec![SiteBlockEvent {
            host: "reddit.com".into(),
            meta: Some(BlockMeta {
                block_id: "b1".into(),
                block_name: "Deep Focus".into(),
                unblock_at: Some(T + 1800.0),
                break_available: false,
                message: Some("Ship the milestone before checking social!".into()),
                redirect_url: None,
            }),
        }],
    );

    let events: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 0 }, T).data).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "site_blocked");
    assert!(events[0].body.contains("Blocked by “Deep Focus”"));
    assert!(
        events[0]
            .body
            .contains("\nShip the milestone before checking social!")
    );
}

#[test]
fn transition_events_include_block_id_and_block_name() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Deep Work".into(),
            lock: LockKind::Strict,
            allowance_minutes: 30,
            ..sites()
        },
        None,
    );

    // Start block -> block_started
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 20,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T + 1.0, 1.0, 1.0);

    // Take manual break -> break_started
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 2.0,
        )
        .ok
    );
    d.tick(T + 3.0, 1.0, 1.0);

    // End break -> break_ended
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 4.0).ok);
    d.tick(T + 5.0, 1.0, 1.0);

    // Session expires -> block_ended
    d.tick(T + 25.0 * 60.0, 1.0, 1.0);

    let events: Vec<Event> =
        serde_json::from_value(d.handle(Request::Events { since: 0 }, T + 25.0 * 60.0).data)
            .unwrap();
    let transitions: Vec<(&str, Option<&str>, Option<&str>)> = events
        .iter()
        .filter(|e| e.kind != "block_warning")
        .map(|e| {
            (
                e.kind.as_str(),
                e.block_id.as_deref(),
                e.block_name.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        transitions,
        vec![
            ("block_started", Some(id.as_str()), Some("Deep Work")),
            ("break_started", Some(id.as_str()), Some("Deep Work")),
            ("break_ended", Some(id.as_str()), Some("Deep Work")),
            ("block_ended", Some(id.as_str()), Some("Deep Work")),
        ]
    );

    // Usage limit reached -> usage_limit_reached
    let (mut d_usage, usage_id) = daemon_with(
        BlockConfig {
            name: "Social Quota".into(),
            lock: LockKind::None,
            usage_limit_enabled: true,
            usage_limit_minutes: 1,
            ..sites()
        },
        None,
    );
    // Exhaust daily quota directly on the block runtime state, then tick.
    d_usage.p.blocks[0].rt.usage_used.insert(today_key(T), 60.0);
    d_usage.tick(T + 1.0, 1.0, 1.0);

    let usage_events: Vec<Event> =
        serde_json::from_value(d_usage.handle(Request::Events { since: 0 }, T + 1.0).data).unwrap();
    let reached = usage_events
        .iter()
        .find(|e| e.kind == "usage_limit_reached")
        .expect("expected usage_limit_reached event");
    assert_eq!(reached.block_id.as_deref(), Some(usage_id.as_str()));
    assert_eq!(reached.block_name.as_deref(), Some("Social Quota"));
}

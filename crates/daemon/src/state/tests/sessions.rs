use super::*;
use deepwork_core::protocol::{
    BlockDayStats, FREEZE_SESSION_BLOCK_ID, MAX_SESSION_NOTE_CHARS, SessionHistoryPage,
    SessionRecord, SessionTrigger,
};
use std::collections::BTreeMap;

#[test]
fn overlapping_blocks_do_not_double_count_union_focus_seconds() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let r1 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Deep Code".into(),
                websites: vec!["reddit.com".into()],
                apps: vec!["steam".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id1 = r1.data.as_str().unwrap().to_string();
    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Writing".into(),
                websites: vec!["news.ycombinator.com".into()],
                apps: vec!["discord".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id2 = r2.data.as_str().unwrap().to_string();

    assert!(
        d.handle(
            Request::StartBlock {
                id: id1.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    // First tick initializes enforcement; advance 60s in 5s ticks (under single-tick clamp).
    d.tick(T, 0.0, 0.0);
    for i in 1..=12 {
        d.tick(T + i as f64 * 5.0, 5.0, 5.0);
    }

    let key = today_key(T + 60.0);
    let day = d.p.stats.get(&key).expect("today stats should exist");
    assert!((day.focus_seconds - 60.0).abs() < 0.01);
    assert!((day.blocks[&id1].focus_seconds - 60.0).abs() < 0.01);
    assert!((day.blocks[&id2].focus_seconds - 60.0).abs() < 0.01);

    // Querying filtered stats for id1 projects id1's per-block data into DayStats.
    let res = d.handle(
        Request::Stats {
            days: 7,
            start_date: None,
            end_date: None,
            block_id: Some(id1.clone()),
        },
        T + 60.0,
    );
    assert!(res.ok);
    let stats: BTreeMap<String, DayStats> = serde_json::from_value(res.data).unwrap();
    assert!((stats[&key].focus_seconds - 60.0).abs() < 0.01);
}

#[test]
fn per_block_app_kills_and_website_blocks_are_attributed_and_capped() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let id1 = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Social".into(),
                    websites: vec!["reddit.com".into()],
                    apps: vec!["discord".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    let id2 = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Games".into(),
                    websites: vec!["twitch.tv".into()],
                    apps: vec!["steam".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();

    assert!(
        d.handle(
            Request::StartBlock {
                id: id1.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 0.0, 0.0);

    d.record_kills(
        T + 5.0,
        vec![
            ("discord".into(), "Social".into()),
            ("steam".into(), "Games".into()),
            ("steam".into(), "Games".into()),
        ],
    );

    let mut web_counts = BTreeMap::new();
    web_counts.insert(("reddit.com".into(), Some(id1.clone())), 3);
    for i in 0..(MAX_STATS_WEBSITES_PER_DAY + 20) {
        web_counts.insert((format!("site{i}.example"), Some(id2.clone())), 1);
    }
    d.record_website_blocks_attributed(
        T + 6.0,
        crate::platform::AttributedBlockedWebsiteCounts {
            domains: web_counts,
            ..Default::default()
        },
    );

    let key = today_key(T + 6.0);
    let day = &d.p.stats[&key];
    assert_eq!(day.blocked_apps, 3);
    assert_eq!(day.blocks[&id1].blocked_apps, 1);
    assert_eq!(day.blocks[&id1].apps.get("discord"), Some(&1));
    assert_eq!(day.blocks[&id2].blocked_apps, 2);
    assert_eq!(day.blocks[&id2].apps.get("steam"), Some(&2));

    assert_eq!(day.blocks[&id1].blocked_websites, 3);
    assert_eq!(day.blocks[&id1].websites.get("reddit.com"), Some(&3));
    assert_eq!(
        day.blocks[&id2].blocked_websites,
        (MAX_STATS_WEBSITES_PER_DAY + 20) as u32
    );
    assert_eq!(
        day.blocks[&id2].websites.len(),
        MAX_STATS_WEBSITES_PER_DAY,
        "per-block website map must respect MAX_STATS_WEBSITES_PER_DAY"
    );

    // Open sessions also accumulate blocked counts.
    let s1 = d.sessions.iter().find(|s| s.block_id == id1).unwrap();
    assert_eq!(s1.blocked_count, 4); // 1 app kill + 3 website blocks
}

#[test]
fn session_lifecycle_notes_search_pagination_and_delete_preservation() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Deep Focus".into(),
                    websites: vec!["reddit.com".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();

    // 1. Manual session start, focus, and natural completion after 1 minute.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 1,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T, 0.0, 0.0);
    for i in 1..=6 {
        d.tick(T + i as f64 * 5.0, 5.0, 5.0);
    }
    d.tick(T + 61.0, 1.0, 1.0);

    // 2. Freeze session start & end.
    assert!(d.handle(Request::Freeze { minutes: 5 }, T + 200.0).ok);
    d.tick(T + 200.0, 1.0, 1.0);
    d.tick(T + 260.0, 60.0, 60.0);
    d.tick(T + 600.0, 340.0, 340.0);

    let hist_res = d.handle(
        Request::SessionHistory {
            limit: 10,
            offset: 0,
            block_id: None,
            start_date: None,
            end_date: None,
            query: None,
        },
        T + 600.0,
    );
    assert!(hist_res.ok);
    let page: SessionHistoryPage = serde_json::from_value(hist_res.data).unwrap();
    assert_eq!(page.total, 2);
    assert!(!page.has_more);
    // Newest first: freeze session first, then manual block session.
    assert_eq!(page.sessions[0].block_id, FREEZE_SESSION_BLOCK_ID);
    assert_eq!(page.sessions[0].trigger, SessionTrigger::Freeze);
    assert!(page.sessions[0].end_ts.is_some());
    assert_eq!(page.sessions[1].block_id, id);
    assert_eq!(page.sessions[1].trigger, SessionTrigger::Manual);
    assert!((page.sessions[1].focus_seconds - 30.0).abs() < 0.01);

    // Update note on manual session and verify search matches it.
    let manual_id = page.sessions[1].id.clone();
    assert!(
        d.handle(
            Request::UpdateSessionNote {
                id: manual_id.clone(),
                note: "  Shipped RFC draft  ".into(),
            },
            T + 605.0,
        )
        .ok
    );
    // Overly long note is rejected.
    assert!(
        !d.handle(
            Request::UpdateSessionNote {
                id: manual_id.clone(),
                note: "x".repeat(MAX_SESSION_NOTE_CHARS + 1),
            },
            T + 606.0,
        )
        .ok
    );

    let search_res = d.handle(
        Request::SessionHistory {
            limit: 10,
            offset: 0,
            block_id: None,
            start_date: None,
            end_date: None,
            query: Some("rfc draft".into()),
        },
        T + 607.0,
    );
    let searched: SessionHistoryPage = serde_json::from_value(search_res.data).unwrap();
    assert_eq!(searched.total, 1);
    assert_eq!(searched.sessions[0].id, manual_id);
    assert_eq!(searched.sessions[0].note, "Shipped RFC draft");

    // Deleting the block preserves its historical stats and session records.
    assert!(
        d.handle(Request::DeleteBlock { id: id.clone() }, T + 610.0,)
            .ok
    );
    let after_del: SessionHistoryPage = serde_json::from_value(
        d.handle(
            Request::SessionHistory {
                limit: 10,
                offset: 0,
                block_id: Some(id.clone()),
                start_date: None,
                end_date: None,
                query: None,
            },
            T + 611.0,
        )
        .data,
    )
    .unwrap();
    assert_eq!(after_del.total, 1);
    assert_eq!(after_del.sessions[0].block_name, "Deep Focus");
}

#[test]
fn restart_recovery_and_shutdown_finalize_open_sessions() {
    let open = SessionRecord {
        id: "1".into(),
        block_id: "b1".into(),
        block_name: "Work".into(),
        trigger: SessionTrigger::Manual,
        start_ts: T - 300.0,
        end_ts: None,
        focus_seconds: 180.0,
        blocked_count: 2,
        note: String::new(),
    };
    let mut d = Daemon::new_at_with_sessions(
        Persisted::default(),
        vec![open],
        "boot-2".into(),
        Capabilities::all("test"),
        T,
    );
    assert_eq!(d.sessions.len(), 1);
    assert_eq!(d.sessions[0].end_ts, Some(T));
    assert!(d.sessions_dirty);

    // Opening a new session and finalizing on shutdown closes it cleanly.
    d.open_session("b2".into(), "Study".into(), SessionTrigger::Scheduled, T);
    assert!(d.sessions.last().unwrap().end_ts.is_none());
    d.finalize_open_sessions(T + 45.0);
    assert_eq!(d.sessions.last().unwrap().end_ts, Some(T + 45.0));
}

#[test]
fn a_service_restart_does_not_split_a_session() {
    let events = |d: &Daemon| d.events.iter().map(|e| e.kind.clone()).collect::<Vec<_>>();
    let restart = |old: &Daemon, now: f64| {
        Daemon::new_at_with_sessions(
            old.p.clone(),
            old.sessions.clone(),
            "boot-1".into(),
            Capabilities::all("test"),
            now,
        )
    };
    let (mut d, id) = daemon_with(
        BlockConfig {
            allowance_minutes: 10,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    d.tick(T + 1.0, 1.0, 1.0);
    d.tick(T + 2.0, 1.0, 1.0);
    assert_eq!(events(&d), ["block_started"]);
    assert_eq!(d.sessions.len(), 1);

    // An update: the record goes on, and nothing is announced again.
    d.finalize_open_sessions(T + 10.0);
    let mut d = restart(&d, T + 12.0);
    d.tick(T + 12.0, 1.0, 1.0);
    assert_eq!(d.sessions.len(), 1);
    assert_eq!(d.sessions[0].end_ts, None);
    assert!(events(&d).is_empty(), "{:?}", events(&d));

    // The same during a break.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 10,
            },
            T + 20.0,
        )
        .ok
    );
    d.tick(T + 20.0, 1.0, 1.0);
    d.finalize_open_sessions(T + 30.0);
    let mut d = restart(&d, T + 31.0);
    d.tick(T + 31.0, 1.0, 1.0);
    assert_eq!(d.sessions.len(), 1);
    assert_eq!(d.sessions[0].end_ts, None);
    assert!(events(&d).is_empty(), "{:?}", events(&d));

    // The computer was off for longer: a new session, also during a break.
    d.finalize_open_sessions(T + 40.0);
    let mut d = restart(&d, T + 140.0);
    d.tick(T + 140.0, 1.0, 1.0);
    assert_eq!(d.sessions.len(), 2);
    assert_eq!(d.sessions[0].end_ts, Some(T + 40.0));
    assert_eq!(d.sessions[1].end_ts, None);
    assert_eq!(events(&d), ["break_started"]);

    // Stopping and starting again without a restart makes a new session.
    d.close_session(&id, T + 150.0);
    d.open_session(id, "Work".into(), SessionTrigger::Manual, T + 151.0);
    assert_eq!(d.sessions.len(), 3);
}

#[test]
fn session_history_enforces_1000_entry_cap_and_export_import_roundtrips() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    for i in 0..1_050u32 {
        d.sessions.push(SessionRecord {
            id: format!("s-{i}"),
            block_id: "b1".into(),
            block_name: "Deep Work".into(),
            trigger: SessionTrigger::Manual,
            start_ts: T - (1_050 - i) as f64 * 10.0,
            end_ts: Some(T - (1_050 - i) as f64 * 10.0 + 5.0),
            focus_seconds: 5.0,
            blocked_count: 0,
            note: String::new(),
        });
    }
    d.prune_sessions(T);
    assert_eq!(d.sessions.len(), 1_000);
    assert_eq!(d.sessions.first().unwrap().id, "s-50");
    assert_eq!(d.sessions.last().unwrap().id, "s-1049");

    // Round-trip per-block stats and sessions through ExportConfig / ImportConfig.
    let key = today_key(T);
    let mut blocks = BTreeMap::new();
    blocks.insert(
        "b1".into(),
        deepwork_core::protocol::BlockDayStats {
            focus_seconds: 900.0,
            blocked_apps: 2,
            apps: BTreeMap::from([("steam".into(), 2)]),
            blocked_websites: 3,
            websites: BTreeMap::from([("reddit.com".into(), 3)]),
        },
    );
    d.p.stats.insert(
        key.clone(),
        DayStats {
            focus_seconds: 900.0,
            blocked_apps: 2,
            apps: BTreeMap::from([("steam".into(), 2)]),
            blocked_websites: 3,
            websites: BTreeMap::from([("reddit.com".into(), 3)]),
            blocks,
        },
    );

    let exported: ExportBundle = serde_json::from_value(
        d.handle(
            Request::ExportConfig {
                include_stats: true,
            },
            T,
        )
        .data,
    )
    .unwrap();
    assert_eq!(exported.sessions.as_ref().map(Vec::len), Some(1_000));
    assert!(
        exported.stats.as_ref().unwrap()[&key]
            .blocks
            .contains_key("b1")
    );

    let mut d2 = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let imp = d2.handle(
        Request::ImportConfig {
            bundle: exported,
            mode: ImportMode::Replace,
            import_stats: true,
        },
        T,
    );
    assert!(imp.ok, "{:?}", imp.error);
    let report: ImportReport = serde_json::from_value(imp.data).unwrap();
    assert_eq!(report.sessions_merged, 1_000);
    assert_eq!(d2.sessions.len(), 1_000);
    assert_eq!(d2.p.stats[&key].blocks["b1"].blocked_websites, 3);
}

#[test]
fn freeze_ticks_populate_day_blocks_without_double_counting_total_focus() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let block_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Work".into(),
                    websites: vec!["reddit.com".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();

    // 1. Freeze alone for 20s (4 ticks of 5s).
    assert!(d.handle(Request::Freeze { minutes: 5 }, T).ok);
    d.tick(T, 0.0, 0.0);
    for i in 1..=4 {
        d.tick(T + i as f64 * 5.0, 5.0, 5.0);
    }

    let key = today_key(T);
    let day = &d.p.stats[&key];
    assert!((day.focus_seconds - 20.0).abs() < 0.01);
    assert!(
        (day.blocks[FREEZE_SESSION_BLOCK_ID].focus_seconds - 20.0).abs() < 0.01,
        "Freeze ticks must populate day.blocks[\"freeze\"]"
    );

    // 2. Start a regular block while still frozen for 15s (3 ticks of 5s).
    // Total day.focus_seconds must advance by 15s (not 30s), while both
    // block_id and FREEZE_SESSION_BLOCK_ID record 15s each.
    assert!(
        d.handle(
            Request::StartBlock {
                id: block_id.clone(),
                minutes: 5,
                pomodoro: None,
            },
            T + 25.0,
        )
        .ok
    );
    d.tick(T + 25.0, 0.0, 0.0);
    for i in 1..=3 {
        d.tick(T + 25.0 + i as f64 * 5.0, 5.0, 5.0);
    }

    let day = &d.p.stats[&key];
    assert!(
        (day.focus_seconds - 35.0).abs() < 0.01,
        "Concurrent regular block + Freeze must not double-count day.focus_seconds"
    );
    assert!((day.blocks[&block_id].focus_seconds - 15.0).abs() < 0.01);
    assert!((day.blocks[FREEZE_SESSION_BLOCK_ID].focus_seconds - 35.0).abs() < 0.01);

    // 3. query_stats filtered by Freeze returns non-zero Freeze totals.
    let res = d.handle(
        Request::Stats {
            days: 14,
            start_date: None,
            end_date: None,
            block_id: Some(FREEZE_SESSION_BLOCK_ID.into()),
        },
        T + 40.0,
    );
    assert!(res.ok);
    let stats: Stats = serde_json::from_value(res.data).unwrap();
    assert!((stats[&key].focus_seconds - 35.0).abs() < 0.01);
}

#[test]
fn startup_backfills_missing_freeze_block_stats_from_sessions() {
    let day1_ts = T - 2.0 * DAY;
    let day2_ts = T - DAY;
    let day3_ts = T;
    let too_old_ts = T - 405.0 * DAY;

    let day1 = today_key(day1_ts);
    let day2 = today_key(day2_ts);
    let day3 = today_key(day3_ts);
    let too_old = today_key(too_old_ts);

    let mut p = Persisted::default();
    // Day 1: historical day with total focus_seconds already recorded (including a regular block)
    // but missing day.blocks["freeze"].
    p.stats.insert(
        day1.clone(),
        DayStats {
            focus_seconds: 2_400.0,
            blocks: BTreeMap::from([(
                "work".into(),
                deepwork_core::protocol::BlockDayStats {
                    focus_seconds: 1_200.0,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        },
    );
    // Day 3: already has day.blocks["freeze"] recorded; backfill must leave it untouched.
    p.stats.insert(
        day3.clone(),
        DayStats {
            focus_seconds: 900.0,
            blocks: BTreeMap::from([(
                FREEZE_SESSION_BLOCK_ID.into(),
                deepwork_core::protocol::BlockDayStats {
                    focus_seconds: 900.0,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        },
    );

    let sessions = vec![
        // Two Freeze sessions on day 1 -> summed to 1200s.
        SessionRecord {
            id: "f1".into(),
            block_id: FREEZE_SESSION_BLOCK_ID.into(),
            block_name: "Freeze".into(),
            trigger: SessionTrigger::Freeze,
            start_ts: day1_ts,
            end_ts: Some(day1_ts + 600.0),
            focus_seconds: 600.0,
            blocked_count: 0,
            note: String::new(),
        },
        SessionRecord {
            id: "f2".into(),
            block_id: FREEZE_SESSION_BLOCK_ID.into(),
            block_name: "Freeze".into(),
            trigger: SessionTrigger::Freeze,
            start_ts: day1_ts + 3600.0,
            end_ts: Some(day1_ts + 4200.0),
            focus_seconds: 600.0,
            blocked_count: 0,
            note: String::new(),
        },
        // Day 2: no DayStats entry existed yet.
        SessionRecord {
            id: "f3".into(),
            block_id: FREEZE_SESSION_BLOCK_ID.into(),
            block_name: "Freeze".into(),
            trigger: SessionTrigger::Freeze,
            start_ts: day2_ts,
            end_ts: Some(day2_ts + 1800.0),
            focus_seconds: 1800.0,
            blocked_count: 0,
            note: String::new(),
        },
        // Day 3: already recorded in day.blocks["freeze"] as 900s.
        SessionRecord {
            id: "f4".into(),
            block_id: FREEZE_SESSION_BLOCK_ID.into(),
            block_name: "Freeze".into(),
            trigger: SessionTrigger::Freeze,
            start_ts: day3_ts,
            end_ts: Some(day3_ts + 300.0),
            focus_seconds: 300.0,
            blocked_count: 0,
            note: String::new(),
        },
        // Too old (>400 days): must not be resurrected into stats.
        SessionRecord {
            id: "f-old".into(),
            block_id: FREEZE_SESSION_BLOCK_ID.into(),
            block_name: "Freeze".into(),
            trigger: SessionTrigger::Freeze,
            start_ts: too_old_ts,
            end_ts: Some(too_old_ts + 600.0),
            focus_seconds: 600.0,
            blocked_count: 0,
            note: String::new(),
        },
    ];

    let mut d = Daemon::new_at_with_sessions(
        p,
        sessions.clone(),
        "boot-2".into(),
        Capabilities::all("test"),
        T,
    );
    assert!(d.stats_dirty);

    // Day 1: backfilled to 1200s without changing existing total focus_seconds (2400s).
    assert!((d.p.stats[&day1].focus_seconds - 2_400.0).abs() < 0.01);
    assert!(
        (d.p.stats[&day1].blocks[FREEZE_SESSION_BLOCK_ID].focus_seconds - 1_200.0).abs() < 0.01
    );
    // Day 2: created with 1800s.
    assert!((d.p.stats[&day2].focus_seconds - 1_800.0).abs() < 0.01);
    assert!(
        (d.p.stats[&day2].blocks[FREEZE_SESSION_BLOCK_ID].focus_seconds - 1_800.0).abs() < 0.01
    );
    // Day 3: untouched (still 900s).
    assert!((d.p.stats[&day3].blocks[FREEZE_SESSION_BLOCK_ID].focus_seconds - 900.0).abs() < 0.01);
    // Too old: omitted.
    assert!(!d.p.stats.contains_key(&too_old));

    // query_stats filtered by Freeze returns all three historical Freeze days.
    let res = d.handle(
        Request::Stats {
            days: 14,
            start_date: None,
            end_date: None,
            block_id: Some(FREEZE_SESSION_BLOCK_ID.into()),
        },
        T,
    );
    assert!(res.ok);
    let stats: Stats = serde_json::from_value(res.data).unwrap();
    assert!((stats[&day1].focus_seconds - 1_200.0).abs() < 0.01);
    assert!((stats[&day2].focus_seconds - 1_800.0).abs() < 0.01);
    assert!((stats[&day3].focus_seconds - 900.0).abs() < 0.01);

    // Restarting again with the already-backfilled stats is a no-op (stats_dirty stays false).
    let d2 = Daemon::new_at_with_sessions(
        d.p.clone(),
        sessions,
        "boot-3".into(),
        Capabilities::all("test"),
        T,
    );
    assert!(!d2.stats_dirty);
}

#[test]
fn merge_day_stats_merges_monotonically_and_enforces_website_cap() {
    let mut cur = DayStats {
        focus_seconds: 1200.0,
        blocked_apps: 5,
        apps: BTreeMap::from([("steam".into(), 4), ("discord".into(), 1)]),
        blocked_websites: 6,
        websites: BTreeMap::from([("a.com".into(), 2), ("b.com".into(), 4)]),
        blocks: BTreeMap::from([(
            "b1".into(),
            BlockDayStats {
                focus_seconds: 900.0,
                blocked_apps: 3,
                apps: BTreeMap::from([("steam".into(), 3)]),
                blocked_websites: 4,
                websites: BTreeMap::from([("a.com".into(), 1), ("b.com".into(), 3)]),
            },
        )]),
    };
    let imp = DayStats {
        focus_seconds: 1500.0,
        blocked_apps: 3,
        apps: BTreeMap::from([
            ("steam".into(), 2),
            ("discord".into(), 3),
            ("slack".into(), 2),
        ]),
        blocked_websites: 8,
        websites: BTreeMap::from([
            ("a.com".into(), 5),
            ("b.com".into(), 1),
            ("c.com".into(), 9),
        ]),
        blocks: BTreeMap::from([
            (
                "b1".into(),
                BlockDayStats {
                    focus_seconds: 600.0,
                    blocked_apps: 4,
                    apps: BTreeMap::from([("steam".into(), 1), ("slack".into(), 2)]),
                    blocked_websites: 2,
                    websites: BTreeMap::from([
                        ("a.com".into(), 4),
                        ("b.com".into(), 2),
                        ("c.com".into(), 7),
                    ]),
                },
            ),
            (
                "b2".into(),
                BlockDayStats {
                    focus_seconds: 300.0,
                    blocked_apps: 1,
                    apps: BTreeMap::from([("discord".into(), 1)]),
                    blocked_websites: 3,
                    websites: BTreeMap::from([
                        ("x.com".into(), 1),
                        ("y.com".into(), 2),
                        ("z.com".into(), 3),
                    ]),
                },
            ),
        ]),
    };

    crate::state::sessions::merge_day_stats(&mut cur, &imp, 2);

    assert_eq!(cur.focus_seconds, 1500.0);
    assert_eq!(cur.blocked_apps, 5);
    assert_eq!(
        cur.apps,
        BTreeMap::from([
            ("discord".into(), 3),
            ("slack".into(), 2),
            ("steam".into(), 4),
        ])
    );
    assert_eq!(cur.blocked_websites, 8);
    // Existing domains update monotonically even at the cap; new domain "c.com" is dropped.
    assert_eq!(
        cur.websites,
        BTreeMap::from([("a.com".into(), 5), ("b.com".into(), 4)])
    );

    let b1 = &cur.blocks["b1"];
    assert_eq!(b1.focus_seconds, 900.0);
    assert_eq!(b1.blocked_apps, 4);
    assert_eq!(
        b1.apps,
        BTreeMap::from([("slack".into(), 2), ("steam".into(), 3)])
    );
    assert_eq!(b1.blocked_websites, 4);
    assert_eq!(
        b1.websites,
        BTreeMap::from([("a.com".into(), 4), ("b.com".into(), 3)])
    );

    // New block inserted and capped at max_websites = 2.
    let b2 = &cur.blocks["b2"];
    assert_eq!(b2.focus_seconds, 300.0);
    assert_eq!(b2.blocked_apps, 1);
    assert_eq!(b2.apps, BTreeMap::from([("discord".into(), 1)]));
    assert_eq!(b2.blocked_websites, 3);
    assert_eq!(
        b2.websites,
        BTreeMap::from([("x.com".into(), 1), ("y.com".into(), 2)])
    );
}

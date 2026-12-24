use super::*;

#[test]
fn start_tick_and_plan() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            apps: vec!["steam".into()],
            ..sites()
        },
        None,
    );
    assert!(d.tick(T, 1.0, 1.0).domains.is_empty());
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T
        )
        .ok
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert_eq!(
        plan.apps.block,
        vec![("steam".to_string(), "Social".to_string())]
    );
    assert!(d.tick(T + 31.0 * 60.0, 1.0, 1.0).domains.is_empty());
    // session cleared after it ended
    assert_eq!(d.p.blocks[0].rt.session_until, 0.0);
}

#[test]
fn filter_lists_are_enforced() {
    let cfg = BlockConfig {
        lists: vec!["games".into()],
        ..Default::default()
    };
    let (mut d, id) = daemon_with(cfg, None);
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 10,
                pomodoro: None
            },
            T
        )
        .ok,
        "a list alone is enough to start"
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(plan.domains.contains("store.steampowered.com"));
    assert!(plan.apps.block.iter().any(|(a, _)| a == "steam"));
}

#[test]
fn network_settings() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    assert!(
        d.p.settings.block_doh,
        "encrypted DNS blocking is on by default"
    );
    // nothing running: no network measures
    let plan = d.tick(T, 1.0, 1.0);
    assert!(!plan.block_doh && !plan.https_filter);
    let on = Settings {
        block_doh: true,
        https_filter: true,
        ..Settings::default()
    };
    assert!(d.handle(Request::SetSettings { settings: on }, T).ok);
    d.handle(
        Request::StartBlock {
            id,
            minutes: 30,
            pomodoro: None,
        },
        T,
    );
    let plan = d.tick(T + STRICT_UNDO_GRACE + 1.0, 1.0, 1.0);
    assert!(plan.block_doh && plan.https_filter);
    // locked: can't relax
    let off = Settings {
        block_doh: false,
        https_filter: false,
        ..Settings::default()
    };
    let r = d.handle(
        Request::SetSettings { settings: off },
        T + STRICT_UNDO_GRACE + 2.0,
    );
    assert!(!r.ok);
    assert!(
        r.error
            .unwrap()
            .contains("turn off encrypted DNS blocking or turn off HTTPS filtering")
    );
    assert!(d.status(T + STRICT_UNDO_GRACE + 2.0).settings.https_filter);
}

/// Websites added to a locked block, which is allowed, go behind the
/// ones it already blocked, so they can't push those out of the hosts
/// file's subdomains or Chromium's 1000-entry blocklist.
#[test]
fn websites_of_locked_blocks_come_first() {
    // A big unlocked block from before.
    let many: Vec<String> = (0..3000).map(|i| format!("a{i:04}.example")).collect();
    let (mut d, big) = daemon_with(
        BlockConfig {
            name: "Imported".into(),
            websites: many.clone(),
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                lock: LockKind::Strict,
                ..sites()
            },
            password: None,
        },
        T,
    );
    let locked = r.data.as_str().unwrap().to_string();
    for id in [&big, &locked] {
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T,
        );
    }
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    let plan = d.tick(after_grace, 1.0, 1.0);
    assert_eq!(plan.priority[0], "reddit.com");
    assert_eq!(plan.priority.len(), plan.domains.len());

    // Add thousands of sites that sort before it to the locked block.
    let mut cfg = (*d.p.blocks[1].config).clone();
    cfg.websites
        .extend((0..3000).map(|i| format!("a{i:04}.earlier")));
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: locked.clone(),
                config: cfg,
                password: None,
            },
            after_grace + 1.0
        )
        .ok
    );
    let plan = d.tick(after_grace + 2.0, 1.0, 1.0);
    assert_eq!(plan.priority[0], "reddit.com");
    assert!(plan.priority[1].ends_with(".earlier"));
    assert!(plan.priority[3001].ends_with(".example"));
    // Kept through a restart, forgotten once the lock is over.
    let json = serde_json::to_string(&d.p).unwrap();
    let mut d = Daemon::new(
        serde_json::from_str(&json).unwrap(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    assert_eq!(
        d.tick(after_grace + 3.0, 1.0, 1.0).priority[0],
        "reddit.com"
    );
    d.tick(T + 3601.0, 1.0, 1.0);
    assert!(d.p.lock_order.is_empty());
}

/// A block protected until a date is locked while it isn't running too, so
/// websites added then (or right after it was made) still go behind the
/// ones it had once it runs.
#[test]
fn websites_of_protected_blocks_keep_their_place() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            protect_until: T + 7.0 * DAY,
            ..sites()
        },
        None,
    );
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites
        .extend((0..3000).map(|i| format!("a{i:04}.earlier")));
    let update = Request::UpdateBlock {
        id: id.clone(),
        config: cfg,
        password: None,
    };
    assert!(d.handle(update, T).ok);
    d.tick(T + 1.0, 1.0, 1.0);
    assert!(d.p.lock_order.contains_key("reddit.com"));

    let start = Request::StartBlock {
        id,
        minutes: 60,
        pomodoro: None,
    };
    assert!(d.handle(start, T + DAY).ok);
    let plan = d.tick(T + DAY, 1.0, 1.0);
    assert_eq!(plan.priority[0], "reddit.com");
    assert!(plan.priority[1].ends_with(".earlier"));
}

#[test]
fn lock_order_tracks_dirty_dedup_and_resets_across_updates_and_ticks() {
    let protect_until = T + 7.0 * DAY;
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            protect_until,
            websites: vec![
                "reddit.com".into(),
                "reddit.com".into(),
                "news.ycombinator.com".into(),
            ],
            ..Default::default()
        },
        None,
    );

    // Protected (non-enforcing) block enters lock_order during build_plan, deduplicating sites.
    d.config_dirty = false;
    let plan = d.tick(T, 1.0, 1.0);
    assert!(plan.domains.is_empty());
    assert!(
        d.config_dirty,
        "recording new locked sites marks config dirty"
    );
    assert_eq!(d.p.lock_order.len(), 2);
    assert_eq!(d.p.lock_order.get("news.ycombinator.com"), Some(&0));
    assert_eq!(d.p.lock_order.get("reddit.com"), Some(&1));
    assert_eq!(d.p.next_lock_order, 2);

    // Steady-state tick does not re-dirty state or advance next_lock_order.
    d.config_dirty = false;
    d.tick(T + 1.0, 1.0, 1.0);
    assert!(!d.config_dirty);
    assert_eq!(d.p.next_lock_order, 2);

    // Updating the locked block with a new site (plus duplicates) assigns the next slot on tick.
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites.push("alpha.example".into());
    cfg.websites.push("alpha.example".into());
    assert!(
        d.handle(
            Request::UpdateBlock {
                id,
                config: cfg,
                password: None,
            },
            T + 2.0,
        )
        .ok
    );
    d.config_dirty = false;
    d.tick(T + 3.0, 1.0, 1.0);
    assert!(
        d.config_dirty,
        "recording newly added locked site marks config dirty"
    );
    assert_eq!(d.p.lock_order.get("alpha.example"), Some(&2));
    assert_eq!(d.p.next_lock_order, 3);

    // Once protection expires and no block is locked, lock_order is pruned and next_lock_order resets to 0.
    d.config_dirty = false;
    d.tick(protect_until + 1.0, 1.0, 1.0);
    assert!(d.config_dirty, "pruning lock_order marks config dirty");
    assert!(d.p.lock_order.is_empty());
    assert_eq!(d.p.next_lock_order, 0);

    // Subsequent tick with empty lock_order stays clean.
    d.config_dirty = false;
    d.tick(protect_until + 2.0, 1.0, 1.0);
    assert!(!d.config_dirty);
    assert_eq!(d.p.next_lock_order, 0);
}

#[test]
fn steady_state_tick_reuses_cached_plan() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Strict,
            ..sites()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 60,
                pomodoro: None
            },
            T
        )
        .ok
    );

    let first = d.tick(T, 1.0, 1.0);
    let gen_after_first = d.plan_generation;
    assert_eq!(gen_after_first, 1);
    assert!(first.domains.contains("reddit.com"));

    for step in 1..=5 {
        let next = d.tick(T + step as f64, 1.0, 1.0);
        assert!(
            Arc::ptr_eq(&first, &next),
            "unchanged tick {step} should reuse cached Arc<Plan>"
        );
        assert_eq!(d.plan_generation, gen_after_first);
    }
}

#[test]
fn plan_rebuilds_on_requests_and_time_transitions() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            lock: LockKind::Random,
            random_length: 10,
            allowance_minutes: 10,
            ..sites()
        },
        None,
    );

    // Initial tick builds generation 1.
    let p0 = d.tick(T, 1.0, 1.0);
    assert_eq!(d.plan_generation, 1);
    assert!(p0.domains.is_empty());

    // StartBlock -> enforces on next tick.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T + 1.0
        )
        .ok
    );
    let p_start = d.tick(T + 1.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 2);
    assert!(!Arc::ptr_eq(&p0, &p_start));
    assert!(p_start.domains.contains("reddit.com"));

    // UpdateBlock (adding a website while locked) -> rebuilds on next tick.
    let mut updated_cfg = (*d.p.blocks[0].config).clone();
    updated_cfg.websites.push("news.ycombinator.com".into());
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: updated_cfg,
                password: None,
            },
            T + 2.0
        )
        .ok
    );
    let p_update = d.tick(T + 2.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 3);
    assert!(p_update.domains.contains("news.ycombinator.com"));

    // TakeBreak -> pauses enforcement on next tick.
    assert!(
        d.handle(
            Request::TakeBreak {
                id: id.clone(),
                minutes: 5,
            },
            T + 3.0
        )
        .ok
    );
    let p_break = d.tick(T + 3.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 4);
    assert!(p_break.domains.is_empty());

    // EndBreak -> resumes enforcement on next tick.
    assert!(d.handle(Request::EndBreak { id: id.clone() }, T + 4.0).ok);
    let p_resumed = d.tick(T + 4.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 5);
    assert!(p_resumed.domains.contains("reddit.com"));

    // SetSettings -> updates plan flags on next tick.
    let mut settings = d.p.settings.clone();
    settings.https_filter = true;
    assert!(d.handle(Request::SetSettings { settings }, T + 5.0).ok);
    let p_settings = d.tick(T + 5.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 6);
    assert!(p_settings.https_filter);

    // Freeze -> sets plan.frozen on next tick.
    assert!(d.handle(Request::Freeze { minutes: 1 }, T + 6.0).ok);
    let p_frozen = d.tick(T + 6.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 7);
    assert!(p_frozen.frozen);

    // Thaw -> clears plan.frozen on next tick.
    let p_thawed = d.tick(T + 70.0, 64.0, 64.0);
    assert_eq!(d.plan_generation, 8);
    assert!(!p_thawed.frozen);

    // Unlock settings -> removes block from settings-locked set and prunes lock_order on next tick.
    let challenge = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Settings,
            },
            T + 71.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: challenge,
                scope: UnlockScope::Settings,
            },
            T + 80.0
        )
        .ok
    );
    let _p_unlocked = d.tick(T + 80.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 9);
    assert!(d.p.lock_order.is_empty());

    // Unlock session, then StopBlock -> stops enforcing on next tick.
    let session_challenge = d
        .handle(
            Request::UnlockChallenge {
                id: id.clone(),
                scope: UnlockScope::Session,
            },
            T + 81.0,
        )
        .data
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.handle(
            Request::Unlock {
                id: id.clone(),
                response: session_challenge,
                scope: UnlockScope::Session,
            },
            T + 90.0
        )
        .ok
    );
    assert!(d.handle(Request::StopBlock { id: id.clone() }, T + 91.0).ok);
    let p_stopped = d.tick(T + 91.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 10);
    assert!(p_stopped.domains.is_empty());

    // CreateBlock -> marks plan dirty and increments generation on next tick.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Second".into(),
                websites: vec!["example.org".into()],
                ..Default::default()
            },
            password: None,
        },
        T + 92.0,
    );
    assert!(r.ok);
    let id2 = r.data.as_str().unwrap().to_string();
    let _p_created = d.tick(T + 92.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 11);

    // DeleteBlock -> marks plan dirty and increments generation on next tick.
    assert!(d.handle(Request::DeleteBlock { id: id2 }, T + 93.0).ok);
    let _p_deleted = d.tick(T + 93.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, 12);

    // Scheduled window start and end transitions.
    let mut sched_d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let r = sched_d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Scheduled".into(),
                websites: vec!["scheduled.example".into()],
                schedule: window_around_t(),
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        T - 3700.0,
    );
    assert!(r.ok);
    let p_before = sched_d.tick(T - 3700.0, 1.0, 1.0);
    assert!(p_before.domains.is_empty());
    let g1 = sched_d.plan_generation;

    // Enter scheduled window.
    let p_in = sched_d.tick(T, 3700.0, 3700.0);
    assert!(p_in.domains.contains("scheduled.example"));
    assert_eq!(sched_d.plan_generation, g1 + 1);

    // Steady tick inside scheduled window reuses cached plan.
    let p_in2 = sched_d.tick(T + 1.0, 1.0, 1.0);
    assert!(Arc::ptr_eq(&p_in, &p_in2));
    assert_eq!(sched_d.plan_generation, g1 + 1);

    // Exit scheduled window.
    let p_after = sched_d.tick(T + 3700.0, 3699.0, 3699.0);
    assert!(p_after.domains.is_empty());
    assert_eq!(sched_d.plan_generation, g1 + 2);

    // Pomodoro break transitions (focus -> break -> focus).
    let (mut pomo_d, pomo_id) = daemon_with(
        BlockConfig {
            break_every: 25,
            break_length: 5,
            ..sites()
        },
        None,
    );
    assert!(
        pomo_d
            .handle(
                Request::StartBlock {
                    id: pomo_id,
                    minutes: 60,
                    pomodoro: None,
                },
                T
            )
            .ok
    );
    let p_focus1 = pomo_d.tick(T, 1.0, 1.0);
    assert!(p_focus1.domains.contains("reddit.com"));
    let g_focus1 = pomo_d.plan_generation;

    // Steady-state during focus reuses cached plan.
    let p_focus1_again = pomo_d.tick(T + 10.0, 10.0, 10.0);
    assert!(Arc::ptr_eq(&p_focus1, &p_focus1_again));
    assert_eq!(pomo_d.plan_generation, g_focus1);

    // Enter Pomodoro break at 25 min + 1s.
    let p_pomo_break = pomo_d.tick(T + 25.0 * 60.0 + 1.0, 1.0, 1.0);
    assert!(p_pomo_break.domains.is_empty());
    assert_eq!(pomo_d.plan_generation, g_focus1 + 1);

    // Return to focus at 30 min + 1s.
    let p_focus2 = pomo_d.tick(T + 30.0 * 60.0 + 1.0, 1.0, 1.0);
    assert!(p_focus2.domains.contains("reddit.com"));
    assert_eq!(pomo_d.plan_generation, g_focus1 + 2);
}

#[test]
fn locked_update_places_new_websites_after_existing_in_priority() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Locked".into(),
            websites: vec!["zeta.example".into(), "middle.example".into()],
            lock: LockKind::Strict,
            ..Default::default()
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
            T
        )
        .ok
    );
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    let p1 = d.tick(after_grace, 1.0, 1.0);
    assert_eq!(p1.priority, vec!["middle.example", "zeta.example"]);
    let gen1 = d.plan_generation;

    // Add websites that sort alphabetically before the existing locked ones.
    let mut cfg = (*d.p.blocks[0].config).clone();
    cfg.websites.push("beta.example".into());
    cfg.websites.push("alpha.example".into());
    assert!(
        d.handle(
            Request::UpdateBlock {
                id,
                config: cfg,
                password: None,
            },
            after_grace + 1.0
        )
        .ok
    );
    let p2 = d.tick(after_grace + 2.0, 1.0, 1.0);
    assert_eq!(d.plan_generation, gen1 + 1);
    assert_eq!(
        p2.priority,
        vec![
            "middle.example",
            "zeta.example",
            "alpha.example",
            "beta.example",
        ]
    );
}

#[test]
fn build_plan_attaches_block_metadata_per_domain() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));
    let r1 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Morning Focus".into(),
                websites: vec!["reddit.com".into(), "news.ycombinator.com".into()],
                allowance_minutes: 10,
                lock: LockKind::None,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id1: String = serde_json::from_value(r1.data).unwrap();
    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Deep Sprint".into(),
                websites: vec!["reddit.com".into()],
                allowance_minutes: 0,
                lock: LockKind::Strict,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    let id2: String = serde_json::from_value(r2.data).unwrap();

    // Start only Morning Focus for 30 minutes: both domains have break_available = true.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id1.clone(),
                minutes: 30,
                pomodoro: None,
            },
            T
        )
        .ok
    );
    let plan = d.tick(T, 1.0, 1.0);
    let reddit = plan.domain_meta.get("reddit.com").unwrap();
    assert_eq!(reddit.block_name, "Morning Focus");
    assert_eq!(reddit.unblock_at, Some(T + 1800.0));
    assert!(reddit.break_available);
    let hn = plan.domain_meta.get("news.ycombinator.com").unwrap();
    assert_eq!(hn.block_name, "Morning Focus");
    assert!(hn.break_available);

    // Start Deep Sprint for 90 minutes (no allowance): reddit.com now takes the later
    // unblock timestamp and marks break_available = false, while news.ycombinator.com stays unaffected.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2,
                minutes: 90,
                pomodoro: None,
            },
            T + 1.0
        )
        .ok
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    let reddit = plan.domain_meta.get("reddit.com").unwrap();
    assert_eq!(reddit.block_name, "Deep Sprint");
    assert_eq!(reddit.unblock_at, Some(T + 1.0 + 5400.0));
    assert!(!reddit.break_available);
    let hn = plan.domain_meta.get("news.ycombinator.com").unwrap();
    assert_eq!(hn.block_name, "Morning Focus");
    assert!(hn.break_available);
}

#[test]
fn website_allowlist_plan_intersection_and_network_protections() {
    let mut d = Daemon::new(
        Persisted::default(),
        "b1".into(),
        Capabilities::all("Linux"),
    );
    // Even with settings off, enforcing an allowlist block turns on block_doh and https_filter.
    d.p.settings = Settings {
        block_doh: false,
        https_filter: false,
        ..Settings::default()
    };

    // Block 1: Allow docs.rs, rust-lang.org, github.com (locked).
    let id1: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Research".into(),
                    website_mode: WebsiteMode::Allow,
                    websites: vec![
                        "docs.rs".into(),
                        "rust-lang.org".into(),
                        "github.com".into(),
                    ],
                    lock: LockKind::Strict,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();
    // Block 2: Allow sub.docs.rs, rust-lang.org, github.com (unlocked).
    let id2: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "StrictResearch".into(),
                    website_mode: WebsiteMode::Allow,
                    websites: vec![
                        "sub.docs.rs".into(),
                        "rust-lang.org".into(),
                        "github.com".into(),
                    ],
                    lock: LockKind::None,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();
    // Block 3: Deny github.com.
    let id3: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "NoGitHub".into(),
                    website_mode: WebsiteMode::Block,
                    websites: vec!["github.com".into()],
                    lock: LockKind::None,
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();

    for id in [&id1, &id2, &id3] {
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
    }

    let plan = d.tick(T + STRICT_UNDO_GRACE + 1.0, 0.0, 0.0);
    assert!(plan.block_doh);
    assert!(plan.https_filter);
    assert_eq!(plan.allow_domains.len(), 2);
    assert!(plan.domains.contains("github.com"));
    // Fail-closed intersection:
    // - github.com is denied by Block 3 -> excluded
    // - docs.rs is not permitted by Block 2 -> excluded
    // - sub.docs.rs is permitted by Block 1 (via docs.rs) and Block 2 -> included
    // - rust-lang.org is permitted by both -> included, and comes before unlocked sub.docs.rs!
    assert_eq!(
        plan.allowed_priority,
        vec!["rust-lang.org".to_string(), "sub.docs.rs".to_string()]
    );
}

#[test]
fn max_blocks_tick_and_status_wire_do_not_recompile_schedules() {
    use deepwork_core::model::{
        DEFAULT_WARNING_MINUTES, minute_of_week_call_count, schedule_compile_count,
    };

    let week_start = T - minute_of_week_in(T, &system_zone()) * 60.0;
    let mut d = Daemon::new(
        Persisted::default(),
        "perf-boot".into(),
        Capabilities::all("test"),
    );
    let mon_1000 = week_start + 10.0 * 3600.0;
    let mon_0855 = week_start + 8.0 * 3600.0 + 55.0 * 60.0;
    d.follow_zone_with(system_zone(), mon_1000);

    let schedule: Vec<[u32; 2]> = (0..5)
        .map(|day| [day * 1440 + 9 * 60, day * 1440 + 17 * 60])
        .chain([[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]])
        .collect();
    for i in 0..MAX_BLOCKS {
        let cfg = BlockConfig {
            name: format!("Block {i}"),
            websites: vec![format!("site{i}.example.com")],
            schedule: schedule.clone(),
            schedule_enabled: true,
            lock: if i % 3 == 0 {
                LockKind::Strict
            } else {
                LockKind::None
            },
            break_every: if i % 2 == 0 { 25 } else { 0 },
            break_length: if i % 2 == 0 { 5 } else { 0 },
            ..Default::default()
        };
        let r = d.handle(
            Request::CreateBlock {
                config: cfg,
                password: None,
            },
            mon_1000,
        );
        assert!(r.ok, "{:?}", r.error);
    }
    assert_eq!(d.p.blocks.len(), MAX_BLOCKS);
    assert_eq!(d.compiled_schedules.len(), MAX_BLOCKS);
    assert_eq!(d.p.settings.warning_minutes, DEFAULT_WARNING_MINUTES);

    let req = Request::Status {
        known_config_version: Some(d.config_version),
    };

    // Active pass: tick + status_wire must perform 0 schedule compilations and 1 minute_of_week_in each.
    let c0 = schedule_compile_count();
    let m0 = minute_of_week_call_count();
    let plan = d.tick(mon_1000, 1.0, 1.0);
    assert_eq!(schedule_compile_count(), c0);
    assert_eq!(minute_of_week_call_count(), m0 + 1);
    assert_eq!(plan.domains.len(), MAX_BLOCKS);

    let c1 = schedule_compile_count();
    let m1 = minute_of_week_call_count();
    let wire = d
        .handle_read_to_wire(&req, mon_1000)
        .expect("status handled under read lock");
    assert!(!wire.is_empty());
    assert_eq!(schedule_compile_count(), c1);
    assert_eq!(minute_of_week_call_count(), m1 + 1);

    // Inactive pass with advance warnings active for all 500 blocks: still 0 compilations and 1 minute_of_week_in.
    let c2 = schedule_compile_count();
    let m2 = minute_of_week_call_count();
    let plan_off = d.tick(mon_0855, 1.0, 1.0);
    assert_eq!(schedule_compile_count(), c2);
    assert_eq!(minute_of_week_call_count(), m2 + 1);
    assert!(plan_off.domains.is_empty());

    // block_status helper also uses compiled schedules without recompiling.
    let c3 = schedule_compile_count();
    let bs = d.block_status(&d.p.blocks[0], mon_1000);
    assert_eq!(schedule_compile_count(), c3);
    assert_eq!(bs.id, d.status(mon_1000).blocks[0].id);
    assert!(bs.active && bs.enforcing && bs.locked);
}

#[test]
fn compiled_schedule_lifecycle_and_break_resume_warnings() {
    use deepwork_core::model::schedule_compile_count;

    let week_start = T - minute_of_week_in(T, &system_zone()) * 60.0;
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );
    let mon_0900 = week_start + 9.0 * 3600.0;
    d.follow_zone_with(system_zone(), mon_0900);

    let cfg = BlockConfig {
        name: "Deep".into(),
        websites: vec!["reddit.com".into()],
        schedule: vec![[9 * 60, 10 * 60], [11 * 60, 12 * 60]],
        schedule_enabled: true,
        lock: LockKind::None,
        allowance_minutes: 60,
        break_every: 25,
        break_length: 5,
        ..Default::default()
    };
    let id: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: cfg.clone(),
                password: None,
            },
            mon_0900,
        )
        .data,
    )
    .unwrap();
    assert!(d.compiled_schedules.contains_key(&id));

    // Start enforcing at 09:00, then take a 10-minute manual break at 09:18 so
    // pause_until = 09:28 falls inside the 09:25-09:30 pomodoro break -> resumes at 09:30.
    let _ = d.tick(mon_0900, 1.0, 1.0);
    let mon_0918 = mon_0900 + 18.0 * 60.0;
    let r = d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 10,
        },
        mon_0918 - EXIT_COOLDOWN_SECONDS,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    let r = d.handle(
        Request::TakeBreak {
            id: id.clone(),
            minutes: 10,
        },
        mon_0918,
    );
    assert!(r.ok, "{:?}", r.error);
    // At 09:25 (5 minutes before 09:30), a BreakEnd warning should fire with 0 recompilations.
    let mon_0925 = mon_0900 + 25.0 * 60.0;
    let c0 = schedule_compile_count();
    let _ = d.tick(mon_0925, 1.0, 1.0);
    assert_eq!(schedule_compile_count(), c0);
    assert!(
        d.events
            .iter()
            .any(|e| e.kind == "block_warning" && e.title == "Deep resumes soon"),
        "expected break-end warning at 09:25 for 09:30 resume"
    );

    // Update schedule to 13:00-14:00: weakening an active unlocked block requires
    // the exit cooldown first, then updates the compiled schedule immediately.
    let updated = BlockConfig {
        schedule: vec![[13 * 60, 14 * 60]],
        ..cfg
    };
    let r = d.handle(
        Request::UpdateBlock {
            id: id.clone(),
            config: updated.clone(),
            password: None,
        },
        mon_0925 + 1.0,
    );
    assert!(!r.ok);
    assert_eq!(r.error_code, Some(ErrorCode::Cooldown));
    let update_at = mon_0925 + 1.0 + EXIT_COOLDOWN_SECONDS;
    assert!(
        d.handle(
            Request::UpdateBlock {
                id: id.clone(),
                config: updated,
                password: None,
            },
            update_at,
        )
        .ok
    );
    let c1 = schedule_compile_count();
    let _ = d.tick(update_at + 1.0, 1.0, 1.0);
    assert_eq!(schedule_compile_count(), c1);
    assert!(!d.status(update_at + 1.0).blocks[0].active);
    let mon_1330 = week_start + 13.5 * 3600.0;
    assert!(d.status(mon_1330).blocks[0].active);

    // Delete block: compiled schedule entry must be removed.
    assert!(
        d.handle(Request::DeleteBlock { id: id.clone() }, update_at + 2.0)
            .ok
    );
    assert!(!d.compiled_schedules.contains_key(&id));
}

#[test]
#[ignore = "manual benchmark: run with --release -- --ignored --nocapture"]
fn bench_max_blocks_tick_and_status_wire() {
    use std::time::Instant;

    let mut d = Daemon::new(
        Persisted::default(),
        "bench-boot".into(),
        Capabilities::all("test"),
    );
    let week_start = T - minute_of_week_in(T, &system_zone()) * 60.0;
    let mon_1000 = week_start + 10.0 * 3600.0;
    d.follow_zone_with(system_zone(), mon_1000);
    let schedule: Vec<[u32; 2]> = (0..5)
        .map(|day| [day * 1440 + 9 * 60, day * 1440 + 17 * 60])
        .chain([[6 * 1440 + 22 * 60, WEEK_MINUTES], [0, 120]])
        .collect();
    for i in 0..MAX_BLOCKS {
        let cfg = BlockConfig {
            name: format!("Block {i}"),
            websites: vec![format!("site{i}.example.com")],
            schedule: schedule.clone(),
            schedule_enabled: true,
            lock: if i % 3 == 0 {
                LockKind::Strict
            } else {
                LockKind::None
            },
            break_every: if i % 2 == 0 { 25 } else { 0 },
            break_length: if i % 2 == 0 { 5 } else { 0 },
            ..Default::default()
        };
        let r = d.handle(
            Request::CreateBlock {
                config: cfg,
                password: None,
            },
            T,
        );
        assert!(r.ok, "{:?}", r.error);
    }
    assert_eq!(d.p.blocks.len(), MAX_BLOCKS);
    assert_eq!(
        d.p.settings.warning_minutes,
        deepwork_core::model::DEFAULT_WARNING_MINUTES
    );

    d.follow_zone_with(system_zone(), mon_1000);
    let req = Request::Status {
        known_config_version: Some(d.config_version),
    };

    // Warmup
    for step in 0..5 {
        let now = mon_1000 + step as f64;
        let _ = d.tick(now, 1.0, 1.0);
        let _ = d.handle_read_to_wire(&req, now);
    }

    let iters = 200u32;
    let t0 = Instant::now();
    for step in 0..iters {
        let now = mon_1000 + 10.0 + step as f64;
        let _ = std::hint::black_box(d.tick(now, 1.0, 1.0));
    }
    let tick_elapsed = t0.elapsed();

    let t1 = Instant::now();
    for step in 0..iters {
        let now = mon_1000 + 10.0 + step as f64;
        let _ = std::hint::black_box(d.handle_read_to_wire(&req, now));
    }
    let status_elapsed = t1.elapsed();

    println!(
        "BENCH MAX_BLOCKS={MAX_BLOCKS} iters={iters}: tick={:.3} ms/op ({:.1} us/op), status_wire={:.3} ms/op ({:.1} us/op)",
        tick_elapsed.as_secs_f64() * 1000.0 / iters as f64,
        tick_elapsed.as_secs_f64() * 1_000_000.0 / iters as f64,
        status_elapsed.as_secs_f64() * 1000.0 / iters as f64,
        status_elapsed.as_secs_f64() * 1_000_000.0 / iters as f64,
    );
}

#[test]
fn visit_effective_websites_matches_effective_websites_across_modes_and_exceptions() {
    let vpn_domain = deepwork_core::lists::get(HARDCORE_LIST).unwrap().websites[0];
    let cases = [
        // Plain block without exceptions.
        BlockConfig {
            websites: vec!["reddit.com".into(), "sub.reddit.com".into()],
            lists: vec!["social".into()],
            ..Default::default()
        },
        // Block with exact, subdomain, and non-matching exceptions.
        BlockConfig {
            websites: vec![
                "example.com".into(),
                "a.b.example.com".into(),
                "notexample.com".into(),
                "keep.org".into(),
            ],
            lists: vec!["social".into()],
            website_exceptions: vec!["example.com".into(), "instagram.com".into()],
            ..Default::default()
        },
        // Hardcore block with exceptions targeting both HARDCORE_LIST and non-hardcore domains.
        BlockConfig {
            lock: LockKind::Hardcore,
            websites: vec![
                "example.com".into(),
                "sub.example.com".into(),
                format!("sub.{vpn_domain}"),
            ],
            lists: vec!["social".into()],
            website_exceptions: vec![
                vpn_domain.into(),
                "example.com".into(),
                "instagram.com".into(),
            ],
            ..Default::default()
        },
        // Allowlist mode with filter lists and non-empty website_exceptions (ignored in Allow mode).
        BlockConfig {
            website_mode: WebsiteMode::Allow,
            websites: vec!["docs.rs".into()],
            lists: vec!["social".into()],
            website_exceptions: vec!["instagram.com".into()],
            ..Default::default()
        },
        // Hardcore allowlist mode.
        BlockConfig {
            lock: LockKind::Hardcore,
            website_mode: WebsiteMode::Allow,
            websites: vec!["docs.rs".into()],
            website_exceptions: vec![vpn_domain.into()],
            ..Default::default()
        },
    ];

    for (idx, cfg) in cases.iter().enumerate() {
        let mut visited = BTreeSet::new();
        visit_effective_websites(cfg, |site| {
            visited.insert(site.to_string());
        });
        assert_eq!(
            visited,
            cfg.effective_websites(),
            "case {idx}: visit_effective_websites diverged from BlockConfig::effective_websites"
        );
    }
}

#[test]
fn plan_priority_unlocked_empty_lock_order_is_alphabetical() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Unlocked".into(),
            websites: vec![
                "z.example".into(),
                "a.example".into(),
                "m.example".into(),
                "b.example".into(),
            ],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 60,
                pomodoro: None
            },
            T
        )
        .ok
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(d.p.lock_order.is_empty());
    assert_eq!(
        plan.priority,
        vec![
            "a.example".to_string(),
            "b.example".to_string(),
            "m.example".to_string(),
            "z.example".to_string(),
        ]
    );
}

#[test]
fn plan_priority_mixed_locked_unlocked_and_boundary_lock_order() {
    let (mut d, locked_id) = daemon_with(
        BlockConfig {
            name: "Locked".into(),
            websites: vec![
                "z.example".into(),
                "m.example".into(),
                "d.example".into(),
                "b.example".into(),
                "c.example".into(),
            ],
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    let unlocked_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "Unlocked".into(),
                    websites: vec!["e.example".into(), "a.example".into()],
                    lock: LockKind::None,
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

    for id in [&locked_id, &unlocked_id] {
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
    }

    // Seed persisted lock_order with non-alphabetical order, duplicate keys,
    // and a boundary u64::MAX key to verify stable tie-breaking.
    d.p.lock_order = Arc::new(BTreeMap::from([
        ("z.example".into(), 0),
        ("m.example".into(), 1),
        ("d.example".into(), 2),
        ("b.example".into(), 2),
        ("c.example".into(), u64::MAX),
    ]));
    d.plan_dirty = true;

    let plan = d.tick(T + STRICT_UNDO_GRACE + 1.0, 1.0, 1.0);
    let mut expected: Vec<String> = plan.domains.iter().cloned().collect();
    expected.sort_by_key(|site| d.p.lock_order.get(site).copied().unwrap_or(u64::MAX));
    assert_eq!(
        expected,
        vec![
            "z.example".to_string(),
            "m.example".to_string(),
            "b.example".to_string(),
            "d.example".to_string(),
            "a.example".to_string(),
            "c.example".to_string(),
            "e.example".to_string(),
        ]
    );
    assert_eq!(plan.priority, expected);
}

#[test]
fn allowed_priority_empty_mixed_and_boundary_lock_order() {
    // 1. Empty lock_order: unlocked allowlist stays alphabetical without sorting.
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "AllowUnlocked".into(),
            website_mode: WebsiteMode::Allow,
            websites: vec!["z.example".into(), "a.example".into(), "m.example".into()],
            lock: LockKind::None,
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 60,
                pomodoro: None
            },
            T
        )
        .ok
    );
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(d.p.lock_order.is_empty());
    assert_eq!(
        plan.allowed_priority,
        vec![
            "a.example".to_string(),
            "m.example".to_string(),
            "z.example".to_string(),
        ]
    );

    // 2. Mixed locked/unlocked allowlist domains with duplicate and u64::MAX keys.
    let (mut d, locked_id) = daemon_with(
        BlockConfig {
            name: "AllowLocked".into(),
            website_mode: WebsiteMode::Allow,
            websites: vec![
                "z.example".into(),
                "m.example".into(),
                "d.example".into(),
                "b.example".into(),
                "c.example".into(),
                "parent.example".into(),
            ],
            lock: LockKind::Strict,
            ..Default::default()
        },
        None,
    );
    let unlocked_allow_id = d
        .handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "AllowUnlocked".into(),
                    website_mode: WebsiteMode::Allow,
                    websites: vec![
                        "z.example".into(),
                        "m.example".into(),
                        "d.example".into(),
                        "b.example".into(),
                        "c.example".into(),
                        // Subdomains of locked `parent.example` are permitted by both blocks
                        // while remaining absent from `lock_order`.
                        "a.parent.example".into(),
                        "e.parent.example".into(),
                    ],
                    lock: LockKind::None,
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

    for id in [&locked_id, &unlocked_allow_id] {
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
    }

    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    d.p.lock_order = Arc::new(BTreeMap::from([
        ("z.example".into(), 0),
        ("m.example".into(), 1),
        ("d.example".into(), 2),
        ("b.example".into(), 2),
        ("c.example".into(), u64::MAX),
        ("parent.example".into(), 3),
    ]));
    d.plan_dirty = true;

    let plan = d.tick(after_grace, 1.0, 1.0);
    assert!(!d.p.lock_order.contains_key("a.parent.example"));
    assert!(!d.p.lock_order.contains_key("e.parent.example"));
    let mut expected = vec![
        "a.parent.example".to_string(),
        "b.example".to_string(),
        "c.example".to_string(),
        "d.example".to_string(),
        "e.parent.example".to_string(),
        "m.example".to_string(),
        "z.example".to_string(),
    ];
    expected.sort_by_key(|site| d.p.lock_order.get(site).copied().unwrap_or(u64::MAX));
    assert_eq!(
        expected,
        vec![
            "z.example".to_string(),
            "m.example".to_string(),
            "b.example".to_string(),
            "d.example".to_string(),
            "a.parent.example".to_string(),
            "c.example".to_string(),
            "e.parent.example".to_string(),
        ]
    );
    assert_eq!(plan.allowed_priority, expected);
}

#[test]
fn website_allowlist_parent_with_denied_subdomain_enforces_deny_precedence() {
    use std::collections::HashSet;

    let mut d = Daemon::new(
        Persisted::default(),
        "b1".into(),
        Capabilities::all("Linux"),
    );

    // Block 1: Allow parent domain example.com and unrelated docs.rs.
    let id1: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "AllowParent".into(),
                    website_mode: WebsiteMode::Allow,
                    websites: vec!["example.com".into(), "docs.rs".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();
    // Block 2: Deny subdomain bad.example.com.
    let id2: String = serde_json::from_value(
        d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: "DenySubdomain".into(),
                    website_mode: WebsiteMode::Block,
                    websites: vec!["bad.example.com".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        )
        .data,
    )
    .unwrap();

    for id in [&id1, &id2] {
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
    }

    let plan = d.tick(T + 1.0, 0.0, 0.0);
    assert!(plan.domains.contains("bad.example.com"));
    assert_eq!(plan.priority, vec!["bad.example.com".to_string()]);
    assert_eq!(
        plan.allowed_priority,
        vec!["docs.rs".to_string(), "example.com".to_string()]
    );

    // Linux WebRules evaluates blocked before allowlists.
    let rules = crate::webfilter::WebRules {
        blocked: plan.domains.iter().cloned().collect::<HashSet<_>>(),
        allowlists: plan
            .allow_domains
            .iter()
            .map(|allow| crate::webfilter::AllowlistRule {
                id: allow.block_id.clone(),
                domains: allow.domains.iter().cloned().collect::<HashSet<_>>(),
                meta: allow.meta.clone(),
            })
            .collect(),
    };
    assert!(!rules.is_blocked("example.com"));
    assert!(!rules.is_blocked("good.example.com"));
    assert!(rules.is_blocked("bad.example.com"));
    assert!(rules.is_blocked("deep.bad.example.com"));
    assert!(rules.is_blocked("other.org"));

    // Chromium policy preserves all websites + denied subdomain in URLBlocklist and parent in URLAllowlist.
    let chrome = crate::browser::chromium_policy(
        &plan.browser_priority,
        Some(&plan.allowed_priority),
        &plan.browser_exceptions,
    );
    assert_eq!(
        chrome["URLBlocklist"],
        serde_json::json!(["http://*", "https://*", "bad.example.com"])
    );
    assert_eq!(
        chrome["URLAllowlist"],
        serde_json::json!(["docs.rs", "example.com", "localhost", "127.0.0.1", "[::1]"])
    );

    // Firefox policy writes bad.example.com to Block and omits *://*.example.com/* from Exceptions.
    let ff = crate::browser::firefox_policy(
        &serde_json::json!({"policies": {}}),
        &serde_json::json!({"policies": {}}),
        &plan.browser_priority,
        Some(&plan.allowed_priority),
        &plan.browser_exceptions,
    );
    let block = ff
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    let exceptions = ff
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(block.contains(&serde_json::json!("*://*/*")));
    assert!(block.contains(&serde_json::json!("*://bad.example.com/*")));
    assert!(block.contains(&serde_json::json!("*://*.bad.example.com/*")));
    assert!(exceptions.contains(&serde_json::json!("*://example.com/*")));
    assert!(!exceptions.contains(&serde_json::json!("*://*.example.com/*")));
    assert!(exceptions.contains(&serde_json::json!("*://docs.rs/*")));
    assert!(exceptions.contains(&serde_json::json!("*://*.docs.rs/*")));
}

#[test]
fn block_blocks_nothing_handles_empty_allowlists_exceptions_and_cache_fallback() {
    let start = T + 600.0;
    let local_mow = deepwork_core::model::minute_of_week(start) as u32;
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );

    // 1. Empty WebsiteMode::Allow block: block_counts is (0, 0), yet it blocks all websites.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Strict Web Allow".into(),
                website_mode: WebsiteMode::Allow,
                websites: vec![],
                schedule: vec![[local_mow, local_mow + 60]],
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let web_allow_id: String = serde_json::from_value(r.data).unwrap();
    assert_eq!(d.block_counts.get(&web_allow_id), Some(&(0, 0)));
    assert!(!d.block_blocks_nothing(&d.p.blocks[0]));

    // 2. Empty AppMode::Allow block: block_counts is (0, 0), yet it blocks all apps.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Strict App Allow".into(),
                app_mode: AppMode::Allow,
                apps: vec![],
                schedule: vec![[local_mow, local_mow + 60]],
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let app_allow_id: String = serde_json::from_value(r.data).unwrap();
    assert_eq!(d.block_counts.get(&app_allow_id), Some(&(0, 0)));
    assert!(!d.block_blocks_nothing(&d.p.blocks[1]));

    // 3. Normal block whose websites are all covered by website_exceptions -> blocks nothing.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "All Excepted".into(),
                websites: vec!["example.com".into(), "sub.example.com".into()],
                website_exceptions: vec!["example.com".into()],
                schedule: vec![[local_mow, local_mow + 60]],
                schedule_enabled: true,
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let excepted_id: String = serde_json::from_value(r.data).unwrap();
    assert_eq!(d.block_counts.get(&excepted_id), Some(&(0, 0)));
    assert!(d.block_blocks_nothing(&d.p.blocks[2]));

    // 4. Hardcore block whose own websites are all excepted -> still blocks HARDCORE_LIST.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Hardcore Excepted".into(),
                lock: LockKind::Hardcore,
                websites: vec!["example.com".into()],
                website_exceptions: vec!["example.com".into()],
                ..Default::default()
            },
            password: None,
        },
        start - 600.0,
    );
    assert!(r.ok);
    let hardcore_id: String = serde_json::from_value(r.data).unwrap();
    assert!(!d.block_blocks_nothing(&d.p.blocks[3]));

    // Scheduled warnings fire for both empty allowlists, never for the all-excepted block.
    d.tick(start - 300.0, 1.0, 1.0);
    let warnings = warning_events(&d);
    assert_eq!(warnings.len(), 2);
    assert!(
        warnings
            .iter()
            .any(|e| e.title.contains("Strict Web Allow"))
    );
    assert!(
        warnings
            .iter()
            .any(|e| e.title.contains("Strict App Allow"))
    );
    assert!(!warnings.iter().any(|e| e.title.contains("All Excepted")));

    // Starting empty allowlist and hardcore blocks succeeds; starting all-excepted fails.
    assert!(
        d.handle(
            Request::StartBlock {
                id: web_allow_id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            start - 250.0,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: app_allow_id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            start - 250.0,
        )
        .ok
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id: hardcore_id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            start - 250.0,
        )
        .ok
    );
    assert!(
        !d.handle(
            Request::StartBlock {
                id: excepted_id.clone(),
                minutes: 10,
                pomodoro: None,
            },
            start - 250.0,
        )
        .ok
    );

    // Fallback when block_counts lacks an entry still returns exact results.
    d.block_counts.clear();
    assert!(!d.block_blocks_nothing(&d.p.blocks[0]));
    assert!(!d.block_blocks_nothing(&d.p.blocks[1]));
    assert!(d.block_blocks_nothing(&d.p.blocks[2]));
    assert!(!d.block_blocks_nothing(&d.p.blocks[3]));
}

#[test]
fn steady_state_tick_stays_fast_with_large_website_lists() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("test"),
    );

    // Two large active enforcing blocks + one idle scheduled block with exceptions.
    for i in 0..2 {
        let websites: Vec<String> = (0..5_000)
            .map(|j| format!("site-{i}-{j}.example.com"))
            .collect();
        let r = d.handle(
            Request::CreateBlock {
                config: BlockConfig {
                    name: format!("Large Active {i}"),
                    websites,
                    website_exceptions: vec!["allowed.example.com".into()],
                    ..Default::default()
                },
                password: None,
            },
            T,
        );
        assert!(r.ok);
        let id: String = serde_json::from_value(r.data).unwrap();
        assert!(
            d.handle(
                Request::StartBlock {
                    id,
                    minutes: 60,
                    pomodoro: None
                },
                T
            )
            .ok
        );
    }

    let idle_websites: Vec<String> = (0..2_000)
        .map(|j| format!("idle-{j}.example.org"))
        .collect();
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Large Idle".into(),
                websites: idle_websites,
                website_exceptions: vec!["allowed.example.org".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok);

    // Warm up plan cache.
    let first_plan = d.tick(T + 1.0, 1.0, 1.0);
    let second_plan = d.tick(T + 2.0, 1.0, 1.0);
    assert!(std::sync::Arc::ptr_eq(&first_plan, &second_plan));

    let started = std::time::Instant::now();
    for step in 0..50 {
        let plan = d.tick(T + 3.0 + step as f64, 1.0, 1.0);
        assert!(std::sync::Arc::ptr_eq(&first_plan, &plan));
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(250),
        "50 steady-state ticks with 12k domains took {elapsed:?}, expected < 250ms"
    );
}

#[test]
fn plan_partitions_path_rules_and_path_exceptions_from_network_domains() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot".into(),
        Capabilities::all("Linux"),
    );

    // Block with a bare domain, a path rule, a wildcard rule, and a bare domain with a path exception.
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Focus".into(),
                websites: vec![
                    "news.ycombinator.com".into(),
                    "https://www.youtube.com/shorts".into(),
                    "reddit.com/r/*/top".into(),
                    "youtube.com".into(),
                ],
                website_exceptions: vec!["youtube.com/@mitocw".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok, "create failed: {:?}", r.error);
    let id: String = serde_json::from_value(r.data).unwrap();
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 60,
                pomodoro: None
            },
            T
        )
        .ok
    );

    let plan = d.tick(T + 1.0, 1.0, 1.0);

    // Only bare domains WITHOUT path exceptions go to /etc/hosts and the Linux SNI proxy.
    assert!(plan.domains.contains("news.ycombinator.com"));
    assert!(!plan.domains.contains("youtube.com"));
    assert!(!plan.domains.contains("youtube.com/shorts"));
    assert!(!plan.domains.contains("reddit.com/r/*/top"));

    // Browser policies receive all blocked rules AND the active path exception.
    assert!(
        plan.browser_priority
            .contains(&"news.ycombinator.com".to_string())
    );
    assert!(plan.browser_priority.contains(&"youtube.com".to_string()));
    assert!(
        plan.browser_priority
            .contains(&"youtube.com/shorts".to_string())
    );
    assert!(
        plan.browser_priority
            .contains(&"reddit.com/r/*/top".to_string())
    );
    assert_eq!(plan.browser_exceptions, vec!["youtube.com/@mitocw"]);

    // Verify translated Chromium and Firefox policies.
    let chrome =
        crate::browser::chromium_policy(&plan.browser_priority, None, &plan.browser_exceptions);
    let chrome_block = chrome["URLBlocklist"].as_array().unwrap();
    let chrome_allow = chrome["URLAllowlist"].as_array().unwrap();
    assert!(chrome_block.contains(&serde_json::json!("youtube.com")));
    assert!(chrome_block.contains(&serde_json::json!("youtube.com/shorts")));
    assert!(chrome_block.contains(&serde_json::json!("reddit.com/r/*/top")));
    assert!(chrome_allow.contains(&serde_json::json!("youtube.com/@mitocw")));

    let ff = crate::browser::firefox_policy(
        &serde_json::json!({"policies": {}}),
        &serde_json::json!({"policies": {}}),
        &plan.browser_priority,
        None,
        &plan.browser_exceptions,
    );
    let ff_block = ff
        .pointer("/policies/WebsiteFilter/Block")
        .unwrap()
        .as_array()
        .unwrap();
    let ff_ex = ff
        .pointer("/policies/WebsiteFilter/Exceptions")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(ff_block.contains(&serde_json::json!("*://youtube.com/*")));
    assert!(ff_block.contains(&serde_json::json!("*://*.youtube.com/*")));
    assert!(ff_block.contains(&serde_json::json!("*://youtube.com/shorts*")));
    assert!(ff_block.contains(&serde_json::json!("*://*.youtube.com/shorts*")));
    assert!(ff_block.contains(&serde_json::json!("*://reddit.com/r/*/top*")));
    assert!(ff_block.contains(&serde_json::json!("*://*.reddit.com/r/*/top*")));
    assert!(ff_ex.contains(&serde_json::json!("*://youtube.com/@mitocw*")));
    assert!(ff_ex.contains(&serde_json::json!("*://*.youtube.com/@mitocw*")));
}

#[test]
fn hardcore_list_is_immune_to_path_exceptions_and_user_paths_stay_in_browser_budget() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot".into(),
        Capabilities::all("Linux"),
    );

    let vpn_domain = deepwork_core::lists::get(deepwork_core::model::HARDCORE_LIST)
        .unwrap()
        .websites[0];
    let vpn_path_ex = format!("{vpn_domain}/login");

    // Pick a large built-in filter list alongside a user-entered path rule.
    let largest_list = deepwork_core::lists::LISTS
        .iter()
        .max_by_key(|l| l.websites.len())
        .unwrap();

    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Hardcore Focus".into(),
                lock: LockKind::Hardcore,
                websites: vec!["zzz-youtube.com/shorts".into()],
                lists: vec![largest_list.id.into()],
                website_exceptions: vec![vpn_path_ex.clone()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok, "create failed: {:?}", r.error);
    let id: String = serde_json::from_value(r.data).unwrap();
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 30,
                pomodoro: None
            },
            T
        )
        .ok
    );

    let plan = d.tick(T + 1.0, 1.0, 1.0);

    // HARDCORE_LIST domain remains in network domains and its path exception is ignored.
    assert!(plan.domains.contains(vpn_domain));
    assert!(!plan.browser_exceptions.contains(&vpn_path_ex));

    // User-entered path rule is prioritized ahead of bulk filter list domains within the 1000-entry cap.
    let pos = plan
        .browser_priority
        .iter()
        .position(|r| r == "zzz-youtube.com/shorts")
        .expect("path rule must be present in browser_priority");
    assert!(
        pos < crate::browser::CHROMIUM_MAX_ENTRIES,
        "user path rule at index {pos} should be well within CHROMIUM_MAX_ENTRIES"
    );
    assert_eq!(pos, 0, "user-defined path rule should be prioritized first");
}

#[test]
fn build_plan_attaches_block_id_and_metadata_to_single_and_overlapping_allowlists() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));

    let r1 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Docs Focus".into(),
                website_mode: WebsiteMode::Allow,
                websites: vec!["docs.rs".into(), "rust-lang.org".into()],
                allowance_minutes: 10,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r1.ok);
    let id1: String = serde_json::from_value(r1.data).unwrap();

    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Strict Research".into(),
                website_mode: WebsiteMode::Allow,
                websites: vec!["rust-lang.org".into()],
                allowance_minutes: 0,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r2.ok);
    let id2: String = serde_json::from_value(r2.data).unwrap();

    // Start single allowlist block first.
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
    let plan = d.tick(T + 1.0, 0.0, 0.0);
    assert_eq!(plan.allow_domains.len(), 1);
    assert_eq!(plan.allow_domains[0].block_id, id1);
    assert_eq!(
        plan.allow_domains[0].domains,
        BTreeSet::from(["docs.rs".to_string(), "rust-lang.org".to_string()])
    );
    assert_eq!(
        plan.allow_domains[0].meta,
        BlockMeta {
            block_id: id1.clone(),
            block_name: "Docs Focus".into(),
            unblock_at: Some(T + 30.0 * 60.0),
            break_available: true,
            ..BlockMeta::default()
        }
    );

    // Start second overlapping allowlist block with longer duration and no break allowance.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2.clone(),
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let plan = d.tick(T + 2.0, 0.0, 0.0);
    assert_eq!(plan.allow_domains.len(), 2);
    assert_eq!(plan.allow_domains[0].block_id, id1);
    assert_eq!(plan.allow_domains[1].block_id, id2);
    assert_eq!(
        plan.allow_domains[1].domains,
        BTreeSet::from(["rust-lang.org".to_string()])
    );
    assert_eq!(
        plan.allow_domains[1].meta,
        BlockMeta {
            block_id: id2,
            block_name: "Strict Research".into(),
            unblock_at: Some(T + 60.0 * 60.0),
            break_available: false,
            ..BlockMeta::default()
        }
    );
}

#[test]
fn plan_resolves_per_block_message_redirect_global_defaults_and_rotating_quotes() {
    let mut d = Daemon::new(Persisted::default(), "b".into(), Capabilities::all("test"));

    // Configure global quotes + global redirect URL (no global block_message).
    assert!(
        d.handle(
            Request::SetSettings {
                settings: Settings {
                    block_quotes: vec!["Quote One".into(), "Quote Two".into()],
                    redirect_url: "https://tasks.example.com".into(),
                    ..Settings::default()
                },
            },
            T,
        )
        .ok
    );

    let create = |d: &mut Daemon, config: BlockConfig| -> String {
        let r = d.handle(
            Request::CreateBlock {
                config,
                password: None,
            },
            T,
        );
        assert!(r.ok, "{:?}", r.error);
        r.data.as_str().unwrap().to_string()
    };

    // Block 0: no per-block message or redirect -> gets Quote One + global redirect.
    let id0 = create(
        &mut d,
        BlockConfig {
            name: "Block Zero".into(),
            websites: vec!["a.example".into()],
            ..BlockConfig::default()
        },
    );
    // Block 1: no per-block message or redirect -> rotates to Quote Two + global redirect.
    let id1 = create(
        &mut d,
        BlockConfig {
            name: "Block One".into(),
            websites: vec!["b.example".into()],
            ..BlockConfig::default()
        },
    );
    // Block 2: explicit per-block message + redirect -> overrides global defaults.
    let id2 = create(
        &mut d,
        BlockConfig {
            name: "Block Two".into(),
            websites: vec!["c.example".into()],
            block_message: "Finish the PR".into(),
            redirect_url: "https://docs.example.com".into(),
            ..BlockConfig::default()
        },
    );

    for id in [&id0, &id1, &id2] {
        assert!(
            d.handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 30,
                    pomodoro: None,
                },
                T,
            )
            .ok
        );
    }

    let plan = d.tick(T + 1.0, 0.0, 0.0);
    assert_eq!(
        plan.domain_meta["a.example"].message.as_deref(),
        Some("Quote One")
    );
    assert_eq!(
        plan.domain_meta["a.example"].redirect_url.as_deref(),
        Some("https://tasks.example.com")
    );
    assert_eq!(
        plan.domain_meta["b.example"].message.as_deref(),
        Some("Quote Two")
    );
    assert_eq!(
        plan.domain_meta["c.example"].message.as_deref(),
        Some("Finish the PR")
    );
    assert_eq!(
        plan.domain_meta["c.example"].redirect_url.as_deref(),
        Some("https://docs.example.com")
    );

    // Setting a global block_message takes precedence over quotes for blocks without per-block text.
    // Global block-page settings can only be changed when no block is active.
    let t_after = T + 31.0 * 60.0;
    assert!(
        d.handle(
            Request::SetSettings {
                settings: Settings {
                    block_message: "Global reminder".into(),
                    block_quotes: vec!["Quote One".into(), "Quote Two".into()],
                    redirect_url: "https://tasks.example.com".into(),
                    ..Settings::default()
                },
            },
            t_after,
        )
        .ok
    );
    for id in [&id0, &id1, &id2] {
        assert!(
            d.handle(
                Request::StartBlock {
                    id: id.clone(),
                    minutes: 30,
                    pomodoro: None,
                },
                t_after,
            )
            .ok
        );
    }
    let plan2 = d.tick(t_after + 1.0, 0.0, 0.0);
    assert_eq!(
        plan2.domain_meta["a.example"].message.as_deref(),
        Some("Global reminder")
    );
    assert_eq!(
        plan2.domain_meta["c.example"].message.as_deref(),
        Some("Finish the PR")
    );
}

#[test]
fn resolve_active_path_exceptions_rejects_unconditional_cross_block_denial() {
    let with_exception = BlockConfig {
        name: "Study".into(),
        websites: vec!["youtube.com".into(), "reddit.com".into()],
        website_exceptions: vec!["youtube.com/@mitocw".into(), "reddit.com/r/rust".into()],
        ..Default::default()
    };
    let unconditional = BlockConfig {
        name: "Strict".into(),
        websites: vec!["youtube.com".into()],
        ..Default::default()
    };

    let candidates = BTreeSet::from([
        "youtube.com/@mitocw".to_string(),
        "reddit.com/r/rust".to_string(),
        "unblocked.example/path".to_string(),
    ]);
    let active = crate::state::plan::resolve_active_path_exceptions(
        candidates,
        &HashSet::new(),
        &[&with_exception, &unconditional],
        &[],
    );

    // youtube.com/@mitocw is rejected because Strict denies youtube.com unconditionally;
    // unblocked.example/path is rejected because no active block denies it;
    // reddit.com/r/rust remains active.
    assert_eq!(active, vec!["reddit.com/r/rust"]);
}

#[test]
fn plan_keeps_domain_and_meta_when_other_active_block_denies_unconditionally() {
    let mut d = Daemon::new(
        Persisted::default(),
        "boot".into(),
        Capabilities::all("Linux"),
    );

    let r1 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Study".into(),
                websites: vec!["youtube.com".into()],
                website_exceptions: vec!["youtube.com/@mitocw".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r1.ok, "create failed: {:?}", r1.error);
    let id1: String = serde_json::from_value(r1.data).unwrap();

    let r2 = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Hard Focus".into(),
                websites: vec!["youtube.com".into()],
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r2.ok, "create failed: {:?}", r2.error);
    let id2: String = serde_json::from_value(r2.data).unwrap();

    // Start only Study first: youtube.com is demoted from network domains and domain_meta.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id1,
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );
    let plan_single = d.tick(T + 1.0, 1.0, 1.0);
    assert!(!plan_single.domains.contains("youtube.com"));
    assert!(!plan_single.domain_meta.contains_key("youtube.com"));
    assert_eq!(plan_single.browser_exceptions, vec!["youtube.com/@mitocw"]);

    // Now start Hard Focus, which denies youtube.com unconditionally:
    // the exception is dropped and youtube.com returns to network domains + domain_meta.
    assert!(
        d.handle(
            Request::StartBlock {
                id: id2,
                minutes: 60,
                pomodoro: None,
            },
            T + 2.0,
        )
        .ok
    );
    let plan_both = d.tick(T + 3.0, 1.0, 1.0);
    assert!(plan_both.domains.contains("youtube.com"));
    assert!(plan_both.domain_meta.contains_key("youtube.com"));
    assert!(plan_both.browser_exceptions.is_empty());
}

#[test]
fn demote_excepted_domains_to_browser_removes_domain_meta_and_promotes_rule() {
    let mut plan = Plan::default();
    plan.domains.insert("youtube.com".into());
    plan.domains.insert("news.ycombinator.com".into());
    plan.domain_meta.insert(
        "youtube.com".into(),
        BlockMeta {
            block_id: "b1".into(),
            block_name: "Focus".into(),
            ..BlockMeta::default()
        },
    );
    plan.domain_meta.insert(
        "news.ycombinator.com".into(),
        BlockMeta {
            block_id: "b1".into(),
            block_name: "Focus".into(),
            ..BlockMeta::default()
        },
    );
    let mut user_defined_rules = HashSet::new();

    crate::state::plan::demote_excepted_domains_to_browser(
        &mut plan,
        &["youtube.com/@mitocw".to_string()],
        &mut user_defined_rules,
    );

    assert!(!plan.domains.contains("youtube.com"));
    assert!(!plan.domain_meta.contains_key("youtube.com"));
    assert!(user_defined_rules.contains("youtube.com"));

    assert!(plan.domains.contains("news.ycombinator.com"));
    assert!(plan.domain_meta.contains_key("news.ycombinator.com"));
    assert!(!user_defined_rules.contains("news.ycombinator.com"));
}

#[test]
fn indexed_path_exception_handles_subdomain_bare_domain_denial() {
    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Study".into(),
            websites: vec!["example.com".into(), "docs.example.com".into()],
            website_exceptions: vec!["docs.example.com/a".into()],
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert_eq!(plan.browser_exceptions, vec!["docs.example.com/a"]);
    assert!(!plan.domains.contains("docs.example.com"));
    assert!(!plan.domains.contains("example.com"));
    assert!(!plan.domain_meta.contains_key("docs.example.com"));
    assert!(!plan.domain_meta.contains_key("example.com"));
    assert!(plan.browser_priority.iter().any(|s| s == "example.com"));
    assert!(
        plan.browser_priority
            .iter()
            .any(|s| s == "docs.example.com")
    );
}

#[test]
fn indexed_path_exception_handles_subdomain_path_rule_denial() {
    let block_a = BlockConfig {
        name: "PathRules".into(),
        websites: vec!["example.com/docs".into(), "reddit.com/r/*/top".into()],
        website_exceptions: vec![
            "sub.example.com/docs/guide".into(),
            "sub.example.com/other".into(),
            "old.reddit.com/r/rust/top/week".into(),
        ],
        ..Default::default()
    };
    let candidates = BTreeSet::from([
        "sub.example.com/docs/guide".to_string(),
        "sub.example.com/other".to_string(),
        "old.reddit.com/r/rust/top/week".to_string(),
    ]);

    let active = crate::state::plan::resolve_active_path_exceptions(
        candidates.clone(),
        &HashSet::new(),
        &[&block_a],
        &[],
    );
    assert_eq!(
        active,
        vec![
            "old.reddit.com/r/rust/top/week",
            "sub.example.com/docs/guide",
        ]
    );

    // A second block with a broader parent-host exception still allows the subdomain exception.
    let block_b_excepting = BlockConfig {
        name: "BroaderException".into(),
        websites: vec!["example.com/docs".into()],
        website_exceptions: vec!["example.com/docs/guide".into()],
        ..Default::default()
    };
    let active_with_broader_ex = crate::state::plan::resolve_active_path_exceptions(
        candidates.clone(),
        &HashSet::new(),
        &[&block_a, &block_b_excepting],
        &[],
    );
    assert_eq!(
        active_with_broader_ex,
        vec![
            "old.reddit.com/r/rust/top/week",
            "sub.example.com/docs/guide",
        ]
    );

    // A second block denying example.com/docs unconditionally rejects sub.example.com/docs/guide.
    let block_b_unconditional = BlockConfig {
        name: "UnconditionalPath".into(),
        websites: vec!["example.com/docs".into()],
        ..Default::default()
    };
    let active_unconditional = crate::state::plan::resolve_active_path_exceptions(
        candidates,
        &HashSet::new(),
        &[&block_a, &block_b_unconditional],
        &[],
    );
    assert_eq!(active_unconditional, vec!["old.reddit.com/r/rust/top/week"]);
}

#[test]
fn indexed_path_exception_multi_block_unconditional_denial_and_custom_lists() {
    let custom_lists = vec![deepwork_core::model::CustomList {
        id: "custom-distractions".into(),
        name: "Distractions".into(),
        websites: vec!["news.example.org".into()],
        ..Default::default()
    }];
    let block_a = BlockConfig {
        name: "Study".into(),
        websites: vec!["example.com".into()],
        lists: vec!["custom-distractions".into()],
        website_exceptions: vec![
            "docs.example.com/a".into(),
            "blog.example.com/post".into(),
            "news.example.org/tech".into(),
        ],
        ..Default::default()
    };
    let block_b = BlockConfig {
        name: "StrictDocs".into(),
        websites: vec!["docs.example.com".into(), "example.com".into()],
        website_exceptions: vec!["blog.example.com".into()],
        ..Default::default()
    };
    let candidates = BTreeSet::from([
        "docs.example.com/a".to_string(),
        "blog.example.com/post".to_string(),
        "news.example.org/tech".to_string(),
    ]);

    let active = crate::state::plan::resolve_active_path_exceptions(
        candidates,
        &HashSet::new(),
        &[&block_a, &block_b],
        &custom_lists,
    );
    // docs.example.com/a is unconditionally denied by block_b;
    // blog.example.com/post is covered by block_b's bare-domain exception blog.example.com;
    // news.example.org/tech is denied via block_a's custom list and excepted by block_a.
    assert_eq!(
        active,
        vec!["blog.example.com/post", "news.example.org/tech"]
    );
}

#[test]
fn indexed_path_exception_preserves_hardcore_list_immunity() {
    let hc = deepwork_core::lists::get(HARDCORE_LIST).expect("hardcore list exists");
    let hc_domain = hc.websites[0];
    let exact_ex = format!("{hc_domain}/allowed");
    let sub_ex = format!("sub.{hc_domain}/allowed");

    let (mut d, id) = daemon_with(
        BlockConfig {
            name: "Hardcore".into(),
            lock: LockKind::Hardcore,
            websites: vec!["example.com".into()],
            website_exceptions: vec![
                exact_ex.clone(),
                sub_ex.clone(),
                "example.com/allowed".into(),
            ],
            ..Default::default()
        },
        None,
    );
    assert!(
        d.handle(
            Request::StartBlock {
                id,
                minutes: 60,
                pomodoro: None,
            },
            T,
        )
        .ok
    );

    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert_eq!(plan.browser_exceptions, vec!["example.com/allowed"]);
    assert!(!plan.browser_exceptions.contains(&exact_ex));
    assert!(!plan.browser_exceptions.contains(&sub_ex));
    assert!(plan.domains.contains(hc_domain));
    assert!(!plan.domains.contains("example.com"));
}

#[test]
fn demote_excepted_domains_strips_host_and_parent_domains_only() {
    let mut plan = Plan::default();
    for domain in [
        "docs.example.com",
        "example.com",
        "sub.docs.example.com",
        "other.example.com",
        "unrelated.org",
    ] {
        plan.domains.insert(domain.into());
        plan.domain_meta.insert(
            domain.into(),
            BlockMeta {
                block_id: "b1".into(),
                block_name: "Focus".into(),
                ..BlockMeta::default()
            },
        );
    }
    let mut user_defined_rules = HashSet::new();

    crate::state::plan::demote_excepted_domains_to_browser(
        &mut plan,
        &[
            "docs.example.com/a".to_string(),
            "docs.example.com/b".to_string(),
        ],
        &mut user_defined_rules,
    );

    // Exact host and its parent domain are stripped and promoted.
    assert!(!plan.domains.contains("docs.example.com"));
    assert!(!plan.domains.contains("example.com"));
    assert!(!plan.domain_meta.contains_key("docs.example.com"));
    assert!(!plan.domain_meta.contains_key("example.com"));
    assert!(user_defined_rules.contains("docs.example.com"));
    assert!(user_defined_rules.contains("example.com"));

    // Child subdomains, sibling subdomains, and unrelated domains remain untouched.
    for kept in ["sub.docs.example.com", "other.example.com", "unrelated.org"] {
        assert!(
            plan.domains.contains(kept),
            "{kept} should remain in plan.domains"
        );
        assert!(
            plan.domain_meta.contains_key(kept),
            "{kept} should remain in plan.domain_meta"
        );
        assert!(
            !user_defined_rules.contains(kept),
            "{kept} should not be promoted to user_defined_rules"
        );
    }
}

#[test]
#[ignore = "manual benchmark: run with --release -- --ignored --nocapture"]
fn bench_path_exception_plan_rebuild() {
    use std::time::Instant;

    let cases = [
        (
            "5 blocks, 10k sites, 50 exceptions",
            5usize,
            10_000usize,
            50usize,
        ),
        ("5 blocks, 10k sites, 200 exceptions", 5, 10_000, 200),
        ("5 blocks, 10k sites, 500 exceptions", 5, 10_000, 500),
        ("10 blocks, 49.8k sites, 200 exceptions", 10, 49_800, 200),
    ];

    for (label, num_blocks, total_sites, num_exceptions) in cases {
        let mut d = Daemon::new(
            Persisted::default(),
            "bench-boot".into(),
            Capabilities::all("test"),
        );
        let sites_per_block = total_sites / num_blocks;
        for b in 0..num_blocks {
            let start = b * sites_per_block;
            let websites: Vec<String> = (start..start + sites_per_block)
                .map(|i| format!("site{i}.example.com"))
                .collect();
            let website_exceptions: Vec<String> = if b == 0 {
                (0..num_exceptions)
                    .map(|i| format!("site{i}.example.com/allowed/{i}"))
                    .collect()
            } else {
                Vec::new()
            };
            let cfg = BlockConfig {
                name: format!("Block {b}"),
                websites,
                website_exceptions,
                ..Default::default()
            };
            let r = d.handle(
                Request::CreateBlock {
                    config: cfg,
                    password: None,
                },
                T,
            );
            assert!(r.ok, "{:?}", r.error);
            let id: String = serde_json::from_value(r.data).unwrap();
            assert!(
                d.handle(
                    Request::StartBlock {
                        id,
                        minutes: 60,
                        pomodoro: None,
                    },
                    T,
                )
                .ok
            );
        }

        // Warmup rebuild.
        let plan = d.tick(T + 1.0, 1.0, 1.0);
        assert_eq!(plan.browser_exceptions.len(), num_exceptions);

        let iters = 5;
        let mut times_ms = Vec::with_capacity(iters);
        for i in 0..iters {
            d.plan_dirty = true;
            let t0 = Instant::now();
            let p = d.tick(T + 2.0 + i as f64, 1.0, 1.0);
            times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(p.browser_exceptions.len(), num_exceptions);
        }
        times_ms.sort_by(|a, b| a.total_cmp(b));
        let median = times_ms[iters / 2];
        let avg = times_ms.iter().sum::<f64>() / iters as f64;
        println!("{label}: median={median:.2} ms, avg={avg:.2} ms");
    }
}

#[test]
fn website_metering_enables_block_doh_when_setting_enabled() {
    // 1. Default settings (block_doh = true): website metering enables both
    //    plan.https_filter and plan.block_doh even when no websites are blocked.
    let mut d = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
    );
    assert!(d.p.settings.block_doh);
    let r = d.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "Metered".into(),
                websites: vec!["metered.example".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 10,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let id = r.data.as_str().unwrap().to_string();

    let plan = d.tick(T, 1.0, 1.0);
    assert!(plan.domains.is_empty());
    assert!(plan.allow_domains.is_empty());
    assert!(plan.meter_websites.contains_key(&id));
    assert!(plan.https_filter);
    assert!(plan.block_doh);

    // 2. When settings.block_doh is explicitly disabled and no tunnel/allowlist
    //    block is active, plan.block_doh stays false while plan.https_filter stays true.
    let off = Settings {
        block_doh: false,
        ..d.p.settings.clone()
    };
    assert!(d.handle(Request::SetSettings { settings: off }, T + 1.0).ok);
    let plan = d.tick(T + 1.0, 1.0, 1.0);
    assert!(plan.meter_websites.contains_key(&id));
    assert!(plan.https_filter);
    assert!(!plan.block_doh);

    // 3. App-only usage metering does not enable plan.block_doh or plan.https_filter.
    let mut d_apps = Daemon::new(
        Persisted::default(),
        "boot-1".into(),
        Capabilities::all("Linux"),
    );
    let r = d_apps.handle(
        Request::CreateBlock {
            config: BlockConfig {
                name: "AppMetered".into(),
                apps: vec!["discord".into()],
                usage_limit_enabled: true,
                usage_limit_minutes: 10,
                ..Default::default()
            },
            password: None,
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let plan = d_apps.tick(T, 1.0, 1.0);
    assert!(plan.meter_websites.is_empty());
    assert!(!plan.https_filter);
    assert!(!plan.block_doh);
}

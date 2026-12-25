use super::super::*;
use super::{MON, block, ts, validate_config, validate_config_at, weakening_reasons};

#[test]
fn skip_suppresses_schedule() {
    let mut b = block(BlockConfig {
        schedule: vec![[0, WEEK_MINUTES]],
        schedule_enabled: true,
        ..Default::default()
    });
    let now = ts(2026, 11, MON, 12, 0);
    assert!(b.in_window(now) && !b.on_break(now));
    b.rt.skip_until = now + 60.0;
    assert!(!(b.in_window(now) && !b.on_break(now)));
    assert!(b.in_window(now + 61.0) && !b.on_break(now + 61.0));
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
    assert!(!(b.in_window(1.0 + 26.0 * 60.0) && !b.on_break(1.0 + 26.0 * 60.0)));
    assert!(b.in_window(1.0 + 31.0 * 60.0) && !b.on_break(1.0 + 31.0 * 60.0));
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
    assert!(!base.blocks_nothing_with(&[]));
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
    assert!(!empty_allow.blocks_nothing_with(&[]));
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
        assert_eq!(
            cfg.blocks_nothing_with(&[]),
            expected,
            "mismatch for case: {label}"
        );
    };

    // Empty default block blocks nothing.
    let empty = BlockConfig::default();
    assert!(empty.blocks_nothing_with(&[]));
    assert_matches_reference("empty default", &empty);

    // Empty allowlists still block everything not listed.
    let empty_web_allow = BlockConfig {
        website_mode: WebsiteMode::Allow,
        ..Default::default()
    };
    assert!(!empty_web_allow.blocks_nothing_with(&[]));
    assert_matches_reference("empty website allowlist", &empty_web_allow);

    let empty_app_allow = BlockConfig {
        app_mode: AppMode::Allow,
        ..Default::default()
    };
    assert!(!empty_app_allow.blocks_nothing_with(&[]));
    assert_matches_reference("empty app allowlist", &empty_app_allow);

    let empty_both_allow = BlockConfig {
        website_mode: WebsiteMode::Allow,
        app_mode: AppMode::Allow,
        ..Default::default()
    };
    assert!(!empty_both_allow.blocks_nothing_with(&[]));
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
    assert!(all_excepted.blocks_nothing_with(&[]));
    assert_matches_reference("all websites excepted", &all_excepted);

    // Hardcore lock ignores website_exceptions for HARDCORE_LIST, so it still blocks.
    let all_excepted_hardcore = BlockConfig {
        lock: LockKind::Hardcore,
        ..all_excepted.clone()
    };
    assert!(!all_excepted_hardcore.blocks_nothing_with(&[]));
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
    assert!(!partially_excepted.blocks_nothing_with(&[]));
    assert_matches_reference("partially excepted websites", &partially_excepted);

    // All websites excepted but an app is configured -> still blocks.
    let excepted_with_app = BlockConfig {
        apps: vec!["steam".into()],
        ..all_excepted.clone()
    };
    assert!(!excepted_with_app.blocks_nothing_with(&[]));
    assert_matches_reference("excepted websites with app", &excepted_with_app);

    // Unknown filter list id -> blocks nothing.
    let unknown_list = BlockConfig {
        lists: vec!["nonexistent-list-id".into()],
        ..Default::default()
    };
    assert!(unknown_list.blocks_nothing_with(&[]));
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
        assert_eq!(cfg.blocks_nothing_with(&[]), list.apps.is_empty());

        let hardcore_cfg = BlockConfig {
            lock: LockKind::Hardcore,
            ..cfg
        };
        assert_matches_reference(
            &format!("list {} excepted hardcore", list.id),
            &hardcore_cfg,
        );
        assert!(!hardcore_cfg.blocks_nothing_with(&[]));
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
    assert!(!cfg.blocks_nothing_with(&[]));

    // A bare domain exception still excludes path rules under that domain.
    let excluded_path = BlockConfig {
        websites: vec!["reddit.com/r/all".into()],
        website_exceptions: vec!["reddit.com".into()],
        ..Default::default()
    };
    assert!(excluded_path.effective_websites().is_empty());
    assert!(excluded_path.blocks_nothing_with(&[]));
}

#[test]
fn unique_copy_name_handles_collisions_case_and_length_cap() {
    assert_eq!(unique_copy_name("Social", ["Social"]), "Social (Copy)");
    assert_eq!(
        unique_copy_name("Social", ["Social", "Social (Copy)"]),
        "Social (Copy 2)"
    );
    // Case-insensitive collision avoidance.
    assert_eq!(
        unique_copy_name("  Social  ", ["social", "SOCIAL (COPY)", "social (copy 2)"]),
        "Social (Copy 3)"
    );
    // Empty or whitespace-only base name falls back to "Untitled block".
    assert_eq!(
        unique_copy_name("   ", ["Untitled block"]),
        "Untitled block (Copy)"
    );

    // 80-character ASCII name: truncates prefix before suffix so repeated copies stay distinct.
    let long = "a".repeat(MAX_BLOCK_NAME_CHARS);
    let copy1 = unique_copy_name(&long, [long.as_str()]);
    assert_eq!(copy1.chars().count(), MAX_BLOCK_NAME_CHARS);
    assert!(copy1.ends_with(" (Copy)"));
    let copy2 = unique_copy_name(&long, [long.as_str(), copy1.as_str()]);
    assert_eq!(copy2.chars().count(), MAX_BLOCK_NAME_CHARS);
    assert!(copy2.ends_with(" (Copy 2)"));
    assert_ne!(copy1.to_lowercase(), copy2.to_lowercase());
    // Validation preserves the generated copy names unchanged.
    assert_eq!(
        validate_config_at(
            BlockConfig {
                name: copy1.clone(),
                ..Default::default()
            },
            1000.0
        )
        .unwrap()
        .name,
        copy1
    );
    assert_eq!(
        validate_config_at(
            BlockConfig {
                name: copy2.clone(),
                ..Default::default()
            },
            1000.0
        )
        .unwrap()
        .name,
        copy2
    );

    // Multi-byte UTF-8 name respects character limit without panicking.
    let utf8_long = "🔥".repeat(MAX_BLOCK_NAME_CHARS);
    let utf8_copy = unique_copy_name(&utf8_long, [utf8_long.as_str()]);
    assert_eq!(utf8_copy.chars().count(), MAX_BLOCK_NAME_CHARS);
    assert!(utf8_copy.ends_with(" (Copy)"));
}

#[test]
fn duplicate_preserves_rules_and_resets_protect_until() {
    let source = BlockConfig {
        name: "Deep Work".into(),
        color: "purple".into(),
        websites: vec!["reddit.com".into(), "news.ycombinator.com".into()],
        website_mode: WebsiteMode::Block,
        website_exceptions: vec!["docs.rs".into()],
        url_patterns: vec!["*gambling*".into(), "/shorts|reels/".into()],
        url_pattern_exceptions: vec!["/allowed/".into()],
        apps: vec!["steam".into()],
        app_mode: AppMode::Block,
        window_titles: vec!["*sports*".into()],
        lists: vec!["social".into()],
        schedule: vec![[540, 1020]],
        schedule_enabled: true,
        one_off_sessions: vec![[1_900_000_000.0, 1_900_003_600.0]],
        lock: LockKind::Password,
        random_length: 48,
        cooldown_minutes: 15,
        allowance_minutes: 10,
        usage_limit_enabled: true,
        usage_limit_minutes: 30,
        usage_limit_period_minutes: 120,
        break_every: 25,
        break_length: 5,
        long_break_length: 15,
        long_break_every: 4,
        protect_until: 2_000_000_000.0,
        block_message: "Ship the milestone".into(),
        redirect_url: "https://tasks.example.com".into(),
    };

    let copy = source.duplicate(["Deep Work"]);
    assert_eq!(copy.name, "Deep Work (Copy)");
    assert_eq!(copy.protect_until, 0.0);
    assert_eq!(copy.block_message, source.block_message);
    assert_eq!(copy.redirect_url, source.redirect_url);
    assert!(copy.one_off_sessions.is_empty());
    assert_eq!(copy.color, source.color);
    assert_eq!(copy.websites, source.websites);
    assert_eq!(copy.website_mode, source.website_mode);
    assert_eq!(copy.website_exceptions, source.website_exceptions);
    assert_eq!(copy.apps, source.apps);
    assert_eq!(copy.app_mode, source.app_mode);
    assert_eq!(copy.window_titles, source.window_titles);
    assert_eq!(copy.lists, source.lists);
    assert_eq!(copy.schedule, source.schedule);
    assert_eq!(copy.schedule_enabled, source.schedule_enabled);
    assert_eq!(copy.lock, source.lock);
    assert_eq!(copy.random_length, source.random_length);
    assert_eq!(copy.cooldown_minutes, source.cooldown_minutes);
    assert_eq!(copy.allowance_minutes, source.allowance_minutes);
    assert_eq!(copy.usage_limit_enabled, source.usage_limit_enabled);
    assert_eq!(copy.usage_limit_minutes, source.usage_limit_minutes);
    assert_eq!(copy.break_every, source.break_every);
    assert_eq!(copy.break_length, source.break_length);
    assert_eq!(copy.long_break_length, source.long_break_length);
    assert_eq!(copy.long_break_every, source.long_break_every);

    let renamed = source.duplicate_with_name("Weekend Work");
    assert_eq!(renamed.name, "Weekend Work");
    assert_eq!(renamed.protect_until, 0.0);
    assert_eq!(renamed.websites, source.websites);
    assert_eq!(renamed.window_titles, source.window_titles);
    assert_eq!(renamed.lock, source.lock);
}

#[test]
fn usage_limit_window_and_local_midnight_rollover() {
    let zone = fixed_zone(-5 * 3600); // UTC-5
    // 2027-01-15 23:55:00 local (UTC-5) = 2027-01-16 04:55:00 UTC
    let t_before_midnight = "2027-01-16T04:55:00Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_second() as f64;
    let t_midnight = "2027-01-16T05:00:00Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_second() as f64;

    let mut b = Block::new(BlockConfig {
        name: "Social".into(),
        websites: vec!["reddit.com".into()],
        usage_limit_enabled: true,
        usage_limit_minutes: 15,
        ..Default::default()
    });
    assert!(b.usage_limit_active());
    assert_eq!(b.usage_left_in(t_before_midnight, &zone), 900.0);
    assert!(!b.usage_exhausted_in(t_before_midnight, &zone));
    assert!(b.usage_window_in(t_before_midnight, &zone).is_none());

    let day_key = today_key_in(t_before_midnight, &zone);
    assert_eq!(day_key, "2027-01-15");
    b.rt.usage_used.insert(day_key, 900.0);

    assert_eq!(b.usage_left_in(t_before_midnight, &zone), 0.0);
    assert!(b.usage_exhausted_in(t_before_midnight, &zone));
    let (start, end) = b.usage_window_in(t_before_midnight, &zone).unwrap();
    assert!(start < t_before_midnight);
    assert_eq!(end, t_midnight);

    // At local midnight, quota rolls over to a fresh day.
    assert!(!b.usage_exhausted_in(t_midnight, &zone));
    assert_eq!(b.usage_left_in(t_midnight, &zone), 900.0);
    assert!(b.usage_window_in(t_midnight, &zone).is_none());
}

#[test]
fn legacy_block_json_deserializes_usage_defaults() {
    let legacy = r#"{"id":"abc","config":{"name":"Legacy","allowance_minutes":10},"rt":{}}"#;
    let b: Block = serde_json::from_str(legacy).unwrap();
    assert_eq!(b.config.allowance_minutes, 10);
    assert!(!b.config.usage_limit_enabled);
    assert_eq!(b.config.usage_limit_minutes, 0);
    assert!(b.rt.usage_used.is_empty());
}

#[test]
fn window_titles_only_block_is_active_and_legacy_json_deserializes() {
    let titles_only = BlockConfig {
        window_titles: vec!["*sports*".into()],
        ..Default::default()
    };
    assert!(!titles_only.blocks_nothing_with(&[]));

    // Legacy JSON without `window_titles` deserializes cleanly with an empty list.
    let legacy = r#"{"name": "Legacy", "websites": ["example.com"], "apps": ["steam"]}"#;
    let parsed: BlockConfig = serde_json::from_str(legacy).unwrap();
    assert_eq!(parsed.name, "Legacy");
    assert!(parsed.window_titles.is_empty());
    assert_eq!(parsed.long_break_length, 0);
    assert_eq!(parsed.long_break_every, 0);
    assert!(parsed.one_off_sessions.is_empty());
}

#[test]
fn pomodoro_super_cycle_transitions_and_resets_across_multiple_cycles() {
    let mut b = Block::new(BlockConfig {
        break_every: 25,
        break_length: 5,
        long_break_length: 15,
        long_break_every: 4,
        ..Default::default()
    });
    let start = 1_800_000_000.0;
    let window = Some((start, start + 10.0 * 3600.0));
    b.rt.cycle_start = start;

    // Super-cycle: 3 * (25 + 5) + (25 + 15) = 90 + 40 = 130 minutes.
    let at = |mins: f64| {
        b.pomodoro_detail_for_window(start + mins * 60.0, window)
            .unwrap()
    };

    // Cycle 1: focus [0, 25), short break [25, 30)
    let c1_focus = at(0.0);
    assert_eq!(c1_focus.phase, PomodoroPhase::Focus);
    assert_eq!(c1_focus.cycle, 1);
    assert_eq!(c1_focus.cycles_per_long_break, 4);
    assert_eq!(c1_focus.break_total_seconds, 0.0);
    assert!((c1_focus.seconds_until_switch - 25.0 * 60.0).abs() < 1e-6);

    let c1_break = at(26.0);
    assert_eq!(c1_break.phase, PomodoroPhase::ShortBreak);
    assert_eq!(c1_break.cycle, 1);
    assert_eq!(c1_break.break_total_seconds, 5.0 * 60.0);
    assert!((c1_break.seconds_until_switch - 4.0 * 60.0).abs() < 1e-6);

    // Cycle 2: focus [30, 55), short break [55, 60)
    assert_eq!(at(30.0).phase, PomodoroPhase::Focus);
    assert_eq!(at(30.0).cycle, 2);
    assert_eq!(at(55.0).phase, PomodoroPhase::ShortBreak);
    assert_eq!(at(55.0).cycle, 2);

    // Cycle 3: focus [60, 85), short break [85, 90)
    assert_eq!(at(60.0).phase, PomodoroPhase::Focus);
    assert_eq!(at(60.0).cycle, 3);
    assert_eq!(at(89.0).phase, PomodoroPhase::ShortBreak);
    assert_eq!(at(89.0).cycle, 3);

    // Cycle 4: focus [90, 115), LONG break [115, 130)
    let c4_focus = at(90.0);
    assert_eq!(c4_focus.phase, PomodoroPhase::Focus);
    assert_eq!(c4_focus.cycle, 4);
    assert!((c4_focus.seconds_until_switch - 25.0 * 60.0).abs() < 1e-6);

    let c4_long = at(115.0);
    assert_eq!(c4_long.phase, PomodoroPhase::LongBreak);
    assert_eq!(c4_long.cycle, 4);
    assert_eq!(c4_long.cycles_per_long_break, 4);
    assert_eq!(c4_long.break_total_seconds, 15.0 * 60.0);
    assert!((c4_long.seconds_until_switch - 15.0 * 60.0).abs() < 1e-6);
    assert_eq!(
        b.pomodoro_for_window(start + 120.0 * 60.0, window),
        Some((true, 10.0 * 60.0))
    );

    // Second super-cycle starts at 130m: cycle resets to 1.
    let sc2_c1 = at(130.0);
    assert_eq!(sc2_c1.phase, PomodoroPhase::Focus);
    assert_eq!(sc2_c1.cycle, 1);
    assert!((sc2_c1.seconds_until_switch - 25.0 * 60.0).abs() < 1e-6);

    // Second super-cycle long break at 130 + 115 = 245m.
    let sc2_long = at(245.0);
    assert_eq!(sc2_long.phase, PomodoroPhase::LongBreak);
    assert_eq!(sc2_long.cycle, 4);
    assert_eq!(sc2_long.break_total_seconds, 15.0 * 60.0);
}

#[test]
fn pomodoro_without_long_breaks_matches_two_parameter_behavior() {
    let start = 1_800_000_000.0;
    let window = Some((start, start + 5.0 * 3600.0));
    for (long_len, long_every) in [(0, 0), (15, 0), (0, 4)] {
        let mut b = Block::new(BlockConfig {
            break_every: 25,
            break_length: 5,
            long_break_length: long_len,
            long_break_every: long_every,
            ..Default::default()
        });
        b.rt.cycle_start = start;
        // 4th break at 115m is still a 5m short break.
        let d = b
            .pomodoro_detail_for_window(start + 115.0 * 60.0, window)
            .unwrap();
        assert_eq!(d.phase, PomodoroPhase::ShortBreak);
        assert_eq!(d.cycle, 4);
        assert_eq!(d.cycles_per_long_break, 0);
        assert_eq!(d.break_total_seconds, 5.0 * 60.0);
        assert!((d.seconds_until_switch - 5.0 * 60.0).abs() < 1e-6);
    }
}

#[test]
fn pomodoro_long_break_every_one_uses_long_break_every_cycle() {
    let mut b = Block::new(BlockConfig {
        break_every: 20,
        break_length: 5,
        long_break_length: 12,
        long_break_every: 1,
        ..Default::default()
    });
    let start = 1_800_000_000.0;
    let window = Some((start, start + 3.0 * 3600.0));
    b.rt.cycle_start = start;

    let d_break = b
        .pomodoro_detail_for_window(start + 20.0 * 60.0, window)
        .unwrap();
    assert_eq!(d_break.phase, PomodoroPhase::LongBreak);
    assert_eq!(d_break.cycle, 1);
    assert_eq!(d_break.cycles_per_long_break, 1);
    assert_eq!(d_break.break_total_seconds, 12.0 * 60.0);

    let d_next = b
        .pomodoro_detail_for_window(start + 32.0 * 60.0, window)
        .unwrap();
    assert_eq!(d_next.phase, PomodoroPhase::Focus);
    assert_eq!(d_next.cycle, 1);
}

#[test]
fn pomodoro_override_applies_only_while_manual_session_is_active() {
    let mut b = Block::new(BlockConfig {
        break_every: 0,
        break_length: 0,
        ..Default::default()
    });
    let start = 1_800_000_000.0;
    b.rt.session_start = start;
    b.rt.session_until = start + 60.0 * 60.0;
    b.rt.cycle_start = start;
    b.rt.pomodoro_override = Some(PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 15,
        long_break_every: 4,
    });

    // During manual session: override is active.
    let d = b.pomodoro_detail(start + 26.0 * 60.0).unwrap();
    assert_eq!(d.phase, PomodoroPhase::ShortBreak);
    assert_eq!(d.cycle, 1);

    // After manual session ends: falls back to BlockConfig (off).
    assert!(
        b.pomodoro_detail_for_window(start + 61.0 * 60.0, Some((start, start + 120.0 * 60.0)))
            .is_none()
    );
}

#[test]
fn weakening_pomodoro_override_is_ignored_during_non_manual_windows() {
    let start = 1_800_000_000.0;
    let mow = minute_of_week(start) as u32;
    let extreme_ov = PomodoroOverride {
        break_every: 1,
        break_length: 1440,
        long_break_length: 0,
        long_break_every: 0,
    };

    // 1. Overlapping weekly schedule suppresses a weakening override.
    let mut weekly = Block::new(BlockConfig {
        schedule: vec![[mow + 10, mow + 120]],
        schedule_enabled: true,
        ..Default::default()
    });
    weekly.rt.session_start = start;
    weekly.rt.session_until = start + 180.0 * 60.0;
    weekly.rt.cycle_start = start;
    weekly.rt.pomodoro_override = Some(extreme_ov);
    // Before schedule starts (manual-only): weakening override is active.
    assert!(weekly.on_break(start + 2.0 * 60.0));
    assert!(!(weekly.in_window(start + 2.0 * 60.0) && !weekly.on_break(start + 2.0 * 60.0)));
    // Once weekly schedule starts: falls back to saved BlockConfig (no breaks).
    assert_eq!(
        weekly.effective_pomodoro(start + 15.0 * 60.0),
        PomodoroOverride::disabled()
    );
    assert!(!weekly.on_break(start + 15.0 * 60.0));
    assert!(weekly.in_window(start + 15.0 * 60.0) && !weekly.on_break(start + 15.0 * 60.0));

    // 2. Overlapping one-off session suppresses a weakening override.
    let mut one_off = Block::new(BlockConfig {
        one_off_sessions: vec![[start + 10.0 * 60.0, start + 90.0 * 60.0]],
        ..Default::default()
    });
    one_off.rt.session_start = start;
    one_off.rt.session_until = start + 180.0 * 60.0;
    one_off.rt.cycle_start = start;
    one_off.rt.pomodoro_override = Some(extreme_ov);
    assert!(one_off.on_break(start + 2.0 * 60.0));
    assert!(!one_off.on_break(start + 15.0 * 60.0));
    assert!(one_off.in_window(start + 15.0 * 60.0) && !one_off.on_break(start + 15.0 * 60.0));

    // 3. Overlapping daily-usage-exhausted window suppresses a weakening override.
    let mut usage = Block::new(BlockConfig {
        usage_limit_enabled: true,
        usage_limit_minutes: 10,
        ..Default::default()
    });
    usage.rt.session_start = start;
    usage.rt.session_until = start + 180.0 * 60.0;
    usage.rt.cycle_start = start;
    usage.rt.pomodoro_override = Some(extreme_ov);
    usage.rt.usage_used.insert(today_key(start), 10.0 * 60.0);
    assert_eq!(
        usage.effective_pomodoro(start + 2.0 * 60.0),
        PomodoroOverride::disabled()
    );
    assert!(!usage.on_break(start + 2.0 * 60.0));
    assert!(usage.in_window(start + 2.0 * 60.0) && !usage.on_break(start + 2.0 * 60.0));

    // 4. Stricter override (disabling breaks on a Pomodoro-configured block)
    // remains allowed during an overlapping non-manual window.
    let mut stricter = Block::new(BlockConfig {
        break_every: 25,
        break_length: 5,
        schedule: vec![[mow, mow + 120]],
        schedule_enabled: true,
        ..Default::default()
    });
    stricter.rt.session_start = start;
    stricter.rt.session_until = start + 60.0 * 60.0;
    stricter.rt.cycle_start = start;
    stricter.rt.pomodoro_override = Some(PomodoroOverride::disabled());
    assert_eq!(
        stricter.effective_pomodoro(start + 26.0 * 60.0),
        PomodoroOverride::disabled()
    );
    assert!(!stricter.on_break(start + 26.0 * 60.0));
    assert!(stricter.in_window(start + 26.0 * 60.0) && !stricter.on_break(start + 26.0 * 60.0));
}

#[test]
fn one_off_sessions_normalize_merge_cap_and_legacy_compat() {
    let normalized = normalize_one_off_sessions(&[
        [2000.0, 2600.0],
        [1000.0, 1500.0],
        [1400.0, 1800.0], // overlaps [1000, 1500]
        [1800.0, 1900.0], // touches merged [1000, 1800]
        [500.0, 500.0],   // zero-length -> dropped
        [600.0, 500.0],   // inverted -> dropped
        [-10.0, 100.0],   // non-positive start -> dropped
        [f64::NAN, 100.0],
    ]);
    assert_eq!(normalized, vec![[1000.0, 1900.0], [2000.0, 2600.0]]);

    // Empty one_off_sessions is omitted on serialization.
    let empty_cfg = BlockConfig::default();
    let json = serde_json::to_string(&empty_cfg).unwrap();
    assert!(!json.contains("one_off_sessions"));

    // Validation enforces MAX_ONE_OFF_SESSIONS cap.
    let mut too_many = Vec::new();
    for i in 0..=MAX_ONE_OFF_SESSIONS {
        let start = 1_800_000_000.0 + (i as f64) * 7200.0;
        too_many.push([start, start + 3600.0]);
    }
    let cfg = BlockConfig {
        name: "Many".into(),
        websites: vec!["example.com".into()],
        one_off_sessions: too_many,
        ..Default::default()
    };
    assert!(validate_config_at(cfg, 1_799_000_000.0).is_err());
}

#[test]
fn one_off_sessions_combine_window_next_start_and_weakening() {
    let utc = fixed_zone(0);
    let start1 = 1_800_000_000.0;
    let end1 = start1 + 3600.0;
    let start2 = start1 + 7200.0;
    let end2 = start2 + 1800.0;

    let b = Block::new(BlockConfig {
        name: "OneOff".into(),
        websites: vec!["reddit.com".into()],
        one_off_sessions: vec![[start1, end1], [start2, end2]],
        ..Default::default()
    });

    // Before start1: inactive, next_sched_start returns start1.
    assert!(b.window(start1 - 60.0).is_none());
    assert_eq!(b.next_sched_start_in(start1 - 60.0, &utc), Some(start1));
    assert_eq!(
        b.upcoming_one_off_sessions(start1 - 60.0),
        vec![[start1, end1], [start2, end2]]
    );

    // During [start1, end1): active, next_sched_start returns start2.
    assert_eq!(b.window(start1 + 60.0), Some((start1, end1)));
    assert_eq!(b.next_sched_start_in(start1 + 60.0, &utc), Some(start2));
    assert_eq!(
        b.upcoming_one_off_sessions(start1 + 60.0),
        vec![[start2, end2]]
    );

    // After end1 and before start2: inactive.
    assert!(b.window(end1).is_none());
    assert_eq!(b.next_sched_start_in(end1, &utc), Some(start2));

    // Weakening rules: removing or shortening a one-off session is weakening;
    // adding or extending one is allowed.
    let old = (*b.config).clone();
    let mut removed = old.clone();
    removed.one_off_sessions.pop();
    assert!(
        weakening_reasons(&old, &removed, false).contains(&"remove scheduled sessions"),
        "removing a scheduled session must be flagged as weakening"
    );

    let mut shortened = old.clone();
    shortened.one_off_sessions[0][1] -= 60.0;
    assert!(weakening_reasons(&old, &shortened, false).contains(&"remove scheduled sessions"));

    let mut extended = old.clone();
    extended.one_off_sessions[0][1] += 600.0;
    extended
        .one_off_sessions
        .push([start2 + 7200.0, start2 + 9000.0]);
    assert!(weakening_reasons(&old, &extended, false).is_empty());
}

#[test]
fn new_blocks_get_the_least_used_color() {
    assert_eq!(least_used_color([]), COLORS[0]);
    assert_eq!(least_used_color(["blue"]), "teal");
    assert_eq!(
        least_used_color(["teal", "blue", "green", "green"]),
        "yellow"
    );
    let all = COLORS.iter().copied();
    assert_eq!(least_used_color(all.clone()), COLORS[0]);
    assert_eq!(least_used_color(all.chain(["blue", "unknown"])), "teal");
}

#[test]
fn apps_are_counted_once_and_only_where_they_exist() {
    use crate::lists::TargetOs;

    // Spotify and TIDAL need two rules each on Linux, and iTunes isn't there.
    let mut cfg = BlockConfig {
        lists: vec!["music".into()],
        ..Default::default()
    };
    let on_linux = ["deezer", "ncspot", "spot", "spotify", "tidal hi-fi"];
    assert!(cfg.counted_apps(TargetOs::Linux).iter().eq(on_linux));
    let on_windows = [
        "amazon music",
        "apple music",
        "deezer",
        "itunes",
        "spotify",
        "tidal",
    ];
    assert!(cfg.counted_apps(TargetOs::Windows).iter().eq(on_windows));

    // An app of its own counts unless a list has it already.
    cfg.apps = vec!["Tidal-Hifi".into(), "vim".into(), "VIM".into()];
    assert_eq!(cfg.counted_apps(TargetOs::Linux).len(), on_linux.len() + 1);

    // With only some apps allowed, just the lists' apps are closed by name.
    cfg.app_mode = AppMode::Allow;
    assert!(cfg.counted_apps(TargetOs::Linux).iter().eq(on_linux));

    // The rules that are enforced stay those of every system.
    assert!(cfg.effective_apps().iter().any(|a| a == "itunes"));
}

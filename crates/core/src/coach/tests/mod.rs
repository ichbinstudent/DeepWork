use std::collections::HashSet;

use super::*;

mod insights;
mod learning;
mod semantic;
mod voice;
mod weights;

fn browser_sample(domain: &str, title: &str, url: Option<&str>, tab_id: i64) -> ContextSample {
    ContextSample {
        source: ContextSource::Browser,
        app_id: Some("chrome".into()),
        domain: Some(domain.into()),
        url: url.map(str::to_string),
        title: title.into(),
        tab_id: Some(tab_id),
        browser: Some("Chrome".into()),
        pid: Some(4200),
        supports_browser_overlay: false,
    }
}

fn desktop_sample(app: &str, title: &str, pid: u32) -> ContextSample {
    ContextSample {
        source: ContextSource::Desktop,
        app_id: Some(app.into()),
        domain: None,
        url: None,
        title: title.into(),
        tab_id: None,
        browser: None,
        pid: Some(pid),
        supports_browser_overlay: false,
    }
}

fn setup(intent: &str, tag: Option<&str>) -> CoachSessionSetup {
    CoachSessionSetup {
        intent: intent.into(),
        workflow_tag: tag.map(str::to_string),
        duration_minutes: 45,
        block_ids: vec![],
    }
}

#[test]
fn validation_normalizes_intent_tag_and_rejects_empty_intent() {
    assert!(validate_coach_setup(setup("   ", None), true).is_err());
    let ok = validate_coach_setup(
        setup("  Thesis Exposé überarbeiten  ", Some(" Writing ")),
        true,
    )
    .expect("valid setup");
    assert_eq!(ok.intent, "Thesis Exposé überarbeiten");
    assert_eq!(ok.workflow_tag.as_deref(), Some("writing"));

    assert_eq!(
        normalize_domain("https://WWW.Reddit.COM/r/rust?a=1"),
        Some("reddit.com".into())
    );
    assert_eq!(
        normalize_app_id(r"C:\Program Files\Discord\Discord.exe"),
        Some("discord".into())
    );
    assert_eq!(sanitize_parking_url(Some("javascript:alert(1)")), None);
    assert_eq!(
        sanitize_parking_url(Some("https://user:pw@example.com/a")),
        None
    );
    assert_eq!(
        sanitize_parking_url(Some("https://example.com/article?id=5")),
        Some("https://example.com/article?id=5".into())
    );
}

#[test]
fn scorer_distinguishes_tag_context_and_intent_keywords() {
    let coding = RuleDriftScorer::new("Rust daemon refactor", Some("coding"));
    let writing = RuleDriftScorer::new("Thesis Exposé überarbeiten", Some("writing"));
    let allowed = HashSet::new();

    let gh = browser_sample("github.com", "Pull Request #42 - deepwork", None, 1);
    assert_eq!(
        coding.score(&gh, &allowed, 0.0).classification,
        ContextClassification::OnTask
    );
    assert_eq!(
        writing.score(&gh, &allowed, 0.0).classification,
        ContextClassification::Neutral
    );

    let yt_distract = browser_sample(
        "youtube.com",
        "Top 10 Funny Cat Compilations",
        Some("https://www.youtube.com/watch?v=123"),
        2,
    );
    assert_eq!(
        coding.score(&yt_distract, &allowed, 0.0).classification,
        ContextClassification::Drift
    );

    // Explicit intent keyword overlap avoids false positives on normally distracting domains.
    let yt_relevant = browser_sample(
        "youtube.com",
        "Rust async daemon architecture talk",
        Some("https://www.youtube.com/watch?v=456"),
        3,
    );
    assert_eq!(
        coding.score(&yt_relevant, &allowed, 0.0).classification,
        ContextClassification::OnTask
    );

    // Known distraction desktop app (Discord) is Drift under Coding, allowed under Communication.
    let discord = desktop_sample("Discord.exe", "#general - Discord", 101);
    assert_eq!(
        coding.score(&discord, &allowed, 0.0).classification,
        ContextClassification::Drift
    );
    let comm = RuleDriftScorer::new("Team sync replies", Some("communication"));
    assert_eq!(
        comm.score(&discord, &allowed, 0.0).classification,
        ContextClassification::Neutral
    );
}

#[test]
fn a_known_distraction_needs_a_goal_word_about_the_topic() {
    use ContextClassification::{Drift, OnTask};
    let classify = |goal: &str, domain: &str, title: &str| {
        RuleDriftScorer::new(goal, Some("research"))
            .score(
                &browser_sample(domain, title, None, 1),
                &HashSet::new(),
                0.0,
            )
            .classification
    };
    for (goal, domain, title, expected) in [
        (
            "Investigate Thesis Results",
            "reddit.com",
            "Election results megathread",
            Drift,
        ),
        (
            "Investigate Thesis Results",
            "reddit.com",
            "How to present thesis results",
            OnTask,
        ),
        (
            "Investigate Thesis Results",
            "example.org",
            "Results of run 12",
            OnTask,
        ),
        (
            "Ergebnisse auswerten",
            "youtube.com",
            "Bundesliga: alle Ergebnisse",
            Drift,
        ),
        (
            "Rust daemon",
            "reddit.com",
            "Can I trust my neighbour?",
            Drift,
        ),
        (
            "Rust daemon",
            "reddit.com",
            "Rust's borrow checker explained",
            OnTask,
        ),
        ("New API", "reddit.com", "My new apiary", Drift),
        ("New API", "reddit.com", "REST API design", OnTask),
        (
            "K-means Clustering",
            "youtube.com",
            "k-means in 5 minutes",
            OnTask,
        ),
        ("Reddit Beitrag schreiben", "reddit.com", "r/all", OnTask),
    ] {
        assert_eq!(classify(goal, domain, title), expected, "{goal}: {title}");
    }
}

#[test]
fn rhythm_ignores_short_bounces_and_detects_high_switching_and_tab_spirals() {
    let cfg = CoachConfig {
        switching_bounce_seconds: 2.0,
        high_switching_per_min: 6.0,
        tab_spiral_min_domains: 4,
        tab_spiral_max_median_dwell_secs: 15.0,
        ..CoachConfig::default()
    };
    let mut rhythm = RhythmTracker::new(1000.0, cfg);

    // Initial context.
    rhythm.observe(1000.0, "app:code", ContextSource::Desktop, None, false);
    // 1-second bounce should NOT increment switch count.
    rhythm.observe(1001.0, "app:explorer", ContextSource::Desktop, None, false);
    let after_bounce = rhythm.observe(1002.0, "app:code", ContextSource::Desktop, None, false);
    assert_eq!(after_bounce.total_switches, 0);

    // Rapid browser tab spiral across 5 domains with 5s dwell each.
    let mut t = 1010.0;
    for (idx, domain) in [
        "google.com",
        "news.ycombinator.com",
        "reddit.com",
        "wikipedia.org",
        "lobste.rs",
        "youtube.com",
    ]
    .iter()
    .enumerate()
    {
        let key = format!("domain:{domain}");
        let is_search = idx == 0;
        let snap = rhythm.observe(t, &key, ContextSource::Browser, Some(domain), is_search);
        if idx >= 5 {
            assert!(snap.tab_spiral, "expected tab spiral at idx {idx}");
            assert!(snap.high_switching, "expected high switching at idx {idx}");
        }
        t += 5.0;
    }
}

#[test]
fn fsm_respects_grace_hysteresis_and_three_stage_escalation() {
    let cfg = CoachConfig {
        grace_seconds: 45.0,
        focus_reset_seconds: 30.0,
        stage1_drift_seconds: 120.0,
        stage2_drift_seconds: 210.0,
        stage2_ignore_seconds: 45.0,
        stage2_max_ignores: 2,
        stage2_rearm_seconds: 60.0,
        snooze_expiry_grace_seconds: 10.0,
        ..CoachConfig::default()
    };
    let mut engine = CoachEngine::new(
        "s1".into(),
        setup("Thesis Exposé überarbeiten", Some("writing")),
        1000.0,
        3700.0,
        cfg,
    );

    let reddit = browser_sample("reddit.com", "r/all", Some("https://reddit.com/r/all"), 7);
    let editor = desktop_sample("obsidian.exe", "Thesis Exposé.md", 55);

    // 30s glance on Reddit stays inside 45s grace -> zero drift, zero interventions.
    let mut t = 1000.0;
    for _ in 0..30 {
        let fx = engine.tick(t, 1.0, true, Some(&reddit));
        assert!(
            fx.iter()
                .all(|e| !matches!(e, CoachEffect::LogIntervention(_)))
        );
        t += 1.0;
    }
    assert_eq!(engine.drift_secs(), 0);

    // Brief 5s return to Obsidian does NOT reset accumulated drift (hysteresis < 30s).
    for _ in 0..5 {
        engine.tick(t, 1.0, true, Some(&editor));
        t += 1.0;
    }

    // Continue on Reddit until Stage 1 (total 120s on Reddit -> 90s more).
    let mut saw_stage1 = false;
    for _ in 0..95 {
        let fx = engine.tick(t, 1.0, true, Some(&reddit));
        if fx.iter().any(|e| {
            matches!(
                e,
                CoachEffect::LogIntervention(l) if l.stage == InterventionStage::Ambient
            )
        }) {
            saw_stage1 = true;
        }
        t += 1.0;
    }
    assert!(saw_stage1, "Stage 1 ambient should trigger past 120s");

    // Continue until Stage 2 (total 210s -> ~90s more).
    let mut stage2_id = None;
    for _ in 0..100 {
        let fx = engine.tick(t, 1.0, true, Some(&reddit));
        for e in fx {
            if let CoachEffect::LogIntervention(l) = e
                && l.stage == InterventionStage::Friction
            {
                stage2_id = Some(l.id);
            }
        }
        t += 1.0;
    }
    let stage2_id = stage2_id.expect("Stage 2 friction should trigger");
    assert!(engine.hard_blocked_domains().is_empty());

    // User clicks "5 Min erlauben".
    let snooze_fx = engine
        .handle_action(t, &stage2_id, CoachActionKind::Snooze { minutes: 5 })
        .expect("snooze accepted");
    assert!(snooze_fx.iter().any(|e| matches!(
        e,
        CoachEffect::LogInterventionResponse(r) if r.user_action == "snooze_5m"
    )));

    // During 5-minute snooze, Reddit is NOT hard blocked and does not re-trigger Stage 2.
    for _ in 0..299 {
        let fx = engine.tick(t, 1.0, true, Some(&reddit));
        assert!(fx.iter().all(|e| !matches!(e, CoachEffect::PlanDirty)));
        t += 1.0;
    }
    assert!(engine.hard_blocked_domains().is_empty());

    // Snooze expires while user is STILL actively on Reddit past 10s grace -> Stage 3 Hard Block!
    let mut escalated = false;
    for _ in 0..15 {
        let fx = engine.tick(t, 1.0, true, Some(&reddit));
        if fx.iter().any(|e| matches!(e, CoachEffect::PlanDirty)) {
            escalated = true;
            break;
        }
        t += 1.0;
    }
    assert!(
        escalated,
        "Expired snooze with active foreground usage should trigger Stage 3"
    );
    assert!(engine.hard_blocked_domains().contains("reddit.com"));
}

#[test]
fn stage2_ignored_only_counts_active_foreground_usage_not_idle_or_background() {
    let cfg = CoachConfig {
        grace_seconds: 5.0,
        stage1_drift_seconds: 10.0,
        stage2_drift_seconds: 20.0,
        stage2_ignore_seconds: 15.0,
        stage2_max_ignores: 1,
        nudge_return_clear_seconds: 10.0,
        ..CoachConfig::default()
    };
    let mut engine = CoachEngine::new(
        "s2".into(),
        setup("Rust compiler bug", Some("coding")),
        1000.0,
        3700.0,
        cfg,
    );
    let yt = browser_sample(
        "youtube.com",
        "Random Vlog",
        Some("https://youtube.com/watch?v=1"),
        9,
    );
    let code = desktop_sample("code.exe", "main.rs - Visual Studio Code", 10);

    let mut t = 1000.0;
    for _ in 0..22 {
        engine.tick(t, 1.0, true, Some(&yt));
        t += 1.0;
    }
    assert!(engine.status(t, true).pending_intervention.is_some());

    // User goes idle (away from keyboard) for 60s -> MUST NOT escalate!
    for _ in 0..60 {
        engine.tick(t, 1.0, false, Some(&yt));
        t += 1.0;
    }
    assert!(engine.hard_blocked_domains().is_empty());
    assert!(engine.status(t, true).pending_intervention.is_some());

    // User switches back to VS Code (OnTask) for 12s -> nudge clears cleanly without hard block!
    for _ in 0..12 {
        engine.tick(t, 1.0, true, Some(&code));
        t += 1.0;
    }
    assert!(engine.hard_blocked_domains().is_empty());
    assert!(engine.status(t, true).pending_intervention.is_none());

    // Re-trigger Stage 2 and actively keep using YouTube in foreground for 16s -> NOW escalates!
    for _ in 0..40 {
        engine.tick(t, 1.0, true, Some(&yt));
        t += 1.0;
    }
    assert!(
        engine.hard_blocked_domains().contains("youtube.com"),
        "Active foreground usage while ignoring Stage 2 should escalate to Stage 3"
    );
}

#[test]
fn park_and_close_queues_tab_close_and_persists_full_url_only_in_parking_lot() {
    let cfg = CoachConfig {
        grace_seconds: 5.0,
        stage1_drift_seconds: 10.0,
        stage2_drift_seconds: 15.0,
        ..CoachConfig::default()
    };
    let mut engine = CoachEngine::new(
        "s3".into(),
        setup("Thesis Exposé", Some("writing")),
        1000.0,
        3700.0,
        cfg,
    );
    let url = "https://www.youtube.com/watch?v=abc123";
    let yt = browser_sample("youtube.com", "Cool Documentary", Some(url), 42);

    let mut t = 1000.0;
    for _ in 0..18 {
        engine.tick(t, 1.0, true, Some(&yt));
        t += 1.0;
    }
    let id = engine
        .status(t, true)
        .pending_intervention
        .expect("nudge open")
        .id;

    let fx = engine
        .handle_action(
            t,
            &id,
            CoachActionKind::ParkAndClose {
                note: Some("Watch tonight".into()),
            },
        )
        .expect("park ok");

    let parked = fx.iter().find_map(|e| match e {
        CoachEffect::InsertParkingItem(p) => Some(p),
        _ => None,
    });
    let parked = parked.expect("parking item emitted");
    assert_eq!(parked.url.as_deref(), Some(url));
    assert_eq!(parked.domain.as_deref(), Some("youtube.com"));
    assert_eq!(parked.note, "Watch tonight");

    let close = fx.iter().find_map(|e| match e {
        CoachEffect::QueueCloseBrowserTab(c) => Some(c),
        _ => None,
    });
    let close = close.expect("close tab command emitted");
    assert_eq!(close.tab_id, 42);
    assert_eq!(
        engine
            .extension_state(Some("Chrome"))
            .pending_close_tabs
            .len(),
        1
    );
    engine.ack_close_tab(&close.command_id);
    assert!(
        engine
            .extension_state(Some("Chrome"))
            .pending_close_tabs
            .is_empty()
    );
}

#[test]
fn belongs_to_task_whitelists_target_for_session_and_markdown_export_formats_items() {
    let cfg = CoachConfig {
        grace_seconds: 5.0,
        stage1_drift_seconds: 10.0,
        stage2_drift_seconds: 15.0,
        ..CoachConfig::default()
    };
    let mut engine = CoachEngine::new(
        "s4".into(),
        setup("Video research", Some("writing")),
        1000.0,
        3700.0,
        cfg,
    );
    let reddit = browser_sample(
        "reddit.com",
        "Some thread",
        Some("https://reddit.com/r/x"),
        11,
    );
    let mut t = 1000.0;
    for _ in 0..18 {
        engine.tick(t, 1.0, true, Some(&reddit));
        t += 1.0;
    }
    let id = engine.status(t, true).pending_intervention.unwrap().id;
    engine
        .handle_action(t, &id, CoachActionKind::BelongsToTask)
        .unwrap();

    // Reddit is now OnTask for the rest of this session.
    engine.tick(t + 1.0, 1.0, true, Some(&reddit));
    assert_eq!(
        engine.status(t + 1.0, true).active_classification,
        ContextClassification::OnTask
    );

    let md = format_parking_lot_markdown(
        &[ParkingLotItem {
            id: 1,
            session_id: Some("s4".into()),
            workflow_tag: Some("writing".into()),
            target_kind: ParkingTargetKind::Tab,
            title: "Interesting talk".into(),
            domain: Some("youtube.com".into()),
            url: Some("https://youtube.com/watch?v=1".into()),
            app_id: None,
            note: "After dinner".into(),
            parked_at: 1000.0,
            revealed_at: None,
            status: ParkingItemStatus::Pending,
        }],
        Some("Video research"),
    );
    assert!(md.contains("# Parking Lot"));
    assert!(md.contains("[Interesting talk](https://youtube.com/watch?v=1)"));
    assert!(md.contains("#writing — After dinner"));
}

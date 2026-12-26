use deepwork_core::coach::{
    ANY_TAG, CoachActionKind, CoachConfig, CoachResetScope, CoachSessionSetup, CoachStatus,
    CoachTabEvent, CoachTarget, CoachVisualState, ContextClassification, ParkingItemStatus,
    RatedTitle, RulePin, TabEventKind, TargetKind, TitleMeaning,
};

use super::{CoachRuntime, DesktopForeground};

fn setup(intent: &str, tag: Option<&str>) -> CoachSessionSetup {
    CoachSessionSetup {
        intent: intent.into(),
        workflow_tag: tag.map(str::to_string),
        duration_minutes: 30,
        block_ids: vec![],
    }
}

fn tab(domain: &str, title: &str) -> CoachTabEvent {
    CoachTabEvent {
        tab_id: 5,
        domain: domain.into(),
        url: Some(format!("https://{domain}/")),
        title: title.into(),
        browser: Some("chrome".into()),
        version: Some("0.6.0".into()),
        event_kind: TabEventKind::Activated,
    }
}

fn window(app_id: &str, title: &str) -> DesktopForeground {
    DesktopForeground {
        pid: 1234,
        app_id: app_id.into(),
        title: title.into(),
    }
}

/// Reading one page for minutes, with the real thresholds. The extension repeats
/// the page every 2 seconds.
#[test]
fn staying_on_one_distracting_page_leads_to_the_hint_and_then_the_question() {
    for (domain, title) in [
        ("www.reddit.com", "Election results megathread : r/news"),
        ("news.google.com", "Google News"),
    ] {
        let mut rt = CoachRuntime::in_memory();
        rt.start_session(
            setup("Investigate Thesis Results", Some("research")),
            1000.0,
            true,
        )
        .unwrap();
        let chrome = window("chrome", &format!("{title} - Google Chrome"));
        let mut events = Vec::new();
        let mut run = |rt: &mut CoachRuntime, from: u32, to: u32| {
            for second in from..to {
                let now = 1000.0 + f64::from(second);
                if second % 2 == 0 {
                    rt.record_tab_event(tab(domain, title), now);
                }
                events.extend(rt.tick(now, 1.0, true, Some(&chrome)).events);
            }
            rt.status(1000.0 + f64::from(to), true).unwrap()
        };

        let detour = run(&mut rt, 0, 40);
        assert_eq!(detour.visual_state, CoachVisualState::Grace, "{domain}");
        assert_eq!(detour.drift_secs, 0, "{domain}");

        let hint = run(&mut rt, 40, 125);
        assert_eq!(hint.visual_state, CoachVisualState::AmbientDrift);
        assert!(hint.drift_secs > 60, "{domain}: {}", hint.drift_secs);
        assert!(hint.pending_intervention.is_none());

        let question = run(&mut rt, 125, 215);
        assert!(question.pending_intervention.is_some(), "{domain}");
        let kinds: Vec<_> = events.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["coach_ambient_drift"], "{domain}");
    }
}

#[test]
fn an_open_page_counts_only_while_the_browser_is_in_front_and_reports_it() {
    let mut rt = CoachRuntime::in_memory();
    rt.start_session(setup("Rust daemon", Some("coding")), 1000.0, true)
        .unwrap();
    let editor = window("code", "main.rs - Visual Studio Code");
    let chrome = window("chrome", "New Tab - Google Chrome");

    for second in 0..60 {
        let now = 1000.0 + f64::from(second);
        rt.record_tab_event(tab("reddit.com", "Reddit"), now);
        rt.tick(now, 1.0, true, Some(&editor));
    }
    let working = rt.status(1060.0, true).unwrap();
    assert_eq!(working.active_target.as_deref(), Some("code"));
    assert_eq!(working.active_classification, ContextClassification::OnTask);
    assert_eq!(working.switches_per_min, 0.0);

    rt.tick(1060.0, 1.0, true, Some(&chrome));
    let reading = rt.status(1060.0, true).unwrap();
    assert_eq!(reading.active_target.as_deref(), Some("reddit.com"));

    // The extension went quiet, for example on a page that isn't a website.
    rt.tick(1090.0, 1.0, true, Some(&chrome));
    let quiet = rt.status(1090.0, true).unwrap();
    assert_eq!(quiet.active_target.as_deref(), Some("chrome"));
    assert_eq!(quiet.active_classification, ContextClassification::Neutral);
}

#[test]
fn sqlite_roundtrip_records_session_drift_parking_and_hides_active_parked_items() {
    let cfg = CoachConfig {
        grace_seconds: 5.0,
        stage1_drift_seconds: 10.0,
        stage2_drift_seconds: 15.0,
        ..CoachConfig::default()
    };
    let mut rt = CoachRuntime::with_config(cfg);
    let (status, _) = rt
        .start_session(
            setup("Thesis Exposé überarbeiten", Some("writing")),
            1000.0,
            true,
        )
        .expect("start session");
    let session_id = status.session_id.clone();

    let tab = CoachTabEvent {
        tab_id: 99,
        domain: "www.reddit.com".into(),
        url: Some("https://www.reddit.com/r/all".into()),
        title: "Reddit - Dive into anything".into(),
        browser: Some("Chrome".into()),
        version: Some("0.5.0".into()),
        event_kind: TabEventKind::Activated,
    };
    let _ = rt.record_tab_event(tab, 1000.0);

    let browser_fg = DesktopForeground {
        pid: 1234,
        app_id: "chrome.exe".into(),
        title: "Reddit - Google Chrome".into(),
    };
    let mut t = 1001.0;
    for _ in 0..18 {
        rt.tick(t, 1.0, true, Some(&browser_fg));
        t += 1.0;
    }

    let st = rt.status(t, true).expect("active coach");
    let nudge = st.pending_intervention.expect("stage 2 active");
    assert!(
        !nudge.in_browser_overlay,
        "Chromium should use desktop modal"
    );
    assert_eq!(nudge.tab_id, Some(99));

    let (ext_after, _) = rt
        .handle_action(
            &nudge.id,
            CoachActionKind::ParkAndClose {
                note: Some("Read later".into()),
            },
            Some("Chrome"),
            t,
        )
        .expect("park ok");
    assert_eq!(ext_after.unwrap().pending_close_tabs.len(), 1);

    // While session is active, parked items from this session stay hidden.
    assert!(rt.parking_lot(false).unwrap().is_empty());

    // Stop session -> Post-Session Review includes parked item & drift summary.
    let (review, _) = rt.stop_session(t + 5.0, "stopped").expect("stop ok");
    let review = review.expect("review returned");
    assert_eq!(review.session_id, session_id);
    assert_eq!(review.parked_items.len(), 1);
    assert_eq!(
        review.parked_items[0].url.as_deref(),
        Some("https://www.reddit.com/r/all")
    );
    assert_eq!(review.top_drift_triggers.len(), 1);
    assert_eq!(review.top_drift_triggers[0].target_key, "reddit.com");

    // Now that session ended, parking lot surfaces the item.
    let items = rt.parking_lot(false).unwrap();
    assert_eq!(items.len(), 1);
    assert!(
        rt.update_parking_status(items[0].id, ParkingItemStatus::Archived)
            .unwrap()
    );
    assert!(rt.parking_lot(false).unwrap().is_empty());
    assert_eq!(rt.parking_lot(true).unwrap().len(), 1);

    // Privacy reset clears everything cleanly.
    rt.reset_data(CoachResetScope::All, t + 10.0).unwrap();
    assert!(rt.review(None, None).unwrap().is_none());
    assert!(rt.parking_lot(true).unwrap().is_empty());
}

#[test]
fn firefox_browser_sets_in_browser_overlay_and_wayland_fallback_uses_extension_only() {
    let cfg = CoachConfig {
        grace_seconds: 5.0,
        stage1_drift_seconds: 10.0,
        stage2_drift_seconds: 15.0,
        ..CoachConfig::default()
    };
    let mut rt = CoachRuntime::with_config(cfg);
    rt.start_session(setup("Rust daemon", Some("coding")), 2000.0, false)
        .unwrap();

    let tab = CoachTabEvent {
        tab_id: 7,
        domain: "youtube.com".into(),
        url: Some("https://youtube.com/watch?v=xyz".into()),
        title: "Funny Cats".into(),
        browser: Some("Firefox".into()),
        version: Some("0.5.0".into()),
        event_kind: TabEventKind::Activated,
    };
    rt.record_tab_event(tab, 2000.0);

    // desktop_fg = None simulates Linux Wayland fallback.
    let mut t = 2001.0;
    for _ in 0..18 {
        rt.tick(t, 1.0, true, None);
        t += 1.0;
    }

    let st = rt.status(t, false).unwrap();
    assert!(!st.desktop_tracking_available);
    let nudge = st.pending_intervention.expect("stage 2 nudge");
    assert!(
        nudge.in_browser_overlay,
        "Firefox should use in-page Shadow-DOM overlay"
    );
}

/// Reads `domain` for `secs` seconds.
fn read(rt: &mut CoachRuntime, now: &mut f64, domain: &str, secs: u32) -> CoachStatus {
    let chrome = window("chrome", "Google Chrome");
    for _ in 0..secs {
        rt.record_tab_event(tab(domain, "Front page"), *now);
        rt.tick(*now, 1.0, true, Some(&chrome));
        *now += 1.0;
    }
    rt.status(*now, true).unwrap()
}

fn write(rt: &mut CoachRuntime, now: &mut f64, secs: u32) {
    let editor = window("obsidian", "Chapter 2");
    for _ in 0..secs {
        rt.tick(*now, 1.0, true, Some(&editor));
        *now += 1.0;
    }
}

fn site(domain: &str) -> CoachTarget {
    CoachTarget {
        kind: TargetKind::Domain,
        key: domain.into(),
    }
}

/// How long the coach waits in a new session before it asks about `domain`.
fn asks_after(rt: &mut CoachRuntime, now: &mut f64, tag: Option<&str>, domain: &str) -> u32 {
    rt.start_session(setup("Rust chapter", tag), *now, true)
        .unwrap();
    let asked = (1..=1000).find(|_| {
        read(rt, now, domain, 1)
            .pending_intervention
            .is_some_and(|question| question.target_key == domain)
    });
    asked.expect("a question")
}

fn answer(rt: &mut CoachRuntime, now: f64, action: CoachActionKind) {
    let question = rt.status(now, true).unwrap().pending_intervention.unwrap();
    rt.handle_action(&question.id, action, None, now).unwrap();
}

#[test]
fn answers_are_remembered_for_the_next_sessions_with_the_same_tag() {
    let (mut rt, mut now) = (CoachRuntime::in_memory(), 1000.0);
    let writing = Some("Writing");
    assert_eq!(asks_after(&mut rt, &mut now, writing, "reddit.com"), 210);
    answer(&mut rt, now, CoachActionKind::BelongsToTask);
    // 210 s * (1 + 2 / 3)
    assert_eq!(asks_after(&mut rt, &mut now, writing, "reddit.com"), 350);
    assert_eq!(
        asks_after(&mut rt, &mut now, Some("coding"), "reddit.com"),
        210
    );
    answer(&mut rt, now, CoachActionKind::BelongsToTask);
    // Two tags agree: 210 s * (1 + 2 * 0.25).
    assert_eq!(
        asks_after(&mut rt, &mut now, Some("admin"), "reddit.com"),
        315
    );

    let rules = rt.rules().unwrap();
    let rules: Vec<_> = rules
        .iter()
        .map(|rule| (rule.workflow_tag.as_str(), rule.belongs_count))
        .collect();
    assert_eq!(rules, [("coding", 1), ("writing", 1)]);

    rt.reset_data(CoachResetScope::EventsOnly, now).unwrap();
    assert_eq!(rt.rules().unwrap().len(), 2);
    // Also in the running session.
    rt.reset_data(CoachResetScope::WeightsOnly, now).unwrap();
    assert_eq!(rt.rules().unwrap(), []);
    assert!(rt.review(None, None).unwrap().is_some());
    assert!(rt.is_active());
    assert_eq!(asks_after(&mut rt, &mut now, writing, "reddit.com"), 210);
}

#[test]
fn a_site_the_rules_dont_know_can_be_marked_in_a_running_session() {
    let (mut rt, mut now) = (CoachRuntime::in_memory(), 1000.0);
    rt.start_session(setup("Rust chapter", Some("writing")), now, true)
        .unwrap();
    let reading = read(&mut rt, &mut now, "cooking.example", 300);
    assert_eq!(reading.drift_secs, 0);
    assert_eq!(reading.markable_target, Some(site("cooking.example")));

    let pin = |rt: &mut CoachRuntime, tag: &str, key: &str, pin, now| {
        rt.pin_rule(tag, site(key), pin, now)
    };
    let deny = Some(RulePin::Deny);
    pin(&mut rt, "Writing", "www.Cooking.example", deny, now).unwrap();
    let marked = read(&mut rt, &mut now, "cooking.example", 104);
    assert_eq!(marked.active_classification, ContextClassification::Drift);
    assert_eq!(marked.markable_target, None);
    assert!(marked.pending_intervention.is_none());
    let asked = read(&mut rt, &mut now, "cooking.example", 1);
    assert!(asked.pending_intervention.is_some());

    // Always allowed from now on, in sessions with any tag.
    pin(&mut rt, "writing", "cooking.example", None, now).unwrap();
    assert_eq!(rt.rules().unwrap(), []);
    pin(&mut rt, ANY_TAG, "reddit.com", Some(RulePin::Allow), now).unwrap();
    let allowed = read(&mut rt, &mut now, "reddit.com", 300);
    assert_eq!(allowed.active_classification, ContextClassification::OnTask);

    assert!(rt.forget_rule(ANY_TAG, site("reddit.com")).unwrap());
    assert!(!rt.forget_rule(ANY_TAG, site("reddit.com")).unwrap());
    let forgotten = read(&mut rt, &mut now, "reddit.com", 1);
    assert_eq!(
        forgotten.active_classification,
        ContextClassification::Drift
    );
}

#[test]
fn a_pin_needs_something_the_coach_watches() {
    let mut rt = CoachRuntime::in_memory();
    let mut pin = |kind, key: &str| {
        let target = CoachTarget {
            kind,
            key: key.into(),
        };
        rt.pin_rule("writing", target, Some(RulePin::Allow), 1000.0)
    };
    for (kind, key) in [
        (TargetKind::Domain, " "),
        (TargetKind::Domain, "localhost"),
        (TargetKind::App, "DeepWork.exe"),
        (TargetKind::App, "firefox"),
        (TargetKind::Session, "rhythm"),
    ] {
        pin(kind, key).unwrap_err();
    }
    pin(TargetKind::App, r"C:\Games\Steam.exe").unwrap();
    assert_eq!(rt.rules().unwrap()[0].target_key, "steam");
}

#[test]
fn insights_come_from_the_sessions_of_the_last_days() {
    let (mut rt, mut now) = (CoachRuntime::in_memory(), 1_000_000.0);
    // Two of five without a distraction, and one before the 30 days.
    for minutes in [1, 10, 20, 0, 12, 0] {
        rt.start_session(setup("Rust chapter", Some("writing")), now, true)
            .unwrap();
        write(&mut rt, &mut now, minutes * 60);
        if minutes > 0 {
            read(&mut rt, &mut now, "reddit.com", 20);
            read(&mut rt, &mut now, "youtube.com", 40);
        }
        write(&mut rt, &mut now, (24 - minutes) * 60);
        rt.stop_session(now, "stopped").unwrap();
        now += if minutes == 1 {
            30.0 * 86_400.0
        } else {
            3600.0
        };
    }
    let insights = rt.insights(30, now).unwrap();
    assert_eq!((insights.days, insights.sessions), (30, 5));
    assert_eq!(insights.focus_span_secs, Some(20 * 60));
    assert_eq!(insights.tags[0].workflow_tag, "writing");
    let entries: Vec<_> = insights
        .top_entries
        .iter()
        .map(|entry| (entry.target_key.as_str(), entry.count))
        .collect();
    assert_eq!(entries, [("reddit.com", 3)]);
    assert_eq!(rt.insights(90, now).unwrap().sessions, 6);
    assert_eq!(rt.insights(9999, now).unwrap().days, 90);
}

/// The program with the model asks for titles, and the session goes on without it.
#[test]
fn the_meaning_of_a_title_leads_to_a_question_and_is_in_the_review() {
    let mut rt = CoachRuntime::in_memory();
    let setup = setup("Rust daemon", Some("coding"));
    let (status, _) = rt.start_session(setup, 1000.0, true).unwrap();
    let chrome = window("chrome", "");
    let mut now = 1000.0;
    let mut read = |rt: &mut CoachRuntime, title: &str, secs: u32| {
        for _ in 0..secs {
            rt.record_tab_event(tab("stories.example", title), now);
            rt.tick(now, 1.0, true, Some(&chrome));
            now += 1.0;
        }
        rt.status(now, true).unwrap()
    };
    let session = status.session_id;
    let rate = |rt: &mut CoachRuntime, rated: Option<(&str, f32)>| {
        let rated = rated.map(|(title, goal)| RatedTitle {
            title: title.into(),
            meaning: TitleMeaning {
                goal,
                distraction: 0.5,
                nothing: 0.3,
            },
        });
        rt.rate_title(&session, rated)
    };

    let unrated = read(&mut rt, "Ten recipes - Stories", 300);
    assert_eq!(
        unrated.active_classification,
        ContextClassification::Neutral
    );
    assert_eq!(rate(&mut rt, None), Ok(Some("Ten recipes".into())));
    assert_eq!(rate(&mut rt, Some(("Ten recipes", 0.0))), Ok(None));
    let question = read(&mut rt, "Ten recipes - Stories", 215).pending_intervention;
    assert!(question.unwrap().by_meaning);

    // Nobody asked for a title this long.
    let long = "x".repeat(257);
    read(&mut rt, "Another title", 1);
    let next = rate(&mut rt, Some((&long, 0.9)));
    assert_eq!(next, Ok(Some("Another title".into())));

    let (review, _) = rt.stop_session(now, "stopped").unwrap();
    let noticed = review.unwrap().top_drift_triggers;
    let noticed: Vec<_> = noticed
        .iter()
        .map(|target| (target.target_key.as_str(), target.by_meaning))
        .collect();
    assert_eq!(noticed, [("stories.example", true)]);
    assert!(rate(&mut rt, None).is_err());
}

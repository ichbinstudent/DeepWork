use deepwork_core::coach::{
    CoachActionKind, CoachConfig, CoachResetScope, CoachSessionSetup, CoachTabEvent,
    CoachVisualState, ContextClassification, ParkingItemStatus, TabEventKind,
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

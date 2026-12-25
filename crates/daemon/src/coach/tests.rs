use deepwork_core::coach::{
    CoachActionKind, CoachConfig, CoachResetScope, CoachSessionSetup, CoachTabEvent,
    ParkingItemStatus, TabEventKind,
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

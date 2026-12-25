use deepwork_core::coach::{CoachStatus, CoachVisualState};

use super::{format_live_summary, visual_state_badge};

#[test]
fn visual_state_badges_map_all_states() {
    assert_eq!(
        visual_state_badge(CoachVisualState::Focused),
        ("Focused", "active")
    );
    assert_eq!(
        visual_state_badge(CoachVisualState::AmbientDrift),
        ("Drift detected", "break")
    );
    assert_eq!(
        visual_state_badge(CoachVisualState::HighSwitching),
        ("High switching", "break")
    );
    assert_eq!(
        visual_state_badge(CoachVisualState::Friction),
        ("Check-in open", "locked")
    );
    assert_eq!(
        visual_state_badge(CoachVisualState::HardBlocked),
        ("Hard block active", "locked")
    );
}

#[test]
fn live_summary_formats_tag_ratio_switches_and_parked_count() {
    let status = CoachStatus {
        session_id: "c1".into(),
        intent: "Thesis Exposé".into(),
        workflow_tag: Some("writing".into()),
        started_at: 1000.0,
        planned_end_at: 2800.0,
        focus_secs: 900,
        drift_secs: 100,
        switches_per_min: 2.5,
        parked_count: 2,
        ..CoachStatus::default()
    };
    let text = format_live_summary(&status, 1900.0);
    assert!(text.contains("#writing"));
    assert!(text.contains("90% focus"));
    assert!(text.contains("2.5 switches/min"));
    assert!(text.contains("2 parked"));
}

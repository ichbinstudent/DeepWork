use adw::prelude::*;
use deepwork_core::coach::{
    CoachIntervention, CoachStatus, CoachTarget, CoachVisualState, PostSessionReview, TargetKind,
};
use deepwork_core::protocol::Capabilities;

use super::{
    CoachCard, format_live_summary, show_friction_modal, show_new_review, visual_state_badge,
};
use crate::util::has_focus_within;
use crate::util::tests::{Find, assert_accessible_label, run_on_gtk_thread, wait_for};
use crate::window::tests::test_ctx;

#[test]
fn visual_state_badges_map_all_states() {
    assert_eq!(
        visual_state_badge(CoachVisualState::Focused),
        ("Focused", "active")
    );
    assert_eq!(
        visual_state_badge(CoachVisualState::AmbientDrift),
        ("Drift detected", "locked")
    );
    assert_eq!(
        visual_state_badge(CoachVisualState::HighSwitching),
        ("High switching", "locked")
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
        active_target: Some("reddit.com".into()),
        ..CoachStatus::default()
    };
    let text = format_live_summary(&status, 1900.0);
    assert!(text.contains("#writing"));
    assert!(text.contains("90% focus"));
    assert!(text.contains("2.5 switches/min"));
    assert!(text.contains("2 parked"));
    assert!(text.contains("now: reddit.com"));
}

#[test]
fn the_review_of_an_ended_session_opens_once() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let review = PostSessionReview {
            session_id: "ended".into(),
            intent: "Thesis".into(),
            ..PostSessionReview::default()
        };
        show_new_review(&ctx, &review);
        let dialog = ctx.window.visible_dialog().expect("the review");
        show_new_review(&ctx, &review);
        dialog.force_close();
        wait_for(|| ctx.window.visible_dialog().is_none());
    });
}

#[test]
fn the_question_names_the_goal_and_offers_three_answers() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let question = CoachIntervention {
            session_intent: "Thesis".into(),
            display_label: "reddit.com".into(),
            snooze_minutes: 5,
            ..CoachIntervention::default()
        };
        show_friction_modal(&ctx, &question);
        let dialog = ctx.dialog();
        assert!(dialog.says("Does this belong to “Thesis”?"));
        for answer in ["Park for later & close", "Allow 5 min", "Belongs to task"] {
            dialog.button(answer);
        }
        let only_the_title = "Noticed by its title. Your answer only counts for this title, \
                              and nothing gets blocked.";
        assert!(!dialog.says(only_the_title));
        dialog.force_close();

        let by_meaning = CoachIntervention {
            by_meaning: true,
            ..question
        };
        show_friction_modal(&ctx, &by_meaning);
        assert!(ctx.dialog().says(only_the_title));
    });
}

#[test]
fn what_was_used_last_can_be_marked_only_while_the_rules_dont_know_it() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let card = CoachCard::new(&ctx);
        let window = gtk::Window::builder().child(&card.root).build();
        window.present();
        let update = |running: bool, markable: Option<&str>| {
            let coach = CoachStatus {
                markable_target: markable.map(|key| CoachTarget {
                    kind: TargetKind::Domain,
                    key: key.into(),
                }),
                ..CoachStatus::default()
            };
            card.update(running.then_some(&coach), &Capabilities::all("Linux"), 0.0);
        };
        update(true, None);
        assert!(!card.mark_row.is_visible());
        update(true, Some("a&b.example"));
        assert!(card.mark_row.is_visible());
        assert_eq!(card.mark_row.title(), "a&b.example");
        assert_accessible_label(&card.mark_btn, "a&b.example distracts me");

        wait_for(|| card.mark_btn.is_mapped());
        assert!(card.mark_btn.grab_focus());
        update(true, None);
        assert!(!card.mark_row.is_visible() && has_focus_within(&card.stop_btn));
        update(false, None);
        assert!(!card.mark_row.is_visible());
        window.destroy();
    });
}

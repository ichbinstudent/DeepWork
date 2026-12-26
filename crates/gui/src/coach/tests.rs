use adw::prelude::*;
use deepwork_core::coach::{
    CoachIntervention, CoachMood, CoachStatus, CoachVisualState, ContextClassification,
    PostSessionReview,
};
use deepwork_core::protocol::Event;

use super::{
    CoachRow, News, format_live_summary, show_friction_modal, show_new_review, visual_state_badge,
    was_reviewed,
};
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
fn the_summary_tells_how_a_session_goes() {
    let status = CoachStatus {
        session_id: "c1".into(),
        intent: "Thesis Exposé".into(),
        workflow_tag: Some("writing".into()),
        started_at: 1000.0,
        planned_end_at: 2800.0,
        focus_secs: 900,
        drift_secs: 100,
        parked_count: 2,
        ..CoachStatus::default()
    };
    let summary = "#writing · 90% focused · 1 min distracted · 2 parked";
    assert_eq!(format_live_summary(&status), summary);
    assert_eq!(format_live_summary(&CoachStatus::default()), "100% focused");
}

/// What the coach says to someone who doesn't look at its page.
#[test]
fn events_become_news_in_the_words_of_the_coach() {
    let news = |kind: &str, body: &str| {
        News::of(&Event {
            kind: kind.into(),
            title: "You've drifted to reddit.com".into(),
            body: body.into(),
            ..Event::default()
        })
    };
    let drift = news("coach_ambient_drift", "Close it. Your goal: Thesis").unwrap();
    assert_eq!(drift.words.mood, CoachMood::Concerned);
    assert_eq!(drift.words.line, "You've drifted to reddit.com");
    assert_eq!(drift.words.tip.as_deref(), Some("Close it."));
    assert!(!drift.has_review);
    assert_eq!(news("coach_break", "").unwrap().words.tip, None);

    let end = news("coach_session_ended", "c1|Thesis").unwrap();
    assert_eq!(end.words.line, "That's it for “Thesis”.");
    assert!(end.has_review);
    assert_eq!(news("block_started", ""), None);
}

#[test]
fn the_row_on_the_focus_page_leads_to_the_coach() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let row = CoachRow::new(&ctx);
        row.update(None, 0.0);
        assert_eq!(row.title.label(), "Your focus coach");
        assert_eq!(row.owl.mood(), CoachMood::Happy);
        assert_accessible_label(&row.open, "Let's go: Coach");
        row.open.emit_clicked();
        assert_eq!(ctx.current_page(), "coach");

        let away = CoachStatus {
            intent: "Thesis".into(),
            active_classification: ContextClassification::Idle,
            ..CoachStatus::default()
        };
        row.update(Some(&away), 0.0);
        assert_eq!(row.title.label(), "Thesis");
        assert_eq!(row.owl.mood(), CoachMood::Asleep);
        assert!(row.line.label().starts_with("You're away."));
        assert_accessible_label(&row.open, "Show: Coach");
    });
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
        assert!(!was_reviewed("ended"));
        show_new_review(&ctx, &review);
        assert!(was_reviewed("ended"));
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
            tip: "What's the next small step?".into(),
            ..CoachIntervention::default()
        };
        show_friction_modal(&ctx, &question);
        let dialog = ctx.dialog();
        assert!(dialog.says("Does this belong to “Thesis”?"));
        assert!(dialog.says("What's the next small step?"));
        for answer in ["Park for later & close", "Allow 5 min", "Belongs to task"] {
            dialog.button(answer);
        }
        let only_the_title = "I noticed it by its title. Your answer only counts for this \
                              title, and nothing gets blocked.";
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

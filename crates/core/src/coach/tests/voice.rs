//! What the coach says and notes, and when it speaks up by itself.

use super::learning::Session;
use super::*;
use crate::coach::voice::{Distraction, distraction_tip};

const MINUTE: u32 = 60;

fn work() -> ContextSample {
    desktop_sample("winword", "Rust chapter - Word", 1)
}

fn reddit() -> ContextSample {
    browser_sample("reddit.com", "r/news", Some("https://reddit.com/r/news"), 7)
}

fn words(session: &mut Session) -> CoachWords {
    live_words(&session.engine.status(session.now, true), session.now)
}

fn line(session: &mut Session) -> String {
    words(session).line
}

/// The events since the last call, without those about distractions.
fn news(session: &mut Session) -> Vec<(&'static str, String)> {
    let effects = std::mem::take(&mut session.effects);
    let events = effects.into_iter().filter_map(|effect| match effect {
        CoachEffect::EmitEvent { kind, title, .. } => Some((kind, title)),
        _ => None,
    });
    events.collect()
}

fn moments(session: &mut Session) -> Vec<String> {
    let status = session.engine.status(session.now, true);
    status.moments.into_iter().map(|m| m.text).collect()
}

#[test]
fn the_coach_follows_a_session_from_start_to_question_and_back() {
    let mut session = Session::new(vec![]);
    session.stay(&work(), MINUTE);
    assert_eq!(line(&mut session), "Let's go. I'm with you.");
    session.stay(&work(), 11 * MINUTE);
    let going_well = words(&mut session);
    assert_eq!(
        going_well.line,
        "12 minutes without a distraction. Keep going."
    );
    assert_eq!(going_well.mood, CoachMood::Happy);

    session.stay(&reddit(), 20);
    assert_eq!(line(&mut session), "Just a quick look at reddit.com?");
    session.stay(&reddit(), 2 * MINUTE);
    let hint = words(&mut session);
    assert_eq!(hint.line, "You've been on reddit.com for 2 minutes.");
    assert_eq!(hint.mood, CoachMood::Concerned);
    assert_eq!(
        hint.tip.as_deref(),
        Some("What's the next small step? Do only that one.")
    );
    session.stay(&reddit(), 85);
    let question = words(&mut session);
    assert_eq!(question.mood, CoachMood::Asking);
    assert_eq!(
        question.line,
        "You spent 3 minutes on reddit.com. Does it belong to your goal?"
    );
    let status = session.engine.status(session.now, true);
    let open = status.pending_intervention.unwrap();
    assert_eq!(open.tip, "What's the next small step? Do only that one.");

    session.stay(&work(), MINUTE);
    assert_eq!(line(&mut session), "Good, you're back.");
    session.stay(&work(), 3 * MINUTE);
    assert_eq!(
        line(&mut session),
        "You're on it. I'll keep an eye on the rest."
    );
    assert_eq!(
        moments(&mut session),
        [
            "We got started",
            "You went to reddit.com",
            "I asked you about reddit.com",
            "Back to work after 3 min",
        ]
    );
    assert_eq!(news(&mut session).len(), 1);

    // It remembers that this isn't the first time.
    session.stay(&reddit(), 2 * MINUTE + 5);
    assert_eq!(
        words(&mut session).tip.as_deref(),
        Some("That's the second time. Park it, and it's there for you after the session.")
    );
}

#[test]
fn answers_are_noted_and_extra_time_is_counted_down() {
    let mut session = Session::new(vec![]);
    let ask = |session: &mut Session| {
        session.stay(&reddit(), 4 * MINUTE);
        let status = session.engine.status(session.now, true);
        status.pending_intervention.expect("a question").id
    };
    let answer = |session: &mut Session, id: &str, action| {
        let now = session.now;
        session.engine.handle_action(now, id, action).unwrap();
    };
    let id = ask(&mut session);
    answer(&mut session, &id, CoachActionKind::Snooze { minutes: 5 });
    session.stay(&reddit(), 1);
    assert_eq!(
        line(&mut session),
        "5 minutes of reddit.com, then back to work."
    );
    // The time is given, but it's no focus.
    session.stay(&reddit(), 3 * MINUTE);
    assert_eq!(
        line(&mut session),
        "2 minutes of reddit.com, then back to work."
    );
    assert_eq!(
        session.engine.status(session.now, true).focus_streak_secs,
        0
    );

    session.stay(&work(), 10 * MINUTE);
    let video = browser_sample("youtube.com", "Cats", None, 8);
    session.stay(&video, 4 * MINUTE);
    let status = session.engine.status(session.now, true);
    let id = status.pending_intervention.expect("a question").id;
    answer(
        &mut session,
        &id,
        CoachActionKind::ParkAndClose { note: None },
    );
    assert_eq!(
        moments(&mut session)[2..],
        [
            "I asked you about reddit.com",
            "5 min more for reddit.com",
            "Back to work after 4 min",
            "You went to youtube.com",
            "I asked you about youtube.com",
            "You parked youtube.com",
        ][..]
    );
}

#[test]
fn an_unanswered_question_ends_with_a_block_and_the_coach_says_so() {
    let mut session = Session::new(vec![]);
    session.stay(&work(), 15 * MINUTE);
    session.stay(&reddit(), 8 * MINUTE);
    let blocked = words(&mut session);
    assert_eq!(blocked.line, "reddit.com stays closed until we're done.");
    let log = moments(&mut session);
    assert!(log.contains(&"You didn't answer me".into()), "{log:?}");
    assert_eq!(log.last().unwrap(), "I blocked reddit.com for this session");
    let kinds: Vec<_> = news(&mut session).into_iter().map(|e| e.0).collect();
    assert_eq!(kinds, ["coach_ambient_drift", "coach_hard_block"]);
    // Back at work, the block is no topic any more.
    session.stay(&work(), 5 * MINUTE);
    assert_eq!(
        line(&mut session),
        "You're on it. I'll keep an eye on the rest."
    );
}

#[test]
fn the_coach_suggests_breaks_and_tells_when_time_is_almost_up() {
    let mut session = Session::new(vec![]);
    session.stay(&work(), 59 * MINUTE);
    assert_eq!(news(&mut session), []);
    session.stay(&work(), 2 * MINUTE);
    let break_hint = ("coach_break", "60 minutes without a break.".to_string());
    assert_eq!(news(&mut session), [break_hint]);
    assert_eq!(line(&mut session), "61 minutes without a break.");
    session.stay(&work(), 28 * MINUTE);
    assert_eq!(news(&mut session), []);
    session.stay(&work(), 2 * MINUTE);
    assert_eq!(news(&mut session).len(), 1);

    // A break of less than five minutes is none.
    session.now += f64::from(4 * MINUTE);
    session.stay(&work(), 1);
    assert_eq!(news(&mut session), []);
    session.now += f64::from(6 * MINUTE);
    session.stay(&work(), 2);
    let back = ("coach_welcome_back", "Welcome back.".to_string());
    assert_eq!(news(&mut session), [back]);
    let status = session.engine.status(session.now, true);
    assert_eq!(status.since_break_secs, 2);

    session.stay(&work(), 13 * MINUTE);
    assert_eq!(news(&mut session), []);
    session.stay(&work(), 2 * MINUTE);
    let end = ("coach_last_minutes", "Almost there: 5 minutes left.".into());
    assert_eq!(news(&mut session), [end]);
    session.stay(&work(), MINUTE);
    assert_eq!(line(&mut session), "Almost there: 3 minutes left.");
    assert_eq!(news(&mut session), []);
    assert_eq!(
        moments(&mut session),
        [
            "We got started",
            "25 min without a distraction",
            "50 min without a distraction",
            "1 h 15 min without a distraction",
            "You came back from a break",
            "1 h 40 min without a distraction",
        ]
    );
}

#[test]
fn nobody_is_there() {
    let mut session = Session::new(vec![]);
    session.stay(&work(), MINUTE);
    let now = session.now;
    session.engine.tick(now, 1.0, false, None);
    assert_eq!(words(&mut session).mood, CoachMood::Asleep);
}

#[test]
fn a_long_session_keeps_the_latest_moments() {
    let mut session = Session::new(vec![]);
    for _ in 0..20 {
        session.stay(&reddit(), 50);
        session.stay(&work(), 40);
    }
    let log = moments(&mut session);
    assert_eq!(log.len(), 30);
    assert_eq!(log.last().unwrap(), "Back to work after 50 s");
    assert_eq!(
        words(&mut session).tip.as_deref(),
        Some("It takes a few minutes to get into it again. Stay with it.")
    );
}

#[test]
fn the_tip_fits_the_distraction() {
    let working = Distraction {
        times: 1,
        active_secs: 20 * 60,
        since_break_secs: 20 * 60,
        left_secs: 25 * 60,
    };
    for (distraction, start) in [
        (working, "What's the next small step?"),
        (
            Distraction {
                active_secs: 200,
                ..working
            },
            "Getting started is the hardest part.",
        ),
        (
            Distraction {
                times: 2,
                active_secs: 200,
                ..working
            },
            "That's the second time.",
        ),
        (
            Distraction {
                times: 4,
                ..working
            },
            "That's 4 times now.",
        ),
        (
            Distraction {
                times: 4,
                left_secs: 7 * 60,
                ..working
            },
            "Only 7 minutes left.",
        ),
        (
            Distraction {
                times: 4,
                left_secs: 7 * 60,
                since_break_secs: 55 * 60,
                ..working
            },
            "You haven't had a break for 55 minutes.",
        ),
    ] {
        let tip = distraction_tip(distraction);
        assert!(tip.starts_with(start), "{tip}");
    }
}

#[test]
fn the_greeting_knows_the_time_of_day_and_the_user() {
    use crate::model::local_time;
    let start = 1_790_000_000.0;
    let hour = f64::from(local_time(start).unwrap().hour());
    let at = |h: f64| start + (h - hour) * 3600.0;
    let say = |now| greeting(None, None, now);
    assert!(say(at(8.0)).line.starts_with("Good morning!"));
    assert!(say(at(15.0)).line.starts_with("Hello!"));
    assert!(say(at(20.0)).line.starts_with("Good evening!"));
    // A different tip every day.
    assert_ne!(say(at(8.0)).tip, say(at(32.0)).tip);

    let known = CoachInsights {
        top_entries: vec![DriftEntryCount {
            target_key: "reddit.com".into(),
            count: 4,
            ..Default::default()
        }],
        ..CoachInsights::default()
    };
    let personal = greeting(Some(&known), None, at(8.0)).tip.unwrap();
    assert!(personal.starts_with("reddit.com is what usually"));

    let last = PostSessionReview {
        ended_at: at(8.0) - 60.0,
        ..PostSessionReview::default()
    };
    assert_eq!(
        greeting(Some(&known), Some(&last), at(8.0)).line,
        "What's next?"
    );
    assert_ne!(greeting(None, Some(&last), at(9.0)).line, "What's next?");
}

#[test]
fn the_review_is_honest_but_kind() {
    let review = |focus_min: u64, drift_min: u64| PostSessionReview {
        focus_secs: focus_min * 60,
        drift_secs: drift_min * 60,
        focus_ratio: focus_min as f64 / (focus_min + drift_min).max(1) as f64,
        ..PostSessionReview::default()
    };
    for (focus, drift, start, mood) in [
        (2, 1, "That was a short one.", CoachMood::Watching),
        (45, 0, "Well done! 45 min", CoachMood::Happy),
        (40, 8, "Good work. 40 min", CoachMood::Happy),
        (25, 20, "That was mixed, but 25 min", CoachMood::Watching),
        (10, 35, "That was a hard one.", CoachMood::Concerned),
    ] {
        let words = review_words(&review(focus, drift));
        assert!(words.line.starts_with(start), "{}", words.line);
        assert_eq!(words.mood, mood);
        assert!(words.tip.is_some());
    }
    let distracted = PostSessionReview {
        top_drift_triggers: vec![DriftTriggerSummary {
            target_key: "reddit.com".into(),
            drift_secs: 480,
            ..Default::default()
        }],
        ..review(40, 8)
    };
    assert_eq!(
        review_words(&distracted).tip.unwrap(),
        "reddit.com took 8 minutes. Next time, block it while you work."
    );
}

use super::*;
use crate::testing::stop_clock;

/// 2026-12-07 00:00 UTC.
const MIDNIGHT: f64 = 1_796_601_600.0;

/// A session of `minutes`, distracted after `drift_at` of them for 2 minutes.
fn session(tag: Option<&str>, hour: u32, minutes: u64, drift_at: Option<u64>) -> SessionRecord {
    let drift_secs = if drift_at.is_some() { 120 } else { 0 };
    SessionRecord {
        workflow_tag: tag.map(Into::into),
        started_at: MIDNIGHT + f64::from(hour) * 3600.0,
        focus_secs: minutes * 60 - drift_secs,
        drift_secs,
        first_drift_secs: drift_at.map(|minutes| minutes * 60),
    }
}

fn span(sessions: &[(u64, Option<u64>)]) -> Option<u64> {
    let sessions = sessions
        .iter()
        .map(|&(minutes, drift_at)| session(None, 9, minutes, drift_at));
    let insights = summarize(30, sessions.collect(), vec![]);
    assert!(insights.has_enough_sessions());
    insights.focus_span_secs.map(|secs| secs / 60)
}

fn entry(key: &str, count: u32) -> DriftEntryCount {
    DriftEntryCount {
        target_kind: TargetKind::Domain,
        target_key: key.into(),
        count,
    }
}

#[test]
fn the_focus_span_is_the_median_and_sessions_without_distraction_make_it_longer() {
    let distracted = |at: u64| (60, Some(at));
    let all = [10, 20, 30, 40, 50].map(distracted);
    assert_eq!(span(&all), Some(30));
    // Leaving out the two others would give 20 minutes, their ends 45.
    let some = [
        distracted(10),
        distracted(20),
        distracted(40),
        (45, None),
        (50, None),
    ];
    assert_eq!(span(&some), Some(40));
    // Short ones without distraction say little about long ones.
    let short = [
        distracted(30),
        distracted(35),
        distracted(40),
        (10, None),
        (12, None),
    ];
    assert_eq!(span(&short), Some(35));
    let mostly_focused = [
        distracted(10),
        distracted(20),
        (45, None),
        (45, None),
        (45, None),
    ];
    assert_eq!(span(&mostly_focused), None);
    // Exactly half of them.
    let half = [
        distracted(10),
        distracted(20),
        distracted(30),
        (45, None),
        (45, None),
        (45, None),
    ];
    assert_eq!(span(&half), Some(30));
}

#[test]
fn nothing_is_said_about_fewer_than_five_real_sessions() {
    let mut sessions = vec![session(Some("writing"), 9, 60, Some(20)); 4];
    // Stopped right away.
    sessions.extend(vec![session(Some("writing"), 9, 4, None); 10]);
    let few = summarize(30, sessions.clone(), vec![entry("reddit.com", 4)]);
    let expected = CoachInsights {
        days: 30,
        sessions: 4,
        ..CoachInsights::default()
    };
    assert_eq!(few, expected);
    assert_eq!(suggest_duration(&few, Some("writing"), 60), None);

    sessions.push(session(Some("writing"), 9, 5, None));
    let enough = summarize(30, sessions, vec![entry("reddit.com", 4)]);
    assert_eq!(enough.sessions, 5);
    assert_eq!(enough.focus_span_secs, Some(20 * 60));
}

#[test]
fn insights_are_split_by_tag_and_part_of_the_day() {
    stop_clock(MIDNIGHT);
    let mut sessions = vec![session(Some("coding"), 10, 60, Some(50)); 5];
    sessions.extend(vec![session(Some("writing"), 11, 60, Some(20)); 6]);
    sessions.extend(vec![session(Some("admin"), 14, 60, None); 2]);
    sessions.extend(vec![session(None, 23, 20, Some(5)); 2]);
    sessions.push(session(None, 4, 20, Some(5)));
    let entries =
        ["a", "b", "c", "d", "e", "f"].map(|key| entry(key, if key == "f" { 9 } else { 1 }));
    let insights = summarize(30, sessions, entries.into());

    let tags: Vec<_> = insights
        .tags
        .iter()
        .map(|tag| (tag.workflow_tag.as_str(), tag.sessions, tag.focus_span_secs))
        .collect();
    let expected = [("writing", 6, Some(1200)), ("coding", 5, Some(3000))];
    assert_eq!(tags, expected);
    let parts: Vec<_> = insights
        .day_parts
        .iter()
        .map(|part| {
            let percent = (part.focus_ratio * 100.0).round();
            (part.part, part.sessions, percent)
        })
        .collect();
    // Two sessions in the afternoon are too few.
    let expected = [
        (DayPart::Morning, 5, 97.0),
        (DayPart::Midday, 6, 97.0),
        (DayPart::Evening, 3, 90.0),
    ];
    assert_eq!(parts, expected);
    let top: Vec<_> = insights
        .top_entries
        .iter()
        .map(|entry| entry.target_key.as_str())
        .collect();
    assert_eq!(top, ["f", "a", "b", "c", "d"]);
}

#[test]
fn a_shorter_session_is_suggested_only_if_the_focus_usually_ends_before() {
    let insights = CoachInsights {
        sessions: 12,
        focus_span_secs: Some(28 * 60),
        tags: vec![
            TagFocusSpan {
                workflow_tag: "writing".into(),
                sessions: 6,
                focus_span_secs: Some(41 * 60),
            },
            TagFocusSpan {
                workflow_tag: "admin".into(),
                sessions: 6,
                focus_span_secs: None,
            },
        ],
        ..CoachInsights::default()
    };
    let suggest = |tag, minutes| {
        suggest_duration(&insights, tag, minutes)
            .map(|suggestion| (suggestion.minutes, suggestion.workflow_tag))
    };
    let writing = Some((40, Some("writing".into())));
    assert_eq!(suggest(Some(" Writing "), 60), writing);
    assert_eq!(suggest(Some("Writing"), 45), writing);
    assert_eq!(suggest(Some("Writing"), 40), None);
    // Too few sessions with this tag, or none at all.
    assert_eq!(suggest(Some("Coding"), 45), Some((30, None)));
    assert_eq!(suggest(None, 45), Some((30, None)));
    // Usually no distraction.
    assert_eq!(suggest(Some("Admin"), 240), None);

    let early = CoachInsights {
        focus_span_secs: Some(6 * 60),
        ..CoachInsights::default()
    };
    assert_eq!(suggest_duration(&early, None, 45), None);
}

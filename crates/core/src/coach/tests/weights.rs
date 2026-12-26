use super::*;
use Feedback::{BelongsToTask, HardBlocked, Parked, Snoozed};

const DAY: f64 = 86_400.0;
const NOW: f64 = 1_790_000_000.0;

fn row(tag: &str, answers: &[Feedback]) -> ContextWeight {
    let mut row = ContextWeight::new(tag, TargetKind::Domain, "reddit.com");
    for &answer in answers {
        row.record(answer, NOW);
    }
    row
}

fn pinned(tag: &str, pin: RulePin) -> ContextWeight {
    ContextWeight {
        pin: Some(pin),
        ..row(tag, &[])
    }
}

fn lookup(tag: Option<&str>, rows: Vec<ContextWeight>) -> Learned {
    LearnedRules::new(tag, rows).lookup(TargetKind::Domain, "reddit.com", NOW)
}

#[track_caller]
fn assert_near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 0.005, "{actual} != {expected}");
}

#[test]
fn answers_move_the_weight_and_the_time_until_the_hint_and_the_question() {
    for (answers, days, weight, hint_minutes, question_minutes) in [
        (&[][..], 0.0, 0.0, 2.0, 3.5),
        (&[BelongsToTask], 0.0, 0.33, 3.33, 5.83),
        (&[BelongsToTask; 3], 0.0, 0.6, 4.4, 7.7),
        (&[BelongsToTask; 3], 90.0, 0.27, 3.09, 5.41),
        (&[Parked; 3], 0.0, -0.6, 1.4, 2.45),
        (&[Snoozed], 0.0, -0.11, 1.89, 3.31),
        (&[HardBlocked], 0.0, -0.2, 1.8, 3.15),
        (&[BelongsToTask, Parked], 0.0, 0.0, 2.0, 3.5),
    ] {
        let actual = row("writing", answers).weight(NOW + days * DAY);
        assert_near(actual, weight);
        let config = CoachConfig::default();
        let minutes = |secs: f64| secs * patience(actual) / 60.0;
        assert_near(minutes(config.stage1_drift_seconds), hint_minutes);
        assert_near(minutes(config.stage2_drift_seconds), question_minutes);
    }
}

#[test]
fn a_new_answer_counts_twice_as_much_as_one_from_45_days_ago() {
    let mut row = row("writing", &[BelongsToTask]);
    row.record(Parked, NOW + 45.0 * DAY);
    assert_near(row.signal, -0.5);
    assert_near(row.evidence, 1.5);
    assert_eq!((row.belongs_count, row.park_count), (1, 1));
    assert_eq!(row.updated_at, NOW + 45.0 * DAY);

    // A clock that was set back doesn't make old answers stronger.
    assert_near(row.weight(NOW), -0.5 / 3.5);
}

#[test]
fn a_rule_says_what_it_does_and_why() {
    let describe = |row: ContextWeight| row.describe(NOW);
    assert_eq!(
        describe(row("writing", &[BelongsToTask, BelongsToTask, Parked])),
        "Asks later (2× belongs to task, 1× parked)"
    );
    assert_eq!(
        describe(row("writing", &[Snoozed, HardBlocked])),
        "Asks sooner (1× more time, 1× blocked)"
    );
    assert_eq!(
        describe(row("writing", &[BelongsToTask, Parked])),
        "Asks as usual (1× belongs to task, 1× parked)"
    );
    assert_eq!(
        describe(pinned("writing", RulePin::Allow)),
        "Always allowed"
    );
    let checked = ContextWeight {
        pin: Some(RulePin::Deny),
        ..row("writing", &[BelongsToTask])
    };
    assert_eq!(describe(checked), "Always checked (1× belongs to task)");
}

#[test]
fn any_number_of_answers_keeps_the_weight_between_minus_one_and_one() {
    for (answer, limit) in [(BelongsToTask, 1.0), (Parked, -1.0)] {
        let weight = row("writing", &[answer; 1000]).weight(NOW);
        assert!(weight.abs() < 1.0);
        assert_near(weight, limit);
    }
}

#[test]
fn recorded_interventions_are_read_as_answers() {
    for (stage, action, feedback) in [
        (2, Some("belongs_to_task"), Some(BelongsToTask)),
        (2, Some("park_and_close"), Some(Parked)),
        (2, Some("snooze_5m"), Some(Snoozed)),
        (3, None, Some(HardBlocked)),
        (2, Some("dismissed"), None),
        (2, Some("ignored"), None),
        (2, None, None),
        (1, None, None),
    ] {
        let read = Feedback::from_intervention(stage, action);
        assert_eq!(read, feedback, "{stage} {action:?}");
    }
    for action in [
        CoachActionKind::BelongsToTask,
        CoachActionKind::ParkAndClose { note: None },
        CoachActionKind::Snooze { minutes: 5 },
    ] {
        assert!(Feedback::from_intervention(2, Some(action.db_label())).is_some());
    }
}

#[test]
fn a_tag_uses_its_own_answers_or_what_at_least_two_others_agree_on() {
    let parked = |tag| row(tag, &[Parked; 3]);
    let belongs = |tag| row(tag, &[BelongsToTask; 3]);

    let own = lookup(Some("writing"), vec![belongs("writing"), parked("coding")]);
    assert_near(own.weight, 0.6);
    let single = lookup(Some("writing"), vec![parked("coding")]);
    assert_near(single.weight, 0.0);
    // Together -6 / (6 + 2), and half of that.
    let agreed = lookup(Some("writing"), vec![parked("coding"), parked("admin")]);
    assert_near(agreed.weight, -0.375);
    let untagged = lookup(Some("writing"), vec![parked("coding"), parked(ANY_TAG)]);
    assert_near(untagged.weight, -0.375);
    let divided = lookup(Some("writing"), vec![parked("coding"), belongs("admin")]);
    assert_near(divided.weight, 0.0);
    let without_tag = lookup(None, vec![belongs(ANY_TAG)]);
    assert_near(without_tag.weight, 0.6);
}

#[test]
fn a_pin_applies_to_its_tag_and_one_without_a_tag_to_all_others() {
    use RulePin::{Allow, Deny};
    let pin = |tag, rows| lookup(tag, rows).pin;
    assert_eq!(
        pin(Some("writing"), vec![pinned("writing", Deny)]),
        Some(Deny)
    );
    assert_eq!(pin(Some("writing"), vec![pinned("coding", Deny)]), None);
    assert_eq!(pin(None, vec![pinned("coding", Deny)]), None);
    let both = || vec![pinned(ANY_TAG, Allow), pinned("writing", Deny)];
    assert_eq!(pin(Some("writing"), both()), Some(Deny));
    assert_eq!(pin(Some("coding"), both()), Some(Allow));
    assert_eq!(pin(None, both()), Some(Allow));
    // Answers for a tag don't replace a pin for all of them.
    let answered = vec![row("writing", &[Parked]), pinned(ANY_TAG, Allow)];
    assert_eq!(pin(Some("writing"), answered), Some(Allow));
    // And a pin isn't an answer.
    let own = vec![
        pinned("writing", Deny),
        row("coding", &[BelongsToTask; 3]),
        row("admin", &[BelongsToTask; 3]),
    ];
    assert_near(lookup(Some("writing"), own).weight, 0.375);
}

#[test]
fn an_answer_counts_at_once_and_is_handed_on_for_the_tag_of_the_session() {
    let mut rules = LearnedRules::new(Some("writing"), vec![row("writing", &[Parked])]);
    let log = rules.record(TargetKind::Domain, "reddit.com", Parked, NOW);
    assert_eq!(log.workflow_tag, "writing");
    let learned = rules.lookup(TargetKind::Domain, "reddit.com", NOW);
    assert_near(learned.weight, -0.5);

    let mut rules = LearnedRules::new(None, vec![]);
    let log = rules.record(TargetKind::App, "steam", BelongsToTask, NOW);
    assert_eq!((log.workflow_tag.as_str(), log.at), (ANY_TAG, NOW));
    let learned = rules.lookup(TargetKind::App, "steam", NOW);
    assert_near(learned.weight, 1.0 / 3.0);
    // The website of the same name is something else.
    let site = rules.lookup(TargetKind::Domain, "steam", NOW);
    assert_eq!(site, Learned::default());
}

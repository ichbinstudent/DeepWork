//! What was learned, at work in the scorer and in a session.

use super::*;
use ContextClassification::{Drift, Neutral, OnTask};

const START: f64 = 1_790_000_000.0;

pub(super) fn answered(key: &str, feedback: Feedback, times: usize) -> ContextWeight {
    let mut row = ContextWeight::new("writing", TargetKind::Domain, key);
    for _ in 0..times {
        row.record(feedback, START);
    }
    row
}

pub(super) fn pinned(kind: TargetKind, key: &str, pin: RulePin) -> ContextWeight {
    ContextWeight {
        pin: Some(pin),
        ..ContextWeight::new("writing", kind, key)
    }
}

fn engine(rows: Vec<ContextWeight>) -> CoachEngine {
    let mut engine = CoachEngine::new(
        "s".into(),
        setup("Rust chapter", Some("writing")),
        START,
        START + 7200.0,
        CoachConfig::default(),
    );
    engine.set_learned(rows);
    engine
}

/// Runs a session second by second.
pub(super) struct Session {
    pub(super) engine: CoachEngine,
    pub(super) now: f64,
    pub(super) effects: Vec<CoachEffect>,
}

impl Session {
    pub(super) fn new(rows: Vec<ContextWeight>) -> Self {
        Self {
            engine: engine(rows),
            now: START,
            effects: Vec::new(),
        }
    }

    pub(super) fn stay(&mut self, sample: &ContextSample, secs: u32) {
        for _ in 0..secs {
            let effects = self.engine.tick(self.now, 1.0, true, Some(sample));
            self.effects.extend(effects);
            self.now += 1.0;
        }
    }

    /// The seconds on a distraction until the hint and the question.
    fn reaction(&mut self, sample: &ContextSample) -> [u32; 2] {
        let mut hint = None;
        for second in 1..1000 {
            self.stay(sample, 1);
            let status = self.engine.status(self.now, true);
            assert!(status.hard_blocked_domains.is_empty());
            if status.visual_state == CoachVisualState::AmbientDrift {
                hint.get_or_insert(second);
            }
            if status.pending_intervention.is_some() {
                return [hint.expect("a hint before the question"), second];
            }
        }
        panic!("no question");
    }

    fn away(&mut self, secs: u32) {
        for _ in 0..secs {
            self.engine.tick(self.now, 1.0, false, None);
            self.now += 1.0;
        }
    }

    pub(super) fn answer(&mut self, action: CoachActionKind) {
        let status = self.engine.status(self.now, true);
        let id = status.pending_intervention.expect("a question").id;
        let effects = self.engine.handle_action(self.now, &id, action).unwrap();
        self.effects.extend(effects);
    }

    fn entries(&self) -> Vec<(&str, f64, u64)> {
        let entries = self.effects.iter().filter_map(|effect| match effect {
            CoachEffect::LogDriftEntry(entry) => Some((
                entry.target_key.as_str(),
                entry.started_at - START,
                entry.after_active_secs,
            )),
            _ => None,
        });
        entries.collect()
    }

    pub(super) fn feedback(&self) -> Vec<(&str, Feedback)> {
        let logs = self.effects.iter().filter_map(|effect| match effect {
            CoachEffect::RecordFeedback(log) => {
                assert_eq!(log.workflow_tag, "writing");
                Some((log.target_key.as_str(), log.feedback))
            }
            _ => None,
        });
        logs.collect()
    }

    pub(super) fn markable(&mut self) -> Option<String> {
        let status = self.engine.status(self.now, true);
        status.markable_target.map(|target| target.key)
    }
}

fn reddit() -> ContextSample {
    browser_sample("reddit.com", "Front page", None, 1)
}

fn youtube() -> ContextSample {
    browser_sample("youtube.com", "Funny cats", None, 2)
}

pub(super) fn editor() -> ContextSample {
    desktop_sample("obsidian.exe", "Chapter 2", 3)
}

#[test]
fn the_choice_of_the_session_and_system_apps_come_before_a_pin_and_it_before_the_rules() {
    use RulePin::{Allow, Deny};
    let mut scorer = RuleDriftScorer::new("Rust chapter", Some("writing"));
    scorer.learned = LearnedRules::new(
        Some("writing"),
        vec![
            pinned(TargetKind::Domain, "reddit.com", Allow),
            pinned(TargetKind::Domain, "cooking.example", Deny),
            pinned(TargetKind::App, "explorer", Deny),
            pinned(TargetKind::Domain, "localhost", Deny),
        ],
    );
    let mut allowed = HashSet::new();
    let site = |domain: &str, title: &str| browser_sample(domain, title, None, 1);
    let kinds = |sample: &ContextSample, allowed: &HashSet<_>| {
        let scored = scorer.score(sample, allowed, START);
        (scored.classification, scored.scorer_kind, scored.patience)
    };

    let cooking = site("cooking.example", "Rust chapter ideas");
    assert_eq!(
        kinds(&reddit(), &allowed),
        (OnTask, ScorerKind::Learned, 1.0)
    );
    assert_eq!(kinds(&cooking, &allowed), (Drift, ScorerKind::Learned, 0.5));
    allowed.insert((TargetKind::Domain, "cooking.example".into()));
    assert_eq!(
        kinds(&cooking, &allowed),
        (OnTask, ScorerKind::SessionOverride, 1.0)
    );
    let explorer = desktop_sample("explorer.exe", "Downloads", 1);
    assert_eq!(
        kinds(&explorer, &allowed),
        (Neutral, ScorerKind::Rules, 1.0)
    );
    let local = site("localhost", "Preview");
    assert_eq!(kinds(&local, &allowed), (OnTask, ScorerKind::Rules, 1.0));
}

#[test]
fn answers_change_the_patience_and_teach_unknown_sites_but_silence_nothing() {
    use Feedback::{BelongsToTask, Parked};
    let score = |rows, sample: &ContextSample| {
        let mut scorer = RuleDriftScorer::new("Rust chapter", Some("writing"));
        scorer.learned = LearnedRules::new(Some("writing"), rows);
        let scored = scorer.score(sample, &HashSet::new(), START);
        let patience = (scored.patience * 100.0).round() / 100.0;
        (scored.classification, scored.scorer_kind, patience)
    };
    let (rules, learned) = (ScorerKind::Rules, ScorerKind::Learned);
    let cooking = browser_sample("cooking.example", "Ten recipes", None, 1);
    let on_topic = browser_sample("reddit.com", "Rust 2.0 released", None, 1);

    assert_eq!(score(vec![], &reddit()), (Drift, rules, 1.0));
    let often = vec![answered("reddit.com", BelongsToTask, 100)];
    assert_eq!(score(often, &reddit()), (Drift, learned, 2.96));
    let parked = |key, times| vec![answered(key, Parked, times)];
    assert_eq!(
        score(parked("reddit.com", 3), &reddit()),
        (Drift, learned, 0.7)
    );
    // The goal says more than earlier sessions.
    assert_eq!(
        score(parked("reddit.com", 3), &on_topic),
        (OnTask, rules, 1.0)
    );

    // Only matters if the meaning of its title makes it a distraction.
    assert_eq!(
        score(parked("cooking.example", 1), &cooking),
        (Neutral, rules, 0.83)
    );
    assert_eq!(
        score(parked("cooking.example", 2), &cooking),
        (Drift, learned, 0.75)
    );
    // A site of the tag stays one.
    let docs = browser_sample("docs.google.com", "Untitled", None, 1);
    assert_eq!(
        score(parked("docs.google.com", 9), &docs),
        (OnTask, rules, 1.0)
    );
}

#[test]
fn what_was_learned_moves_the_hint_and_the_question_but_never_blocks() {
    use Feedback::{BelongsToTask, Parked};
    let deny = pinned(TargetKind::Domain, "reddit.com", RulePin::Deny);
    for (rows, reaction) in [
        (vec![], [120, 210]),
        (vec![answered("reddit.com", BelongsToTask, 3)], [264, 462]),
        // 84 and 147, but answers fade.
        (vec![answered("reddit.com", Parked, 3)], [85, 148]),
        (vec![deny], [60, 105]),
    ] {
        assert_eq!(Session::new(rows).reaction(&reddit()), reaction);
    }
}

#[test]
fn the_strictness_moves_the_hint_and_the_question_too() {
    use CoachStrictness::{Lenient, Normal, Strict};
    let deny = || vec![pinned(TargetKind::Domain, "reddit.com", RulePin::Deny)];
    for (strictness, usual, always_checked) in [
        (Lenient, [240, 420], [120, 210]),
        (Normal, [120, 210], [60, 105]),
        // A glance of 45 seconds stays one.
        (Strict, [60, 105], [45, 53]),
    ] {
        let expected = usual.map(f64::from);
        assert_eq!(CoachConfig::default().reaction_secs(strictness), expected);
        for (rows, reaction) in [(vec![], usual), (deny(), always_checked)] {
            let mut session = Session::new(rows);
            session.engine.set_strictness(strictness);
            assert_eq!(session.reaction(&reddit()), reaction, "{strictness:?}");
        }
    }

    // It counts at once, also for a distraction that has begun.
    let mut session = Session::new(vec![]);
    session.stay(&reddit(), 110);
    session.engine.set_strictness(Strict);
    session.stay(&reddit(), 1);
    let status = session.engine.status(session.now, true);
    assert!(status.pending_intervention.is_some());
}

#[test]
fn every_answer_and_every_block_is_learned_from() {
    use Feedback::{BelongsToTask, HardBlocked, Parked, Snoozed};
    let mut session = Session::new(vec![]);
    session.stay(&reddit(), 215);
    session.answer(CoachActionKind::ParkAndClose { note: None });
    assert_eq!(session.feedback(), [("reddit.com", Parked)]);
    // It counts from now on: 210 s * (1 - 0.33 / 2).
    session.stay(&reddit(), 174);
    let status = session.engine.status(session.now, true);
    assert!(status.pending_intervention.is_none());
    session.stay(&reddit(), 2);
    session.answer(CoachActionKind::Snooze { minutes: 1 });
    session.stay(&reddit(), 90);
    assert!(session.engine.hard_blocked_domains().contains("reddit.com"));

    session.stay(&youtube(), 215);
    session.answer(CoachActionKind::Dismiss);
    session.stay(&editor(), 60);
    session.stay(&youtube(), 215);
    session.answer(CoachActionKind::BelongsToTask);
    assert_eq!(
        session.feedback(),
        [
            ("reddit.com", Parked),
            ("reddit.com", Snoozed),
            ("reddit.com", HardBlocked),
            ("youtube.com", BelongsToTask),
        ]
    );
}

#[test]
fn a_page_that_belongs_to_the_goal_doesnt_count_as_ignoring_the_question() {
    let mut on_topic = Session::new(vec![]);
    on_topic.stay(&reddit(), 215);
    let thread = browser_sample("reddit.com", "Rust chapter feedback", None, 1);
    on_topic.stay(&thread, 9);
    assert!(
        on_topic
            .engine
            .status(0.0, true)
            .pending_intervention
            .is_some()
    );
    on_topic.stay(&thread, 1);
    assert!(
        on_topic
            .engine
            .status(0.0, true)
            .pending_intervention
            .is_none()
    );

    let mut allowed = Session::new(vec![]);
    allowed.stay(&reddit(), 215);
    let allow = pinned(TargetKind::Domain, "reddit.com", RulePin::Allow);
    allowed.engine.set_learned(vec![allow]);
    allowed.stay(&reddit(), 300);
    let status = allowed.engine.status(allowed.now, true);
    assert_eq!(status.visual_state, CoachVisualState::Focused);
    assert!(status.hard_blocked_domains.is_empty());
}

#[test]
fn a_distraction_starts_with_its_first_site_and_counts_from_45_seconds_in_total() {
    let mut session = Session::new(vec![]);
    session.stay(&editor(), 600);
    // A glance.
    session.stay(&reddit(), 40);
    session.stay(&editor(), 30);
    assert_eq!(session.entries(), []);
    // Away from the computer, which isn't focus.
    session.away(300);
    session.stay(&editor(), 20);
    // Not long on any of them.
    session.stay(&youtube(), 25);
    session.stay(&editor(), 10);
    session.stay(&reddit(), 19);
    assert_eq!(session.entries(), []);
    session.stay(&reddit(), 1);
    assert_eq!(session.entries(), [("youtube.com", 990.0, 690)]);

    // It goes on until there is work again.
    session.stay(&editor(), 29);
    session.stay(&youtube(), 100);
    assert_eq!(session.entries().len(), 1);
    session.stay(&editor(), 30);
    session.stay(&reddit(), 45);
    assert_eq!(session.entries()[1..], [("reddit.com", 1204.0, 904)]);
}

#[test]
fn the_last_used_target_can_be_marked_while_deepwork_is_in_front() {
    let mut session = Session::new(vec![]);
    let deepwork = desktop_sample("deepwork.exe", "DeepWork", 1);
    let cooking = browser_sample("cooking.example", "Ten recipes", None, 1);
    session.stay(&deepwork, 1);
    assert_eq!(session.markable(), None);
    session.stay(&cooking, 5);
    session.stay(&deepwork, 5);
    assert_eq!(session.markable().as_deref(), Some("cooking.example"));
    // Already a distraction, or a browser that doesn't report its page.
    for other in [reddit(), desktop_sample("firefox", "Mozilla Firefox", 1)] {
        session.stay(&cooking, 1);
        session.stay(&other, 1);
        session.stay(&deepwork, 1);
        assert_eq!(session.markable(), None);
    }

    // Marking it also takes back "Belongs to task".
    session.stay(&reddit(), 215);
    session.answer(CoachActionKind::BelongsToTask);
    session.stay(&reddit(), 1);
    assert_eq!(session.markable().as_deref(), Some("reddit.com"));
    let deny = pinned(TargetKind::Domain, "reddit.com", RulePin::Deny);
    session.engine.set_learned(vec![deny]);
    session.engine.disallow(&CoachTarget {
        kind: TargetKind::Domain,
        key: "reddit.com".into(),
    });
    assert_eq!(session.markable(), None);
    session.stay(&reddit(), 1);
    let status = session.engine.status(session.now, true);
    assert_eq!(status.active_classification, Drift);
}

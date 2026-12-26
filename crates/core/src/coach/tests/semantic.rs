//! What titles mean, in the scorer and in a session. No model runs here: the
//! vectors are made up.

use std::collections::HashMap;

use super::learning::{Session, answered, editor, pinned};
use super::*;
use ContextClassification::{Drift, Neutral, OnTask};

/// Places titles by hand: along the goal, a distraction, and a title that says nothing.
struct Vectors(HashMap<&'static str, [f32; 3]>);

impl SemanticScorer for Vectors {
    fn meaning(&mut self, title: &str) -> Option<TitleMeaning> {
        let vector = self.0.get(title)?;
        let [goal, distraction, nothing] =
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|axis| axis.to_vec());
        Some(TitleMeaning::compare(
            vector,
            &goal,
            &[nothing.clone(), distraction],
            &[nothing],
        ))
    }
}

fn site(domain: &str, title: &str) -> ContextSample {
    browser_sample(domain, title, None, 1)
}

fn rated(title: &str, [goal, distraction, nothing]: [f32; 3]) -> RatedTitle {
    RatedTitle {
        title: title.into(),
        meaning: TitleMeaning {
            goal,
            distraction,
            nothing,
        },
    }
}

const OFF_TOPIC: [f32; 3] = [0.05, 0.5, 0.3];
const RELATED: [f32; 3] = [0.5, 0.4, 0.3];

#[test]
fn a_title_is_compared_with_the_closest_topic() {
    let axis = |at: usize| {
        let mut vector = vec![0.0; 3];
        vector[at] = 1.0;
        vector
    };
    let title = [0.6, 0.8, 0.0];
    let topics = [axis(2), axis(1), axis(0)];
    let meaning = TitleMeaning::compare(&title, &axis(0), &topics, &topics[..1]);
    assert_eq!(rated("", [0.6, 0.8, 0.0]).meaning, meaning);
}

#[test]
fn names_of_sites_and_apps_are_not_what_a_title_is_about() {
    use TargetKind::{App, Domain};
    for (kind, key, title, topic) in [
        (
            Domain,
            "youtube.com",
            "(3) Borrow checker - YouTube",
            "Borrow checker",
        ),
        (Domain, "youtube.com", "(99+) YouTube", ""),
        (
            Domain,
            "stackoverflow.com",
            "rust - How to parse? - Stack Overflow",
            "rust - How to parse?",
        ),
        (Domain, "google.com", "zitieren - Google Suche", "zitieren"),
        (
            Domain,
            "scholar.google.com",
            "Zitate – Google Scholar",
            "Zitate",
        ),
        (
            Domain,
            "en.wikipedia.org",
            "Great white shark - Wikipedia",
            "Great white shark",
        ),
        (
            Domain,
            "github.com",
            "GitHub - rust-lang/rust: The language",
            "rust-lang/rust: The language",
        ),
        (Domain, "github.com", "GitHub", ""),
        // Not the name, but a sentence with it.
        (
            Domain,
            "github.com",
            "News - Why we are leaving GitHub for good",
            "News - Why we are leaving GitHub for good",
        ),
        (
            Domain,
            "heise.de",
            "(Un)sicher im Netz | heise online",
            "(Un)sicher im Netz",
        ),
        (Domain, "heise.de", "Heise.de", ""),
        (Domain, "example.org", "404", ""),
        (App, "winword", "Exposé.docx - Word", "Exposé.docx"),
        (
            App,
            "code",
            "main.rs - deepwork - Visual Studio Code",
            "main.rs - deepwork",
        ),
        (
            App,
            "obsidian",
            "Kapitel 2 - Vault - Obsidian v1.5.3",
            "Kapitel 2 - Vault",
        ),
        // Without the extension, the name of the website is unknown.
        (
            App,
            "chrome",
            "Ten recipes - Cooking - Google Chrome",
            "Ten recipes",
        ),
        (
            App,
            "firefox",
            "Ten recipes — Mozilla Firefox",
            "Ten recipes",
        ),
        (
            App,
            "msedge",
            "Neuer Tab - Microsoft\u{200b} Edge",
            "Neuer Tab",
        ),
        (App, "slack", "", ""),
    ] {
        let topic = Some(topic.to_string()).filter(|topic| !topic.is_empty());
        assert_eq!(title_topic(title, kind, key), topic, "{key}: {title}");
    }
}

#[test]
fn only_a_title_about_a_distraction_makes_a_neutral_site_one() {
    let scorer = RuleDriftScorer::new("Rust chapter", Some("writing"));
    let mut vectors = Vectors(HashMap::from([
        ("Ten recipes", [0.05, 0.5, 0.3]),
        ("Ownership", [0.5, 0.6, 0.3]),
        // Neither says it's a distraction: far from the goal, but from all else, too,
        // closer to a title that says nothing, or somewhat related.
        ("Untitled", [0.1, 0.5, 0.9]),
        ("Lorem ipsum", [0.02, 0.01, 0.0]),
        ("Compilers", [0.2, 0.5, 0.3]),
    ]));
    let mut verdict = |sample: &ContextSample, topic: &str, strictness| {
        let mut scored = scorer.score(sample, &HashSet::new(), 0.0);
        let known = scored.consider_meaning(topic, &mut vectors, strictness);
        assert_eq!(known, topic != "Unknown", "{topic}");
        (scored.classification, scored.scorer_kind)
    };
    let (rules, meaning) = (ScorerKind::Rules, ScorerKind::Embedding);
    let stories = site("stories.example", "…");
    for (topic, by_strictness) in [
        ("Ten recipes", [(Drift, meaning); 3]),
        ("Ownership", [(OnTask, meaning); 3]),
        ("Untitled", [(Neutral, rules); 3]),
        ("Lorem ipsum", [(Neutral, rules); 3]),
        (
            "Compilers",
            [(OnTask, meaning), (Neutral, rules), (Drift, meaning)],
        ),
        // Without a rating, the rules decide.
        ("Unknown", [(Neutral, rules); 3]),
    ] {
        let verdicts = CoachStrictness::ALL.map(|strictness| verdict(&stories, topic, strictness));
        assert_eq!(verdicts, by_strictness, "{topic}");
    }

    let normal = CoachStrictness::Normal;
    let youtube = site("youtube.com", "…");
    assert_eq!(verdict(&youtube, "Unknown", normal), (Drift, rules));
    assert_eq!(verdict(&youtube, "Ownership", normal), (OnTask, meaning));
    // It isn't only noticed by its meaning, so that it can still be blocked.
    assert_eq!(verdict(&youtube, "Ten recipes", normal), (Drift, rules));
    // A site of the tag, and one with a word of the goal.
    let docs = site("docs.google.com", "…");
    assert_eq!(verdict(&docs, "Ten recipes", normal), (OnTask, rules));
    let chapter = site("stories.example", "Rust news");
    assert_eq!(verdict(&chapter, "Ten recipes", normal), (OnTask, rules));
}

#[test]
fn what_a_title_means_never_overrules_the_user_or_what_the_target_is() {
    let mut scorer = RuleDriftScorer::new("Rust chapter", Some("writing"));
    scorer.learned = LearnedRules::new(
        Some("writing"),
        vec![
            pinned(TargetKind::Domain, "video.example", RulePin::Deny),
            pinned(TargetKind::Domain, "cooking.example", RulePin::Allow),
            answered("forum.example", Feedback::Parked, 4),
        ],
    );
    let allowed = HashSet::from([(TargetKind::Domain, "allowed.example".to_string())]);
    let verdict = |sample: &ContextSample, vector| {
        let mut titles = RatedTitles::default();
        titles.insert(rated("title", vector));
        let mut scored = scorer.score(sample, &allowed, 1_790_000_000.0);
        scored.consider_meaning("title", &mut titles, CoachStrictness::Normal);
        scored.classification
    };
    for (sample, vector, expected) in [
        (site("video.example", "Rust talk"), RELATED, Drift),
        (site("cooking.example", "Ten recipes"), OFF_TOPIC, OnTask),
        (site("allowed.example", "Ten recipes"), OFF_TOPIC, OnTask),
        (
            desktop_sample("explorer.exe", "Recipes", 1),
            OFF_TOPIC,
            Neutral,
        ),
        (site("localhost", "Recipes"), OFF_TOPIC, OnTask),
        // Learned from answers about other titles there.
        (site("forum.example", "Ten recipes"), OFF_TOPIC, Drift),
        (site("forum.example", "Ownership"), RELATED, OnTask),
    ] {
        assert_eq!(verdict(&sample, vector), expected, "{sample:?}");
    }
}

#[test]
fn a_meeting_is_neutral_but_chatting_is_not() {
    let scorer = RuleDriftScorer::new("Rust chapter", Some("writing"));
    let verdict = |sample: &ContextSample| {
        let scored = scorer.score(sample, &HashSet::new(), 0.0);
        (scored.classification, scored.is_final)
    };
    for title in [
        "Besprechung mit Alex | Microsoft Teams",
        "Weekly Meeting | Microsoft Teams",
        "Anruf | Microsoft Teams",
        "Call with Kim | Microsoft Teams",
    ] {
        let teams = desktop_sample("teams.exe", title, 1);
        assert_eq!(verdict(&teams), (Neutral, true), "{title}");
        let teams = site("teams.microsoft.com", title);
        assert_eq!(verdict(&teams), (Neutral, true), "{title}");
    }
    let chat = desktop_sample("teams.exe", "Chat | Alex | Microsoft Teams", 1);
    assert_eq!(verdict(&chat), (Drift, false));
    // The word alone doesn't make a video a meeting.
    let video = site("youtube.com", "The worst meeting ever");
    assert_eq!(verdict(&video), (Drift, false));
}

#[test]
fn the_titles_not_seen_for_the_longest_time_are_forgotten() {
    let mut titles = RatedTitles::default();
    let meaning = |goal: usize| [goal as f32, 0.0, 0.0];
    for at in 0..256 {
        titles.insert(rated(&at.to_string(), meaning(at)));
    }
    assert_eq!(titles.meaning("0").unwrap().goal, 0.0);
    titles.insert(rated("1", meaning(1000)));
    titles.insert(rated("new", meaning(7)));
    let known = |titles: &mut RatedTitles, title| titles.meaning(title).map(|m| m.goal);
    assert_eq!(known(&mut titles, "2"), None);
    assert_eq!(known(&mut titles, "0"), Some(0.0));
    assert_eq!(known(&mut titles, "1"), Some(1000.0));
    assert_eq!(known(&mut titles, "3"), Some(3.0));
    assert_eq!(known(&mut titles, "new"), Some(7.0));
}

fn recipes() -> ContextSample {
    site("stories.example", "Ten recipes | Stories.example")
}

/// A session in which the program with the model rates each title once.
fn with_model() -> Session {
    let mut session = Session::new(vec![]);
    session
        .engine
        .rate_title(Some(rated("Ten recipes", OFF_TOPIC)));
    session
        .engine
        .rate_title(Some(rated("More recipes", OFF_TOPIC)));
    session.engine.rate_title(Some(rated("Ownership", RELATED)));
    session
}

fn asks(session: &mut Session) -> bool {
    let status = session.engine.status(session.now, true);
    assert!(status.hard_blocked_domains.is_empty());
    let question = status.pending_intervention;
    if let Some(question) = &question {
        assert!(question.by_meaning);
        assert_eq!(question.target_key, "stories.example");
    }
    question.is_some()
}

#[test]
fn a_title_is_requested_only_while_it_matters() {
    let mut session = Session::new(vec![]);
    let mut wanted = |sample: &ContextSample, answer: Option<RatedTitle>| {
        session.stay(sample, 1);
        session.engine.rate_title(answer)
    };
    let title = Some("Ten recipes".to_string());
    assert_eq!(wanted(&recipes(), None), title);
    assert_eq!(wanted(&recipes(), None), title);
    // On task by the rules, a name only, and DeepWork itself.
    assert_eq!(wanted(&editor(), None), None);
    assert_eq!(
        wanted(&site("stories.example", "Stories.example"), None),
        None
    );
    assert_eq!(
        wanted(&desktop_sample("deepwork", "DeepWork", 1), None),
        None
    );
    // Known distractions could belong to the task.
    let video = site("youtube.com", "Ownership - YouTube");
    assert_eq!(wanted(&video, None), Some("Ownership".into()));

    let late = Some(rated("Ten recipes", OFF_TOPIC));
    assert_eq!(wanted(&video, late), Some("Ownership".into()));
    assert_eq!(wanted(&video, Some(rated("Ownership", RELATED))), None);
    assert_eq!(wanted(&recipes(), None), None);

    session.stay(&video, 1);
    session.engine.tick(session.now, 1.0, false, None);
    assert_eq!(session.engine.rate_title(None), None);
}

#[test]
fn a_page_about_a_distraction_is_asked_about_once_and_never_blocked() {
    let mut session = with_model();
    session.stay(&recipes(), 205);
    assert!(!asks(&mut session));
    // The site could still be marked as a distraction.
    assert_eq!(session.markable().as_deref(), Some("stories.example"));
    session.stay(&recipes(), 10);
    assert!(asks(&mut session));

    // Ignored for long, or closed: no block, and no other question.
    session.stay(&recipes(), 60);
    assert!(!asks(&mut session));
    let more = site("stories.example", "More recipes | Stories.example");
    session.stay(&more, 1000);
    assert!(!asks(&mut session));
    let status = session.engine.status(session.now, true);
    assert_eq!(status.visual_state, CoachVisualState::AmbientDrift);

    // After work on the same site it starts anew.
    session.stay(&site("stories.example", "Ownership"), 31);
    session.stay(&recipes(), 205);
    assert!(!asks(&mut session));
    session.stay(&recipes(), 10);
    assert!(asks(&mut session));
    session.answer(CoachActionKind::Dismiss);
    session.stay(&recipes(), 1000);
    assert!(!asks(&mut session));
    assert_eq!(session.feedback(), []);
}

#[test]
fn answers_about_a_title_are_only_about_that_title() {
    let mut session = with_model();
    session.stay(&recipes(), 215);
    session.answer(CoachActionKind::BelongsToTask);
    session.stay(&recipes(), 1000);
    assert!(!asks(&mut session));
    let more = site("stories.example", "More recipes | Stories.example");
    session.stay(&more, 215);
    assert!(asks(&mut session));

    // More time is for the site, and never ends with a block.
    session.answer(CoachActionKind::Snooze { minutes: 5 });
    session.stay(&more, 299);
    let snoozed = session.engine.status(session.now, true);
    assert_eq!(snoozed.active_classification, Neutral);
    session.stay(&more, 205);
    assert!(!asks(&mut session));
    session.stay(&more, 10);
    assert!(asks(&mut session));

    session.answer(CoachActionKind::ParkAndClose { note: None });
    let parked = |effect: &CoachEffect| matches!(effect, CoachEffect::InsertParkingItem(_));
    assert!(session.effects.iter().any(parked));
    // None of it says anything about the site.
    assert_eq!(session.feedback(), []);
}

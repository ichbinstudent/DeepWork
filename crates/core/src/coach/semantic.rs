//! What the title of a window or tab means for the session's goal.
//!
//! A language model on the user's computer places texts so that similar ones are
//! close together. It runs outside the service (`crates/semantic`) and only rates
//! titles: how close one is to the goal, to typical distractions, and to titles
//! that say nothing, like "Inbox". What follows from that is decided here:
//!
//! - Only what the rules leave open can become a distraction by its title, and only
//!   if that is closer to a distraction than to anything else.
//! - A title that fits the goal well also excuses a known distraction, such as a
//!   video about the topic. It never overrules the user's own rules.
//!
//! Without a model, or as long as a title isn't rated, the rules decide alone.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use super::model::{CoachStrictness, ContextClassification, ScorerKind, TargetKind};
use super::scorer::{DriftScore, is_browser_app};

/// What people typically end up with instead of working. The model knows German
/// and English, and places both the same way.
pub const DISTRACTION_TOPICS: &[&str] = &[
    "Shopping, Preisvergleich und Angebote",
    "gaming, video games and streaming",
    "Urlaub, Reisen, Hotels und Flüge",
    "sports news and results",
    "Rezepte, Kochen und Essen",
    "movies, series and celebrities",
    "smartphones, gadgets and tech reviews",
    "customizing the desktop, themes and dotfiles",
    "funny videos, memes and pets",
    "Nachrichten, Politik und Klatsch",
    "cars and motorcycles",
    "Geld verdienen, Aktien und Bitcoin",
    "music and concerts",
    "self-improvement and lifestyle",
    "interesting trivia, history and nature",
];

/// Titles that don't tell whether someone is working.
pub const EMPTY_TITLES: &[&str] = &[
    "Unbenanntes Dokument",
    "Untitled document",
    "Posteingang",
    "Inbox",
    "Neuer Tab",
    "Home",
    "Dateien und Ordner",
    "Kalender",
    "settings",
    "sign in",
    "chat",
    "meeting",
    "calculator",
    "terminal",
    "search",
];

/// The files of the model, in a folder of their own.
pub const MODEL_FILE: &str = "model_quantized.onnx";
pub const TOKENIZER_FILE: &str = "tokenizer.json";

/// How many ratings are remembered. They are only in memory.
const MAX_RATED_TITLES: usize = 256;
/// The name of a website or an app isn't longer than this.
const MAX_NAME_WORDS: usize = 4;
const SEPARATORS: &[&str] = &[" - ", " – ", " — ", " | ", " · ", " • ", " : "];

/// How similar a title is to the goal, to the closest distraction, and to the
/// closest title that says nothing: from -1 to 1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TitleMeaning {
    pub goal: f32,
    pub distraction: f32,
    pub nothing: f32,
}

impl TitleMeaning {
    /// Compares what a model made of the texts. Its vectors have the length 1.
    pub fn compare(
        title: &[f32],
        goal: &[f32],
        distractions: &[Vec<f32>],
        nothing: &[Vec<f32>],
    ) -> Self {
        let similarity =
            |other: &[f32]| -> f32 { title.iter().zip(other).map(|(a, b)| a * b).sum() };
        let closest = |topics: &[Vec<f32>]| {
            let similarities = topics.iter().map(|topic| similarity(topic));
            similarities.fold(-1.0, f32::max)
        };
        Self {
            goal: similarity(goal),
            distraction: closest(distractions),
            nothing: closest(nothing),
        }
    }

    /// What this changes about the verdict of the rules.
    fn classify(
        self,
        rules: ContextClassification,
        strictness: CoachStrictness,
    ) -> Option<ContextClassification> {
        let (unrelated_below, related_above) = strictness.similarity_limits();
        if self.goal > related_above {
            return Some(ContextClassification::OnTask);
        }
        let is_distraction = self.goal < unrelated_below
            && self.distraction > self.goal
            && self.distraction > self.nothing;
        (rules == ContextClassification::Neutral && is_distraction)
            .then_some(ContextClassification::Drift)
    }
}

/// A title and what it means, from the program with the model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RatedTitle {
    pub title: String,
    #[serde(flatten)]
    pub meaning: TitleMeaning,
}

/// Knows what titles mean.
pub trait SemanticScorer {
    /// `None` if the title isn't rated yet, or there is no model.
    fn meaning(&mut self, title: &str) -> Option<TitleMeaning>;
}

/// The titles rated so far. The ones not seen for the longest time are forgotten.
#[derive(Debug, Clone, Default)]
pub struct RatedTitles(VecDeque<RatedTitle>);

impl RatedTitles {
    pub fn insert(&mut self, rated: RatedTitle) {
        self.0.retain(|known| known.title != rated.title);
        if self.0.len() == MAX_RATED_TITLES {
            self.0.pop_front();
        }
        self.0.push_back(rated);
    }
}

impl SemanticScorer for RatedTitles {
    fn meaning(&mut self, title: &str) -> Option<TitleMeaning> {
        let at = self.0.iter().position(|known| known.title == title)?;
        let rated = self.0.remove(at)?;
        let meaning = rated.meaning;
        self.0.push_back(rated);
        Some(meaning)
    }
}

impl DriftScore {
    /// Whether what `title` means could change this verdict.
    pub(super) fn is_open_to_meaning(&self) -> bool {
        !self.is_final && self.classification != ContextClassification::OnTask
    }

    /// Takes into account what the title means. Returns whether that is known.
    pub fn consider_meaning(
        &mut self,
        topic: &str,
        semantic: &mut dyn SemanticScorer,
        strictness: CoachStrictness,
    ) -> bool {
        let Some(meaning) = semantic.meaning(topic) else {
            return false;
        };
        if self.is_open_to_meaning()
            && let Some(classification) = meaning.classify(self.classification, strictness)
        {
            self.classification = classification;
            self.scorer_kind = ScorerKind::Embedding;
            self.score = match classification {
                ContextClassification::Drift => 0.7,
                _ => 0.3,
            };
        }
        true
    }

    /// Whether only the meaning of the title makes this a distraction.
    pub fn is_drift_by_meaning(&self) -> bool {
        self.classification == ContextClassification::Drift
            && self.scorer_kind == ScorerKind::Embedding
    }
}

/// What a title says apart from the name of the website or app and the number of
/// notifications: "(3) Borrow checker - YouTube" is about "Borrow checker". `None`
/// if nothing is left.
pub fn title_topic(title: &str, kind: TargetKind, key: &str) -> Option<String> {
    let names = names_of(kind, key);
    let is_name = |section: &str| {
        section.split_whitespace().count() <= MAX_NAME_WORDS && names_target(section, &names)
    };
    let mut rest = without_counter(title.trim());
    if let Some((before, last)) = split_last(rest)
        && is_name(last)
    {
        rest = before;
        // Without the extension only the title of the browser window is known, and the
        // name of the website in it isn't.
        if kind == TargetKind::App
            && is_browser_app(key)
            && let Some((page, _)) = split_last(rest)
        {
            rest = page;
        }
    }
    if let Some((first, after)) = split_first(rest)
        && is_name(first)
    {
        rest = after;
    }
    let only = letters(rest);
    let is_only_a_name = only == letters(key) || names.contains(&only);
    let says_something = rest.chars().filter(|c| c.is_alphabetic()).count() >= 3;
    (says_something && !is_only_a_name).then(|| rest.trim().to_string())
}

/// "scholar.google.com" is called "scholar" and "google".
fn names_of(kind: TargetKind, key: &str) -> Vec<String> {
    let mut parts: Vec<&str> = key.split('.').collect();
    if kind == TargetKind::Domain && parts.len() > 1 {
        parts.pop();
    }
    let names = parts.into_iter().map(letters);
    names.filter(|name| name.len() > 1).collect()
}

/// "Stack Overflow" is stackoverflow.com, "Google Scholar" is scholar.google.com, and
/// "Word" is winword.exe.
fn names_target(section: &str, names: &[String]) -> bool {
    let whole = letters(section);
    let mut words = section
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase);
    names.contains(&whole)
        || words.any(|word| {
            names
                .iter()
                .any(|name| *name == word || word.chars().count() >= 4 && name.contains(&word))
        })
}

fn letters(text: &str) -> String {
    let kept = text.chars().filter(|c| c.is_alphanumeric());
    kept.flat_map(char::to_lowercase).collect()
}

/// "(12) Title" and "(99+) Title" are "Title".
fn without_counter(title: &str) -> &str {
    let counter = title
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .filter(|(count, _)| {
            let digits = count.trim_end_matches('+');
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        });
    counter.map_or(title, |(_, rest)| rest.trim_start())
}

fn split_last(title: &str) -> Option<(&str, &str)> {
    let last = SEPARATORS.iter().filter_map(|sep| title.rsplit_once(sep));
    last.min_by_key(|(_, section)| section.len())
}

fn split_first(title: &str) -> Option<(&str, &str)> {
    let first = SEPARATORS.iter().filter_map(|sep| title.split_once(sep));
    first.min_by_key(|(section, _)| section.len())
}

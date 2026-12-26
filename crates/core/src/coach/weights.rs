//! What Focus Coach learns from the answers to its questions.
//!
//! Each answer counts for the workflow tag of its session. Answers fade with a
//! half-life of 45 days, so that habits can change:
//!
//! ```text
//! fade     = 2 ^ (-days / 45)
//! signal   = signal * fade + value         evidence = evidence * fade + |value|
//! weight   = signal / (evidence + 2)       (-1 = distraction, +1 = belongs to the work)
//! patience = 1 + 2 * weight if weight > 0, otherwise 1 + weight / 2
//! ```
//!
//! The `+ 2` (Laplace smoothing) keeps a single answer from deciding much. The
//! time until the hint and the question is multiplied by the patience. What was
//! learned never silences the question: without one there would be no answer that
//! could correct it. Only a pin does that.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::model::TargetKind;
use crate::is_default;

/// Stands for "no workflow tag" in [`ContextWeight::workflow_tag`]. A pin there
/// applies to every tag without a pin of its own.
pub const ANY_TAG: &str = "*";

const HALF_LIFE_SECS: f64 = 45.0 * 86_400.0;
const SMOOTHING: f64 = 2.0;
/// How much the answers for other tags count for a tag without any.
const OTHER_TAGS: f64 = 0.5;
/// A smaller weight changes the time until the question by less than 10%.
const NOTICEABLE: f64 = 0.05;

/// An answer to the question, or what came of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    BelongsToTask,
    Parked,
    Snoozed,
    HardBlocked,
}

impl Feedback {
    const fn value(self) -> f64 {
        match self {
            Self::BelongsToTask => 1.0,
            Self::Parked => -1.0,
            // Blocked for carrying on, which may also mean that the question was wrong.
            Self::HardBlocked => -0.5,
            Self::Snoozed => -0.25,
        }
    }

    /// What a recorded intervention says, by its stage and the answer to it.
    pub fn from_intervention(stage: i64, user_action: Option<&str>) -> Option<Self> {
        match (stage, user_action) {
            (3, _) => Some(Self::HardBlocked),
            (_, Some("belongs_to_task")) => Some(Self::BelongsToTask),
            (_, Some("park_and_close")) => Some(Self::Parked),
            (_, Some("snooze_5m")) => Some(Self::Snoozed),
            _ => None,
        }
    }
}

/// The user's own decision about a target. It beats everything learned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RulePin {
    /// Always belongs to the work.
    Allow,
    /// Always a distraction, and noticed sooner.
    Deny,
}

impl RulePin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Allow, Self::Deny]
            .into_iter()
            .find(|pin| pin.as_str() == text)
    }
}

/// An answer to be remembered.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedbackLog {
    /// The tag, or [`ANY_TAG`].
    pub workflow_tag: String,
    pub target_kind: TargetKind,
    pub target_key: String,
    pub feedback: Feedback,
    pub at: f64,
}

/// Everything known about a website or an app in sessions with one workflow tag.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextWeight {
    /// The tag, or [`ANY_TAG`].
    pub workflow_tag: String,
    pub target_kind: TargetKind,
    pub target_key: String,
    pub belongs_count: u32,
    pub park_count: u32,
    pub snooze_count: u32,
    pub hard_block_count: u32,
    /// The answers' values and their sizes, faded up to `updated_at`.
    pub signal: f64,
    pub evidence: f64,
    #[serde(skip_serializing_if = "is_default")]
    pub pin: Option<RulePin>,
    pub updated_at: f64,
}

impl ContextWeight {
    pub fn new(workflow_tag: &str, target_kind: TargetKind, target_key: &str) -> Self {
        Self {
            workflow_tag: workflow_tag.into(),
            target_kind,
            target_key: target_key.into(),
            ..Self::default()
        }
    }

    pub fn record(&mut self, feedback: Feedback, at: f64) {
        let count = match feedback {
            Feedback::BelongsToTask => &mut self.belongs_count,
            Feedback::Parked => &mut self.park_count,
            Feedback::Snoozed => &mut self.snooze_count,
            Feedback::HardBlocked => &mut self.hard_block_count,
        };
        *count = count.saturating_add(1);
        let (signal, evidence) = self.faded(at);
        self.signal = signal + feedback.value();
        self.evidence = evidence + feedback.value().abs();
        self.updated_at = self.updated_at.max(at);
    }

    /// From -1 (a distraction) to +1 (belongs to the work).
    pub fn weight(&self, now: f64) -> f64 {
        let (signal, evidence) = self.faded(now);
        smoothed(signal, evidence)
    }

    /// "Asks later (3× belongs to task, 1× parked)"
    pub fn describe(&self, now: f64) -> String {
        let weight = self.weight(now);
        let effect = match self.pin {
            Some(RulePin::Allow) => "Always allowed",
            Some(RulePin::Deny) => "Always checked",
            None if weight > NOTICEABLE => "Asks later",
            None if weight < -NOTICEABLE => "Asks sooner",
            None => "Asks as usual",
        };
        let answers = [
            (self.belongs_count, "belongs to task"),
            (self.park_count, "parked"),
            (self.snooze_count, "more time"),
            (self.hard_block_count, "blocked"),
        ];
        let answers: Vec<_> = answers
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, answer)| format!("{count}× {answer}"))
            .collect();
        if answers.is_empty() {
            return effect.into();
        }
        format!("{effect} ({})", answers.join(", "))
    }

    /// Whether there was an answer, and not only a pin.
    pub fn has_answers(&self) -> bool {
        self.evidence > 0.0
    }

    fn faded(&self, now: f64) -> (f64, f64) {
        // The clock may have been set back.
        let age = (now - self.updated_at).max(0.0);
        let fade = (-age / HALF_LIFE_SECS).exp2();
        (self.signal * fade, self.evidence * fade)
    }
}

fn smoothed(signal: f64, evidence: f64) -> f64 {
    signal / (evidence + SMOOTHING)
}

/// How much longer (above 1) or shorter it takes until the hint and the question.
pub fn patience(weight: f64) -> f64 {
    if weight > 0.0 {
        1.0 + 2.0 * weight
    } else {
        1.0 + weight / 2.0
    }
}

/// What applies to one target in a session.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Learned {
    pub pin: Option<RulePin>,
    /// 0 without answers.
    pub weight: f64,
}

/// What was learned, seen from a session with a certain workflow tag.
#[derive(Debug, Clone, Default)]
pub struct LearnedRules {
    tag: String,
    /// The rows of all tags, by target.
    targets: HashMap<(TargetKind, String), Vec<ContextWeight>>,
}

impl LearnedRules {
    pub fn new(workflow_tag: Option<&str>, rows: Vec<ContextWeight>) -> Self {
        let mut rules = Self {
            tag: workflow_tag.unwrap_or(ANY_TAG).into(),
            targets: HashMap::new(),
        };
        for row in rows {
            let target = (row.target_kind, row.target_key.clone());
            rules.targets.entry(target).or_default().push(row);
        }
        rules
    }

    /// Remember an answer for the rest of this session. The result is for the later ones.
    pub fn record(
        &mut self,
        kind: TargetKind,
        key: &str,
        feedback: Feedback,
        at: f64,
    ) -> FeedbackLog {
        let rows = self.targets.entry((kind, key.into())).or_default();
        let own = rows.iter().position(|row| row.workflow_tag == self.tag);
        let own = own.unwrap_or_else(|| {
            rows.push(ContextWeight::new(&self.tag, kind, key));
            rows.len() - 1
        });
        rows[own].record(feedback, at);
        FeedbackLog {
            workflow_tag: self.tag.clone(),
            target_kind: kind,
            target_key: key.into(),
            feedback,
            at,
        }
    }

    pub fn lookup(&self, kind: TargetKind, key: &str, now: f64) -> Learned {
        let Some(rows) = self.targets.get(&(kind, key.to_string())) else {
            return Learned::default();
        };
        let of_tag = |tag: &str| rows.iter().find(|row| row.workflow_tag == tag);
        let own = of_tag(&self.tag);
        let pin = own.and_then(|row| row.pin).or_else(|| of_tag(ANY_TAG)?.pin);
        let weight = match own.filter(|row| row.has_answers()) {
            Some(row) => row.weight(now),
            None => weight_of_other_tags(rows, now),
        };
        Learned { pin, weight }
    }
}

/// What at least two tags agree on is probably true for a third one too, but
/// less so. One alone says nothing: GitHub may be work only while coding.
fn weight_of_other_tags(rows: &[ContextWeight], now: f64) -> f64 {
    let answered = || rows.iter().filter(|row| row.has_answers());
    let agree = answered().all(|row| row.signal > 0.0) || answered().all(|row| row.signal < 0.0);
    if answered().count() < 2 || !agree {
        return 0.0;
    }
    let (signal, evidence) = answered()
        .map(|row| row.faded(now))
        .fold((0.0, 0.0), |sum, row| (sum.0 + row.0, sum.1 + row.1));
    OTHER_TAGS * smoothed(signal, evidence)
}

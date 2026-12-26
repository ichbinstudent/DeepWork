//! What the sessions of the last weeks have in common: how long the focus lasts,
//! what ends it, and at which time of day it is best.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::model::{TargetKind, normalize_workflow_tag};
use crate::is_default;
use crate::model::local_time;

pub const DEFAULT_INSIGHT_DAYS: u32 = 30;
/// Older window activity is deleted.
pub const MAX_INSIGHT_DAYS: u32 = 90;
/// Fewer sessions say little.
pub const MIN_INSIGHT_SESSIONS: u32 = 5;
const MIN_DAY_PART_SESSIONS: u32 = 3;
/// A session that was stopped right away says nothing either.
const MIN_ACTIVE_SECS: u64 = 5 * 60;
const TOP_ENTRIES: usize = 5;

const SUGGESTION_STEP_MINUTES: u32 = 5;
const MIN_SUGGESTED_MINUTES: u32 = 10;

/// A finished session, as far as insights need it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionRecord {
    pub workflow_tag: Option<String>,
    pub started_at: f64,
    pub focus_secs: u64,
    pub drift_secs: u64,
    /// How long the user was at the computer until the first distraction.
    pub first_drift_secs: Option<u64>,
}

impl SessionRecord {
    fn active_secs(&self) -> u64 {
        self.focus_secs + self.drift_secs
    }
}

/// How often distraction started with a website or an app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DriftEntryCount {
    pub target_kind: TargetKind,
    pub target_key: String,
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TagFocusSpan {
    pub workflow_tag: String,
    pub sessions: u32,
    /// See [`CoachInsights::focus_span_secs`].
    #[serde(skip_serializing_if = "is_default")]
    pub focus_span_secs: Option<u64>,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DayPart {
    #[default]
    Morning,
    Midday,
    Afternoon,
    Evening,
}

impl DayPart {
    pub fn at(ts: f64) -> Self {
        match local_time(ts).map_or(0, |time| time.hour()) {
            5..11 => Self::Morning,
            11..14 => Self::Midday,
            14..18 => Self::Afternoon,
            _ => Self::Evening,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Morning => "Morning",
            Self::Midday => "Midday",
            Self::Afternoon => "Afternoon",
            Self::Evening => "Evening",
        }
    }
}

/// How focused the sessions were that started in a part of the day.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DayPartFocus {
    pub part: DayPart,
    pub sessions: u32,
    /// Focus over focus and drift, `0.0..=1.0`.
    pub focus_ratio: f64,
}

/// With fewer than [`MIN_INSIGHT_SESSIONS`] sessions only their number is set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachInsights {
    pub days: u32,
    /// Sessions that were long enough to count.
    pub sessions: u32,
    /// How long the user is usually at the computer until the first distraction.
    /// `None` if there is none in more than half of the sessions.
    #[serde(skip_serializing_if = "is_default")]
    pub focus_span_secs: Option<u64>,
    #[serde(skip_serializing_if = "is_default")]
    pub tags: Vec<TagFocusSpan>,
    #[serde(skip_serializing_if = "is_default")]
    pub top_entries: Vec<DriftEntryCount>,
    #[serde(skip_serializing_if = "is_default")]
    pub day_parts: Vec<DayPartFocus>,
}

impl CoachInsights {
    pub fn has_enough_sessions(&self) -> bool {
        self.sessions >= MIN_INSIGHT_SESSIONS
    }
}

pub fn summarize(
    days: u32,
    mut sessions: Vec<SessionRecord>,
    mut entries: Vec<DriftEntryCount>,
) -> CoachInsights {
    sessions.retain(|session| session.active_secs() >= MIN_ACTIVE_SECS);
    let counted = CoachInsights {
        days,
        sessions: sessions.len() as u32,
        ..CoachInsights::default()
    };
    if !counted.has_enough_sessions() {
        return counted;
    }

    let mut by_tag: BTreeMap<&str, Vec<&SessionRecord>> = BTreeMap::new();
    let mut by_part: BTreeMap<DayPart, Vec<&SessionRecord>> = BTreeMap::new();
    for session in &sessions {
        if let Some(tag) = &session.workflow_tag {
            by_tag.entry(tag).or_default().push(session);
        }
        let part = DayPart::at(session.started_at);
        by_part.entry(part).or_default().push(session);
    }

    let tags = by_tag.into_iter().map(|(tag, sessions)| TagFocusSpan {
        workflow_tag: tag.into(),
        sessions: sessions.len() as u32,
        focus_span_secs: focus_span(&sessions),
    });
    let mut tags: Vec<_> = tags
        .filter(|tag| tag.sessions >= MIN_INSIGHT_SESSIONS)
        .collect();
    tags.sort_by_key(|tag| std::cmp::Reverse(tag.sessions));

    let day_parts = by_part.into_iter().map(|(part, sessions)| {
        let focus: u64 = sessions.iter().map(|s| s.focus_secs).sum();
        let active: u64 = sessions.iter().map(|s| s.active_secs()).sum();
        DayPartFocus {
            part,
            sessions: sessions.len() as u32,
            focus_ratio: focus as f64 / active as f64,
        }
    });

    entries.sort_by(|a, b| {
        let most_first = b.count.cmp(&a.count);
        most_first.then_with(|| a.target_key.cmp(&b.target_key))
    });
    entries.truncate(TOP_ENTRIES);

    CoachInsights {
        focus_span_secs: focus_span(&sessions.iter().collect::<Vec<_>>()),
        tags,
        top_entries: entries,
        day_parts: day_parts
            .filter(|part| part.sessions >= MIN_DAY_PART_SESSIONS)
            .collect(),
        ..counted
    }
}

/// The median time until the first distraction. A session without one lasted *at
/// least* that long (Kaplan-Meier): leaving it out, or taking its end for a
/// distraction, would make the focus look shorter than it is.
fn focus_span(sessions: &[&SessionRecord]) -> Option<u64> {
    let mut times: Vec<(u64, bool)> = sessions
        .iter()
        .map(|session| match session.first_drift_secs {
            Some(secs) => (secs, true),
            None => (session.active_secs(), false),
        })
        .collect();
    // At the same time, the distractions come first.
    times.sort_by_key(|&(secs, distracted)| (secs, !distracted));

    let mut still_focused = 1.0;
    for (i, &(secs, distracted)) in times.iter().enumerate() {
        if distracted {
            let others = (times.len() - i) as f64;
            still_focused *= 1.0 - 1.0 / others;
            // Half of them, apart from rounding errors.
            if still_focused < 0.5 + 1e-9 {
                return Some(secs);
            }
        }
    }
    None
}

/// A better length for the session about to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurationSuggestion {
    pub minutes: u32,
    /// The tag this was seen for, or `None` for all sessions together.
    pub workflow_tag: Option<String>,
}

/// Suggest as long as the focus usually lasts, if `minutes` is longer.
pub fn suggest_duration(
    insights: &CoachInsights,
    workflow_tag: Option<&str>,
    minutes: u32,
) -> Option<DurationSuggestion> {
    let tag = normalize_workflow_tag(workflow_tag).ok().flatten();
    let of_tag = insights
        .tags
        .iter()
        .find(|span| Some(&span.workflow_tag) == tag.as_ref());
    let (span_secs, workflow_tag) = match of_tag {
        Some(span) => (span.focus_span_secs?, tag),
        None => (insights.focus_span_secs?, None),
    };
    let steps = span_secs as f64 / 60.0 / f64::from(SUGGESTION_STEP_MINUTES);
    let suggested = steps.round() as u32 * SUGGESTION_STEP_MINUTES;
    (MIN_SUGGESTED_MINUTES..minutes)
        .contains(&suggested)
        .then_some(DurationSuggestion {
            minutes: suggested,
            workflow_tag,
        })
}

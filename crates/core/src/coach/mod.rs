//! Adaptive Focus Coach: pure domain model, drift scoring by rules and by what
//! titles mean, learning from answers, rhythm heuristics, three-stage escalation
//! state machine, insights across sessions, and what the coach says about it all.

pub mod fsm;
pub mod insights;
pub mod model;
pub mod rhythm;
pub mod scorer;
pub mod semantic;
pub mod voice;
pub mod weights;

pub use fsm::{
    CoachEffect, CoachEngine, DriftEntryLog, IntervalClose, IntervalOpen, InterventionLog,
    InterventionResponseLog, ParkingInsert,
};
pub use insights::{
    CoachInsights, DEFAULT_INSIGHT_DAYS, DayPart, DayPartFocus, DriftEntryCount,
    DurationSuggestion, MAX_INSIGHT_DAYS, MIN_INSIGHT_SESSIONS, SessionRecord, TagFocusSpan,
    suggest_duration, summarize,
};
pub use model::{
    CoachActionKind, CoachConfig, CoachExtensionState, CoachIntervention, CoachResetScope,
    CoachSessionSetup, CoachStatus, CoachStrictness, CoachTabCloseCommand, CoachTabEvent,
    CoachTarget, CoachVisualState, ContextClassification, ContextSample, ContextSource,
    DEFAULT_COACH_DURATION_MINUTES, DEFAULT_SNOOZE_MINUTES, DriftTriggerSummary, InterventionStage,
    InterventionTrigger, MAX_INTENT_CHARS, MAX_PARKING_NOTE_CHARS, MAX_PARKING_URL_CHARS,
    MAX_SNOOZE_MINUTES, MAX_TITLE_CHARS, MAX_WORKFLOW_TAG_CHARS, ParkingItemStatus, ParkingLotItem,
    ParkingTargetKind, PostSessionReview, ScorerKind, TabEventKind, TargetKind,
    WORKFLOW_TAG_PRESETS, format_parking_lot_markdown, normalize_app_id, normalize_domain,
    normalize_workflow_tag, sanitize_parking_url, sanitize_text, validate_coach_setup,
};
pub use rhythm::{RhythmSnapshot, RhythmTracker};
pub use scorer::{
    DriftScore, RuleDriftScorer, can_have_rule, extract_keywords, is_browser_app, is_search_url,
};
pub use semantic::{RatedTitle, RatedTitles, SemanticScorer, TitleMeaning, title_topic};
pub use voice::{CoachMoment, CoachMood, CoachWords, greeting, live_words, review_words};
pub use weights::{
    ANY_TAG, ContextWeight, Feedback, FeedbackLog, Learned, LearnedRules, RulePin, patience,
};

#[cfg(test)]
mod tests;

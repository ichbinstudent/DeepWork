//! Adaptive Focus Coach — Phase 1 pure domain model, drift scoring,
//! rhythm heuristics, and three-stage escalation state machine.

pub mod fsm;
pub mod model;
pub mod rhythm;
pub mod scorer;

pub use fsm::{
    CoachEffect, CoachEngine, IntervalClose, IntervalOpen, InterventionLog,
    InterventionResponseLog, ParkingInsert,
};
pub use model::{
    CoachActionKind, CoachConfig, CoachExtensionState, CoachIntervention, CoachResetScope,
    CoachSessionSetup, CoachStatus, CoachTabCloseCommand, CoachTabEvent, CoachVisualState,
    ContextClassification, ContextSample, ContextSource, DEFAULT_COACH_DURATION_MINUTES,
    DEFAULT_SNOOZE_MINUTES, DriftTriggerSummary, InterventionStage, InterventionTrigger,
    MAX_INTENT_CHARS, MAX_PARKING_NOTE_CHARS, MAX_PARKING_URL_CHARS, MAX_SNOOZE_MINUTES,
    MAX_TITLE_CHARS, MAX_WORKFLOW_TAG_CHARS, ParkingItemStatus, ParkingLotItem, ParkingTargetKind,
    PostSessionReview, TabEventKind, TargetKind, WORKFLOW_TAG_PRESETS, format_parking_lot_markdown,
    normalize_app_id, normalize_domain, normalize_workflow_tag, sanitize_parking_url,
    sanitize_text, validate_coach_setup,
};
pub use rhythm::{RhythmSnapshot, RhythmTracker};
pub use scorer::{DriftScore, RuleDriftScorer, extract_keywords, is_browser_app, is_search_url};

#[cfg(test)]
mod tests;

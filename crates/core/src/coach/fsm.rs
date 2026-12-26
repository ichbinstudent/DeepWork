//! Deterministic three-stage escalation state machine for Focus Coach sessions.
//!
//! Stages:
//! 1. **Ambient (Stage 1):** Non-intrusive visual hint (tray icon + silent toast)
//!    triggered by sustained drift (> 2 min) or high switching / tab spirals.
//! 2. **Friction (Stage 2):** Interactive nudge (*"Does this belong to [Intent]?"*)
//!    with 3 user actions: `Snooze (5 min)`, `Park & Close`, `Belongs to Task`.
//! 3. **Hard Block (Stage 3):** Engaging DeepWork's existing hard-block pipeline
//!    for the rest of the session — reachable **only** when a snooze expires while
//!    the target is still actively used, or after repeated active ignoring of Stage 2
//!    while the target remains in the foreground.
//!
//! What was learned from earlier answers and the chosen strictness only change how
//! soon stages 1 and 2 come.
//!
//! Apart from that the coach looks after the user: it suggests breaks, welcomes them
//! back, and says when the time is almost up. It never interrupts just to praise.
//!
//! What only the meaning of its title gives away ([`super::semantic`]) is less certain:
//! it never gets to stage 3, is asked about once until the user has worked again, and
//! teaches nothing about the website or app.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::model::{
    CoachActionKind, CoachConfig, CoachExtensionState, CoachIntervention, CoachSessionSetup,
    CoachStatus, CoachStrictness, CoachTabCloseCommand, CoachTarget, CoachVisualState,
    ContextClassification, ContextSample, ContextSource, InterventionStage, InterventionTrigger,
    MAX_PARKING_NOTE_CHARS, MAX_SNOOZE_MINUTES, MAX_TITLE_CHARS, ParkingTargetKind, ScorerKind,
    TargetKind, sanitize_parking_url, sanitize_text,
};
use super::rhythm::RhythmTracker;
use super::scorer::{DriftScore, RuleDriftScorer, can_have_rule, is_system_app};
use super::semantic::{RatedTitle, RatedTitles, title_topic};
use super::voice::{
    BREAK_AFTER_SECS, BREAK_AGAIN_SECS, CoachMoment, CoachMood, CoachWords, Distraction, LAST_SECS,
    MIN_BREAK_SECS, MIN_SECS_WITH_LAST, STREAK_NOTE_SECS, break_words, distraction_tip,
    last_minutes_words, restless_words, welcome_back_words,
};
use super::weights::{ContextWeight, Feedback, FeedbackLog, LearnedRules};
use crate::format_duration;

/// A session tells about at most this many moments.
const MAX_MOMENTS: usize = 30;

/// New `context_events` interval opened by the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct IntervalOpen {
    pub session_id: String,
    pub started_at: f64,
    pub source: ContextSource,
    pub app_id: Option<String>,
    pub domain: Option<String>,
    pub title: String,
    pub is_search_query: bool,
    pub classification: ContextClassification,
    pub drift_score: f64,
    pub scorer_kind: ScorerKind,
}

/// Closure of the currently open `context_events` interval.
#[derive(Debug, Clone, PartialEq)]
pub struct IntervalClose {
    pub ended_at: f64,
    pub dwell_secs: u64,
}

/// Record persisted into `interventions`.
#[derive(Debug, Clone, PartialEq)]
pub struct InterventionLog {
    pub id: String,
    pub session_id: String,
    pub stage: InterventionStage,
    pub trigger: InterventionTrigger,
    pub target_kind: TargetKind,
    pub target_key: String,
    pub title: String,
    pub triggered_at: f64,
}

/// Response persisted onto an existing row in `interventions`.
#[derive(Debug, Clone, PartialEq)]
pub struct InterventionResponseLog {
    pub id: String,
    pub responded_at: f64,
    pub user_action: &'static str,
    pub snooze_until: Option<f64>,
}

/// Item persisted into `parking_lot` (full URL allowed only here).
#[derive(Debug, Clone, PartialEq)]
pub struct ParkingInsert {
    pub session_id: String,
    pub workflow_tag: Option<String>,
    pub target_kind: ParkingTargetKind,
    pub title: String,
    pub domain: Option<String>,
    pub url: Option<String>,
    pub app_id: Option<String>,
    pub note: String,
    pub parked_at: f64,
}

/// The start of a distraction that turned out to be more than a glance.
#[derive(Debug, Clone, PartialEq)]
pub struct DriftEntryLog {
    pub session_id: String,
    /// What it started with.
    pub target_kind: TargetKind,
    pub target_key: String,
    pub started_at: f64,
    /// How long the user had been at the computer in this session until then.
    pub after_active_secs: u64,
}

/// Side effects emitted by [`CoachEngine`] for the daemon runtime to execute.
#[derive(Debug, Clone, PartialEq)]
pub enum CoachEffect {
    OpenInterval(IntervalOpen),
    CloseInterval(IntervalClose),
    LogIntervention(InterventionLog),
    LogInterventionResponse(InterventionResponseLog),
    InsertParkingItem(ParkingInsert),
    RecordFeedback(FeedbackLog),
    LogDriftEntry(DriftEntryLog),
    EmitEvent {
        kind: &'static str,
        title: String,
        body: String,
    },
    QueueCloseBrowserTab(CoachTabCloseCommand),
    MinimizeDesktopApp {
        pid: u32,
        app_id: String,
    },
    PlanDirty,
}

/// What the time of a distraction is counted for: a website or an app, apart from
/// its pages that only the meaning of their titles gives away.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DriftKey {
    kind: TargetKind,
    key: String,
    by_meaning: bool,
}

#[derive(Debug, Clone, Default)]
struct TargetState {
    accumulated_drift_secs: f64,
    /// How often it was more than a glance.
    distraction_count: u32,
    off_target_focus_secs: f64,
    stage1_emitted: bool,
    stage2_emitted: bool,
    stage2_ignore_count: u32,
    /// Active foreground seconds spent on this target while a Stage 2 nudge
    /// is open and unanswered.
    active_nudge_foreground_secs: f64,
    /// Active foreground seconds spent on this target immediately after the
    /// user dismissed a Stage 2 nudge without choosing an action.
    post_dismiss_foreground_secs: f64,
    awaiting_post_dismiss_check: bool,
    /// When `Some`, user snoozed this target until `until`.
    snooze_until: Option<f64>,
    /// Active foreground seconds spent on this target after snooze expiry.
    post_snooze_foreground_secs: f64,
    /// Next drift threshold (accumulated_drift_secs) to re-arm Stage 2 after an ignore.
    next_stage2_at_secs: Option<f64>,
}

/// Distraction from its first second until the user has worked again for a while.
#[derive(Debug, Clone)]
struct DriftEpisode {
    target: DriftKey,
    label: String,
    started_at: f64,
    after_active_secs: f64,
    drift_secs: f64,
    /// Seconds in a row without distraction.
    off_secs: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IntervalKey {
    source: ContextSource,
    app_id: Option<String>,
    domain: Option<String>,
    title: String,
    classification: ContextClassification,
}

#[derive(Debug, Clone)]
struct OpenInterval {
    key: IntervalKey,
    started_at: f64,
    dwell_secs: f64,
}

/// Pure, deterministic runtime state machine for one active Focus Coach session.
#[derive(Debug, Clone)]
pub struct CoachEngine {
    session_id: String,
    setup: CoachSessionSetup,
    config: CoachConfig,
    strictness: CoachStrictness,
    scorer: RuleDriftScorer,
    titles: RatedTitles,
    /// What the current title is about, if that could matter and isn't rated.
    unrated_title: Option<String>,
    started_at: f64,
    planned_end_at: f64,
    next_id_seq: u64,
    rhythm: RhythmTracker,
    allowed_targets: HashSet<(TargetKind, String)>,
    /// What titles that belong to the task are about.
    allowed_titles: HashSet<String>,
    hard_blocked_domains: BTreeSet<String>,
    hard_blocked_apps: BTreeSet<String>,
    targets: HashMap<DriftKey, TargetState>,
    pending_intervention: Option<CoachIntervention>,
    /// Consecutive on-task seconds while `pending_intervention` is open.
    nudge_off_target_focus_secs: f64,
    pending_close_tabs: Vec<CoachTabCloseCommand>,
    last_ambient_at: f64,
    visual_state: CoachVisualState,
    active_target: Option<String>,
    markable_target: Option<CoachTarget>,
    active_classification: ContextClassification,
    drift_episode: Option<DriftEpisode>,
    focus_secs: f64,
    drift_secs: f64,
    idle_secs: f64,
    parked_count: usize,
    open_interval: Option<OpenInterval>,
    /// What's in front, as far as its time is counted.
    active_key: Option<DriftKey>,
    /// Seconds at the computer since the last distraction.
    streak_secs: f64,
    /// Seconds at the computer since the last break.
    since_break_secs: f64,
    /// With so many of them, the next break is suggested.
    next_break_hint_secs: f64,
    last_active_at: f64,
    has_announced_end: bool,
    moments: Vec<CoachMoment>,
}

impl CoachEngine {
    pub fn new(
        session_id: String,
        setup: CoachSessionSetup,
        started_at: f64,
        planned_end_at: f64,
        config: CoachConfig,
    ) -> Self {
        let scorer = RuleDriftScorer::new(&setup.intent, setup.workflow_tag.as_deref());
        Self {
            session_id,
            setup,
            config,
            strictness: CoachStrictness::default(),
            scorer,
            titles: RatedTitles::default(),
            unrated_title: None,
            started_at,
            planned_end_at,
            next_id_seq: 1,
            rhythm: RhythmTracker::new(started_at, config),
            allowed_targets: HashSet::new(),
            allowed_titles: HashSet::new(),
            hard_blocked_domains: BTreeSet::new(),
            hard_blocked_apps: BTreeSet::new(),
            targets: HashMap::new(),
            pending_intervention: None,
            nudge_off_target_focus_secs: 0.0,
            pending_close_tabs: Vec::new(),
            last_ambient_at: f64::NEG_INFINITY,
            visual_state: CoachVisualState::Focused,
            active_target: None,
            markable_target: None,
            active_classification: ContextClassification::OnTask,
            drift_episode: None,
            focus_secs: 0.0,
            drift_secs: 0.0,
            idle_secs: 0.0,
            parked_count: 0,
            open_interval: None,
            active_key: None,
            streak_secs: 0.0,
            since_break_secs: 0.0,
            next_break_hint_secs: BREAK_AFTER_SECS,
            last_active_at: started_at,
            has_announced_end: false,
            moments: vec![CoachMoment {
                at: started_at,
                mood: CoachMood::Happy,
                text: "We got started".into(),
            }],
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn setup(&self) -> &CoachSessionSetup {
        &self.setup
    }

    /// Use what was learned in earlier sessions, or since changed by the user.
    pub fn set_learned(&mut self, rows: Vec<ContextWeight>) {
        self.scorer.learned = LearnedRules::new(self.setup.workflow_tag.as_deref(), rows);
    }

    pub fn set_strictness(&mut self, strictness: CoachStrictness) {
        self.strictness = strictness;
    }

    /// Take a rating from the program with the model. The answer is what to rate next.
    pub fn rate_title(&mut self, rated: Option<RatedTitle>) -> Option<String> {
        if let Some(rated) = rated {
            self.unrated_title
                .take_if(|unrated| *unrated == rated.title);
            self.titles.insert(rated);
        }
        self.unrated_title.clone()
    }

    /// Take back that a target belongs to the task in this session.
    pub fn disallow(&mut self, target: &CoachTarget) {
        self.allowed_targets
            .remove(&(target.kind, target.key.clone()));
        self.markable_target.take_if(|marked| marked == target);
    }

    pub fn intent_keywords(&self) -> &[String] {
        self.scorer.intent_keywords()
    }

    pub fn started_at(&self) -> f64 {
        self.started_at
    }

    pub fn planned_end_at(&self) -> f64 {
        self.planned_end_at
    }

    pub fn extend_end(&mut self, new_end: f64) {
        if new_end > self.planned_end_at {
            self.planned_end_at = new_end;
            self.has_announced_end = false;
        }
    }

    pub fn hard_blocked_domains(&self) -> &BTreeSet<String> {
        &self.hard_blocked_domains
    }

    pub fn hard_blocked_apps(&self) -> &BTreeSet<String> {
        &self.hard_blocked_apps
    }

    pub fn focus_secs(&self) -> u64 {
        self.focus_secs.round() as u64
    }

    pub fn drift_secs(&self) -> u64 {
        self.drift_secs.round() as u64
    }

    pub fn idle_secs(&self) -> u64 {
        self.idle_secs.round() as u64
    }

    pub fn total_switches(&self) -> u64 {
        self.rhythm.clone().snapshot(self.started_at).total_switches
    }

    pub fn peak_rhythm(&mut self, now: f64) -> (u64, f64, Option<f64>) {
        let snap = self.rhythm.snapshot(now);
        (
            snap.total_switches,
            snap.peak_switches_per_min,
            snap.peak_switch_at,
        )
    }

    pub fn status(&mut self, now: f64, desktop_tracking_available: bool) -> CoachStatus {
        let rhythm = self.rhythm.snapshot(now);
        let question = self.pending_intervention.as_ref().map(|question| DriftKey {
            kind: question.target_kind,
            key: question.target_key.clone(),
            by_meaning: question.by_meaning,
        });
        let is_drifting = self.active_classification == ContextClassification::Drift;
        let distraction = question.or_else(|| self.active_key.clone().filter(|_| is_drifting));
        let distraction = distraction.and_then(|key| self.targets.get(&key));
        let active = self.active_key.as_ref();
        let snoozed_until = active.and_then(|key| self.targets.get(key)?.snooze_until);
        CoachStatus {
            session_id: self.session_id.clone(),
            intent: self.setup.intent.clone(),
            workflow_tag: self.setup.workflow_tag.clone(),
            linked_block_ids: self.setup.block_ids.clone(),
            started_at: self.started_at,
            planned_end_at: self.planned_end_at,
            visual_state: self.visual_state,
            focus_secs: self.focus_secs(),
            drift_secs: self.drift_secs(),
            idle_secs: self.idle_secs(),
            focus_streak_secs: self.streak_secs.round() as u64,
            since_break_secs: self.since_break_secs.round() as u64,
            distraction_secs: distraction.map_or(0, |st| st.accumulated_drift_secs.round() as u64),
            distraction_count: distraction.map_or(0, |st| st.distraction_count),
            snoozed_until: snoozed_until.filter(|until| *until > now),
            switches_per_min: (rhythm.switches_per_min * 10.0).round() / 10.0,
            tab_spiral: rhythm.tab_spiral,
            active_target: self.active_target.clone(),
            markable_target: self.markable_target.clone(),
            active_classification: self.active_classification,
            pending_intervention: self.pending_intervention.clone(),
            hard_blocked_domains: self.hard_blocked_domains.iter().cloned().collect(),
            hard_blocked_apps: self.hard_blocked_apps.iter().cloned().collect(),
            parked_count: self.parked_count,
            desktop_tracking_available,
            moments: self.moments.clone(),
        }
    }

    pub fn extension_state(&self, browser_filter: Option<&str>) -> CoachExtensionState {
        let close_tabs = self
            .pending_close_tabs
            .iter()
            .filter(|cmd| match (cmd.browser.as_deref(), browser_filter) {
                (Some(target), Some(caller)) => target.eq_ignore_ascii_case(caller),
                _ => true,
            })
            .cloned()
            .collect();
        CoachExtensionState {
            active: true,
            session_id: self.session_id.clone(),
            intent: self.setup.intent.clone(),
            visual_state: self.visual_state,
            pending_intervention: self.pending_intervention.clone(),
            pending_close_tabs: close_tabs,
        }
    }

    /// Acknowledge and remove a delivered browser tab-close command.
    pub fn ack_close_tab(&mut self, command_id: &str) {
        self.pending_close_tabs
            .retain(|cmd| cmd.command_id != command_id);
    }

    fn next_token(&mut self, prefix: &str, now: f64) -> String {
        let seq = self.next_id_seq;
        self.next_id_seq = self.next_id_seq.wrapping_add(1);
        format!("{prefix}-{:011x}-{seq:04x}", (now * 1000.0) as u64)
    }

    /// Advance the Coach state machine by `dt` seconds.
    pub fn tick(
        &mut self,
        now: f64,
        dt: f64,
        user_active: bool,
        sample: Option<&ContextSample>,
    ) -> Vec<CoachEffect> {
        let dt = dt.clamp(0.0, 5.0);
        let mut effects = Vec::new();

        self.unrated_title = None;
        if !user_active {
            self.idle_secs += dt;
            self.active_classification = ContextClassification::Idle;
            self.sync_interval(
                now,
                dt,
                None,
                ContextClassification::Idle,
                0.0,
                false,
                &mut effects,
            );
            // Idle/screen-lock pauses all drift and active-nudge timers.
            return effects;
        }
        // The computer may have been asleep meanwhile.
        if now - self.last_active_at >= MIN_BREAK_SECS {
            self.welcome_back(now, &mut effects);
        }
        self.last_active_at = now;
        self.since_break_secs += dt;

        let Some(sample) = sample else {
            // No desktop or browser telemetry available yet (e.g. Wayland with no
            // active browser tab event). Count elapsed active time conservatively
            // as focused rather than firing false alarms.
            self.track_drift_episode(now, dt, None, &mut effects);
            self.focus_secs += dt;
            self.active_key = None;
            self.go_on(now, dt, &mut effects);
            self.active_classification = ContextClassification::OnTask;
            self.visual_state = self.baseline_visual_state();
            return effects;
        };

        let mut scored = self.scorer.score(sample, &self.allowed_targets, now);
        self.consider_meaning(&mut scored, &sample.title);
        scored.patience *= self.strictness.patience();
        let key_id = DriftKey {
            kind: scored.target_kind,
            key: scored.target_key.clone(),
            by_meaning: scored.is_drift_by_meaning(),
        };
        self.active_key = Some(key_id.clone());
        self.active_target =
            (!scored.display_label.is_empty()).then(|| scored.display_label.clone());
        // Marking it takes a click in DeepWork, which is then in front itself.
        if !is_system_app(key_id.kind, &key_id.key) {
            let markable = (scored.classification != ContextClassification::Drift
                || key_id.by_meaning)
                && can_have_rule(key_id.kind, &key_id.key);
            self.markable_target = markable.then(|| CoachTarget {
                kind: key_id.kind,
                key: key_id.key.clone(),
            });
        }

        // Check active snooze for this target.
        let snoozed_now = self
            .targets
            .get(&key_id)
            .and_then(|t| t.snooze_until)
            .is_some_and(|until| now < until);
        let effective_class =
            if snoozed_now && scored.classification == ContextClassification::Drift {
                ContextClassification::Neutral
            } else {
                scored.classification
            };
        self.active_classification = effective_class;

        // Record interval transition into context_events.
        self.sync_interval(
            now,
            dt,
            Some((sample, &scored)),
            effective_class,
            scored.score,
            scored.is_search_query,
            &mut effects,
        );

        // Update behavioral rhythm tracker (sliding 3-minute window).
        let ctx_key = format!("{}:{}", scored.target_kind.as_str(), scored.target_key);
        let rhythm = self.rhythm.observe(
            now,
            &ctx_key,
            sample.source,
            sample.domain.as_deref(),
            scored.is_search_query,
        );

        // Hysteresis: sustained on-task focus decays/resets drift timers on other targets.
        let is_on_task = effective_class == ContextClassification::OnTask;
        if is_on_task {
            self.decay_other_targets(&key_id, dt);
        }

        // Handle an already-open Stage 2 intervention FIRST using active foreground tracking.
        self.advance_pending_intervention(now, dt, &key_id, effective_class, &mut effects);

        let drifting_to = (effective_class == ContextClassification::Drift)
            .then_some((&key_id, scored.display_label.as_str()));
        self.track_drift_episode(now, dt, drifting_to, &mut effects);

        // Account time and evaluate escalation for the active target.
        match effective_class {
            ContextClassification::Drift => {
                self.advance_drift_target(now, dt, sample, &scored, &mut effects);
            }
            ContextClassification::OnTask | ContextClassification::Neutral => {
                self.focus_secs += dt;
                if !snoozed_now {
                    self.go_on(now, dt, &mut effects);
                }
                self.check_rhythm_ambient(
                    now,
                    rhythm.high_switching,
                    rhythm.tab_spiral,
                    &mut effects,
                );
            }
            ContextClassification::Idle => {
                self.idle_secs += dt;
            }
        }

        // Refresh overall visual state. A glance is never a distraction.
        self.refresh_visual_state(
            (self.config.stage1_drift_seconds * scored.patience).max(self.config.grace_seconds),
            &key_id,
            effective_class,
            rhythm.high_switching,
            rhythm.tab_spiral,
        );
        effects
    }

    /// Apply a user action to an active Stage 2 intervention.
    pub fn handle_action(
        &mut self,
        now: f64,
        intervention_id: &str,
        action: CoachActionKind,
    ) -> Result<Vec<CoachEffect>, String> {
        let Some(active) = self.pending_intervention.clone() else {
            return Err("No active Focus Coach prompt to answer".into());
        };
        if active.id != intervention_id {
            return Err("This Focus Coach prompt is no longer active".into());
        }

        let key = DriftKey {
            kind: active.target_kind,
            key: active.target_key.clone(),
            by_meaning: active.by_meaning,
        };
        let mut effects = Vec::new();
        let mut snooze_until = None;

        match &action {
            CoachActionKind::Snooze { minutes } => {
                let mins = (*minutes).clamp(1, MAX_SNOOZE_MINUTES);
                let until = now + f64::from(mins) * 60.0;
                snooze_until = Some(until);
                let st = self.targets.entry(key).or_default();
                if active.by_meaning {
                    // Afterwards it starts anew.
                    *st = TargetState {
                        distraction_count: st.distraction_count,
                        ..TargetState::default()
                    };
                }
                st.snooze_until = Some(until);
                st.post_snooze_foreground_secs = 0.0;
                st.active_nudge_foreground_secs = 0.0;
                st.awaiting_post_dismiss_check = false;
                st.post_dismiss_foreground_secs = 0.0;
            }
            CoachActionKind::ParkAndClose { note } => {
                self.parked_count += 1;
                let st = self.targets.entry(key).or_default();
                st.accumulated_drift_secs = 0.0;
                st.stage1_emitted = false;
                st.stage2_emitted = false;
                st.active_nudge_foreground_secs = 0.0;
                st.awaiting_post_dismiss_check = false;
                st.post_dismiss_foreground_secs = 0.0;

                let (parking_kind, domain, url, app_id) = match active.target_kind {
                    TargetKind::Domain => (
                        ParkingTargetKind::Tab,
                        Some(active.target_key.clone()),
                        sanitize_parking_url(active.url.as_deref()),
                        None,
                    ),
                    TargetKind::App | TargetKind::Session => (
                        ParkingTargetKind::App,
                        None,
                        None,
                        Some(active.target_key.clone()),
                    ),
                };
                effects.push(CoachEffect::InsertParkingItem(ParkingInsert {
                    session_id: self.session_id.clone(),
                    workflow_tag: self.setup.workflow_tag.clone(),
                    target_kind: parking_kind,
                    title: sanitize_text(
                        if active.title.is_empty() {
                            &active.display_label
                        } else {
                            &active.title
                        },
                        MAX_TITLE_CHARS,
                    ),
                    domain,
                    url,
                    app_id,
                    note: note
                        .as_deref()
                        .map(|n| sanitize_text(n, MAX_PARKING_NOTE_CHARS))
                        .unwrap_or_default(),
                    parked_at: now,
                }));

                if let Some(tab_id) = active.tab_id {
                    let cmd = CoachTabCloseCommand {
                        command_id: self.next_token("close", now),
                        browser: active.browser.clone(),
                        tab_id,
                        domain: active.target_key.clone(),
                    };
                    self.pending_close_tabs.push(cmd.clone());
                    effects.push(CoachEffect::QueueCloseBrowserTab(cmd));
                } else if active.target_kind == TargetKind::App
                    && let Some(pid) = active.pid
                {
                    effects.push(CoachEffect::MinimizeDesktopApp {
                        pid,
                        app_id: active.target_key.clone(),
                    });
                }
            }
            CoachActionKind::BelongsToTask => {
                self.targets.remove(&key);
                if active.by_meaning {
                    let topic = title_topic(&active.title, key.kind, &key.key);
                    self.allowed_titles.extend(topic);
                } else {
                    self.allowed_targets.insert((key.kind, key.key));
                }
            }
            CoachActionKind::Dismiss => {
                // Do not immediately penalize a dismissal; only count it as an
                // active ignore if the user keeps using that distracting target
                // in the foreground past `dismiss_grace_seconds`.
                let st = self.targets.entry(key).or_default();
                st.active_nudge_foreground_secs = 0.0;
                st.awaiting_post_dismiss_check = !active.by_meaning;
                st.post_dismiss_foreground_secs = 0.0;
            }
        }

        effects.push(CoachEffect::LogInterventionResponse(
            InterventionResponseLog {
                id: active.id,
                responded_at: now,
                user_action: action.db_label(),
                snooze_until,
            },
        ));
        let feedback = match action {
            CoachActionKind::BelongsToTask => Some(Feedback::BelongsToTask),
            CoachActionKind::ParkAndClose { .. } => Some(Feedback::Parked),
            CoachActionKind::Snooze { .. } => Some(Feedback::Snoozed),
            CoachActionKind::Dismiss => None,
        };
        if let Some(feedback) = feedback
            && !active.by_meaning
        {
            self.learn(
                active.target_kind,
                &active.target_key,
                feedback,
                now,
                &mut effects,
            );
        }
        let label = &active.display_label;
        match snooze_until {
            Some(until) => {
                let time = format_duration(until - now);
                self.note(now, CoachMood::Watching, format!("{time} more for {label}"));
            }
            None if feedback == Some(Feedback::Parked) => {
                self.note(now, CoachMood::Happy, format!("You parked {label}"));
            }
            None if feedback == Some(Feedback::BelongsToTask) => {
                let told = format!("You told me that {label} belongs to it");
                self.note(now, CoachMood::Happy, told);
            }
            None => {}
        }
        self.pending_intervention = None;
        self.nudge_off_target_focus_secs = 0.0;
        self.visual_state = self.baseline_visual_state();
        Ok(effects)
    }

    /// Close any open interval cleanly when the session ends.
    pub fn finish(&mut self, now: f64) -> Vec<CoachEffect> {
        let mut effects = Vec::new();
        if let Some(open) = self.open_interval.take() {
            effects.push(CoachEffect::CloseInterval(IntervalClose {
                ended_at: now.max(open.started_at),
                dwell_secs: open.dwell_secs.round() as u64,
            }));
        }
        if !self.hard_blocked_domains.is_empty() || !self.hard_blocked_apps.is_empty() {
            self.hard_blocked_domains.clear();
            self.hard_blocked_apps.clear();
            effects.push(CoachEffect::PlanDirty);
        }
        effects
    }

    /// Let the meaning of the title decide what the rules leave open.
    fn consider_meaning(&mut self, scored: &mut DriftScore, title: &str) {
        if !scored.is_open_to_meaning() {
            return;
        }
        let title = sanitize_text(title, MAX_TITLE_CHARS);
        let Some(topic) = title_topic(&title, scored.target_kind, &scored.target_key) else {
            return;
        };
        if self.allowed_titles.contains(&topic) {
            scored.classification = ContextClassification::OnTask;
            scored.scorer_kind = ScorerKind::SessionOverride;
            scored.score = 0.0;
        } else if !scored.consider_meaning(&topic, &mut self.titles, self.strictness) {
            self.unrated_title = Some(topic);
        }
    }

    fn note(&mut self, at: f64, mood: CoachMood, text: impl Into<String>) {
        let text = text.into();
        if self.moments.last().is_some_and(|last| last.text == text) {
            return;
        }
        if self.moments.len() >= MAX_MOMENTS {
            self.moments.remove(0);
        }
        self.moments.push(CoachMoment { at, mood, text });
    }

    /// Say something in a notification.
    fn say(
        &self,
        kind: &'static str,
        title: impl Into<String>,
        advice: &str,
        effects: &mut Vec<CoachEffect>,
    ) {
        effects.push(CoachEffect::EmitEvent {
            kind,
            title: title.into(),
            body: format!("{advice} Your goal: {}", self.setup.intent),
        });
    }

    fn say_words(&self, kind: &'static str, words: CoachWords, effects: &mut Vec<CoachEffect>) {
        self.say(kind, words.line, &words.tip.unwrap_or_default(), effects);
    }

    fn welcome_back(&mut self, now: f64, effects: &mut Vec<CoachEffect>) {
        self.since_break_secs = 0.0;
        self.next_break_hint_secs = BREAK_AFTER_SECS;
        self.note(now, CoachMood::Happy, "You came back from a break");
        if self.pending_intervention.is_none() && self.planned_end_at - now > LAST_SECS {
            self.say_words("coach_welcome_back", welcome_back_words(), effects);
        }
    }

    /// The user is at the computer, and nothing distracts them.
    fn go_on(&mut self, now: f64, dt: f64, effects: &mut Vec<CoachEffect>) {
        let notes = |secs: f64| (secs / STREAK_NOTE_SECS) as u32;
        let had = notes(self.streak_secs);
        self.streak_secs += dt;
        if notes(self.streak_secs) > had {
            let time = format_duration(self.streak_secs);
            let text = format!("{time} without a distraction");
            self.note(now, CoachMood::Happy, text);
        }

        let left = self.planned_end_at - now;
        let is_ending = self.planned_end_at - self.started_at >= MIN_SECS_WITH_LAST
            && (0.0..=LAST_SECS).contains(&left);
        if is_ending && !self.has_announced_end {
            self.has_announced_end = true;
            self.say_words("coach_last_minutes", last_minutes_words(left), effects);
        } else if self.since_break_secs >= self.next_break_hint_secs && left > 2.0 * LAST_SECS {
            self.next_break_hint_secs = self.since_break_secs + BREAK_AGAIN_SECS;
            let words = break_words(self.since_break_secs as u64);
            self.say_words("coach_break", words, effects);
        }
    }

    fn tip_against(&self, key: &DriftKey, now: f64) -> String {
        distraction_tip(Distraction {
            times: self.targets.get(key).map_or(0, |st| st.distraction_count),
            active_secs: self.focus_secs() + self.drift_secs(),
            since_break_secs: self.since_break_secs as u64,
            left_secs: (self.planned_end_at - now).max(0.0) as u64,
        })
    }

    fn learn(
        &mut self,
        kind: TargetKind,
        key: &str,
        feedback: Feedback,
        now: f64,
        effects: &mut Vec<CoachEffect>,
    ) {
        let log = self.scorer.learned.record(kind, key, feedback, now);
        effects.push(CoachEffect::RecordFeedback(log));
    }

    /// Notice when a distraction is more than a glance, also if it is spread over
    /// several targets. The first one is what led away from the task.
    fn track_drift_episode(
        &mut self,
        now: f64,
        dt: f64,
        drifting_to: Option<(&DriftKey, &str)>,
        effects: &mut Vec<CoachEffect>,
    ) {
        let Some((target, label)) = drifting_to else {
            if let Some(episode) = &mut self.drift_episode {
                episode.off_secs += dt;
            }
            let reset_after = self.config.focus_reset_seconds;
            let over = self
                .drift_episode
                .take_if(|episode| episode.off_secs >= reset_after);
            if let Some(over) = over.filter(|it| it.drift_secs >= self.config.grace_seconds) {
                let time = format_duration(over.drift_secs);
                self.note(now, CoachMood::Happy, format!("Back to work after {time}"));
            }
            return;
        };
        let active_secs = self.focus_secs + self.drift_secs;
        let episode = self.drift_episode.get_or_insert_with(|| DriftEpisode {
            target: target.clone(),
            label: label.into(),
            started_at: now,
            after_active_secs: active_secs,
            drift_secs: 0.0,
            off_secs: 0.0,
        });
        let was_a_glance = episode.drift_secs < self.config.grace_seconds;
        episode.drift_secs += dt;
        episode.off_secs = 0.0;
        if was_a_glance && episode.drift_secs >= self.config.grace_seconds {
            effects.push(CoachEffect::LogDriftEntry(DriftEntryLog {
                session_id: self.session_id.clone(),
                target_kind: episode.target.kind,
                target_key: episode.target.key.clone(),
                started_at: episode.started_at,
                after_active_secs: episode.after_active_secs.round() as u64,
            }));
            let (at, text) = (episode.started_at, format!("You went to {}", episode.label));
            self.streak_secs = 0.0;
            self.note(at, CoachMood::Concerned, text);
        }
    }

    fn advance_pending_intervention(
        &mut self,
        now: f64,
        dt: f64,
        current_key: &DriftKey,
        current_class: ContextClassification,
        effects: &mut Vec<CoachEffect>,
    ) {
        let Some(pending) = self.pending_intervention.clone() else {
            return;
        };
        let nudge_key = DriftKey {
            kind: pending.target_kind,
            key: pending.target_key.clone(),
            by_meaning: pending.by_meaning,
        };
        let is_on_task = current_class == ContextClassification::OnTask;
        if *current_key == nudge_key && !is_on_task {
            self.nudge_off_target_focus_secs = 0.0;
            let reached = {
                let st = self.targets.entry(nudge_key.clone()).or_default();
                st.active_nudge_foreground_secs += dt;
                st.active_nudge_foreground_secs >= self.config.stage2_ignore_seconds
            };
            if reached {
                let should_hard_block = {
                    let st = self.targets.entry(nudge_key.clone()).or_default();
                    st.active_nudge_foreground_secs = 0.0;
                    if !pending.by_meaning {
                        st.stage2_ignore_count = st.stage2_ignore_count.saturating_add(1);
                        st.stage2_emitted = false;
                        st.next_stage2_at_secs =
                            Some(st.accumulated_drift_secs + self.config.stage2_rearm_seconds);
                    }
                    st.stage2_ignore_count >= self.config.stage2_max_ignores
                };
                effects.push(CoachEffect::LogInterventionResponse(
                    InterventionResponseLog {
                        id: pending.id.clone(),
                        responded_at: now,
                        user_action: "ignored",
                        snooze_until: None,
                    },
                ));
                self.pending_intervention = None;
                self.note(now, CoachMood::Concerned, "You didn't answer me");
                if should_hard_block {
                    self.escalate_to_hard_block(
                        now,
                        &pending.target_kind,
                        &pending.target_key,
                        &pending.display_label,
                        &pending.title,
                        InterventionTrigger::RepeatedIgnore,
                        effects,
                    );
                }
            }
        } else if is_on_task {
            // User returned to work, maybe on another page of the same site: clear
            // open nudge without an ignore penalty.
            self.nudge_off_target_focus_secs += dt;
            if self.nudge_off_target_focus_secs >= self.config.nudge_return_clear_seconds {
                if let Some(st) = self.targets.get_mut(&nudge_key) {
                    st.active_nudge_foreground_secs = 0.0;
                    st.accumulated_drift_secs = 0.0;
                    st.stage1_emitted = false;
                    st.stage2_emitted = false;
                    st.next_stage2_at_secs = None;
                }
                effects.push(CoachEffect::LogInterventionResponse(
                    InterventionResponseLog {
                        id: pending.id,
                        responded_at: now,
                        user_action: "dismissed",
                        snooze_until: None,
                    },
                ));
                self.pending_intervention = None;
                self.nudge_off_target_focus_secs = 0.0;
            }
        }
        // If user switched to another non-work window, neither advance ignore
        // time nor auto-dismiss — just hold steady.
    }

    fn advance_drift_target(
        &mut self,
        now: f64,
        dt: f64,
        sample: &ContextSample,
        scored: &DriftScore,
        effects: &mut Vec<CoachEffect>,
    ) {
        let key = DriftKey {
            kind: scored.target_kind,
            key: scored.target_key.clone(),
            by_meaning: scored.is_drift_by_meaning(),
        };
        if self.is_hard_blocked(&scored.target_kind, &scored.target_key) {
            self.drift_secs += dt;
            return;
        }

        // Check expired snooze first: only escalates while actively used in foreground.
        let snooze_expired = {
            let st = self.targets.entry(key.clone()).or_default();
            st.off_target_focus_secs = 0.0;
            if let Some(until) = st.snooze_until
                && now >= until
                && !key.by_meaning
            {
                st.post_snooze_foreground_secs += dt;
                st.post_snooze_foreground_secs >= self.config.snooze_expiry_grace_seconds
            } else {
                false
            }
        };
        if snooze_expired {
            self.drift_secs += dt;
            if let Some(st) = self.targets.get_mut(&key) {
                st.snooze_until = None;
                st.post_snooze_foreground_secs = 0.0;
            }
            self.escalate_to_hard_block(
                now,
                &scored.target_kind,
                &scored.target_key,
                &scored.display_label,
                &sample.title,
                InterventionTrigger::SnoozeExpired,
                effects,
            );
            return;
        }

        // Check post-dismiss active foreground continuation.
        let post_dismiss_escalate = {
            let st = self.targets.entry(key.clone()).or_default();
            if st.awaiting_post_dismiss_check {
                st.post_dismiss_foreground_secs += dt;
                if st.post_dismiss_foreground_secs >= self.config.dismiss_grace_seconds {
                    st.awaiting_post_dismiss_check = false;
                    st.post_dismiss_foreground_secs = 0.0;
                    st.stage2_ignore_count = st.stage2_ignore_count.saturating_add(1);
                    st.stage2_emitted = false;
                    st.next_stage2_at_secs =
                        Some(st.accumulated_drift_secs + self.config.stage2_rearm_seconds);
                    st.stage2_ignore_count >= self.config.stage2_max_ignores
                } else {
                    false
                }
            } else {
                false
            }
        };
        if post_dismiss_escalate {
            self.drift_secs += dt;
            self.escalate_to_hard_block(
                now,
                &scored.target_kind,
                &scored.target_key,
                &scored.display_label,
                &sample.title,
                InterventionTrigger::RepeatedIgnore,
                effects,
            );
            return;
        }

        // Accumulate drift time (grace period counts as focus until crossed).
        let (acc, stage1_due, stage2_due) = {
            let st = self.targets.entry(key.clone()).or_default();
            let was_a_glance = st.accumulated_drift_secs < self.config.grace_seconds;
            st.accumulated_drift_secs += dt;
            if was_a_glance && st.accumulated_drift_secs >= self.config.grace_seconds {
                st.distraction_count += 1;
            }
            let stage1_due = !st.stage1_emitted
                && st.accumulated_drift_secs >= self.config.stage1_drift_seconds * scored.patience;
            let stage2_threshold = st
                .next_stage2_at_secs
                .unwrap_or(self.config.stage2_drift_seconds * scored.patience);
            let stage2_due = !st.stage2_emitted
                && self.pending_intervention.is_none()
                && st.accumulated_drift_secs >= stage2_threshold;
            (st.accumulated_drift_secs, stage1_due, stage2_due)
        };

        if acc < self.config.grace_seconds {
            self.focus_secs += dt;
            return;
        }
        self.drift_secs += dt;

        // Stage 1: Ambient drift notification (with cooldown).
        if stage1_due {
            if let Some(st) = self.targets.get_mut(&key) {
                st.stage1_emitted = true;
            }
            if now - self.last_ambient_at >= self.config.ambient_cooldown_seconds {
                self.last_ambient_at = now;
                let id = self.next_token("amb", now);
                effects.push(CoachEffect::LogIntervention(InterventionLog {
                    id,
                    session_id: self.session_id.clone(),
                    stage: InterventionStage::Ambient,
                    trigger: InterventionTrigger::Drift,
                    target_kind: scored.target_kind,
                    target_key: scored.target_key.clone(),
                    title: sanitize_text(&sample.title, MAX_TITLE_CHARS),
                    triggered_at: now,
                }));
                let title = format!("You've drifted to {}", scored.display_label);
                let tip = self.tip_against(&key, now);
                self.say("coach_ambient_drift", title, &tip, effects);
            }
        }

        // Stage 2: Interactive Friction nudge.
        if stage2_due {
            if let Some(st) = self.targets.get_mut(&key) {
                st.stage2_emitted = true;
                st.active_nudge_foreground_secs = 0.0;
            }
            let id = self.next_token("frc", now);
            let title = sanitize_text(&sample.title, MAX_TITLE_CHARS);
            let intervention = CoachIntervention {
                id: id.clone(),
                session_id: self.session_id.clone(),
                stage: InterventionStage::Friction,
                trigger: InterventionTrigger::Drift,
                target_kind: scored.target_kind,
                target_key: scored.target_key.clone(),
                display_label: scored.display_label.clone(),
                title: title.clone(),
                tip: self.tip_against(&key, now),
                by_meaning: key.by_meaning,
                url: sample.url.clone(),
                tab_id: sample.tab_id,
                browser: sample.browser.clone(),
                pid: sample.pid,
                session_intent: self.setup.intent.clone(),
                triggered_at: now,
                snooze_minutes: self.config.default_snooze_minutes,
                in_browser_overlay: sample.source == ContextSource::Browser
                    && sample.supports_browser_overlay,
            };
            let asked = format!("I asked you about {}", scored.display_label);
            self.note(now, CoachMood::Asking, asked);
            self.pending_intervention = Some(intervention);
            self.nudge_off_target_focus_secs = 0.0;
            effects.push(CoachEffect::LogIntervention(InterventionLog {
                id,
                session_id: self.session_id.clone(),
                stage: InterventionStage::Friction,
                trigger: InterventionTrigger::Drift,
                target_kind: scored.target_kind,
                target_key: scored.target_key.clone(),
                title,
                triggered_at: now,
            }));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn escalate_to_hard_block(
        &mut self,
        now: f64,
        target_kind: &TargetKind,
        target_key: &str,
        display_label: &str,
        title: &str,
        trigger: InterventionTrigger,
        effects: &mut Vec<CoachEffect>,
    ) {
        let added = match target_kind {
            TargetKind::Domain => self.hard_blocked_domains.insert(target_key.to_string()),
            TargetKind::App => self.hard_blocked_apps.insert(target_key.to_string()),
            TargetKind::Session => false,
        };
        if !added {
            return;
        }
        self.learn(
            *target_kind,
            target_key,
            Feedback::HardBlocked,
            now,
            effects,
        );
        let id = self.next_token("blk", now);
        effects.push(CoachEffect::LogIntervention(InterventionLog {
            id,
            session_id: self.session_id.clone(),
            stage: InterventionStage::HardBlock,
            trigger,
            target_kind: *target_kind,
            target_key: target_key.to_string(),
            title: sanitize_text(title, MAX_TITLE_CHARS),
            triggered_at: now,
        }));
        let reason = match trigger {
            InterventionTrigger::SnoozeExpired => "The extra time is over.",
            InterventionTrigger::RepeatedIgnore => "You didn't answer me.",
            _ => "It kept you from working.",
        };
        let title = format!("{display_label} is blocked for this session");
        self.say("coach_hard_block", title, reason, effects);
        let blocked = format!("I blocked {display_label} for this session");
        self.note(now, CoachMood::Concerned, blocked);
        effects.push(CoachEffect::PlanDirty);
    }

    fn check_rhythm_ambient(
        &mut self,
        now: f64,
        high_switching: bool,
        tab_spiral: bool,
        effects: &mut Vec<CoachEffect>,
    ) {
        if (!high_switching && !tab_spiral)
            || now - self.last_ambient_at < self.config.ambient_cooldown_seconds
        {
            return;
        }
        self.last_ambient_at = now;
        let (trigger, seen) = if tab_spiral {
            (InterventionTrigger::TabSpiral, "You opened a lot of pages")
        } else {
            (
                InterventionTrigger::HighSwitching,
                "You were jumping around a lot",
            )
        };
        self.note(now, CoachMood::Concerned, seen);
        let words = restless_words(tab_spiral);
        let id = self.next_token("rhy", now);
        effects.push(CoachEffect::LogIntervention(InterventionLog {
            id,
            session_id: self.session_id.clone(),
            stage: InterventionStage::Ambient,
            trigger,
            target_kind: TargetKind::Session,
            target_key: "rhythm".into(),
            title: words.line.clone(),
            triggered_at: now,
        }));
        self.say_words("coach_high_switching", words, effects);
    }

    fn decay_other_targets(&mut self, current_key: &DriftKey, dt: f64) {
        for (key, st) in &mut self.targets {
            if key == current_key {
                continue;
            }
            st.off_target_focus_secs += dt;
            if st.off_target_focus_secs >= self.config.focus_reset_seconds {
                st.accumulated_drift_secs = 0.0;
                st.stage1_emitted = false;
                st.stage2_emitted = false;
                st.next_stage2_at_secs = None;
                st.awaiting_post_dismiss_check = false;
                st.post_dismiss_foreground_secs = 0.0;
                st.post_snooze_foreground_secs = 0.0;
            }
        }
    }

    fn is_hard_blocked(&self, kind: &TargetKind, key: &str) -> bool {
        match kind {
            TargetKind::Domain => self.hard_blocked_domains.contains(key),
            TargetKind::App => self.hard_blocked_apps.contains(key),
            TargetKind::Session => false,
        }
    }

    fn baseline_visual_state(&self) -> CoachVisualState {
        if self.pending_intervention.is_some() {
            CoachVisualState::Friction
        } else if !self.hard_blocked_domains.is_empty() || !self.hard_blocked_apps.is_empty() {
            CoachVisualState::HardBlocked
        } else {
            CoachVisualState::Focused
        }
    }

    fn refresh_visual_state(
        &mut self,
        ambient_after_secs: f64,
        key: &DriftKey,
        effective_class: ContextClassification,
        high_switching: bool,
        tab_spiral: bool,
    ) {
        if self.pending_intervention.is_some() {
            self.visual_state = CoachVisualState::Friction;
            return;
        }
        if effective_class == ContextClassification::Drift {
            let acc = self
                .targets
                .get(key)
                .map_or(0.0, |st| st.accumulated_drift_secs);
            if self.is_hard_blocked(&key.kind, &key.key) {
                self.visual_state = CoachVisualState::HardBlocked;
            } else if acc >= ambient_after_secs {
                self.visual_state = CoachVisualState::AmbientDrift;
            } else {
                self.visual_state = CoachVisualState::Grace;
            }
            return;
        }
        if high_switching || tab_spiral {
            self.visual_state = CoachVisualState::HighSwitching;
            return;
        }
        self.visual_state = self.baseline_visual_state();
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_interval(
        &mut self,
        now: f64,
        dt: f64,
        sample_and_score: Option<(&ContextSample, &DriftScore)>,
        classification: ContextClassification,
        drift_score: f64,
        is_search_query: bool,
        effects: &mut Vec<CoachEffect>,
    ) {
        let next_key = match sample_and_score {
            Some((sample, scored)) => IntervalKey {
                source: sample.source,
                app_id: sample
                    .app_id
                    .as_deref()
                    .and_then(super::model::normalize_app_id),
                domain: if scored.target_kind == TargetKind::Domain {
                    Some(scored.target_key.clone())
                } else {
                    None
                },
                title: sanitize_text(&sample.title, MAX_TITLE_CHARS),
                classification,
            },
            None => IntervalKey {
                source: ContextSource::Desktop,
                app_id: None,
                domain: None,
                title: String::new(),
                classification,
            },
        };

        if let Some(open) = self.open_interval.as_mut()
            && open.key == next_key
        {
            open.dwell_secs += dt;
            return;
        }

        if let Some(prev) = self.open_interval.take() {
            effects.push(CoachEffect::CloseInterval(IntervalClose {
                ended_at: now.max(prev.started_at),
                dwell_secs: prev.dwell_secs.round() as u64,
            }));
        }

        effects.push(CoachEffect::OpenInterval(IntervalOpen {
            session_id: self.session_id.clone(),
            started_at: now,
            source: next_key.source,
            app_id: next_key.app_id.clone(),
            domain: next_key.domain.clone(),
            title: next_key.title.clone(),
            is_search_query,
            classification,
            drift_score,
            scorer_kind: sample_and_score.map_or(ScorerKind::Rules, |(_, s)| s.scorer_kind),
        }));
        self.open_interval = Some(OpenInterval {
            key: next_key,
            started_at: now,
            dwell_secs: dt,
        });
    }
}

//! Daemon-side Adaptive Focus Coach runtime: correlates desktop foreground
//! context and browser companion tab events, drives [`CoachEngine`], persists
//! to `coach.db`, and exposes Stage 3 hard-block overlays to [`crate::state::Plan`].

pub mod db;

use std::collections::BTreeSet;
use std::path::Path;

use deepwork_core::coach::{
    ANY_TAG, CoachActionKind, CoachConfig, CoachEffect, CoachEngine, CoachExtensionState,
    CoachInsights, CoachResetScope, CoachSessionSetup, CoachStatus, CoachStrictness, CoachTabEvent,
    CoachTarget, ContextSample, ContextSource, ContextWeight, MAX_INSIGHT_DAYS, MAX_TITLE_CHARS,
    ParkingItemStatus, ParkingLotItem, PostSessionReview, RatedTitle, RulePin, TargetKind,
    can_have_rule, is_browser_app, normalize_app_id, normalize_domain, normalize_workflow_tag,
    summarize, validate_coach_setup,
};

use self::db::CoachStore;

/// Desktop foreground snapshot resolved by the platform window guard + process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopForeground {
    pub pid: u32,
    pub app_id: String,
    pub title: String,
}

/// Daemon-level event emitted by the Coach runtime to be pushed onto `Daemon::events`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoachDaemonEvent {
    pub kind: &'static str,
    pub title: String,
    pub body: String,
}

/// Result of advancing the Coach runtime on a tick or action.
#[derive(Debug, Default)]
pub struct CoachTickOutcome {
    pub events: Vec<CoachDaemonEvent>,
    pub minimize_pids: Vec<u32>,
    pub plan_dirty: bool,
}

/// How long (seconds) a tab reported by the browser extension counts as the page
/// in front. The extension repeats it every 2 seconds while its window is in front.
const BROWSER_TAB_TTL: f64 = 25.0;

pub struct CoachRuntime {
    store: CoachStore,
    config: CoachConfig,
    engine: Option<CoachEngine>,
    latest_browser_tab: Option<(f64, CoachTabEvent)>,
    next_session_seq: u64,
}

impl CoachRuntime {
    pub fn open(state_dir: &Path, now: f64) -> Result<Self, String> {
        let db_path = state_dir.join("coach.db");
        let store = CoachStore::open(&db_path, now)?;
        Ok(Self::with_store(store, CoachConfig::default()))
    }

    pub fn in_memory() -> Self {
        let store = CoachStore::in_memory().expect("in-memory sqlite");
        Self::with_store(store, CoachConfig::default())
    }

    #[cfg(test)]
    pub(crate) fn with_config(config: CoachConfig) -> Self {
        let store = CoachStore::in_memory().expect("in-memory sqlite");
        Self::with_store(store, config)
    }

    fn with_store(store: CoachStore, config: CoachConfig) -> Self {
        Self {
            store,
            config,
            engine: None,
            latest_browser_tab: None,
            next_session_seq: 1,
        }
    }

    pub fn is_active(&self) -> bool {
        self.engine.is_some()
    }

    pub fn active_session_id(&self) -> Option<&str> {
        self.engine.as_ref().map(CoachEngine::session_id)
    }

    pub fn intent(&self) -> Option<&str> {
        self.engine.as_ref().map(|e| e.setup().intent.as_str())
    }

    pub fn planned_end_at(&self) -> Option<f64> {
        self.engine.as_ref().map(CoachEngine::planned_end_at)
    }

    /// Changes how soon the running session reacts.
    pub fn set_strictness(&mut self, strictness: CoachStrictness) {
        if let Some(engine) = &mut self.engine {
            engine.set_strictness(strictness);
        }
    }

    pub fn hard_blocked_domains(&self) -> Option<&BTreeSet<String>> {
        self.engine
            .as_ref()
            .map(CoachEngine::hard_blocked_domains)
            .filter(|s| !s.is_empty())
    }

    pub fn hard_blocked_apps(&self) -> Option<&BTreeSet<String>> {
        self.engine
            .as_ref()
            .map(CoachEngine::hard_blocked_apps)
            .filter(|s| !s.is_empty())
    }

    fn next_session_id(&mut self, now: f64) -> String {
        let seq = self.next_session_seq;
        self.next_session_seq = self.next_session_seq.wrapping_add(1);
        format!("coach-{:011x}-{seq:04x}", (now * 1000.0) as u64)
    }

    pub fn start_session(
        &mut self,
        setup: CoachSessionSetup,
        now: f64,
        desktop_tracking_available: bool,
    ) -> Result<(CoachStatus, CoachTickOutcome), String> {
        let setup = validate_coach_setup(setup, true).map_err(|e| e.0)?;
        let mut outcome = CoachTickOutcome::default();
        if self.engine.is_some() {
            let (_, stop_outcome) = self.stop_session(now, "stopped")?;
            outcome.merge(stop_outcome);
        }
        let id = self.next_session_id(now);
        let planned_secs = i64::from(setup.duration_minutes) * 60;
        let planned_end_at = now + planned_secs as f64;
        let mut engine =
            CoachEngine::new(id.clone(), setup.clone(), now, planned_end_at, self.config);
        // The coach works without them, too.
        match self.store.weights() {
            Ok(rows) => engine.set_learned(rows),
            Err(e) => eprintln!("deepwork: {e}"),
        }
        let keywords_json =
            serde_json::to_string(engine.intent_keywords()).unwrap_or_else(|_| "[]".into());
        let linked_blocks_json =
            serde_json::to_string(&setup.block_ids).unwrap_or_else(|_| "[]".into());
        self.store.start_session(
            id,
            setup.intent.clone(),
            keywords_json,
            setup.workflow_tag.clone(),
            linked_blocks_json,
            planned_secs,
            now,
        );
        let status = engine.status(now, desktop_tracking_available);
        self.engine = Some(engine);
        outcome.events.push(CoachDaemonEvent {
            kind: "coach_session_started",
            title: "Focus Coach started".into(),
            body: format!("Your goal: {}", setup.intent),
        });
        Ok((status, outcome))
    }

    pub fn stop_session(
        &mut self,
        now: f64,
        reason: &'static str,
    ) -> Result<(Option<PostSessionReview>, CoachTickOutcome), String> {
        let mut outcome = CoachTickOutcome::default();
        let Some(mut engine) = self.engine.take() else {
            return Ok((None, outcome));
        };
        let finish_fx = engine.finish(now);
        self.apply_effects(finish_fx, &mut outcome);

        let (switch_count, peak_spm, peak_at) = engine.peak_rhythm(now);
        let session_id = engine.session_id().to_string();
        let intent = engine.setup().intent.clone();
        self.store.finish_session(
            session_id.clone(),
            now.max(engine.started_at()),
            reason,
            engine.focus_secs(),
            engine.drift_secs(),
            engine.idle_secs(),
            switch_count,
            peak_spm,
            peak_at,
        );
        // Querying the review on the same FIFO worker guarantees all prior
        // writes (including finish_session and parked items) are committed first.
        let review = self.store.build_review(Some(session_id.clone()), None)?;
        if reason != "daemon_restart" {
            outcome.events.push(CoachDaemonEvent {
                kind: "coach_session_ended",
                title: "Focus Coach session ended".into(),
                body: format!("{session_id}|{intent}"),
            });
        }
        Ok((review, outcome))
    }

    /// Advance the active Coach session by `dt` seconds.
    pub fn tick(
        &mut self,
        now: f64,
        dt: f64,
        user_active: bool,
        desktop_fg: Option<&DesktopForeground>,
    ) -> CoachTickOutcome {
        let mut outcome = CoachTickOutcome::default();
        if let Some(engine) = &self.engine
            && now >= engine.planned_end_at()
        {
            if let Ok((_, stop_outcome)) = self.stop_session(now, "completed") {
                outcome.merge(stop_outcome);
            }
            return outcome;
        }
        let sample = self.correlate_sample(now, desktop_fg);
        let Some(engine) = self.engine.as_mut() else {
            return outcome;
        };
        let effects = engine.tick(now, dt, user_active, sample.as_ref());
        self.apply_effects(effects, &mut outcome);
        outcome
    }

    /// Remember the tab for the next [`Self::tick`]. Only the tick knows whether the
    /// browser is in front and someone is using the computer, so nothing counts here.
    pub fn record_tab_event(
        &mut self,
        event: CoachTabEvent,
        now: f64,
    ) -> Option<CoachExtensionState> {
        let state = self.extension_state(event.browser.as_deref());
        self.latest_browser_tab = Some((now, event));
        state
    }

    pub fn handle_action(
        &mut self,
        intervention_id: &str,
        action: CoachActionKind,
        browser: Option<&str>,
        now: f64,
    ) -> Result<(Option<CoachExtensionState>, CoachTickOutcome), String> {
        let Some(engine) = self.engine.as_mut() else {
            return Err("No active Focus Coach session".into());
        };
        let effects = engine.handle_action(now, intervention_id, action)?;
        let mut outcome = CoachTickOutcome::default();
        self.apply_effects(effects, &mut outcome);
        let ext_state = self.engine.as_ref().map(|e| e.extension_state(browser));
        Ok((ext_state, outcome))
    }

    pub fn ack_close_tab(&mut self, command_id: &str) -> bool {
        if let Some(engine) = self.engine.as_mut() {
            engine.ack_close_tab(command_id);
            true
        } else {
            false
        }
    }

    pub fn status(&mut self, now: f64, desktop_tracking_available: bool) -> Option<CoachStatus> {
        self.engine
            .as_mut()
            .map(|e| e.status(now, desktop_tracking_available))
    }

    pub fn extension_state(&self, browser: Option<&str>) -> Option<CoachExtensionState> {
        self.engine.as_ref().map(|e| e.extension_state(browser))
    }

    pub fn review(
        &self,
        session_id: Option<String>,
        mark_shown_at: Option<f64>,
    ) -> Result<Option<PostSessionReview>, String> {
        self.store.build_review(session_id, mark_shown_at)
    }

    pub fn parking_lot(&self, include_archived: bool) -> Result<Vec<ParkingLotItem>, String> {
        let active = self.active_session_id().map(str::to_string);
        self.store.list_parking_lot(include_archived, active)
    }

    pub fn update_parking_status(
        &self,
        id: i64,
        status: ParkingItemStatus,
    ) -> Result<bool, String> {
        self.store.update_parking_status(id, status)
    }

    pub fn delete_parking_item(&self, id: i64) -> Result<bool, String> {
        self.store.delete_parking_item(id)
    }

    pub fn reset_data(
        &mut self,
        scope: CoachResetScope,
        now: f64,
    ) -> Result<CoachTickOutcome, String> {
        let mut outcome = CoachTickOutcome::default();
        if matches!(scope, CoachResetScope::All) && self.engine.is_some() {
            let (_, stop_outcome) = self.stop_session(now, "stopped")?;
            outcome.merge(stop_outcome);
        }
        self.store.reset_data(scope)?;
        self.reload_rules()?;
        Ok(outcome)
    }

    pub fn insights(&self, days: u32, now: f64) -> Result<CoachInsights, String> {
        let days = days.clamp(1, MAX_INSIGHT_DAYS);
        let since = now - f64::from(days) * 86_400.0;
        let (sessions, entries) = self.store.insight_records(since)?;
        Ok(summarize(days, sessions, entries))
    }

    pub fn rules(&self) -> Result<Vec<ContextWeight>, String> {
        self.store.weights()
    }

    /// Set or remove the user's own rule for a website or an app.
    pub fn pin_rule(
        &mut self,
        workflow_tag: &str,
        target: CoachTarget,
        pin: Option<RulePin>,
        now: f64,
    ) -> Result<(), String> {
        let (tag, target) = normalize_rule(workflow_tag, target)?;
        if pin.is_some() && !can_have_rule(target.kind, &target.key) {
            return Err(format!("Focus Coach doesn't watch {}", target.key));
        }
        self.store.pin_weight(tag, target.clone(), pin, now)?;
        self.reload_rules()?;
        if pin == Some(RulePin::Deny)
            && let Some(engine) = &mut self.engine
        {
            engine.disallow(&target);
        }
        Ok(())
    }

    /// Forget a rule and the answers it was learned from.
    pub fn forget_rule(&mut self, workflow_tag: &str, target: CoachTarget) -> Result<bool, String> {
        let (tag, target) = normalize_rule(workflow_tag, target)?;
        let forgotten = self.store.forget_weight(tag, target)?;
        self.reload_rules()?;
        Ok(forgotten)
    }

    /// Take the rating of a title for the running session. The answer is what to rate next.
    pub fn rate_title(
        &mut self,
        session_id: &str,
        rated: Option<RatedTitle>,
    ) -> Result<Option<String>, String> {
        let running = self.engine.as_mut();
        let Some(engine) = running.filter(|engine| engine.session_id() == session_id) else {
            return Err("This Focus Coach session is over".into());
        };
        // Only shorter titles are requested.
        let rated = rated.filter(|rated| rated.title.chars().count() <= MAX_TITLE_CHARS);
        Ok(engine.rate_title(rated))
    }

    /// Changed rules apply to the running session, too.
    fn reload_rules(&mut self) -> Result<(), String> {
        if let Some(engine) = &mut self.engine {
            engine.set_learned(self.store.weights()?);
        }
        Ok(())
    }

    pub fn shutdown(&mut self, now: f64) {
        if self.engine.is_some() {
            let _ = self.stop_session(now, "daemon_restart");
        }
        self.store.flush();
    }

    fn correlate_sample(
        &self,
        now: f64,
        desktop_fg: Option<&DesktopForeground>,
    ) -> Option<ContextSample> {
        let tab = self
            .latest_browser_tab
            .as_ref()
            .filter(|(ts, _)| (now - ts).abs() <= BROWSER_TAB_TTL)
            .map(|(_, tab)| tab);
        if let Some(fg) = desktop_fg {
            if is_browser_app(&fg.app_id)
                && let Some(tab) = tab
            {
                return Some(sample_from_tab(tab, Some(fg.pid)));
            }
            return Some(ContextSample {
                source: ContextSource::Desktop,
                app_id: normalize_app_id(&fg.app_id).or_else(|| Some(fg.app_id.clone())),
                domain: None,
                url: None,
                title: fg.title.clone(),
                tab_id: None,
                browser: None,
                pid: Some(fg.pid),
                supports_browser_overlay: false,
            });
        }
        // Fallback when OS desktop tracking is unavailable (e.g. Wayland):
        // rely on companion browser extension telemetry.
        tab.map(|tab| sample_from_tab(tab, None))
    }

    fn apply_effects(&mut self, effects: Vec<CoachEffect>, outcome: &mut CoachTickOutcome) {
        for fx in effects {
            match fx {
                CoachEffect::OpenInterval(open) => self.store.open_interval(open),
                CoachEffect::CloseInterval(close) => self.store.close_interval(close),
                CoachEffect::LogIntervention(log) => self.store.log_intervention(log),
                CoachEffect::LogInterventionResponse(resp) => {
                    self.store.log_intervention_response(resp)
                }
                CoachEffect::InsertParkingItem(item) => self.store.insert_parking_item(item),
                CoachEffect::RecordFeedback(log) => self.store.record_feedback(log),
                CoachEffect::LogDriftEntry(entry) => self.store.log_drift_entry(entry),
                CoachEffect::EmitEvent { kind, title, body } => {
                    outcome.events.push(CoachDaemonEvent { kind, title, body });
                }
                CoachEffect::QueueCloseBrowserTab(_) => {
                    // Already stored inside CoachEngine::pending_close_tabs and
                    // served to the extension via CoachExtensionState.
                }
                CoachEffect::MinimizeDesktopApp { pid, .. } => {
                    outcome.minimize_pids.push(pid);
                }
                CoachEffect::PlanDirty => {
                    outcome.plan_dirty = true;
                }
            }
        }
    }
}

impl CoachTickOutcome {
    pub fn merge(&mut self, other: Self) {
        self.events.extend(other.events);
        self.minimize_pids.extend(other.minimize_pids);
        self.plan_dirty |= other.plan_dirty;
    }
}

fn normalize_rule(
    workflow_tag: &str,
    target: CoachTarget,
) -> Result<(String, CoachTarget), String> {
    let tag = normalize_workflow_tag(Some(workflow_tag)).map_err(|e| e.0)?;
    let key = match target.kind {
        TargetKind::Domain => normalize_domain(&target.key),
        TargetKind::App => normalize_app_id(&target.key),
        TargetKind::Session => None,
    };
    let key = key.ok_or("A rule needs a website or an app")?;
    let target = CoachTarget { key, ..target };
    Ok((tag.unwrap_or_else(|| ANY_TAG.into()), target))
}

fn sample_from_tab(tab: &CoachTabEvent, pid: Option<u32>) -> ContextSample {
    let browser_name = tab.browser.clone();
    let supports_browser_overlay = browser_name.as_deref().is_some_and(|b| {
        matches!(
            b.to_ascii_lowercase().as_str(),
            "firefox" | "gecko" | "librewolf" | "zen"
        )
    });
    ContextSample {
        source: ContextSource::Browser,
        app_id: browser_name.as_deref().and_then(normalize_app_id),
        domain: normalize_domain(&tab.domain),
        url: tab.url.clone(),
        title: tab.title.clone(),
        tab_id: Some(tab.tab_id),
        browser: browser_name,
        pid,
        supports_browser_overlay,
    }
}

#[cfg(test)]
mod tests;

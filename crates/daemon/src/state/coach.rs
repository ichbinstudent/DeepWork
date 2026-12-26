//! Daemon state integration for the Adaptive Focus Coach.

use std::collections::BTreeSet;
use std::sync::MutexGuard;

use deepwork_core::Held;
use deepwork_core::coach::{
    CoachActionKind, CoachExtensionState, CoachInsights, CoachResetScope, CoachSessionSetup,
    CoachStatus, CoachTabEvent, CoachTarget, ContextWeight, ParkingItemStatus, ParkingLotItem,
    PostSessionReview, RatedTitle, RulePin,
};

use crate::coach::{CoachRuntime, CoachTickOutcome, DesktopForeground};

use super::{Daemon, R};

impl Daemon {
    pub(crate) fn set_coach(&mut self, runtime: CoachRuntime) {
        *self.coach.lock().held() = Some(runtime);
    }

    fn coach_guard(&self) -> MutexGuard<'_, Option<CoachRuntime>> {
        let mut guard = self.coach.lock().held();
        if guard.is_none() {
            *guard = Some(CoachRuntime::in_memory());
        }
        guard
    }

    pub fn is_coach_active(&self) -> bool {
        self.coach
            .lock()
            .held()
            .as_ref()
            .is_some_and(CoachRuntime::is_active)
    }

    pub(super) fn coach_hard_blocks(
        &self,
    ) -> (
        BTreeSet<String>,
        BTreeSet<String>,
        Option<f64>,
        Option<String>,
    ) {
        let guard = self.coach.lock().held();
        let Some(rt) = guard.as_ref().filter(|rt| rt.is_active()) else {
            return (BTreeSet::new(), BTreeSet::new(), None, None);
        };
        (
            rt.hard_blocked_domains().cloned().unwrap_or_default(),
            rt.hard_blocked_apps().cloned().unwrap_or_default(),
            rt.planned_end_at(),
            rt.intent().map(str::to_string),
        )
    }

    pub(super) fn coach_status(&self, now: f64) -> Option<CoachStatus> {
        let mut guard = self.coach.lock().held();
        guard.as_mut()?.status(now, self.caps.foreground_context)
    }

    pub(super) fn coach_extension_state(
        &self,
        browser: Option<&str>,
    ) -> Option<CoachExtensionState> {
        let guard = self.coach.lock().held();
        guard.as_ref()?.extension_state(browser)
    }

    fn apply_coach_outcome(&mut self, now: f64, outcome: CoachTickOutcome) -> Vec<u32> {
        for ev in outcome.events {
            self.push_event(now, ev.kind, ev.title, ev.body);
        }
        if outcome.plan_dirty {
            self.plan_dirty = true;
        }
        outcome.minimize_pids
    }

    pub(super) fn start_coach_session(
        &mut self,
        setup: CoachSessionSetup,
        now: f64,
    ) -> R<CoachStatus> {
        let setup = deepwork_core::coach::validate_coach_setup(setup, true)?;
        if !setup.block_ids.is_empty() {
            self.start_blocks(&setup.block_ids, setup.duration_minutes, None, now)?;
        }
        let desktop_ok = self.caps.foreground_context;
        let (status, outcome) = {
            let mut guard = self.coach_guard();
            guard
                .as_mut()
                .expect("initialized")
                .start_session(setup, now, desktop_ok)?
        };
        self.apply_coach_outcome(now, outcome);
        Ok(status)
    }

    pub(super) fn attach_coach_session(
        &mut self,
        mut setup: CoachSessionSetup,
        block_ids: Vec<String>,
        minutes: u32,
        now: f64,
    ) -> R<()> {
        if setup.duration_minutes == 0 {
            setup.duration_minutes = minutes;
        }
        if setup.block_ids.is_empty() {
            setup.block_ids = block_ids;
        }
        let desktop_ok = self.caps.foreground_context;
        let (_, outcome) = {
            let mut guard = self.coach_guard();
            guard
                .as_mut()
                .expect("initialized")
                .start_session(setup, now, desktop_ok)?
        };
        self.apply_coach_outcome(now, outcome);
        Ok(())
    }

    pub(super) fn stop_coach_session(&mut self, now: f64) -> R<Option<PostSessionReview>> {
        let (review, outcome) = {
            let mut guard = self.coach_guard();
            guard
                .as_mut()
                .expect("initialized")
                .stop_session(now, "stopped")?
        };
        self.apply_coach_outcome(now, outcome);
        Ok(review)
    }

    pub(super) fn coach_action(
        &mut self,
        intervention_id: &str,
        action: CoachActionKind,
        now: f64,
    ) -> R<bool> {
        let (_, outcome) = {
            let mut guard = self.coach_guard();
            guard.as_mut().expect("initialized").handle_action(
                intervention_id,
                action,
                None,
                now,
            )?
        };
        let minimize = self.apply_coach_outcome(now, outcome);
        self.pending_minimize_pids.extend(minimize);
        Ok(true)
    }

    pub(super) fn coach_review(
        &self,
        session_id: Option<String>,
        now: f64,
    ) -> R<Option<PostSessionReview>> {
        let guard = self.coach_guard();
        Ok(guard
            .as_ref()
            .expect("initialized")
            .review(session_id, Some(now))?)
    }

    pub(super) fn coach_parking_lot(&self, include_archived: bool) -> R<Vec<ParkingLotItem>> {
        let guard = self.coach_guard();
        Ok(guard
            .as_ref()
            .expect("initialized")
            .parking_lot(include_archived)?)
    }

    pub(super) fn coach_update_parking_item(&self, id: i64, status: ParkingItemStatus) -> R<bool> {
        let guard = self.coach_guard();
        Ok(guard
            .as_ref()
            .expect("initialized")
            .update_parking_status(id, status)?)
    }

    pub(super) fn coach_delete_parking_item(&self, id: i64) -> R<bool> {
        let guard = self.coach_guard();
        Ok(guard
            .as_ref()
            .expect("initialized")
            .delete_parking_item(id)?)
    }

    pub(super) fn coach_reset_data(&mut self, scope: CoachResetScope, now: f64) -> R<bool> {
        let outcome = {
            let mut guard = self.coach_guard();
            guard
                .as_mut()
                .expect("initialized")
                .reset_data(scope, now)?
        };
        self.apply_coach_outcome(now, outcome);
        Ok(true)
    }

    pub(super) fn coach_insights(&self, days: u32, now: f64) -> R<CoachInsights> {
        let guard = self.coach_guard();
        Ok(guard.as_ref().expect("initialized").insights(days, now)?)
    }

    pub(super) fn coach_rules(&self) -> R<Vec<ContextWeight>> {
        Ok(self.coach_guard().as_ref().expect("initialized").rules()?)
    }

    pub(super) fn coach_pin_rule(
        &self,
        workflow_tag: &str,
        target: CoachTarget,
        pin: Option<RulePin>,
        now: f64,
    ) -> R<bool> {
        let mut guard = self.coach_guard();
        let runtime = guard.as_mut().expect("initialized");
        runtime.pin_rule(workflow_tag, target, pin, now)?;
        Ok(true)
    }

    pub(super) fn coach_forget_rule(&self, workflow_tag: &str, target: CoachTarget) -> R<bool> {
        let mut guard = self.coach_guard();
        let runtime = guard.as_mut().expect("initialized");
        Ok(runtime.forget_rule(workflow_tag, target)?)
    }

    pub(super) fn coach_rate_title(
        &self,
        session_id: &str,
        rated: Option<RatedTitle>,
    ) -> R<Option<String>> {
        let mut guard = self.coach_guard();
        let runtime = guard.as_mut().expect("initialized");
        Ok(runtime.rate_title(session_id, rated)?)
    }

    pub(super) fn extension_coach_tab_event(
        &mut self,
        event: CoachTabEvent,
        now: f64,
    ) -> Option<CoachExtensionState> {
        self.extension()
            .record_heartbeat(event.browser.as_deref(), event.version.as_deref(), now);
        self.coach_guard()
            .as_mut()
            .expect("initialized")
            .record_tab_event(event, now)
    }

    pub(super) fn extension_coach_action(
        &mut self,
        intervention_id: &str,
        action: CoachActionKind,
        browser: Option<&str>,
        version: Option<&str>,
        now: f64,
    ) -> R<Option<CoachExtensionState>> {
        self.extension().record_heartbeat(browser, version, now);
        let (state, outcome) = {
            let mut guard = self.coach_guard();
            guard.as_mut().expect("initialized").handle_action(
                intervention_id,
                action,
                browser,
                now,
            )?
        };
        let minimize = self.apply_coach_outcome(now, outcome);
        self.pending_minimize_pids.extend(minimize);
        Ok(state)
    }

    pub(super) fn extension_coach_ack_close(
        &mut self,
        command_id: &str,
        browser: Option<&str>,
        version: Option<&str>,
        now: f64,
    ) -> bool {
        self.extension().record_heartbeat(browser, version, now);
        let mut guard = self.coach_guard();
        guard
            .as_mut()
            .expect("initialized")
            .ack_close_tab(command_id)
    }

    /// Advance the active Focus Coach session on the daemon tick loop and
    /// return any desktop PIDs to minimize.
    pub fn tick_coach(
        &mut self,
        now: f64,
        mono_dt: f64,
        user_active: bool,
        desktop_fg: Option<&DesktopForeground>,
    ) -> Vec<u32> {
        let outcome = {
            let mut guard = self.coach.lock().held();
            let Some(rt) = guard.as_mut().filter(|rt| rt.is_active()) else {
                return std::mem::take(&mut self.pending_minimize_pids);
            };
            rt.set_strictness(self.p.settings.coach_strictness);
            rt.tick(now, mono_dt, user_active, desktop_fg)
        };
        let mut minimize = std::mem::take(&mut self.pending_minimize_pids);
        minimize.extend(self.apply_coach_outcome(now, outcome));
        minimize
    }

    pub fn shutdown_coach(&mut self, now: f64) {
        if let Some(rt) = self.coach.lock().held().as_mut() {
            rt.shutdown(now);
        }
    }
}

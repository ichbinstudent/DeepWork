use deepwork_core::model::random_text;
#[cfg(test)]
use deepwork_core::model::{hash_password, verify_password};
use deepwork_core::protocol::{Request, Response};
use serde::Serialize;

#[cfg(test)]
use super::UnlockStep;
use super::{Daemon, R, wrap};

impl Daemon {
    /// Answers requests that only read, under a shared lock. The caller has to
    /// check the time zone first (see [`Self::needs_zone_update`]).
    pub fn handle_read_to_wire(&self, req: &Request, now: f64) -> Option<Vec<u8>> {
        self.pin();
        Some(match req {
            Request::Ping => encode_ok_wire(deepwork_core::VERSION),
            Request::Status {
                known_config_version,
            } => encode_ok_wire(self.status_for(now, *known_config_version)),
            Request::Events { since } => {
                let new = self.events.iter().filter(|e| e.seq > *since);
                encode_ok_wire(new.collect::<Vec<_>>())
            }
            Request::Stats {
                days,
                start_date,
                end_date,
                block_id,
            } => {
                let range = [start_date.as_deref(), end_date.as_deref()];
                encode_ok_wire(self.query_stats(*days, range, block_id.as_deref(), now))
            }
            Request::SessionHistory {
                start_date,
                end_date,
                block_id,
                query,
                offset,
                limit,
            } => {
                let range = [start_date.as_deref(), end_date.as_deref()];
                let (block, query) = (block_id.as_deref(), query.as_deref());
                encode_ok_wire(self.query_session_history(range, block, query, *offset, *limit))
            }
            Request::ExportConfig { include_stats } => self.export_config_wire(*include_stats, now),
            Request::ExtensionState { browser, version } => {
                let (browser, version) = (browser.as_deref(), version.as_deref());
                encode_ok_wire(self.extension_state(now, browser, version))
            }
            Request::ExtensionBlockRendered {
                host,
                browser,
                version,
            } => {
                let (browser, version) = (browser.as_deref(), version.as_deref());
                self.record_extension_block_rendered(host, browser, version, now);
                encode_ok_wire(true)
            }
            Request::CoachReview { session_id } => {
                encode(self.coach_review(session_id.clone(), now))
            }
            Request::CoachParkingLot { include_archived } => {
                encode(self.coach_parking_lot(*include_archived))
            }
            Request::CoachUpdateParkingItem { id, status } => {
                encode(self.coach_update_parking_item(*id, *status))
            }
            Request::CoachDeleteParkingItem { id } => encode(self.coach_delete_parking_item(*id)),
            Request::CoachInsights { days } => encode(self.coach_insights(*days, now)),
            Request::CoachRules => encode(self.coach_rules()),
            Request::CoachPinRule {
                workflow_tag,
                target,
                pin,
            } => encode(self.coach_pin_rule(workflow_tag, target.clone(), *pin, now)),
            Request::CoachForgetRule {
                workflow_tag,
                target,
            } => encode(self.coach_forget_rule(workflow_tag, target.clone())),
            Request::SyncState { known_config_tag } if !self.p.store_id.is_empty() => {
                encode_ok_wire(self.sync_state(known_config_tag.as_deref(), now))
            }
            Request::CoachRateTitle { session_id, rated } => {
                encode(self.coach_rate_title(session_id, rated.clone()))
            }
            _ => return None,
        })
    }

    /// The whole way of a request for unit tests, passwords included. The
    /// server hashes those without holding the lock.
    #[cfg(test)]
    pub fn handle_to_wire(&mut self, mut req: Request, now: f64) -> Vec<u8> {
        self.follow_system_zone(now);
        if let Request::Unlock {
            id,
            response,
            scope,
        } = &req
        {
            return wire(&match self.begin_unlock(id, response, *scope, now) {
                UnlockStep::Done(answer) => answer,
                UnlockStep::VerifyPassword { hash } => {
                    let matched = verify_password(response, &hash);
                    self.finish_password_unlock(id, &hash, matched, *scope, now)
                }
            });
        }
        let hash = take_non_empty_password(&mut req).map(|p| hash_password(&p));
        self.handle_prehashed(req, hash, now)
    }

    #[cfg(test)]
    pub fn handle(&mut self, req: Request, now: f64) -> Response {
        let wire = self.handle_to_wire(req, now);
        serde_json::from_slice(&wire).unwrap_or_else(|e| Response::err(e.to_string()))
    }

    /// Answers a request whose password (if any) was hashed without holding the
    /// lock. The caller already ran [`Self::sync_clock_and_zone`] for `now`.
    pub(crate) fn handle_prehashed(
        &mut self,
        req: Request,
        password_hash: Option<String>,
        now: f64,
    ) -> Vec<u8> {
        if let Some(answer) = self.handle_read_to_wire(&req, now) {
            return answer;
        }
        match req {
            Request::UpdateSessionNote { id, note } => encode(self.update_session_note(&id, &note)),
            Request::CreateBlock { config, .. } => encode(self.create(config, password_hash, now)),
            Request::UpdateBlock { id, config, .. } => {
                encode(self.update(&id, config, password_hash, now))
            }
            Request::DeleteBlock { id } => encode(self.delete(&id, now)),
            Request::CreateCustomList { list } => encode(self.create_custom_list(list)),
            Request::UpdateCustomList {
                id,
                list,
                merge_only,
            } => encode(self.update_custom_list(&id, list, merge_only, now)),
            Request::DeleteCustomList { id } => encode(self.delete_custom_list(&id, now)),
            Request::StartBlock {
                id,
                minutes,
                pomodoro,
                coach,
            } => encode(self.start(&id, minutes, pomodoro, coach, now)),
            Request::StartBlocks {
                ids,
                minutes,
                coach,
            } => encode(self.start_blocks(&ids, minutes, coach, now)),
            Request::StartCoachSession { setup } => encode(self.start_coach_session(setup, now)),
            Request::StopCoachSession => encode(self.stop_coach_session(now)),
            Request::CoachAction {
                intervention_id,
                action,
            } => encode(self.coach_action(&intervention_id, action, now)),
            Request::CoachResetData { scope } => encode(self.coach_reset_data(scope, now)),
            Request::ExtensionCoachTabEvent { event } => {
                encode_ok_wire(self.extension_coach_tab_event(event, now))
            }
            Request::ExtensionCoachAction {
                intervention_id,
                action,
                browser,
                version,
            } => encode(self.extension_coach_action(
                &intervention_id,
                action,
                browser.as_deref(),
                version.as_deref(),
                now,
            )),
            Request::ExtensionCoachAckClose {
                command_id,
                browser,
                version,
            } => encode_ok_wire(self.extension_coach_ack_close(
                &command_id,
                browser.as_deref(),
                version.as_deref(),
                now,
            )),
            Request::ScheduleSession {
                id,
                start_ts,
                end_ts,
            } => encode(self.schedule_session(&id, start_ts, end_ts, now)),
            Request::CancelScheduledSession { id, start_ts } => {
                encode(self.cancel_scheduled_session(&id, start_ts, now))
            }
            Request::StopBlock { id } => encode(self.stop(&id, now)),
            Request::CancelExit { id } => encode(self.cancel_exit(&id)),
            Request::ExtendExit { id } => encode(self.extend_exit(&id, now)),
            Request::UnlockChallenge { id, scope } => encode(self.challenge(&id, scope, now)),
            Request::RequestCooldownUnlock { id } => encode(self.request_cooldown_unlock(&id, now)),
            Request::CancelCooldownUnlock { id } => encode(self.cancel_cooldown_unlock(&id)),
            Request::ExtendCooldownUnlock { id } => encode(self.extend_cooldown_unlock(&id, now)),
            Request::TakeBreak { id, minutes } => encode(self.take_break(&id, minutes, now)),
            Request::EndBreak { id } => encode(self.end_break(&id, now)),
            Request::PauseSchedule { id, until } => encode(self.pause_schedule(&id, until, now)),
            Request::SkipNextSchedule { id } => encode(self.skip_next_schedule(&id, now)),
            Request::ResumeSchedule { id } => encode(self.resume_schedule(&id)),
            Request::Freeze { minutes } => encode(self.freeze(minutes, now)),
            Request::SkipNextFreeze => encode(self.skip_next_freeze(now)),
            Request::ResumeFreezeSchedule => encode(self.resume_freeze_schedule()),
            Request::SetSettings { settings } => encode(self.set_settings(settings, now)),
            Request::ImportConfig {
                bundle,
                mode,
                import_stats,
            } => encode(self.import_config(bundle, mode, import_stats, now)),
            Request::SyncState { known_config_tag } => {
                self.p.store_id = random_text(16);
                self.config_dirty = true;
                encode_ok_wire(self.sync_state(known_config_tag.as_deref(), now))
            }
            Request::SyncApply { change } => encode(self.sync_apply(change, now)),
            Request::DismissStateRecovery => {
                self.state_recovery = None;
                encode_ok_wire(())
            }
            Request::Ping
            | Request::Status { .. }
            | Request::Events { .. }
            | Request::Stats { .. }
            | Request::SessionHistory { .. }
            | Request::ExportConfig { .. }
            | Request::ExtensionState { .. }
            | Request::ExtensionBlockRendered { .. }
            | Request::CoachReview { .. }
            | Request::CoachParkingLot { .. }
            | Request::CoachUpdateParkingItem { .. }
            | Request::CoachDeleteParkingItem { .. }
            | Request::CoachInsights { .. }
            | Request::CoachRules
            | Request::CoachPinRule { .. }
            | Request::CoachForgetRule { .. }
            | Request::CoachRateTitle { .. }
            | Request::Unlock { .. } => unreachable!("answered before"),
        }
    }
}

/// An answer as it's sent: a line of JSON.
pub(crate) fn wire(answer: &impl Serialize) -> Vec<u8> {
    let mut out = serde_json::to_vec(answer).unwrap_or_default();
    out.push(b'\n');
    out
}

pub(crate) fn encode_ok_wire<T: Serialize>(data: T) -> Vec<u8> {
    wire(&Response::typed_ok(data))
}

pub(super) fn encode<T: Serialize>(result: R<T>) -> Vec<u8> {
    match result {
        Ok(data) => encode_ok_wire(data),
        Err(e) => wire(&wrap::<()>(Err(e))),
    }
}

/// Remove and return a non-empty password from requests that carry one,
/// clearing the field to `None` even when it was `Some("")`.
pub(crate) fn take_non_empty_password(req: &mut Request) -> Option<String> {
    match req {
        Request::CreateBlock { password, .. } | Request::UpdateBlock { password, .. } => {
            password.take().filter(|p| !p.is_empty())
        }
        _ => None,
    }
}

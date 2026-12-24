#[cfg(test)]
use deepwork_core::model::{hash_password, verify_password};
use deepwork_core::protocol::{Request, Response};
use serde::Serialize;

use super::{Daemon, R, UnlockStep};

impl Daemon {
    fn dispatch_read_wire(&self, req: &Request, now: f64) -> Option<(bool, Vec<u8>)> {
        match req {
            Request::Ping => Some(encode_ok(deepwork_core::VERSION)),
            Request::Status {
                known_config_version,
            } => Some(encode_ok(self.status_wire(now, *known_config_version))),
            Request::Events { since } => Some(encode_ok(
                self.events
                    .iter()
                    .filter(|e| e.seq > *since)
                    .collect::<Vec<_>>(),
            )),
            Request::Stats {
                days,
                start_date,
                end_date,
                block_id,
            } => Some(encode_ok(self.query_stats(
                *days,
                start_date.as_deref(),
                end_date.as_deref(),
                block_id.as_deref(),
                now,
            ))),
            Request::SessionHistory {
                start_date,
                end_date,
                block_id,
                query,
                offset,
                limit,
            } => Some(encode_ok(self.query_session_history(
                start_date.as_deref(),
                end_date.as_deref(),
                block_id.as_deref(),
                query.as_deref(),
                *offset,
                *limit,
            ))),
            Request::ExportConfig { include_stats } => {
                Some(self.export_config_wire(*include_stats, now))
            }
            Request::ExtensionState { browser, version } => Some(encode_ok(self.extension_state(
                now,
                browser.as_deref(),
                version.as_deref(),
            ))),
            Request::ExtensionBlockRendered {
                host,
                browser,
                version,
            } => {
                self.record_extension_block_rendered(
                    host,
                    browser.as_deref(),
                    version.as_deref(),
                    now,
                );
                Some(encode_ok(true))
            }
            _ => None,
        }
    }

    /// Answer read-only requests under a shared read lock and serialize the
    /// response directly to newline-delimited JSON bytes without building an
    /// intermediate `serde_json::Value`. Caller must ensure the current time
    /// zone has been pinned and checked with [`Self::needs_zone_update`].
    pub fn handle_read_to_wire(&self, req: &Request, now: f64) -> Option<Vec<u8>> {
        let (_, mut wire) = self.dispatch_read_wire(req, now)?;
        wire.push(b'\n');
        Some(wire)
    }

    // ------------------------------------------------------------------ requests

    /// Direct wire-level request handler for unit tests (hashes/verifies inline
    /// without holding an external lock). IPC connections must use
    /// [`Self::handle_read_to_wire`], `Self::handle_prehashed_to_wire_synced`, and
    /// `Self::begin_unlock_synced` / `Self::finish_password_unlock_synced` so PBKDF2 never
    /// runs under the lock.
    #[cfg(test)]
    pub fn handle_to_wire(&mut self, req: Request, now: f64) -> Vec<u8> {
        match req {
            Request::Unlock {
                id,
                response,
                scope,
            } => {
                self.follow_zone(now);
                let resp = match self.begin_unlock(&id, &response, scope, now) {
                    UnlockStep::Done(resp) => resp,
                    UnlockStep::VerifyPassword { hash } => {
                        let matched = verify_password(&response, &hash);
                        self.finish_password_unlock(&id, &hash, matched, scope, now)
                    }
                };
                let mut wire = serde_json::to_vec(&resp).unwrap_or_default();
                wire.push(b'\n');
                wire
            }
            mut other => {
                let hash = take_non_empty_password(&mut other).map(|p| hash_password(&p));
                self.handle_prehashed_to_wire(other, hash, now)
            }
        }
    }

    /// Direct request handler for unit tests (delegates to [`Self::handle_to_wire`]).
    #[cfg(test)]
    pub fn handle(&mut self, req: Request, now: f64) -> Response {
        let wire = self.handle_to_wire(req, now);
        serde_json::from_slice(&wire).unwrap_or_else(|e| Response::err(e.to_string()))
    }

    /// Dispatch a request whose password (if any) was already hashed outside the
    /// daemon lock, serializing the response directly to newline-delimited JSON
    /// bytes without building an intermediate `serde_json::Value`. Never invokes PBKDF2.
    #[cfg(test)]
    pub fn handle_prehashed_to_wire(
        &mut self,
        req: Request,
        password_hash: Option<String>,
        now: f64,
    ) -> Vec<u8> {
        self.follow_zone(now);
        self.handle_prehashed_to_wire_synced(req, password_hash, now)
    }

    /// Dispatch a request whose password (if any) was already hashed outside the
    /// daemon lock, serializing the response directly to newline-delimited JSON
    /// bytes without building an intermediate `serde_json::Value`, assuming the
    /// caller already ran [`Self::sync_clock_and_zone`] for `now`. Never invokes PBKDF2.
    pub(crate) fn handle_prehashed_to_wire_synced(
        &mut self,
        req: Request,
        password_hash: Option<String>,
        now: f64,
    ) -> Vec<u8> {
        let (_ok, mut wire) = self.dispatch_prehashed_wire(req, password_hash, now);
        wire.push(b'\n');
        wire
    }

    fn dispatch_prehashed_wire(
        &mut self,
        req: Request,
        password_hash: Option<String>,
        now: f64,
    ) -> (bool, Vec<u8>) {
        if let Some(res) = self.dispatch_read_wire(&req, now) {
            return res;
        }
        fn wrap<T: Serialize>(r: R<T>) -> (bool, Vec<u8>) {
            match r {
                Ok(v) => encode_ok(v),
                Err(e) => (
                    false,
                    serde_json::to_vec(&Response::refusal(e.code, e.message)).unwrap_or_default(),
                ),
            }
        }
        match req {
            Request::Ping
            | Request::Status { .. }
            | Request::Events { .. }
            | Request::Stats { .. }
            | Request::SessionHistory { .. }
            | Request::ExportConfig { .. }
            | Request::ExtensionState { .. }
            | Request::ExtensionBlockRendered { .. } => {
                unreachable!("handled by dispatch_read_wire")
            }
            Request::UpdateSessionNote { id, note } => wrap(self.update_session_note(&id, note)),
            Request::CreateBlock { config, .. } => wrap(self.create(config, password_hash, now)),
            Request::UpdateBlock { id, config, .. } => {
                wrap(self.update(&id, config, password_hash, now))
            }
            Request::DeleteBlock { id } => wrap(self.delete(&id, now)),
            Request::CreateCustomList { list } => wrap(self.create_custom_list(list)),
            Request::UpdateCustomList {
                id,
                list,
                merge_only,
            } => wrap(self.update_custom_list(&id, list, merge_only, now)),
            Request::DeleteCustomList { id } => wrap(self.delete_custom_list(&id, now)),
            Request::StartBlock {
                id,
                minutes,
                pomodoro,
            } => wrap(self.start(&id, minutes, pomodoro, now)),
            Request::StartBlocks { ids, minutes } => wrap(self.start_blocks(&ids, minutes, now)),
            Request::ScheduleSession {
                id,
                start_ts,
                end_ts,
            } => wrap(self.schedule_session(&id, start_ts, end_ts, now)),
            Request::CancelScheduledSession { id, start_ts } => {
                wrap(self.cancel_scheduled_session(&id, start_ts, now))
            }
            Request::StopBlock { id } => wrap(self.stop(&id, now)),
            Request::CancelExit { id } => wrap(self.cancel_exit(&id)),
            Request::ExtendExit { id } => wrap(self.extend_exit(&id, now)),
            Request::UnlockChallenge { id, scope } => wrap(self.challenge(&id, scope, now)),
            Request::Unlock {
                id,
                response,
                scope,
            } => match self.begin_unlock(&id, &response, scope, now) {
                UnlockStep::Done(resp) => (resp.ok, serde_json::to_vec(&resp).unwrap_or_default()),
                UnlockStep::VerifyPassword { .. } => {
                    self.verifying.remove(&id);
                    (
                        false,
                        serde_json::to_vec(&Response::err(
                            "Password unlock must be verified outside the daemon lock",
                        ))
                        .unwrap_or_default(),
                    )
                }
            },
            Request::RequestCooldownUnlock { id } => wrap(self.request_cooldown_unlock(&id, now)),
            Request::CancelCooldownUnlock { id } => wrap(self.cancel_cooldown_unlock(&id, now)),
            Request::ExtendCooldownUnlock { id } => wrap(self.extend_cooldown_unlock(&id, now)),
            Request::TakeBreak { id, minutes } => wrap(self.take_break(&id, minutes, now)),
            Request::EndBreak { id } => wrap(self.end_break(&id, now)),
            Request::PauseSchedule { id, until } => wrap(self.pause_schedule(&id, until, now)),
            Request::SkipNextSchedule { id } => wrap(self.skip_next_schedule(&id, now)),
            Request::ResumeSchedule { id } => wrap(self.resume_schedule(&id)),
            Request::Freeze { minutes } => wrap(self.freeze(minutes, now)),
            Request::SkipNextFreeze => wrap(self.skip_next_freeze(now)),
            Request::ResumeFreezeSchedule => wrap(self.resume_freeze_schedule()),
            Request::SetSettings { settings } => wrap(self.set_settings(settings, now)),
            Request::ImportConfig {
                bundle,
                mode,
                import_stats,
            } => wrap(self.import_config(bundle, mode, import_stats, now)),
            Request::DismissStateRecovery => {
                self.state_recovery = None;
                encode_ok(())
            }
        }
    }
}

fn encode_ok<T: Serialize>(v: T) -> (bool, Vec<u8>) {
    (
        true,
        serde_json::to_vec(&Response::typed_ok(v)).unwrap_or_default(),
    )
}

/// Serialize an `ok` response payload directly to newline-delimited JSON wire bytes.
pub(crate) fn encode_ok_wire<T: Serialize>(v: T) -> Vec<u8> {
    let mut out = serde_json::to_vec(&Response::typed_ok(v)).unwrap_or_default();
    out.push(b'\n');
    out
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

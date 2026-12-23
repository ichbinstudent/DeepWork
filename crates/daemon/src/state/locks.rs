use std::collections::VecDeque;

use deepwork_core::model::{
    Block, COOLDOWN_CLAIM_MAX_EXTENSIONS, COOLDOWN_CLAIM_MAX_LIFETIME, COOLDOWN_CLAIM_WINDOW,
    LockKind, UnlockScope, random_text,
};
use deepwork_core::protocol::{ErrorCode, Response};

use super::{Daemon, R, RequestError, UnlockStep, min_typing_seconds, seconds_text, wrap};

/// Wrong passwords for a block in a row before the service makes everyone
/// wait between guesses, from [`FIRST_GUESS_WAIT`] doubling up to
/// [`MAX_GUESS_WAIT`] seconds. That leaves typos alone, but keeps someone
/// who may use DeepWork from trying passwords until one fits.
pub(super) const FREE_GUESSES: u32 = 5;
pub(super) const FIRST_GUESS_WAIT: f64 = 5.0;
pub(super) const MAX_GUESS_WAIT: f64 = 300.0;

/// Minimum human typing speed assumed for random-text unlocks (110 ms/char)
/// with a short floor so instant pastes or scripts are always rejected.
pub(super) const RANDOM_SECONDS_PER_CHAR: f64 = 0.11;
pub(super) const RANDOM_MIN_TYPING_FLOOR: f64 = 1.5;
/// Random-text unlock challenges expire after 15 minutes.
pub(super) const RANDOM_CHALLENGE_TTL: f64 = 15.0 * 60.0;
/// Failed (wrong or too-fast) random-text attempts before exponential backoff starts.
pub(super) const RANDOM_FREE_ATTEMPTS: u32 = 3;
/// Rate limit for repeated `UnlockChallenge` requests on the same block.
pub(super) const CHALLENGE_RATE_WINDOW: f64 = 60.0;
pub(super) const MAX_CHALLENGE_REQUESTS: usize = 5;
pub(super) const CHALLENGE_MIN_INTERVAL: f64 = 5.0;

#[derive(Debug, Clone)]
pub(super) struct RandomChallenge {
    scope: UnlockScope,
    text: String,
    pub(super) issued_at: f64,
    pub(super) expires_at: f64,
    attempts: u32,
    /// `true` once returned to a client via `UnlockChallenge`.
    delivered: bool,
}

pub(super) struct ChallengeContext {
    pub(super) locked_for_scope: bool,
    pub(super) lock: LockKind,
    pub(super) random_len: usize,
    pub(super) protected_only: bool,
    pub(super) metering_only: bool,
    pub(super) commitment_start: Option<f64>,
    pub(super) until: String,
}

impl Daemon {
    fn rotate_random_challenge(
        &mut self,
        id: &str,
        scope: UnlockScope,
        random_length: u32,
        now: f64,
        attempts: u32,
    ) {
        let next_text = random_text(random_length.max(1) as usize);
        self.challenges.insert(
            id.to_string(),
            RandomChallenge {
                scope,
                text: next_text,
                issued_at: now,
                expires_at: now + RANDOM_CHALLENGE_TTL,
                attempts,
                delivered: false,
            },
        );
    }

    fn record_random_failure(
        &mut self,
        id: &str,
        scope: UnlockScope,
        random_length: u32,
        now: f64,
    ) -> f64 {
        let (wrong, _) = self.random_backoff.get(id).copied().unwrap_or_default();
        let wrong = wrong + 1;
        let wait = if wrong < RANDOM_FREE_ATTEMPTS {
            0.0
        } else {
            let doublings = (wrong - RANDOM_FREE_ATTEMPTS).min(16) as i32;
            (FIRST_GUESS_WAIT * 2f64.powi(doublings)).min(MAX_GUESS_WAIT)
        };
        self.random_backoff
            .insert(id.to_string(), (wrong, now + wait));
        let prev_attempts = self.challenges.get(id).map(|c| c.attempts).unwrap_or(0);
        self.rotate_random_challenge(id, scope, random_length, now, prev_attempts + 1);
        wait
    }

    pub(super) fn challenge(&mut self, id: &str, scope: UnlockScope, now: f64) -> R<String> {
        self.check_not_frozen(now)?;
        let ctx = self.resolve_challenge_context(id, scope, now)?;
        if !ctx.locked_for_scope {
            return Err("This block isn't locked".into());
        }
        match ctx.lock {
            LockKind::Random => self.random_challenge(id, scope, ctx.random_len, now),
            LockKind::Password => Ok(String::new()),
            LockKind::Cooldown
            | LockKind::Restart
            | LockKind::Strict
            | LockKind::Hardcore
            | LockKind::None => Err(challenge_refusal(&ctx)),
        }
    }

    fn resolve_challenge_context(
        &self,
        id: &str,
        scope: UnlockScope,
        now: f64,
    ) -> R<ChallengeContext> {
        let b = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        let zone = self.effective_zone();
        let mow = deepwork_core::model::minute_of_week_in(now, &zone);
        let in_window = self.block_window_at(b, now, mow).is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
        let commitment_start =
            self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace);
        let locked_for_scope = match scope {
            UnlockScope::Session => {
                b.session_locked_for_window(now, &self.boot_id, in_window, in_undo_grace)
            }
            UnlockScope::Settings => {
                b.settings_locked_for_window(now, &self.boot_id, in_window, in_undo_grace)
                    || commitment_start.is_some()
            }
        };
        let protected_only =
            scope == UnlockScope::Settings && !in_window && b.protection_active(now, &self.boot_id);
        let metering_only =
            scope == UnlockScope::Settings && !in_window && b.usage_metering_protected(now);
        Ok(ChallengeContext {
            locked_for_scope,
            lock: b.config.lock,
            random_len: b.config.random_length.max(1) as usize,
            protected_only,
            metering_only,
            commitment_start,
            until: deepwork_core::format_time(b.config.protect_until),
        })
    }

    fn random_challenge(
        &mut self,
        id: &str,
        scope: UnlockScope,
        random_len: usize,
        now: f64,
    ) -> R<String> {
        // If a previous failed unlock rotated the challenge, deliver it once
        // without penalizing the client's automatic refresh.
        if let Some(existing) = self.challenges.get_mut(id)
            && !existing.delivered
            && existing.scope == scope
            && now <= existing.expires_at
            && existing.text.chars().count() == random_len
        {
            existing.delivered = true;
            existing.issued_at = now;
            existing.expires_at = now + RANDOM_CHALLENGE_TTL;
            return Ok(existing.text.clone());
        }

        let has_active_delivered = self
            .challenges
            .get(id)
            .is_some_and(|c| c.delivered && c.scope == scope && now <= c.expires_at);
        let recent = self.challenge_requests.entry(id.to_string()).or_default();
        check_challenge_rate_limit(recent, has_active_delivered, now)?;

        let text = random_text(random_len);
        self.challenges.insert(
            id.to_string(),
            RandomChallenge {
                scope,
                text: text.clone(),
                issued_at: now,
                expires_at: now + RANDOM_CHALLENGE_TTL,
                attempts: 0,
                delivered: true,
            },
        );
        Ok(text)
    }

    /// Phase 1 of [`Request::Unlock`]: validate block state and guess backoff.
    /// For password locks, records `id` as in-flight and returns the stored
    /// hash so PBKDF2 verification can run without holding the daemon lock.
    pub fn begin_unlock(
        &mut self,
        id: &str,
        response: &str,
        scope: UnlockScope,
        now: f64,
    ) -> UnlockStep {
        self.follow_zone(now);
        self.begin_unlock_synced(id, response, scope, now)
    }

    /// Same as [`Self::begin_unlock`], assuming the caller already ran
    /// [`Self::sync_clock_and_zone`] for `now`.
    pub(crate) fn begin_unlock_synced(
        &mut self,
        id: &str,
        response: &str,
        scope: UnlockScope,
        now: f64,
    ) -> UnlockStep {
        if let Err(e) = self.check_not_frozen(now) {
            return UnlockStep::Done(wrap::<()>(Err(e)));
        }
        let challenge = self.challenges.get(id).cloned();
        let (locked_for_scope, locked_any, lock, random_length, password_hash) = {
            let b = match self.p.blocks.iter().find(|b| b.id == id) {
                Some(b) => b,
                None => {
                    return UnlockStep::Done(wrap::<()>(Err(RequestError::new(
                        ErrorCode::NotFound,
                        "No such block",
                    ))));
                }
            };
            let lock = b.config.lock;
            (
                self.block_locked_for(b, scope, now),
                self.block_locked(b, now),
                lock,
                b.config.random_length,
                (lock == LockKind::Password).then(|| b.password_hash.clone()),
            )
        };
        if !locked_for_scope {
            if !locked_any {
                self.p.guesses.remove(id);
            }
            self.runtime_dirty = true;
            return UnlockStep::Done(Response::ok(()));
        }
        match lock {
            LockKind::Random => UnlockStep::Done(wrap(self.unlock_random(
                id,
                response,
                scope,
                random_length,
                challenge,
                now,
            ))),
            LockKind::Password => {
                self.begin_password_unlock(id, password_hash.unwrap_or_default(), now)
            }
            LockKind::Cooldown => UnlockStep::Done(wrap(self.unlock_cooldown(id, scope, now))),
            _ => UnlockStep::Done(wrap::<()>(Err(RequestError::new(
                ErrorCode::Locked,
                "This block can't be unlocked",
            )))),
        }
    }

    fn unlock_random(
        &mut self,
        id: &str,
        response: &str,
        scope: UnlockScope,
        random_length: u32,
        challenge: Option<RandomChallenge>,
        now: f64,
    ) -> R<()> {
        let (_, next) = self.random_backoff.get(id).copied().unwrap_or_default();
        if now < next {
            return Err(format!(
                "Too many failed unlock attempts. Try again in {}.",
                seconds_text(next - now)
            )
            .into());
        }
        let Some(challenge) = challenge.filter(|c| !c.text.is_empty() && c.scope == scope) else {
            return Err("No active unlock challenge. Request a new challenge first.".into());
        };
        if !challenge.delivered {
            return Err("This challenge is no longer valid. Request a new challenge first.".into());
        }
        if now > challenge.expires_at {
            self.rotate_random_challenge(id, scope, random_length, now, challenge.attempts + 1);
            return Err(
                "This unlock challenge has expired. Request a new one and try again.".into(),
            );
        }
        let min_secs = min_typing_seconds(challenge.text.chars().count());
        if now - challenge.issued_at < min_secs {
            let wait = self.record_random_failure(id, scope, random_length, now);
            let msg = if wait > 0.0 {
                format!(
                    "Submitted too quickly. A new challenge is ready; try again in {}.",
                    seconds_text(wait)
                )
            } else {
                "Submitted too quickly. Type the new challenge manually without pasting.".into()
            };
            return Err(msg.into());
        }
        if challenge.text != response {
            let wait = self.record_random_failure(id, scope, random_length, now);
            let msg = if wait > 0.0 {
                format!(
                    "The text doesn't match. A new challenge is ready; try again in {}.",
                    seconds_text(wait)
                )
            } else {
                "The text doesn't match. A new challenge has been generated.".into()
            };
            return Err(msg.into());
        }
        let b = self.block_mut(id)?;
        grant_unlock_grace(b, scope, now);
        self.challenges.remove(id);
        self.random_backoff.remove(id);
        self.challenge_requests.remove(id);
        self.runtime_dirty = true;
        Ok(())
    }

    fn begin_password_unlock(&mut self, id: &str, hash: String, now: f64) -> UnlockStep {
        let mut next = self
            .p
            .guesses
            .get(id)
            .map(|(_, next)| *next)
            .unwrap_or_default();
        if next > now + MAX_GUESS_WAIT {
            next = now + MAX_GUESS_WAIT;
            if let Some(entry) = self.p.guesses.get_mut(id) {
                entry.1 = next;
                self.runtime_dirty = true;
            }
        }
        if now < next {
            return UnlockStep::Done(wrap::<()>(Err(format!(
                "Too many wrong passwords. Try again in {}.",
                seconds_text(next - now)
            )
            .into())));
        }
        if !self.verifying.insert(id.to_string()) {
            return UnlockStep::Done(wrap::<()>(Err(
                "Another unlock attempt is already in progress. Try again in a moment.".into(),
            )));
        }
        UnlockStep::VerifyPassword { hash }
    }

    fn unlock_cooldown(&mut self, id: &str, scope: UnlockScope, now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        if b.rt.cooldown_unlock_at <= 0.0 {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "Request a cooldown unlock first and wait for the timer to finish.",
            ));
        }
        if now < b.rt.cooldown_unlock_at {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "Cooldown unlock is still counting down. Try again in {}.",
                    seconds_text(b.rt.cooldown_unlock_at - now)
                ),
            ));
        }
        if now >= b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW {
            b.rt.clear_cooldown_unlock();
            self.announced_cooldowns.remove(id);
            self.runtime_dirty = true;
            return Err(RequestError::new(
                ErrorCode::Locked,
                "The unlock claim window expired. Request a new cooldown to unlock.",
            ));
        }
        grant_unlock_grace(b, scope, now);
        b.rt.clear_cooldown_unlock();
        self.announced_cooldowns.remove(id);
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn request_cooldown_unlock(&mut self, id: &str, now: f64) -> R<f64> {
        self.check_not_frozen(now)?;
        let is_locked = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            self.block_locked(b, now)
        };
        if !is_locked {
            return Err("This block isn't locked".into());
        }
        let b = self.block_mut(id)?;
        if b.config.lock != LockKind::Cooldown {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "This block doesn't use a cooldown lock",
            ));
        }
        // Keep an active countdown or claim window intact instead of resetting it.
        if b.rt.cooldown_unlock_at > 0.0 && now < b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW {
            return Ok(b.rt.cooldown_unlock_at);
        }
        let unlock_at = now + b.config.cooldown_minutes as f64 * 60.0;
        b.rt.cooldown_unlock_at = unlock_at;
        b.rt.cooldown_unlock_first_ready_at = unlock_at;
        b.rt.cooldown_unlock_extensions = 0;
        self.runtime_dirty = true;
        Ok(unlock_at)
    }

    pub(super) fn cancel_cooldown_unlock(&mut self, id: &str, _now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        if b.config.lock != LockKind::Cooldown {
            return Err("This block doesn't use a cooldown lock".into());
        }
        b.rt.clear_cooldown_unlock();
        self.announced_cooldowns.remove(id);
        self.runtime_dirty = true;
        Ok(())
    }

    pub(super) fn extend_cooldown_unlock(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let (is_locked, lock_kind) = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            (self.block_locked(b, now), b.config.lock)
        };
        if lock_kind != LockKind::Cooldown {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "This block doesn't use a cooldown lock",
            ));
        }
        let b = self.block_mut(id)?;
        if !is_locked {
            if b.rt.has_cooldown_unlock() {
                b.rt.clear_cooldown_unlock();
                self.announced_cooldowns.remove(id);
                self.runtime_dirty = true;
            }
            return Err(RequestError::new(
                ErrorCode::Locked,
                "This block isn't locked",
            ));
        }
        if b.rt.cooldown_unlock_at <= 0.0 {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "Request a cooldown unlock first and wait for the timer to finish.",
            ));
        }
        if now < b.rt.cooldown_unlock_at {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!(
                    "Cooldown unlock is still counting down. Try again in {}.",
                    seconds_text(b.rt.cooldown_unlock_at - now)
                ),
            ));
        }
        if now >= b.rt.cooldown_unlock_at + COOLDOWN_CLAIM_WINDOW {
            b.rt.clear_cooldown_unlock();
            self.announced_cooldowns.remove(id);
            self.runtime_dirty = true;
            return Err(RequestError::new(
                ErrorCode::Locked,
                "The unlock claim window expired. Request a new cooldown to unlock.",
            ));
        }
        let first_ready = if b.rt.cooldown_unlock_first_ready_at > 0.0 {
            b.rt.cooldown_unlock_first_ready_at
        } else {
            b.rt.cooldown_unlock_at
        };
        if b.rt.cooldown_unlock_extensions >= COOLDOWN_CLAIM_MAX_EXTENSIONS
            || now >= first_ready + COOLDOWN_CLAIM_MAX_LIFETIME
        {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "The unlock claim window can't be extended any further.",
            ));
        }
        b.rt.cooldown_unlock_first_ready_at = first_ready;
        b.rt.cooldown_unlock_extensions += 1;
        b.rt.cooldown_unlock_at = now;
        self.announced_cooldowns
            .insert(id.to_string(), now.round() as i64);
        self.runtime_dirty = true;
        Ok(())
    }

    /// Phase 3 of [`Request::Unlock`]: re-check block state and `password_hash`
    /// after off-lock verification, then update backoff state or unlock.
    pub fn finish_password_unlock(
        &mut self,
        id: &str,
        expected_hash: &str,
        matched: bool,
        scope: UnlockScope,
        now: f64,
    ) -> Response {
        self.follow_zone(now);
        self.finish_password_unlock_synced(id, expected_hash, matched, scope, now)
    }

    /// Same as [`Self::finish_password_unlock`], assuming the caller already
    /// ran [`Self::sync_clock_and_zone`] for `now`.
    pub(crate) fn finish_password_unlock_synced(
        &mut self,
        id: &str,
        expected_hash: &str,
        matched: bool,
        scope: UnlockScope,
        now: f64,
    ) -> Response {
        self.verifying.remove(id);
        let res = self.apply_password_unlock(id, expected_hash, matched, scope, now);
        if res.is_ok() {
            self.runtime_dirty = true;
        }
        wrap(res)
    }

    /// Clean up the in-flight verification marker if verification aborts early.
    pub fn cancel_password_unlock(&mut self, id: &str) {
        self.verifying.remove(id);
    }

    fn apply_password_unlock(
        &mut self,
        id: &str,
        expected_hash: &str,
        matched: bool,
        scope: UnlockScope,
        now: f64,
    ) -> R<()> {
        self.check_not_frozen(now)?;
        let locked_for_scope = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            self.block_locked_for(b, scope, now)
        };
        if !locked_for_scope {
            return Ok(());
        }
        let b = self.block_mut(id)?;
        if b.config.lock != LockKind::Password {
            return Err(RequestError::new(
                ErrorCode::Locked,
                "This block can't be unlocked",
            ));
        }
        if b.password_hash != expected_hash {
            return Err("Wrong password".into());
        }
        if matched {
            self.p.guesses.remove(id);
            let b = self.block_mut(id)?;
            grant_unlock_grace(b, scope, now);
            self.challenges.remove(id);
            self.runtime_dirty = true;
            return Ok(());
        }
        let (wrong, _) = self.p.guesses.get(id).copied().unwrap_or_default();
        let wrong = wrong + 1;
        let wait = if wrong < FREE_GUESSES {
            0.0
        } else {
            let doublings = (wrong - FREE_GUESSES).min(16) as i32;
            (FIRST_GUESS_WAIT * 2f64.powi(doublings)).min(MAX_GUESS_WAIT)
        };
        self.p.guesses.insert(id.to_string(), (wrong, now + wait));
        self.runtime_dirty = true;
        let message = if wait > 0.0 {
            format!("Wrong password. Try again in {}.", seconds_text(wait))
        } else {
            "Wrong password".into()
        };
        Err(message.into())
    }
}

fn grant_unlock_grace(b: &mut Block, scope: UnlockScope, now: f64) {
    let until = now + scope.grace_seconds();
    match scope {
        UnlockScope::Session => {
            b.rt.session_unlocked_until = until;
        }
        UnlockScope::Settings => {
            b.rt.settings_unlocked_until = until;
        }
    }
}

pub(super) fn check_challenge_rate_limit(
    recent: &mut VecDeque<f64>,
    has_active_delivered: bool,
    now: f64,
) -> R<()> {
    while recent
        .front()
        .is_some_and(|&ts| now - ts >= CHALLENGE_RATE_WINDOW)
    {
        recent.pop_front();
    }
    if has_active_delivered
        && let Some(&last) = recent.back()
        && now - last < CHALLENGE_MIN_INTERVAL
    {
        let wait = (CHALLENGE_MIN_INTERVAL - (now - last)).max(1.0);
        return Err(format!(
            "Please wait {} before requesting another challenge.",
            seconds_text(wait)
        )
        .into());
    }
    if recent.len() >= MAX_CHALLENGE_REQUESTS {
        let wait = (recent[0] + CHALLENGE_RATE_WINDOW - now).max(1.0);
        return Err(format!(
            "Too many challenge requests. Try again in {}.",
            seconds_text(wait)
        )
        .into());
    }
    recent.push_back(now);
    Ok(())
}

pub(super) fn strict_challenge_refusal(ctx: &ChallengeContext) -> RequestError {
    if ctx.protected_only {
        RequestError::new(
            ErrorCode::Locked,
            format!(
                "This block is strict. Its settings stay protected until {}.",
                ctx.until
            ),
        )
    } else if ctx.metering_only {
        RequestError::new(
            ErrorCode::Locked,
            "This block is strict. Its settings stay locked until midnight while today's daily usage limit is active.",
        )
    } else if let Some(commitment_start) = ctx.commitment_start {
        let start = deepwork_core::format_time(commitment_start);
        RequestError::new(
            ErrorCode::Locked,
            format!(
                "This block is strict and starts soon (at {start}). It can't be skipped, paused, or weakened once committed."
            ),
        )
    } else {
        RequestError::new(
            ErrorCode::Locked,
            "This block is strict. It ends when the time is up.",
        )
    }
}

fn challenge_refusal(ctx: &ChallengeContext) -> RequestError {
    match ctx.lock {
        LockKind::Cooldown => RequestError::new(
            ErrorCode::Locked,
            "This block uses a cooldown lock. Request a cooldown unlock and confirm after the timer finishes.",
        ),
        LockKind::Restart => RequestError::new(
            ErrorCode::Locked,
            "This block unlocks after you restart your computer",
        ),
        LockKind::Strict | LockKind::Hardcore => strict_challenge_refusal(ctx),
        // Only possible for protections set before a lock was required.
        LockKind::None => RequestError::new(
            ErrorCode::Locked,
            format!("The settings are protected until {}.", ctx.until),
        ),
        LockKind::Random | LockKind::Password => {
            unreachable!("challenge_refusal only handles non-challenge lock kinds")
        }
    }
}

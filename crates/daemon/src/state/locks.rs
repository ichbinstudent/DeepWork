use std::collections::VecDeque;

use deepwork_core::format_time;
use deepwork_core::model::{Block, COOLDOWN_CLAIM_WINDOW, LockKind, UnlockScope, random_text};
use deepwork_core::protocol::{ErrorCode, Response};

use super::{Daemon, R, UnlockStep, min_typing_seconds, refuse, seconds_text, wrap};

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

/// A text to type to unlock a block.
#[derive(Debug, Clone)]
pub(super) struct RandomChallenge {
    scope: UnlockScope,
    text: String,
    pub(super) issued_at: f64,
    pub(super) expires_at: f64,
    /// Whether a client has it already. One that replaces a text after a
    /// failure has to be asked for first.
    delivered: bool,
}

impl RandomChallenge {
    fn new(scope: UnlockScope, length: u32, now: f64) -> Self {
        Self {
            scope,
            text: random_text(length.max(1) as usize),
            issued_at: now,
            expires_at: now + RANDOM_CHALLENGE_TTL,
            delivered: false,
        }
    }
}

/// Counts one more failure in a row. Returns how long the next try has to wait
/// after more than the `free` ones: longer each time.
fn record_failure((failures, next): &mut (u32, f64), free: u32, now: f64) -> f64 {
    *failures += 1;
    let wait = match failures.checked_sub(free) {
        Some(more) => FIRST_GUESS_WAIT * 2f64.powi(more.min(16) as i32),
        None => 0.0,
    };
    let wait = wait.min(MAX_GUESS_WAIT);
    *next = now + wait;
    wait
}

impl Daemon {
    pub(super) fn challenge(&mut self, id: &str, scope: UnlockScope, now: f64) -> R<String> {
        self.check_not_frozen(now)?;
        let b = self.find_block(id)?;
        if !self.block_locked_for(b, scope, now) {
            return Err("This block isn't locked".into());
        }
        match b.config.lock {
            LockKind::Random => self.random_challenge(id, scope, now),
            LockKind::Password => Ok(String::new()),
            _ => refuse(ErrorCode::Locked, self.why_locked(b, scope, now)),
        }
    }

    /// Why nothing that someone can type unlocks a block.
    fn why_locked(&self, b: &Block, scope: UnlockScope, now: f64) -> String {
        let until = format_time(b.config.protect_until);
        let not_running = scope == UnlockScope::Settings && !b.in_window(now);
        match b.config.lock {
            LockKind::Cooldown => "This block uses a cooldown lock. Request a cooldown unlock and \
                                   confirm after the timer finishes."
                .into(),
            LockKind::Restart => "This block unlocks after you restart your computer".into(),
            // Only possible for protections set before a lock was required.
            LockKind::None => format!("The settings are protected until {until}."),
            _ if not_running && b.protection_active(now, &self.boot_id) => {
                format!("This block is strict. Its settings stay protected until {until}.")
            }
            _ if not_running && b.usage_metering_protected(now) => "This block is strict. Its \
                 settings stay locked until its usage limit starts over."
                .into(),
            _ => match self.commitment(b, now) {
                Some(start) => format!(
                    "This block is strict and starts soon (at {}). It can't be skipped, paused, \
                     or weakened once committed.",
                    format_time(start)
                ),
                None => "This block is strict. It ends when the time is up.".into(),
            },
        }
    }

    fn random_challenge(&mut self, id: &str, scope: UnlockScope, now: f64) -> R<String> {
        let length = self.find_block(id)?.config.random_length.max(1);
        let old = self
            .challenges
            .get(id)
            .filter(|c| c.scope == scope && now <= c.expires_at);
        // One that replaced another after a failure doesn't count as asked for.
        let replaced = old.filter(|c| !c.delivered && c.text.chars().count() == length as usize);
        let text = replaced.map(|c| c.text.clone());
        if text.is_none() {
            let has_one = old.is_some_and(|c| c.delivered);
            let recent = self.challenge_requests.entry(id.into()).or_default();
            check_challenge_rate_limit(recent, has_one, now)?;
        }
        let mut new = RandomChallenge::new(scope, length, now);
        new.text = text.unwrap_or(new.text);
        new.delivered = true;
        let text = new.text.clone();
        self.challenges.insert(id.into(), new);
        Ok(text)
    }

    /// Phase 1 of `Request::Unlock`: validate block state and guess backoff.
    /// For password locks, records `id` as in-flight and returns the stored
    /// hash so PBKDF2 verification can run without holding the daemon lock.
    /// The caller already ran [`Self::sync_clock_and_zone`] for `now`.
    pub(crate) fn begin_unlock(
        &mut self,
        id: &str,
        response: &str,
        scope: UnlockScope,
        now: f64,
    ) -> UnlockStep {
        match self.try_unlock(id, response, scope, now) {
            Ok(Some(hash)) => UnlockStep::VerifyPassword { hash },
            other => UnlockStep::Done(wrap(other.map(|_| ()))),
        }
    }

    /// Unlocks a block, or returns the hash of the password it takes.
    fn try_unlock(
        &mut self,
        id: &str,
        response: &str,
        scope: UnlockScope,
        now: f64,
    ) -> R<Option<String>> {
        self.check_not_frozen(now)?;
        let b = self.find_block(id)?;
        if !self.block_locked_for(b, scope, now) {
            if !self.block_locked(b, now) {
                self.p.guesses.remove(id);
            }
            self.runtime_dirty = true;
            return Ok(None);
        }
        match b.config.lock {
            LockKind::Random => self.unlock_random(id, response, scope, now)?,
            LockKind::Cooldown => {
                self.ready_cooldown(id, now)?;
                self.grant_unlock(id, scope, now)?;
                self.plan_dirty = true;
            }
            LockKind::Password => {
                let hash = b.password_hash.clone();
                self.check_guess_allowed(id, now)?;
                if !self.verifying.insert(id.into()) {
                    let busy = "Another unlock attempt is already in progress. \
                                Try again in a moment.";
                    return Err(busy.into());
                }
                return Ok(Some(hash));
            }
            _ => return refuse(ErrorCode::Locked, "This block can't be unlocked"),
        }
        Ok(None)
    }

    /// Unlocks a block for a while, and forgets what that took.
    fn grant_unlock(&mut self, id: &str, scope: UnlockScope, now: f64) -> R<()> {
        self.challenges.remove(id);
        self.random_backoff.remove(id);
        self.challenge_requests.remove(id);
        self.p.guesses.remove(id);
        self.forget_cooldown(id)?;
        let rt = &mut self.block_mut(id)?.rt;
        let until = now + scope.grace_seconds();
        match scope {
            UnlockScope::Session => rt.session_unlocked_until = until,
            UnlockScope::Settings => rt.settings_unlocked_until = until,
        }
        Ok(())
    }

    fn unlock_random(&mut self, id: &str, response: &str, scope: UnlockScope, now: f64) -> R<()> {
        let next = self.random_backoff.get(id).map_or(0.0, |b| b.1);
        if now < next {
            let wait = seconds_text(next - now);
            return Err(format!("Too many failed unlock attempts. Try again in {wait}.").into());
        }
        let Some(challenge) = self.challenges.get(id).filter(|c| c.scope == scope) else {
            return Err("No active unlock challenge. Request a new challenge first.".into());
        };
        if !challenge.delivered {
            return Err("This challenge is no longer valid. Request a new challenge first.".into());
        }
        let expired = now > challenge.expires_at;
        let typing = min_typing_seconds(challenge.text.chars().count());
        let too_fast = now - challenge.issued_at < typing;
        if !expired && !too_fast && challenge.text == response {
            return self.grant_unlock(id, scope, now);
        }
        let length = self.find_block(id)?.config.random_length;
        self.challenges
            .insert(id.into(), RandomChallenge::new(scope, length, now));
        if expired {
            let message = "This unlock challenge has expired. Request a new one and try again.";
            return Err(message.into());
        }
        let backoff = self.random_backoff.entry(id.into()).or_default();
        let wait = record_failure(backoff, RANDOM_FREE_ATTEMPTS, now);
        let (what, hint) = if too_fast {
            let hint = "Type the new challenge manually without pasting.";
            ("Submitted too quickly.", hint)
        } else {
            (
                "The text doesn't match.",
                "A new challenge has been generated.",
            )
        };
        if wait == 0.0 {
            return Err(format!("{what} {hint}").into());
        }
        let wait = seconds_text(wait);
        Err(format!("{what} A new challenge is ready; try again in {wait}.").into())
    }

    fn check_guess_allowed(&mut self, id: &str, now: f64) -> R<()> {
        let Some((_, next)) = self.p.guesses.get_mut(id).filter(|g| g.1 > now) else {
            return Ok(());
        };
        if *next > now + MAX_GUESS_WAIT {
            *next = now + MAX_GUESS_WAIT;
            self.runtime_dirty = true;
        }
        let wait = seconds_text(*next - now);
        Err(format!("Too many wrong passwords. Try again in {wait}.").into())
    }

    fn forget_cooldown(&mut self, id: &str) -> R<()> {
        self.block_mut(id)?.rt.clear_cooldown_unlock();
        self.announced_cooldowns.remove(id);
        self.runtime_dirty = true;
        Ok(())
    }

    /// Refuses if a cooldown unlock can't be confirmed now.
    fn ready_cooldown(&mut self, id: &str, now: f64) -> R<()> {
        let ready_at = self.find_block(id)?.rt.cooldown_unlock_at;
        let message = if ready_at <= 0.0 {
            "Request a cooldown unlock first and wait for the timer to finish.".into()
        } else if now < ready_at {
            let wait = seconds_text(ready_at - now);
            format!("Cooldown unlock is still counting down. Try again in {wait}.")
        } else if now >= ready_at + COOLDOWN_CLAIM_WINDOW {
            self.forget_cooldown(id)?;
            "The unlock claim window expired. Request a new cooldown to unlock.".into()
        } else {
            return Ok(());
        };
        refuse(ErrorCode::Locked, message)
    }

    fn check_cooldown_lock(&self, id: &str) -> R<()> {
        if self.find_block(id)?.config.lock != LockKind::Cooldown {
            return refuse(ErrorCode::Locked, "This block doesn't use a cooldown lock");
        }
        Ok(())
    }

    pub(super) fn request_cooldown_unlock(&mut self, id: &str, now: f64) -> R<f64> {
        self.check_not_frozen(now)?;
        if !self.block_locked(self.find_block(id)?, now) {
            return Err("This block isn't locked".into());
        }
        self.check_cooldown_lock(id)?;
        let b = self.block_mut(id)?;
        let running = b.rt.cooldown_unlock_at;
        // Keep an active countdown or claim window intact instead of resetting it.
        if running > 0.0 && now < running + COOLDOWN_CLAIM_WINDOW {
            return Ok(running);
        }
        let unlock_at = now + b.config.cooldown_minutes as f64 * 60.0;
        b.rt.cooldown_unlock_at = unlock_at;
        b.rt.cooldown_unlock_first_ready_at = unlock_at;
        b.rt.cooldown_unlock_extensions = 0;
        self.runtime_dirty = true;
        Ok(unlock_at)
    }

    pub(super) fn cancel_cooldown_unlock(&mut self, id: &str) -> R<()> {
        self.check_cooldown_lock(id)?;
        self.forget_cooldown(id)
    }

    pub(super) fn extend_cooldown_unlock(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        self.check_cooldown_lock(id)?;
        if !self.block_locked(self.find_block(id)?, now) {
            self.forget_cooldown(id)?;
            return refuse(ErrorCode::Locked, "This block isn't locked");
        }
        self.ready_cooldown(id, now)?;
        let rt = &mut self.block_mut(id)?.rt;
        if !rt.can_extend_cooldown(now) {
            return refuse(
                ErrorCode::Locked,
                "The unlock claim window can't be extended any further. Confirm unlock now or \
                 request a new cooldown after it expires.",
            );
        }
        rt.cooldown_unlock_first_ready_at = rt.cooldown_effective_first_ready_at();
        rt.cooldown_unlock_at = now;
        rt.cooldown_unlock_extensions += 1;
        self.announced_cooldowns
            .insert(id.into(), now.round() as i64);
        self.runtime_dirty = true;
        Ok(())
    }

    /// Phase 3 of `Request::Unlock`: re-check block state and `password_hash`
    /// after off-lock verification, then update backoff state or unlock,
    /// assuming the caller already ran [`Self::sync_clock_and_zone`] for `now`.
    pub(crate) fn finish_password_unlock(
        &mut self,
        id: &str,
        expected_hash: &str,
        matched: bool,
        scope: UnlockScope,
        now: f64,
    ) -> Response {
        self.verifying.remove(id);
        wrap(self.apply_password_unlock(id, expected_hash, matched, scope, now))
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
        let b = self.find_block(id)?;
        if !self.block_locked_for(b, scope, now) {
            self.runtime_dirty = true;
            return Ok(());
        }
        if b.config.lock != LockKind::Password {
            return refuse(ErrorCode::Locked, "This block can't be unlocked");
        }
        if b.password_hash != expected_hash {
            return Err("Wrong password".into());
        }
        if matched {
            return self.grant_unlock(id, scope, now);
        }
        self.runtime_dirty = true;
        let guesses = self.p.guesses.entry(id.into()).or_default();
        let wait = record_failure(guesses, FREE_GUESSES, now);
        if wait == 0.0 {
            return Err("Wrong password".into());
        }
        Err(format!("Wrong password. Try again in {}.", seconds_text(wait)).into())
    }
}

pub(super) fn check_challenge_rate_limit(
    recent: &mut VecDeque<f64>,
    has_active_delivered: bool,
    now: f64,
) -> R<()> {
    recent.retain(|&at| now - at < CHALLENGE_RATE_WINDOW);
    let since_last = recent.back().map_or(f64::INFINITY, |last| now - last);
    if has_active_delivered && since_last < CHALLENGE_MIN_INTERVAL {
        let wait = seconds_text(CHALLENGE_MIN_INTERVAL - since_last);
        return Err(format!("Please wait {wait} before requesting another challenge.").into());
    }
    if recent.len() >= MAX_CHALLENGE_REQUESTS {
        let wait = seconds_text(recent[0] + CHALLENGE_RATE_WINDOW - now);
        return Err(format!("Too many challenge requests. Try again in {wait}.").into());
    }
    recent.push_back(now);
    Ok(())
}

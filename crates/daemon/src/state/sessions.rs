use std::collections::BTreeMap;
use std::sync::Arc;

use deepwork_core::model::{
    DAY, EXIT_COOLDOWN_SECONDS, ExitCooldown, ExitCooldownAction, HARDCORE_BREAK, LockKind,
    MAX_HARDCORE_SECONDS, MAX_ONE_OFF_SESSIONS, PomodoroOverride, STRICT_UNDO_GRACE, TimeZone,
    current_zone, minute_of_week_in, normalize_one_off_sessions, pomodoro_weakened, today_key,
};
use deepwork_core::protocol::{
    BlockDayStats, DayStats, ErrorCode, FREEZE_SESSION_BLOCK_ID, MAX_SESSION_NOTE_CHARS,
    SessionHistoryPage, SessionRecord, SessionTrigger, Stats,
};

use super::blocks::commitment_locked_error;
use super::warnings::WarningKind;
use super::{Daemon, MAX_SESSION_MINUTES, R, RequestError, seconds_text};

/// Maximum number of session records retained on disk.
pub(crate) const MAX_SESSION_HISTORY: usize = 1_000;
/// Maximum age (in days) of completed session records retained on disk.
pub(crate) const MAX_SESSION_HISTORY_DAYS: f64 = 400.0;
/// Upper bound on sessions returned in a single paginated IPC response.
pub(crate) const MAX_SESSION_PAGE_LIMIT: usize = 200;

/// A block that was on this many seconds before the service started is still
/// in the same session: the service was updated or restarted.
const RESTART_GAP: f64 = 60.0;

impl Daemon {
    fn next_session_id(&mut self, now: f64) -> String {
        self.next_session_seq = self.next_session_seq.wrapping_add(1);
        let ms = if now.is_finite() && now > 0.0 {
            (now * 1000.0) as u64
        } else {
            0
        };
        format!("{ms:013x}-{:06x}", self.next_session_seq)
    }

    /// Open a new session record for `block_id` unless an open record already
    /// exists. Returns whether the block was already on before the service
    /// restarted: its record goes on then, and nobody needs to hear that it
    /// is on.
    pub(super) fn open_session(
        &mut self,
        block_id: String,
        block_name: String,
        trigger: SessionTrigger,
        now: f64,
    ) -> bool {
        if let Some(existing) = self
            .sessions
            .iter_mut()
            .rev()
            .find(|s| s.block_id == block_id && s.end_ts.is_none())
        {
            if existing.block_name != block_name {
                existing.block_name = block_name;
                self.sessions_dirty = true;
            }
            return false;
        }
        if self.cached_plan.is_none()
            && let Some(last) = self.sessions.iter_mut().rfind(|s| s.block_id == block_id)
            && last
                .end_ts
                .is_some_and(|end| (0.0..=RESTART_GAP).contains(&(now - end)))
        {
            last.end_ts = None;
            last.block_name = block_name;
            self.sessions_dirty = true;
            return true;
        }
        let id = self.next_session_id(now);
        self.sessions.push(SessionRecord {
            id,
            block_id,
            block_name,
            trigger,
            start_ts: now,
            end_ts: None,
            focus_seconds: 0.0,
            blocked_count: 0,
            note: String::new(),
        });
        self.prune_sessions(now);
        self.sessions_dirty = true;
        false
    }

    /// Close the open session record for `block_id`, if any.
    pub(super) fn close_session(&mut self, block_id: &str, now: f64) {
        let mut closed = false;
        for rec in self.sessions.iter_mut().rev() {
            if rec.block_id == block_id && rec.end_ts.is_none() {
                rec.end_ts = Some(now.max(rec.start_ts));
                closed = true;
            }
        }
        if closed {
            self.prune_sessions(now);
            self.sessions_dirty = true;
        }
    }

    /// Close every currently open session record (used on daemon shutdown and
    /// restart recovery).
    pub fn finalize_open_sessions(&mut self, now: f64) {
        let mut changed = false;
        for rec in &mut self.sessions {
            if rec.end_ts.is_none() {
                let end = if now.is_finite() && now >= rec.start_ts {
                    now
                } else {
                    rec.start_ts + rec.focus_seconds.max(0.0)
                };
                rec.end_ts = Some(end);
                changed = true;
            }
        }
        if changed {
            self.prune_sessions(now);
            self.sessions_dirty = true;
        }
    }

    /// Backfill missing `day.blocks[FREEZE_SESSION_BLOCK_ID]` entries from
    /// persisted Freeze session records on daemon startup so historical Freeze
    /// sessions immediately appear in per-block stats, streaks, and exports.
    pub(super) fn backfill_freeze_block_stats(&mut self, now: f64) {
        let cutoff = today_key(now - 400.0 * DAY);
        let mut freeze_by_day: BTreeMap<String, f64> = BTreeMap::new();
        for rec in &self.sessions {
            if rec.block_id != FREEZE_SESSION_BLOCK_ID
                || !rec.start_ts.is_finite()
                || !rec.focus_seconds.is_finite()
                || rec.focus_seconds <= 0.0
            {
                continue;
            }
            let date = today_key(rec.start_ts);
            if date <= cutoff {
                continue;
            }
            *freeze_by_day.entry(date).or_default() += rec.focus_seconds;
        }
        for (date, total_focus) in freeze_by_day {
            let already_recorded = self
                .p
                .stats
                .get(&date)
                .and_then(|d| d.blocks.get(FREEZE_SESSION_BLOCK_ID))
                .is_some_and(|b| b.focus_seconds > 0.0);
            if already_recorded {
                continue;
            }
            let day = self.p.stats.entry(date).or_default();
            day.blocks
                .entry(FREEZE_SESSION_BLOCK_ID.to_string())
                .or_default()
                .focus_seconds = total_focus;
            if day.focus_seconds < total_focus {
                day.focus_seconds = total_focus;
            }
            self.stats_dirty = true;
        }
    }

    pub(super) fn add_session_focus(&mut self, block_id: &str, dt: f64) {
        if let Some(rec) = self
            .sessions
            .iter_mut()
            .rev()
            .find(|s| s.block_id == block_id && s.end_ts.is_none())
        {
            rec.focus_seconds += dt;
        }
    }

    pub(super) fn add_session_blocked(&mut self, block_id: &str, count: u32) {
        if count == 0 {
            return;
        }
        if let Some(rec) = self
            .sessions
            .iter_mut()
            .rev()
            .find(|s| s.block_id == block_id && s.end_ts.is_none())
        {
            rec.blocked_count = rec.blocked_count.saturating_add(count);
        }
    }

    pub(super) fn prune_sessions(&mut self, now: f64) {
        prune_sessions_vec(&mut self.sessions, now);
    }

    /// Filter daily statistics by date range (or `days` lookback, capped at 400)
    /// and optional `block_id` projection.
    pub(super) fn query_stats(
        &self,
        days: u32,
        start_date: Option<&str>,
        end_date: Option<&str>,
        block_id: Option<&str>,
        now: f64,
    ) -> Stats {
        let earliest_allowed = today_key(now - 400.0 * DAY);
        let has_explicit_range = start_date.is_some() || end_date.is_some();
        let start_bound = start_date
            .filter(|s| !s.is_empty())
            .map(|s| s.max(earliest_allowed.as_str()).to_string());
        let end_bound = end_date.filter(|s| !s.is_empty()).map(str::to_string);
        let days_cutoff = if !has_explicit_range {
            let d = if days == 0 { 60 } else { days }.min(400);
            Some(today_key(now - d as f64 * DAY))
        } else {
            None
        };
        let block_filter = block_id.filter(|id| !id.is_empty());

        let mut out = BTreeMap::new();
        for (date, day) in &self.p.stats {
            if let Some(ref cutoff) = days_cutoff
                && date <= cutoff
            {
                continue;
            }
            if let Some(ref start) = start_bound
                && date < start
            {
                continue;
            }
            if let Some(ref end) = end_bound
                && date > end
            {
                continue;
            }
            let projected = match block_filter {
                Some(bid) => day.project_block(bid, true),
                None => day.clone(),
            };
            if block_filter.is_some() && is_empty_day(&projected) {
                continue;
            }
            out.insert(date.clone(), projected);
        }
        out
    }

    /// Query persisted session history newest-first with optional date range,
    /// block filter, substring search, and pagination.
    pub(super) fn query_session_history(
        &self,
        start_date: Option<&str>,
        end_date: Option<&str>,
        block_id: Option<&str>,
        query: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> SessionHistoryPage {
        let start_bound = start_date.filter(|s| !s.is_empty());
        let end_bound = end_date.filter(|s| !s.is_empty());
        let block_filter = block_id.filter(|id| !id.is_empty());
        let needle = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let page_limit = limit.clamp(1, MAX_SESSION_PAGE_LIMIT);

        let mut matched: Vec<&SessionRecord> = self
            .sessions
            .iter()
            .filter(|rec| {
                if let Some(bid) = block_filter
                    && rec.block_id != bid
                {
                    return false;
                }
                if start_bound.is_some() || end_bound.is_some() {
                    let day = today_key(rec.start_ts);
                    if let Some(start) = start_bound
                        && day.as_str() < start
                    {
                        return false;
                    }
                    if let Some(end) = end_bound
                        && day.as_str() > end
                    {
                        return false;
                    }
                }
                if let Some(ref q) = needle {
                    let in_name = rec.block_name.to_lowercase().contains(q);
                    let in_note = rec.note.to_lowercase().contains(q);
                    if !in_name && !in_note {
                        return false;
                    }
                }
                true
            })
            .collect();

        matched.sort_by(|a, b| {
            b.start_ts
                .total_cmp(&a.start_ts)
                .then_with(|| b.id.cmp(&a.id))
        });

        let total = matched.len();
        let page: Vec<SessionRecord> = matched
            .into_iter()
            .skip(offset)
            .take(page_limit)
            .cloned()
            .collect();
        let has_more = offset.saturating_add(page.len()) < total;

        SessionHistoryPage {
            sessions: page,
            total,
            has_more,
        }
    }

    pub(super) fn update_session_note(&mut self, id: &str, note: String) -> R<SessionRecord> {
        let trimmed = note.trim().to_string();
        if trimmed.chars().count() > MAX_SESSION_NOTE_CHARS {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!("Session note must be at most {MAX_SESSION_NOTE_CHARS} characters."),
            ));
        }
        let Some(rec) = self.sessions.iter_mut().find(|s| s.id == id) else {
            return Err(RequestError::new(
                ErrorCode::NotFound,
                "Session record not found.",
            ));
        };
        rec.note = trimmed;
        let updated = rec.clone();
        self.sessions_dirty = true;
        Ok(updated)
    }

    pub(super) fn require_exit_cooldown(
        &mut self,
        id: &str,
        action: ExitCooldownAction,
        verb: &str,
        now: f64,
    ) -> R<()> {
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let (in_window, metering_protected) = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            let in_window = self.block_window_at(b, now, mow).is_some();
            let metering_protected = b.usage_metering_protected_in(now, &zone)
                && matches!(
                    action,
                    ExitCooldownAction::Update | ExitCooldownAction::Delete
                );
            (in_window, metering_protected)
        };
        let b = self.block_mut(id)?;
        if b.config.lock != LockKind::None || (!in_window && !metering_protected) {
            return Ok(());
        }
        let entry = b.rt.exit_cooldowns.get(&action).copied();
        if entry.is_some_and(|cd| cd.is_ready(now)) {
            b.rt.exit_cooldowns.remove(&action);
            self.runtime_dirty = true;
            return Ok(());
        }
        let name = b.config.name.clone();
        let Some(active) = entry.filter(|cd| cd.is_valid(now)) else {
            b.rt.exit_cooldowns
                .insert(action, ExitCooldown::new(now + EXIT_COOLDOWN_SECONDS));
            self.runtime_dirty = true;
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!(
                    "{verb} “{name}” requires a {}-second cooldown. Try again in {}.",
                    EXIT_COOLDOWN_SECONDS as u64,
                    seconds_text(EXIT_COOLDOWN_SECONDS)
                ),
            ));
        };
        let remaining = active.until - now;
        Err(RequestError::new(
            ErrorCode::Cooldown,
            format!(
                "Cooldown active for “{name}”. Try again in {}.",
                seconds_text(remaining)
            ),
        ))
    }

    /// Arm or verify `ExitCooldownAction::Update` cooldowns for all affected
    /// active or usage-metering unlocked blocks in `ids` in a single pass.
    ///
    /// Arms every unarmed affected block before returning the first
    /// `ErrorCode::Cooldown` error so shared-list or multi-block operations do
    /// not require sequential 60-second waits. Callers are responsible for
    /// clearing ready cooldowns before committing changes.
    pub(super) fn arm_or_check_update_exit_cooldowns(&mut self, ids: &[String], now: f64) -> R<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let mut first_err: Option<RequestError> = None;
        for id in ids {
            let active_or_metering = self.p.blocks.iter().find(|b| b.id == *id).is_some_and(|b| {
                b.config.lock == LockKind::None
                    && (self.block_window_at(b, now, mow).is_some()
                        || b.usage_metering_protected_in(now, &zone))
            });
            if !active_or_metering {
                continue;
            }
            let Some(b) = self.p.blocks.iter_mut().find(|b| b.id == *id) else {
                continue;
            };
            let entry =
                b.rt.exit_cooldowns
                    .get(&ExitCooldownAction::Update)
                    .copied();
            if entry.is_some_and(|cd| cd.is_ready(now)) {
                continue;
            }
            let name = b.config.name.clone();
            let err = if let Some(active) = entry.filter(|cd| cd.is_valid(now)) {
                let remaining = active.until - now;
                RequestError::new(
                    ErrorCode::Cooldown,
                    format!(
                        "Cooldown active for “{name}”. Try again in {}.",
                        seconds_text(remaining)
                    ),
                )
            } else {
                b.rt.exit_cooldowns.insert(
                    ExitCooldownAction::Update,
                    ExitCooldown::new(now + EXIT_COOLDOWN_SECONDS),
                );
                self.runtime_dirty = true;
                RequestError::new(
                    ErrorCode::Cooldown,
                    format!(
                        "Weakening “{name}” requires a {}-second cooldown. Try again in {}.",
                        EXIT_COOLDOWN_SECONDS as u64,
                        seconds_text(EXIT_COOLDOWN_SECONDS)
                    ),
                )
            };
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(())
    }

    pub(super) fn cancel_exit(&mut self, id: &str) -> R<()> {
        let b = self.block_mut(id)?;
        b.rt.exit_cooldowns.clear();
        self.runtime_dirty = true;
        Ok(())
    }

    pub(super) fn extend_exit(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let active_or_metering = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            b.config.lock == LockKind::None
                && (self.block_window_at(b, now, mow).is_some()
                    || b.usage_metering_protected_in(now, &zone))
        };
        let b = self.block_mut(id)?;
        let name = b.config.name.clone();
        let mut cap_reached = false;
        if active_or_metering {
            let mut extended = false;
            for cd in b.rt.exit_cooldowns.values_mut() {
                if cd.can_extend(now) {
                    cd.until = now;
                    cd.extensions += 1;
                    extended = true;
                } else if cd.is_ready(now) {
                    cap_reached = true;
                }
            }
            if extended {
                self.runtime_dirty = true;
                return Ok(());
            }
        }
        if cap_reached {
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!("Exit window for “{name}” can't be extended any further."),
            ));
        }
        if let Some(until) =
            b.rt.exit_cooldowns
                .values()
                .map(|cd| cd.until)
                .filter(|&until| until > now)
                .max_by(|a, b| a.total_cmp(b))
        {
            let remaining = until - now;
            return Err(RequestError::new(
                ErrorCode::Cooldown,
                format!(
                    "Cooldown active for “{name}”. Try again in {}.",
                    seconds_text(remaining)
                ),
            ));
        }
        let before = b.rt.exit_cooldowns.len();
        b.rt.exit_cooldowns.retain(|_, cd| cd.is_valid(now));
        if b.rt.exit_cooldowns.len() != before {
            self.runtime_dirty = true;
        }
        Err(RequestError::new(
            ErrorCode::Cooldown,
            format!("No ready exit window to extend for “{name}”."),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_start_block(
        &self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
        now: f64,
        boot: &str,
        zone: &TimeZone,
        mow: f64,
    ) -> R<bool> {
        let b = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if b.config.lock == LockKind::Hardcore {
            let start = self.block_window_at(b, now, mow).map_or(now, |w| w.0);
            let end = now + minutes as f64 * 60.0;
            self.check_hardcore_length(&b.config.name, start, end, now)?;
        }
        if self.block_blocks_nothing(b) {
            return Err(format!(
                "“{}” has nothing to block yet. Add a website or an app first.",
                b.config.name
            )
            .into());
        }
        let was_in_window = self.block_window_at(b, now, mow).is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, zone);
        let prev_effective_pomo = self.block_effective_pomodoro_at(b, now, mow, zone);
        let weakens_pomo = pomodoro.is_some_and(|ov| {
            pomodoro_weakened(prev_effective_pomo, ov)
                || pomodoro_weakened(b.config.pomodoro_config(), ov)
        });
        if weakens_pomo {
            let locked = b.locked_for_window(now, boot, was_in_window, in_undo_grace);
            let commitment_locked = self
                .commitment_locked_at(b, now, mow, zone, was_in_window, in_undo_grace)
                .is_some();
            if locked || commitment_locked {
                let message = if was_in_window {
                    format!(
                        "“{}” is locked and can't add or lengthen breaks while running",
                        b.config.name
                    )
                } else {
                    format!(
                        "“{}” is locked and can't add or lengthen breaks right now",
                        b.config.name
                    )
                };
                return Err(RequestError::new(ErrorCode::Locked, message));
            }
        }
        let unlocked_active = b.config.lock == LockKind::None
            && (was_in_window || b.usage_metering_protected_in(now, zone));
        Ok(unlocked_active && weakens_pomo)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_start_block(
        &mut self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
        now: f64,
        boot: &str,
        zone: &TimeZone,
        mow: f64,
    ) -> R<()> {
        let (was_in_window, was_session_active, prev_effective_pomo) = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            (
                self.block_window_at(b, now, mow).is_some(),
                b.session_active(now),
                self.block_effective_pomodoro_at(b, now, mow, zone),
            )
        };
        let compiled = self.compiled_schedules.get(id);
        let b = self
            .p
            .blocks
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if !was_in_window {
            b.rt.cycle_start = now;
        }
        if !was_session_active {
            b.rt.session_start = now;
        }
        b.rt.session_until = b.rt.session_until.max(now + minutes as f64 * 60.0);
        // Clear skip_until before computing undo grace and non-manual window state
        // so a re-activated scheduled or usage window cannot inherit manual grace
        // or a weakening manual Pomodoro override.
        b.rt.skip_until = 0.0;
        let non_manual_active = match compiled {
            Some(c) => b.non_manual_window_active_at(now, c, mow, zone),
            None => b.non_manual_window_active_in(now, zone),
        };
        if let Some(ov) = pomodoro {
            b.rt.pomodoro_override = Some(ov);
            let new_effective_pomo = b.effective_pomodoro_for_window(now, non_manual_active);
            if was_in_window && new_effective_pomo != prev_effective_pomo {
                b.rt.cycle_start = now;
            }
        } else if !was_session_active {
            b.rt.pomodoro_override = None;
        }
        if non_manual_active {
            b.rt.undo_grace_until = 0.0;
        } else if !was_in_window && b.config.lock.is_strict() {
            let mut grace_until = (now + STRICT_UNDO_GRACE).min(b.rt.session_until);
            let next_sched = match compiled {
                Some(c) => b.next_sched_start_at(now, c, mow, zone),
                None => b.next_sched_start_in(now, zone),
            };
            if let Some(next_start) = next_sched {
                grace_until = grace_until.min(next_start);
            }
            b.rt.undo_grace_until = if grace_until > now { grace_until } else { 0.0 };
        }
        b.clear_cooldown_unlock();
        b.rt.session_unlocked_until = 0.0;
        b.rt.exit_cooldowns.clear();
        b.rt.lock_boot_id = boot.to_string();
        self.announced_cooldowns.remove(id);
        Ok(())
    }

    pub(super) fn start(
        &mut self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
        now: f64,
    ) -> R<()> {
        if minutes == 0 || minutes > MAX_SESSION_MINUTES {
            return Err("Pick a duration between 1 minute and 30 days".into());
        }
        let pomodoro = pomodoro.map(PomodoroOverride::sanitized);
        let boot = self.boot_id.clone();
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        let needs_exit_cooldown =
            self.validate_start_block(id, minutes, pomodoro, now, &boot, &zone, mow)?;
        if needs_exit_cooldown {
            self.require_exit_cooldown(id, ExitCooldownAction::Update, "Weakening", now)?;
        }
        self.apply_start_block(id, minutes, pomodoro, now, &boot, &zone, mow)?;
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn start_blocks(&mut self, ids: &[String], minutes: u32, now: f64) -> R<()> {
        if minutes == 0 || minutes > MAX_SESSION_MINUTES {
            return Err("Pick a duration between 1 minute and 30 days".into());
        }
        let mut unique_ids = Vec::with_capacity(ids.len());
        let mut seen = std::collections::HashSet::with_capacity(ids.len());
        for id in ids {
            if seen.insert(id.as_str()) {
                unique_ids.push(id.as_str());
            }
        }
        if unique_ids.is_empty() {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Pick at least one block to start",
            ));
        }
        let boot = self.boot_id.clone();
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        // Phase 1: validate every block before mutating any runtime state.
        for &id in &unique_ids {
            let _ = self.validate_start_block(id, minutes, None, now, &boot, &zone, mow)?;
        }
        // Phase 2: apply the shared start transition to all validated blocks.
        for &id in &unique_ids {
            self.apply_start_block(id, minutes, None, now, &boot, &zone, mow)?;
        }
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn schedule_session(
        &mut self,
        id: &str,
        start_ts: f64,
        end_ts: f64,
        now: f64,
    ) -> R<()> {
        if !start_ts.is_finite() || !end_ts.is_finite() || start_ts <= now {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Choose a start time in the future",
            ));
        }
        if end_ts <= start_ts {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "End time must be after start time",
            ));
        }
        let max_secs = MAX_SESSION_MINUTES as f64 * 60.0;
        let duration = end_ts - start_ts;
        if duration < 60.0 || duration > max_secs {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Pick a duration between 1 minute and 30 days",
            ));
        }
        let b = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if self.block_blocks_nothing(b) {
            return Err(format!(
                "“{}” has nothing to block yet. Add a website or an app first.",
                b.config.name
            )
            .into());
        }
        let mut combined: Vec<[f64; 2]> = b
            .config
            .one_off_sessions
            .iter()
            .copied()
            .filter(|s| s[1] > now)
            .collect();
        combined.push([start_ts, end_ts]);
        let merged = normalize_one_off_sessions(&combined);
        if merged.len() > MAX_ONE_OFF_SESSIONS {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                format!("A block can hold at most {MAX_ONE_OFF_SESSIONS} scheduled sessions"),
            ));
        }
        if let Some(&[m_start, m_end]) = merged.iter().find(|&&[s, e]| s <= start_ts && e >= end_ts)
        {
            if m_end - m_start > max_secs {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    "Pick a duration between 1 minute and 30 days",
                ));
            }
            if b.config.lock == LockKind::Hardcore {
                let continues_active = m_start <= now + HARDCORE_BREAK
                    || b.hardcore_until(now)
                        .is_some_and(|until| m_start <= until + HARDCORE_BREAK);
                if continues_active {
                    let eff_start = b.window(now).map_or(m_start, |w| w.0.min(m_start));
                    self.check_hardcore_length(&b.config.name, eff_start, m_end, now)?;
                } else if m_end - m_start > MAX_HARDCORE_SECONDS {
                    return Err(format!(
                        "“{}” is hardcore, so a scheduled session can run for at most 7 days in one go.",
                        b.config.name
                    )
                    .into());
                }
            }
        }
        let b = self.block_mut(id)?;
        Arc::make_mut(&mut b.config).one_off_sessions = merged;
        if b.rt.undo_grace_until > now
            && let Some(next_start) = b.next_one_off_start(now)
            && next_start < b.rt.undo_grace_until
        {
            b.rt.undo_grace_until = next_start;
            self.runtime_dirty = true;
        }
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn cancel_scheduled_session(&mut self, id: &str, start_ts: f64, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        if !start_ts.is_finite() {
            return Err(RequestError::new(
                ErrorCode::InvalidInput,
                "Invalid scheduled session timestamp",
            ));
        }
        let boot = self.boot_id.clone();
        let zone = self.effective_zone();
        let mow = minute_of_week_in(now, &zone);
        let pos = {
            let b = self
                .p
                .blocks
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
            let in_window = self.block_window_at(b, now, mow).is_some();
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
            if b.settings_locked_for_window(now, &boot, in_window, in_undo_grace) {
                return Err(RequestError::new(
                    ErrorCode::Locked,
                    format!("“{}” is locked. Unlock it first.", b.config.name),
                ));
            }
            if let Some(start) =
                self.commitment_locked_at(b, now, mow, &zone, in_window, in_undo_grace)
            {
                return Err(commitment_locked_error(&b.config, "cancelled", start, now));
            }
            if b.config
                .one_off_sessions
                .iter()
                .any(|&[s, e]| s <= now && e > now && (s - start_ts).abs() < 1.0)
            {
                return Err(RequestError::new(
                    ErrorCode::InvalidInput,
                    "That session has already started. Stop the block instead.",
                ));
            }
            let Some(pos) = b
                .config
                .one_off_sessions
                .iter()
                .position(|&[s, _]| s > now && (s - start_ts).abs() < 1.0)
            else {
                return Err(RequestError::new(
                    ErrorCode::NotFound,
                    "No matching upcoming scheduled session",
                ));
            };
            pos
        };
        self.require_exit_cooldown(
            id,
            ExitCooldownAction::SchedulePause,
            "Cancelling a scheduled session for",
            now,
        )?;
        let b = self.block_mut(id)?;
        let removed_start = Arc::make_mut(&mut b.config).one_off_sessions.remove(pos)[0];
        let target_sec = removed_start.round() as i64;
        self.sent_warnings.retain(|k| {
            !(k.block_id == id && k.kind == WarningKind::Schedule && k.target_sec == target_sec)
        });
        self.bump_config_version();
        self.config_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }

    pub(super) fn stop(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let boot = self.boot_id.clone();
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        let b = self
            .p
            .blocks
            .iter()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        let in_window = self.block_window_at(b, now, mow).is_some();
        let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, &zone);
        if b.session_locked_for_window(now, &boot, in_window, in_undo_grace) {
            return Err(RequestError::new(
                ErrorCode::Locked,
                format!("“{}” is locked. Unlock it first.", b.config.name),
            ));
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Stop, "Stopping", now)?;
        let compiled = self.compiled_schedules.get(id);
        let b = self
            .p
            .blocks
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| RequestError::new(ErrorCode::NotFound, "No such block"))?;
        if !in_undo_grace {
            let sched = match compiled {
                Some(c) => b.sched_window_at(now, c, mow),
                None => b.sched_window_in(now, &zone),
            };
            if let Some((_, end)) = sched {
                b.rt.skip_until = b.rt.skip_until.max(end.min(now + DAY));
            }
            if let Some((_, end)) = b.usage_window_in(now, &zone) {
                b.rt.skip_until = b.rt.skip_until.max(end.min(now + DAY));
            }
        }
        let mut config_changed = false;
        if b.config
            .one_off_sessions
            .iter()
            .any(|&[s, e]| s <= now && e > now)
        {
            Arc::make_mut(&mut b.config)
                .one_off_sessions
                .retain(|&[s, e]| !(s <= now && e > now));
            config_changed = true;
        }
        b.rt.session_until = 0.0;
        b.rt.session_start = 0.0;
        b.rt.pomodoro_override = None;
        b.rt.undo_grace_until = 0.0;
        b.clear_cooldown_unlock();
        b.rt.session_unlocked_until = 0.0;
        b.rt.exit_cooldowns.clear();
        b.rt.pause_until = 0.0;
        b.rt.pause_grant = 0.0;
        b.rt.pause_key.clear();
        b.rt.break_cooldown_until = 0.0;
        self.sent_warnings.retain(|k| k.block_id != id);
        self.announced_cooldowns.remove(id);
        if config_changed {
            self.bump_config_version();
            self.config_dirty = true;
        }
        self.runtime_dirty = true;
        self.plan_dirty = true;
        Ok(())
    }
}

pub(crate) fn prune_sessions_vec(sessions: &mut Vec<SessionRecord>, now: f64) {
    let cutoff = now - MAX_SESSION_HISTORY_DAYS * DAY;
    sessions.retain(|rec| rec.end_ts.is_none() || rec.end_ts.unwrap_or(rec.start_ts) >= cutoff);
    if sessions.len() > MAX_SESSION_HISTORY {
        // Keep the newest MAX_SESSION_HISTORY records by start_ts (preserving open sessions).
        sessions.sort_by(|a, b| {
            a.start_ts
                .total_cmp(&b.start_ts)
                .then_with(|| a.id.cmp(&b.id))
        });
        let excess = sessions.len() - MAX_SESSION_HISTORY;
        sessions.drain(0..excess);
    }
}

fn is_empty_day(day: &DayStats) -> bool {
    day.focus_seconds <= 0.0
        && day.blocked_apps == 0
        && day.blocked_websites == 0
        && day.apps.is_empty()
        && day.websites.is_empty()
}

struct DayStatsFieldsMut<'a> {
    focus_seconds: &'a mut f64,
    blocked_apps: &'a mut u32,
    apps: &'a mut BTreeMap<String, u32>,
    blocked_websites: &'a mut u32,
    websites: &'a mut BTreeMap<String, u32>,
}

struct DayStatsFieldsRef<'a> {
    focus_seconds: f64,
    blocked_apps: u32,
    apps: &'a BTreeMap<String, u32>,
    blocked_websites: u32,
    websites: &'a BTreeMap<String, u32>,
}

fn merge_stats_fields(cur: DayStatsFieldsMut<'_>, imp: DayStatsFieldsRef<'_>, max_websites: usize) {
    *cur.focus_seconds = cur.focus_seconds.max(imp.focus_seconds);
    *cur.blocked_apps = (*cur.blocked_apps).max(imp.blocked_apps);
    for (app, &count) in imp.apps {
        let entry = cur.apps.entry(app.clone()).or_default();
        *entry = (*entry).max(count);
    }
    *cur.blocked_websites = (*cur.blocked_websites).max(imp.blocked_websites);
    for (site, &count) in imp.websites {
        if let Some(existing) = cur.websites.get_mut(site) {
            *existing = (*existing).max(count);
        } else if cur.websites.len() < max_websites {
            cur.websites.insert(site.clone(), count);
        }
    }
}

pub(crate) fn merge_block_day_stats(
    cur: &mut BlockDayStats,
    imp: &BlockDayStats,
    max_websites: usize,
) {
    merge_stats_fields(
        DayStatsFieldsMut {
            focus_seconds: &mut cur.focus_seconds,
            blocked_apps: &mut cur.blocked_apps,
            apps: &mut cur.apps,
            blocked_websites: &mut cur.blocked_websites,
            websites: &mut cur.websites,
        },
        DayStatsFieldsRef {
            focus_seconds: imp.focus_seconds,
            blocked_apps: imp.blocked_apps,
            apps: &imp.apps,
            blocked_websites: imp.blocked_websites,
            websites: &imp.websites,
        },
        max_websites,
    );
}

pub(crate) fn merge_day_stats(cur: &mut DayStats, imp: &DayStats, max_websites: usize) {
    merge_stats_fields(
        DayStatsFieldsMut {
            focus_seconds: &mut cur.focus_seconds,
            blocked_apps: &mut cur.blocked_apps,
            apps: &mut cur.apps,
            blocked_websites: &mut cur.blocked_websites,
            websites: &mut cur.websites,
        },
        DayStatsFieldsRef {
            focus_seconds: imp.focus_seconds,
            blocked_apps: imp.blocked_apps,
            apps: &imp.apps,
            blocked_websites: imp.blocked_websites,
            websites: &imp.websites,
        },
        max_websites,
    );
    for (bid, bimp) in &imp.blocks {
        let bcur = cur.blocks.entry(bid.clone()).or_default();
        merge_block_day_stats(bcur, bimp, max_websites);
    }
}

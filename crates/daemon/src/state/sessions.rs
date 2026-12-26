use std::collections::BTreeMap;
use std::sync::Arc;

use deepwork_core::model::{
    Block, DAY, EXIT_COOLDOWN_SECONDS, ExitCooldown, ExitCooldownAction, HARDCORE_BREAK, LockKind,
    MAX_HARDCORE_SECONDS, MAX_ONE_OFF_SESSIONS, PomodoroOverride, STRICT_UNDO_GRACE,
    normalize_one_off_sessions, pomodoro_weakened, today_key,
};
use deepwork_core::protocol::{
    BlockDayStats, DayStats, ErrorCode, FREEZE_SESSION_BLOCK_ID, MAX_SESSION_NOTE_CHARS,
    SessionHistoryPage, SessionRecord, SessionTrigger, Stats,
};

use super::warnings::WarningKind;
use super::{Daemon, MAX_SESSION_MINUTES, R, refuse, seconds_text, unlocked_active};

/// Maximum number of session records retained on disk.
pub(crate) const MAX_SESSION_HISTORY: usize = 1_000;
/// Maximum age (in days) of completed session records retained on disk.
pub(crate) const MAX_SESSION_HISTORY_DAYS: f64 = 400.0;
/// Upper bound on sessions returned in a single paginated IPC response.
pub(crate) const MAX_SESSION_PAGE_LIMIT: usize = 200;

/// A block that was on this many seconds before the service started is still
/// in the same session: the service was updated or restarted.
const RESTART_GAP: f64 = 60.0;

const BAD_DURATION: &str = "Pick a duration between 1 minute and 30 days";

pub(super) fn exit_cooldown_needed(action: &str) -> R<()> {
    let wait = seconds_text(EXIT_COOLDOWN_SECONDS);
    let message = format!(
        "{action} requires a {EXIT_COOLDOWN_SECONDS}-second cooldown. Try again in {wait}."
    );
    refuse(ErrorCode::Cooldown, message)
}

fn exit_cooldown_active(name: &str, until: f64, now: f64) -> R<()> {
    let wait = seconds_text(until - now);
    let message = format!("Cooldown active for “{name}”. Try again in {wait}.");
    refuse(ErrorCode::Cooldown, message)
}

/// A session that somebody starts by hand, on this computer or on another one.
pub(super) struct Start {
    pub since: f64,
    pub until: f64,
    pub pomodoro: Option<PomodoroOverride>,
    /// Whether a strict one can be undone for a moment.
    pub can_undo: bool,
}

impl Start {
    fn now(minutes: u32, pomodoro: Option<PomodoroOverride>, now: f64) -> Self {
        Self {
            since: now,
            until: now + minutes as f64 * 60.0,
            pomodoro,
            can_undo: true,
        }
    }
}

impl Daemon {
    fn next_session_id(&mut self, now: f64) -> String {
        self.next_session_seq = self.next_session_seq.wrapping_add(1);
        format!(
            "{:013x}-{:06x}",
            (now * 1000.0) as u64,
            self.next_session_seq
        )
    }

    /// The record of a block that is on.
    pub(super) fn running_session(&mut self, block_id: &str) -> Option<&mut SessionRecord> {
        let running = |s: &&mut SessionRecord| s.block_id == block_id && s.end_ts.is_none();
        self.sessions.iter_mut().rfind(running)
    }

    /// Open a new session record for `block_id` unless an open record already
    /// exists. Returns whether the block was already on before the service
    /// restarted: its record goes on then, and nobody needs to hear that it
    /// is on.
    pub(super) fn open_session(
        &mut self,
        block_id: &str,
        block_name: &str,
        trigger: SessionTrigger,
        now: f64,
    ) -> bool {
        if let Some(existing) = self.running_session(block_id) {
            if existing.block_name != block_name {
                existing.block_name = block_name.into();
                self.sessions_dirty = true;
            }
            return false;
        }
        self.sessions_dirty = true;
        let ended_lately = |end| (0.0..=RESTART_GAP).contains(&(now - end));
        if self.cached_plan.is_none()
            && let Some(last) = self.sessions.iter_mut().rfind(|s| s.block_id == block_id)
            && last.end_ts.is_some_and(ended_lately)
        {
            last.end_ts = None;
            last.block_name = block_name.into();
            return true;
        }
        let id = self.next_session_id(now);
        self.sessions.push(SessionRecord {
            id,
            block_id: block_id.into(),
            block_name: block_name.into(),
            trigger,
            start_ts: now,
            end_ts: None,
            focus_seconds: 0.0,
            blocked_count: 0,
            note: String::new(),
        });
        prune_sessions(&mut self.sessions, now);
        false
    }

    /// Close the open session record for `block_id`, if any.
    pub(super) fn close_session(&mut self, block_id: &str, now: f64) {
        self.close_sessions(
            now,
            |rec| rec.block_id == block_id,
            |rec| now.max(rec.start_ts),
        );
    }

    /// Close every currently open session record (used on daemon shutdown and
    /// restart recovery).
    pub fn finalize_open_sessions(&mut self, now: f64) {
        let end = |rec: &SessionRecord| {
            if now.is_finite() && now >= rec.start_ts {
                now
            } else {
                rec.start_ts + rec.focus_seconds.max(0.0)
            }
        };
        self.close_sessions(now, |_| true, end);
    }

    fn close_sessions(
        &mut self,
        now: f64,
        which: impl Fn(&SessionRecord) -> bool,
        end: impl Fn(&SessionRecord) -> f64,
    ) {
        let open = |rec: &&mut SessionRecord| rec.end_ts.is_none() && which(rec);
        let mut closed = false;
        for rec in self.sessions.iter_mut().filter(open) {
            rec.end_ts = Some(end(rec));
            closed = true;
        }
        if closed {
            prune_sessions(&mut self.sessions, now);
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
            let date = today_key(rec.start_ts);
            if rec.block_id == FREEZE_SESSION_BLOCK_ID
                && rec.start_ts.is_finite()
                && rec.focus_seconds.is_finite()
                && rec.focus_seconds > 0.0
                && date > cutoff
            {
                *freeze_by_day.entry(date).or_default() += rec.focus_seconds;
            }
        }
        for (date, seconds) in freeze_by_day {
            let day = self.p.stats.entry(date).or_default();
            let freeze = day
                .blocks
                .entry(FREEZE_SESSION_BLOCK_ID.into())
                .or_default();
            if freeze.focus_seconds <= 0.0 {
                freeze.focus_seconds = seconds;
                day.focus_seconds = day.focus_seconds.max(seconds);
                self.stats_dirty = true;
            }
        }
    }

    pub(super) fn add_session_blocked(&mut self, block_id: &str, count: u32) {
        if let Some(rec) = self.running_session(block_id) {
            rec.blocked_count = rec.blocked_count.saturating_add(count);
        }
    }

    /// Filter daily statistics by date range (or `days` lookback, capped at 400)
    /// and optional `block_id` projection.
    pub(super) fn query_stats(
        &self,
        days: u32,
        range: [Option<&str>; 2],
        block_id: Option<&str>,
        now: f64,
    ) -> Stats {
        let days = match days {
            _ if range != [None, None] => 0,
            0 => 60,
            _ => days.min(400),
        };
        let cutoff = today_key(now - days as f64 * DAY);
        let earliest = today_key(now - 400.0 * DAY);
        let [start, _] = range;
        let block = block_id.filter(|id| !id.is_empty());
        let mut out = Stats::new();
        for (date, day) in &self.p.stats {
            let too_old = days > 0 && *date <= cutoff;
            let before = start.is_some_and(|start| !start.is_empty()) && *date < earliest;
            if too_old || before || !in_range(date, range) {
                continue;
            }
            let day = match block {
                Some(id) => match day.blocks.get(id) {
                    Some(b) if *b != BlockDayStats::default() => day.project_block(id, true),
                    _ => continue,
                },
                None => day.clone(),
            };
            out.insert(date.clone(), day);
        }
        out
    }

    /// Query persisted session history newest-first with optional date range,
    /// block filter, substring search, and pagination.
    pub(super) fn query_session_history(
        &self,
        range: [Option<&str>; 2],
        block_id: Option<&str>,
        query: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> SessionHistoryPage {
        let block = block_id.filter(|id| !id.is_empty());
        let needle = query.unwrap_or_default().trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&needle);
        let matches = |rec: &&SessionRecord| {
            block.is_none_or(|id| rec.block_id == id)
                && in_range(&today_key(rec.start_ts), range)
                && (has(&rec.block_name) || has(&rec.note))
        };
        let mut matched: Vec<_> = self.sessions.iter().filter(matches).collect();
        matched.sort_by(|a, b| by_start(b, a));
        let total = matched.len();
        let limit = limit.clamp(1, MAX_SESSION_PAGE_LIMIT);
        let page = matched.into_iter().skip(offset).take(limit);
        let sessions: Vec<_> = page.cloned().collect();
        let has_more = offset.saturating_add(sessions.len()) < total;
        SessionHistoryPage {
            sessions,
            total,
            has_more,
        }
    }

    pub(super) fn update_session_note(&mut self, id: &str, note: &str) -> R<SessionRecord> {
        let note = note.trim();
        if note.chars().count() > MAX_SESSION_NOTE_CHARS {
            let max = MAX_SESSION_NOTE_CHARS;
            return Err(format!("Session note must be at most {max} characters.").into());
        }
        let Some(rec) = self.sessions.iter_mut().find(|s| s.id == id) else {
            return refuse(ErrorCode::NotFound, "Session record not found.");
        };
        rec.note = note.into();
        self.sessions_dirty = true;
        Ok(rec.clone())
    }

    /// Makes someone wait before they weaken a block without a lock that is on:
    /// refused until a wait is over, which starts with the first try.
    fn exit_wait(&mut self, id: &str, action: ExitCooldownAction, verb: &str, now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        let changes = matches!(
            action,
            ExitCooldownAction::Update | ExitCooldownAction::Delete
        );
        if !unlocked_active(b, now) || !changes && !b.in_window(now) {
            return Ok(());
        }
        let name = &b.config.name;
        match b.rt.exit_cooldowns.get(&action) {
            Some(wait) if wait.is_ready(now) => Ok(()),
            Some(wait) if wait.is_valid(now) => exit_cooldown_active(name, wait.until, now),
            _ => {
                let refusal = exit_cooldown_needed(&format!("{verb} “{name}”"));
                let wait = ExitCooldown::new(now + EXIT_COOLDOWN_SECONDS);
                b.rt.exit_cooldowns.insert(action, wait);
                self.runtime_dirty = true;
                refusal
            }
        }
    }

    pub(super) fn require_exit_cooldown(
        &mut self,
        id: &str,
        action: ExitCooldownAction,
        verb: &str,
        now: f64,
    ) -> R<()> {
        self.exit_wait(id, action, verb, now)?;
        self.end_exit_wait(id, action, now)
    }

    fn end_exit_wait(&mut self, id: &str, action: ExitCooldownAction, now: f64) -> R<()> {
        let waits = &mut self.block_mut(id)?.rt.exit_cooldowns;
        if waits.get(&action).is_some_and(|wait| wait.is_ready(now)) {
            waits.remove(&action);
            self.runtime_dirty = true;
        }
        Ok(())
    }

    /// [`Self::require_exit_cooldown`] for changes that weaken several blocks.
    /// All of the waits start with the first try, so that they don't come one
    /// after another.
    pub(super) fn require_exit_cooldowns(&mut self, ids: &[String], now: f64) -> R<()> {
        let action = ExitCooldownAction::Update;
        let waits: Vec<_> = ids
            .iter()
            .map(|id| self.exit_wait(id, action, "Weakening", now))
            .collect();
        waits.into_iter().collect::<R<()>>()?;
        ids.iter()
            .try_for_each(|id| self.end_exit_wait(id, action, now))
    }

    pub(super) fn cancel_exit(&mut self, id: &str) -> R<()> {
        self.block_mut(id)?.rt.exit_cooldowns.clear();
        self.runtime_dirty = true;
        Ok(())
    }

    pub(super) fn extend_exit(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let b = self.block_mut(id)?;
        let active = unlocked_active(b, now);
        let name = &b.config.name;
        let waits = &mut b.rt.exit_cooldowns;
        let mut extended = false;
        for wait in waits.values_mut().filter(|w| active && w.can_extend(now)) {
            wait.until = now;
            wait.extensions += 1;
            extended = true;
        }
        if extended {
            self.runtime_dirty = true;
            return Ok(());
        }
        if active && waits.values().any(|w| w.is_ready(now)) {
            let message = format!("Exit window for “{name}” can't be extended any further.");
            return refuse(ErrorCode::Cooldown, message);
        }
        let until = waits.values().map(|w| w.until).fold(0.0, f64::max);
        if until > now {
            return exit_cooldown_active(name, until, now);
        }
        waits.retain(|_, w| w.is_valid(now));
        let message = format!("No ready exit window to extend for “{name}”.");
        self.runtime_dirty = true;
        refuse(ErrorCode::Cooldown, message)
    }

    fn check_not_empty(&self, b: &Block) -> R<()> {
        if !self.blocks_nothing(b) {
            return Ok(());
        }
        let name = &b.config.name;
        Err(format!("“{name}” has nothing to block yet. Add a website or an app first.").into())
    }

    /// Whether a block may start, and if so, whether that takes a wait: its breaks
    /// could become more or longer.
    fn check_start(&self, id: &str, start: &Start, now: f64) -> R<bool> {
        let seconds = (start.until - now).round();
        if !(seconds > 0.0 && seconds <= MAX_SESSION_MINUTES as f64 * 60.0) {
            return Err(BAD_DURATION.into());
        }
        let b = self.find_block(id)?;
        let name = &b.config.name;
        let window = b.window(now);
        if b.config.lock == LockKind::Hardcore {
            let since = window.map_or(now, |w| w.0);
            self.check_hardcore_length(name, since, start.until, now)?;
        }
        self.check_not_empty(b)?;
        let weakens = start.pomodoro.is_some_and(|new| {
            pomodoro_weakened(b.effective_pomodoro(now), new)
                || pomodoro_weakened(b.config.pomodoro_config(), new)
        });
        if weakens && self.block_locked(b, now) {
            let when = if window.is_some() {
                "while running"
            } else {
                "right now"
            };
            let message = format!("“{name}” is locked and can't add or lengthen breaks {when}");
            return refuse(ErrorCode::Locked, message);
        }
        Ok(weakens && unlocked_active(b, now))
    }

    fn apply_start(&mut self, id: &str, start: Start, now: f64) -> R<()> {
        let Start {
            since,
            until,
            pomodoro,
            can_undo,
        } = start;
        let boot = self.boot_id.clone();
        let b = self.block_mut(id)?;
        let was_on = b.in_window(now);
        let was_in_session = b.session_active(now);
        let rhythm = b.effective_pomodoro(now);
        if !was_on {
            b.rt.cycle_start = since;
        }
        if !was_in_session {
            b.rt.session_start = since;
            b.rt.pomodoro_override = None;
        }
        b.rt.session_until = b.rt.session_until.max(until);
        // Before the rest looks at it, so that a scheduled window or a used up
        // limit that is on again can't get a manual start's grace or breaks.
        b.rt.skip_until = 0.0;
        if pomodoro.is_some() {
            b.rt.pomodoro_override = pomodoro;
            if was_on && b.effective_pomodoro(now) != rhythm {
                b.rt.cycle_start = now;
            }
        }
        if b.non_manual_window_active(now) {
            b.rt.undo_grace_until = 0.0;
        } else if can_undo && !was_on && b.config.lock.is_strict() {
            let next = b.next_sched_start(now).unwrap_or(f64::INFINITY);
            let until = (now + STRICT_UNDO_GRACE).min(b.rt.session_until);
            b.rt.undo_grace_until = super::upcoming(until.min(next), now);
        }
        b.rt.clear_cooldown_unlock();
        b.rt.session_unlocked_until = 0.0;
        b.rt.exit_cooldowns.clear();
        b.rt.lock_boot_id = boot;
        self.announced_cooldowns.remove(id);
        self.runtime_changed();
        Ok(())
    }

    pub(super) fn start(
        &mut self,
        id: &str,
        minutes: u32,
        pomodoro: Option<PomodoroOverride>,
        coach: Option<deepwork_core::coach::CoachSessionSetup>,
        now: f64,
    ) -> R<()> {
        let pomodoro = pomodoro.map(PomodoroOverride::sanitized);
        self.start_session(id, Start::now(minutes, pomodoro, now), now)?;
        if let Some(setup) = coach {
            self.attach_coach_session(setup, vec![id.to_string()], minutes, now)?;
        }
        Ok(())
    }

    pub(super) fn start_session(&mut self, id: &str, start: Start, now: f64) -> R<()> {
        if self.check_start(id, &start, now)? {
            self.require_exit_cooldown(id, ExitCooldownAction::Update, "Weakening", now)?;
        }
        self.apply_start(id, start, now)
    }

    /// Starts all of these blocks, or none of them.
    pub(super) fn start_blocks(
        &mut self,
        ids: &[String],
        minutes: u32,
        coach: Option<deepwork_core::coach::CoachSessionSetup>,
        now: f64,
    ) -> R<()> {
        if ids.is_empty() {
            return Err("Pick at least one block to start".into());
        }
        for id in ids {
            self.check_start(id, &Start::now(minutes, None, now), now)?;
        }
        ids.iter()
            .try_for_each(|id| self.apply_start(id, Start::now(minutes, None, now), now))?;
        if let Some(setup) = coach {
            self.attach_coach_session(setup, ids.to_vec(), minutes, now)?;
        }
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
            return Err("Choose a start time in the future".into());
        }
        if end_ts <= start_ts {
            return Err("End time must be after start time".into());
        }
        let max_secs = MAX_SESSION_MINUTES as f64 * 60.0;
        if !(60.0..=max_secs).contains(&(end_ts - start_ts)) {
            return Err(BAD_DURATION.into());
        }
        let b = self.find_block(id)?;
        self.check_not_empty(b)?;
        let mut sessions = b.config.one_off_sessions.clone();
        sessions.retain(|s| s[1] > now);
        sessions.push([start_ts, end_ts]);
        let merged = normalize_one_off_sessions(&sessions);
        if merged.len() > MAX_ONE_OFF_SESSIONS {
            let max = MAX_ONE_OFF_SESSIONS;
            return Err(format!("A block can hold at most {max} scheduled sessions").into());
        }
        let has_new = |s: &&[f64; 2]| s[0] <= start_ts && s[1] >= end_ts;
        if let Some(&[start, end]) = merged.iter().find(has_new) {
            if end - start > max_secs {
                return Err(BAD_DURATION.into());
            }
            if b.config.lock == LockKind::Hardcore {
                let name = &b.config.name;
                let on_until = b.hardcore_until(now).unwrap_or(now).max(now);
                if start <= on_until + HARDCORE_BREAK {
                    let start = b.window(now).map_or(start, |w| w.0.min(start));
                    self.check_hardcore_length(name, start, end, now)?;
                } else if end - start > MAX_HARDCORE_SECONDS {
                    return Err(format!(
                        "“{name}” is hardcore, so a scheduled session can run for at most 7 days in one go."
                    )
                    .into());
                }
            }
        }
        let b = self.block_mut(id)?;
        let next = merged.iter().map(|s| s[0]).find(|start| *start > now);
        Arc::make_mut(&mut b.config).one_off_sessions = merged;
        if let Some(next) = next.filter(|next| (now..b.rt.undo_grace_until).contains(next)) {
            b.rt.undo_grace_until = next;
            self.runtime_dirty = true;
        }
        self.config_changed();
        Ok(())
    }

    pub(super) fn cancel_scheduled_session(&mut self, id: &str, start_ts: f64, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        if !start_ts.is_finite() {
            return Err("Invalid scheduled session timestamp".into());
        }
        let b = self.find_block(id)?;
        if b.settings_locked(now, &self.boot_id) {
            return locked_first(b);
        }
        self.check_not_committed(b, "cancelled", now)?;
        let is_it = |s: &[f64; 2]| (s[0] - start_ts).abs() < 1.0;
        let mut sessions = b.config.one_off_sessions.iter();
        if sessions.clone().any(|s| is_it(s) && is_on(s, now)) {
            return Err("That session has already started. Stop the block instead.".into());
        }
        let Some(pos) = sessions.position(|s| is_it(s) && s[0] > now) else {
            return refuse(
                ErrorCode::NotFound,
                "No matching upcoming scheduled session",
            );
        };
        let action = ExitCooldownAction::SchedulePause;
        self.require_exit_cooldown(id, action, "Cancelling a scheduled session for", now)?;
        let config = Arc::make_mut(&mut self.block_mut(id)?.config);
        let at = config.one_off_sessions.remove(pos)[0].round() as i64;
        self.sent_warnings
            .retain(|k| k.block_id != id || k.kind != WarningKind::Schedule || k.target_sec != at);
        self.config_changed();
        Ok(())
    }

    pub(super) fn stop(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let b = self.find_block(id)?;
        if b.session_locked(now, &self.boot_id) {
            return locked_first(b);
        }
        self.require_exit_cooldown(id, ExitCooldownAction::Stop, "Stopping", now)?;
        let b = self.block_mut(id)?;
        if !b.in_undo_grace(now) {
            for (_, end) in [b.sched_window(now), b.usage_window(now)]
                .into_iter()
                .flatten()
            {
                b.rt.skip_until = b.rt.skip_until.max(end.min(now + DAY));
            }
        }
        let stops_one_off = b.config.one_off_sessions.iter().any(|s| is_on(s, now));
        if stops_one_off {
            Arc::make_mut(&mut b.config)
                .one_off_sessions
                .retain(|s| !is_on(s, now));
        }
        self.end_session(id, now)?;
        if stops_one_off {
            self.config_changed();
        }
        Ok(())
    }

    /// Ends a session that was started by hand. The block stays on if its schedule has
    /// it on.
    pub(super) fn end_session(&mut self, id: &str, now: f64) -> R<()> {
        let b = self.block_mut(id)?;
        (b.rt.session_start, b.rt.session_until) = (0.0, 0.0);
        b.rt.pomodoro_override = None;
        b.rt.undo_grace_until = 0.0;
        if !b.in_window(now) {
            b.rt.clear_cooldown_unlock();
            b.rt.session_unlocked_until = 0.0;
            b.rt.exit_cooldowns.clear();
            b.rt.end_pause();
            b.rt.break_cooldown_until = 0.0;
            self.sent_warnings.retain(|k| k.block_id != id);
            self.announced_cooldowns.remove(id);
        }
        self.runtime_changed();
        Ok(())
    }
}

pub(super) fn locked_first<T>(b: &Block) -> R<T> {
    refuse(
        ErrorCode::Locked,
        format!("“{}” is locked. Unlock it first.", b.config.name),
    )
}

fn is_on(session: &[f64; 2], now: f64) -> bool {
    session[0] <= now && session[1] > now
}

/// Whether a date is in a range, whose ends can be empty as well as missing.
fn in_range(date: &str, [start, end]: [Option<&str>; 2]) -> bool {
    let end = end.filter(|end| !end.is_empty());
    start.is_none_or(|start| date >= start) && end.is_none_or(|end| date <= end)
}

fn by_start(a: &SessionRecord, b: &SessionRecord) -> std::cmp::Ordering {
    a.start_ts
        .total_cmp(&b.start_ts)
        .then_with(|| a.id.cmp(&b.id))
}

/// Drops records of sessions that ended long ago, and the oldest ones if there
/// are too many.
pub(super) fn prune_sessions(sessions: &mut Vec<SessionRecord>, now: f64) {
    let cutoff = now - MAX_SESSION_HISTORY_DAYS * DAY;
    sessions.retain(|rec| rec.end_ts.is_none_or(|end| end >= cutoff));
    if sessions.len() > MAX_SESSION_HISTORY {
        sessions.sort_by(by_start);
        sessions.drain(..sessions.len() - MAX_SESSION_HISTORY);
    }
}

/// Adds numbers of the same day from a backup: the higher ones count, as both
/// can have the same in them. New websites only up to `$max` of them.
macro_rules! merge_counts {
    ($cur:expr, $new:expr, $max:expr) => {{
        let (cur, new, max) = ($cur, $new, $max);
        cur.focus_seconds = cur.focus_seconds.max(new.focus_seconds);
        cur.blocked_apps = cur.blocked_apps.max(new.blocked_apps);
        cur.blocked_websites = cur.blocked_websites.max(new.blocked_websites);
        merge_names(&mut cur.apps, &new.apps, usize::MAX);
        merge_names(&mut cur.websites, &new.websites, max);
    }};
}

fn merge_names(cur: &mut BTreeMap<String, u32>, new: &BTreeMap<String, u32>, max: usize) {
    for (name, &count) in new {
        if cur.contains_key(name) || cur.len() < max {
            let sum = cur.entry(name.clone()).or_default();
            *sum = count.max(*sum);
        }
    }
}

pub(super) fn merge_day_stats(cur: &mut DayStats, new: &DayStats, max_websites: usize) {
    merge_counts!(&mut *cur, new, max_websites);
    for (id, new) in &new.blocks {
        merge_counts!(cur.blocks.entry(id.clone()).or_default(), new, max_websites);
    }
}

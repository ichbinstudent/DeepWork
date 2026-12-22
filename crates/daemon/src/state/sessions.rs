use std::collections::BTreeMap;

use deepwork_core::model::{DAY, today_key};
use deepwork_core::protocol::{
    BlockDayStats, DayStats, ErrorCode, MAX_SESSION_NOTE_CHARS, SessionHistoryPage, SessionRecord,
    SessionTrigger, Stats,
};

use super::{Daemon, R, RequestError};

/// Maximum number of session records retained on disk.
pub(crate) const MAX_SESSION_HISTORY: usize = 1_000;
/// Maximum age (in days) of completed session records retained on disk.
pub(crate) const MAX_SESSION_HISTORY_DAYS: f64 = 400.0;
/// Upper bound on sessions returned in a single paginated IPC response.
pub(crate) const MAX_SESSION_PAGE_LIMIT: usize = 200;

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

    /// Open a new session record for `block_id` unless an open record already exists.
    pub(super) fn open_session(
        &mut self,
        block_id: String,
        block_name: String,
        trigger: SessionTrigger,
        now: f64,
    ) {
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
            return;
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
                Some(bid) => project_day_for_block(day, bid),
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

fn project_day_for_block(day: &DayStats, block_id: &str) -> DayStats {
    let Some(b) = day.blocks.get(block_id) else {
        return DayStats::default();
    };
    let mut blocks = BTreeMap::new();
    blocks.insert(block_id.to_string(), b.clone());
    DayStats {
        focus_seconds: b.focus_seconds,
        blocked_apps: b.blocked_apps,
        apps: b.apps.clone(),
        blocked_websites: b.blocked_websites,
        websites: b.websites.clone(),
        blocks,
    }
}

fn is_empty_day(day: &DayStats) -> bool {
    day.focus_seconds <= 0.0
        && day.blocked_apps == 0
        && day.blocked_websites == 0
        && day.apps.is_empty()
        && day.websites.is_empty()
}

pub(crate) fn merge_block_day_stats(
    cur: &mut BlockDayStats,
    imp: &BlockDayStats,
    max_websites: usize,
) {
    cur.focus_seconds = cur.focus_seconds.max(imp.focus_seconds);
    cur.blocked_apps = cur.blocked_apps.max(imp.blocked_apps);
    for (app, &count) in &imp.apps {
        let entry = cur.apps.entry(app.clone()).or_default();
        *entry = (*entry).max(count);
    }
    cur.blocked_websites = cur.blocked_websites.max(imp.blocked_websites);
    for (site, &count) in &imp.websites {
        if let Some(existing) = cur.websites.get_mut(site) {
            *existing = (*existing).max(count);
        } else if cur.websites.len() < max_websites {
            cur.websites.insert(site.clone(), count);
        }
    }
}

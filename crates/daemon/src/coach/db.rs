//! Local SQLite persistence (`coach.db`) for the Adaptive Focus Coach.
//!
//! Runs all SQLite I/O on a dedicated background writer thread (like
//! [`crate::persist::Saver`]) so the daemon's 1-second enforcement loop never
//! stalls on disk writes. Synchronous queries (`review`, `parking_lot`, `reset`)
//! run on the same FIFO queue so callers always observe prior writes.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, mpsc};
use std::thread;

use deepwork_core::Held;
use deepwork_core::coach::{
    CoachResetScope, DriftTriggerSummary, IntervalClose, IntervalOpen, InterventionLog,
    InterventionResponseLog, ParkingInsert, ParkingItemStatus, ParkingLotItem, ParkingTargetKind,
    PostSessionReview, TargetKind,
};
use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA_VERSION: i32 = 1;
const DEFAULT_RETENTION_DAYS: i64 = 90;
const CHANNEL_CAPACITY: usize = 256;

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS coach_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS coach_sessions (
    id                    TEXT PRIMARY KEY,
    intent                TEXT NOT NULL,
    intent_keywords_json  TEXT NOT NULL DEFAULT '[]',
    workflow_tag          TEXT,
    linked_block_ids_json TEXT NOT NULL DEFAULT '[]',
    planned_duration_secs INTEGER NOT NULL,
    started_at            INTEGER NOT NULL,
    ended_at              INTEGER,
    end_reason            TEXT CHECK (end_reason IN ('completed', 'stopped', 'daemon_restart')),
    focus_secs            INTEGER NOT NULL DEFAULT 0,
    drift_secs            INTEGER NOT NULL DEFAULT 0,
    idle_secs             INTEGER NOT NULL DEFAULT 0,
    switch_count          INTEGER NOT NULL DEFAULT 0,
    peak_switches_per_min REAL    NOT NULL DEFAULT 0.0,
    peak_switch_at        INTEGER,
    review_shown_at       INTEGER
);

CREATE INDEX IF NOT EXISTS idx_coach_sessions_started_at
    ON coach_sessions (started_at DESC);

CREATE TABLE IF NOT EXISTS context_events (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT    NOT NULL REFERENCES coach_sessions(id) ON DELETE CASCADE,
    started_at      INTEGER NOT NULL,
    ended_at        INTEGER,
    dwell_secs      INTEGER NOT NULL DEFAULT 0,
    source          TEXT    NOT NULL CHECK (source IN ('desktop', 'browser')),
    app_id          TEXT,
    domain          TEXT,
    title           TEXT,
    is_search_query INTEGER NOT NULL DEFAULT 0,
    classification  TEXT    NOT NULL CHECK (classification IN ('on_task', 'neutral', 'drift', 'idle')),
    drift_score     REAL    NOT NULL DEFAULT 0.0
);

CREATE INDEX IF NOT EXISTS idx_context_events_session_time
    ON context_events (session_id, started_at);
CREATE INDEX IF NOT EXISTS idx_context_events_started_at
    ON context_events (started_at);

CREATE TABLE IF NOT EXISTS interventions (
    id           TEXT    PRIMARY KEY,
    session_id   TEXT    NOT NULL REFERENCES coach_sessions(id) ON DELETE CASCADE,
    stage        INTEGER NOT NULL CHECK (stage IN (1, 2, 3)),
    trigger_kind TEXT    NOT NULL CHECK (trigger_kind IN (
                             'drift', 'high_switching', 'tab_spiral',
                             'snooze_expired', 'repeated_ignore'
                         )),
    target_kind  TEXT    NOT NULL CHECK (target_kind IN ('domain', 'app', 'session')),
    target_key   TEXT    NOT NULL,
    title        TEXT,
    triggered_at INTEGER NOT NULL,
    responded_at INTEGER,
    user_action  TEXT    CHECK (user_action IN (
                             'snooze_5m', 'park_and_close', 'belongs_to_task',
                             'dismissed', 'ignored', 'auto_escalated'
                         )),
    snooze_until INTEGER
);

CREATE INDEX IF NOT EXISTS idx_interventions_session
    ON interventions (session_id, triggered_at);

CREATE TABLE IF NOT EXISTS parking_lot (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id   TEXT    REFERENCES coach_sessions(id) ON DELETE SET NULL,
    workflow_tag TEXT,
    target_kind  TEXT    NOT NULL CHECK (target_kind IN ('tab', 'app')),
    title        TEXT    NOT NULL,
    domain       TEXT,
    url          TEXT,
    app_id       TEXT,
    note         TEXT    NOT NULL DEFAULT '',
    parked_at    INTEGER NOT NULL,
    revealed_at  INTEGER,
    status       TEXT    NOT NULL DEFAULT 'pending'
                         CHECK (status IN ('pending', 'opened', 'archived')),
    exported_at  INTEGER
);

CREATE INDEX IF NOT EXISTS idx_parking_lot_session
    ON parking_lot (session_id, status);
CREATE INDEX IF NOT EXISTS idx_parking_lot_status
    ON parking_lot (status, parked_at DESC);
"#;

pub(crate) fn secs_to_ms(ts: f64) -> i64 {
    if !ts.is_finite() || ts <= 0.0 {
        0
    } else {
        (ts * 1000.0).round() as i64
    }
}

pub(crate) fn ms_to_secs(ms: i64) -> f64 {
    ms as f64 / 1000.0
}

/// Direct synchronous handle to `coach.db` owned by the background worker thread.
pub struct CoachDb {
    conn: Connection,
    open_interval_row_id: Option<i64>,
}

impl CoachDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let conn =
            Connection::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let _ = crate::set_mode(path, 0o600);
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory()
            .map_err(|e| format!("cannot open in-memory coach db: {e}"))?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 3000;",
        )
        .map_err(|e| format!("cannot configure coach db pragmas: {e}"))?;

        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|e| format!("cannot read coach db schema version: {e}"))?;
        if version > SCHEMA_VERSION {
            return Err(format!(
                "coach.db was written by a newer version of DeepWork (schema v{version}, supported up to v{SCHEMA_VERSION})"
            ));
        }
        if version < 1 {
            conn.execute_batch(SCHEMA_V1)
                .map_err(|e| format!("cannot initialize coach db schema v1: {e}"))?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(|e| format!("cannot set coach db schema version: {e}"))?;
            let _ = conn.execute(
                "INSERT OR IGNORE INTO coach_meta (key, value) VALUES ('retention_days', ?1)",
                params![DEFAULT_RETENTION_DAYS.to_string()],
            );
        }
        Ok(Self {
            conn,
            open_interval_row_id: None,
        })
    }

    pub fn finalize_orphaned_sessions(&mut self, now_ms: i64) {
        let _ = self.conn.execute(
            "UPDATE context_events
             SET ended_at = ?1,
                 dwell_secs = MAX(0, (?1 - started_at) / 1000)
             WHERE ended_at IS NULL",
            params![now_ms],
        );
        let _ = self.conn.execute(
            "UPDATE coach_sessions
             SET ended_at = MAX(started_at, ?1),
                 end_reason = 'daemon_restart'
             WHERE ended_at IS NULL",
            params![now_ms],
        );
    }

    pub fn prune_old_events(&mut self, now_ms: i64) {
        let retention_days: i64 = self
            .conn
            .query_row(
                "SELECT value FROM coach_meta WHERE key = 'retention_days'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(DEFAULT_RETENTION_DAYS)
            .clamp(1, 3650);
        let cutoff = now_ms.saturating_sub(retention_days * 86_400 * 1000);
        let _ = self.conn.execute(
            "DELETE FROM context_events WHERE started_at < ?1 AND ended_at IS NOT NULL",
            params![cutoff],
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_session(
        &mut self,
        id: &str,
        intent: &str,
        keywords_json: &str,
        workflow_tag: Option<&str>,
        linked_block_ids_json: &str,
        planned_duration_secs: i64,
        started_at_ms: i64,
    ) -> Result<(), String> {
        self.open_interval_row_id = None;
        self.conn
            .execute(
                "INSERT INTO coach_sessions (
                    id, intent, intent_keywords_json, workflow_tag,
                    linked_block_ids_json, planned_duration_secs, started_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    intent,
                    keywords_json,
                    workflow_tag,
                    linked_block_ids_json,
                    planned_duration_secs,
                    started_at_ms,
                ],
            )
            .map_err(|e| format!("cannot insert coach session: {e}"))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_session(
        &mut self,
        id: &str,
        ended_at_ms: i64,
        end_reason: &str,
        focus_secs: u64,
        drift_secs: u64,
        idle_secs: u64,
        switch_count: u64,
        peak_switches_per_min: f64,
        peak_switch_at_ms: Option<i64>,
    ) -> Result<(), String> {
        self.open_interval_row_id = None;
        self.conn
            .execute(
                "UPDATE coach_sessions
                 SET ended_at = ?2,
                     end_reason = ?3,
                     focus_secs = ?4,
                     drift_secs = ?5,
                     idle_secs = ?6,
                     switch_count = ?7,
                     peak_switches_per_min = ?8,
                     peak_switch_at = ?9
                 WHERE id = ?1",
                params![
                    id,
                    ended_at_ms,
                    end_reason,
                    focus_secs as i64,
                    drift_secs as i64,
                    idle_secs as i64,
                    switch_count as i64,
                    peak_switches_per_min,
                    peak_switch_at_ms,
                ],
            )
            .map_err(|e| format!("cannot update coach session: {e}"))?;
        Ok(())
    }

    pub fn open_interval(&mut self, open: &IntervalOpen) -> Result<(), String> {
        if let Some(prev_id) = self.open_interval_row_id.take() {
            let ended_at = secs_to_ms(open.started_at);
            let _ = self.conn.execute(
                "UPDATE context_events
                 SET ended_at = ?2, dwell_secs = MAX(0, (?2 - started_at) / 1000)
                 WHERE id = ?1 AND ended_at IS NULL",
                params![prev_id, ended_at],
            );
        }
        self.conn
            .execute(
                "INSERT INTO context_events (
                    session_id, started_at, source, app_id, domain, title,
                    is_search_query, classification, drift_score
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    open.session_id,
                    secs_to_ms(open.started_at),
                    open.source.as_str(),
                    open.app_id,
                    open.domain,
                    open.title,
                    i32::from(open.is_search_query),
                    open.classification.as_str(),
                    open.drift_score,
                ],
            )
            .map_err(|e| format!("cannot insert context event: {e}"))?;
        self.open_interval_row_id = Some(self.conn.last_insert_rowid());
        Ok(())
    }

    pub fn close_interval(&mut self, close: &IntervalClose) -> Result<(), String> {
        let Some(row_id) = self.open_interval_row_id.take() else {
            return Ok(());
        };
        self.conn
            .execute(
                "UPDATE context_events SET ended_at = ?2, dwell_secs = ?3 WHERE id = ?1",
                params![row_id, secs_to_ms(close.ended_at), close.dwell_secs as i64],
            )
            .map_err(|e| format!("cannot close context event: {e}"))?;
        Ok(())
    }

    pub fn log_intervention(&mut self, log: &InterventionLog) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO interventions (
                    id, session_id, stage, trigger_kind, target_kind, target_key, title, triggered_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    log.id,
                    log.session_id,
                    log.stage.as_i64(),
                    log.trigger.as_str(),
                    log.target_kind.as_str(),
                    log.target_key,
                    log.title,
                    secs_to_ms(log.triggered_at),
                ],
            )
            .map_err(|e| format!("cannot insert intervention: {e}"))?;
        Ok(())
    }

    pub fn log_intervention_response(
        &mut self,
        resp: &InterventionResponseLog,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE interventions
                 SET responded_at = ?2, user_action = ?3, snooze_until = ?4
                 WHERE id = ?1",
                params![
                    resp.id,
                    secs_to_ms(resp.responded_at),
                    resp.user_action,
                    resp.snooze_until.map(secs_to_ms),
                ],
            )
            .map_err(|e| format!("cannot update intervention response: {e}"))?;
        Ok(())
    }

    pub fn insert_parking_item(&mut self, item: &ParkingInsert) -> Result<i64, String> {
        self.conn
            .execute(
                "INSERT INTO parking_lot (
                    session_id, workflow_tag, target_kind, title, domain, url, app_id, note, parked_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    item.session_id,
                    item.workflow_tag,
                    item.target_kind.as_str(),
                    item.title,
                    item.domain,
                    item.url,
                    item.app_id,
                    item.note,
                    secs_to_ms(item.parked_at),
                ],
            )
            .map_err(|e| format!("cannot insert parking item: {e}"))?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn build_review(
        &mut self,
        session_id: Option<&str>,
        mark_shown_at_ms: Option<i64>,
    ) -> Result<Option<PostSessionReview>, String> {
        let session_row = match session_id {
            Some(id) => self
                .conn
                .query_row(
                    "SELECT id, intent, workflow_tag, started_at, ended_at,
                            focus_secs, drift_secs, idle_secs, switch_count,
                            peak_switches_per_min, peak_switch_at
                     FROM coach_sessions
                     WHERE id = ?1 AND ended_at IS NOT NULL",
                    params![id],
                    parse_session_row,
                )
                .optional(),
            None => self
                .conn
                .query_row(
                    "SELECT id, intent, workflow_tag, started_at, ended_at,
                            focus_secs, drift_secs, idle_secs, switch_count,
                            peak_switches_per_min, peak_switch_at
                     FROM coach_sessions
                     WHERE ended_at IS NOT NULL
                     ORDER BY ended_at DESC
                     LIMIT 1",
                    [],
                    parse_session_row,
                )
                .optional(),
        }
        .map_err(|e| format!("cannot query coach session review: {e}"))?;

        let Some(mut review) = session_row else {
            return Ok(None);
        };

        // Aggregate drift triggers from context_events and interventions.
        let mut triggers: BTreeMap<(TargetKind, String), (u64, u32)> = BTreeMap::new();
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT COALESCE(domain, app_id, '') AS target,
                            CASE WHEN domain IS NOT NULL THEN 'domain' ELSE 'app' END AS kind,
                            SUM(dwell_secs) AS total_secs
                     FROM context_events
                     WHERE session_id = ?1 AND classification = 'drift'
                     GROUP BY kind, target",
                )
                .map_err(|e| format!("cannot query drift triggers: {e}"))?;
            let rows = stmt
                .query_map(params![review.session_id], |row| {
                    let target: String = row.get(0)?;
                    let kind: String = row.get(1)?;
                    let secs: i64 = row.get(2)?;
                    Ok((kind, target, secs.max(0) as u64))
                })
                .map_err(|e| format!("cannot read drift triggers: {e}"))?;
            for row in rows.flatten() {
                if row.1.is_empty() {
                    continue;
                }
                let kind = if row.0 == "domain" {
                    TargetKind::Domain
                } else {
                    TargetKind::App
                };
                triggers.entry((kind, row.1)).or_default().0 += row.2;
            }
        }
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT target_kind, target_key, COUNT(*)
                     FROM interventions
                     WHERE session_id = ?1 AND target_kind IN ('domain', 'app')
                     GROUP BY target_kind, target_key",
                )
                .map_err(|e| format!("cannot query intervention counts: {e}"))?;
            let rows = stmt
                .query_map(params![review.session_id], |row| {
                    let kind: String = row.get(0)?;
                    let key: String = row.get(1)?;
                    let count: i64 = row.get(2)?;
                    Ok((kind, key, count.max(0) as u32))
                })
                .map_err(|e| format!("cannot read intervention counts: {e}"))?;
            for row in rows.flatten() {
                let kind = if row.0 == "domain" {
                    TargetKind::Domain
                } else {
                    TargetKind::App
                };
                triggers.entry((kind, row.1)).or_default().1 += row.2;
            }
        }

        let mut top: Vec<DriftTriggerSummary> = triggers
            .into_iter()
            .map(
                |((target_kind, target_key), (drift_secs, intervention_count))| {
                    DriftTriggerSummary {
                        target_kind,
                        target_key,
                        drift_secs,
                        intervention_count,
                    }
                },
            )
            .collect();
        top.sort_by(|a, b| {
            b.drift_secs
                .cmp(&a.drift_secs)
                .then_with(|| b.intervention_count.cmp(&a.intervention_count))
                .then_with(|| a.target_key.cmp(&b.target_key))
        });
        top.truncate(8);
        review.top_drift_triggers = top;

        // Mark session review shown and reveal its parked items.
        if let Some(shown_ms) = mark_shown_at_ms {
            let _ = self.conn.execute(
                "UPDATE coach_sessions SET review_shown_at = COALESCE(review_shown_at, ?2) WHERE id = ?1",
                params![review.session_id, shown_ms],
            );
            let _ = self.conn.execute(
                "UPDATE parking_lot SET revealed_at = COALESCE(revealed_at, ?2) WHERE session_id = ?1",
                params![review.session_id, shown_ms],
            );
        }

        review.parked_items = self.list_parking_for_session(&review.session_id)?;
        Ok(Some(review))
    }

    fn list_parking_for_session(&self, session_id: &str) -> Result<Vec<ParkingLotItem>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, session_id, workflow_tag, target_kind, title, domain, url, app_id,
                        note, parked_at, revealed_at, status
                 FROM parking_lot
                 WHERE session_id = ?1
                 ORDER BY parked_at ASC",
            )
            .map_err(|e| format!("cannot query session parking lot: {e}"))?;
        let rows = stmt
            .query_map(params![session_id], parse_parking_row)
            .map_err(|e| format!("cannot read session parking lot: {e}"))?;
        Ok(rows.flatten().collect())
    }

    /// List parked items whose session has ended (items from the active session
    /// stay hidden until the session completes).
    pub fn list_parking_lot(
        &self,
        include_archived: bool,
        active_session_id: Option<&str>,
    ) -> Result<Vec<ParkingLotItem>, String> {
        let active = active_session_id.unwrap_or("");
        let sql = if include_archived {
            "SELECT id, session_id, workflow_tag, target_kind, title, domain, url, app_id,
                    note, parked_at, revealed_at, status
             FROM parking_lot
             WHERE (?1 = '' OR session_id IS NULL OR session_id != ?1)
             ORDER BY parked_at DESC
             LIMIT 200"
        } else {
            "SELECT id, session_id, workflow_tag, target_kind, title, domain, url, app_id,
                    note, parked_at, revealed_at, status
             FROM parking_lot
             WHERE status != 'archived'
               AND (?1 = '' OR session_id IS NULL OR session_id != ?1)
             ORDER BY parked_at DESC
             LIMIT 200"
        };
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| format!("cannot query parking lot: {e}"))?;
        let rows = stmt
            .query_map(params![active], parse_parking_row)
            .map_err(|e| format!("cannot read parking lot: {e}"))?;
        Ok(rows.flatten().collect())
    }

    pub fn update_parking_status(
        &mut self,
        id: i64,
        status: ParkingItemStatus,
    ) -> Result<bool, String> {
        let changed = self
            .conn
            .execute(
                "UPDATE parking_lot SET status = ?2 WHERE id = ?1",
                params![id, status.as_str()],
            )
            .map_err(|e| format!("cannot update parking item: {e}"))?;
        Ok(changed > 0)
    }

    pub fn delete_parking_item(&mut self, id: i64) -> Result<bool, String> {
        let changed = self
            .conn
            .execute("DELETE FROM parking_lot WHERE id = ?1", params![id])
            .map_err(|e| format!("cannot delete parking item: {e}"))?;
        Ok(changed > 0)
    }

    pub fn reset_data(&mut self, scope: CoachResetScope) -> Result<(), String> {
        let sql = match scope {
            CoachResetScope::All => {
                self.open_interval_row_id = None;
                "DELETE FROM parking_lot;
                 DELETE FROM interventions;
                 DELETE FROM context_events;
                 DELETE FROM coach_sessions;"
            }
            CoachResetScope::EventsOnly => {
                self.open_interval_row_id = None;
                "DELETE FROM interventions;
                 DELETE FROM context_events;"
            }
            CoachResetScope::ParkingLot => "DELETE FROM parking_lot;",
        };
        self.conn
            .execute_batch(sql)
            .map_err(|e| format!("cannot reset coach data: {e}"))?;
        let _ = self
            .conn
            .execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
        Ok(())
    }
}

fn parse_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PostSessionReview> {
    let focus_secs = row.get::<_, i64>(5)?.max(0) as u64;
    let drift_secs = row.get::<_, i64>(6)?.max(0) as u64;
    let idle_secs = row.get::<_, i64>(7)?.max(0) as u64;
    let active = focus_secs + drift_secs;
    let focus_ratio = if active > 0 {
        focus_secs as f64 / active as f64
    } else {
        1.0
    };
    Ok(PostSessionReview {
        session_id: row.get(0)?,
        intent: row.get(1)?,
        workflow_tag: row.get(2)?,
        started_at: ms_to_secs(row.get(3)?),
        ended_at: ms_to_secs(row.get::<_, Option<i64>>(4)?.unwrap_or(0)),
        focus_secs,
        drift_secs,
        idle_secs,
        focus_ratio,
        switch_count: row.get::<_, i64>(8)?.max(0) as u64,
        peak_switches_per_min: row.get(9)?,
        peak_switch_at: row.get::<_, Option<i64>>(10)?.map(ms_to_secs),
        top_drift_triggers: Vec::new(),
        parked_items: Vec::new(),
    })
}

fn parse_parking_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ParkingLotItem> {
    let kind_str: String = row.get(3)?;
    let status_str: String = row.get(11)?;
    Ok(ParkingLotItem {
        id: row.get(0)?,
        session_id: row.get(1)?,
        workflow_tag: row.get(2)?,
        target_kind: if kind_str == "app" {
            ParkingTargetKind::App
        } else {
            ParkingTargetKind::Tab
        },
        title: row.get(4)?,
        domain: row.get(5)?,
        url: row.get(6)?,
        app_id: row.get(7)?,
        note: row.get(8)?,
        parked_at: ms_to_secs(row.get(9)?),
        revealed_at: row.get::<_, Option<i64>>(10)?.map(ms_to_secs),
        status: match status_str.as_str() {
            "opened" => ParkingItemStatus::Opened,
            "archived" => ParkingItemStatus::Archived,
            _ => ParkingItemStatus::Pending,
        },
    })
}

enum DbOp {
    StartSession {
        id: String,
        intent: String,
        keywords_json: String,
        workflow_tag: Option<String>,
        linked_block_ids_json: String,
        planned_duration_secs: i64,
        started_at_ms: i64,
    },
    FinishSession {
        id: String,
        ended_at_ms: i64,
        end_reason: &'static str,
        focus_secs: u64,
        drift_secs: u64,
        idle_secs: u64,
        switch_count: u64,
        peak_switches_per_min: f64,
        peak_switch_at_ms: Option<i64>,
    },
    OpenInterval(IntervalOpen),
    CloseInterval(IntervalClose),
    LogIntervention(InterventionLog),
    LogInterventionResponse(InterventionResponseLog),
    InsertParkingItem(ParkingInsert),
    BuildReview {
        session_id: Option<String>,
        mark_shown_at_ms: Option<i64>,
        reply: mpsc::SyncSender<Result<Option<PostSessionReview>, String>>,
    },
    ListParkingLot {
        include_archived: bool,
        active_session_id: Option<String>,
        reply: mpsc::SyncSender<Result<Vec<ParkingLotItem>, String>>,
    },
    UpdateParkingStatus {
        id: i64,
        status: ParkingItemStatus,
        reply: mpsc::SyncSender<Result<bool, String>>,
    },
    DeleteParkingItem {
        id: i64,
        reply: mpsc::SyncSender<Result<bool, String>>,
    },
    ResetData {
        scope: CoachResetScope,
        reply: mpsc::SyncSender<Result<(), String>>,
    },
}

/// Non-blocking FIFO handle to the Coach SQLite writer thread.
pub struct CoachStore {
    tx: Mutex<Option<mpsc::SyncSender<DbOp>>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl CoachStore {
    pub fn open(path: &Path, now: f64) -> Result<Self, String> {
        let mut db = CoachDb::open(path)?;
        let now_ms = secs_to_ms(now);
        db.finalize_orphaned_sessions(now_ms);
        db.prune_old_events(now_ms);
        Ok(Self::from_db(db))
    }

    pub fn in_memory() -> Result<Self, String> {
        Ok(Self::from_db(CoachDb::open_in_memory()?))
    }

    fn from_db(mut db: CoachDb) -> Self {
        let (tx, rx) = mpsc::sync_channel::<DbOp>(CHANNEL_CAPACITY);
        let builder = thread::Builder::new().name("deepwork-coach-db".into());
        let handle = builder
            .spawn(move || {
                while let Ok(op) = rx.recv() {
                    dispatch_op(&mut db, op);
                }
            })
            .expect("spawn coach db thread");
        Self {
            tx: Mutex::new(Some(tx)),
            worker: Mutex::new(Some(handle)),
        }
    }

    fn enqueue(&self, op: DbOp) {
        if let Some(tx) = self.tx.lock().held().as_ref()
            && let Err(e) = tx.try_send(op)
        {
            eprintln!("deepwork: coach db queue saturated or closed: {e}");
        }
    }

    fn call<T>(
        &self,
        build: impl FnOnce(mpsc::SyncSender<Result<T, String>>) -> DbOp,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let tx = self.tx.lock().held().clone();
        let Some(tx) = tx else {
            return Err("coach database is closed".into());
        };
        tx.send(build(reply_tx))
            .map_err(|_| "coach database worker stopped".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "coach database worker dropped reply".to_string())?
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_session(
        &self,
        id: String,
        intent: String,
        keywords_json: String,
        workflow_tag: Option<String>,
        linked_block_ids_json: String,
        planned_duration_secs: i64,
        started_at: f64,
    ) {
        self.enqueue(DbOp::StartSession {
            id,
            intent,
            keywords_json,
            workflow_tag,
            linked_block_ids_json,
            planned_duration_secs,
            started_at_ms: secs_to_ms(started_at),
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_session(
        &self,
        id: String,
        ended_at: f64,
        end_reason: &'static str,
        focus_secs: u64,
        drift_secs: u64,
        idle_secs: u64,
        switch_count: u64,
        peak_switches_per_min: f64,
        peak_switch_at: Option<f64>,
    ) {
        self.enqueue(DbOp::FinishSession {
            id,
            ended_at_ms: secs_to_ms(ended_at),
            end_reason,
            focus_secs,
            drift_secs,
            idle_secs,
            switch_count,
            peak_switches_per_min,
            peak_switch_at_ms: peak_switch_at.map(secs_to_ms),
        });
    }

    pub fn open_interval(&self, open: IntervalOpen) {
        self.enqueue(DbOp::OpenInterval(open));
    }

    pub fn close_interval(&self, close: IntervalClose) {
        self.enqueue(DbOp::CloseInterval(close));
    }

    pub fn log_intervention(&self, log: InterventionLog) {
        self.enqueue(DbOp::LogIntervention(log));
    }

    pub fn log_intervention_response(&self, resp: InterventionResponseLog) {
        self.enqueue(DbOp::LogInterventionResponse(resp));
    }

    pub fn insert_parking_item(&self, item: ParkingInsert) {
        self.enqueue(DbOp::InsertParkingItem(item));
    }

    pub fn build_review(
        &self,
        session_id: Option<String>,
        mark_shown_at: Option<f64>,
    ) -> Result<Option<PostSessionReview>, String> {
        self.call(|reply| DbOp::BuildReview {
            session_id,
            mark_shown_at_ms: mark_shown_at.map(secs_to_ms),
            reply,
        })
    }

    pub fn list_parking_lot(
        &self,
        include_archived: bool,
        active_session_id: Option<String>,
    ) -> Result<Vec<ParkingLotItem>, String> {
        self.call(|reply| DbOp::ListParkingLot {
            include_archived,
            active_session_id,
            reply,
        })
    }

    pub fn update_parking_status(
        &self,
        id: i64,
        status: ParkingItemStatus,
    ) -> Result<bool, String> {
        self.call(|reply| DbOp::UpdateParkingStatus { id, status, reply })
    }

    pub fn delete_parking_item(&self, id: i64) -> Result<bool, String> {
        self.call(|reply| DbOp::DeleteParkingItem { id, reply })
    }

    pub fn reset_data(&self, scope: CoachResetScope) -> Result<(), String> {
        self.call(|reply| DbOp::ResetData { scope, reply })
    }

    pub fn flush(&self) {
        self.tx.lock().held().take();
        if let Some(handle) = self.worker.lock().held().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CoachStore {
    fn drop(&mut self) {
        self.flush();
    }
}

fn dispatch_op(db: &mut CoachDb, op: DbOp) {
    match op {
        DbOp::StartSession {
            id,
            intent,
            keywords_json,
            workflow_tag,
            linked_block_ids_json,
            planned_duration_secs,
            started_at_ms,
        } => {
            if let Err(e) = db.start_session(
                &id,
                &intent,
                &keywords_json,
                workflow_tag.as_deref(),
                &linked_block_ids_json,
                planned_duration_secs,
                started_at_ms,
            ) {
                eprintln!("deepwork: {e}");
            }
        }
        DbOp::FinishSession {
            id,
            ended_at_ms,
            end_reason,
            focus_secs,
            drift_secs,
            idle_secs,
            switch_count,
            peak_switches_per_min,
            peak_switch_at_ms,
        } => {
            if let Err(e) = db.finish_session(
                &id,
                ended_at_ms,
                end_reason,
                focus_secs,
                drift_secs,
                idle_secs,
                switch_count,
                peak_switches_per_min,
                peak_switch_at_ms,
            ) {
                eprintln!("deepwork: {e}");
            }
        }
        DbOp::OpenInterval(open) => {
            if let Err(e) = db.open_interval(&open) {
                eprintln!("deepwork: {e}");
            }
        }
        DbOp::CloseInterval(close) => {
            if let Err(e) = db.close_interval(&close) {
                eprintln!("deepwork: {e}");
            }
        }
        DbOp::LogIntervention(log) => {
            if let Err(e) = db.log_intervention(&log) {
                eprintln!("deepwork: {e}");
            }
        }
        DbOp::LogInterventionResponse(resp) => {
            if let Err(e) = db.log_intervention_response(&resp) {
                eprintln!("deepwork: {e}");
            }
        }
        DbOp::InsertParkingItem(item) => {
            if let Err(e) = db.insert_parking_item(&item) {
                eprintln!("deepwork: {e}");
            }
        }
        DbOp::BuildReview {
            session_id,
            mark_shown_at_ms,
            reply,
        } => {
            let _ = reply.send(db.build_review(session_id.as_deref(), mark_shown_at_ms));
        }
        DbOp::ListParkingLot {
            include_archived,
            active_session_id,
            reply,
        } => {
            let _ = reply.send(db.list_parking_lot(include_archived, active_session_id.as_deref()));
        }
        DbOp::UpdateParkingStatus { id, status, reply } => {
            let _ = reply.send(db.update_parking_status(id, status));
        }
        DbOp::DeleteParkingItem { id, reply } => {
            let _ = reply.send(db.delete_parking_item(id));
        }
        DbOp::ResetData { scope, reply } => {
            let _ = reply.send(db.reset_data(scope));
        }
    }
}

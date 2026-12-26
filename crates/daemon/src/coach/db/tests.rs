use deepwork_core::coach::{ContextClassification, ContextSource, ScorerKind};
use deepwork_core::testing::temp_dir;

use super::*;

const DAY: i64 = DAY_MS;

/// What the second version of the database looked like, with one session.
fn write_v2(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(SCHEMA_V1).unwrap();
    conn.execute_batch(SCHEMA_V2).unwrap();
    conn.execute_batch(
        "PRAGMA user_version = 2;
         INSERT INTO coach_sessions (id, intent, planned_duration_secs, started_at, ended_at)
         VALUES ('s', 'Thesis', 2700, 1000, 9000);
         INSERT INTO context_events
             (id, session_id, started_at, ended_at, dwell_secs, source, app_id, domain, title,
              is_search_query, classification, drift_score, is_drift_entry, scorer_kind)
         VALUES (4, 's', 1000, 3000, 2, 'browser', 'chrome', 'reddit.com', 'Front page',
                 1, 'drift', 0.85, 1, 'learned'),
                (7, 's', 3000, NULL, 0, 'desktop', 'code', NULL, NULL,
                 0, 'on_task', 0.15, 0, 'rules');",
    )
    .unwrap();
}

/// What version 0.6 left behind: one row per answer.
fn write_v1(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(SCHEMA_V1).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA user_version = 1;
         INSERT INTO coach_meta VALUES ('retention_days', '90');
         INSERT INTO coach_sessions
             (id, intent, workflow_tag, planned_duration_secs, started_at, ended_at, focus_secs)
         VALUES ('old', 'Thesis', 'writing', 2700, {DAY}, {DAY} + 2700000, 2700),
                ('new', 'Anything', NULL, 2700, 46 * {DAY}, 46 * {DAY} + 2700000, 2700);
         INSERT INTO context_events
             (session_id, started_at, ended_at, source, domain, classification)
         VALUES ('new', 46 * {DAY}, 46 * {DAY} + 1000, 'browser', 'reddit.com', 'drift');
         INSERT INTO parking_lot (session_id, target_kind, title, parked_at)
         VALUES ('old', 'tab', 'Read later', {DAY});"
    ))
    .unwrap();
    for (id, (session, stage, kind, key, day, action)) in [
        ("old", 1, "domain", "reddit.com", 1, None),
        ("old", 2, "domain", "reddit.com", 1, Some("park_and_close")),
        (
            "old",
            2,
            "domain",
            "reddit.com",
            46,
            Some("belongs_to_task"),
        ),
        ("old", 2, "domain", "youtube.com", 1, Some("dismissed")),
        ("old", 2, "app", "steam", 1, Some("snooze_5m")),
        ("old", 3, "app", "steam", 1, None),
        ("new", 1, "session", "rhythm", 46, None),
        ("new", 2, "domain", "reddit.com", 46, Some("park_and_close")),
    ]
    .into_iter()
    .enumerate()
    {
        conn.execute(
            "INSERT INTO interventions
                 (id, session_id, stage, trigger_kind, target_kind, target_key, triggered_at,
                  user_action)
             VALUES (?1, ?2, ?3, 'drift', ?4, ?5, ?6, ?7)",
            params![id.to_string(), session, stage, kind, key, day * DAY, action],
        )
        .unwrap();
    }
}

fn version(path: &Path) -> i32 {
    let conn = Connection::open(path).unwrap();
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn interval(session: &str, domain: &str, at: f64) -> IntervalOpen {
    IntervalOpen {
        session_id: session.into(),
        started_at: at,
        source: ContextSource::Browser,
        app_id: Some("chrome".into()),
        domain: Some(domain.into()),
        title: String::new(),
        is_search_query: false,
        classification: ContextClassification::Drift,
        drift_score: 0.8,
        scorer_kind: ScorerKind::Learned,
    }
}

fn start(db: &mut CoachDb, id: &str, started_at_ms: i64) {
    db.start_session(id, "Goal", "[]", None, "[]", 2700, started_at_ms)
        .unwrap();
}

/// One text per row, its columns joined.
fn query(db: &CoachDb, sql: &str) -> Vec<String> {
    let mut stmt = db.conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |row| row.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

fn feedback(key: &str, feedback: Feedback, at_ms: i64) -> FeedbackLog {
    FeedbackLog {
        workflow_tag: "writing".into(),
        target_kind: TargetKind::Domain,
        target_key: key.into(),
        feedback,
        at: ms_to_secs(at_ms),
    }
}

fn target(key: &str) -> CoachTarget {
    CoachTarget {
        kind: TargetKind::Domain,
        key: key.into(),
    }
}

#[test]
fn the_answers_from_version_1_are_learned_once_and_its_sessions_kept() {
    let dir = temp_dir();
    let path = dir.join("coach.db");
    write_v1(&path);
    // Opening it again must not count them twice.
    for _ in 0..2 {
        let db = CoachDb::open(&path).unwrap();
        let mut rows: Vec<_> = db
            .weights()
            .unwrap()
            .into_iter()
            .map(|row| {
                let answers = [
                    row.belongs_count,
                    row.park_count,
                    row.snooze_count,
                    row.hard_block_count,
                ];
                let faded = (row.signal, row.evidence);
                (row.workflow_tag, row.target_key, answers, faded)
            })
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        let expected = [
            (ANY_TAG, "reddit.com", [0, 1, 0, 0], (-1.0, 1.0)),
            // 45 days between them: -1 / 2 + 1
            ("writing", "reddit.com", [1, 1, 0, 0], (0.5, 1.5)),
            ("writing", "steam", [0, 0, 1, 1], (-0.75, 0.75)),
        ];
        let expected = expected
            .map(|(tag, key, answers, faded)| (tag.to_string(), key.to_string(), answers, faded));
        assert_eq!(rows, expected);

        assert_eq!(db.list_parking_lot(false, None).unwrap().len(), 1);
        let events = "SELECT scorer_kind || is_drift_entry FROM context_events";
        assert_eq!(query(&db, events), ["rules0"]);
        // When these were distracted first is unknown.
        assert_eq!(db.insight_records(0).unwrap(), (vec![], vec![]));
    }
    assert_eq!(version(&path), 3);

    let mut db = CoachDb::open(&path).unwrap();
    start(&mut db, "next", 47 * DAY);
    db.finish_session("next", 48 * DAY, "stopped", 600, 0, 0, 0, 0.0, None)
        .unwrap();
    assert_eq!(db.insight_records(0).unwrap().0.len(), 1);
}

#[test]
fn a_failed_update_changes_nothing() {
    let dir = temp_dir();
    let path = dir.join("coach.db");
    write_v1(&path);
    let conn = Connection::open(&path).unwrap();
    // In the way of the new table.
    conn.execute_batch("CREATE TABLE context_weights (x)")
        .unwrap();
    drop(conn);
    let error = CoachDb::open(&path).err().unwrap();
    assert!(error.contains("from v1 to v3"), "{error}");
    assert_eq!(version(&path), 1);
    let conn = Connection::open(&path).unwrap();
    let new_column = "SELECT first_drift_offset_secs FROM coach_sessions";
    assert!(conn.prepare(new_column).is_err());

    conn.execute_batch("DROP TABLE context_weights").unwrap();
    drop(conn);
    assert_eq!(CoachDb::open(&path).unwrap().weights().unwrap().len(), 3);
}

#[test]
fn a_newer_database_is_left_alone() {
    let dir = temp_dir();
    let path = dir.join("coach.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA user_version = 4").unwrap();
    drop(conn);
    let error = CoachDb::open(&path).err().unwrap();
    assert!(error.contains("newer version"), "{error}");
    assert_eq!(version(&path), 4);
}

#[test]
fn version_2_keeps_its_events_and_can_store_what_titles_mean() {
    let dir = temp_dir();
    let path = dir.join("coach.db");
    write_v2(&path);
    let events = "SELECT concat_ws('|', id, session_id, started_at, ended_at, dwell_secs, source,
                         app_id, domain, title, is_search_query, classification, drift_score,
                         is_drift_entry, scorer_kind)
                  FROM context_events ORDER BY id";
    let kept = [
        "4|s|1000|3000|2|browser|chrome|reddit.com|Front page|1|drift|0.85|1|learned",
        "7|s|3000|0|desktop|code|0|on_task|0.15|0|rules",
    ];
    for _ in 0..2 {
        let db = CoachDb::open(&path).unwrap();
        assert_eq!(query(&db, events), kept);
    }
    assert_eq!(version(&path), 3);

    let mut db = CoachDb::open(&path).unwrap();
    db.open_interval(&IntervalOpen {
        scorer_kind: ScorerKind::Embedding,
        ..interval("s", "blog.example", 5.0)
    })
    .unwrap();
    let new = "SELECT id || ' ' || scorer_kind FROM context_events WHERE id > 7";
    assert_eq!(query(&db, new), ["8 embedding"]);
    let indexes = "SELECT name FROM sqlite_master WHERE type = 'index'
                   AND tbl_name = 'context_events' ORDER BY name";
    let same_as_new = CoachDb::open_in_memory().unwrap();
    assert_eq!(query(&db, indexes), query(&same_as_new, indexes));
    assert_eq!(query(&db, indexes).len(), 2);

    // They still belong to their session.
    db.conn.execute("DELETE FROM coach_sessions", []).unwrap();
    assert_eq!(query(&db, events), Vec::<String>::new());
}

#[test]
fn a_crash_ends_the_session_with_its_last_known_activity() {
    let mut db = CoachDb::open_in_memory().unwrap();
    start(&mut db, "crashed", 1_000_000);
    db.open_interval(&interval("crashed", "docs.rs", 1000.0))
        .unwrap();
    // Closes the one before.
    db.open_interval(&interval("crashed", "reddit.com", 1060.0))
        .unwrap();
    start(&mut db, "without events", 5_000_000);

    db.finalize_orphaned_sessions();
    let events = "SELECT domain || ' ' || dwell_secs FROM context_events ORDER BY id";
    assert_eq!(query(&db, events), ["docs.rs 60", "reddit.com 0"]);
    let sessions = "SELECT ended_at || ' ' || end_reason FROM coach_sessions ORDER BY started_at";
    assert_eq!(
        query(&db, sessions),
        ["1060000 daemon_restart", "5000000 daemon_restart"]
    );
}

#[test]
fn only_the_first_moment_of_a_distraction_is_marked_as_its_start() {
    let mut db = CoachDb::open_in_memory().unwrap();
    start(&mut db, "s", 1_000_000);
    for (domain, at) in [
        ("reddit.com", 1000.0),
        ("youtube.com", 1300.5),
        ("reddit.com", 1310.0),
        ("youtube.com", 1320.0),
        ("reddit.com", 1900.0),
    ] {
        db.open_interval(&interval("s", domain, at)).unwrap();
    }
    let entry = |key: &str, at, after_active_secs| DriftEntryLog {
        session_id: "s".into(),
        target_kind: TargetKind::Domain,
        target_key: key.into(),
        started_at: at,
        after_active_secs,
    };
    db.log_drift_entry(&entry("youtube.com", 1300.5, 300))
        .unwrap();
    db.log_drift_entry(&entry("reddit.com", 1900.0, 800))
        .unwrap();
    let marked = "SELECT domain || ' ' || started_at || ' ' || scorer_kind FROM context_events
                  WHERE is_drift_entry = 1 ORDER BY id";
    assert_eq!(
        query(&db, marked),
        ["youtube.com 1300500 learned", "reddit.com 1900000 learned"]
    );
    db.finish_session("s", 2_000_000, "completed", 900, 100, 0, 0, 0.0, None)
        .unwrap();
    let (sessions, mut entries) = db.insight_records(0).unwrap();
    assert_eq!(sessions[0].first_drift_secs, Some(300));
    entries.sort_by(|a, b| a.target_key.cmp(&b.target_key));
    let entries: Vec<_> = entries
        .iter()
        .map(|entry| (entry.target_key.as_str(), entry.count))
        .collect();
    assert_eq!(entries, [("reddit.com", 1), ("youtube.com", 1)]);
}

#[test]
fn a_pin_is_kept_apart_from_the_answers_and_longer_than_they_are() {
    use Feedback::{BelongsToTask, Parked};
    let mut db = CoachDb::open_in_memory().unwrap();
    db.record_feedback(&feedback("reddit.com", Parked, DAY))
        .unwrap();
    db.record_feedback(&feedback("github.com", BelongsToTask, DAY))
        .unwrap();
    let deny = Some(RulePin::Deny);
    for key in ["reddit.com", "blog.example"] {
        db.pin_weight("writing", &target(key), deny, 2 * DAY)
            .unwrap();
    }
    let rows = |db: &CoachDb| -> Vec<_> {
        let rows = db.weights().unwrap().into_iter();
        rows.map(|row| {
            (
                row.target_key,
                row.pin,
                row.signal,
                row.updated_at / 86_400.0,
            )
        })
        .collect()
    };
    let row = |key: &str, pin, signal, day| (key.to_string(), pin, signal, day);
    // Pinning doesn't make the answers younger.
    let blog = row("blog.example", deny, 0.0, 2.0);
    let github = row("github.com", None, 1.0, 1.0);
    let reddit = row("reddit.com", deny, -1.0, 1.0);
    assert_eq!(rows(&db), [blog.clone(), github, reddit.clone()]);

    db.prune_old_events(367 * DAY);
    assert_eq!(rows(&db), [blog, reddit]);
    // Without its pin, one with answers goes back to them.
    for key in ["reddit.com", "blog.example"] {
        db.pin_weight("writing", &target(key), None, 3 * DAY)
            .unwrap();
    }
    assert_eq!(rows(&db), [row("reddit.com", None, -1.0, 1.0)]);
    assert!(!db.forget_weight("coding", &target("reddit.com")).unwrap());
    assert!(db.forget_weight("writing", &target("reddit.com")).unwrap());
    assert_eq!(rows(&db), []);
}

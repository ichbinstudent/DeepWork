use super::*;
use crate::platform::BlockedWebsiteCounts;
use crate::state::sessions::{merge_day_stats, prune_sessions};
use deepwork_core::model::minute_of_week;
use deepwork_core::protocol::{
    FREEZE_SESSION_BLOCK_ID as FREEZE, MAX_SESSION_NOTE_CHARS, SessionHistoryPage, SessionRecord,
    SessionTrigger,
};
use serde_json::json;

fn with_sessions(saved: Persisted, sessions: Vec<SessionRecord>, now: f64) -> Daemon {
    let can = Capabilities::all("test");
    Daemon::with_sessions(saved, sessions, "boot-1".into(), can, now)
}

fn day(stats: serde_json::Value) -> DayStats {
    serde_json::from_value(stats).unwrap()
}

/// Ticks every 5 seconds, as the service does; returns the time then.
fn run(d: &mut Daemon, now: f64, seconds: u32) -> f64 {
    d.tick(now, 0.0, 0.0);
    for i in 1..=seconds / 5 {
        d.tick(now + i as f64 * 5.0, 5.0, 5.0);
    }
    now + seconds as f64
}

impl Daemon {
    /// The seconds of focus on the day of `T`: all, and those of some blocks.
    fn focus<const N: usize>(&self, ids: [&str; N]) -> (f64, [f64; N]) {
        let day = &self.p.stats[&today_key(T)];
        (
            day.focus_seconds,
            ids.map(|id| day.blocks[id].focus_seconds),
        )
    }

    fn stats_of(&mut self, id: &str) -> Stats {
        let (start_date, end_date, block_id) = (None, None, Some(id.into()));
        let request = Request::Stats {
            days: 14,
            start_date,
            end_date,
            block_id,
        };
        serde_json::from_value(self.ok(request, T + 60.0)).unwrap()
    }

    fn history(&mut self, block: Option<&str>, query: Option<&str>) -> SessionHistoryPage {
        let request = Request::SessionHistory {
            limit: 10,
            offset: 0,
            block_id: block.map(Into::into),
            start_date: None,
            end_date: None,
            query: query.map(Into::into),
        };
        serde_json::from_value(self.ok(request, T + 700.0)).unwrap()
    }
}

#[test]
fn focus_counts_once_for_each_block_and_once_in_all() {
    let mut d = one(sites());
    let other = make!(BlockConfig, ..sites(), name: "Writing");
    let other = d.id(Request::create(other), T);
    for id in [ID, &other] {
        d.ok(Request::start(id, 30), T);
    }
    run(&mut d, T, 60);
    assert_eq!(d.focus([ID, &other]), (60.0, [60.0, 60.0]));
    let day = &d.stats_of(ID)[&today_key(T)];
    assert_eq!(day.focus_seconds, 60.0);
    let start = minute_of_week(T) as u32 % 1440;
    assert_eq!(day.times, [[start, start + 2]]);
    assert_eq!(day.blocks[ID].times, day.times);

    let mut d = one(sites());
    d.ok(Request::Freeze { minutes: 5 }, T);
    let now = run(&mut d, T, 20);
    assert_eq!(d.focus([FREEZE]), (20.0, [20.0]));
    d.ok(Request::start(ID, 5), now);
    run(&mut d, now, 15);
    assert_eq!(d.focus([FREEZE, ID]), (35.0, [35.0, 15.0]));
    assert_eq!(d.stats_of(FREEZE)[&today_key(T)].focus_seconds, 35.0);
}

#[test]
fn blocked_apps_and_websites_belong_to_their_block() {
    let mut d = one(make!(BlockConfig, ..sites(), apps: ["discord"]));
    let games = make!(BlockConfig, name: "Games", websites: ["twitch.tv"], apps: ["steam"]);
    let games = d.id(Request::create(games), T);
    for id in [ID, &games] {
        d.ok(Request::start(id, 30), T);
    }
    d.tick(T, 0.0, 0.0);
    let kills = [
        ("discord", "Social"),
        ("steam", "Games"),
        ("steam", "Games"),
    ];
    d.record_kills(
        T + 5.0,
        kills.map(|(app, block)| (app.into(), block.into())).into(),
    );
    let many = MAX_STATS_WEBSITES_PER_DAY + 20;
    let mut domains: BTreeMap<_, _> = (0..many)
        .map(|i| ((format!("site{i}.example"), Some(games.clone())), 1))
        .collect();
    domains.insert(("reddit.com".into(), Some(ID.into())), 3);
    let counts = make!(BlockedWebsiteCounts, domains: domains);
    d.record_website_blocks(T + 6.0, counts);

    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.blocked_apps, 3);
    let (social, games) = (&day.blocks[ID], &day.blocks[&games]);
    assert_eq!(
        (social.blocked_apps, &social.apps),
        (1, &counted([("discord", 1)]))
    );
    assert_eq!(
        (games.blocked_apps, &games.apps),
        (2, &counted([("steam", 2)]))
    );
    assert_eq!(
        (social.blocked_websites, &social.websites),
        (3, &counted([("reddit.com", 3)]))
    );
    assert_eq!(games.blocked_websites, many as u32);
    assert_eq!(games.websites.len(), MAX_STATS_WEBSITES_PER_DAY);
    let session = d
        .sessions
        .iter()
        .find(|session| session.block_id == ID)
        .unwrap();
    assert_eq!(session.blocked_count, 4);
}

#[test]
fn sessions_are_recorded_and_can_have_notes() {
    let mut d = one(sites());
    d.ok(Request::start(ID, 1), T);
    run(&mut d, T, 30);
    d.step(T + 61.0);
    d.ok(Request::Freeze { minutes: 5 }, T + 200.0);
    d.step(T + 200.0);
    d.tick(T + 260.0, 60.0, 60.0);
    d.tick(T + 600.0, 340.0, 340.0);

    // The newest comes first.
    let page = d.history(None, None);
    assert_eq!((page.total, page.has_more), (2, false));
    let [freeze, manual] = &page.sessions[..] else {
        panic!()
    };
    assert_eq!(
        (&*freeze.block_id, freeze.trigger),
        (FREEZE, SessionTrigger::Freeze)
    );
    assert!(freeze.end_ts.is_some());
    assert_eq!(
        (&*manual.block_id, manual.trigger),
        (ID, SessionTrigger::Manual)
    );
    assert_eq!(manual.focus_seconds, 30.0);

    d.ok(
        Request::note(&manual.id, "  Shipped RFC draft  "),
        T + 605.0,
    );
    let long = "x".repeat(MAX_SESSION_NOTE_CHARS + 1);
    d.refuse(Request::note(&manual.id, long), T + 606.0, ());
    let found = d.history(None, Some("rfc draft"));
    assert_eq!(found.total, 1);
    assert_eq!(
        (&found.sessions[0].id, &*found.sessions[0].note),
        (&manual.id, "Shipped RFC draft")
    );

    // They stay when the block is deleted.
    d.ok(Request::delete(ID), T + 610.0);
    let page = d.history(Some(ID), None);
    assert_eq!((page.total, &*page.sessions[0].block_name), (1, "Social"));
}

#[test]
fn a_service_restart_does_not_split_a_session() {
    /// Stops the service at one time and starts it at another.
    fn restart(d: &mut Daemon, stop: f64, start: f64) {
        d.finalize_open_sessions(stop);
        *d = with_sessions(d.p.clone(), d.sessions.clone(), start);
        d.step(start);
    }
    let ends = |d: &Daemon| {
        d.sessions
            .iter()
            .map(|session| session.end_ts)
            .collect::<Vec<_>>()
    };
    let mut d = one(make!(BlockConfig, ..sites(), allowance_minutes: 10));
    d.ok(Request::start(ID, 60), T);
    d.step(T + 1.0);
    d.step(T + 2.0);
    assert_eq!(
        (d.new_events(), ends(&d)),
        (vec!["block_started".into()], vec![None])
    );

    // An update: the record goes on, and nothing is announced again.
    restart(&mut d, T + 10.0, T + 12.0);
    assert_eq!((d.new_events(), ends(&d)), (vec![], vec![None]));
    // The same during a break.
    d.ok(Request::take_break(ID, 10), T + 20.0);
    d.step(T + 20.0);
    restart(&mut d, T + 30.0, T + 31.0);
    assert_eq!((d.new_events(), ends(&d)), (vec![], vec![None]));
    // The computer was off for longer: a new session, also during a break.
    restart(&mut d, T + 40.0, T + 140.0);
    assert_eq!(ends(&d), [Some(T + 40.0), None]);
    assert_eq!(d.new_events(), ["break_started"]);
    // Stopping and starting again without a restart makes a new session.
    d.close_session(ID, T + 150.0);
    d.open_session(ID, "Work", SessionTrigger::Manual, T + 151.0);
    assert_eq!(d.sessions.len(), 3);

    // One that was still open when the service didn't end as usual.
    let open = make!(SessionRecord, id: "1", block_id: "b1", start_ts: T - 300.0);
    let d = with_sessions(Persisted::default(), vec![open], T);
    assert_eq!(ends(&d), [Some(T)]);
    assert!(d.sessions_dirty);
}

#[test]
fn a_thousand_sessions_are_kept_and_exported() {
    let mut d = Daemon::fresh();
    d.sessions = (0..1050)
        .map(|i| {
            let start = T - (1050 - i) as f64 * 10.0;
            make!(
                SessionRecord, id: format!("s-{i}"), block_id: "b1", block_name: "Deep Work",
                start_ts: start, end_ts: Some(start + 5.0), focus_seconds: 5.0,
            )
        })
        .collect();
    prune_sessions(&mut d.sessions, T);
    let ends = [d.sessions.first(), d.sessions.last()].map(|session| &*session.unwrap().id);
    assert_eq!((d.sessions.len(), ends), (1000, ["s-50", "s-1049"]));

    let counts = json!({
        "focus_seconds": 900.0, "blocked_apps": 2, "apps": {"steam": 2}, "blocked_websites": 3,
        "websites": {"reddit.com": 3},
    });
    let mut stats = counts.clone();
    stats["blocks"] = json!({"b1": counts});
    d.p.stats.insert(today_key(T), day(stats));
    let export = d.ok(
        Request::ExportConfig {
            include_stats: true,
        },
        T,
    );
    let mut new = Daemon::fresh();
    let report = new.ok(replace(serde_json::from_value(export).unwrap()), T);
    assert_eq!(report["sessions_merged"], 1000);
    assert_eq!((&new.sessions, &new.p.stats), (&d.sessions, &d.p.stats));
}

#[test]
fn freezes_from_older_versions_are_added_to_the_statistics() {
    let days = [2.0, 1.0, 0.0, 405.0].map(|days| T - days * DAY);
    let keys = days.map(today_key);
    let mut saved = Persisted::default();
    let block = |id: &str, seconds: f64| json!({ id: {"focus_seconds": seconds} });
    // One day without the freezes, none for the next, one that has them.
    let first = json!({"focus_seconds": 2400.0, "blocks": block("work", 1200.0)});
    let third = json!({"focus_seconds": 900.0, "blocks": block(FREEZE, 900.0)});
    saved.stats.insert(keys[0].clone(), day(first));
    saved.stats.insert(keys[2].clone(), day(third));
    let session = |start: f64, seconds: f64| {
        make!(
            SessionRecord, id: format!("f{start}"), block_id: FREEZE, block_name: "Freeze",
            trigger: SessionTrigger::Freeze, start_ts: start, end_ts: Some(start + seconds),
            focus_seconds: seconds,
        )
    };
    let sessions = vec![
        session(days[0], 600.0),
        session(days[0] + 3600.0, 600.0),
        session(days[1], 1800.0),
        session(days[2], 300.0),
        // Too old for the statistics.
        session(days[3], 600.0),
    ];
    let mut d = with_sessions(saved, sessions.clone(), T);
    assert!(d.stats_dirty);
    for (key, (all, freeze)) in
        keys.iter()
            .zip([(2400.0, 1200.0), (1800.0, 1800.0), (900.0, 900.0)])
    {
        let day = &d.p.stats[key];
        assert_eq!(
            (day.focus_seconds, day.blocks[FREEZE].focus_seconds),
            (all, freeze)
        );
        assert_eq!(d.stats_of(FREEZE)[key].focus_seconds, freeze);
    }
    assert!(!d.p.stats.contains_key(&keys[3]));
    // That's done only once.
    assert!(!with_sessions(d.p.clone(), sessions, T).stats_dirty);
}

#[test]
fn merged_days_have_the_higher_counts() {
    let mut had = day(json!({
        "focus_seconds": 1200.0, "blocked_apps": 5, "apps": {"steam": 4, "discord": 1},
        "blocked_websites": 6, "websites": {"a.com": 2, "b.com": 4}, "times": [[540, 560]],
        "blocks": {"b1": {
            "focus_seconds": 900.0, "blocked_apps": 3, "apps": {"steam": 3},
            "blocked_websites": 4, "websites": {"a.com": 1, "b.com": 3},
        }},
    }));
    let new = day(json!({
        "focus_seconds": 1500.0, "blocked_apps": 3, "apps": {"steam": 2, "discord": 3, "slack": 2},
        "blocked_websites": 8, "websites": {"a.com": 5, "b.com": 1, "c.com": 9},
        "times": [[550, 570], [600, 610]],
        "blocks": {
            "b1": {
                "focus_seconds": 600.0, "blocked_apps": 4, "apps": {"steam": 1, "slack": 2},
                "blocked_websites": 2, "websites": {"a.com": 4, "b.com": 2, "c.com": 7},
            },
            "b2": {
                "focus_seconds": 300.0, "blocked_apps": 1, "apps": {"discord": 1},
                "blocked_websites": 3, "websites": {"x.com": 1, "y.com": 2, "z.com": 3},
            },
        },
    }));
    // Websites that aren't there yet are left out if there are too many.
    merge_day_stats(&mut had, &new, 2);
    let expected = day(json!({
        "focus_seconds": 1500.0, "blocked_apps": 5, "apps": {"discord": 3, "slack": 2, "steam": 4},
        "blocked_websites": 8, "websites": {"a.com": 5, "b.com": 4},
        "times": [[540, 570], [600, 610]],
        "blocks": {
            "b1": {
                "focus_seconds": 900.0, "blocked_apps": 4, "apps": {"slack": 2, "steam": 3},
                "blocked_websites": 4, "websites": {"a.com": 4, "b.com": 3},
            },
            "b2": {
                "focus_seconds": 300.0, "blocked_apps": 1, "apps": {"discord": 1},
                "blocked_websites": 3, "websites": {"x.com": 1, "y.com": 2},
            },
        },
    }));
    assert_eq!(had, expected);
}

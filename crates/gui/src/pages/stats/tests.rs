use super::filters::block_choices;
use super::sections::blocked_websites;
use super::*;
use crate::util::has_focus_within;
use crate::util::tests::{
    Find, assert_accessible_label, assert_accessible_value_text, run_on_gtk_thread, wait_for,
};
use crate::window::tests::{TestCtx, block, test_ctx};
use deepwork_core::model::DEFAULT_STREAK_GOAL_MINUTES;
use deepwork_core::protocol::{
    BlockDayStats, Capabilities, FREEZE_SESSION_BLOCK_ID, SessionRecord, SessionTrigger, Status,
};
use deepwork_core::testing::{rows, stop_clock};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(unix)]
mod everyone;

/// 2026-12-16T12:00:00Z, a Wednesday.
const NOW: f64 = 1_797_422_400.0;

/// Statistics of some of the days before [`NOW`].
fn stats(days: impl IntoIterator<Item = (usize, DayStats)>) -> Stats {
    let dates = last_days(400, NOW);
    days.into_iter()
        .map(|(ago, day)| (dates[399 - ago].clone(), day))
        .collect()
}

fn focus(seconds: f64) -> DayStats {
    make!(DayStats, focus_seconds: seconds)
}

fn counts<const N: usize>(items: [(&str, u32); N]) -> BTreeMap<String, u32> {
    items.map(|(item, n)| (item.into(), n)).into()
}

fn two_weeks(stats: &Stats) -> Vec<Day> {
    Day::list(&last_days(14, NOW), stats, None, NOW)
}

#[test]
fn lists_every_day_of_the_range() {
    stop_clock(NOW);
    for (stats, expected) in [
        (stats([]), ["0m", "0m", "0m"]),
        (
            stats([(0, focus(5400.0)), (3, focus(2700.0))]),
            ["0m", "45m", "1h 30m"],
        ),
        (
            stats((0..14).map(|ago| (ago, focus((ago + 1) as f64 * 600.0)))),
            ["2h 20m", "40m", "10m"],
        ),
    ] {
        let days = two_weeks(&stats);
        assert_eq!(days.len(), 14);
        assert_eq!([0, 10, 13].map(|i| days[i].summary(false)), expected);
        assert_eq!(
            [0, 10, 13].map(|i| &days[i].date[..]),
            ["2026-12-03", "2026-12-13", "2026-12-16"]
        );
        assert_eq!([0, 10, 13].map(|i| days[i].name()), ["Thu", "Sun", "Today"]);

        let bars: Vec<_> = days.iter().map(Day::bar).collect();
        assert_eq!([0, 13].map(|i| &bars[i].label[..]), ["Dec 3", "Today"]);
        assert_eq!(
            [0, 13].map(|i| &bars[i].date[..]),
            ["Thu, Dec 3", "Today, Dec 16"]
        );
        assert!(
            bars.iter()
                .enumerate()
                .all(|(i, bar)| bar.highlight == (i == 13))
        );
        assert_eq!(bars[13].hours, days[13].stats.focus_seconds / 3600.0);
        assert_eq!(
            bars.iter().map(|b| &b.label).collect::<BTreeSet<_>>().len(),
            14
        );
    }
}

#[test]
fn days_say_how_many_websites_were_blocked() {
    for (seconds, blocked_websites, uncounted, counted) in [
        (
            5400.0,
            1,
            "1h 30m · 1 site blocked",
            "1h 30m · 1 site blocked",
        ),
        (
            1800.0,
            12,
            "30m · 12 sites blocked",
            "30m · 12 sites blocked",
        ),
        (0.0, 0, "0m", "0m · 0 sites blocked"),
    ] {
        let day = DayStats {
            blocked_websites,
            ..focus(seconds)
        };
        let day = &two_weeks(&stats([(0, day)]))[13];
        assert_eq!(
            [day.summary(false), day.summary(true)],
            [uncounted, counted]
        );
    }

    let past = Some("Live counting is off · past filtered sessions only");
    let off = Some("Counting requires Filter all web traffic");
    for (countable, counted, count, expected) in [
        (true, false, 0, Some(("Off", off))),
        (true, false, 14, Some(("14", past))),
        (true, true, 0, Some(("0", None))),
        (true, true, 9, Some(("9", None))),
        (false, false, 0, None),
        // Counted on another computer.
        (false, false, 5, Some(("5", past))),
    ] {
        let expected = expected.map(|(value, text)| (value.to_string(), text));
        assert_eq!(blocked_websites(countable, counted, count), expected);
    }
}

#[test]
fn finds_the_most_blocked() {
    let sites = |items: BTreeMap<_, _>| make!(DayStats, websites: items);
    let stats = stats([
        (0, sites(counts([("reddit.com", 4), ("youtube.com", 2)]))),
        (15, sites(counts([("youtube.com", 7), ("x.com", 4)]))),
        (31, sites(counts([("old.example", 99)]))),
    ]);
    let month = Day::list(&last_days(30, NOW), &stats, None, NOW);
    let expected = [("youtube.com", 9), ("reddit.com", 4), ("x.com", 4)];
    assert_eq!(
        top(&month, |day| &day.websites),
        expected.map(|(site, n)| (site.to_string(), n))
    );
    assert!(top(&month, |day| &day.apps).is_empty());

    let many = (0..20).map(|n| (format!("{n}.com"), n)).collect();
    let top = top(&two_weeks(&self::stats([(0, sites(many))])), |day| {
        &day.websites
    });
    assert_eq!(top.len(), 8);
    assert_eq!(top[7], ("12.com".into(), 12));
}

#[test]
fn counts_the_streak_of_all_blocks_or_one() {
    let day = || {
        let block = make!(BlockDayStats, focus_seconds: 1800.0, blocked_apps: 1);
        make!(DayStats, focus_seconds: 2400.0, blocked_apps: 3, blocks: BTreeMap::from([("b1".to_string(), block)]))
    };
    let five = stats((0..5).map(|ago| (ago, day())));
    assert_eq!(on_day(&five, "2026-12-16", None).blocked_apps, 3);
    assert_eq!(on_day(&five, "2026-12-16", Some("b1")).blocked_apps, 1);
    for (block, goal, days) in [
        (None, 10, 5),
        (None, 45, 0),
        (Some("b1"), 30, 5),
        (Some("b1"), 35, 0),
        (Some("b2"), 0, 0),
    ] {
        assert_eq!(streak(&five, NOW, block, goal), days, "{block:?} {goal}");
    }
    // Today can still come, a day before it can't.
    assert_eq!(
        streak(&stats((1..5).map(|ago| (ago, day()))), NOW, None, 10),
        4
    );
    assert_eq!(
        streak(&stats([0, 2, 3].map(|ago| (ago, day()))), NOW, None, 10),
        1
    );
    assert_eq!(
        streak(&stats((0..400).map(|ago| (ago, day()))), NOW, None, 10),
        365
    );
}

#[test]
fn names_date_ranges() {
    let week = DateRange::last(7, NOW);
    assert_eq!((week.dates.len(), &week.dates[0][..]), (7, "2026-12-10"));
    assert_eq!(
        [&week.label[..], &week.tile_title, &week.short],
        ["last 7 days", "LAST 7 DAYS", "7D"]
    );

    let custom = DateRange::custom(" 2026-12-01", "2026-12-05 ").unwrap();
    assert_eq!(
        (custom.dates.len(), &custom.dates[4][..]),
        (5, "2026-12-05")
    );
    let names = ["2026-12-01 to 2026-12-05", "SELECTED RANGE", "RANGE"];
    assert_eq!(
        [&custom.label[..], &custom.tile_title, &custom.short],
        names
    );
    for (start, end) in [
        ("2026-12-10", "2026-12-01"),
        ("2025-01-01", "2026-12-01"),
        ("bad-date", "2026-12-01"),
    ] {
        assert!(DateRange::custom(start, end).is_err());
    }
}

#[test]
fn deleted_blocks_can_be_chosen() {
    let ids = ["deleted-1", "deleted-2", "here", FREEZE_SESSION_BLOCK_ID];
    let blocks = BTreeMap::from(ids.map(|id| (id.to_string(), BlockDayStats::default())));
    let stats = stats([(0, make!(DayStats, blocks: blocks))]);
    let names = BTreeMap::from([
        ("deleted-1", "Old Sprint"),
        ("here", "Old name"),
        ("gone", "Gone"),
    ]);
    let names = names
        .into_iter()
        .map(|(id, name)| (id.into(), name.into()))
        .collect();
    let status = make!(Status, blocks: [block("here", "Work")]);
    let choices = block_choices(&status, &stats, &names);
    let expected = [
        (None, "All blocks"),
        (Some("here"), "Work"),
        (Some(FREEZE_SESSION_BLOCK_ID), "Freeze"),
        (Some("deleted-1"), "Old Sprint (deleted)"),
        (Some("deleted-2"), "Deleted block (deleted-2)"),
        (Some("gone"), "Gone (deleted)"),
    ];
    assert_eq!(
        choices,
        expected.map(|(id, name)| (id.map(String::from), name.to_string()))
    );
}

fn record(id: &str, name: &str, note: &str) -> SessionRecord {
    make!(
        SessionRecord, id: id, block_id: "b1", block_name: name, start_ts: NOW,
        end_ts: Some(NOW + 1800.0), focus_seconds: 1800.0, blocked_count: 1, note: note,
    )
}

#[test]
fn describes_sessions() {
    stop_clock(NOW);
    let session = |end_ts, focus_seconds, blocked_count| {
        history::describe(&SessionRecord {
            end_ts,
            focus_seconds,
            blocked_count,
            ..record("s", "", "")
        })
    };
    assert_eq!(
        session(Some(NOW + 1800.0), 1800.0, 1),
        "Dec 16, 12:00–12:30 · 30m · 1 distraction blocked"
    );
    assert_eq!(session(None, 59.0, 0), "Dec 16, 12:00 · Active · <1m");
    for (shown, total, text) in [
        (0, 0, "No sessions match the current filter."),
        (1, 1, "Showing 1 of 1 session"),
        (25, 42, "Showing 25 of 42 sessions"),
    ] {
        assert_eq!(history::shown_text(shown, total), text);
    }
}

fn stats_page(ctx: &TestCtx) -> gtk::Widget {
    ctx.go("stats");
    ctx.window.stack_page("stats")
}

#[test]
fn page_shows_changes_and_nothing_else() {
    run_on_gtk_thread(|| {
        stop_clock(NOW);
        let ctx = test_ctx([]);
        let page = stats_page(&ctx);
        page.only::<gtk::Expander>().set_expanded(true);
        let mut version = 0;
        for (seconds, tile) in [(1800.0, "30m"), (3600.0, "1h")] {
            ctx.store.set_stats(stats([(0, focus(seconds))]));
            assert!(ctx.store.stats_version() > version);
            version = ctx.store.stats_version();
            assert!(page.says(tile));
        }

        let mut status = (*ctx.store.status().unwrap()).clone();
        let mut row = page.row("2026-12-16");
        let mut show = |status: &Status, changed: bool| {
            ctx.store.set_status(Ok(status.clone()), false);
            let new = page.row("2026-12-16");
            assert_eq!(new != row, changed);
            row = new;
        };
        show(&status, false);
        stop_clock(NOW + 29.0);
        show(&status, false);
        assert!(page.says("Off"));
        assert!(page.button("Open Settings").get_visible());
        for (websites, filtering) in [(true, false), (false, true)] {
            (status.settings.https_filter, status.net.filtering) = (websites, filtering);
            show(&status, websites);
            assert!(page.says("1h · 0 sites blocked"));
            assert!(!page.button("Open Settings").get_visible());
        }
        status.capabilities = make!(Capabilities, ..status.capabilities, https_filter: false);
        show(&status, true);
        assert!(!page.says("1h · 0 sites blocked"));
        assert!(page.says(&format!("{DEFAULT_STREAK_GOAL_MINUTES}m+ daily focus")));
        status.settings.streak_goal_minutes = 30;
        show(&status, true);
        assert!(page.says("30m+ daily focus"));
        stop_clock(NOW + deepwork_core::model::DAY);
        show(&status, true);
        show(&status, false);
    });
}

#[test]
fn tab_leads_past_the_closed_table() {
    run_on_gtk_thread(|| {
        stop_clock(NOW);
        let ctx = test_ctx([]);
        let page = stats_page(&ctx);
        ctx.open();
        ctx.store.set_stats(stats([(0, focus(1800.0))]));
        let table = page.only::<gtk::Expander>();
        let list = table.child().unwrap();
        for open in [false, true, false] {
            table.set_expanded(open);
            // GTK complains about a list that isn't in the window if it could take the focus.
            assert_eq!(list.get_visible(), open);
            table.grab_focus();
            assert!(ctx.window.child_focus(gtk::DirectionType::TabForward));
            assert!(!table.is_focus());
            assert_eq!(has_focus_within(&table), open);
        }
    });
}

#[test]
fn custom_range_marks_the_wrong_date() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = stats_page(&ctx);
        let range = page.get(|d: &gtk::DropDown| {
            let choices = d.model().and_downcast::<gtk::StringList>();
            choices.is_some_and(|m| m.string(5).as_deref() == Some("Custom range"))
        });
        assert_eq!(range.selected(), 1);
        assert_accessible_label(&range, "Date range");
        range.set_selected(5);
        assert_accessible_value_text(&range, "Custom range");
        for text in ["Start date", "End date", "Format: YYYY-MM-DD"] {
            assert!(page.get(|l: &gtk::Label| l.label() == text).get_visible());
        }
        let mut entries = page.all::<gtk::Entry>();
        entries.retain(|e| e.placeholder_text().as_deref() == Some("YYYY-MM-DD"));
        let [start, end] = &entries[..] else { panic!() };
        for entry in [start, end] {
            assert!(!entry.text().is_empty());
            assert!(entry.relates(gtk::AccessibleRelation::LabelledBy));
            assert!(entry.relates(gtk::AccessibleRelation::DescribedBy));
        }

        let error: gtk::Box = page.with_class("form-error");
        let check = |shown, wrong: Option<&gtk::Entry>| {
            assert_eq!(error.get_visible(), shown);
            for entry in [start, end] {
                assert_eq!(entry.has_css_class("error"), Some(entry) == wrong);
                let invalid = gtk::test_accessible_has_state(entry, gtk::AccessibleState::Invalid);
                assert!(invalid || Some(entry) != wrong);
                assert!(
                    entry.relates(gtk::AccessibleRelation::ErrorMessage) || Some(entry) != wrong
                );
            }
        };
        check(false, None);
        end.set_text("not-a-date");
        page.press("Apply");
        check(true, Some(end));
        // Editing clears the error.
        end.set_text("2026-12-16");
        check(false, None);
        for date in ["2026-12-17", "2025-01-01", "bad-start"] {
            start.set_text(date);
            page.press("Apply");
            check(true, Some(start));
        }
        // So does another range.
        range.set_selected(1);
        check(false, None);

        range.set_selected(5);
        start.set_text(" 2026-12-12 ");
        page.press("Apply");
        assert!(page.says("Focus time, 2026-12-12 to 2026-12-16"));
        assert!(page.says("Daily focus data (5 days)"));
    });
}

#[test]
fn export_dialog_returns_the_focus() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = stats_page(&ctx);
        ctx.open();
        let export = page.get(|b: &gtk::Button| b.tooltip_text().as_deref() == Some("Export"));
        assert!(export.grab_focus());
        wait_for(|| has_focus_within(&export));
        export.emit_clicked();
        ctx.alert("Export Statistics").force_close();
        wait_for(|| ctx.window.visible_dialog().is_none() && has_focus_within(&export));
    });
}

#[test]
fn history_wraps_and_keeps_notes_while_they_are_edited() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let history = History::new(&ctx, |_| {});
        let page = &history.widget;
        let show = |note: &str| {
            let records = vec![record("s1", "Deep Work", note), record("s2", "Writing", "")];
            history.set_sessions(records.into_iter().map(Into::into).collect(), 2, false);
            (
                page.row("s1").control::<gtk::Button>("edit-note"),
                page.row("s1").only::<gtk::Entry>(),
            )
        };
        let (edit, entry) = show("");
        assert_eq!(edit.tooltip_text().as_deref(), Some("Add note"));
        assert_accessible_label(&edit, "Add note for Deep Work");
        let around = |w: &gtk::Widget| w.parent().and_downcast::<adw::WrapBox>().unwrap();
        let actions = around(edit.upcast_ref());
        crate::window::tests::assert_fits(&around(actions.upcast_ref()));
        assert!(entry.hexpands());
        assert_eq!(entry.width_chars(), 12);
        let editor = around(entry.upcast_ref());
        assert!(!editor.get_visible());
        edit.emit_clicked();
        assert!(editor.get_visible());
        crate::window::tests::assert_fits(&editor);

        // What's typed stays when the list is loaded again.
        entry.set_text("unsaved draft");
        let (edit, entry) = show("Finished draft");
        assert_eq!(edit.tooltip_text().as_deref(), Some("Edit note"));
        assert_accessible_label(&edit, "Edit note for Deep Work");
        assert!(entry.parent().unwrap().get_visible());
        assert_eq!(entry.text(), "unsaved draft");
        page.row("s1").press("Cancel");
        assert!(!entry.parent().unwrap().get_visible());
        edit.emit_clicked();
        assert_eq!(entry.text(), "Finished draft");

        let search: gtk::SearchEntry = page.only();
        for (text, query) in [
            ("", None),
            ("  reflection  ", Some("reflection")),
            ("   ", None),
        ] {
            search.set_text(text);
            assert_eq!(history.query().as_deref(), query);
        }
    });
}

#[test]
fn csv_is_quoted_and_free_of_formulas() {
    stop_clock(NOW);
    let evil = make!(SessionRecord, ..record("1", "=EVIL(\"x\")", "+note, with \"quotes\""), blocked_count: 3);
    let freeze = make!(
        SessionRecord, id: "=1+1", block_id: "-cmd", block_name: "\t@HYPERLINK", start_ts: NOW,
        trigger: SessionTrigger::Freeze, focus_seconds: 60.0, note: "line1\nline2",
    );
    assert_eq!(
        export::sessions_csv(&[evil.into(), freeze.into()]),
        "id,block_id,block_name,trigger,start_time,end_time,focus_seconds,blocked_count,note\r\n\
         1,b1,\"'=EVIL(\"\"x\"\")\",manual,2026-12-16 12:00:00,2026-12-16 12:30:00,1800.0,3,\
         \"'+note, with \"\"quotes\"\"\"\r\n\
         '=1+1,'-cmd,'\t@HYPERLINK,freeze,2026-12-16 12:00:00,,60.0,0,\"line1\nline2\"\r\n"
    );

    let stats = Stats::from(
        [("2026-12-16", 900.0), ("=1+1", 60.0)].map(|(date, s)| (date.to_string(), focus(s))),
    );
    let header = "date,focus_seconds,focus_minutes,blocked_apps,blocked_websites\r\n";
    let (formula, day) = ("'=1+1,60.0,1.00,0,0\r\n", "2026-12-16,900.0,15.00,0,0\r\n");
    assert_eq!(
        export::daily_csv(&stats, None),
        format!("{header}{day}{formula}")
    );
    assert_eq!(
        export::daily_csv(&stats, Some(&["=1+1".into()])),
        format!("{header}{formula}")
    );
    let dates = ["2026-12-15", "2026-12-16"].map(String::from);
    let none = "2026-12-15,0.0,0.00,0,0\r\n";
    assert_eq!(
        export::daily_csv(&stats, Some(&dates)),
        format!("{header}{none}{day}")
    );
}

#[test]
fn suggests_file_names() {
    stop_clock(NOW);
    for [sessions, json, name, kind] in rows(
        "stats    | csv  | deepwork-stats-2026-12-16.csv     | CSV files, text/csv, *.csv
         sessions | csv  | deepwork-sessions-2026-12-16.csv  | CSV files, text/csv, *.csv
         stats    | json | deepwork-stats-2026-12-16.json    | JSON files, application/json, *.json
         sessions | json | deepwork-sessions-2026-12-16.json | JSON files, application/json, *.json",
    ) {
        let (sessions, json) = (sessions == "sessions", json == "json");
        let export = export::Export { sessions, json, ..Default::default() };
        assert_eq!(export.file_name(), name);
        assert_eq!(export.file_type().join(", "), kind);
    }
}

#[cfg(unix)]
mod with_service {
    use super::*;
    use crate::util::tests::search;
    use crate::window::tests::with_service;
    use deepwork_core::client::ClientError;
    use deepwork_core::protocol::{Request, Response, SessionHistoryPage};
    use deepwork_core::testing::MockDaemon;
    use std::sync::{Arc, Mutex};

    /// 230 sessions, the names of which contain the search text.
    fn answer(request: Request) -> Response {
        match request {
            Request::Stats { .. } => Response::ok(stats([(0, focus(1800.0))])),
            Request::SessionHistory {
                offset,
                limit,
                query,
                ..
            } => {
                let name = query.unwrap_or("Deep Work".into());
                let total = if name == "nothing" { 0 } else { 230 };
                let session = |n: usize| record(&format!("s{n}"), &name, "");
                let sessions: Vec<_> = (offset..total.min(offset + limit)).map(session).collect();
                let has_more = offset + sessions.len() < total;
                Response::ok(SessionHistoryPage {
                    sessions,
                    total,
                    has_more,
                })
            }
            Request::UpdateSessionNote { note, .. } if note == "no" => {
                Response::err("Too negative")
            }
            Request::UpdateSessionNote { id, note } => {
                Response::ok(record(&id, "Deep Work", &note))
            }
            _ => Response::ok(()),
        }
    }

    pub(super) type Log = Arc<Mutex<Vec<String>>>;

    /// The requests since the last look, without those for the status.
    pub(super) fn asked(log: &Log) -> Vec<String> {
        std::mem::take(&mut log.lock().unwrap())
    }

    pub(super) fn service() -> (MockDaemon, TestCtx, Log) {
        let log = Log::default();
        let record = log.clone();
        let (daemon, ctx) = with_service(&block("work", "Work"), move |_, request| {
            record
                .lock()
                .unwrap()
                .push(serde_json::to_string(&request).unwrap());
            answer(request)
        });
        (daemon, ctx, log)
    }

    /// A service without an app.
    pub(super) fn recording(log: &Log) -> MockDaemon {
        let record = log.clone();
        MockDaemon::start(move |request| {
            record
                .lock()
                .unwrap()
                .push(serde_json::to_string(&request).unwrap());
            answer(request)
        })
    }

    #[test]
    fn history_loads_what_is_selected() {
        run_on_gtk_thread(|| {
            stop_clock(NOW);
            let (_daemon, ctx, log) = service();
            let page = stats_page(&ctx);
            let history = page.group("Session history");
            let shown = |text: &str| {
                wait_for(|| history.description().as_deref() == Some(text) && ctx.store.online());
            };
            let request = |rest: &str| {
                let request = format!(
                    r#"{{"cmd":"session_history","start_date":"2026-12-03","end_date":"2026-12-16"{rest}}}"#
                );
                assert_eq!(asked(&log), [request]);
            };
            shown("Showing 25 of 230 sessions");
            request(r#","offset":0,"limit":25"#);

            let more = history.button("Load more");
            more.emit_clicked();
            shown("Showing 50 of 230 sessions");
            request(r#","offset":25,"limit":25"#);

            // New statistics are no reason to load the sessions again.
            ctx.store.set_stats(stats([(0, focus(60.0))]));
            assert!(asked(&log).is_empty());
            let refresh =
                page.get(|b: &gtk::Button| b.tooltip_text().as_deref() == Some("Refresh"));
            refresh.emit_clicked();
            wait_for(|| log.lock().unwrap().len() == 2);
            assert!(asked(&log)[1].contains(r#""offset":0,"limit":50"#));

            let field: gtk::SearchEntry = history.only();
            search(&field, " nothing ");
            shown("Focus sessions with inline notes");
            request(r#","query":"nothing","offset":0,"limit":25"#);
            assert!(history.says("No sessions match the current filter.") && !more.get_visible());
            search(&field, "");
            shown("Showing 25 of 230 sessions");
            request(r#","offset":0,"limit":25"#);

            let blocks = page.get(|d: &gtk::DropDown| d.get_visible() && d.selected() == 0);
            blocks.set_selected(1);
            wait_for(|| !log.lock().unwrap().is_empty());
            request(r#","block_id":"work","offset":0,"limit":25"#);
        });
    }

    #[test]
    fn history_keeps_the_focus() {
        run_on_gtk_thread(|| {
            let (_daemon, ctx, _log) = service();
            let page = stats_page(&ctx);
            let history = page.group("Session history");
            let more = history.button("Load more");
            wait_for(|| more.is_visible());
            for count in (50..230).step_by(25) {
                assert!(more.grab_focus());
                more.emit_clicked();
                wait_for(|| history.keys().len() == count && has_focus_within(&more));
            }
            // Into the list once there's no more, and to the search field when that's empty.
            more.emit_clicked();
            wait_for(|| history.keys().len() == 230 && has_focus_within(&history.row("s0")));
            let field: gtk::SearchEntry = history.only();
            search(&field, "nothing");
            wait_for(|| history.keys().is_empty() && has_focus_within(&field));
        });
    }

    #[test]
    fn notes_are_saved() {
        run_on_gtk_thread(|| {
            let (_daemon, ctx, _log) = service();
            let page = stats_page(&ctx);
            wait_for(|| page.find_row("s1").is_some());
            let edit = || page.row("s1").control::<gtk::Button>("edit-note");
            edit().emit_clicked();
            let entry: gtk::Entry = page.row("s1").only();
            wait_for(|| has_focus_within(&entry));
            page.row("s1").press("Cancel");
            wait_for(|| has_focus_within(&edit()));

            edit().emit_clicked();
            entry.set_text("no");
            page.row("s1").press("Save");
            assert!(!entry.is_sensitive());
            wait_for(|| {
                ctx.toasts
                    .has(|l: &gtk::Label| l.label() == "Couldn't save session note. Too negative")
            });
            assert!(entry.is_sensitive() && has_focus_within(&entry));
            entry.set_text(" Finished draft ");
            entry.emit_activate();
            wait_for(|| page.row("s1").says("Finished draft"));
            assert_eq!(edit().tooltip_text().as_deref(), Some("Edit note"));
            assert!(!page.row("s1").only::<gtk::Entry>().is_mapped());
            wait_for(|| has_focus_within(&edit()));
        });
    }

    #[test]
    fn exports_what_is_selected_or_everything() {
        let log = Log::default();
        let daemon = recording(&log);
        let filter = make!(
            Filter, block_id: Some("work".into()), start_date: Some("2026-12-15".into()),
            end_date: Some("2026-12-16".into()),
        );
        let dates = Some(vec!["2026-12-15".into(), "2026-12-16".into()]);
        let selected = |sessions, json| export::Export {
            sessions,
            json,
            filter: filter.clone(),
            dates: dates.clone(),
            ..Default::default()
        };
        let text = |export: export::Export| export.text(&daemon.client()).unwrap().unwrap();

        assert_eq!(text(selected(false, false)).lines().count(), 3);
        assert_eq!(
            asked(&log),
            [
                r#"{"cmd":"stats","days":400,"start_date":"2026-12-15","end_date":"2026-12-16","block_id":"work"}"#
            ]
        );
        let everything = export::Export::default();
        assert_eq!(text(everything.clone()).lines().count(), 2);
        assert_eq!(asked(&log), [r#"{"cmd":"stats","days":400}"#]);
        let json = text(export::Export {
            json: true,
            ..everything
        });
        assert!(json.contains('\n'));
        assert_eq!(
            serde_json::from_str::<Stats>(&json).unwrap(),
            stats([(0, focus(1800.0))])
        );

        asked(&log);
        let mut export = selected(true, true);
        export.filter.query = Some("rfc draft".into());
        let sessions: Vec<SessionRecord> = serde_json::from_str(&text(export)).unwrap();
        assert_eq!(
            (sessions.len(), &sessions[229].block_name[..]),
            (230, "rfc draft")
        );
        let request = r#"{"cmd":"session_history","start_date":"2026-12-15","end_date":"2026-12-16","block_id":"work","query":"rfc draft","offset":OFFSET,"limit":200}"#;
        assert_eq!(
            asked(&log),
            ["0", "200"].map(|offset| request.replace("OFFSET", offset))
        );
        assert_eq!(
            text(export::Export {
                sessions: true,
                ..Default::default()
            })
            .lines()
            .count(),
            231
        );

        drop(daemon);
        let client = Client::new("/nonexistent/deepwork-test.sock");
        assert!(matches!(
            selected(true, true).text(&client),
            Err(ClientError::ServiceNotRunning)
        ));
    }
}

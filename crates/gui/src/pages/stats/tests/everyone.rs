//! The statistics of several computers.

use super::with_service::{Log, asked, service};
use super::*;
use crate::sync::tests::sync_with;
use crate::util::tests::search;
use deepwork_core::sync::{Computer, History, OtherHistory};

/// Half an hour of focus at a certain minute of the day.
fn half_an_hour(from: u32) -> DayStats {
    let block = make!(BlockDayStats, focus_seconds: 1800.0, times: vec![[from, from + 30]]);
    make!(
        DayStats, focus_seconds: 1800.0, times: vec![[from, from + 30]],
        blocks: BTreeMap::from([("gone".into(), block)]),
    )
}

fn other(name: &str, days: Stats, sessions: Vec<SessionRecord>) -> OtherHistory {
    OtherHistory {
        computer: make!(Computer, id: name.to_lowercase(), name: name),
        history: History { days, sessions },
    }
}

fn session(id: &str, hours_ago: f64, note: &str) -> SessionRecord {
    let start = NOW - hours_ago * 3600.0;
    make!(
        SessionRecord, ..record(id, "Reading", note), start_ts: start,
        end_ts: Some(start + 1800.0),
    )
}

fn choose(page: &gtk::Widget, computer: &str) {
    let computers = page.get(|d: &gtk::DropDown| label(d, 0) == "All computers");
    let index = (0..).find(|i| label(&computers, *i) == computer).unwrap();
    computers.set_selected(index);
}

fn label(list: &gtk::DropDown, index: u32) -> String {
    let item = list.model().and_then(|model| model.item(index));
    let item = item.unwrap_or_else(|| panic!("no choice {index}"));
    item.downcast::<gtk::StringObject>()
        .unwrap()
        .string()
        .into()
}

#[test]
fn the_page_adds_up_the_computers() {
    run_on_gtk_thread(|| {
        stop_clock(NOW);
        let ctx = test_ctx([]);
        let page = stats_page(&ctx);
        ctx.store.set_stats(stats([(0, half_an_hour(540))]));
        let today = |time: &str| page.says(time) && page.says("DAY STREAK");
        assert!(today("30m"));
        let computers = page.get(|d: &gtk::DropDown| label(d, 0) == "All computers");
        assert!(!computers.is_visible());

        // Ten minutes of it at the same time, and a day before.
        let days = stats([(0, half_an_hour(560)), (1, half_an_hour(0))]);
        sync_with(&ctx.sync, vec![other("Laptop", days, vec![])]);
        assert!(computers.get_visible());
        assert!(today("50m") && page.says("1h 20m") && !page.says("30m"));
        // A block that only the other one had.
        let blocks = page.get(|d: &gtk::DropDown| label(d, 0) == "All blocks");
        assert_eq!(label(&blocks, 1), "Deleted block (gone)");

        choose(&page, "This computer");
        assert!(today("30m") && !page.says("50m"));
        choose(&page, "Laptop");
        assert!(today("30m") && page.says("1h"));

        // Another one more leaves the choice, and one that is gone doesn't.
        let tablet = || other("Tablet", stats([(0, half_an_hour(0))]), vec![]);
        let laptop = other("Laptop", stats([(0, focus(600.0))]), vec![]);
        sync_with(&ctx.sync, vec![laptop, tablet()]);
        assert!(today("10m"));
        sync_with(&ctx.sync, vec![tablet()]);
        assert!(today("1h"));
        sync_with(&ctx.sync, vec![]);
        assert!(today("30m") && !computers.get_visible());
    });
}

#[test]
fn the_sessions_say_where_they_were() {
    run_on_gtk_thread(|| {
        stop_clock(NOW);
        let (_daemon, ctx, _log) = service();
        let page = stats_page(&ctx);
        let history = page.group("Session history");
        wait_for(|| history.says("Showing 25 of 230 sessions"));
        let same =
            make!(SessionRecord, ..record("l1", "Deep Work", "On the train"), blocked_count: 4);
        let sessions = vec![session("l2", 3.0, "Chapter two"), same];
        sync_with(&ctx.sync, vec![other("Laptop", stats([]), sessions)]);
        wait_for(|| history.says("Showing 25 of 231 sessions"));

        choose(&page, "Laptop");
        wait_for(|| history.keys() == ["l1", "l2"]);
        let edit = |id: &str| history.row(id).control::<gtk::Button>("edit-note");
        assert!(!edit("l1").get_visible());
        assert!(history.row("l2").says("Chapter two"));
        choose(&page, "All computers");
        wait_for(|| history.keys().len() == 25);
        assert!(edit("s0").get_visible());

        // The note is from the other one.
        search(&history.only(), "train");
        wait_for(|| history.keys().len() == 1);
        search(&history.only(), "chapter");
        wait_for(|| history.keys() == ["l2"]);
        let row = history.row("l2");
        let details = row.get(|l: &gtk::Label| l.label().ends_with("on Laptop"));
        assert_eq!(
            details.label(),
            "Dec 16, 09:00–09:30 · 30m · 1 distraction blocked · on Laptop"
        );
    });
}

#[test]
fn sessions_name_the_other_computers() {
    let joint = |computers: &[&str], is_here| JointSession {
        computers: computers.iter().map(ToString::to_string).collect(),
        is_here,
        ..JointSession::default()
    };
    for (computers, is_here, expected) in [
        (&[][..], true, ""),
        (&["Desk"], true, ""),
        (&["Desk", "Laptop"], true, " · also on Laptop"),
        (
            &["Desk", "Laptop", "Tab"],
            true,
            " · also on Laptop and Tab",
        ),
        (&["Laptop"], false, " · on Laptop"),
    ] {
        assert_eq!(history::elsewhere(&joint(computers, is_here)), expected);
    }
}

#[test]
fn exports_the_computers_on_the_page() {
    stop_clock(NOW);
    let log = Log::default();
    let daemon = super::with_service::recording(&log);
    let days = stats([(0, half_an_hour(0)), (20, focus(60.0))]);
    let laptop = other("Laptop", days, vec![session("l2", 3.0, "Chapter two")]);
    let export = |whose: Whose, sessions, json| {
        let filter = make!(
            Filter, whose: whose, start_date: Some("2026-12-10".into()),
            end_date: Some("2026-12-16".into()),
        );
        let export = export::Export {
            sessions,
            json,
            filter,
            everyone: Everyone {
                this: "Desk".into(),
                others: vec![laptop.clone()].into(),
            },
            ..Default::default()
        };
        export.text(&daemon.client()).unwrap().unwrap()
    };
    let only = || Whose::Other("laptop".into());
    let days = |text: String| serde_json::from_str::<Stats>(&text).unwrap();
    assert_eq!(
        days(export(only(), false, true)),
        stats([(0, half_an_hour(0))])
    );
    let both = days(export(Whose::All, false, true));
    assert_eq!(both.len(), 1);
    assert_eq!(both["2026-12-16"].focus_seconds, 1800.0);

    let sessions = export(only(), true, false);
    let lines: Vec<_> = sessions.lines().collect();
    assert!(lines[0].ends_with(",note,computers"));
    assert!(lines[1].ends_with(",Chapter two,Laptop"));
    assert_eq!(
        (lines.len(), export(Whose::All, true, false).lines().count()),
        (2, 232)
    );
    assert!(!export(Whose::This, true, true).contains("computers"));
    assert!(!asked(&log).is_empty());
}

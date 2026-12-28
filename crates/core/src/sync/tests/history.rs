use super::super::file::history_owner;
use super::super::history::HistoryFile;
use super::*;
use crate::protocol::{BlockDayStats, DayStats, SessionRecord, Stats};

const DAY: &str = "2027-01-15";

fn day(value: Value) -> Stats {
    Stats::from([(DAY.into(), serde_json::from_value(value).unwrap())])
}

/// The focus of several computers together, in minutes. Each has the minutes that
/// counted, and when that was.
fn together(computers: &[(f64, &[[u32; 2]])]) -> f64 {
    let day = |(minutes, times): &(f64, &[[u32; 2]])| {
        day(json!({"focus_seconds": minutes * 60.0, "times": times}))
    };
    let days: Vec<Stats> = computers.iter().map(day).collect();
    let combined = combine(&days.iter().collect::<Vec<_>>());
    (combined[DAY].focus_seconds / 6.0).round() / 10.0
}

#[test]
fn the_same_time_counts_once() {
    let morning = (60.0, &[[540, 600]][..]);
    assert_eq!(together(&[morning]), 60.0);
    assert_eq!(together(&[morning, (30.0, &[[600, 630]])]), 90.0);
    assert_eq!(together(&[morning, (60.0, &[[570, 630]])]), 90.0);
    assert_eq!(together(&[morning, morning, morning]), 60.0);
    // Only half of the hour counted: maybe a break, or nobody was there.
    let half = (30.0, &[[540, 600]][..]);
    assert_eq!(together(&[half, (10.0, &[[540, 550]])]), 35.0);
    assert_eq!(together(&[half, half]), 30.0);
    // Several times on one, and all of them on the other one.
    let short: &[[u32; 2]] = &[[500, 510], [560, 570], [700, 720]];
    assert_eq!(together(&[(40.0, short), morning]), 90.0);
}

#[test]
fn nothing_counts_twice_if_the_time_is_unknown() {
    let morning = (60.0, &[[540, 600]][..]);
    assert_eq!(together(&[(45.0, &[]), morning]), 60.0);
    assert_eq!(together(&[(90.0, &[]), morning]), 90.0);
    assert_eq!(together(&[(45.0, &[]), (20.0, &[])]), 45.0);
    assert_eq!(together(&[(0.0, &[]), (0.0, &[])]), 0.0);
    // A day never has more, whatever a file says.
    assert_eq!(together(&[(9999.0, &[[0, 1440]])]), 1440.0);
    assert_eq!(together(&[(10.0, &[[700, 600]]), morning]), 60.0);
}

#[test]
fn counts_are_added_up_for_each_block() {
    let one = day(json!({
        "focus_seconds": 3600.0, "times": [[540, 600]],
        "blocked_apps": 2, "apps": {"steam": 2}, "blocked_websites": 1, "websites": {"x.com": 1},
        "blocks": {"a": {"focus_seconds": 3600.0, "times": [[540, 600]], "blocked_apps": 2}},
    }));
    let mut two = day(json!({
        "focus_seconds": 3600.0, "times": [[570, 630]],
        "blocked_apps": 3, "apps": {"steam": 1, "discord": 2},
        "blocks": {
            "a": {"focus_seconds": 600.0, "times": [[570, 580]], "blocked_apps": 1},
            "b": {"focus_seconds": 3000.0, "times": [[580, 630]]},
        },
    }));
    two.insert("2027-01-14".into(), make!(DayStats, focus_seconds: 5.0));
    let both = combine(&[&one, &two]);
    let expected = day(json!({
        "focus_seconds": 5400.0, "times": [[540, 630]],
        "blocked_apps": 5, "apps": {"steam": 3, "discord": 2},
        "blocked_websites": 1, "websites": {"x.com": 1},
        "blocks": {
            "a": {"focus_seconds": 3600.0, "times": [[540, 600]], "blocked_apps": 3},
            "b": {"focus_seconds": 3000.0, "times": [[580, 630]]},
        },
    }));
    assert_eq!(both[DAY], expected[DAY]);
    assert_eq!(both["2027-01-14"].focus_seconds, 5.0);
    assert_eq!(combine(&[&one]), one);
}

/// A session of `minutes` that starts so many minutes after [`NOW`].
fn session(id: &str, block: &str, start: f64, minutes: f64) -> SessionRecord {
    let start = NOW + start * 60.0;
    make!(
        SessionRecord, id: id, block_id: block, start_ts: start,
        end_ts: Some(start + minutes * 60.0), focus_seconds: 60.0, blocked_count: 1,
    )
}

fn other(name: &str, sessions: Vec<SessionRecord>) -> OtherHistory {
    OtherHistory {
        computer: make!(Computer, name: name),
        history: make!(History, sessions: sessions),
    }
}

#[test]
fn a_session_on_several_computers_is_listed_once() {
    let mut running = session("now", "a", 300.0, 0.0);
    running.end_ts = None;
    let mut with_note = session("l1", "a", 1.0, 59.5);
    with_note.note = "Thesis".into();
    let laptop = other(
        "Laptop",
        vec![
            session("l3", "a", 310.0, 30.0),
            // Later than the one here for the most part, and another block.
            session("l2", "a", 115.0, 60.0),
            with_note,
            session("l0", "b", 0.0, 60.0),
        ],
    );
    let tablet = other(
        "Tablet",
        vec![
            session("t2", "a", 95.0, 10.0),
            session("t1", "a", 2.0, 40.0),
        ],
    );
    let here = vec![
        running,
        session("h2", "a", 100.0, 20.0),
        session("h1", "a", 0.0, 60.0),
    ];
    let joined = join_sessions("PC", here.clone(), [&laptop, &tablet]);
    let list = joined.iter().map(|joint| {
        let s = &joint.session;
        (
            &s.id[..],
            joint.computers.join(" "),
            joint.is_here,
            s.blocked_count,
        )
    });
    let expected = [
        ("now", "PC Laptop", true, 2),
        ("l2", "Laptop", false, 1),
        ("h2", "PC Tablet", true, 2),
        ("h1", "PC Laptop Tablet", true, 3),
        ("l0", "Laptop", false, 1),
    ];
    assert_eq!(
        list.collect::<Vec<_>>(),
        expected.map(|(a, b, c, d)| (a, b.into(), c, d))
    );
    assert_eq!(
        (joined[3].session.focus_seconds, &joined[3].session.note[..]),
        (180.0, "Thesis")
    );
    // It began on the other one.
    let both = &joined[2].session;
    let times = [both.start_ts, both.end_ts.unwrap()].map(|ts| (ts - NOW) / 60.0);
    assert_eq!(times, [95.0, 120.0]);
    // Without those here, the longest ones count.
    let theirs = join_sessions("PC", vec![], [&laptop, &tablet]);
    let list: Vec<_> = theirs
        .iter()
        .map(|j| (&j.session.id[..], j.computers.join(" ")))
        .collect();
    let names = ["Laptop", "Laptop", "Tablet", "Laptop Tablet", "Laptop"].map(String::from);
    assert_eq!(
        list,
        ["l3", "l2", "t2", "l1", "l0"]
            .into_iter()
            .zip(names)
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_file_with_statistics_is_none_with_blocks() {
    let name = "abcdefgh23456789.stats.dwsync";
    assert_eq!(
        (history_owner(name), owner(name)),
        (Some("abcdefgh23456789"), None)
    );
    assert_eq!(history_owner("abcdefgh23456789.dwsync"), None);
    assert_eq!(history_owner("abcdefgh23456789.stats (1).dwsync"), None);

    let code = SyncCode::random();
    let mut running = session("s", "a", 0.0, 0.0);
    running.end_ts = None;
    let file = make!(
        HistoryFile, computer: make!(Computer, id: "abcdefgh23456789"), written_at: NOW + 60.0,
        history: make!(History, sessions: vec![running]),
    );
    let sealed = file.seal(&code);
    let opened = HistoryFile::open(&code, name, &sealed).unwrap();
    assert_eq!(opened.history.sessions[0].end_ts, Some(NOW + 60.0));
    // The one cannot take the place of the other.
    let wrong = HistoryFile::open(&code, "abcdefgh23456789", &sealed);
    assert_eq!(wrong, Err(Unreadable::Broken));
}

/// A service that has nothing but statistics.
struct Counting(std::cell::RefCell<History>);

impl Service for Counting {
    fn state(&self, _known: &str) -> crate::client::Result<SyncState> {
        Ok(make!(SyncState, store_id: "store", configs: Some(SyncConfigs::default())))
    }

    fn apply(&self, change: SyncChange) -> crate::client::Result<()> {
        panic!("nothing to change: {change:?}");
    }

    fn history(&self) -> crate::client::Result<History> {
        Ok(self.0.borrow().clone())
    }
}

impl Counting {
    fn new(minutes: f64) -> Self {
        let service = Self(std::cell::RefCell::default());
        service.count(minutes);
        service
    }

    fn count(&self, minutes: f64) {
        let block = make!(BlockDayStats, focus_seconds: minutes * 60.0);
        let day = make!(
            DayStats, focus_seconds: minutes * 60.0, blocks: BTreeMap::from([("freeze".into(), block)]),
        );
        self.0.borrow_mut().days.insert(DAY.into(), day);
    }
}

#[test]
fn the_others_get_the_statistics() {
    let home = temp_dir();
    let memory = |computer: &str| home.join(computer).join("sync.json");
    let shared = || Where::Folder(home.join("Sync"));
    let mut pc = set_up(&memory("a"), shared(), None).unwrap();
    let mut laptop = set_up(&memory("b"), shared(), Some(pc.memory().code())).unwrap();
    let (on_pc, on_laptop) = (Counting::new(10.0), Counting::new(20.0));
    let minutes = |engine: &Engine| {
        let all = engine.histories().iter();
        let focus = all.map(|other| other.history.days[DAY].focus_seconds / 60.0);
        focus.collect::<Vec<_>>()
    };
    let sync = |engine: &mut Engine, service: &Counting, after: f64| {
        assert_eq!(engine.cycle(service, NOW + after).problem, None);
        let known = engine.histories().clone();
        assert_eq!(engine.cycle(service, NOW + after + 1.0).problem, None);
        assert_eq!(*engine.histories(), known, "nothing new");
        minutes(engine)
    };
    assert_eq!(sync(&mut pc, &on_pc, 0.0), [0.0; 0]);
    assert_eq!(sync(&mut laptop, &on_laptop, 2.0), [10.0]);
    assert_eq!(sync(&mut pc, &on_pc, 4.0), [20.0]);

    // Every quarter of an hour, or if the user wants to see it.
    on_laptop.count(25.0);
    sync(&mut laptop, &on_laptop, 600.0);
    assert_eq!(sync(&mut pc, &on_pc, 602.0), [20.0]);
    sync(&mut laptop, &on_laptop, 904.0);
    assert_eq!(sync(&mut pc, &on_pc, 906.0), [25.0]);
    on_laptop.count(30.0);
    laptop.hurry();
    sync(&mut laptop, &on_laptop, 908.0);
    assert_eq!(sync(&mut pc, &on_pc, 910.0), [30.0]);

    // They stay while the folder can't be reached, also after a restart.
    let (folder, away) = (home.join("Sync"), home.join("Away"));
    fs::rename(&folder, &away).unwrap();
    drop(pc);
    let mut pc = Engine::open(&memory("a")).unwrap().unwrap();
    assert!(pc.cycle(&on_pc, NOW + 920.0).problem.is_some());
    assert_eq!(minutes(&pc), [30.0]);
    fs::rename(&away, &folder).unwrap();
    assert_eq!(sync(&mut pc, &on_pc, 930.0), [30.0]);

    // A computer that stops takes them along, and leaves nothing behind.
    laptop.stop().unwrap();
    assert_eq!(fs::read_dir(home.join("b")).unwrap().count(), 1, "the lock");
    assert_eq!(sync(&mut pc, &on_pc, 940.0), [0.0; 0]);
    let mut files = fs::read_dir(folder.join("DeepWork Sync")).unwrap();
    assert_eq!(
        files.by_ref().count(),
        3,
        "the README and two of the computer left"
    );
}

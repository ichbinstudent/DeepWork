//! Several services that sync over a folder, as they do on real computers.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use deepwork_core::client::{self, ClientError};
use deepwork_core::model::PomodoroOverride;
use deepwork_core::sync::{
    Engine, Folder, Found, History, Memory, PlaceConfig, Problem, Report, Service, SharedBlock,
    SharedSession, SyncChange, SyncCode, SyncState, combine, join_sessions, look_into,
};
use deepwork_core::testing::{TempDir, temp_dir};

use super::*;

/// A computer with a service, and the program that syncs it.
struct Pc {
    daemon: RefCell<Daemon>,
    now: Cell<f64>,
    memory: PathBuf,
    engine: Option<Engine>,
}

impl Pc {
    fn answer<T: serde::de::DeserializeOwned>(&self, req: Request) -> client::Result<T> {
        let answer = self.daemon.borrow_mut().handle(req, self.now.get());
        if answer.ok {
            return Ok(serde_json::from_value(answer.data).unwrap());
        }
        Err(ClientError::Refused {
            message: answer.error.unwrap(),
            code: answer.error_code,
        })
    }
}

impl Service for Pc {
    fn state(&self, known: &str) -> client::Result<SyncState> {
        let known_config_tag = Some(known.to_string());
        self.answer(Request::SyncState { known_config_tag })
    }

    fn apply(&self, change: SyncChange) -> client::Result<()> {
        self.answer(Request::SyncApply { change })
    }

    fn history(&self) -> client::Result<History> {
        let d = self.daemon.borrow();
        Ok(History {
            days: d.p.stats.clone(),
            sessions: d.sessions.clone(),
        })
    }
}

/// Computers with a folder that is the same on all of them.
struct Room {
    dir: TempDir,
    code: SyncCode,
    now: f64,
    pcs: Vec<Pc>,
}

impl Room {
    /// The first one of these services shares its code with the others.
    fn new(daemons: impl IntoIterator<Item = Daemon>) -> Self {
        let mut room = Self {
            dir: temp_dir(),
            code: SyncCode::random(),
            now: T,
            pcs: Vec::new(),
        };
        Folder::new(room.folder()).create().unwrap();
        for daemon in daemons {
            room.add(daemon);
        }
        room.settle();
        room
    }

    fn folder(&self) -> PathBuf {
        self.dir.join("shared")
    }

    fn add(&mut self, daemon: Daemon) {
        let n = self.pcs.len();
        let mut memory = Memory::new(self.place(), Some(self.code.clone()));
        memory.is_joining = n > 0;
        memory.computer.name = format!("PC {n}");
        let path = self.dir.join(format!("pc{n}/sync.json"));
        let engine = Engine::start(memory, &path).unwrap();
        self.pcs.push(Pc {
            daemon: RefCell::new(daemon),
            now: Cell::new(T),
            memory: path,
            engine: Some(engine),
        });
    }

    fn place(&self) -> PlaceConfig {
        PlaceConfig::Folder {
            path: self.folder(),
        }
    }

    /// Syncs one computer.
    fn sync(&mut self, n: usize) -> Report {
        self.now += 1.0;
        let pc = &mut self.pcs[n];
        pc.now.set(self.now);
        let mut engine = pc.engine.take().unwrap();
        let report = engine.cycle(pc, self.now);
        pc.engine = Some(engine);
        report
    }

    /// Syncs until every change is everywhere.
    fn settle(&mut self) -> Vec<Report> {
        for _ in 0..4 {
            for n in 0..self.pcs.len() {
                self.sync(n);
            }
        }
        (0..self.pcs.len()).map(|n| self.sync(n)).collect()
    }

    /// The same without any problem and with nothing left to do.
    #[track_caller]
    fn agree(&mut self) {
        for report in self.settle() {
            assert_eq!(report.problem, None);
            assert_eq!(report.waiting, []);
            assert!(!report.is_joining);
            assert_eq!(report.others.len(), self.pcs.len() - 1);
        }
        let first = self.state(0);
        for n in 1..self.pcs.len() {
            assert_eq!(self.state(n), first, "PC {n}");
        }
        // Then it's quiet: nobody writes, and nobody changes anything.
        let files = || {
            let files = std::fs::read_dir(self.folder()).unwrap().flatten();
            let changed = files.map(|file| file.metadata().unwrap().modified().unwrap());
            changed.collect::<Vec<_>>()
        };
        let (before, versions) = (files(), self.versions());
        self.settle();
        let files = std::fs::read_dir(self.folder()).unwrap().flatten();
        let after: Vec<_> = files
            .map(|f| f.metadata().unwrap().modified().unwrap())
            .collect();
        assert_eq!((after, self.versions()), (before, versions));
    }

    fn versions(&self) -> Vec<u64> {
        let daemons = self.pcs.iter().map(|pc| pc.daemon.borrow().config_version);
        daemons.collect()
    }

    /// Everything that should be the same on all computers.
    fn state(&self, n: usize) -> (Vec<(String, SharedBlock)>, Vec<CustomList>, Settings) {
        let d = self.pcs[n].daemon.borrow();
        let configs = d.sync_state(None, self.now).configs.unwrap();
        let name = |id: &String| {
            let list = configs.custom_lists.iter().find(|list| list.id == *id);
            list.map_or_else(|| id.clone(), |list| list.name.clone())
        };
        let blocks = configs.blocks.values().map(|block| {
            let mut block = block.clone();
            let lists = block.config.lists.iter().map(name);
            block.config.lists = lists.collect();
            (block.config.name.clone(), block)
        });
        let mut blocks: Vec<_> = blocks.collect();
        blocks.sort_by_key(|block| format!("{block:?}"));
        let lists = configs.custom_lists.iter().map(|list| CustomList {
            id: String::new(),
            ..list.clone()
        });
        let mut lists: Vec<_> = lists.collect();
        lists.sort_by_key(|list| format!("{list:?}"));
        (blocks, lists, configs.settings)
    }

    /// Sends a request that has to succeed to the service of a computer.
    #[track_caller]
    fn ok(&mut self, n: usize, req: Request) -> serde_json::Value {
        self.pcs[n].daemon.borrow_mut().ok(req, self.now)
    }

    /// The same for a change that takes a wait of half a minute.
    #[track_caller]
    fn after_wait(&mut self, n: usize, req: impl Fn() -> Request) {
        self.pcs[n]
            .daemon
            .borrow_mut()
            .refuse(req(), self.now, Cooldown);
        self.now += EXIT_COOLDOWN_SECONDS;
        self.ok(n, req());
    }

    fn block(&self, n: usize, name: &str) -> Block {
        let d = self.pcs[n].daemon.borrow();
        let mut blocks = d.p.blocks.iter();
        let found = blocks.find(|b| b.config.name == name);
        found
            .unwrap_or_else(|| panic!("PC {n} has no {name}"))
            .clone()
    }

    #[track_caller]
    fn edit(&mut self, n: usize, name: &str, change: impl FnOnce(&mut BlockConfig)) {
        let b = self.block(n, name);
        let mut config = BlockConfig::clone(&b.config);
        change(&mut config);
        self.ok(n, Request::update(b.id, config));
    }

    fn names(&self, n: usize) -> Vec<String> {
        let d = self.pcs[n].daemon.borrow();
        let mut names: Vec<_> = d.p.blocks.iter().map(|b| b.config.name.clone()).collect();
        names.sort();
        names
    }

    fn is_on(&self, n: usize, name: &str) -> bool {
        self.block(n, name).in_window(self.now)
    }

    /// Starts the program that syncs again, e.g. after a restart.
    fn restart(&mut self, n: usize) {
        let pc = &mut self.pcs[n];
        pc.engine = None;
        pc.engine = Engine::open(&pc.memory).unwrap();
    }
}

/// Numbers that look random and are the same each time.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
}

fn block(name: &str, websites: &[&str]) -> BlockConfig {
    let websites: Vec<String> = websites.iter().map(|site| site.to_string()).collect();
    make!(BlockConfig, name: name, websites: websites, lock: LockKind::None)
}

/// A service with these blocks.
fn with(blocks: impl IntoIterator<Item = BlockConfig>) -> Daemon {
    let mut d = Daemon::fresh();
    for config in blocks {
        d.ok(Request::create(config), T);
    }
    d
}

fn sites_of(b: &Block) -> &[String] {
    &b.config.websites
}

#[test]
fn a_second_computer_gets_everything() {
    let mut first = with([
        block("Social", &["reddit.com"]),
        block("News", &["cnn.com"]),
    ]);
    let list = make!(CustomList, name: "Feeds", websites: ["lobste.rs"]);
    let list = first.id(Request::create_list(list), T);
    let settings = make!(Settings, streak_goal_minutes: 45u32, block_message: "Go on");
    first.ok(Request::set_settings(settings), T);
    first.ok(
        Request::create(make!(BlockConfig, name: "Feeds", lists: [list])),
        T,
    );

    let mut room = Room::new([first, Daemon::fresh()]);
    room.agree();
    assert_eq!(room.names(1), ["Feeds", "News", "Social"]);
    let d = room.pcs[1].daemon.borrow();
    assert_eq!(d.p.settings.streak_goal_minutes, 45);
    assert_eq!(d.p.settings.block_message, "Go on");
    assert_eq!(d.p.custom_lists[0].websites, ["lobste.rs"]);
}

/// Both had blocks before. Those with the same name become one, and nothing that one
/// of them blocked gets lost.
#[test]
fn blocks_with_the_same_name_become_one() {
    let list = |site: &str| make!(CustomList, name: "Feeds", websites: [site]);
    let mut first = with([
        block("Social", &["reddit.com"]),
        block("Only here", &["a.com"]),
    ]);
    let mut second = with([block("social", &["x.com"]), block("Only there", &["b.com"])]);
    for (d, site) in [(&mut first, "lobste.rs"), (&mut second, "slashdot.org")] {
        let id = d.id(Request::create_list(list(site)), T);
        d.ok(
            Request::create(make!(BlockConfig, name: "Feeds", lists: [id])),
            T,
        );
    }
    let mut room = Room::new([first, second]);
    room.agree();
    let names = ["Feeds", "Only here", "Only there", "Social"];
    assert_eq!(room.names(0), names);
    assert_eq!(room.names(1), names);
    assert_eq!(sites_of(&room.block(0, "Social")).len(), 2);
    assert_eq!(
        room.pcs[0].daemon.borrow().p.custom_lists[0].websites.len(),
        2
    );

    // The one with another ID on each of them stays one.
    room.edit(1, "Social", |c| c.websites = vec!["youtube.com".into()]);
    room.agree();
    assert_eq!(sites_of(&room.block(0, "Social")), ["youtube.com"]);
    let id = room.block(1, "Social").id;
    assert_ne!(id, room.block(0, "Social").id);
    room.ok(1, Request::delete(id));
    room.agree();
    assert_eq!(room.names(0), ["Feeds", "Only here", "Only there"]);
}

/// What an allow-only block allows can't be put together with what another one blocks.
#[test]
fn blocks_that_dont_fit_stay_apart() {
    let allow = make!(
        BlockConfig, ..block("Work", &["docs.rs"]), website_mode: WebsiteMode::Allow,
    );
    let mut room = Room::new([with([block("Work", &["x.com"])]), with([allow])]);
    room.agree();
    assert_eq!(room.names(0), ["Work", "Work"]);
}

#[test]
fn changes_at_the_same_time_are_both_kept() {
    let mut room = Room::new([
        with([block("Social", &["a.com", "b.com"])]),
        Daemon::fresh(),
    ]);
    room.agree();
    room.edit(0, "Social", |c| c.websites.push("c.com".into()));
    room.edit(1, "Social", |c| {
        c.websites.retain(|site| site != "a.com");
        c.websites.push("d.com".into());
        c.color = "red".into();
    });
    room.edit(1, "Social", |c| c.websites.push("e.com".into()));
    room.agree();
    let b = room.block(0, "Social");
    let mut websites = sites_of(&b).to_vec();
    websites.sort();
    assert_eq!(websites, ["b.com", "c.com", "d.com", "e.com"]);
    assert_eq!(b.config.color, "red");
}

/// A computer that was off for weeks hears about everything, and what the user did there
/// in the meantime counts as well.
#[test]
fn a_computer_catches_up() {
    let mut room = Room::new([
        with([block("A", &["a.com"]), block("B", &["b.com"])]),
        Daemon::fresh(),
    ]);
    room.agree();
    let id = room.block(0, "A").id;
    room.ok(0, Request::delete(id));
    room.ok(0, Request::create(block("C", &["c.com"])));
    room.sync(0);
    room.edit(1, "B", |c| c.name = "Better".into());
    room.now += 30.0 * DAY;
    room.restart(1);
    room.agree();
    assert_eq!(room.names(0), ["Better", "C"]);
}

/// Does something on a computer that a user could do there, if the service lets them.
fn do_something(room: &mut Room, dice: &mut Dice, has_sessions: bool) {
    let n = dice.below(3);
    let site = format!("{}.com", dice.below(20));
    let (blocks, lists, settings) = {
        let d = room.pcs[n].daemon.borrow();
        let settings = d.p.settings.clone();
        (d.p.blocks.clone(), d.p.custom_lists.clone(), settings)
    };
    let what = dice.below(if has_sessions { 14 } else { 10 });
    let mut change = |change: &dyn Fn(&mut BlockConfig)| {
        let b = &blocks[dice.below(blocks.len())];
        let mut config = BlockConfig::clone(&b.config);
        change(&mut config);
        Request::update(&b.id, config)
    };
    let request = match what {
        0 | 1 if blocks.len() < 5 => Request::create(block(&format!("New {site}"), &[&site])),
        2..5 if !blocks.is_empty() => change(&|c| {
            if c.websites.contains(&site) {
                c.websites.retain(|s| *s != site);
            } else {
                c.websites.push(site.clone());
            }
        }),
        5 if !blocks.is_empty() => {
            change(&|c| c.lists = lists.iter().map(|list| list.id.clone()).collect())
        }
        6 => Request::create_list(make!(CustomList, name: &site[..], websites: [&site[..]])),
        7 if !lists.is_empty() => Request::DeleteCustomList {
            id: lists[dice.below(lists.len())].id.clone(),
        },
        8 => {
            let goal = 1 + dice.below(100) as u32;
            Request::set_settings(make!(Settings, ..settings, streak_goal_minutes: goal))
        }
        9 if !blocks.is_empty() => Request::delete(&blocks[dice.below(blocks.len())].id),
        10 if !blocks.is_empty() => change(&|c| c.lock = LockKind::Random),
        11 | 12 if !blocks.is_empty() => {
            let minutes = 1 + dice.below(30) as u32;
            Request::start(&blocks[dice.below(blocks.len())].id, minutes)
        }
        13 if !blocks.is_empty() => Request::stop(&blocks[dice.below(blocks.len())].id),
        _ => {
            room.restart(n);
            return;
        }
    };
    let answer = room.pcs[n].daemon.borrow_mut().handle(request, room.now);
    assert!(answer.ok || has_sessions, "{:?}", answer.error);
}

/// Computers must not undo each other's changes forever.
#[test]
fn three_computers_agree_after_a_mess() {
    for seed in 1..=8 {
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15 ^ seed);
        let has_sessions = seed % 2 == 0;
        let mut room = Room::new([with([]), Daemon::fresh(), Daemon::fresh()]);
        for _ in 0..40 {
            do_something(&mut room, &mut dice, has_sessions);
            if dice.below(3) == 0 {
                room.sync(dice.below(3));
            }
            if has_sessions {
                room.now += dice.below(60) as f64;
            }
        }
        // All of the sessions are over then.
        room.now += 7200.0;
        room.agree();
    }
}

/// Nobody gets around a lock with another computer.
#[test]
fn a_locked_block_only_gets_stricter() {
    let mut room = Room::new([
        with([block("Social", &["a.com", "b.com"])]),
        Daemon::fresh(),
    ]);
    room.edit(0, "Social", |c| c.lock = LockKind::Random);
    room.agree();
    let id = room.block(1, "Social").id;
    // Only the second one has it on.
    room.pcs[1].engine.as_mut().unwrap().share_sessions(false);
    room.ok(1, Request::start(&id, 60));

    room.edit(0, "Social", |c| c.websites.push("c.com".into()));
    room.settle();
    assert_eq!(sites_of(&room.block(1, "Social")).len(), 3);

    room.edit(0, "Social", |c| c.websites.retain(|site| site != "a.com"));
    let reports = room.settle();
    assert_eq!(reports[1].waiting.len(), 1);
    assert!(
        reports[1].waiting[0]
            .text
            .starts_with("“Social” changed on another computer")
    );
    assert!(!reports[1].waiting[0].is_impossible);
    assert_eq!(sites_of(&room.block(1, "Social")).len(), 3);

    room.ok(0, Request::delete(id));
    let reports = room.settle();
    assert!(
        reports[1].waiting[0]
            .text
            .starts_with("“Social” was deleted on another")
    );
    assert_eq!(room.names(1), ["Social"]);

    // Once the lock is over, it catches up.
    room.now += 3600.0;
    room.agree();
    assert_eq!(room.names(1), [""; 0]);
}

/// What's changed here while something from another computer waits isn't lost either.
#[test]
fn edits_of_a_locked_block_join_what_waits() {
    let mut room = Room::new([
        with([block("Social", &["a.com", "b.com"])]),
        Daemon::fresh(),
    ]);
    room.edit(0, "Social", |c| c.lock = LockKind::Random);
    room.agree();
    room.pcs[1].engine.as_mut().unwrap().share_sessions(false);
    room.ok(1, Request::start(room.block(1, "Social").id, 60));
    room.edit(0, "Social", |c| c.websites.retain(|site| site != "a.com"));
    room.settle();
    room.edit(1, "Social", |c| c.websites.push("c.com".into()));
    room.settle();
    assert_eq!(sites_of(&room.block(0, "Social")), ["b.com", "c.com"]);
    assert_eq!(
        sites_of(&room.block(1, "Social")),
        ["a.com", "b.com", "c.com"]
    );
    room.now += 3600.0;
    room.agree();
    assert_eq!(sites_of(&room.block(1, "Social")), ["b.com", "c.com"]);
}

/// A block without a lock that is on makes people wait before they weaken it, on each
/// computer.
#[test]
fn weakening_a_block_that_is_on_takes_the_wait() {
    let mut room = Room::new([
        with([block("Social", &["a.com", "b.com"])]),
        Daemon::fresh(),
    ]);
    room.ok(0, Request::start(room.block(0, "Social").id, 60));
    room.agree();
    let weaker = BlockConfig::clone(&room.block(0, "Social").config);
    let weaker = make!(BlockConfig, ..weaker, websites: ["b.com"]);
    let id = room.block(0, "Social").id;
    room.after_wait(0, || Request::update(&id, weaker.clone()));
    let reports = room.settle();
    assert_eq!(reports[1].waiting, []);
    assert_eq!(sites_of(&room.block(1, "Social")).len(), 2);
    room.now += EXIT_COOLDOWN_SECONDS;
    room.agree();
    assert_eq!(sites_of(&room.block(1, "Social")), ["b.com"]);
}

#[test]
fn a_session_runs_on_all_computers() {
    let config = make!(BlockConfig, ..block("Social", &["a.com"]), lock: LockKind::Random);
    let mut room = Room::new([with([config]), Daemon::fresh()]);
    let pomodoro = make!(PomodoroOverride, break_every: 25u32, break_length: 5u32);
    let id = room.block(0, "Social").id;
    let start = Request::StartBlock {
        id: id.clone(),
        minutes: 60,
        pomodoro: Some(pomodoro),
        coach: None,
    };
    room.ok(0, start);
    let started = room.now;
    room.now += 60.0;
    room.agree();
    let b = room.block(1, "Social");
    assert_eq!((b.rt.session_start, b.rt.cycle_start), (started, started));
    assert_eq!(b.rt.session_until, started + 3600.0);
    assert_eq!(b.rt.pomodoro_override, Some(pomodoro));
    assert!(b.session_locked(room.now, "boot-1"));
    let status = room.pcs[1].daemon.borrow().status(started + 26.0 * 60.0);
    assert!(status.blocks[0].pomodoro.unwrap().0, "no break");

    // Longer everywhere.
    room.ok(1, Request::start(&id, 90));
    room.agree();
    let until = |room: &Room, n| room.block(n, "Social").rt.session_until;
    assert_eq!(until(&room, 0), until(&room, 1));
    assert!(until(&room, 0) > started + 5000.0);

    // Unlocked on one of them only: the other one goes on.
    let now = room.now;
    room.now = room.pcs[0].daemon.borrow_mut().type_text(InSession, now);
    room.ok(0, Request::stop(&id));
    let reports = room.settle();
    assert!(!room.is_on(0, "Social") && room.is_on(1, "Social"));
    assert!(
        reports[1].waiting[0]
            .text
            .contains("was stopped on another computer")
    );
    let now = room.now;
    room.now = 20.0 + room.pcs[1].daemon.borrow_mut().type_text(InSession, now);
    room.agree();
    assert!(!room.is_on(1, "Social"));

    // It ends by itself: nothing to tell the others.
    room.ok(1, Request::start(&id, 5));
    room.agree();
    assert!(room.is_on(0, "Social"));
    room.now += 301.0;
    room.agree();
    assert!(!room.is_on(0, "Social") && !room.is_on(1, "Social"));
}

/// Stopping a block without a lock takes half a minute on each of the computers.
#[test]
fn stopping_a_session_stops_it_everywhere() {
    let mut room = Room::new([with([block("Social", &["a.com"])]), Daemon::fresh()]);
    let id = room.block(0, "Social").id;
    room.ok(0, Request::start(&id, 60));
    room.agree();
    assert!(room.is_on(1, "Social"));
    room.after_wait(1, || Request::stop(&id));
    room.settle();
    assert!(room.is_on(0, "Social"));
    room.now += EXIT_COOLDOWN_SECONDS;
    room.agree();
    assert!(!room.is_on(0, "Social"));
}

/// The others hear about a strict session once it can't be undone any more.
#[test]
fn a_strict_session_can_be_undone_first() {
    let config = make!(BlockConfig, ..block("Deep", &["a.com"]), lock: LockKind::Strict);
    let mut room = Room::new([with([config]), Daemon::fresh()]);
    let id = room.block(0, "Deep").id;
    room.ok(0, Request::start(&id, 60));
    room.settle();
    assert!(!room.is_on(1, "Deep"));
    room.ok(0, Request::stop(&id));
    room.ok(0, Request::start(&id, 60));
    room.now += STRICT_UNDO_GRACE;
    room.agree();
    let b = room.block(1, "Deep");
    assert!(b.session_locked(room.now, "boot-1") && !b.in_undo_grace(room.now));
}

#[test]
fn a_paused_schedule_is_paused_everywhere() {
    let mut room = Room::new([with([]), Daemon::fresh()]);
    let schedule = [[0, WEEK_MINUTES]];
    room.ok(
        0,
        Request::create(make!(
            BlockConfig, ..block("Work", &["a.com"]), schedule: schedule, schedule_enabled: true,
        )),
    );
    room.agree();
    let id = room.block(0, "Work").id;
    assert!(room.is_on(1, "Work"));
    room.after_wait(0, || Request::stop(&id));
    room.settle();
    room.now += EXIT_COOLDOWN_SECONDS;
    room.agree();
    assert!(!room.is_on(0, "Work") && !room.is_on(1, "Work"));
    room.ok(1, Request::ResumeSchedule { id: id.clone() });
    room.agree();
    assert!(room.is_on(0, "Work") && room.is_on(1, "Work"));
}

#[test]
fn sessions_can_stay_on_one_computer() {
    let mut room = Room::new([with([block("Social", &["a.com"])]), Daemon::fresh()]);
    let id = room.block(0, "Social").id;
    room.pcs[1].engine.as_mut().unwrap().share_sessions(false);
    room.ok(0, Request::start(&id, 60));
    room.agree();
    assert!(!room.is_on(1, "Social"));
    room.pcs[1].engine.as_mut().unwrap().share_sessions(true);
    room.agree();
    assert!(room.is_on(1, "Social"));
}

#[test]
fn a_password_is_the_same_everywhere() {
    let (password, wrong) = test_password();
    let config = make!(BlockConfig, ..block("Social", &["a.com"]), lock: LockKind::Password);
    let (first, id) = daemon_with(config, Some(&password));
    let mut room = Room::new([first, Daemon::fresh()]);
    room.ok(0, Request::start(&id, 60));
    room.agree();
    assert!(room.is_on(1, "Social"));
    let unlock = |text: &str| Request::unlock(&id, text, InSession);
    let now = room.now;
    room.pcs[1]
        .daemon
        .borrow_mut()
        .refuse(unlock(&wrong), now, ());
    room.ok(1, unlock(&password));
    room.ok(1, Request::stop(&id));

    // Another password.
    room.now += 3700.0;
    room.settle();
    let config = BlockConfig::clone(&room.block(1, "Social").config);
    room.ok(
        1,
        Request::UpdateBlock {
            id: id.clone(),
            config,
            password: Some(wrong.clone()),
        },
    );
    room.agree();
    room.ok(0, Request::start(&id, 60));
    room.ok(0, unlock(&wrong));
}

/// A service that lost its state gets it back from the others, instead of telling them
/// to delete everything.
#[test]
fn a_service_that_starts_over_gets_everything_back() {
    let mut room = Room::new([with([block("Social", &["a.com"])]), Daemon::fresh()]);
    room.agree();
    room.pcs[0].daemon.replace(Daemon::fresh());
    room.agree();
    assert_eq!(room.names(0), ["Social"]);
    // Restarting isn't starting over.
    let again = room.pcs[1].daemon.borrow().restarted("boot-2");
    room.pcs[1].daemon.replace(again);
    let id = room.block(1, "Social").id;
    room.ok(1, Request::delete(id));
    room.agree();
    assert_eq!(room.names(0), [""; 0]);
}

/// Someone copied the disk of a computer, or started a virtual machine twice.
#[test]
fn a_copied_computer_becomes_another_one() {
    let mut room = Room::new([with([block("Social", &["a.com"])]), Daemon::fresh()]);
    room.agree();
    let copy = room.dir.join("pc2/sync.json");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::copy(&room.pcs[1].memory, &copy).unwrap();
    let daemon = room.pcs[1].daemon.borrow().restarted("boot-2");
    room.pcs.push(Pc {
        daemon: RefCell::new(daemon),
        now: Cell::new(room.now),
        engine: Engine::open(&copy).unwrap(),
        memory: copy,
    });
    room.edit(1, "Social", |c| c.websites.push("b.com".into()));
    room.edit(2, "Social", |c| c.websites.push("c.com".into()));
    room.agree();
    assert_eq!(sites_of(&room.block(0, "Social")).len(), 3);
}

/// The other system has other programs. Each computer keeps the rules it can't use
/// for the others.
#[test]
fn rules_for_another_system_stay_with_it() {
    let mut second = Daemon::fresh();
    second.caps.window_titles = false;
    let config = make!(
        BlockConfig, ..block("Games", &["a.com"]), apps: ["steam"], window_titles: ["*Tetris*"],
    );
    let mut room = Room::new([with([config]), second]);
    assert_eq!(room.block(1, "Games").config.window_titles, [""; 0]);
    room.edit(1, "Games", |c| c.apps.push("minetest".into()));
    room.settle();
    let b = room.block(0, "Games");
    assert_eq!(b.config.apps, ["steam", "minetest"]);
    assert_eq!(b.config.window_titles, ["*Tetris*"]);
    let reports = room.settle();
    assert_eq!(reports[1].waiting, []);
}

/// A block that allows only programs of another system would close everything here.
#[test]
fn allowed_programs_of_another_system_dont_come() {
    let other = if cfg!(target_os = "linux") {
        r"C:\Program Files\Editor\editor.exe"
    } else {
        "/usr/bin/editor"
    };
    let config = make!(
        BlockConfig, name: "Write", app_mode: AppMode::Allow, apps: [other],
    );
    let mut d = Daemon::fresh();
    let change = |config| SyncChange::PutBlock {
        id: "write".into(),
        block: Box::new(SharedBlock {
            config,
            ..Default::default()
        }),
    };
    let put = |config| Request::SyncApply {
        change: change(config),
    };
    d.refuse(
        put(config.clone()),
        T,
        (Unsupported, "None of its allowed apps"),
    );
    let here = if cfg!(target_os = "linux") {
        "/usr/bin/editor"
    } else {
        r"C:\Program Files\Editor\editor.exe"
    };
    d.ok(put(make!(BlockConfig, ..config, apps: [other, here])), T);
    assert_eq!(d.p.blocks[0].id, "write");
    assert_eq!(d.cfg().apps, [here]);
}

/// The one who sends changes doesn't have to be the program of ours.
#[test]
fn nonsense_is_refused() {
    let mut d = one(sites());
    let put = |id: &str, password_hash: &str| {
        let config = with_lock(sites(), LockKind::Password);
        let password_hash = password_hash.into();
        SyncChange::PutBlock {
            id: id.into(),
            block: Box::new(SharedBlock {
                config,
                password_hash,
            }),
        }
    };
    let session = |start, until| SyncChange::Session {
        id: ID.into(),
        session: Some(SharedSession {
            start,
            until,
            pomodoro: None,
        }),
    };
    let pause = |until| SyncChange::PauseSchedule {
        id: ID.into(),
        until,
    };
    let list = |id: &str| SyncChange::PutList {
        list: make!(CustomList, id: id, name: "List"),
    };
    let nowhere = SyncChange::Session {
        id: "nowhere".into(),
        session: None,
    };
    for change in [
        put("../x", ""),
        put("new", ""),
        put("new", "pbkdf2$aa$bb"),
        put("new", "pbkdf2$€€$bb"),
        session(T, T + 40.0 * DAY),
        session(T, f64::MAX),
        pause(T + 400.0 * DAY),
        list("news"),
        nowhere,
    ] {
        d.refuse(Request::SyncApply { change }, T, ());
    }
    // Long ago is now at the latest, and what's over does nothing.
    for change in [session(T - 60.0, T - 1.0), session(-5.0, T + 60.0)] {
        d.ok(Request::SyncApply { change }, T);
    }
    assert_eq!(
        (d.rt().session_start, d.rt().session_until),
        (0.0, T + 60.0)
    );
}

#[test]
fn a_wrong_code_or_folder_is_noticed() {
    let mut room = Room::new([with([block("Social", &["a.com"])])]);
    let folder = Folder::new(room.folder());
    let code = room.code.clone();
    let look = |code: Option<&SyncCode>| look_into(&folder, code).unwrap();
    assert!(matches!(look(Some(&code)), Found::Computers(found) if found[0].name.len() > 1));
    assert_eq!(look(None), Found::OtherCode);
    assert_eq!(look(Some(&SyncCode::random())), Found::OtherCode);

    // With another code, nothing happens.
    room.code = SyncCode::random();
    room.add(with([block("Mine", &["b.com"])]));
    let report = room.settle().pop().unwrap();
    assert!(report.is_joining);
    assert_eq!(report.problem, Some(Problem::OtherCode));
    assert_eq!(room.names(0), ["Social"]);
    assert_eq!(std::fs::read_dir(room.folder()).unwrap().count(), 3);

    // The folder is gone, e.g. as a drive isn't connected. It isn't made again, and
    // what changes in the meantime comes later.
    let away = room.dir.join("away");
    std::fs::rename(room.folder(), &away).unwrap();
    let Some(Problem::Place(problem)) = room.sync(0).problem else {
        panic!("no problem");
    };
    assert!(problem.contains("isn't there"), "{problem}");
    assert!(!room.folder().exists());
    room.edit(0, "Social", |c| c.websites.push("c.com".into()));
    room.sync(0);
    std::fs::rename(&away, room.folder()).unwrap();
    assert_eq!(room.sync(0).problem, None);
    room.pcs.pop();
    room.code = code;
    room.add(Daemon::fresh());
    room.agree();
    assert_eq!(sites_of(&room.block(1, "Social")).len(), 2);
}

/// Turning it off leaves the blocks alone, and takes the file away.
#[test]
fn it_can_be_turned_off() {
    let mut room = Room::new([with([block("Social", &["a.com"])]), Daemon::fresh()]);
    room.agree();
    let pc = room.pcs.pop().unwrap();
    assert!(Engine::open(&pc.memory).is_err(), "two at once");
    pc.engine.unwrap().stop().unwrap();
    assert!(!Path::exists(&pc.memory));
    assert!(Engine::open(&pc.memory).unwrap().is_none());
    assert_eq!(pc.daemon.borrow().p.blocks.len(), 1);
    let report = room.settle().pop().unwrap();
    assert_eq!((report.others, report.problem), (vec![], None));
    assert_eq!(room.names(0), ["Social"]);
}

/// The computers count for themselves, also while the same session is on.
#[test]
fn the_statistics_of_a_block_are_put_together() {
    // It has another ID on each of them.
    let social = || with([block("Social", &["reddit.com"])]);
    let mut room = Room::new([social(), social()]);
    let ids = [0, 1].map(|n| room.block(n, "Social").id);
    assert_ne!(ids[0], ids[1]);
    room.ok(0, Request::start(&ids[0], 60));
    room.settle();
    assert!(room.is_on(1, "Social"));
    // First at one computer, then at the other one, and a minute at both.
    let start = (room.now / 60.0).ceil() * 60.0;
    for (n, minutes) in [(0, 0..5), (1, 4..10)] {
        let d = &mut *room.pcs[n].daemon.borrow_mut();
        for second in minutes.start * 60..minutes.end * 60 {
            d.tick(start + f64::from(second), 1.0, 1.0);
        }
    }
    room.now = start + 1000.0;
    room.settle();
    let today = today_key(T);
    for (n, id) in ids.iter().enumerate() {
        let engine = room.pcs[n].engine.as_ref().unwrap();
        let histories = engine.histories();
        let here = room.pcs[n].history().unwrap();
        let both = combine(&[&here.days, &histories[0].history.days]);
        assert_eq!(both[&today].focus_seconds, 600.0, "PC {n}");
        assert_eq!(both[&today].blocks[id].focus_seconds, 600.0, "PC {n}");
        let sessions = join_sessions("This one", here.sessions, &**histories);
        let [session] = &sessions[..] else {
            panic!("{sessions:?}");
        };
        assert_eq!(session.session.block_id, *id);
        assert_eq!(session.session.focus_seconds, 660.0);
        assert_eq!(session.computers.len(), 2);
        assert!(session.is_here);
    }
}

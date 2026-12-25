use super::*;
use deepwork_core::make;
use deepwork_core::model::{
    BlockConfig, DAY, LockKind, MAX_WEBSITES, fixed_zone, minute_of_week, pin_zone,
};
use deepwork_core::protocol::Request;
use deepwork_core::testing::{TempDir, rows, temp_dir};

const NOW: f64 = 1_800_000_000.0;
const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data");

/// A folder with the state of a service.
struct Test {
    dir: TempDir,
    daemon: Arc<RwLock<Daemon>>,
    writer: Writer,
}

impl Test {
    fn new(d: Daemon) -> Self {
        let (dir, daemon) = (temp_dir(), Arc::new(RwLock::new(d)));
        // Not the folder itself: some tests need one that isn't there.
        let path = dir.join("lib/state.json");
        fs::create_dir(dir.join("lib")).unwrap();
        let writer = Writer {
            path,
            daemon: Arc::clone(&daemon),
            last_save: Instant::now(),
        };
        Self {
            dir,
            daemon,
            writer,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.writer.path.with_file_name(name)
    }

    fn saver(&self) -> Saver {
        Saver::new(self.writer.path.clone(), Arc::clone(&self.daemon))
    }

    fn load(&self) -> Persisted {
        load(&self.writer.path).unwrap().persisted
    }

    fn change(&self, change: impl FnOnce(&mut Daemon)) {
        change(&mut self.daemon.write().unwrap());
    }

    /// Whether settings, timers, statistics and history still have to be saved.
    fn dirty(&self) -> [bool; 4] {
        let d = self.daemon.read().unwrap();
        [
            d.config_dirty,
            d.runtime_dirty,
            d.stats_dirty,
            d.sessions_dirty,
        ]
    }

    fn freeze_until(&self, until: f64) {
        self.change(|d| (d.p.frozen_until, d.runtime_dirty) = (until, true));
    }
}

/// What the files are, by their names without `.json`: `5` has the number 5 in
/// all fields that are for that file.
fn contents(folder: &Path) -> String {
    let files = fs::read_dir(folder)
        .unwrap()
        .map(|file| file.unwrap().path());
    let mut files: Vec<_> = files
        .map(|path| {
            let name = path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .replace(".json", "");
            let text = fs::read_to_string(&path).unwrap_or("folder".into());
            let json = serde_json::from_str::<serde_json::Value>(&text);
            let number = json.map(|json| json["number"].to_string());
            format!("{name}={}", number.unwrap_or(text))
        })
        .collect();
    files.sort();
    files.join(" ")
}

#[test]
fn files_are_repaired_or_refused() {
    // Files, the settings and timers found, what happened, and new files.
    let table = "
        | 0 0 | |
        state=5 | 5 5 | | state.bak=5
        state.bak=5 | 5 5 | restored | state=5
        state=broken state.bak=5 | 5 5 | restored, kept state | state.corrupt=broken
        state.bak=broken | 0 0 | reset |
        state=broken | 0 0 | reset, kept state | state.corrupt=broken
        state=broken state.bak=broken | 0 0 | reset, kept state | state.corrupt=broken
        # The files of today; what's missing is taken from the old one.
        config=1 runtime=2 | 1 2 | | config.bak=1 runtime.bak=2
        config=1 state=5 | 1 5 | | config.bak=1 state.bak=5
        runtime=2 state=5 | 5 2 | | runtime.bak=2 state.bak=5
        config=1 runtime=2 state=5 | 1 2 | | config.bak=1 runtime.bak=2
        config=broken config.bak=1 runtime=2 | 1 2 | restored, kept config | config.corrupt=broken runtime.bak=2
        config.bak=1 runtime=2 | 1 2 | restored | config=1 runtime.bak=2
        config=1 runtime=broken runtime.bak=2 | 1 2 | restored, kept runtime | config.bak=1 runtime.corrupt=broken
        config=1 runtime.bak=2 | 1 2 | restored | config.bak=1 runtime=2
        config=1 runtime.bak=broken | 1 0 | reset | config.bak=1
        config.bak=1 runtime=broken | 1 0 | reset, kept runtime | config=1 runtime.corrupt=broken
        config=1 runtime=2 sessions=broken | 1 2 | reset, kept sessions | config.bak=1 runtime.bak=2 sessions.corrupt=broken
        # Nothing is changed if it's from a newer release or can't be read.
        state=new state.bak=5 | newer version | |
        state=broken state.bak=new | newer version | | state.corrupt=broken
        config=new config.bak=1 runtime=2 | newer version | |
        config=1 config.bak=1 runtime=new runtime.bak=2 | newer version | |
        state=folder | cannot read | |
        state=broken state.bak=folder | state.json.bak | | state.corrupt=broken
    ";
    for [files, expected, happened, new] in rows(table) {
        let dir = temp_dir();
        for file in files.split_whitespace() {
            let (name, content) = file.split_once('=').unwrap();
            let (stem, end) = name
                .split_once('.')
                .map_or((name, "".into()), |(stem, end)| (stem, format!(".{end}")));
            let path = dir.join(format!("{stem}.json{end}"));
            if content == "folder" {
                fs::create_dir(path).unwrap();
                continue;
            }
            let json = match content {
                "broken" => "broken".into(),
                "new" => format!(r#"{{"format": {}, "number": "new"}}"#, STATE_FORMAT + 1),
                n => format!(r#"{{"number": {n}, "next_lock_order": {n}, "frozen_until": {n}}}"#),
            };
            fs::write(path, json).unwrap();
        }
        let before = contents(&dir);
        let path = dir.join("state.json");
        let found = |p: &Persisted| format!("{} {}", p.next_lock_order, p.frozen_until);

        // To find out what's locked, nothing is written or taken for empty.
        match load_for_cleanup(&path) {
            Ok(p) => assert!(
                found(&p) == expected
                    && (!happened.contains("reset") || files.contains("sessions")),
                "{files}"
            ),
            Err(e) => assert!(
                happened.contains("reset") || e.contains(expected),
                "{files}: {e}"
            ),
        }
        assert_eq!(contents(&dir), before);

        match load(&path) {
            Ok(loaded) => {
                assert_eq!(found(&loaded.persisted), expected, "{files}");
                let notice = loaded.recovery.map(|notice| {
                    let outcome = match notice.outcome {
                        StateRecoveryOutcome::ResetToEmpty => "reset",
                        _ => "restored",
                    };
                    let kept = notice.corrupt_path.map(|path| {
                        let path = Path::new(&path);
                        assert!(path.exists());
                        let name = path.file_name().unwrap().to_str().unwrap();
                        format!(", kept {}", name.strip_suffix(".json.corrupt").unwrap())
                    });
                    outcome.to_string() + &kept.unwrap_or_default()
                });
                assert_eq!(notice.unwrap_or_default(), happened, "{files}");
            }
            Err(e) => assert!(e.contains(expected), "{files}: {e}"),
        }
        let mut after: Vec<_> = before
            .split_whitespace()
            .chain(new.split_whitespace())
            .collect();
        after.sort_unstable();
        assert_eq!(contents(&dir), after.join(" "));
    }
}

#[test]
fn the_notice_is_in_plain_words() {
    let table = "
        config | broken | Saved blocks and settings could not be read and there is no usable backup, so DeepWork started without saved blocks.
        runtime | broken | Saved session state could not be read and there is no usable backup, so DeepWork reset active timers and statistics.
        sessions | broken | Saved session history could not be read and there is no usable backup, so DeepWork reset session history.
        state | {} | Saved state could not be read, so DeepWork restored the previous backup.
    ";
    for [name, copy, expected] in rows(table) {
        let dir = temp_dir();
        fs::write(dir.join(format!("{name}.json")), "broken").unwrap();
        fs::write(dir.join(format!("{name}.json.bak")), copy).unwrap();
        let notice = load(&dir.join("state.json")).unwrap().recovery.unwrap();
        assert_eq!(notice.reason, expected);
    }
}

/// State files written by every release so far still load. Add the file of each
/// new format here.
#[test]
fn loads_state_from_earlier_releases() {
    let test = Test::new(Daemon::fresh());
    fs::copy(Path::new(DATA).join("state-0.1.0.json"), &test.writer.path).unwrap();
    let loaded = load(&test.writer.path).unwrap();
    assert!(loaded.recovery.is_none());
    let old = loaded.persisted;
    assert_eq!(old.blocks.len(), 2);
    let social = old
        .blocks
        .iter()
        .find(|b| b.config.name == "Social")
        .unwrap();
    assert!(social.config.lock == LockKind::Strict && social.config.lists == ["social"]);
    assert!(social.rt.session_until > 0.0 && !old.stats.is_empty());

    // The first change of a timer writes just that file.
    test.change(|d| {
        *d = Daemon::booted("boot-1", old);
        d.ok(Request::Freeze { minutes: 5 }, NOW);
    });
    test.saver().save_sync().unwrap();
    assert!(test.file("runtime.json").exists() && !test.file("config.json").exists());
    let both = test.load();
    assert!(both.blocks.len() == 2 && both.frozen_until > NOW);
}

#[test]
fn timers_belong_to_the_blocks_that_exist() {
    let test = Test::new(Daemon::fresh());
    let config = r#"{"blocks": [{"id": "a"}, {"id": "b"}]}"#;
    fs::write(test.file("config.json"), config).unwrap();
    let timers = r#"{"blocks": {"a": {"session_until": 5}, "gone": {"session_until": 9}}}"#;
    fs::write(test.file("runtime.json"), timers).unwrap();
    let blocks = test.load().blocks;
    assert!(blocks.iter().map(|b| &b.id).eq(["a", "b"]));
    assert_eq!(blocks[0].rt.session_until, 5.0);
    assert_eq!(blocks[1].rt, BlockRuntime::default());
}

#[test]
fn what_cannot_be_saved_is_tried_again() {
    let mut test = Test::new(Daemon::fresh());
    let folder = test.dir.join("lib");
    fs::remove_dir(&folder).unwrap();
    let before = test.writer.last_save;
    test.freeze_until(5.0);
    assert!(test.writer.save(false).is_err());
    assert_eq!(
        (test.dirty(), test.writer.last_save),
        ([false, true, false, false], before)
    );
    let saver = test.saver();
    assert!(saver.save_sync().is_err() && test.dirty()[1]);
    // The newest state counts then.
    test.freeze_until(10.0);
    fs::create_dir(&folder).unwrap();
    saver.save_if_needed();
    saver.save_sync().unwrap();
    assert_eq!((test.dirty(), test.load().frozen_until), ([false; 4], 10.0));
    // So does the copy.
    test.freeze_until(77.0);
    saver.save_sync().unwrap();
    fs::write(test.file("runtime.json"), "broken").unwrap();
    assert_eq!(test.load().frozen_until, 77.0);

    // Statistics are saved at the end, too.
    test.change(|d| (d.p.frozen_until, d.stats_dirty) = (99.0, true));
    saver.save_sync().unwrap();
    assert!(test.dirty()[2]);
    saver.flush();
    assert_eq!((test.dirty(), test.load().frozen_until), ([false; 4], 99.0));
    assert!(saver.save_sync().is_err(), "it has ended");

    // Timers don't get ahead of the settings.
    let test = Test::new(Daemon::fresh());
    fs::create_dir(test.file("config.json")).unwrap();
    test.freeze_until(999.0);
    test.change(|d| d.config_dirty = true);
    assert!(test.saver().save_sync().is_err());
    assert_eq!(test.dirty(), [true, true, false, false]);
    assert!(!test.file("runtime.json").exists());
}

#[test]
fn statistics_are_saved_every_30_seconds() {
    let mut test = Test::new(Daemon::fresh());
    let long_ago = Instant::now() - Duration::from_secs(31);
    test.writer.last_save = long_ago;
    test.writer.save(false).unwrap();
    assert_eq!(
        (
            contents(&test.dir.join("lib")).as_str(),
            test.writer.last_save
        ),
        ("", long_ago)
    );

    test.change(|d| d.stats_dirty = true);
    test.writer.last_save = Instant::now();
    test.writer.save(false).unwrap();
    assert!(test.dirty()[2] && !test.file("runtime.json").exists());
    test.writer.last_save = long_ago;
    test.writer.save(false).unwrap();
    assert!(test.writer.last_save > long_ago && !test.dirty()[2]);
    assert!(test.file("runtime.json").exists() && !test.file("config.json").exists());
}

/// Timers change all the time, so they are kept apart from long lists of
/// websites and from the history.
#[test]
fn each_change_writes_only_its_file() {
    let mut test = Test::new(Daemon::fresh());
    let names = ["config.json", "runtime.json", "sessions.json"];
    let mut save = |change: &mut dyn FnMut(&mut Daemon), expected: [bool; 3]| {
        for name in names {
            let _ = fs::remove_file(test.file(name));
        }
        test.change(|d| {
            d.runtime_dirty = false;
            change(d);
        });
        test.writer.last_save = Instant::now() - Duration::from_secs(31);
        test.writer.save(false).unwrap();
        assert_eq!(names.map(|name| test.file(name).exists()), expected);
    };
    let (config, timers) = ([true, false, false], [false, true, false]);

    let sites = |n| {
        (0..n)
            .map(|i| format!("domain-{i:05}.example.com"))
            .collect::<Vec<_>>()
    };
    let block = make!(
        BlockConfig, websites: sites(MAX_WEBSITES), lock: LockKind::Strict, allowance_minutes: 10,
    );
    // The time zone is noted with the first request.
    save(&mut |d| _ = d.ok(Request::Ping, NOW), timers);
    let mut id = String::new();
    save(
        &mut |d| id = d.id(Request::create(block.clone()), NOW),
        config,
    );
    let less = make!(BlockConfig, ..block, websites: sites(MAX_WEBSITES - 1));
    save(
        &mut |d| _ = d.ok(Request::update(&id, less.clone()), NOW),
        config,
    );
    save(&mut |d| _ = d.ok(Request::start(&id, 30), NOW), timers);
    save(
        &mut |d| _ = d.ok(Request::take_break(&id, 2), NOW + 99.0),
        timers,
    );
    save(
        &mut |d| _ = d.ok(Request::end_break(&id), NOW + 100.0),
        timers,
    );
    save(
        &mut |d| _ = d.ok(Request::Freeze { minutes: 5 }, NOW + 101.0),
        timers,
    );
    // The order in which its websites were locked is a setting.
    save(&mut |d| _ = d.step(NOW + 102.0), [true, true, true]);
    save(&mut |d| _ = d.step(NOW + 103.0), timers);
    save(&mut |_| {}, [false; 3]);

    test.change(|d| {
        d.sessions = (0..1000)
            .map(|i| make!(SessionRecord, id: format!("{i}"), note: "Focused session note"))
            .collect();
        (d.config_dirty, d.runtime_dirty, d.sessions_dirty) = (true, true, true);
    });
    test.saver().flush();
    let size = |name| fs::metadata(test.file(name)).unwrap().len();
    assert!(size("config.json") > 1_000_000 && size("runtime.json") < 32 * 1024);
    let loaded = load(&test.writer.path).unwrap();
    assert_eq!(loaded.sessions, test.daemon.read().unwrap().sessions);
    let p = loaded.persisted;
    assert_eq!((p.blocks.len(), p.lock_order.len()), (1, MAX_WEBSITES - 1));
    assert!(p.frozen_until > NOW && !p.stats.is_empty());
}

/// A service that starts again finds out what happened to the clock and the time
/// zone meanwhile.
#[test]
fn clock_changes_between_two_starts_are_noticed() {
    let [utc, east] = [0, 5 * 3600].map(fixed_zone);
    let midnight = NOW - NOW % DAY;
    let start = |now: f64, config: BlockConfig| {
        pin_zone(utc.clone());
        let mut d = Daemon::booted("boot-1", Persisted::default());
        d.sync_clock_and_zone(now, 5000.0, utc.clone());
        let id = d.id(Request::create(config), now);
        (d, id)
    };
    // 65 seconds later, a strict block can't be undone anymore.
    let saved = |mut d: Daemon, now: f64| {
        d.sync_clock_and_zone(now, 5065.0, utc.clone());
        let blocks = d.step(now).domains.contains("reddit.com");
        assert!(blocks || d.p.blocks[0].on_break(now));
        let test = Test::new(d);
        test.saver().flush();
        test.load()
    };
    let strict = make!(BlockConfig, websites: ["reddit.com"], lock: LockKind::Strict);

    // Two hours and midnight are skipped within 5 seconds, to the east.
    let now = midnight + 23.5 * 3600.0;
    let (mut d, id) = start(
        now,
        make!(BlockConfig, ..strict.clone(), allowance_minutes: 10),
    );
    d.ok(Request::start(&id, 60), now);
    d.ok(Request::take_break(&id, 10), now);
    let p = saved(d, now + 65.0);
    assert_eq!(
        (p.last_wall, p.last_boot_id.as_deref()),
        (Some(now + 65.0), Some("boot-1"))
    );
    assert!(p.last_zone.is_some());
    assert_eq!(p.last_mono, crate::STEADY_IS_BOOT_TIME.then_some(5065.0));
    let again = now + 65.0 + 7205.0;
    let mut d = Daemon::booted("boot-1", p.clone());
    d.sync_clock_and_zone(again, 5070.0, east.clone());
    let block = &d.p.blocks[0];
    assert!(
        (block.rt.session_until - again - 3530.0).abs() < 1e-6 && block.locked(again, "boot-1")
    );
    assert_eq!(block.allowance_left(again), 0.0);
    // The computer may have been off for as long.
    let mut d = Daemon::booted("boot-2", p);
    d.sync_clock_and_zone(again, 10.0, east.clone());
    assert!(!d.p.blocks[0].session_active(again));

    // The clock goes back to before a planned block and freeze.
    let now = midnight + 12.0 * 3600.0;
    pin_zone(utc.clone());
    let minute = minute_of_week(now) as u32;
    let plan = vec![[minute - 30, minute + 60]];
    let (mut d, id) = start(
        now,
        make!(
            BlockConfig, ..strict, schedule: plan.clone(), schedule_enabled: true,
        ),
    );
    let settings = make!(Settings, freeze_schedule: plan, freeze_schedule_enabled: true);
    d.ok(Request::set_settings(settings), now);
    let mut d = Daemon::booted("boot-2", saved(d, now + 65.0));
    let back = now + 65.0 - 3.0 * 3600.0;
    d.sync_clock_and_zone(back, 10.0, utc.clone());
    let plan = d.step(back);
    assert!(plan.domains.contains("reddit.com") && plan.frozen);
    d.refuse(Request::stop(&id), back, ());
    let left = 3600.0 - 65.0;
    for until in [d.p.blocks[0].rt.session_until, d.p.frozen_until] {
        assert!((until - back - left).abs() < 2.0, "{until}");
    }
    let end = back + left + 60.0;
    let plan = d.tick(end, left + 60.0, left + 60.0);
    assert!(plan.domains.is_empty() && !plan.frozen);
    d.ok(Request::stop(id), end);
}

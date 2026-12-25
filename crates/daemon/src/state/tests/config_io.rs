use super::*;
use deepwork_core::model::{ExitCooldown, today_key_in};
use deepwork_core::protocol::{BlockDayStats, FREEZE_SESSION_BLOCK_ID, SessionRecord};

fn named(name: &str, websites: &[&str]) -> BlockConfig {
    let websites: Vec<_> = websites.iter().map(|site| site.to_string()).collect();
    make!(BlockConfig, name: name, websites: websites, lock: LockKind::None)
}

/// A backup with statistics for a day.
fn with_day(day: &str, stats: DayStats) -> ExportBundle {
    let stats = Some(BTreeMap::from([(day.into(), stats)]));
    make!(ExportBundle, format_version: EXPORT_FORMAT_VERSION, stats: stats)
}

fn counted<const N: usize>(counts: [(&str, u32); N]) -> BTreeMap<String, u32> {
    counts.map(|(name, n)| (name.into(), n)).into()
}

/// How many blocks an import added, changed and left as they were.
fn counts(report: &ImportReport) -> [usize; 3] {
    [
        report.blocks_added,
        report.blocks_updated,
        report.blocks_skipped,
    ]
}

impl Daemon {
    #[track_caller]
    fn import(&mut self, req: Request, now: f64) -> ImportReport {
        serde_json::from_value(self.ok(req, now)).unwrap()
    }

    /// Checks that an import is refused and changes nothing.
    #[track_caller]
    fn reject(&mut self, req: Request, now: f64, reason: impl Reason) {
        let state = |d: &Self| {
            let blocks = d.p.blocks.iter();
            let blocks =
                blocks.map(|b| (&b.id, &*b.config, &b.password_hash, &b.rt.exit_cooldowns));
            let blocks = blocks.collect::<Vec<_>>();
            let state = (
                blocks,
                &d.p.custom_lists,
                &d.p.settings,
                &d.p.stats,
                &d.sessions,
            );
            (serde_json::to_string(&state).unwrap(), d.config_version)
        };
        let before = state(self);
        self.refuse(req, now, reason);
        assert_eq!(state(self), before);
    }
}

#[test]
fn backups_hold_everything_but_passwords_and_the_state() {
    let (mut d, ..) = one_with_password(sites());
    d.ok(Request::start(ID, 30), T);
    let day =
        make!(DayStats, focus_seconds: 1200.0, blocked_apps: 3, apps: counted([("steam", 3)]));
    d.p.stats.insert("2026-01-01".into(), day);
    let export = |include_stats| {
        let wire = d.handle_read_to_wire(&Request::ExportConfig { include_stats }, T + 5.0);
        let text = String::from_utf8(wire.unwrap().to_vec()).unwrap();
        for secret in [
            "password_hash",
            "session_until",
            "lock_boot_id",
            &d.p.blocks[0].password_hash,
        ] {
            assert!(!text.contains(secret), "{text}");
        }
        serde_json::from_str::<Response<ExportBundle>>(&text)
            .unwrap()
            .data
    };
    let bundle = export(false);
    assert_eq!(bundle.format_version, EXPORT_FORMAT_VERSION);
    assert_eq!(bundle.blocks.len(), 1);
    assert!(bundle.blocks[0].had_password);
    assert_eq!(&bundle.blocks[0].config, d.cfg());
    assert!(bundle.stats.is_none());
    assert_eq!(export(true).stats.unwrap(), d.p.stats);
}

#[test]
fn a_backup_restores_blocks_settings_and_statistics() {
    let mut from = one(make!(
        BlockConfig, ..sites(), lists: ["social"], schedule: [[540, 1020]], schedule_enabled: true,
        lock: LockKind::Random,
    ));
    from.ok(
        from.set(|s| (s.block_doh, s.https_filter) = (true, true)),
        T,
    );
    from.p.stats = with_day("2026-02-10", make!(DayStats, focus_seconds: 3600.0))
        .stats
        .unwrap();
    let export = Request::ExportConfig {
        include_stats: true,
    };
    let wire = from.handle_read_to_wire(&export, T + 1.0).unwrap();
    let bundle = serde_json::from_slice::<Response<ExportBundle>>(&wire)
        .unwrap()
        .data;

    let mut d = Daemon::booted("boot-2", Default::default());
    let version = d.config_version;
    let report = d.import(replace(bundle), T + 2.0);
    assert_eq!(counts(&report), [1, 0, 0]);
    assert!(report.settings_applied && report.warnings.is_empty());
    assert_eq!(report.stats_days_merged, 1);
    assert!(d.config_version > version && d.config_dirty && d.runtime_dirty);
    assert_eq!(d.cfg(), from.cfg());
    assert_eq!(
        (&d.p.settings, &d.p.stats),
        (&from.p.settings, &from.p.stats)
    );
}

#[test]
fn merging_keeps_other_blocks_and_the_higher_counts() {
    let mut d = one(sites());
    d.ok(
        Request::create(named("Untouched", &["news.ycombinator.com"])),
        T,
    );
    let day = |focus, [apps, websites]: [u32; 2], app_counts, website_counts| {
        make!(
            DayStats, focus_seconds: focus, blocked_apps: apps, apps: app_counts,
            blocked_websites: websites, websites: website_counts,
        )
    };
    let had = day(
        1800.0,
        [5, 4],
        counted([("steam", 5)]),
        counted([("reddit.com", 4)]),
    );
    d.p.stats.insert("2026-03-01".into(), had);

    let apps = counted([("steam", 2), ("discord", 1)]);
    let websites = counted([("reddit.com", 2), ("x.com", 5)]);
    let new_day = day(600.0, [1, 0], counted([("discord", 1)]), counted([]));
    let mut bundle = d.backup(|c| c.websites.push("x.com".into()));
    bundle
        .blocks
        .push(unknown(named("Untouched", &["news.ycombinator.com"])));
    bundle
        .blocks
        .push(unknown(make!(BlockConfig, name: "Games", lists: ["games"])));
    bundle.stats = Some(BTreeMap::from([
        ("2026-03-01".into(), day(2400.0, [2, 7], apps, websites)),
        ("2026-03-02".into(), new_day.clone()),
    ]));
    let report = d.import(merge(bundle), T + 1.0);
    assert_eq!(counts(&report), [1, 1, 1]);
    assert_eq!(report.stats_days_merged, 2);
    assert_eq!(d.p.blocks.len(), 3);
    assert_eq!((&*d.p.blocks[0].id, d.cfg().websites.len()), (ID, 2));
    let apps = counted([("steam", 5), ("discord", 1)]);
    let websites = counted([("reddit.com", 4), ("x.com", 5)]);
    let expected = [
        ("2026-03-01", day(2400.0, [5, 7], apps, websites)),
        ("2026-03-02", new_day),
    ];
    assert_eq!(
        d.p.stats,
        expected.map(|(date, day)| (date.into(), day)).into()
    );
}

#[test]
fn an_import_cannot_weaken_what_is_locked() {
    let now = T + STRICT_UNDO_GRACE + 1.0;
    let both = named("Locked", &["reddit.com", "x.com"]);
    let mut d = one(make!(BlockConfig, ..both, lock: LockKind::Strict));
    d.ok(d.set(|s| (s.block_doh, s.https_filter) = (true, true)), T);
    d.ok(Request::start(ID, 30), T);
    d.reject(replace(d.backup_of([])), now, Locked);
    let mut weak = d.backup_of([]);
    (weak.settings.block_doh, weak.settings.https_filter) = (false, false);
    d.reject(merge(weak), now, Locked);
    d.reject(merge(d.backup(|c| c.websites.truncate(1))), now, Locked);
    d.ok(
        merge(d.backup(|c| c.websites.push("tiktok.com".into()))),
        now,
    );
    assert_eq!(d.cfg().websites.len(), 3);

    // Shortly before it starts, and while it runs without a lock.
    let mut d = one(weekly(LockKind::Strict));
    d.reject(
        merge(d.backup(|c| c.websites = vec!["x.com".into()])),
        START - 300.0,
        (Locked, "committed"),
    );
    let mut d = one(named("Active", &["reddit.com"]));
    d.ok(Request::start(ID, 30), T);
    d.reject(replace(d.backup_of([])), T + 1.0, Locked);

    // During a freeze blocks can't be changed at all.
    let mut d = one(sites());
    d.ok(Request::Freeze { minutes: 10 }, T);
    d.reject(replace(d.backup_of([])), T + 1.0, Locked);
    d.reject(
        merge(d.backup(|c| c.websites.push("x.com".into()))),
        T + 1.0,
        Locked,
    );
    let mut more = d.backup(|_| {});
    more.blocks
        .push(unknown(named("News", &["news.ycombinator.com"])));
    more.settings.https_filter = true;
    assert_eq!(counts(&d.import(merge(more), T + 1.0)), [1, 0, 1]);
    assert!(d.p.settings.https_filter);
    assert_eq!(d.p.blocks.len(), 2);
}

#[test]
fn an_import_cannot_change_block_pages_or_metering_of_what_is_locked() {
    let settings = make!(
        Settings, idle_timeout_minutes: 5, foreground_app_metering: false,
        block_message: "Keep going", block_quotes: ["Focus"], redirect_url: "https://a.example",
    );
    let metered = make!(BlockConfig, usage_limit_enabled: true, usage_limit_minutes: 30);
    let mut d = one(
        make!(BlockConfig, ..metered, name: "Metered", websites: ["reddit.com"], lock: LockKind::None),
    );
    d.p.settings = settings.clone();
    d.rt().usage_used.insert(today_key(T), 30.0);
    let mut frozen = Daemon::booted("boot-1", make!(Persisted, settings: settings));
    frozen.ok(Request::Freeze { minutes: 10 }, T);
    let changes: [fn(&mut Settings); 5] = [
        |s| s.idle_timeout_minutes = 2,
        |s| s.foreground_app_metering = true,
        |s| s.block_message = "Changed".into(),
        |s| s.block_quotes = vec!["Changed".into()],
        |s| s.redirect_url = "https://b.example".into(),
    ];
    for change in changes {
        let mut bundle = d.backup_of([]);
        change(&mut bundle.settings);
        d.reject(merge(bundle.clone()), T, Locked);
        frozen.reject(merge(bundle), T + 1.0, Locked);
    }
    let mut stricter = d.backup_of([]);
    stricter.settings.idle_timeout_minutes = 0;
    d.ok(merge(stricter), T);
    assert_eq!(d.p.settings.idle_timeout_minutes, 0);

    let page = |config| make!(BlockConfig, ..config, block_message: "Own", redirect_url: "https://a.example");
    let locked = make!(BlockConfig, ..sites(), lock: LockKind::Strict, protect_until: T + DAY);
    for (config, now) in [(locked, T), (weekly(LockKind::Strict), START - 300.0)] {
        let mut d = one(page(config));
        let message = d.backup(|c| c.block_message = "Changed".into());
        d.reject(merge(message), now, (Locked, "change the block message"));
        let link = d.backup(|c| c.redirect_url = "https://b.example".into());
        d.reject(merge(link), now, (Locked, "change the redirect URL"));
    }
    // An active block without a lock allows it, as in the editor.
    let mut d = one(page(named("Active", &["reddit.com"])));
    d.ok(Request::start(ID, 30), T);
    let change = |c: &mut BlockConfig| {
        (c.block_message, c.redirect_url) = ("After".into(), "https://b.example".into());
    };
    d.ok(merge(d.backup(change)), T + 1.0);
    assert_eq!(
        (&*d.cfg().block_message, &*d.cfg().redirect_url),
        ("After", "https://b.example")
    );
}

#[test]
fn an_import_with_a_mistake_changes_nothing() {
    let mut d = one(sites());
    let mut newer = d.backup_of([]);
    newer.format_version += 1;
    d.reject(merge(newer), T, InvalidInput);

    let hardcore = |schedule: [u32; 2]| {
        unknown(make!(
            BlockConfig, ..sites(), name: format!("{schedule:?}"), lock: LockKind::Hardcore,
            schedule_enabled: true, schedule: [schedule],
        ))
    };
    let many: Vec<_> = (0..20_000)
        .map(|i| format!("site{i}.example.com"))
        .collect();
    let with_many =
        |i| unknown(make!(BlockConfig, name: format!("Big{i}"), websites: many.clone()));
    let one_more = |i| unknown(named(&format!("B{i}"), &[]));
    let blocks: [Vec<_>; 4] = [
        [
            named("Good", &["example.com"]),
            named("Bad", &["not a valid domain!!!"]),
        ]
        .map(unknown)
        .into(),
        (0..MAX_BLOCKS).map(one_more).collect(),
        // Hardcore blocks can't last the whole week.
        vec![hardcore([0, 5000]), hardcore([5000, WEEK_MINUTES])],
        (0..3).map(with_many).collect(),
    ];
    for (i, blocks) in blocks.into_iter().enumerate() {
        let mut bundle = d.backup_of(blocks);
        bundle.settings.https_filter = true;
        let request = if i == 3 {
            replace(bundle)
        } else {
            merge(bundle)
        };
        d.reject(request, T, ());
    }

    let mut limited = Capabilities::all("Windows");
    limited.hardcore = false;
    let mut limited = Daemon::new(Persisted::default(), "boot-1".into(), limited);
    let hardcore = make!(BlockConfig, ..sites(), lock: LockKind::Hardcore);
    limited.reject(
        merge(limited.backup_of([unknown(hardcore)])),
        T,
        Unsupported,
    );

    // Days and IDs that a spreadsheet could take for a formula.
    d.p.stats
        .insert("2026-01-10".into(), make!(DayStats, focus_seconds: 120.0));
    let day = make!(DayStats, focus_seconds: 60.0);
    for date in [
        "=1+1",
        "+2026-01-01",
        "-0001-01-01",
        "2026-02-30",
        "2026-1-1",
        " 2026-01-01",
    ] {
        d.reject(replace(with_day(date, day.clone())), T, InvalidInput);
    }
    let blocks = BTreeMap::from([("=1+1".into(), make!(BlockDayStats, focus_seconds: 60.0))]);
    let day = make!(DayStats, focus_seconds: 60.0, blocks: blocks);
    d.reject(replace(with_day("2026-01-11", day)), T, InvalidInput);
    let with_sessions = |ids: &[(&str, &str)]| {
        let session = |&(id, block): &(&str, &str)| {
            make!(
                SessionRecord, id: id, block_id: block, block_name: "Work", start_ts: T - 600.0,
                end_ts: Some(T - 60.0), focus_seconds: 540.0, blocked_count: 1,
            )
        };
        let sessions = Some(ids.iter().map(session).collect());
        let bundle = with_day("2026-01-12", make!(DayStats, focus_seconds: 540.0));
        replace(make!(ExportBundle, ..bundle, sessions: sessions))
    };
    const SESSION: &str = "000019c5a1b20-000001";
    for id in [
        "=1+1",
        "+1+1",
        "-1+1",
        "@cmd",
        "bad id",
        "",
        &"a".repeat(129),
    ] {
        d.reject(with_sessions(&[(id, "b1")]), T, InvalidInput);
    }
    for block in ["=1+1", "+1+1", "-1+1", "", "bad/block"] {
        d.reject(with_sessions(&[(SESSION, block)]), T, InvalidInput);
    }
    let fine = [
        (SESSION, "ab12cd34ef56"),
        ("a-2", FREEZE_SESSION_BLOCK_ID),
        ("sess_3", "__freeze__"),
    ];
    d.ok(with_sessions(&fine), T);
    assert_eq!(d.sessions.len(), 3);
    assert!(d.p.stats.contains_key("2026-01-12"));
}

#[test]
fn weakening_an_active_block_by_an_import_takes_a_while() {
    let mut d = one(named("Social", &["reddit.com", "x.com"]));
    let ends = |d: &Daemon, i: usize| {
        let ends = &d.p.blocks[i].rt.exit_cooldowns;
        ends.get(&ExitCooldownAction::Update).copied()
    };
    d.ok(Request::start(ID, 30), T);
    d.ok(
        merge(d.backup(|c| c.websites.push("tiktok.com".into()))),
        T + 1.0,
    );
    assert_eq!(d.cfg().websites.len(), 3);

    // One with a mistake doesn't start the wait.
    d.runtime_dirty = false;
    let mut wrong = d.backup(|c| c.websites.truncate(1));
    wrong.stats = with_day("2026-03-01", make!(DayStats, focus_seconds: -5.0)).stats;
    d.reject(merge(wrong), T + 2.0, InvalidInput);
    assert!(!d.runtime_dirty);

    let weaker = merge(d.backup(|c| c.websites.truncate(2)));
    let ready = T + 5.0 + EXIT_COOLDOWN_SECONDS;
    for now in [T + 5.0, T + 15.0] {
        d.refuse(weaker.clone(), now, Cooldown);
        assert_eq!(ends(&d, 0), Some(ExitCooldown::new(ready)));
        assert_eq!(d.cfg().websites.len(), 3);
    }
    d.ok(weaker, ready);
    assert_eq!(d.cfg().websites, ["reddit.com", "x.com"]);
    assert_eq!(ends(&d, 0), None);
    // The next one waits again.
    d.refuse(
        merge(d.backup(|c| c.websites.truncate(1))),
        ready + 1.0,
        Cooldown,
    );
    assert_eq!(d.cfg().websites.len(), 2);

    // Two blocks can be ready at different times.
    let mut d = one(named("First", &["a.com", "b.com"]));
    let second = d.id(Request::create(named("Second", &["c.com", "d.com"])), T);
    for id in [ID, &second] {
        d.ok(Request::start(id, 30), T);
    }
    let mut bundle = d.backup(|c| c.websites.truncate(1));
    d.refuse(merge(bundle.clone()), T + 5.0, Cooldown);
    bundle
        .blocks
        .push(exported(second, named("Second", &["c.com"])));
    d.refuse(merge(bundle.clone()), ready, Cooldown);
    let later = ready + EXIT_COOLDOWN_SECONDS;
    assert_eq!(ends(&d, 0), Some(ExitCooldown::new(ready)));
    assert_eq!(ends(&d, 1), Some(ExitCooldown::new(later)));
    d.ok(merge(bundle), later);
    for (block, site) in d.p.blocks.iter().zip(["a.com", "c.com"]) {
        assert_eq!(block.config.websites, [site]);
        assert!(block.rt.exit_cooldowns.is_empty());
    }

    // A block that comes twice in a backup isn't one that was active before.
    let mut d = Daemon::fresh();
    let always = |websites: &[&str]| {
        let schedule = [[0, WEEK_MINUTES]];
        unknown(make!(
            BlockConfig, ..named("Fresh", websites), schedule_enabled: true, schedule: schedule,
        ))
    };
    let twice = d.backup_of([always(&["a.com", "b.com"]), always(&["a.com"])]);
    assert_eq!(counts(&d.import(merge(twice), T)), [1, 1, 0]);
    assert_eq!(d.p.blocks.len(), 1);
    assert_eq!(d.cfg().websites, ["a.com"]);
}

/// A block that counts the time on websites can't be weakened either, nor the
/// lists that it uses, nor one that runs only in the chosen time zone.
#[test]
fn an_import_protects_metering_blocks_and_uses_the_time_zone() {
    #[track_caller]
    fn waits(d: &mut Daemon, weaker: ExportBundle, now: f64) {
        d.refuse(merge(weaker.clone()), now, Cooldown);
        d.ok(merge(weaker), now + EXIT_COOLDOWN_SECONDS);
    }
    let mut d = Daemon::fresh();
    let list = make!(CustomList, name: "Distractions", websites: ["reddit.com", "x.com"]);
    let list_id = d.id(Request::create_list(list.clone()), T);
    let metered = make!(
        BlockConfig, ..named("Metered", &["youtube.com"]), lists: [list_id.clone()],
        usage_limit_enabled: true, usage_limit_minutes: 30,
    );
    d.ok(Request::create(metered), T);
    let zone = d.effective_zone();
    d.rt().usage_used.insert(today_key_in(T, &zone), 120.0);
    assert!(!d.p.blocks[0].in_window(T));
    assert!(d.p.blocks[0].usage_metering_protected_in(T, &zone));
    d.reject(replace(d.backup_of([])), T + 5.0, Locked);
    let mut weaker = d.backup_of([]);
    weaker.custom_lists = vec![make!(CustomList, ..list, id: list_id, websites: ["reddit.com"])];
    waits(&mut d, weaker, T + 10.0);
    let weaker = d.backup(|c| c.websites.clear());
    waits(&mut d, weaker, T + 100.0);

    let east = fixed_zone(utc_offset(&system_zone(), T) + 5 * 3600);
    let m = minute_of_week_in(T, &east) as u32;
    let mut d = one(make!(
        BlockConfig, ..named("Pinned", &["reddit.com", "x.com"]), schedule: [[m - 60, m + 60]],
        schedule_enabled: true,
    ));
    assert!(d.p.blocks[0].sched_window_in(T, &east).is_some());
    assert!(d.p.blocks[0].sched_window(T).is_none());
    d.zone = Some(east);
    d.reject(replace(d.backup_of([])), T + 1.0, Locked);
    let weaker = d.backup(|c| c.websites.truncate(1));
    waits(&mut d, weaker, T + 2.0);
}

#[test]
fn an_import_ends_what_belongs_to_the_old_lock() {
    let now = T + STRICT_UNDO_GRACE + 1.0;
    let kept = |d: &Daemon| {
        let ids = [
            &d.challenges.len(),
            &d.random_backoff.len(),
            &d.challenge_requests.len(),
        ];
        ids.map(|n| *n)
    };
    let random = || {
        let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 20));
        d.ok(Request::start(ID, 10), T);
        d.ok(Request::challenge(ID, InSession), now);
        d.random_backoff.insert(ID.into(), (2, now + 10.0));
        assert_eq!(kept(&d), [1, 1, 1]);
        d
    };
    let strict = |c: &mut BlockConfig| c.lock = LockKind::Strict;
    let after = T + 700.0;

    // A longer text needs a new one, but guesses still count.
    let mut d = random();
    d.ok(merge(d.backup(|c| c.random_length = 40)), now + 1.0);
    assert_eq!(kept(&d), [0, 1, 1]);
    let mut d = random();
    d.ok(merge(d.backup(strict)), after);
    assert_eq!(kept(&d), [0, 0, 0]);
    let mut d = random();
    d.announced_cooldowns.insert("stale".into(), T as i64);
    d.ok(replace(d.backup_of([])), after);
    assert_eq!(kept(&d), [0, 0, 0]);
    assert!(d.announced_cooldowns.is_empty());

    let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::Cooldown, cooldown_minutes: 5));
    d.rt().cooldown_unlock_at = T + 300.0;
    d.announced_cooldowns.insert(ID.into(), T as i64 + 300);
    d.ok(merge(d.backup(strict)), after);
    assert!(d.announced_cooldowns.is_empty());
    assert_eq!(d.rt().cooldown_unlock_at, 0.0);
    let mut d = one(named("Open", &["reddit.com"]));
    let ends = ExitCooldown::new(T + EXIT_COOLDOWN_SECONDS);
    d.rt().exit_cooldowns.insert(ExitCooldownAction::Stop, ends);
    d.ok(merge(d.backup(strict)), after);
    assert!(d.rt().exit_cooldowns.is_empty());
}

#[test]
fn passwords_are_kept_only_by_the_same_block() {
    let (mut d, ..) = one_with_password(sites());
    let hash = d.p.blocks[0].password_hash.clone();
    assert!(!hash.is_empty());
    let config = named("SOCIAL", &["reddit.com", "x.com"]);
    let config = make!(BlockConfig, ..config, lock: LockKind::Password);
    let report = d.import(merge(d.backup_of([unknown(config)])), T + 1.0);
    assert_eq!(counts(&report), [0, 1, 0]);
    assert!(report.warnings.is_empty());
    let block = &d.p.blocks[0];
    assert_eq!(
        (&*block.id, block.config.lock, &block.password_hash),
        (ID, LockKind::Password, &hash)
    );
    assert_eq!(d.cfg().websites, ["reddit.com", "x.com"]);

    // Another lock ends it, and a date in the past isn't kept.
    d.p.guesses.insert(ID.into(), (3, T + 60.0));
    let change = |c: &mut BlockConfig| (c.lock, c.protect_until) = (LockKind::Strict, T - 10.0);
    d.ok(merge(d.backup(change)), T + 2.0);
    assert_eq!(
        (d.cfg().lock, d.cfg().protect_until),
        (LockKind::Strict, 0.0)
    );
    assert!(d.p.blocks[0].password_hash.is_empty() && d.p.guesses.is_empty());

    // A new block has no password and thus no lock.
    let guarded = make!(
        BlockConfig, ..sites(), name: "Vault", lock: LockKind::Password, protect_until: T + DAY,
    );
    let bundle = d.backup_of([exported("vault", guarded.clone()), unknown(guarded)]);
    for (req, blocks) in [(merge as fn(_) -> _, 1), (replace, 2)] {
        let mut d = Daemon::fresh();
        let mut bundle = bundle.clone();
        bundle.blocks.truncate(blocks);
        let report = d.import(req(bundle), T + 3.0);
        assert_eq!(counts(&report), [blocks, 0, 0]);
        assert_eq!(report.warnings.len(), blocks);
        assert!(report.warnings[0].contains("“Vault” used a password lock"));
        assert_eq!((d.cfg().lock, d.cfg().protect_until), (LockKind::None, 0.0));
        assert!(d.p.blocks[0].password_hash.is_empty());
    }
}

#[test]
fn an_import_knows_when_protection_and_pomodoro_cycles_start() {
    let config = make!(BlockConfig, ..sites(), lock: LockKind::Restart, protect_until: T + DAY);
    let mut d = Daemon::booted("boot-new", Default::default());
    d.ok(replace(d.backup_of([unknown(config)])), T);
    assert_eq!(d.rt().protect_boot_id, "boot-new");
    d.rt().protect_boot_id = "boot-old".into();
    d.ok(
        merge(d.backup(|c| c.websites.push("x.com".into()))),
        T + 5.0,
    );
    assert_eq!(d.rt().protect_boot_id, "boot-old");
    d.ok(merge(d.backup(|c| c.protect_until += DAY)), T + 10.0);
    assert_eq!(d.rt().protect_boot_id, "boot-new");

    let focus = named("Focus", &["reddit.com"]);
    let mut d = one(make!(BlockConfig, ..focus, break_every: 25, break_length: 5));
    d.ok(Request::start(ID, 60), T);
    assert_eq!(d.rt().cycle_start, T);
    d.ok(
        merge(d.backup(|c| c.websites.push("x.com".into()))),
        T + 120.0,
    );
    assert_eq!(d.rt().cycle_start, T);
    d.ok(merge(d.backup(|c| c.break_every = 30)), T + 180.0);
    assert_eq!(d.rt().cycle_start, T + 180.0);
}

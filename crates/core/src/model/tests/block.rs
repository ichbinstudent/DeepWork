use super::*;
use crate::lists::TargetOs;

const RHYTHM: &str = r#""break_every": 25, "break_length": 5"#;

fn config(json: &str) -> BlockConfig {
    changed(&BlockConfig::default(), json)
}

fn session(b: &Block, start: f64, minutes: f64) -> Block {
    let until = start + minutes * 60.0;
    with(
        b,
        "",
        &format!(r#""session_start": {start}, "cycle_start": {start}, "session_until": {until}"#),
    )
}

/// Phase, cycle, cycles until a long break, minutes left and minutes of the break.
fn rhythm(b: &Block, now: f64) -> String {
    let Some(p) = b.pomodoro_detail(now) else {
        return "-".into();
    };
    assert_eq!(b.on_break(now), p.phase.is_break());
    let [left, length] = [p.seconds_until_switch, p.break_total_seconds].map(|s| s / 60.0);
    format!(
        "{:?} {}/{} {left} {length}",
        p.phase, p.cycle, p.cycles_per_long_break
    )
}

#[test]
fn allowance_accounting() {
    let mut b = block(config(r#""allowance_minutes": 10"#));
    let now = at("16 12:00");
    assert_eq!(b.allowance_left(now), 600.0);
    b.rt.allowance_used.insert(today_key(now), 540.0);
    assert_eq!(b.allowance_left(now), 60.0);
    assert_eq!(b.allowance_left(now + DAY), 600.0);
}

#[test]
fn filter_lists() {
    let base = config(r#""websites": ["reddit.com", "example.org"], "lists": ["social"]"#);
    let base = validate_config(base).unwrap();
    assert!(base.effective_websites().contains("instagram.com"));
    assert!(base.effective_websites().contains("example.org"));
    assert!(!base.blocks_nothing_with(&[]));
    assert!(validate_config(config(r#""lists": ["nope"]"#)).is_err());
    let weaker = |json| weakening_reasons(&base, &changed(&base, json), false);
    // reddit.com is still covered by the social list, so dropping it is fine
    assert!(weaker(r#""websites": ["example.org"]"#).is_empty());
    assert_eq!(
        weaker(r#""lists": []"#),
        ["remove websites", "remove applications"]
    );
    assert!(weaker(r#""lists": ["social", "games"]"#).is_empty());
    assert!(
        config(r#""lists": ["social", "games"]"#)
            .effective_apps()
            .contains(&"steam".into())
    );
}

#[test]
fn older_files_have_defaults() {
    assert_eq!(BlockConfig::default().lock, LockKind::Random);
    let read = |json| serde_json::from_str::<BlockConfig>(json).unwrap();
    assert_eq!(
        read(r#"{"name": "Unlocked", "lock": "none"}"#).lock,
        LockKind::None
    );
    // Without a lock is from before there were locks.
    let old = read(r#"{"name": "Legacy", "websites": ["example.com"], "apps": ["steam"]}"#);
    let expected = config(
        r#""name": "Legacy", "websites": ["example.com"], "apps": ["steam"], "lock": "none""#,
    );
    assert_eq!(old, expected);
    assert_eq!(old.cooldown_minutes, DEFAULT_COOLDOWN_MINUTES);

    let old = r#"{"id": "abc", "config": {"name": "Legacy", "allowance_minutes": 10}, "rt": {}}"#;
    let old: Block = serde_json::from_str(old).unwrap();
    assert_eq!(
        (old.config.allowance_minutes, &old.rt),
        (10, &BlockRuntime::default())
    );
    assert!(!old.config.usage_limit_enabled && old.config.usage_limit_minutes == 0);

    // New fields aren't written while they're empty.
    let json = serde_json::to_string(&BlockConfig::default()).unwrap();
    assert!(!json.contains("one_off_sessions"));
}

/// Which websites a block denies. `VPN` is a website of the list that comes with
/// every hardcore block.
#[test]
fn denied_websites() {
    let vpn = crate::lists::get(HARDCORE_LIST).unwrap().websites[0];
    let table = r#"
        # Only these are allowed, but those of lists stay blocked
        "website_mode": "allow", "websites": ["docs.rs"], "lists": ["social"]       | instagram.com | docs.rs
        "lists": ["social"], "website_exceptions": ["instagram.com"]                | facebook.com | instagram.com
        # Exceptions don't open the list of hardcore blocks
        "lock": "hardcore", "lists": ["social"], "website_exceptions": ["VPN", "instagram.com"] | VPN facebook.com | instagram.com
        "lock": "hardcore", "websites": ["sub.VPN"], "website_exceptions": ["VPN"]  | VPN | sub.VPN
        # Subdomains go with their domain
        "websites": ["a.org", "b.a.org", "c.b.a.org", "nota.org"], "website_exceptions": ["a.org"] | nota.org | a.org b.a.org c.b.a.org
        # An exception for a path leaves the domain, one for a domain opens its paths
        "websites": ["youtube.com", "reddit.com/r/all"], "website_exceptions": ["youtube.com/@mitocw"] | youtube.com reddit.com/r/all |
        "websites": ["reddit.com/r/all"], "website_exceptions": ["reddit.com"]      | | reddit.com/r/all
    "#;
    for [json, denied, open] in rows(&table.replace("VPN", vpn)) {
        let config = config(json);
        let websites = config.effective_websites();
        assert!(
            denied.split_whitespace().all(|w| websites.contains(w)),
            "{json}: {websites:?}"
        );
        assert!(
            !open.split_whitespace().any(|w| websites.contains(w)),
            "{json}: {websites:?}"
        );
        assert_eq!(config.blocks_nothing_with(&[]), denied.is_empty(), "{json}");
    }
    let allow = config(r#""website_mode": "allow""#);
    assert_eq!(allow.allowed_websites(), Some(&[][..]));
}

#[test]
fn blocks_that_block_nothing() {
    let nothing = r#"
        "name": "Empty"
        "lists": ["nonexistent-list-id"]
        "websites": ["a.com", "sub.a.com", "b.org"], "website_exceptions": ["a.com", "b.org"]
    "#;
    // Empty lists of what's allowed block everything.
    let something = r#"
        "website_mode": "allow"
        "app_mode": "allow"
        "website_mode": "allow", "app_mode": "allow"
        "websites": ["a.com", "b.org"], "website_exceptions": ["a.com"]
        "websites": ["a.com"], "website_exceptions": ["a.com"], "apps": ["steam"]
        "websites": ["a.com"], "website_exceptions": ["a.com"], "lock": "hardcore"
        "window_titles": ["*sports*"]
        "url_patterns": ["*bet*"]
    "#;
    for (table, expected) in [(nothing, true), (something, false)] {
        for [json] in rows(table) {
            assert_eq!(config(json).blocks_nothing_with(&[]), expected, "{json}");
        }
    }
    // Built-in lists with all of their websites excepted.
    for list in crate::lists::LISTS {
        let websites = list
            .websites
            .iter()
            .map(|w| w.to_string())
            .collect::<Vec<_>>();
        let config = make!(BlockConfig, lists: [list.id], website_exceptions: websites);
        assert_eq!(
            config.blocks_nothing_with(&[]),
            list.apps.is_empty(),
            "{}",
            list.id
        );
        assert!(
            !changed(&config, r#""lock": "hardcore""#).blocks_nothing_with(&[]),
            "{}",
            list.id
        );
    }
}

#[test]
fn names_of_copies() {
    assert_eq!(unique_copy_name("Social", ["Social"]), "Social (Copy)");
    assert_eq!(
        unique_copy_name("Social", ["Social", "Social (Copy)"]),
        "Social (Copy 2)"
    );
    let taken = ["social", "SOCIAL (COPY)", "social (copy 2)"];
    assert_eq!(unique_copy_name("  Social  ", taken), "Social (Copy 3)");
    assert_eq!(
        unique_copy_name("   ", ["Untitled block"]),
        "Untitled block (Copy)"
    );

    // Long names are cut before the number, so that copies stay different.
    for letter in ["a", "🔥"] {
        let long = letter.repeat(MAX_BLOCK_NAME_CHARS);
        let first = unique_copy_name(&long, [long.as_str()]);
        let second = unique_copy_name(&long, [long.as_str(), first.as_str()]);
        for (name, end) in [(first, " (Copy)"), (second, " (Copy 2)")] {
            assert_eq!(name.chars().count(), MAX_BLOCK_NAME_CHARS);
            assert!(name.ends_with(end), "{name}");
            let valid = validate_config(make!(BlockConfig, name: name.clone())).unwrap();
            assert_eq!(valid.name, name);
        }
    }
}

#[test]
fn copies_keep_the_rules_but_no_dates() {
    let source = BlockConfig {
        name: "Deep Work".into(),
        color: "purple".into(),
        websites: vec!["reddit.com".into(), "news.ycombinator.com".into()],
        website_mode: WebsiteMode::Block,
        website_exceptions: vec!["docs.rs".into()],
        url_patterns: vec!["*gambling*".into(), "/shorts|reels/".into()],
        url_pattern_exceptions: vec!["/allowed/".into()],
        apps: vec!["steam".into()],
        app_mode: AppMode::Block,
        window_titles: vec!["*sports*".into()],
        lists: vec!["social".into()],
        schedule: vec![[540, 1020]],
        schedule_enabled: true,
        one_off_sessions: vec![[1_900_000_000.0, 1_900_003_600.0]],
        lock: LockKind::Password,
        random_length: 48,
        cooldown_minutes: 15,
        allowance_minutes: 10,
        usage_limit_enabled: true,
        usage_limit_minutes: 30,
        usage_limit_period_minutes: 120,
        break_every: 25,
        break_length: 5,
        long_break_length: 15,
        long_break_every: 4,
        protect_until: 2_000_000_000.0,
        block_message: "Ship the milestone".into(),
        redirect_url: "https://tasks.example.com".into(),
    };
    let copy = changed(
        &source,
        r#""name": "Deep Work (Copy)", "protect_until": 0.0, "one_off_sessions": []"#,
    );
    assert_eq!(source.duplicate(["Deep Work"]), copy);
    assert_eq!(
        source.duplicate_with_name("Weekend"),
        changed(&copy, r#""name": "Weekend""#)
    );
}

#[test]
fn usage_limit_starts_over_at_midnight() {
    pin_zone(fixed_zone(-5 * 3600));
    let (evening, midnight) = (at("16 23:55"), at("17 00:00"));
    let mut b = Block::new(config(
        r#""usage_limit_enabled": true, "usage_limit_minutes": 15"#,
    ));
    assert!(b.usage_limit_active());
    assert_eq!(
        (b.usage_left(evening), b.usage_exhausted(evening)),
        (900.0, false)
    );
    assert_eq!(b.usage_window(evening), None);

    b.rt.usage_used.insert("2026-11-16".into(), 900.0);
    assert_eq!(
        (b.usage_left(evening), b.usage_exhausted(evening)),
        (0.0, true)
    );
    assert_eq!(b.usage_window(evening), Some((at("16 00:00"), midnight)));

    assert_eq!(
        (b.usage_left(midnight), b.usage_exhausted(midnight)),
        (900.0, false)
    );
    assert_eq!(b.usage_window(midnight), None);
}

#[test]
fn focus_and_breaks() {
    const START: f64 = 1_800_000_000.0;
    let table = r#"
        25 5 0 0  | 1    | Focus 1/0 24 0
        25 5 0 0  | 26   | ShortBreak 1/0 4 5
        25 5 0 0  | 31   | Focus 2/0 24 0
        # Three short breaks, then a long one
        25 5 15 4 | 0    | Focus 1/4 25 0
        25 5 15 4 | 26   | ShortBreak 1/4 4 5
        25 5 15 4 | 30   | Focus 2/4 25 0
        25 5 15 4 | 55   | ShortBreak 2/4 5 5
        25 5 15 4 | 60   | Focus 3/4 25 0
        25 5 15 4 | 89   | ShortBreak 3/4 1 5
        25 5 15 4 | 90   | Focus 4/4 25 0
        25 5 15 4 | 115  | LongBreak 4/4 15 15
        25 5 15 4 | 120  | LongBreak 4/4 10 15
        25 5 15 4 | 130  | Focus 1/4 25 0
        25 5 15 4 | 245  | LongBreak 4/4 15 15
        # Long breaks need a length and a number
        25 5 0 0  | 115  | ShortBreak 4/0 5 5
        25 5 15 0 | 115  | ShortBreak 4/0 5 5
        25 5 0 4  | 115  | ShortBreak 4/0 5 5
        # Only long breaks
        20 5 12 1 | 20   | LongBreak 1/1 12 12
        20 5 12 1 | 32   | Focus 1/1 20 0
        0 0 0 0   | 26   | -
    "#;
    for [settings, minute, expected] in rows(table) {
        let n: Vec<u32> = settings.split(' ').map(|n| n.parse().unwrap()).collect();
        let b = make!(
            BlockConfig, break_every: n[0], break_length: n[1], long_break_length: n[2],
            long_break_every: n[3],
        );
        let b = session(&Block::new(b), START, 600.0);
        let now = START + minute.parse::<f64>().unwrap() * 60.0;
        assert_eq!(rhythm(&b, now), expected, "{settings} after {minute}");
        assert_eq!(b.enforcing(now), !expected.contains("Break"));
    }
}

/// A rhythm chosen for a session holds while that session runs, and a weaker
/// one only while nothing else would keep the block on.
#[test]
fn rhythm_of_a_session() {
    let start = at("16 10:00");
    let minutes = |n: f64| start + n * 60.0;
    let chosen = |b: &Block, json: &str| with(b, "", &format!(r#""pomodoro_override": {json}"#));
    let long =
        r#"{"break_every": 25, "break_length": 5, "long_break_length": 15, "long_break_every": 4}"#;
    let b = chosen(&session(&Block::new(config("")), start, 60.0), long);
    assert_eq!(rhythm(&b, minutes(26.0)), "ShortBreak 1/4 4 5");
    assert_eq!(
        b.pomodoro_detail_in(minutes(61.0), (start, minutes(120.0))),
        None
    );

    let weak = r#"{"break_every": 1, "break_length": 1440}"#;
    let planned = format!(
        r#""one_off_sessions": [[{}, {}]]"#,
        minutes(10.0),
        minutes(90.0)
    );
    let limit = r#""usage_limit_enabled": true, "usage_limit_minutes": 10"#;
    let used = r#""usage_used": {"2026-11-16:p60:0010": 600.0}, "pause_until": 0.0"#;
    let hourly = format!(r#"{limit}, "usage_limit_period_minutes": 60"#);
    for (json, rt, on_break_after, strict_after) in [
        (
            r#""schedule": [[610, 720]], "schedule_enabled": true"#,
            "",
            Some(2.0),
            15.0,
        ),
        (&planned, "", Some(2.0), 15.0),
        (&hourly, used, None, 2.0),
    ] {
        let b = with(&session(&Block::new(config(json)), start, 180.0), "", rt);
        let b = chosen(&b, weak);
        assert!(on_break_after.is_none_or(|m| b.on_break(minutes(m)) && !b.enforcing(minutes(m))));
        assert_eq!(
            b.effective_pomodoro(minutes(strict_after)),
            PomodoroOverride::disabled()
        );
        assert!(
            !b.on_break(minutes(strict_after)) && b.enforcing(minutes(strict_after)),
            "{json}"
        );
    }

    // No breaks instead of some is stricter, so that's always possible.
    let json = format!(r#"{RHYTHM}, "schedule": [[600, 720]], "schedule_enabled": true"#);
    let b = session(&Block::new(config(&json)), start, 60.0);
    assert!(b.on_break(minutes(26.0)));
    let b = chosen(&b, "{}");
    assert_eq!(
        b.effective_pomodoro(minutes(26.0)),
        PomodoroOverride::disabled()
    );
    assert!(b.enforcing(minutes(26.0)));
}

#[test]
fn planned_sessions() {
    let messy = [
        [2000.0, 2600.0],
        [1000.0, 1500.0],
        [1400.0, 1800.0],
        [1800.0, 1900.0],
        [500.0, 500.0],
        [600.0, 500.0],
        [-10.0, 100.0],
        [f64::NAN, 100.0],
        [100.0, f64::INFINITY],
    ];
    assert_eq!(
        normalize_one_off_sessions(&messy),
        [[1000.0, 1900.0], [2000.0, 2600.0]]
    );

    let start = at("16 10:00");
    let hour = |n: usize| {
        [
            start + n as f64 * 7200.0,
            start + n as f64 * 7200.0 + 3600.0,
        ]
    };
    let many: Vec<_> = (0..=MAX_ONE_OFF_SESSIONS).map(hour).collect();
    assert!(validate_config_at(make!(BlockConfig, one_off_sessions: many), start - 60.0).is_err());

    let (first, second) = (hour(0), hour(1));
    let b = Block::new(make!(BlockConfig, one_off_sessions: [first, second]));
    for (now, window, upcoming) in [
        (start - 60.0, None, vec![first, second]),
        (start + 60.0, Some(first), vec![second]),
        (first[1], None, vec![second]),
        (second[1], None, vec![]),
    ] {
        assert_eq!(b.window(now), window.map(Into::into));
        assert_eq!(b.next_sched_start(now), upcoming.first().map(|s| s[0]));
        assert_eq!(b.upcoming_one_off_sessions(now), upcoming);
    }

    // Shorter or fewer is weaker, longer or more isn't.
    let weaker = |sessions: &[[f64; 2]]| {
        let new = make!(BlockConfig, ..(*b.config).clone(), one_off_sessions: sessions.to_vec());
        weakening_reasons(&b.config, &new, false)
    };
    assert_eq!(weaker(&[first]), ["remove scheduled sessions"]);
    assert_eq!(
        weaker(&[[start, first[1] - 60.0], second]),
        ["remove scheduled sessions"]
    );
    assert!(weaker(&[[start, first[1] + 600.0], second, hour(2)]).is_empty());
}

#[test]
fn new_blocks_get_the_least_used_color() {
    assert_eq!(least_used_color([]), COLORS[0]);
    assert_eq!(least_used_color(["blue"]), "teal");
    assert_eq!(
        least_used_color(["teal", "blue", "green", "green"]),
        "yellow"
    );
    let all = COLORS.iter().copied();
    assert_eq!(least_used_color(all.clone()), COLORS[0]);
    assert_eq!(least_used_color(all.chain(["blue", "unknown"])), "teal");
}

#[test]
fn apps_are_counted_once_and_only_where_they_exist() {
    // Spotify and TIDAL need two rules each on Linux, and iTunes isn't there.
    let mut cfg = make!(BlockConfig, lists: ["music"]);
    let on_linux = ["deezer", "ncspot", "spot", "spotify", "tidal hi-fi"];
    assert!(cfg.counted_apps(TargetOs::Linux).iter().eq(on_linux));
    let on_windows = [
        "amazon music",
        "apple music",
        "deezer",
        "itunes",
        "spotify",
        "tidal",
    ];
    assert!(cfg.counted_apps(TargetOs::Windows).iter().eq(on_windows));

    // An app of its own counts unless a list has it already.
    cfg.apps = vec!["Tidal-Hifi".into(), "vim".into(), "VIM".into()];
    assert_eq!(cfg.counted_apps(TargetOs::Linux).len(), on_linux.len() + 1);

    // With only some apps allowed, just the lists' apps are closed by name.
    cfg.app_mode = AppMode::Allow;
    assert!(cfg.counted_apps(TargetOs::Linux).iter().eq(on_linux));

    // The rules that are enforced stay those of every system.
    assert!(cfg.effective_apps().iter().any(|a| a == "itunes"));
}

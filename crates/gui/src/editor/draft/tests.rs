use super::*;
use deepwork_core::model::{LockKind, website_rule_covered_by};
use deepwork_core::testing::rows;
use std::time::{Duration, Instant};

const NAMES: [&str; 6] = ["site", "exception", "pattern", "unpattern", "app", "title"];

fn kind(name: &str) -> Rules {
    Rules::ALL[NAMES.iter().position(|n| *n == name).expect(name)]
}

/// A block such as "site=a.com,b.com only-app=steam".
fn config(text: &str) -> BlockConfig {
    let mut config = BlockConfig::default();
    for part in text.split_whitespace() {
        let (name, rules) = part.split_once('=').unwrap();
        let (name, mode) = match name.strip_prefix("only-") {
            Some(name) => (name, true),
            None => (name, false),
        };
        match kind(name) {
            Rules::Sites if mode => config.website_mode = WebsiteMode::Allow,
            Rules::Apps if mode => config.app_mode = AppMode::Allow,
            _ => assert!(!mode),
        }
        let rules = rules.split(',').filter(|rule| !rule.is_empty());
        *rules_of!(config, kind(name), mut) = rules.map(String::from).collect();
    }
    config
}

/// A draft of such a block, which can start with "locked".
fn draft(text: &str) -> BlockDraft {
    let rules = text.trim_start_matches("locked");
    BlockDraft::new(config(rules), rules.len() < text.len())
}

#[test]
fn a_lock_allows_only_edits_that_keep_what_is_blocked() {
    let table = rows(
        "
        # A block | edits, with ! for those that are refused | the block then
        locked site=a.com | -site a.com > clear > +site B.com, b.com | site=a.com,b.com
        locked site=a.com | +site b.com > -site b.com > -site a.com | site=a.com
        locked site=a.com | +site b.com > -site b.com > +site b.com | site=a.com,b.com
        locked only-site=a.com,b.com | !+site c.com > -site a.com | only-site=b.com
        locked only-site=a.com,b.com | clear | only-site=
        locked exception=a.com | !+exception b.com > -exception a.com |
        locked pattern=/a/ unpattern=/b/ | -pattern /a/ > +pattern /c/ > !+unpattern /d/ | pattern=/a/,/c/ unpattern=/b/
        locked pattern=/a/ unpattern=/b/ | -unpattern /b/ | pattern=/a/
        locked app=Steam | -app steam > +app discord > +app heptabase > -app DISCORD | app=Steam,heptabase
        locked only-app=steam | !+app heptabase > -app steam | only-app=
        locked title=*sports* | -title *sports* > +title *SPORTS* > +title *YouTube* | title=*sports*,*YouTube*
        locked title=*sports* | +title *YouTube* > -title *YouTube* | title=*sports*
        # Nothing is added if one of the rules is wrong.
        site=a.com | !+site c.com !!!! > +site b.com, a.com; B.COM c.com | site=a.com,b.com,c.com
        site=a.com,b.com | -site missing.com > -site a.com > +site a.com | site=b.com,a.com
        site=a.com,b.com | clear > +site a.com b.com | site=a.com,b.com
        | !+title * > !+title *ab* > !+site a.com foo*bar.com > !+site a.com/r/[a-z] > !+site a.com/r/all#top |
        | +site https://www.YouTube.com/shorts, reddit.com/r/*/top; a.com | site=youtube.com/shorts,reddit.com/r/*/top,a.com
        | +exception https://youtube.com/@mitocw > +pattern /A/ > +pattern /a/ > +pattern /a/ | exception=youtube.com/@mitocw pattern=/A/,/a/
        ",
    );
    for [block, edits, then] in table {
        let mut draft = draft(block);
        for edit in edits.split(" > ") {
            let (edit, refused) = match edit.strip_prefix('!') {
                Some(edit) => (edit, true),
                None => (edit, false),
            };
            if edit == "clear" {
                draft.clear_sites();
                continue;
            }
            let (name, rules) = edit[1..].split_once(' ').unwrap();
            if edit.starts_with('+') {
                let result = draft.add(kind(name), rules);
                assert_eq!(result.is_err(), refused, "{edit} {result:?}");
            } else {
                draft.remove(kind(name), &[rules.into()]);
            }
        }
        assert_eq!(draft.config, config(then), "{block} {edits}");
        let before = block.trim_start_matches("locked").trim();
        assert_eq!(draft.is_dirty(), before != then, "{block} {edits}");
    }
}

#[test]
fn says_why_a_rule_is_refused() {
    let mut locked = draft("locked only-site=a.com only-app=steam");
    for (kind, what) in [
        (Rules::Sites, "allowed websites"),
        (Rules::Exceptions, "website exceptions"),
        (Rules::UrlPatternExceptions, "URL pattern exceptions"),
        (Rules::Apps, "allowed apps"),
    ] {
        let why = format!("You can't add {what} while this block is locked.");
        assert_eq!(locked.add(kind, "b.com"), Err(why));
        assert_eq!(locked.import(kind, vec!["b.com".into()]), (0, 0));
    }
    let mut full = BlockDraft::new(BlockConfig::default(), false);
    let titles = (0..MAX_WINDOW_TITLES).map(|i| format!("title {i}"));
    let titles: Vec<_> = titles.collect();
    let titles = titles.iter().map(String::as_str);
    full.add_all(Rules::WindowTitles, titles).unwrap();
    full.add(Rules::WindowTitles, "Title 7").unwrap();
    let why = "A block can hold at most 500 window titles".to_string();
    assert_eq!(full.add(Rules::WindowTitles, "another"), Err(why));
}

#[test]
fn imports_as_many_rules_as_fit() {
    let sites = |name: &str, range: std::ops::Range<usize>| -> Vec<String> {
        range.map(|i| format!("{name}-{i}.example.com")).collect()
    };
    for kind in [Rules::Sites, Rules::Exceptions] {
        let mut draft = BlockDraft::new(BlockConfig::default(), false);
        let result = draft.import(kind, sites("site", 0..MAX_WEBSITES + 250));
        assert_eq!(result, (MAX_WEBSITES, 250));
        assert_eq!(*draft.rules(kind), sites("site", 0..MAX_WEBSITES));

        // Rules that are there already or come twice don't count.
        let known = draft.rules(kind)[MAX_WEBSITES - 2..].to_vec();
        draft.remove(kind, &known);
        let more = [
            sites("site", 0..1),
            sites("new", 1..3),
            sites("new", 1..5),
            sites("new", 3..5),
        ];
        assert_eq!(draft.import(kind, more.concat()), (2, 2));
        assert_eq!(draft.rules(kind)[MAX_WEBSITES - 2..], sites("new", 1..3));

        // What didn't fit does later.
        draft.remove(kind, &sites("new", 2..3));
        assert_eq!(draft.import(kind, sites("new", 3..5)), (1, 1));
        assert_eq!(draft.rules(kind).last(), sites("new", 3..4).last());
    }
}

#[test]
fn each_mode_has_its_own_rules_and_typed_text() {
    // The case of an app doesn't matter.
    let apps = if cfg!(target_os = "linux") {
        ["/usr/bin/Heptabase", "/usr/bin/heptabase"]
    } else {
        ["Heptabase", "heptabase"]
    };
    for (kind, block, allowed) in [
        (Rules::Sites, "site=x.com", ["docs.rs", "Docs.rs"]),
        (Rules::Apps, "app=steam", apps),
    ] {
        let mut typed = "typed".to_string();
        let mut locked = draft(&format!("locked {block}"));
        assert!(!locked.set_allow_only(kind, true, &mut typed));
        assert_eq!(typed, "typed");
        assert!(!locked.is_allow_only(kind) && !locked.is_dirty());

        let mut draft = draft(block);
        assert!(!draft.set_allow_only(kind, false, &mut typed));
        assert_eq!(typed, "typed");
        assert!(draft.set_allow_only(kind, true, &mut typed));
        assert_eq!(typed, "");
        assert!(draft.rules(kind).is_empty() && draft.is_dirty());
        draft.add_all(kind, allowed).unwrap();
        typed = "allowed".into();
        assert!(!draft.set_allow_only(kind, true, &mut typed));
        assert!(draft.set_allow_only(kind, false, &mut typed));
        assert_eq!(typed, "typed");
        assert_eq!(draft.config, config(block));
        assert!(!draft.is_dirty());
        assert!(draft.set_allow_only(kind, true, &mut typed));
        assert_eq!(typed, "allowed");
        assert_eq!(*draft.rules(kind), allowed[..1]);
    }
}

#[test]
fn exceptions_are_for_lists_of_websites() {
    let mut draft = draft("");
    for (list, shown) in [
        (None, false),
        (Some("browsers"), false),
        (Some("nonexistent-list"), false),
        (Some("social"), true),
    ] {
        draft.config.lists = list.into_iter().map(String::from).collect();
        assert_eq!(draft.should_show_exceptions(), shown, "{list:?}");
    }
    draft.add(Rules::Exceptions, "linkedin.com").unwrap();
    let mut typed = String::new();
    draft.set_allow_only(Rules::Sites, true, &mut typed);
    assert!(!draft.should_show_exceptions());
    draft.set_allow_only(Rules::Sites, false, &mut typed);
    assert!(draft.should_show_exceptions());
    // They stay until the last one is gone.
    draft.config.lists.clear();
    assert!(draft.should_show_exceptions());
    draft.remove(Rules::Exceptions, &["linkedin.com".into()]);
    assert!(!draft.should_show_exceptions());
}

#[test]
fn every_change_of_a_block_is_unsaved_until_it_is_undone() {
    let mut draft = draft("");
    let name = std::mem::replace(&mut draft.config.name, "Deep Focus".into());
    assert!(draft.is_dirty());
    draft.config.name = name;
    assert!(!draft.is_dirty());
    draft.config.color = "purple".into();
    assert!(draft.is_dirty());
    draft.config.color = draft.original.color.clone();
    draft.config.schedule_enabled = true;
    assert!(draft.is_dirty());
    draft.config.schedule_enabled = false;
    draft.config.lists.push("social".into());
    assert!(draft.is_dirty());
    draft.config.lists.clear();
    draft.add_schedule_ranges(&[1], 540, 720).unwrap();
    assert!(draft.is_dirty());
    draft.remove_schedule_range([1440 + 540, 1440 + 720]);
    assert!(!draft.is_dirty());
}

#[test]
fn unsaved_edits_stay_after_unlocking() {
    let original = config("site=locked.com");
    let edited = config("site=locked.com,added.com");
    let mut unlocked = BlockDraft::from_baseline(original, edited, false);
    assert!(unlocked.is_dirty());
    assert!(unlocked.fixed(Rules::Sites).is_empty());
    unlocked.remove(Rules::Sites, &["locked.com".into()]);
    assert_eq!(unlocked.config, config("site=added.com"));
    assert!(unlocked.is_dirty());
}

#[test]
fn a_copy_of_a_locked_block_can_be_changed() {
    let source = make!(
        BlockConfig, ..config("site=reddit.com app=steam"), name: "Focus",
        schedule: [[540, 1020]], schedule_enabled: true, lock: LockKind::Strict,
        protect_until: 2_000_000_000.0,
    );
    let copy = source.duplicate(["Focus"]);
    assert_eq!(
        (copy.name.as_str(), copy.protect_until),
        ("Focus (Copy)", 0.0)
    );
    let mut draft = BlockDraft::new(copy, false);
    assert!(!draft.is_dirty() && draft.has_removable_schedule_ranges());
    draft.remove(Rules::Sites, &["reddit.com".into()]);
    draft.remove(Rules::Apps, &["steam".into()]);
    assert!(draft.config.websites.is_empty() && draft.config.apps.is_empty());
}

const DAY: u32 = 1440;

#[test]
fn adds_and_removes_hours() {
    let mut empty = draft("");
    for (days, start, end) in [
        (vec![], 540, 1020),
        (vec![0], 1020, 1020),
        (vec![0], 540, 1500),
    ] {
        assert!(empty.add_schedule_ranges(&days, start, end).is_err());
    }
    let tuesday = [DAY + 540, DAY + 720];
    let added = empty.add_schedule_ranges(&[0, 1], 540, 720).unwrap();
    assert_eq!(added, [[540, 720], tuesday]);
    let added = empty.add_schedule_ranges(&[0], 660, 1020).unwrap();
    assert_eq!(added, [[540, 1020], tuesday]);
    assert_eq!(empty.remove_schedule_range([540, 1020]), [tuesday]);

    // Nights go on in the next day, and from Sunday to Monday.
    let nights = draft("").add_schedule_ranges(&[0, 1, 2], 1320, 420);
    let night = |day| [day * DAY + 1320, (day + 1) * DAY + 420];
    assert_eq!(nights.unwrap(), [0, 1, 2].map(night));
    let sunday = draft("").add_schedule_ranges(&[6], 1320, 420).unwrap();
    assert_eq!(sunday, [[0, 420], [6 * DAY + 1320, 7 * DAY]]);
    let days = per_day_schedule_ranges(&[[1200, DAY + 120]]);
    assert_eq!(days, [(0, 1200, 1440), (1, 0, 120)]);
}

#[test]
fn a_lock_keeps_the_hours_of_a_schedule() {
    let mut unlocked = draft("");
    assert!(!unlocked.has_removable_schedule_ranges());
    unlocked.add_schedule_ranges(&[0], 540, 720).unwrap();
    assert!(unlocked.has_removable_schedule_ranges());

    let config = make!(BlockConfig, schedule_enabled: true, schedule: [[540, 720]]);
    let mut locked = BlockDraft::new(config, true);
    assert!(!locked.has_removable_schedule_ranges());
    locked.add_schedule_ranges(&[0], 720, 1020).unwrap();
    assert_eq!(locked.config.schedule, [[540, 1020]]);
    assert!(locked.has_removable_schedule_ranges());
    for (range, state) in [
        ([540, 720], RangeLockState::Locked),
        ([720, 1020], RangeLockState::Unlocked),
        ([540, 1020], RangeLockState::PartiallyLocked),
    ] {
        assert_eq!(locked.range_lock_state(range), state);
    }
    assert_eq!(locked.remove_schedule_range([540, 1020]), [[540, 720]]);
    assert_eq!(locked.set_schedule(vec![]), [[540, 720]]);
    assert!(!locked.has_removable_schedule_ranges());
}

#[test]
fn knows_which_websites_only_browsers_can_block() {
    let why = |draft: &BlockDraft, site: &str| {
        why_browser_only(site, &draft.sites_with_path_exceptions())
    };
    let sites = "youtube.com,m.youtube.com,music.m.youtube.com,other.youtube.com,myyoutube.com,\
                 youtube.co.uk,reddit.com,reddit.com/r/*/top,youtube.com/shorts";
    for (exceptions, mode) in [
        ("", ""),
        ("reddit.com,m.youtube.com", ""),
        ("m.youtube.com/@mitocw,reddit.com", ""),
        (
            "m.youtube.com/shorts,youtube.com/@3b1b,music.m.youtube.com/watch?*",
            "",
        ),
        ("youtube.com/@3b1b,reddit.com/r/*/top", ""),
        ("youtube.com/@3b1b", "only-"),
    ] {
        let draft = draft(&format!("{mode}site={sites} exception={exceptions}"));
        for site in &draft.config.websites {
            let covers = |exception: &String| {
                exception.contains('/') && website_rule_covered_by(exception, site)
            };
            let expected = if site.contains('*') {
                Some("Wildcard URL rule — enforced in supported browsers only")
            } else if site.contains('/') {
                Some("URL path rule — enforced in supported browsers only")
            } else {
                let has = mode.is_empty() && draft.config.website_exceptions.iter().any(covers);
                has.then_some("Has a path exception — enforced in supported browsers only")
            };
            assert_eq!(why(&draft, site), expected, "{site} {exceptions}");
        }
        assert!(draft.has_browser_only_rules());
    }
    for (block, some) in [
        ("site=a.com", false),
        ("site=a.com/b", true),
        ("only-site=a.com/b", true),
        ("site=a.com exception=b.com", false),
        ("site=a.com exception=b.com/c", true),
        ("only-site=a.com exception=b.com/c", false),
    ] {
        assert_eq!(draft(block).has_browser_only_rules(), some, "{block}");
    }

    let sites = (0..MAX_WEBSITES).map(|i| format!("site-{i}.example.com"));
    let exceptions = (0..MAX_WEBSITES).map(|i| format!("site-{i}.example.org/path"));
    let config = make!(
        BlockConfig, websites: sites.collect::<Vec<_>>(),
        website_exceptions: exceptions.collect::<Vec<_>>(),
    );
    let large = BlockDraft::new(config, false);
    let start = Instant::now();
    let with_exceptions = large.sites_with_path_exceptions();
    let hundred = large.config.websites.iter().take(100);
    let found = hundred.filter(|site| why_browser_only(site, &with_exceptions).is_some());
    assert_eq!(found.count(), 0);
    assert!(start.elapsed() < Duration::from_millis(250));
}

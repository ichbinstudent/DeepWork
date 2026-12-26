use super::*;
use crate::browser::{chromium_policy, firefox_policy};
use crate::state::plan::path_exceptions;
use crate::webfilter::AllowlistRule;
use deepwork_core::lists;
use serde_json::{Value, json};

/// When strict blocks can't be undone anymore.
const ARMED: f64 = T + STRICT_UNDO_GRACE + 1.0;

fn block(name: &str, websites: &[&str]) -> BlockConfig {
    let websites: Vec<_> = websites.iter().map(|site| site.to_string()).collect();
    make!(BlockConfig, name: name, websites: websites, lock: LockKind::None)
}

fn locked(config: BlockConfig) -> BlockConfig {
    make!(BlockConfig, ..config, lock: LockKind::Strict)
}

/// The same block, but with sites that stay allowed.
fn except(config: BlockConfig, sites: &[&str]) -> BlockConfig {
    let sites: Vec<_> = sites.iter().map(|site| site.to_string()).collect();
    make!(BlockConfig, ..config, website_exceptions: sites)
}

/// The same block, but everything else is blocked.
fn allow_only(config: BlockConfig) -> BlockConfig {
    make!(BlockConfig, ..config, website_mode: WebsiteMode::Allow)
}

/// A service with blocks that run since `T`, and their IDs.
fn running<const N: usize>(configs: [BlockConfig; N]) -> (Daemon, [String; N]) {
    let mut d = Daemon::fresh();
    let ids = configs.map(|config| {
        let id = d.id(Request::create(config), T);
        d.ok(Request::start(&id, 60), T);
        id
    });
    (d, ids)
}

fn numbered(n: usize, name: impl Fn(usize) -> String) -> Vec<String> {
    (0..n).map(name).collect()
}

/// The sites that a policy for Firefox blocks and allows.
fn firefox(plan: &Plan) -> [Vec<String>; 2] {
    let (policy, _) = firefox_policy(&json!({}), &json!({}), plan.browser_rules(), false);
    let filter = &policy["policies"]["WebsiteFilter"];
    ["Block", "Exceptions"].map(|key| serde_json::from_value(filter[key].clone()).unwrap())
}

#[track_caller]
fn has(list: &[String], sites: &[&str]) {
    for site in sites {
        assert!(list.iter().any(|s| s == site), "{site} {list:?}");
    }
}

#[test]
fn start_tick_and_plan() {
    let mut d = one(make!(BlockConfig, ..sites(), apps: ["steam"], lists: ["games"]));
    assert!(d.step(T).domains.is_empty());
    d.ok(Request::start(ID, 30), T);
    let plan = d.step(T + 1.0);
    assert!(plan.domains.contains("reddit.com"));
    assert!(plan.domains.contains("store.steampowered.com"));
    assert!(plan.apps.block.contains(&("steam".into(), "Social".into())));
    assert!(plan.apps.block.len() > 1);
    assert!(d.step(T + 31.0 * 60.0).domains.is_empty());
    assert_eq!(d.rt().session_until, 0.0);
}

#[test]
fn network_settings() {
    let mut d = one(locked(sites()));
    assert!(d.p.settings.block_doh);
    // nothing running: no network measures
    let plan = d.step(T);
    assert!(!plan.block_doh && !plan.https_filter);
    d.ok(d.set(|s| (s.block_doh, s.https_filter) = (true, true)), T);
    d.ok(Request::start(ID, 30), T);
    let plan = d.step(ARMED);
    assert!(plan.block_doh && plan.https_filter);
    let off = d.set(|s| (s.block_doh, s.https_filter) = (false, false));
    d.refuse(
        off,
        ARMED,
        "turn off encrypted DNS blocking or turn off HTTPS filtering",
    );
    assert!(d.status(ARMED).settings.https_filter);

    // Counting the time on websites needs them too, unless that's turned off.
    let metered =
        |config| make!(BlockConfig, ..config, usage_limit_enabled: true, usage_limit_minutes: 10);
    let mut d = one(metered(sites()));
    for block_doh in [true, false] {
        d.ok(d.set(|s| s.block_doh = block_doh), T);
        let plan = d.step(T);
        assert!(plan.domains.is_empty() && plan.allow_domains.is_empty());
        assert!(plan.meter_websites.contains_key(ID) && plan.https_filter);
        assert_eq!(plan.block_doh, block_doh);
    }
    let mut d = one(metered(make!(BlockConfig, apps: ["discord"])));
    let plan = d.step(T);
    assert!(plan.meter_websites.is_empty() && !plan.https_filter && !plan.block_doh);
}

/// Websites added to a locked block, which is allowed, go behind the
/// ones it already blocked, so they can't push those out of the hosts
/// file's subdomains or Chromium's 1000-entry blocklist.
#[test]
fn websites_of_locked_blocks_come_first() {
    let many = |end: &str| numbered(3000, |i| format!("a{i:04}.{end}"));
    let big = make!(BlockConfig, name: "Imported", websites: many("example"));
    let (mut d, [id, _]) = running([
        locked(sites()),
        make!(BlockConfig, ..big, lock: LockKind::None),
    ]);
    let plan = d.step(ARMED);
    assert_eq!(plan.priority[0], "reddit.com");
    assert_eq!(plan.priority.len(), plan.domains.len());

    d.ok(d.edit(|c| c.websites.extend(many("earlier"))), ARMED + 1.0);
    let plan = d.step(ARMED + 2.0);
    assert_eq!(plan.priority[0], "reddit.com");
    assert!(plan.priority[1].ends_with(".earlier"));
    assert!(plan.priority[3001].ends_with(".example"));
    // Kept through a restart, forgotten once the lock is over.
    let mut d = d.restarted("boot-1");
    assert_eq!(d.step(ARMED + 3.0).priority[0], "reddit.com");
    d.step(T + 3601.0);
    assert!(d.p.lock_order.is_empty());

    // A block that is protected until a date is locked while it isn't running
    // too, and right after it was made.
    let mut d = one(make!(BlockConfig, ..locked(sites()), protect_until: T + 7.0 * DAY));
    d.ok(d.edit(|c| c.websites.extend(many("earlier"))), T);
    d.step(T + 1.0);
    assert!(d.p.lock_order.contains_key("reddit.com"));
    d.ok(Request::start(ID, 60), T + DAY);
    let plan = d.step(T + DAY);
    assert_eq!(plan.priority[0], "reddit.com");
    assert!(plan.priority[1].ends_with(".earlier"));
    assert_ne!(id, ID);
}

#[test]
fn lock_order_is_saved_when_it_changes() {
    let until = T + 7.0 * DAY;
    let twice = locked(block(
        "Twice",
        &["reddit.com", "reddit.com", "news.ycombinator.com"],
    ));
    let mut d = one(make!(BlockConfig, ..twice, protect_until: until));
    let step = |d: &mut Daemon, now| {
        d.config_dirty = false;
        d.step(now);
        let order =
            d.p.lock_order
                .iter()
                .map(|(site, place)| format!("{place} {site}"));
        (
            order.collect::<Vec<_>>().join(", "),
            d.p.next_lock_order,
            d.config_dirty,
        )
    };
    let order = "0 news.ycombinator.com, 1 reddit.com";
    assert_eq!(step(&mut d, T), (order.into(), 2, true));
    assert_eq!(step(&mut d, T + 1.0), (order.into(), 2, false));
    d.ok(
        d.edit(|c| {
            c.websites
                .extend(["alpha.example", "alpha.example"].map(Into::into))
        }),
        T + 2.0,
    );
    assert_eq!(
        step(&mut d, T + 3.0),
        (format!("2 alpha.example, {order}"), 3, true)
    );
    assert_eq!(step(&mut d, until + 1.0), (String::new(), 0, true));
    assert_eq!(step(&mut d, until + 2.0), (String::new(), 0, false));
}

/// What sites of locked blocks come in, then the others by name.
#[test]
fn priority_follows_the_lock_order() {
    let (mut d, _) = running([block("Unlocked", &["z.example", "a.example", "m.example"])]);
    assert_eq!(
        d.step(T + 1.0).priority,
        ["a.example", "m.example", "z.example"]
    );
    assert!(d.p.lock_order.is_empty());
    let (mut d, _) = running([allow_only(block(
        "Only",
        &["z.example", "a.example", "m.example"],
    ))]);
    assert_eq!(
        d.step(T + 1.0).allowed_priority,
        ["a.example", "m.example", "z.example"]
    );

    let (mut d, _) = running([locked(block("Locked", &["zeta.example", "middle.example"]))]);
    assert_eq!(d.step(ARMED).priority, ["middle.example", "zeta.example"]);
    let generation = d.plan_generation;
    let more = ["beta.example", "alpha.example"];
    d.ok(
        d.edit(|c| c.websites.extend(more.map(Into::into))),
        ARMED + 1.0,
    );
    let expected = [
        "middle.example",
        "zeta.example",
        "alpha.example",
        "beta.example",
    ];
    assert_eq!(d.step(ARMED + 2.0).priority, expected);
    assert_eq!(d.plan_generation, generation + 1);

    // Saved places can be the same or as high as possible.
    let sites = ["z", "m", "d", "b", "c"].map(|name| format!("{name}.example"));
    let places = |parent: &[(&str, u64)]| {
        let places = sites.iter().cloned().zip([0, 1, 2, 2, u64::MAX]);
        let parent = parent
            .iter()
            .map(|&(site, place)| (site.to_string(), place));
        Arc::new(places.chain(parent).collect::<BTreeMap<_, _>>())
    };
    let all = make!(BlockConfig, name: "Locked", websites: sites.to_vec(), lock: LockKind::Strict);
    let (mut d, _) = running([all.clone(), block("Unlocked", &["e.example", "a.example"])]);
    d.p.lock_order = places(&[]);
    d.plan_dirty = true;
    let expected = ["z", "m", "b", "d", "a", "c", "e"].map(|name| format!("{name}.example"));
    assert_eq!(d.step(ARMED).priority, expected);

    // Sites under one that only the locked block allows have no place.
    let with = |more: &[&str]| {
        let mut config = allow_only(all.clone());
        config
            .websites
            .extend(more.iter().map(|site| site.to_string()));
        config
    };
    let unlocked = with(&["a.parent.example", "e.parent.example"]);
    let unlocked = make!(BlockConfig, ..unlocked, lock: LockKind::None);
    let (mut d, _) = running([with(&["parent.example"]), unlocked]);
    d.p.lock_order = places(&[("parent.example", 3)]);
    d.plan_dirty = true;
    let expected = ["z", "m", "b", "d", "a.parent", "c", "e.parent"];
    assert_eq!(
        d.step(ARMED).allowed_priority,
        expected.map(|name| format!("{name}.example"))
    );
}

#[test]
fn plan_is_rebuilt_only_when_something_changes() {
    /// Whether the plan is a new one, and whether it blocks.
    fn step(d: &mut Daemon, now: f64) -> (bool, bool) {
        let generation = d.plan_generation;
        let before = d.step(now);
        assert!(d.plan_generation <= generation + 1);
        // The next tick uses it again.
        assert!(Arc::ptr_eq(&before, &d.step(now + 0.5)));
        (
            d.plan_generation > generation,
            before.domains.contains("reddit.com"),
        )
    }
    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::Random, random_length: 10, allowance_minutes: 10,
    ));
    assert_eq!(step(&mut d, T), (true, false));
    d.ok(Request::start(ID, 60), T + 1.0);
    assert_eq!(step(&mut d, T + 1.0), (true, true));
    d.ok(
        d.edit(|c| c.websites.push("news.ycombinator.com".into())),
        T + 2.0,
    );
    assert_eq!(step(&mut d, T + 2.0), (true, true));
    assert!(d.step(T + 2.0).domains.contains("news.ycombinator.com"));
    d.ok(Request::take_break(ID, 5), T + 3.0);
    assert_eq!(step(&mut d, T + 3.0), (true, false));
    d.ok(Request::end_break(ID), T + 4.0);
    assert_eq!(step(&mut d, T + 4.0), (true, true));
    d.ok(d.set(|s| s.https_filter = true), T + 5.0);
    assert_eq!(step(&mut d, T + 5.0), (true, true));
    assert!(d.step(T + 5.0).https_filter);
    d.ok(Request::Freeze { minutes: 1 }, T + 6.0);
    assert_eq!(step(&mut d, T + 6.0), (true, true));
    assert!(d.step(T + 6.0).frozen);
    assert_eq!(step(&mut d, T + 70.0), (true, true));
    assert!(!d.step(T + 70.0).frozen);
    let typed = d.type_text(InSettings, T + 71.0);
    assert_eq!(step(&mut d, typed), (true, true));
    assert!(d.p.lock_order.is_empty());
    let typed = d.type_text(InSession, typed + 1.0);
    d.ok(Request::stop(ID), typed + 1.0);
    assert_eq!(step(&mut d, typed + 1.0), (true, false));
    let id = d.id(Request::create(sites()), typed + 2.0);
    assert_eq!(step(&mut d, typed + 2.0), (true, false));
    d.ok(Request::delete(id), typed + 3.0);
    assert_eq!(step(&mut d, typed + 3.0), (true, false));

    // A schedule and breaks change it too.
    let mut d = one(make!(
        BlockConfig, ..sites(), schedule: window_around_t(), schedule_enabled: true,
        break_every: 25, break_length: 5,
    ));
    let start = T - 3600.0;
    for (minutes, expected) in [
        (-1.0, (true, false)),
        (0.0, (true, true)),
        (24.9, (false, true)),
        (25.1, (true, false)),
        (30.1, (true, true)),
        (121.0, (true, false)),
    ] {
        assert_eq!(step(&mut d, start + minutes * 60.0), expected, "{minutes}");
    }
}

#[test]
fn many_websites_do_not_slow_down_ticks() {
    let large = |name: &str, n| {
        let websites = numbered(n, |i| format!("site-{i}.{name}.example"));
        except(
            make!(BlockConfig, name: name, websites: websites),
            &["allowed.example"],
        )
    };
    let (mut d, _) = running([large("a", 5_000), large("b", 5_000)]);
    d.ok(Request::create(large("idle", 2_000)), T);
    let plan = d.step(T + 1.0);
    let started = std::time::Instant::now();
    for i in 0..50 {
        assert!(Arc::ptr_eq(&plan, &d.step(T + 2.0 + i as f64)));
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(250),
        "{elapsed:?}"
    );
}

/// A change of the schedule counts at once, also for a break that ends within a
/// planned window.
#[test]
fn schedules_follow_the_block() {
    let monday = T - minute_of_week(T) * 60.0;
    let at = |hour: f64| monday + hour * 3600.0;
    let mut d = one(make!(
        BlockConfig, ..block("Deep", &["reddit.com"]), schedule: [[540, 600], [660, 720]],
        schedule_enabled: true, allowance_minutes: 60, break_every: 25, break_length: 5,
    ));
    d.step(at(9.0));
    let paused = at(9.0) + 1080.0;
    let pause = || Request::take_break(ID, 10);
    d.refuse(pause(), paused - EXIT_COOLDOWN_SECONDS, Cooldown);
    d.ok(pause(), paused);
    let now = at(9.0) + 1500.0;
    d.step(now);
    assert_eq!(d.event("block_warning").title, "Deep resumes soon");
    let later = |c: &mut BlockConfig| c.schedule = vec![[780, 840]];
    d.refuse(d.edit(later), now + 1.0, Cooldown);
    let now = now + 1.0 + EXIT_COOLDOWN_SECONDS;
    d.ok(d.edit(later), now);
    d.step(now + 1.0);
    assert!(!d.block(now + 1.0).active && d.block(at(13.5)).active);
}

#[test]
fn domains_know_their_block() {
    let first = block("Morning Focus", &["reddit.com", "news.ycombinator.com"]);
    let first = make!(BlockConfig, ..first, allowance_minutes: 10);
    let mut d = one(first);
    d.ok(Request::start(ID, 30), T);
    let meta = |d: &mut Daemon, site: &str| {
        let meta = d.step(T + 1.0).domain_meta[site].clone();
        (
            meta.block_name,
            meta.unblock_at.unwrap() - T,
            meta.break_available,
        )
    };
    let morning = ("Morning Focus".to_string(), 1800.0, true);
    assert_eq!(meta(&mut d, "reddit.com"), morning);
    assert_eq!(meta(&mut d, "news.ycombinator.com"), morning);
    // The block that lasts longest counts.
    let id = d.id(
        Request::create(locked(block("Deep Sprint", &["reddit.com"]))),
        T,
    );
    d.ok(Request::start(id, 90), T);
    assert_eq!(
        meta(&mut d, "reddit.com"),
        ("Deep Sprint".into(), 5400.0, false)
    );
    assert_eq!(meta(&mut d, "news.ycombinator.com"), morning);
}

#[test]
fn only_what_all_blocks_allow_is_allowed() {
    let research = locked(block(
        "Research",
        &["docs.rs", "rust-lang.org", "github.com"],
    ));
    let strict = block(
        "StrictResearch",
        &["sub.docs.rs", "rust-lang.org", "github.com"],
    );
    let (mut d, [first, second, _]) = running([
        make!(BlockConfig, ..allow_only(research), allowance_minutes: 10),
        allow_only(strict),
        block("NoGitHub", &["github.com"]),
    ]);
    d.p.settings = make!(Settings, block_doh: false, https_filter: false);
    let plan = d.step(ARMED);
    // It needs these whatever the settings say.
    assert!(plan.block_doh && plan.https_filter);
    assert!(plan.domains.contains("github.com"));
    // The one of a locked block comes first.
    assert_eq!(plan.allowed_priority, ["rust-lang.org", "sub.docs.rs"]);

    // Each list knows its block.
    let expected = [
        (
            &first,
            "Research",
            true,
            ["docs.rs", "github.com", "rust-lang.org"],
        ),
        (
            &second,
            "StrictResearch",
            false,
            ["github.com", "rust-lang.org", "sub.docs.rs"],
        ),
    ];
    assert_eq!(plan.allow_domains.len(), 2);
    for (list, (id, name, break_available, domains)) in plan.allow_domains.iter().zip(expected) {
        assert_eq!((&list.block_id, list.rules.len()), (id, 3));
        assert!(
            domains
                .iter()
                .all(|site| list.rules.iter().any(|rule| rule == site))
        );
        let meta = make!(
            BlockMeta, block_id: id.clone(), block_name: name, unblock_at: Some(T + 3600.0),
            break_available: break_available
        );
        assert_eq!(list.meta, meta);
    }
}

#[test]
fn a_blocked_site_under_an_allowed_one_stays_blocked() {
    let (mut d, _) = running([
        allow_only(block("AllowParent", &["example.com", "docs.rs"])),
        block("DenySubdomain", &["bad.example.com"]),
    ]);
    let plan = d.step(T + 1.0);
    assert_eq!(plan.priority, ["bad.example.com"]);
    assert_eq!(plan.allowed_priority, ["docs.rs", "example.com"]);

    let allowlists = plan
        .allow_domains
        .iter()
        .map(|allow| AllowlistRule::new(&allow.block_id, &allow.rules, &allow.meta));
    let rules = crate::webfilter::WebRules {
        blocked: plan.domains.iter().cloned().collect(),
        allowlists: allowlists.collect(),
    };
    for (site, blocked) in [
        ("example.com", false),
        ("good.example.com", false),
        ("bad.example.com", true),
        ("deep.bad.example.com", true),
        ("other.org", true),
    ] {
        assert_eq!(rules.is_blocked(site), blocked, "{site}");
    }

    let chrome = chromium_policy(plan.browser_rules());
    assert_eq!(
        chrome["URLBlocklist"],
        json!(["http://*", "https://*", "bad.example.com"])
    );
    let exceptions = json!(["docs.rs", "example.com", "localhost", "127.0.0.1", "[::1]"]);
    assert_eq!(chrome["URLAllowlist"], exceptions);

    // Firefox's exceptions win, so the parent's subdomains can't be one.
    let [blocked, exceptions] = firefox(&plan);
    has(
        &blocked,
        &[
            "*://*/*",
            "*://bad.example.com/*",
            "*://*.bad.example.com/*",
        ],
    );
    has(
        &exceptions,
        &["*://example.com/*", "*://docs.rs/*", "*://*.docs.rs/*"],
    );
    assert!(!exceptions.contains(&"*://*.example.com/*".to_string()));
}

#[test]
fn a_block_that_blocks_nothing_cannot_start_or_warn() {
    let excepted = except(
        block("", &["example.com", "sub.example.com"]),
        &["example.com"],
    );
    for (config, nothing) in [
        (allow_only(BlockConfig::default()), false),
        (make!(BlockConfig, app_mode: AppMode::Allow), false),
        // It still blocks VPNs.
        (
            make!(BlockConfig, ..excepted.clone(), lock: LockKind::Hardcore),
            false,
        ),
        (excepted, true),
    ] {
        let hardcore = config.lock == LockKind::Hardcore;
        let start = START - 600.0;
        let weekly = weekly(config.lock);
        let mut d = one(make!(
            BlockConfig, ..config, name: "Focus", schedule: weekly.schedule,
            schedule_enabled: true,
        ));
        if !hardcore {
            assert_eq!(d.block_counts.values().collect::<Vec<_>>(), [&(0, 0)]);
        }
        assert_eq!(d.blocks_nothing(&d.p.blocks[0]), nothing);
        d.step(start + 300.0);
        assert_eq!(d.count("block_warning"), usize::from(!nothing));
        assert_eq!(d.handle(Request::start(ID, 10), start + 350.0).ok, !nothing);
        // Without the counts it's found out anew.
        d.block_counts.clear();
        assert_eq!(d.blocks_nothing(&d.p.blocks[0]), nothing);
    }
}

#[test]
fn block_pages_have_messages_and_links() {
    let own = make!(
        BlockConfig, ..block("Block Two", &["c.example"]), block_message: "Finish the PR",
        redirect_url: "https://docs.example.com",
    );
    let mut d = Daemon::fresh();
    let blocks = [
        block("Block Zero", &["a.example"]),
        block("Block One", &["b.example"]),
        own,
    ];
    let ids = blocks.map(|config| d.id(Request::create(config), T));
    let mut pages = |message: &str, now: f64| {
        let page = make!(
            Settings, block_message: message, block_quotes: ["Quote One", "Quote Two"],
            redirect_url: "https://tasks.example.com"
        );
        d.ok(Request::set_settings(page), now);
        for id in &ids {
            d.ok(Request::start(id, 30), now);
        }
        let plan = d.step(now + 1.0);
        ["a.example", "b.example", "c.example"].map(|site| {
            let meta = &plan.domain_meta[site];
            format!(
                "{} {}",
                meta.message.as_ref().unwrap(),
                meta.redirect_url.as_ref().unwrap()
            )
        })
    };
    let own = "Finish the PR https://docs.example.com";
    let quotes = ["Quote One", "Quote Two"].map(|text| format!("{text} https://tasks.example.com"));
    assert_eq!(pages("", T), [&quotes[0], &quotes[1], own]);
    // A message for all comes before quotes.
    let general = "Global reminder https://tasks.example.com";
    assert_eq!(
        pages("Global reminder", T + 1860.0),
        [general, general, own]
    );
}

#[test]
fn only_browsers_can_block_a_part_of_a_site() {
    let sites = [
        "news.ycombinator.com",
        "https://www.youtube.com/shorts",
        "reddit.com/r/*/top",
        "youtube.com",
    ];
    let (mut d, _) = running([except(block("Focus", &sites), &["youtube.com/@mitocw"])]);
    let plan = d.step(T + 1.0);
    assert!(plan.domains.iter().eq(["news.ycombinator.com"]));
    let rules = [
        "news.ycombinator.com",
        "youtube.com",
        "youtube.com/shorts",
        "reddit.com/r/*/top",
    ];
    has(&plan.browser_priority, &rules);
    assert_eq!(plan.browser_exceptions, ["youtube.com/@mitocw"]);

    let chrome = chromium_policy(plan.browser_rules());
    let list = |value: &Value| -> Vec<String> { serde_json::from_value(value.clone()).unwrap() };
    has(&list(&chrome["URLBlocklist"]), &rules[1..]);
    has(&list(&chrome["URLAllowlist"]), &["youtube.com/@mitocw"]);
    let [blocked, exceptions] = firefox(&plan);
    for rule in [
        "youtube.com/*",
        "youtube.com/shorts*",
        "reddit.com/r/*/top*",
    ] {
        has(
            &blocked,
            &[&format!("*://{rule}"), &format!("*://*.{rule}")],
        );
    }
    has(
        &exceptions,
        &["*://youtube.com/@mitocw*", "*://*.youtube.com/@mitocw*"],
    );

    // The same for a subdomain with a rule of its own.
    let study = except(
        block("Study", &["example.com", "docs.example.com"]),
        &["docs.example.com/a"],
    );
    let (mut d, _) = running([study]);
    let plan = d.step(T + 1.0);
    assert_eq!(plan.browser_exceptions, ["docs.example.com/a"]);
    assert!(plan.domains.is_empty() && plan.domain_meta.is_empty());
    has(&plan.browser_priority, &["example.com", "docs.example.com"]);
}

#[test]
fn vpns_have_no_exceptions_and_own_rules_come_first() {
    let vpn = lists::get(HARDCORE_LIST).unwrap().websites[0];
    let largest = lists::LISTS
        .iter()
        .max_by_key(|list| list.websites.len())
        .unwrap();
    let own = block("Hardcore", &["example.com", "zzz-youtube.com/shorts"]);
    let exceptions = [
        &format!("{vpn}/login"),
        &format!("sub.{vpn}/login"),
        "example.com/allowed",
    ];
    let (mut d, _) = running([make!(
        BlockConfig, ..except(own, &exceptions), lock: LockKind::Hardcore, lists: [largest.id],
    )]);
    let plan = d.step(T + 1.0);
    assert!(plan.domains.contains(vpn) && !plan.domains.contains("example.com"));
    assert_eq!(plan.browser_exceptions, ["example.com/allowed"]);
    has(
        &plan.browser_priority[..2],
        &["example.com", "zzz-youtube.com/shorts"],
    );
}

#[test]
fn an_exception_counts_only_if_no_other_block_blocks_it() {
    let youtube = except(block("Study", &["youtube.com"]), &["youtube.com/@mitocw"]);
    let (mut d, _) = running([youtube]);
    let plan = d.step(T + 1.0);
    assert!(plan.domains.is_empty() && plan.domain_meta.is_empty());
    assert_eq!(plan.browser_exceptions, ["youtube.com/@mitocw"]);
    let id = d.id(Request::create(block("Hard Focus", &["youtube.com"])), T);
    d.ok(Request::start(id, 60), T + 2.0);
    let plan = d.step(T + 3.0);
    assert!(plan.domains.contains("youtube.com") && plan.domain_meta.contains_key("youtube.com"));
    assert!(plan.browser_exceptions.is_empty());

    let active = |blocks: &[BlockConfig], lists: &[CustomList]| {
        path_exceptions(&blocks.iter().collect::<Vec<_>>(), lists).join(" ")
    };
    // One that no block needs isn't active either.
    let study = except(
        block("Study", &["youtube.com", "reddit.com"]),
        &[
            "youtube.com/@mitocw",
            "reddit.com/r/rust",
            "unblocked.example/path",
        ],
    );
    let strict = block("Strict", &["youtube.com"]);
    assert_eq!(active(&[study, strict], &[]), "reddit.com/r/rust");

    // Exceptions under a blocked part of a site.
    let paths = except(
        block("Paths", &["example.com/docs", "reddit.com/r/*/top"]),
        &[
            "sub.example.com/docs/guide",
            "sub.example.com/other",
            "old.reddit.com/r/rust/top/week",
        ],
    );
    let docs = block("Docs", &["example.com/docs"]);
    let both = "old.reddit.com/r/rust/top/week sub.example.com/docs/guide";
    assert_eq!(active(std::slice::from_ref(&paths), &[]), both);
    let broader = except(docs.clone(), &["example.com/docs/guide"]);
    assert_eq!(active(&[paths.clone(), broader], &[]), both);
    assert_eq!(
        active(&[paths, docs], &[]),
        "old.reddit.com/r/rust/top/week"
    );

    // Own lists count, and a site that another block allows as a whole.
    let news = make!(CustomList, id: "custom-news", name: "News", websites: ["news.example.org"]);
    let study = except(
        make!(BlockConfig, ..block("Study", &["example.com"]), lists: ["custom-news"]),
        &[
            "docs.example.com/a",
            "blog.example.com/post",
            "news.example.org/tech",
        ],
    );
    let strict = except(
        block("Docs", &["docs.example.com", "example.com"]),
        &["blog.example.com"],
    );
    assert_eq!(
        active(&[study, strict], &[news]),
        "blog.example.com/post news.example.org/tech"
    );
}

#[test]
fn sites_with_exceptions_are_left_to_browsers() {
    let kept = ["other.example.com", "sub.docs.example.com", "unrelated.org"];
    let moved = ["docs.example.com", "example.com"];
    let exceptions = ["docs.example.com/a", "docs.example.com/b"];
    let all = except(block("Docs", &[&kept[..], &moved].concat()), &exceptions);
    let (mut d, _) = running([all]);
    let plan = d.step(T + 1.0);
    assert!(plan.domains.iter().eq(&kept) && plan.domain_meta.keys().eq(&kept));
    assert!(plan.browser_rule_meta.keys().eq(&moved));
    assert_eq!(plan.browser_priority.len(), 5);
    assert_eq!(plan.browser_exceptions, exceptions);
}

#[test]
fn a_running_coach_session_follows_the_strictness_in_the_settings() {
    use deepwork_core::coach::{CoachSessionSetup, CoachStrictness, CoachTabEvent};

    let mut d = Daemon::fresh();
    let setup = CoachSessionSetup {
        intent: "Thesis".into(),
        duration_minutes: 30,
        ..CoachSessionSetup::default()
    };
    d.ok(Request::StartCoachSession { setup }, T);
    let on_reddit = |d: &mut Daemon, seconds: std::ops::Range<u32>| {
        for now in seconds.map(|s| T + f64::from(s)) {
            let event = CoachTabEvent {
                domain: "reddit.com".into(),
                ..CoachTabEvent::default()
            };
            d.handle(Request::ExtensionCoachTabEvent { event }, now);
            d.tick_coach(now, 1.0, true, None);
        }
        let status = d.coach_status(T).expect("a session");
        status.pending_intervention.is_some()
    };
    // It would ask after 210 seconds, and strictly after 105.
    assert!(!on_reddit(&mut d, 0..120));
    d.ok(d.set(|s| s.coach_strictness = CoachStrictness::Strict), T);
    assert!(on_reddit(&mut d, 120..121));
}

#[test]
fn coach_stage3_hard_blocks_merge_into_plan_and_clear_on_session_stop() {
    use deepwork_core::coach::{
        CoachActionKind, CoachConfig, CoachSessionSetup, CoachTabEvent, TabEventKind,
    };

    let mut d = Daemon::fresh();
    d.set_coach(crate::coach::CoachRuntime::with_config(CoachConfig {
        grace_seconds: 5.0,
        stage1_drift_seconds: 10.0,
        stage2_drift_seconds: 15.0,
        snooze_expiry_grace_seconds: 5.0,
        ..CoachConfig::default()
    }));

    let resp = d.handle(
        Request::StartCoachSession {
            setup: CoachSessionSetup {
                intent: "Thesis Exposé".into(),
                workflow_tag: Some("writing".into()),
                duration_minutes: 30,
                block_ids: vec![],
            },
        },
        T,
    );
    assert!(resp.ok, "{resp:?}");

    let on_reddit = Request::ExtensionCoachTabEvent {
        event: CoachTabEvent {
            tab_id: 5,
            domain: "www.reddit.com".into(),
            url: Some("https://www.reddit.com/r/all".into()),
            title: "Reddit".into(),
            browser: Some("Chrome".into()),
            version: Some("0.5.0".into()),
            event_kind: TabEventKind::Activated,
        },
    };
    d.handle(on_reddit.clone(), T);

    // Advance past Stage 2 friction.
    let mut now = T + 1.0;
    for _ in 0..18 {
        d.tick_coach(now, 1.0, true, None);
        now += 1.0;
    }
    let nudge_id = d
        .coach_status(now)
        .and_then(|c| c.pending_intervention)
        .expect("stage 2 active")
        .id;

    // Snooze for 1 minute, then stay actively on Reddit past snooze expiry -> Stage 3 Hard Block.
    let snooze = d.handle(
        Request::CoachAction {
            intervention_id: nudge_id,
            action: CoachActionKind::Snooze { minutes: 1 },
        },
        now,
    );
    assert!(snooze.ok, "{snooze:?}");

    now += 61.0;
    d.handle(on_reddit, now);
    for _ in 0..6 {
        d.tick_coach(now, 1.0, true, None);
        now += 1.0;
    }

    let plan = d.step(now);
    assert!(plan.domains.contains("reddit.com"));
    assert_eq!(plan.domain_meta["reddit.com"].block_name, "Focus Coach");
    assert!(plan.browser_priority.iter().any(|r| r == "reddit.com"));
    let ext = d.extension_state(now, Some("chrome"), Some("0.5.0"));
    assert!(ext.active);
    assert!(ext.blocked_rules.iter().any(|r| r == "reddit.com"));

    // Stopping Coach session immediately removes the ephemeral Stage 3 hard block.
    let stop = d.handle(Request::StopCoachSession, now + 1.0);
    assert!(stop.ok, "{stop:?}");
    let plan_after = d.step(now + 2.0);
    assert!(!plan_after.domains.contains("reddit.com"));
}

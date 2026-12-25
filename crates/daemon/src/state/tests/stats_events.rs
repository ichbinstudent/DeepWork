use super::*;
use crate::platform::BlockedWebsiteCounts;

/// The title and text of each event since `seq`, as the app gets them.
fn events(d: &mut Daemon, since: u64) -> Vec<(String, String, String)> {
    let answer = d.ok(Request::Events { since }, T);
    let events: Vec<Event> = serde_json::from_value(answer).unwrap();
    let texts = events.into_iter().map(|e| (e.kind, e.title, e.body));
    texts.collect()
}

fn refusal(host: &str, meta: Option<&BlockMeta>) -> SiteBlockEvent {
    SiteBlockEvent {
        host: host.into(),
        meta: meta.cloned(),
    }
}

/// These blocked sites, and `overflow` more.
fn blocked(
    domains: impl IntoIterator<Item = (String, u32)>,
    overflow: u32,
) -> BlockedWebsiteCounts {
    let domains = domains.into_iter().map(|(domain, n)| ((domain, None), n));
    make!(BlockedWebsiteCounts, domains: domains.collect::<BTreeMap<_, _>>(), overflow: overflow)
}

/// What has to be saved: settings, state or statistics.
fn dirty(d: &mut Daemon) -> [bool; 3] {
    let dirty = [d.config_dirty, d.runtime_dirty, d.stats_dirty];
    (d.config_dirty, d.runtime_dirty, d.stats_dirty) = (false, false, false);
    dirty
}

const STATS_ONLY: [bool; 3] = [false, false, true];

#[test]
fn kills_are_counted() {
    let mut d = Daemon::fresh();
    d.record_kills(T, vec![("steam".into(), "Games".into()); 2]);
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.blocked_apps, 2);
    assert_eq!(day.apps["steam"], 2);
    assert_eq!(events(&mut d, 0).len(), 2);
    assert_eq!(events(&mut d, 1).len(), 1);
}

#[test]
fn only_changed_statistics_are_saved() {
    let mut d = one(with_lock(sites(), LockKind::None));
    dirty(&mut d);
    d.step(T);
    assert_eq!(dirty(&mut d), [false; 3]);
    d.ok(Request::start(ID, 10), T);
    dirty(&mut d);
    d.step(T + 1.0);
    assert_eq!(dirty(&mut d), STATS_ONLY);

    // Old days go.
    let mut idle = Daemon::fresh();
    let days = (0..405).map(|i| (today_key(T - i as f64 * DAY), DayStats::default()));
    idle.step(T);
    dirty(&mut idle);
    idle.p.stats.extend(days);
    idle.step(T);
    assert_eq!(dirty(&mut idle), STATS_ONLY);
}

#[test]
fn blocked_websites_are_counted() {
    const MOST: u32 = MAX_STATS_WEBSITES_PER_DAY as u32;
    let mut d = Daemon::fresh();
    for nothing in [blocked([], 0), blocked([("reddit.com".into(), 0)], 0)] {
        d.record_website_blocks(T, nothing);
        assert_eq!(dirty(&mut d), [false; 3]);
        assert!(d.p.stats.is_empty());
    }

    // Only so many sites of a day are listed; the others are counted.
    let many = (0..MOST).map(|i| (format!("site-{i:03}.example"), 1));
    d.record_website_blocks(T, blocked(many, 0));
    assert_eq!(dirty(&mut d), STATS_ONLY);
    let more = [("other.example".into(), 5), ("site-000.example".into(), 3)];
    d.record_website_blocks(T, blocked(more, 0));
    d.record_website_blocks(T, blocked([], 42));
    assert_eq!(dirty(&mut d), STATS_ONLY);
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.websites.len(), MAX_STATS_WEBSITES_PER_DAY);
    assert!(!day.websites.contains_key("other.example"));
    assert_eq!(day.websites["site-000.example"], 4);
    assert_eq!(day.blocked_websites, MOST + 50);
    assert_eq!(d.restarted("boot-1").p.stats, d.p.stats);

    // Those of a block count for it and its session as well.
    let mut d = one(with_lock(sites(), LockKind::None));
    d.ok(Request::start(ID, 30), T);
    d.step(T);
    d.record_website_blocks(
        T + 1.0,
        BlockedWebsiteCounts {
            domains: [(("docs.example".into(), Some(ID.into())), 2)].into(),
            overflow: 500,
            overflow_by_block: counted([(ID, 500)]),
        },
    );
    let day = &d.p.stats[&today_key(T)];
    assert_eq!(day.blocked_websites, 502);
    assert_eq!(day.blocks[ID].blocked_websites, 502);
    assert_eq!(d.sessions[0].blocked_count, 502);
}

#[test]
fn refused_sites_become_events() {
    let mut d = Daemon::fresh();
    let focus = make!(
        BlockMeta, block_name: "Deep Focus", unblock_at: Some(T + 1800.0), break_available: true,
    );
    // The strictest of two blocks counts.
    let mut both = focus.clone();
    both.merge(&make!(BlockMeta, block_name: "Study", unblock_at: Some(T + 3600.0)));
    let message = make!(
        BlockMeta, block_name: "Deep Focus", unblock_at: Some(T + 1800.0),
        message: Some("Ship the milestone!".into()),
    );
    d.record_site_blocks(
        T,
        vec![
            refusal("reddit.com", Some(&focus)),
            refusal("example.com", None),
            refusal("social.example", Some(&both)),
            refusal("x.com", Some(&message)),
        ],
    );
    let (half, hour) = (format_time(T + 1800.0), format_time(T + 3600.0));
    let expected = [
        (
            "reddit.com",
            format!("Blocked by “Deep Focus” · unblocks in 30 min ({half}) · break available"),
        ),
        ("example.com", "Blocked by DeepWork.".into()),
        (
            "social.example",
            format!("Blocked by “Study” · unblocks in 1 h ({hour})"),
        ),
        (
            "x.com",
            format!("Blocked by “Deep Focus” · unblocks in 30 min ({half})\nShip the milestone!"),
        ),
    ];
    let expected =
        expected.map(|(host, body)| ("site_blocked".into(), format!("{host} is blocked"), body));
    assert_eq!(events(&mut d, 0), expected);

    // Only the last ones are kept.
    let burst = (0..MAX_EVENTS + 25).map(|i| refusal(&format!("site{i}.example"), None));
    d.record_site_blocks(T, burst.collect());
    let events = events(&mut d, 0);
    assert_eq!(events.len(), MAX_EVENTS);
    let last = format!("site{}.example is blocked", MAX_EVENTS + 24);
    assert_eq!(events.last().unwrap().1, last);
}

#[test]
fn changes_of_a_block_name_it() {
    let mut d = one(make!(
        BlockConfig, ..sites(), lock: LockKind::Strict, allowance_minutes: 30,
    ));
    let steps = [
        (0.0, Some(Request::start(ID, 20)), "block_started"),
        (2.0, Some(Request::take_break(ID, 5)), "break_started"),
        (4.0, Some(Request::end_break(ID)), "break_ended"),
        (1500.0, None, "block_ended"),
    ];
    for (after, request, kind) in steps {
        if let Some(request) = request {
            d.ok(request, T + after);
        }
        d.step(T + after + 1.0);
        let event = d.event(kind);
        assert_eq!(event.block_id.as_deref(), Some(ID));
        assert_eq!(event.block_name.as_deref(), Some("Social"));
    }

    let mut d = one(limited(sites(), 1));
    d.rt().usage_used.insert(today_key(T), 60.0);
    d.step(T + 1.0);
    let event = d.event("usage_limit_reached");
    assert_eq!(event.block_id.as_deref(), Some(ID));
    assert_eq!(event.block_name.as_deref(), Some("Social"));

    // Two at once have numbers of their own.
    let blocks = [Block::new(sites()), Block::new(sites())];
    let ids = blocks.clone().map(|block| block.id);
    let mut d = Daemon::booted("boot-1", make!(Persisted, blocks: blocks));
    for id in ids {
        d.ok(Request::start(id, 10), T);
    }
    d.step(T);
    let started = d.events.iter().map(|e| (e.seq, e.kind.as_str()));
    assert_eq!(
        started.collect::<Vec<_>>(),
        [(1, "block_started"), (2, "block_started")]
    );
}

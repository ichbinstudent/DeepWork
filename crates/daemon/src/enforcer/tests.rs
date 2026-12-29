use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use deepwork_core::protocol::WebsiteAllowlistCoverage;
use deepwork_core::testing::{TempDir, temp_dir};

use super::*;
use crate::browser::tests::{Procs, Store, sites};
use crate::browser::{ChromiumFlavor, Layout};
use crate::platform::{NetGuard, System, WindowGuard};
use crate::procs::Proc;
use crate::webfilter::BlockMeta;

#[derive(Default, Clone)]
struct FakeSystem {
    hosts: PathBuf,
    cut: Arc<Mutex<BTreeSet<IpAddr>>>,
    flushes: Arc<AtomicUsize>,
    locks: Arc<AtomicUsize>,
    lock_error: Arc<Mutex<Option<String>>>,
}

impl System for FakeSystem {
    fn hosts_file(&self) -> Option<PathBuf> {
        Some(self.hosts.clone())
    }

    fn flush_dns(&self) {
        self.flushes.fetch_add(1, SeqCst);
    }

    fn cut_connections(&self, ips: &[IpAddr]) {
        self.cut.lock().unwrap().extend(ips);
    }

    fn can_lock_screen(&self) -> bool {
        true
    }

    fn lock_screen(&self) -> Result<(), String> {
        self.locks.fetch_add(1, SeqCst);
        self.lock_error.lock().unwrap().clone().map_or(Ok(()), Err)
    }
}

#[derive(Default, Clone)]
struct FakeNet {
    rules: Arc<Mutex<Vec<WebRules>>>,
    hidden: Arc<Mutex<Vec<Vec<String>>>>,
}

impl NetGuard for FakeNet {
    fn supported(&self) -> NetWant {
        NetWant {
            doh: true,
            filter: true,
            tunnels: true,
        }
    }

    fn apply(&mut self, _want: NetWant) {}

    fn set_blocked(&mut self, rules: WebRules, _meta: HashMap<String, BlockMeta>) {
        self.rules.lock().unwrap().push(rules);
    }

    fn hide_names(&mut self, names: Vec<String>) {
        self.hidden.lock().unwrap().push(names);
    }

    fn status(&self) -> NetStatus {
        NetStatus::default()
    }

    fn cleanup(&mut self) {}
}

/// Closes a window for each rule.
#[derive(Clone)]
struct FakeWindows(Arc<AtomicBool>);

impl WindowGuard for FakeWindows {
    fn available(&self) -> bool {
        self.0.load(SeqCst)
    }

    fn close_matching(&mut self, rules: &[(String, String)]) -> Vec<WindowClose> {
        let rules = rules.iter().cloned();
        let title = "ESPN Sports";
        rules
            .map(|(rule, block)| WindowClose {
                title: title.into(),
                rule,
                block,
            })
            .collect()
    }
}

/// Answers lookups, once nobody holds `closed`.
#[derive(Default)]
struct Dns {
    closed: Mutex<()>,
    asked: Mutex<BTreeSet<String>>,
    now: AtomicUsize,
    most: AtomicUsize,
}

/// The address of a website.
fn ip(name: &str) -> IpAddr {
    let sum = name
        .bytes()
        .fold(7u8, |sum, b| sum.wrapping_mul(31).wrapping_add(b));
    [203, 0, 113, sum].into()
}

impl Dns {
    fn look_up(&self, name: &str) -> Vec<IpAddr> {
        self.asked.lock().unwrap().insert(name.into());
        self.most
            .fetch_max(self.now.fetch_add(1, SeqCst) + 1, SeqCst);
        if !name.contains("fast") {
            drop(self.closed.lock().held());
        }
        self.now.fetch_sub(1, SeqCst);
        let mut ips: Vec<IpAddr> = vec![ip(name)];
        ips.extend(["127.0.0.1", "0.0.0.0", "::1", "::"].map(|ip| ip.parse::<IpAddr>().unwrap()));
        ips.retain(|_| !name.starts_with("www."));
        ips
    }
}

struct Test {
    dir: TempDir,
    system: FakeSystem,
    dns: Arc<Dns>,
    enforcer: Enforcer,
}

const LOCALHOST: &str = "127.0.0.1 localhost\n";

impl Test {
    /// Looking up websites takes at most `time`.
    fn new(time: Duration, edit: impl FnOnce(&mut Platform)) -> Self {
        let dir = temp_dir();
        fs::create_dir(dir.join("state")).unwrap();
        let system = FakeSystem {
            hosts: dir.join("hosts"),
            ..Default::default()
        };
        fs::write(&system.hosts, LOCALHOST).unwrap();
        let mut platform = Platform::test(system.clone());
        edit(&mut platform);
        let dns: Arc<Dns> = Arc::default();
        let lookup = Arc::clone(&dns);
        let lookup: LookupFn = Arc::new(move |name| lookup.look_up(name));
        let enforcer = Enforcer::with_lookup(platform, &Options::test(&dir), lookup, time);
        Self {
            dir,
            system,
            dns,
            enforcer,
        }
    }

    /// Without waiting for lookups.
    fn quick(edit: impl FnOnce(&mut Platform)) -> Self {
        Self::new(Duration::ZERO, edit)
    }

    /// Returns how often the hosts file was changed.
    fn apply(&mut self, plan: &Plan) -> usize {
        self.enforcer.apply(plan);
        self.system.flushes.load(SeqCst)
    }

    /// Apply `plan` until `done`.
    #[track_caller]
    fn until(&mut self, plan: &Plan, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
            self.enforcer.apply(plan);
        }
    }

    fn hosts(&self) -> String {
        String::from_utf8_lossy(&fs::read(&self.system.hosts).unwrap()).into_owned()
    }

    /// Whether the hosts file has all of these.
    fn hides(&self, names: &str) -> bool {
        let hosts = self.hosts();
        names
            .split(' ')
            .all(|name| hosts.contains(&format!("0.0.0.0 {name}\n")))
    }

    fn cut(&self) -> Vec<IpAddr> {
        self.system.cut.lock().unwrap().iter().copied().collect()
    }

    /// Time for the next look at the files.
    fn later(&mut self) {
        let before = Instant::now().checked_sub(CHECK_EVERY * 2).unwrap();
        self.enforcer.hosts.checked = before;
        self.enforcer.policies_checked = before;
    }
}

/// Blocks websites, and encrypted DNS with `+doh`.
fn plan(text: &str) -> Plan {
    let priority: Vec<String> = sites(&text.replace("+doh", "")).blocked;
    let domains = priority.iter().cloned().collect();
    Plan {
        domains,
        priority,
        block_doh: text.contains("+doh"),
        ..Plan::default()
    }
}

const SLOW: Duration = Duration::from_secs(5);

/// Blocking starts right away: the lookups that are needed to cut connections
/// go on in the background, and the hosts file waits for them a moment.
#[test]
fn slow_lookups_dont_hold_up_a_block() {
    let mut test = Test::new(SLOW, |_| {});
    let dns = Arc::clone(&test.dns);
    let closed = dns.closed.lock().unwrap();
    let names: Vec<String> = (0..200).map(|i| format!("d{i:03}.example")).collect();
    let mut many = plan(&(names.join(" ") + " +doh"));
    many.frozen = true;
    assert_eq!(test.apply(&many), 0);
    assert_eq!(test.system.locks.load(SeqCst), 1, "frozen right away");
    assert_eq!(test.apply(&many), 0);
    assert!(test.enforcer.hosts_wait.is_some());
    assert_eq!(test.hosts(), LOCALHOST);
    drop(closed);
    test.until(&many, |test| test.enforcer.hosts_wait.is_none());

    // Then everything is written at once.
    assert!(test.hides("d000.example d100.example d199.example dns.google"));
    assert_eq!(test.apply(&many), 1);
    // Only the first ones are looked up, a few at a time.
    assert!(dns.most.load(SeqCst) <= LOOKUP_WORKERS);
    let asked = dns.asked.lock().unwrap();
    assert_eq!(asked.len(), MAX_LOOKUPS * 2);
    assert!(asked.contains("d099.example") && asked.contains("www.d099.example"));
    assert!(!asked.contains("d100.example"));
    assert!(test.cut().contains(&ip("d099.example")));
}

#[test]
fn connections_are_cut_as_soon_as_an_address_is_known() {
    let mut test = Test::new(SLOW, |_| {});
    let dns = Arc::clone(&test.dns);
    let closed = dns.closed.lock().unwrap();
    let plan = plan("fast.example slow.example");
    test.apply(&plan);
    test.until(&plan, |test| !test.cut().is_empty());
    // Not this computer's own addresses.
    assert_eq!(test.cut(), [ip("fast.example")]);
    assert!(test.enforcer.hosts_wait.is_some());
    drop(closed);
    test.until(&plan, |test| test.enforcer.hosts_wait.is_none());
    let mut both = ["fast.example", "slow.example"].map(ip);
    both.sort();
    assert_eq!(test.cut(), both);
    assert!(test.hides("fast.example slow.example"));
}

#[test]
fn lookups_that_take_too_long_are_given_up() {
    let time = Duration::from_millis(80);
    let mut test = Test::new(time, |_| {});
    let dns = Arc::clone(&test.dns);
    let _closed = dns.closed.lock().unwrap();
    assert_eq!(test.apply(&plan("stalled.example")), 0);
    thread::sleep(time);
    assert_eq!(test.apply(&plan("stalled.example")), 1);
    assert!(test.hides("stalled.example"));
}

#[test]
fn the_end_of_a_block_ends_its_lookups() {
    for cleanup in [false, true] {
        let mut test = Test::new(SLOW, |_| {});
        let original = b"127.0.0.1 localhost\n10.0.0.2 caf\xe9\n";
        fs::write(&test.system.hosts, original).unwrap();
        let first = plan("keep.example");
        test.apply(&first);
        test.until(&first, |test| test.enforcer.hosts_wait.is_none());
        assert!(test.hides("keep.example"));
        test.system.cut.lock().unwrap().clear();

        let dns = Arc::clone(&test.dns);
        let closed = dns.closed.lock().unwrap();
        assert_eq!(test.apply(&plan("keep.example new.example")), 1, "waiting");
        assert!(test.enforcer.hosts_wait.is_some());
        test.system.cut.lock().unwrap().clear();
        if cleanup {
            test.enforcer.cleanup().unwrap();
        } else {
            assert_eq!(test.apply(&Plan::default()), 2);
        }
        assert_eq!(fs::read(&test.system.hosts).unwrap(), original);
        assert!(test.enforcer.hosts_wait.is_none());
        // Its answers don't count any more.
        drop(closed);
        thread::sleep(Duration::from_millis(30));
        test.apply(&Plan::default());
        assert!(test.cut().is_empty());
    }
}

#[test]
fn new_websites_replace_the_lookups_before() {
    let mut test = Test::new(SLOW, |_| {});
    let dns = Arc::clone(&test.dns);
    let closed = dns.closed.lock().unwrap();
    let mut names = String::new();
    for i in 0..15 {
        names += &format!("batch{i}.example ");
        test.apply(&plan(&names));
    }
    let last = plan(&(names + "latest.example"));
    test.apply(&last);
    drop(closed);
    test.until(&last, |test| test.enforcer.hosts_wait.is_none());
    assert!(test.cut().contains(&ip("latest.example")) && test.hides("latest.example"));
    assert!(dns.most.load(SeqCst) <= LOOKUP_WORKERS);
    // The threads end with it.
    drop(test);
    while Arc::strong_count(&dns) > 1 {
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_hosts_file_follows_the_plan_and_heals() {
    let mut test = Test::quick(|_| {});
    let hosts = test.system.hosts.clone();
    // Nothing of ours: the file isn't touched, whatever is in it.
    let original = b"127.0.0.1 localhost\n10.0.0.2 caf\xe9 # Latin-1 \xff\n";
    fs::write(&hosts, original).unwrap();
    assert_eq!(test.apply(&Plan::default()), 0);
    assert_eq!(fs::read(&hosts).unwrap(), original);
    assert!(!test.enforcer.hosts.sync(false).unwrap());

    assert_eq!(test.apply(&plan("a.example")), 1);
    assert!(test.hides("a.example") && !test.hides("dns.google"));
    assert_eq!(test.apply(&plan("a.example +doh")), 2);
    assert!(test.hides("a.example dns.google"));
    assert!(fs::read(&hosts).unwrap().starts_with(original));
    let plan_b = plan("b.example +doh");
    assert_eq!(test.apply(&plan_b), 3);
    assert!(test.hides("b.example dns.google") && !test.hides("a.example"));

    // While nobody changes it, it isn't even read.
    let section = std::mem::take(&mut test.enforcer.hosts.section);
    assert!(!test.enforcer.hosts.sync(false).unwrap());
    test.enforcer.hosts.section = section;
    test.later();
    assert_eq!(test.apply(&plan_b), 3);

    // Somebody takes our part out, or the whole file.
    fs::write(&hosts, "10.0.0.1 nas\n").unwrap();
    assert_eq!(test.apply(&plan_b), 3, "not looked at yet");
    test.later();
    assert_eq!(test.apply(&plan_b), 4);
    assert!(test.hides("b.example") && test.hosts().starts_with("10.0.0.1 nas\n"));
    fs::remove_file(&hosts).unwrap();
    test.later();
    assert_eq!(test.apply(&plan_b), 5);
    assert!(test.hides("b.example"));

    fs::write(&hosts, original).unwrap();
    for _ in 0..2 {
        test.later();
        test.apply(&plan_b);
        assert!(test.hides("b.example"), "again after a cleanup, too");
        test.enforcer.cleanup().unwrap();
        assert_eq!(fs::read(&hosts).unwrap(), original);
    }
}

#[test]
fn names_in_the_hosts_file_are_hidden_from_other_lookups() {
    let net = FakeNet::default();
    let hidden = Arc::clone(&net.hidden);
    let mut test = Test::quick(|p| p.net = Some(Box::new(net)));
    test.apply(&plan("b.example a.example +doh"));
    test.apply(&plan("b.example a.example +doh"));
    test.apply(&plan(""));
    let hidden = hidden.lock().unwrap();
    let [names, last] = &hidden[..] else {
        panic!("not only when something changes: {hidden:?}");
    };
    let at = |name: &str| names.iter().position(|n| n == name).unwrap();
    assert!(at("dns.google") < at("b.example"));
    assert!(at("m.b.example") < at("www.a.example"), "{names:?}");
    assert!(last.is_empty());
    let mut test = Test::quick(|_| {});
    test.apply(&plan("b.example a.example +doh"));
    assert!(test.hides(&names.join(" ")));
}

#[test]
fn the_web_filter_gets_changed_rules() {
    let net = FakeNet::default();
    let rules = Arc::clone(&net.rules);
    let mut test = Test::quick(|p| p.net = Some(Box::new(net)));
    let name = "Docs Focus";
    let mut meta = make!(BlockMeta, block_name: name, unblock_at: Some(7e9), break_available: true);
    let domains = BTreeSet::from(["docs.rs".to_string()]);
    let mut plan = plan("bad.example");
    for (break_available, updates) in [(true, 1), (true, 1), (false, 2)] {
        meta.break_available = break_available;
        plan.allow_domains = vec![deepwork_core::protocol::ExtensionAllowlist {
            block_id: "allow".into(),
            rules: domains.iter().cloned().collect(),
            meta: meta.clone(),
        }];
        test.apply(&plan);
        let rules = rules.lock().unwrap();
        assert_eq!(rules.len(), updates);
        let allowed = domains.iter().cloned().collect();
        let expected = AllowlistRule {
            id: "allow".into(),
            domains: allowed,
            meta: meta.clone(),
        };
        assert_eq!(rules[updates - 1].allowlists, [expected]);
        assert!(rules[updates - 1].blocked.contains("bad.example"));
    }
    assert!(test.enforcer.drain_blocked_websites().is_empty());
}

const CHROMIUM: &[ChromiumFlavor] = &[ChromiumFlavor {
    name: "Chrome",
    dir: "/etc/chrome",
    markers: &[],
}];

fn all_browsers(store: &Store) -> Option<Layout> {
    Some(Layout {
        chromium: CHROMIUM,
        chromium_store: Some(Box::new(store.clone())),
        firefox: Some(("/etc/firefox/policies.json", &[])),
    })
}

fn text(file: &Path) -> String {
    fs::read_to_string(file).unwrap_or_default()
}

#[test]
fn browser_policies_change_with_the_plan_and_are_retried_and_healed() {
    let store = Store::default();
    let applied = || store.applied.lock().unwrap().len();
    let mut test = Test::quick(|p| p.browsers = all_browsers(&store));
    let files = ["etc/chrome/deepwork.json", "etc/firefox/policies.json"];
    let files = files.map(|file| test.dir.join(file));
    let has = |site: &str| files.iter().all(|file| text(file).contains(site));

    // One of them fails: the others are written, and it's tried again.
    store.fail.store(true, SeqCst);
    let first = Arc::new(plan("a.example"));
    test.enforcer.apply_shared(&first);
    let status = test.enforcer.browser_policy_status();
    assert_eq!(
        status.error.as_deref(),
        Some("chromium policy store: injected store error")
    );
    assert!(status.firefox_restart_required && has("a.example"));
    store.fail.store(false, SeqCst);
    for _ in 0..3 {
        test.enforcer.apply_shared(&first);
        assert_eq!(applied(), 2);
        assert_eq!(test.enforcer.browser_policy_status().error, None);
    }

    // The hosts file alone changes, then the websites.
    test.apply(&plan("a.example +doh"));
    assert!(test.hides("dns.google"));
    test.enforcer.apply_shared(&first);
    assert!(!test.hides("dns.google"));
    assert_eq!(applied(), 2);
    let second = Arc::new(plan("a.example b.example"));
    test.enforcer.apply_shared(&second);
    assert_eq!(applied(), 3);
    assert!(has("b.example") && test.hides("b.example"));

    // Files that somebody changes are only looked at now and then.
    for change in [
        |file: &Path| fs::write(file, "{}").unwrap(),
        |file: &Path| fs::remove_file(file).unwrap(),
    ] {
        files.iter().for_each(|file| change(file));
        fs::write(&test.system.hosts, LOCALHOST).unwrap();
        let before = applied();
        test.enforcer.apply_shared(&second);
        assert!(!has("b.example") && applied() == before);
        test.later();
        test.enforcer.apply_shared(&second);
        assert!(has("b.example") && test.hides("b.example") && applied() == before + 1);
    }

    // The same plan is applied again after a cleanup.
    test.enforcer.cleanup().unwrap();
    assert!(!has("b.example") && !test.hides("b.example"));
    test.enforcer.apply_shared(&second);
    assert!(has("b.example") && test.hides("b.example"));
}

#[test]
fn a_restarted_firefox_is_noticed() {
    let procs = Procs::default();
    let firefox = |pid: u32| vec![make!(Proc, pid: pid, comm: "firefox")];
    *procs.running.lock().unwrap() = firefox(4242);
    let mut test = Test::quick(|p| {
        p.browsers = all_browsers(&Store::default());
        p.processes = Some(Box::new(procs.clone()));
    });
    let mut check = |later: bool, restart: bool, lists: usize| {
        if later {
            test.later();
        }
        procs.lists.store(0, SeqCst);
        test.apply(&plan("a.example"));
        let status = test.enforcer.browser_policy_status();
        assert_eq!(status.firefox_restart_required, restart);
        assert_eq!(procs.lists.load(SeqCst), lists);
    };
    check(false, true, 1);
    check(false, true, 0);
    check(true, true, 1);
    *procs.running.lock().unwrap() = firefox(5353);
    check(true, false, 1);
    check(true, false, 0);
}

#[test]
fn capabilities_tell_which_browsers_are_covered() {
    let caps = |browsers: Option<Layout>| {
        let caps = Test::quick(|p| p.browsers = browsers)
            .enforcer
            .capabilities();
        let any = caps.chromium_policies || caps.firefox_policies;
        assert_eq!((caps.browser_policies, caps.website_allowlist), (any, any));
        assert!(!caps.website_allowlist_network && !caps.https_filter);
        assert_eq!(
            caps.website_allowlist_coverage() == WebsiteAllowlistCoverage::BrowserOnly,
            any
        );
        (caps.chromium_policies, caps.firefox_policies)
    };
    assert_eq!(caps(None), (false, false));
    let all = || all_browsers(&Store::default()).unwrap();
    assert_eq!(
        caps(Some(Layout {
            chromium: &[],
            chromium_store: None,
            ..all()
        })),
        (false, true)
    );
    assert_eq!(
        caps(Some(Layout {
            chromium: &[],
            ..all()
        })),
        (true, true)
    );
}

#[test]
fn closed_windows_are_reported_once_in_a_while() {
    let available = Arc::new(AtomicBool::new(true));
    let windows = FakeWindows(Arc::clone(&available));
    let mut test = Test::quick(|p| p.windows = Some(Box::new(windows)));
    let rules = vec![("*sports*".to_string(), "Focus".to_string())];
    let plan = Plan {
        window_titles: rules,
        ..Plan::default()
    };
    let mut closes = |plan: &Plan| {
        let closed = test.enforcer.apply(plan).window_closes;
        assert!(closed.iter().all(|window| window.title == "ESPN Sports"));
        closed.len()
    };
    assert_eq!([closes(&plan), closes(&plan)], [1, 0]);
    // Another block starts it again.
    assert_eq!([closes(&Plan::default()), closes(&plan)], [0, 1]);
    assert!(test.enforcer.capabilities().window_titles);
    available.store(false, SeqCst);
    assert!(!test.enforcer.capabilities().window_titles);
}

#[test]
fn blocked_apps_and_windows_can_be_left_open() {
    let running = Procs::default();
    let app = make!(Proc, pid: 7, comm: "steam", exe: "/usr/bin/steam", start_time: 1);
    running.running.lock().unwrap().push(app);
    let mut test = Test::quick(|p| {
        p.windows = Some(Box::new(FakeWindows(Arc::new(AtomicBool::new(true)))));
        p.processes = Some(Box::new(running));
    });
    let rule = |what: &str| vec![(what.to_string(), "Focus".to_string())];
    let plan = Plan {
        apps: make!(AppRules, block: rule("steam")),
        window_titles: rule("*sports*"),
        ..Plan::default()
    };
    for keeps in [true, false] {
        test.enforcer.keep_apps = keeps;
        let outcome = test.enforcer.apply(&plan);
        assert_eq!(outcome.kills.is_empty(), keeps);
        assert_eq!(outcome.window_closes.is_empty(), keeps);
    }
}

#[test]
fn errors_from_locking_the_screen_are_reported_when_they_change() {
    let mut test = Test::quick(|_| {});
    let frozen = Plan {
        frozen: true,
        ..Plan::default()
    };
    let error = |test: &Test, text: Option<&str>| {
        *test.system.lock_error.lock().unwrap() = text.map(Into::into);
    };
    let locks = |test: &mut Test, plan: &Plan, expected: usize| {
        test.apply(plan);
        assert_eq!(test.system.locks.load(SeqCst), expected);
        test.enforcer.last_lock_error.clone()
    };
    error(&test, Some("no locker"));
    assert_eq!(locks(&mut test, &frozen, 1).as_deref(), Some("no locker"));
    assert_eq!(locks(&mut test, &frozen, 1).as_deref(), Some("no locker"));
    let mut report = |text: &str| {
        test.enforcer
            .record_lock_result(Err(text.into()))
            .map(str::to_string)
    };
    assert_eq!(report("no locker"), None);
    assert_eq!(
        report("loginctl failed").as_deref(),
        Some("loginctl failed")
    );

    error(&test, None);
    test.enforcer.last_lock = Instant::now().checked_sub(LOCK_EVERY);
    assert_eq!(locks(&mut test, &frozen, 2), None);
    assert!(
        test.enforcer
            .record_lock_result(Err("no locker".into()))
            .is_some()
    );

    // A new freeze locks right away.
    assert_eq!(locks(&mut test, &Plan::default(), 2), None);
    error(&test, Some("still broken"));
    assert_eq!(
        locks(&mut test, &frozen, 3).as_deref(),
        Some("still broken")
    );
}

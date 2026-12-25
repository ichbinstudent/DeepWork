use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use deepwork_core::model::domain_matches;
use deepwork_core::testing::{TempDir, rows, temp_dir};

use super::*;

/// [`Rules`] of a test.
#[derive(Default, Clone, PartialEq, Debug)]
pub(crate) struct Sites {
    pub blocked: Vec<String>,
    pub allowed: Option<Vec<String>>,
    pub exceptions: Vec<String>,
}

/// Rules from a list of websites: `+site` is one of the only ones that are
/// allowed (`+`: none are), `!site` is an exception.
pub(crate) fn sites(text: &str) -> Sites {
    let mut sites = Sites::default();
    for word in text.split_whitespace() {
        if let Some(site) = word.strip_prefix('+') {
            let allowed = sites.allowed.get_or_insert_default();
            allowed.extend((!site.is_empty()).then(|| site.to_string()));
        } else if let Some(site) = word.strip_prefix('!') {
            sites.exceptions.push(site.to_string());
        } else {
            sites.blocked.push(word.to_string());
        }
    }
    sites
}

impl Sites {
    pub(crate) fn rules(&self) -> Rules<'_> {
        Rules {
            blocked: &self.blocked,
            allowed: self.allowed.as_deref(),
            exceptions: &self.exceptions,
        }
    }
}

/// `n` websites: `a0000.example`, …
pub(crate) fn many(letter: char, n: usize) -> Vec<String> {
    (0..n).map(|i| format!("{letter}{i:04}.example")).collect()
}

fn strings(list: &Value) -> Vec<&str> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(Value::as_str).collect()
}

/// The lists of blocked and of open patterns that Firefox gets.
fn firefox(original: &Value, rules: Rules) -> ([Vec<String>; 2], usize) {
    let (policy, suppressed) = firefox_policy(original, original, rules, false);
    let filter = &policy["policies"]["WebsiteFilter"];
    let lists = ["Block", "Exceptions"].map(|name| {
        let list = strings(&filter[name]).into_iter();
        let list = list.map(|p| p.strip_prefix("*://").unwrap_or(p).to_string());
        list.filter(|p| !p.contains("localhost") && p != "127.0.0.1/*" && p != "[::1]/*")
            .collect()
    });
    (lists, suppressed)
}

const FIREFOX: &str = "/etc/firefox/policies/policies.json";
const CHROMIUM: &[ChromiumFlavor] = &[
    ChromiumFlavor {
        name: "Chrome",
        dir: "/etc/opt/chrome",
        markers: &[],
    },
    ChromiumFlavor {
        name: "Chromium",
        dir: "/etc/chromium",
        markers: &[],
    },
];

/// Policies in an empty folder.
struct Test {
    dir: TempDir,
    policies: Policies,
    procs: Procs,
}

/// Running programs, and how often somebody asked for them.
#[derive(Default, Clone)]
pub(crate) struct Procs {
    pub running: Arc<Mutex<Vec<Proc>>>,
    pub lists: Arc<AtomicUsize>,
}

impl ProcessTable for Procs {
    fn list(&self) -> Vec<Proc> {
        self.lists.fetch_add(1, SeqCst);
        self.running.lock().unwrap().clone()
    }

    fn terminate(&self, _processes: &[Proc], _force: bool) {}
}

#[derive(Default, Clone)]
pub(crate) struct Store {
    pub applied: Arc<Mutex<Vec<Vec<String>>>>,
    pub fail: Arc<AtomicBool>,
}

impl PolicyStore for Store {
    fn apply(&self, rules: Rules) -> io::Result<()> {
        self.applied.lock().unwrap().push(rules.blocked.to_vec());
        let failed = Err(io::Error::other("injected store error"));
        if self.fail.load(SeqCst) {
            failed
        } else {
            Ok(())
        }
    }

    fn browser_names(&self) -> Vec<String> {
        vec!["Edge".into()]
    }
}

impl Test {
    fn new(chromium: &'static [ChromiumFlavor], store: Option<Store>) -> Self {
        let dir = temp_dir();
        fs::create_dir(dir.join("state")).unwrap();
        let chromium_store = store.map(|store| Box::new(store) as _);
        let layout = Layout {
            chromium,
            chromium_store,
            firefox: Some((FIREFOX, &[])),
        };
        let policies = Policies::new(layout, dir.to_path_buf(), dir.join("state"), true);
        Self {
            dir,
            policies,
            procs: Procs::default(),
        }
    }

    fn try_apply(&self, rules: &str) -> Result<BrowserPolicyStatus, String> {
        let result = self.policies.apply(sites(rules).rules(), false, None);
        result
            .map(|()| self.policies.status())
            .map_err(|e| e.to_string())
    }

    #[track_caller]
    fn apply(&self, rules: &str) -> BrowserPolicyStatus {
        self.try_apply(rules).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(match name {
            "firefox" => &FIREFOX[1..],
            "chrome" => "etc/opt/chrome/deepwork.json",
            "chromium" => "etc/chromium/deepwork.json",
            "backup" => "state/firefox-policies.orig.json",
            other => other,
        })
    }

    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    /// The `policies` of Firefox.
    fn firefox(&self) -> Value {
        let mut file: Value = serde_json::from_str(&self.text("firefox")).unwrap_or_default();
        file["policies"].take()
    }

    fn write(&self, name: &str, text: impl ToString) {
        fs::write(self.path(name), text.to_string()).unwrap();
    }

    fn stamps(&self) -> [Option<FileStamp>; 3] {
        ["firefox", "chrome", "chromium"].map(|name| file_stamp(&self.path(name)))
    }

    /// Set the running programs: `id@start`, a Firefox unless it says
    /// `:program`, with `<parent` if another one started it.
    fn run(&self, programs: &str) {
        let programs = programs.split_whitespace().map(|program| {
            let (program, parent) = program.split_once('<').unwrap_or((program, "1"));
            let (program, exe) = program.split_once(':').unwrap_or((program, "/lib/firefox"));
            let (pid, start) = program.split_once('@').unwrap();
            let [pid, start, parent] = [pid, start, parent].map(|n| n.parse::<u32>().unwrap());
            make!(Proc, pid: pid, start_time: u64::from(start), ppid: parent, exe: exe)
        });
        *self.procs.running.lock().unwrap() = programs.collect();
    }

    /// Apply while programs run. Returns whether Firefox has to restart: for
    /// the block, and to get rid of an old one.
    fn restart(&self, rules: &str, by_extension: bool) -> (bool, bool) {
        let rules = sites(rules);
        self.policies
            .apply(rules.rules(), by_extension, Some(&self.procs))
            .unwrap();
        let status = self.policies.status();
        let state = status
            .browsers
            .iter()
            .find(|b| b.name == "Firefox")
            .unwrap()
            .state;
        assert_eq!(state == RestartRequired, status.firefox_restart_required);
        (
            status.firefox_restart_required,
            self.policies.waits_for_firefox(),
        )
    }
}

/// So that a file written now gets another time than before.
fn later() {
    std::thread::sleep(std::time::Duration::from_millis(20));
}

#[test]
fn chromium_gets_the_rules_as_they_are() {
    // Allowlists block everything else, but not this computer.
    let table = "
        reddit.com/r/*/top youtube.com/shorts youtube.com | reddit.com/r/*/top youtube.com youtube.com/shorts | -
        youtube.com youtube.com/watch/bad !youtube.com/watch | youtube.com youtube.com/watch/bad | youtube.com/watch
        +rust-lang.org +docs.rs | http://* https://* | docs.rs rust-lang.org localhost 127.0.0.1 [::1]
        + | http://* https://* | localhost 127.0.0.1 [::1]
        youtube.com/shorts +youtube.com | http://* https://* youtube.com/shorts | youtube.com localhost 127.0.0.1 [::1]";
    for [rules, blocked, open] in rows(table) {
        let policy = chromium_policy(sites(rules).rules());
        assert_eq!(
            strings(&policy["URLBlocklist"]).join(" "),
            blocked,
            "{rules}"
        );
        let list = policy
            .get("URLAllowlist")
            .map(|list| strings(list).join(" "));
        assert_eq!(list.as_deref().unwrap_or("-"), open, "{rules}");
        assert_eq!(policy["DnsOverHttpsMode"], "off");
        assert_eq!(policy["BuiltInDnsClientEnabled"], false);
    }
}

/// Firefox looks at the exceptions first, so they can't cover anything that is
/// blocked.
#[test]
fn firefox_exceptions_never_open_what_is_blocked() {
    let table = "
        youtube.com !youtube.com/@mitocw | youtube.com/@mitocw* *.youtube.com/@mitocw* | 0
        bad.example.com +example.com +notexample.com | example.com/* notexample.com/* *.notexample.com/* | 1
        deep.sub.work.org +work.org | work.org/* | 1
        blocked.org +blocked.org +child.blocked.org +docs.rs | docs.rs/* *.docs.rs/* | 0
        youtube.com/shorts +youtube.com +docs.rs | docs.rs/* *.docs.rs/* | 1
        m.youtube.com/shorts +youtube.com | youtube.com/* | 1
        youtube.com youtube.com/watch/bad !youtube.com/watch !youtube.com/@x | youtube.com/@x* *.youtube.com/@x* | 1
        youtube.com m.youtube.com/watch/bad !youtube.com/watch !youtube.com/@x | youtube.com/@x* *.youtube.com/@x* youtube.com/watch* | 1
        reddit.com reddit.com/r/*/top !reddit.com/r/all | | 1";
    for [rules, open, suppressed] in rows(table) {
        let rules = sites(rules);
        let ([blocked, exceptions], count) = firefox(&json!({}), rules.rules());
        assert_eq!(exceptions.join(" "), open, "{rules:?}");
        assert_eq!(count.to_string(), suppressed, "{rules:?}");
        assert_eq!(blocked.contains(&"*/*".into()), rules.allowed.is_some());
        for pattern in rules.blocked.iter().flat_map(|rule| firefox_patterns(rule)) {
            assert!(blocked.contains(&pattern[4..].to_string()), "{pattern}");
        }
    }
    for (rule, expected) in [
        ("example.com", ["*://example.com/*", "*://*.example.com/*"]),
        ("a.b/shorts", ["*://a.b/shorts*", "*://*.a.b/shorts*"]),
        ("a.b/r/*", ["*://a.b/r/*", "*://*.a.b/r/*"]),
    ] {
        assert_eq!(firefox_patterns(rule), expected);
    }
    let (policy, _) = firefox_policy(&Value::Null, &Value::Null, sites("+").rules(), false);
    let local = [
        "*://localhost/*",
        "*://127.0.0.1/*",
        "*://[::1]/*",
        "*://*.localhost/*",
    ];
    assert_eq!(
        policy["policies"]["WebsiteFilter"]["Exceptions"],
        json!(local)
    );
}

/// What [`add_firefox_exceptions`] adds, by comparing everything.
fn plain_exceptions(rules: Rules) -> (Vec<String>, usize) {
    let mut patterns = Vec::new();
    let mut suppressed = 0;
    for rule in first(
        rules.allowed.unwrap_or(rules.exceptions),
        FIREFOX_MAX_ENTRIES,
    ) {
        let host = website_rule_host(rule);
        let mut above = Vec::new();
        let mut below = Vec::new();
        for blocked in rules.blocked {
            let at = website_rule_host(blocked);
            above.extend(domain_matches(host, at).then_some(blocked));
            below.extend((at != host && domain_matches(at, host)).then_some(blocked));
        }
        if rules.allowed.is_some() && above.iter().any(|b| website_rule_covered_by(rule, b)) {
            continue;
        }
        if above
            .iter()
            .any(|b| website_rule_has_narrower_conflict(rule, b))
        {
            suppressed += 1;
            continue;
        }
        let [on_host, subdomains] = firefox_patterns(rule);
        patterns.push(on_host);
        if below.iter().any(|b| website_rule_overlaps(rule, b)) {
            suppressed += 1;
        } else {
            patterns.push(subdomains);
        }
    }
    (patterns, suppressed)
}

#[test]
fn firefox_exceptions_are_the_same_as_when_comparing_everything() {
    let hosts =
        "a.example m.a.example api.a.example v2.api.a.example b.org s.b.org d.s.b.org c.net";
    let paths = " /watch /watch/bad /shorts /r/* /r/*/top /r/all /r/all/top /a*b /a/x/b /docs";
    let pool: Vec<String> = hosts
        .split(' ')
        .flat_map(|host| paths.split(' ').map(move |path| format!("{host}{path}")))
        .collect();
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize % below
    };
    let mut pick = |most| -> Vec<String> {
        (0..random(most))
            .map(|_| pool[random(pool.len())].clone())
            .collect()
    };
    for _ in 0..80 {
        let mut rules = Sites {
            blocked: pick(28),
            exceptions: pick(24),
            allowed: None,
        };
        for _ in 0..2 {
            let mut exceptions = Patterns::of(&Value::Null, "Exceptions");
            let suppressed = add_firefox_exceptions(&mut exceptions, rules.rules());
            let (expected, count) = plain_exceptions(rules.rules());
            assert_eq!(json!(exceptions.list), json!(expected), "{rules:?}");
            assert_eq!(suppressed, count, "{rules:?}");
            rules.allowed = Some(std::mem::take(&mut rules.exceptions));
        }
    }
}

/// Others' entries stay, whatever they are, and nothing is there twice.
/// Works for long lists too.
#[test]
fn firefox_policies_keep_what_was_there() {
    let filter = json!({
        "Block": [99, "*://d0000.example/*"], "Exceptions": [false, "*://o0010.example/*"],
    });
    let original = json!({"policies": {"DisableTelemetry": true, "WebsiteFilter": filter}});
    let mut rules = Sites {
        blocked: many('d', 49_995),
        ..Default::default()
    };
    let conflicts = "o0000.example o0001.example/shorts m.o0002.example/feed \
                     o0003.example/r/*/top m.o0004.example/watch/bad";
    rules.blocked.extend(sites(conflicts).blocked);
    let mut open = many('o', 1000);
    open[3] += "/r/all";
    open[4] += "/watch";
    rules.allowed = Some(open.clone());
    for exceptions in [false, true] {
        if exceptions {
            open[0] += "/docs";
            rules = Sites {
                exceptions: open.clone(),
                allowed: None,
                ..rules
            };
        }
        let (policy, suppressed) = firefox_policy(&original, &original, rules.rules(), false);
        assert_eq!(suppressed, 4);
        assert_eq!(policy["policies"]["DisableTelemetry"], true);
        assert_eq!(policy["policies"]["DNSOverHTTPS"]["Enabled"], false);
        let filter = &policy["policies"]["WebsiteFilter"];
        for (name, first, twice, most) in [
            (
                "Block",
                json!(99),
                "*://d0000.example/*",
                2 * FIREFOX_MAX_ENTRIES + 2,
            ),
            (
                "Exceptions",
                json!(false),
                "*://o0010.example/*",
                2 * FIREFOX_MAX_ENTRIES + 1,
            ),
        ] {
            assert_eq!(filter[name][0], first);
            assert_eq!(
                strings(&filter[name])
                    .iter()
                    .filter(|p| **p == twice)
                    .count(),
                1
            );
            assert!(filter[name].as_array().unwrap().len() <= most);
        }
        let list = strings(&filter["Exceptions"]).join(" ");
        for (pattern, open) in [
            ("*://o0000.example/docs*", exceptions),
            ("*://o0000.example/*", false),
            ("*://o0001.example/", false),
            ("*://o0002.example/*", true),
            ("*://*.o0002.example/", false),
            ("*://o0003.example/", false),
            ("*://o0004.example/watch*", true),
            ("*://*.o0004.example/", false),
        ] {
            assert_eq!(list.contains(pattern), open, "{pattern}");
        }
    }
    let (policy, _) = firefox_policy(&original, &original, sites("reddit.com").rules(), true);
    let policies = &policy["policies"];
    assert_eq!(
        policies["DNSOverHTTPS"],
        json!({"Enabled": false, "Locked": true})
    );
    assert_eq!(
        policies["WebsiteFilter"], filter,
        "the extension does the blocking"
    );
    // Nothing blocked: the original, encrypted DNS included.
    let own = json!({"policies": {"DNSOverHTTPS": {"Enabled": true}}});
    for original in [original, own] {
        let (during, _) = firefox_policy(&original, &original, sites("a.b").rules(), false);
        assert_ne!(during, original);
        assert_eq!(
            firefox_policy(&during, &original, Rules::default(), false).0,
            original
        );
    }
}

/// Only so many websites fit, and the first ones win.
#[test]
fn lists_keep_the_first_entries_and_count_the_others() {
    let test = Test::new(CHROMIUM, None);
    let idle = test.apply("");
    assert!(idle.browsers.iter().all(|b| b.state == Idle), "{idle:?}");
    let left_out = |status: &BrowserPolicyStatus| {
        assert!(status.error.is_none() && !status.firefox_skipped_non_admin);
        [
            status.chromium_blocked_truncated,
            status.chromium_allowed_truncated,
            status.firefox_blocked_truncated,
            status.firefox_allowed_truncated,
        ]
    };
    assert_eq!(left_out(&idle), [0; 4]);

    let mut rules = Sites {
        blocked: many('b', 1012),
        ..Default::default()
    };
    let check = |rules: &Sites, expected| {
        test.policies.apply(rules.rules(), false, None).unwrap();
        let status = test.policies.status();
        assert_eq!(left_out(&status), expected);
        let states: Vec<_> = status
            .browsers
            .iter()
            .map(|b| (&*b.name, b.state))
            .collect();
        let firefox = ("Firefox", RestartRequired);
        assert_eq!(
            states,
            [("Chrome", Enforcing), ("Chromium", Enforcing), firefox]
        );
        let blocked = strings(&test.firefox()["WebsiteFilter"]["Block"]).join(" ");
        assert!(blocked.contains("*.b0999.") && !blocked.contains("b1000"));
        let policy: Value = serde_json::from_str(&test.text("chrome")).unwrap();
        ["URLBlocklist", "URLAllowlist"].map(|name| strings(&policy[name]).len())
    };
    assert_eq!(check(&rules, [12, 0, 12, 0]), [1000, 0]);
    rules.exceptions = many('e', 1003);
    assert_eq!(check(&rules, [12, 3, 12, 3]), [1000, 1000]);
    // Allowlists need 2 and 3 of the places.
    rules.allowed = Some(many('a', 1005));
    assert_eq!(check(&rules, [14, 8, 12, 5]), [1000, 1000]);
    // Only the pages that are open are left: nothing is blocked.
    rules = Sites {
        exceptions: rules.exceptions,
        ..Default::default()
    };
    test.policies.apply(rules.rules(), false, None).unwrap();
    assert_eq!(test.policies.status(), idle);
}

/// Firefox's file is the user's again as soon as nothing is blocked.
#[test]
fn firefox_policies_are_restored_when_idle() {
    let test = Test::new(&[], None);
    let there = || test.path("firefox").exists();
    test.apply("");
    assert!(!there(), "nothing written while idle");
    test.apply("reddit.com");
    assert!(test.text("firefox").contains("DNSOverHTTPS"));
    test.apply("");
    assert!(!there(), "no file before, none after");

    let mine = r#"{"policies": {"DisableTelemetry": true}}"#;
    test.write("firefox", mine);
    test.apply("reddit.com");
    test.apply("");
    assert_eq!(test.text("firefox"), mine);

    // Policies that someone changes during a block are kept: while it runs
    // (here when its websites change) and when it ends.
    test.apply("reddit.com");
    let mut changed = test.firefox();
    changed["DisableTelemetry"] = json!(false);
    changed["BlockAboutConfig"] = json!(true);
    test.write("firefox", json!({ "policies": changed }));
    test.apply("reddit.com youtube.com");
    assert_eq!(test.firefox()["BlockAboutConfig"], true);
    assert_eq!(strings(&test.firefox()["WebsiteFilter"]["Block"]).len(), 4);
    test.apply("");
    assert_eq!(
        test.firefox(),
        json!({"DisableTelemetry": false, "BlockAboutConfig": true})
    );

    // A file that isn't JSON (someone is editing it) is left alone.
    test.apply("reddit.com");
    test.write("firefox", "{ not json");
    assert!(test.try_apply("youtube.com").is_err());
    test.apply("");
    assert_eq!(test.text("firefox"), "{ not json");
    // Once it's valid again, our settings come out.
    test.write("firefox", mine);
    test.apply("");
    assert_eq!(test.firefox(), json!({"DisableTelemetry": true}));

    // Without a file before, one that others put something in stays.
    fs::remove_file(test.path("firefox")).unwrap();
    test.apply("reddit.com");
    let mut changed = test.firefox();
    changed["DisableTelemetry"] = json!(true);
    test.write("firefox", json!({ "policies": changed }));
    test.apply("");
    assert_eq!(test.firefox(), json!({"DisableTelemetry": true}));
}

#[test]
fn what_was_there_is_read_again_when_it_changes() {
    let test = Test::new(&[], None);
    test.apply("blocked.example");
    assert_eq!(test.text("backup"), "null");
    let before = |site| json!({"policies": {"WebsiteFilter": {"Block": [site]}}}).to_string();
    test.write("backup", before("*://corp.example/*"));
    test.apply("blocked.example");
    let blocked = [
        "*://corp.example/*",
        "*://blocked.example/*",
        "*://*.blocked.example/*",
    ];
    assert_eq!(test.firefox()["WebsiteFilter"]["Block"], json!(blocked));
    test.write("backup", before("*://restored.example/*"));
    test.apply("");
    assert_eq!(test.text("firefox"), before("*://restored.example/*"));
    assert!(!test.path("backup").exists());
}

#[test]
fn files_are_only_written_when_they_change() {
    let test = Test::new(CHROMIUM, None);
    let mut rules = Sites {
        blocked: many('s', CHROMIUM_MAX_ENTRIES + 5),
        ..Default::default()
    };
    let apply = |policies: &Policies, rules: &Sites| {
        later();
        policies.apply(rules.rules(), false, None).unwrap();
        test.stamps()
    };
    let stamps = apply(&test.policies, &rules);
    assert!(stamps.iter().all(Option::is_some));
    assert_eq!(apply(&test.policies, &rules), stamps);
    // Only websites that don't fit anyway are different.
    rules.blocked[CHROMIUM_MAX_ENTRIES + 4] = "new.example".into();
    assert_eq!(apply(&test.policies, &rules), stamps);
    // After a restart of the service.
    let layout = Layout {
        chromium: CHROMIUM,
        chromium_store: None,
        firefox: None,
    };
    let new = Policies::new(layout, test.dir.to_path_buf(), test.dir.join("state"), true);
    assert_eq!(apply(&new, &rules), stamps);

    // Somebody changes files during the block.
    let mut changed = test.firefox();
    changed["BlockAboutConfig"] = json!(true);
    changed.as_object_mut().unwrap().remove("DNSOverHTTPS");
    test.write("firefox", json!({ "policies": changed }));
    let expected = test.text("chrome");
    test.write("chromium", r#"{"URLBlocklist": []}"#);
    // A link may point anywhere: it's replaced, even if the file is right.
    #[cfg(unix)]
    {
        test.write("decoy", &expected);
        fs::remove_file(test.path("chrome")).unwrap();
        std::os::unix::fs::symlink(test.path("decoy"), test.path("chrome")).unwrap();
        assert!(is_untrusted_symlink(&test.path("chrome")));
    }
    apply(&test.policies, &rules);
    assert_eq!(test.firefox()["BlockAboutConfig"], true);
    assert_eq!(test.firefox()["DNSOverHTTPS"]["Enabled"], false);
    for name in ["chrome", "chromium"] {
        assert_eq!(test.text(name), expected);
        assert!(!test.path(name).is_symlink());
    }

    test.apply("");
    assert_eq!(test.firefox(), json!({"BlockAboutConfig": true}));
    assert!(test.stamps()[1..].iter().all(Option::is_none));
}

#[test]
fn one_browser_that_fails_leaves_the_others_alone() {
    let store = Store::default();
    let test = Test::new(CHROMIUM, Some(store.clone()));
    let applied = || store.applied.lock().unwrap().last().unwrap().join(" ");
    let states = || {
        let status = test.policies.status();
        status
            .browsers
            .iter()
            .map(|b| format!("{:?}", b.state))
            .collect::<Vec<_>>()
            .join(" ")
    };
    // A file where Chrome's folder should be.
    let folder = test.dir.join("etc/opt/chrome");
    fs::create_dir_all(folder.parent().unwrap()).unwrap();
    fs::write(&folder, "").unwrap();
    let error = test.try_apply("reddit.com").unwrap_err();
    assert!(error.contains("chrome") && !error.contains(';'), "{error}");
    assert_eq!(states(), "Error Enforcing Enforcing RestartRequired");
    assert_eq!(test.policies.status().error, Some(error));
    assert_eq!(applied(), "reddit.com");

    // The next try writes only what is missing.
    let [firefox, _, chromium] = test.stamps();
    fs::remove_file(&folder).unwrap();
    later();
    test.apply("reddit.com");
    assert!(test.text("chrome").contains("reddit.com"));
    let [firefox_now, _, chromium_now] = test.stamps();
    assert_eq!((firefox_now, chromium_now), (firefox, chromium));

    test.write("firefox", "{ invalid json");
    store.fail.store(true, SeqCst);
    let error = test.try_apply("youtube.com").unwrap_err();
    assert!(error.starts_with("chromium policy store: injected store error; firefox: "));
    assert_eq!(states(), "Enforcing Enforcing Error Error");
    for name in ["chrome", "chromium"] {
        assert!(test.text(name).contains("youtube.com"));
    }
    assert_eq!(applied(), "youtube.com");

    // The same at the end of a block: here a folder that can't be removed.
    store.fail.store(false, SeqCst);
    test.write("firefox", r#"{"policies": {}}"#);
    fs::remove_file(test.path("chrome")).unwrap();
    fs::create_dir_all(test.path("chrome").join("keep")).unwrap();
    let error = test.try_apply("").unwrap_err();
    assert!(error.contains("chrome"), "{error}");
    assert_eq!(states(), "Error Idle Idle Idle");
    assert!(!test.path("chromium").exists() && !test.path("firefox").exists());
    assert_eq!(applied(), "");
}

#[test]
fn a_connected_extension_blocks_instead_of_firefoxs_filter() {
    let test = Test::new(CHROMIUM, None);
    let rules = sites("reddit.com");
    test.policies.apply(rules.rules(), true, None).unwrap();
    assert!(test.text("chrome").contains("reddit.com"));
    assert_eq!(
        test.firefox(),
        json!({"DNSOverHTTPS": {"Enabled": false, "Locked": true}})
    );
    // It blocks new sites without a restart.
    assert!(!test.policies.status().firefox_restart_required);
    let status = test.apply("reddit.com");
    assert!(test.firefox().pointer("/WebsiteFilter/Block").is_some());
    assert!(status.firefox_restart_required);
}

#[test]
fn exceptions_that_firefox_cant_have_are_counted() {
    let test = Test::new(&[], None);
    let rules = "youtube.com/shorts m.example.com/feed +youtube.com +example.com +docs.rs";
    for (rules, count) in [(rules, 2), (rules, 2), ("", 0)] {
        assert_eq!(test.apply(rules).firefox_exceptions_suppressed, count);
    }
}

#[cfg(unix)]
#[test]
fn firefox_in_a_folder_that_anyone_can_change_is_skipped() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir();
    // Also when the tests run as root.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
    let leak = |path: &Path| -> &'static str { path.to_str().unwrap().to_string().leak() };
    let file = leak(&dir.join("policies.json"));
    let firefox = Some((file, &*vec![leak(&dir)].leak()));
    let layout = Layout {
        chromium: &[],
        chromium_store: None,
        firefox,
    };
    let policies = Policies::new(layout, "/".into(), dir.join("state"), false);
    for rules in ["reddit.com", ""] {
        policies.apply(sites(rules).rules(), false, None).unwrap();
        let browser = BrowserEntry {
            name: "Firefox".into(),
            state: SkippedNonAdmin,
        };
        let expected =
            make!(BrowserPolicyStatus, browsers: [browser], firefox_skipped_non_admin: true);
        assert_eq!(policies.status(), expected);
        assert!(!Path::new(file).exists());
    }
}

#[test]
fn sandbox_paths_stay_inside() {
    let layout = Layout {
        chromium: &[],
        chromium_store: None,
        firefox: None,
    };
    let policies = Policies::new(layout, "/sb".into(), "/sb/state".into(), true);
    for (path, expected) in [
        ("/etc/firefox/p.json", "/sb/etc/firefox/p.json"),
        (
            r"C:\Program Files\Firefox\p.json",
            r"/sb/Program Files\Firefox\p.json",
        ),
    ] {
        assert_eq!(policies.path(path), PathBuf::from(expected));
    }
}

#[test]
fn firefox_is_recognized_everywhere() {
    let table = r"
        firefox     | /usr/lib/firefox/firefox
        GeckoMain   | /usr/lib/firefox/firefox-bin
        MainThread  | /usr/lib/firefox/firefox (deleted)
        firefox-esr | /usr/lib/firefox-esr/firefox-esr
        Web Content | /app/lib/firefox/firefox-bin
        firefox     | /snap/firefox/4848/usr/lib/firefox/firefox
        firefox.exe | C:\Program Files\Mozilla Firefox\firefox.exe
        chrome          | /opt/google/chrome/chrome       | no
        firefox-sync    | /usr/bin/firefox-sync-server    | no
        my-firefox-tool | /usr/local/bin/my-firefox-tool  | no";
    for line in table.trim().lines() {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        let mut program = make!(Proc, comm: cells[0], exe: cells[1]);
        assert_eq!(is_firefox_process(&program), cells.len() == 2, "{line}");
        program.privileged = true;
        assert!(!is_firefox_process(&program), "{line}");
    }
    for (id, firefox) in [
        ("org.mozilla.firefox", true),
        ("firefox_firefox", true),
        ("x", false),
    ] {
        assert_eq!(
            is_firefox_process(&make!(Proc, app_id: Some(id.into()))),
            firefox
        );
    }
}

#[test]
fn firefox_has_to_restart_if_it_ran_before_a_change() {
    let test = Test::new(&[], None);
    let required = |rules| test.restart(rules, false).0;
    test.run("10@100:/opt/chrome");
    assert!(!required("a.example"));
    // Nothing to look for in what is running.
    assert!(!required("a.example"));
    assert_eq!(test.procs.lists.load(SeqCst), 1);

    test.run("101@500 102@505");
    assert!(required("a.example b.example"));
    test.run("102@505");
    assert!(required("a.example b.example"), "one of them is left");
    test.run("202@900");
    assert!(!required("a.example b.example"));

    // The restarted one can get the same id.
    assert!(required("a.example b.example c.example"));
    test.run("202@1200");
    assert!(!required("a.example b.example c.example"));
}

#[test]
fn firefox_started_during_a_block_keeps_it_until_restarted() {
    let test = Test::new(&[], None);
    let old_block = |blocked: bool, by_extension: bool| {
        test.restart(if blocked { "example.com" } else { "" }, by_extension)
            .1
    };

    // Running before the block: it never read the policy, even if it opened
    // tabs since.
    test.run("10@100");
    assert!(!old_block(true, false));
    test.run("10@100 11@200<10");
    assert!(!old_block(false, false));

    // Started during the block: told to restart until it did, also when there
    // was another block in between.
    test.run("");
    assert!(!old_block(true, false));
    test.run("20@300 21@301<20");
    assert!(!old_block(true, false));
    assert!(old_block(false, false));
    assert!(old_block(false, false));
    assert!(!old_block(true, false));
    assert!(old_block(false, false));
    test.run("30@400");
    assert!(!old_block(false, false));

    // Nothing to look for any more, so no more looking.
    let lists = test.procs.lists.load(SeqCst);
    assert!(!old_block(false, false));
    assert_eq!(test.procs.lists.load(SeqCst), lists);

    // Started while the extension did the blocking: there was no filter to
    // read. The one from before the extension connected still has it.
    test.run("");
    assert!(!old_block(true, false));
    test.run("40@500");
    assert!(!old_block(true, true));
    test.run("40@500 41@600");
    assert!(!old_block(true, true));
    assert!(old_block(false, false));
    test.run("41@600");
    assert!(!old_block(false, false));
}

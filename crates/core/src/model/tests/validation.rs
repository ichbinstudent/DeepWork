use std::collections::{BTreeSet, HashSet};
use std::ops::ControlFlow;

use super::super::*;
use super::{
    normalize_app, normalize_domain, validate_config, validate_config_at, weakening_reasons,
};
use crate::protocol::Capabilities;
use crate::testing::{changed, rows};

/// Checks a table of what somebody enters and the rule it becomes, which is
/// empty if it's refused.
fn check(normalize: impl Fn(&str) -> Result<String, ValidationError>, table: &str) {
    for [entered, expected] in rows(table) {
        assert_eq!(
            normalize(entered).unwrap_or_default(),
            expected,
            "{entered}"
        );
        let spaces = normalize(&format!(" {entered}\t "));
        assert_eq!(spaces.unwrap_or_default(), expected, "{entered}");
    }
}

/// Checks a table of rules or addresses, one of which is for the other or not.
fn check_pairs(matches: impl Fn(&str, &str) -> bool, table: &str) {
    for [a, b, expected] in rows(table) {
        assert_eq!(matches(a, b), expected == "yes", "{a} {b}");
    }
}

fn block(fields: &str) -> BlockConfig {
    changed(&BlockConfig::default(), fields)
}

/// Checks a table of changes to a block, and why they make it weaker.
fn check_changes(old: &str, changes: &str) {
    let old = validate_config(block(old)).unwrap();
    for [change, reasons] in rows(changes) {
        let new = validate_config(changed(&old, change)).unwrap();
        assert_eq!(
            weakening_reasons(&old, &new, false).join(", "),
            reasons,
            "{change}"
        );
    }
}

/// Whatever is accepted as a website or app can't break out of the
/// hosts file, a policy file or the registry.
#[test]
fn accepted_rules_are_safe() {
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move |max: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % max as u64) as usize
    };
    let mut pieces: Vec<&str> =
        "a Z 0 - . *. www. https:// / ? # @ : \" ' \\ < & % ü é 例 😀 com x-- localhost 127.0.0.1 ::1"
            .split(' ')
            .collect();
    pieces.extend([" ", "\n", "\r", "\t", "\0"]);
    for _ in 0..20_000 {
        let raw: String = (0..next(12)).map(|_| pieces[next(pieces.len())]).collect();
        if let Ok(domain) = normalize_domain(&raw) {
            let is_safe =
                |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-".contains(c);
            assert!(domain.chars().all(is_safe), "{raw:?} {domain:?}");
        }
        if let Ok(app) = normalize_app(&raw) {
            assert!(!app.contains(['\n', '\0']), "{raw:?} {app:?}");
        }
    }
}

#[test]
fn domains_are_normalized() {
    let table = "
        https://www.Reddit.com/r/rust?x=1                  | reddit.com
        *.youtube.com                                      | youtube.com
        news.ycombinator.com:443                           | news.ycombinator.com
        www.co                                             | www.co
        HTTPS://user:pass@WWW.Sub.Example.COM:8443/a?b=1#c | sub.example.com
        ..*.*.WWW.Example.ORG..                            | example.org
        localhost                                          |
        bad_domain.com                                     |
        1.2.3.4                                            |
        example.123                                        |
        -leading.example.com                               |
        trailing-.example.com                              |
        empty..label.com                                   |
                                                           |";
    check(normalize_domain, table);
    for (length, ok) in [(63, true), (64, false)] {
        assert_eq!(
            normalize_domain(&format!("{}.com", "a".repeat(length))).is_ok(),
            ok
        );
    }
}

#[test]
fn website_rules_keep_paths_and_wildcards() {
    let table = r"
        https://www.youtube.com/shorts           | youtube.com/shorts
        https://WWW.YouTube.COM/Shorts/          | youtube.com/Shorts
        youtube.com/@mitocw                      | youtube.com/@mitocw
        reddit.com/r/*/top                       | reddit.com/r/*/top
        *.reddit.com//r/**/top/                  | reddit.com/r/*/top
        https://youtube.com/watch?v=dQw4w9WgXcQ  | youtube.com/watch?v=dQw4w9WgXcQ
        *://youtube.com/?a=**                    | youtube.com/?a=*
        https://www.youtube.com/                 | youtube.com
        youtube.com/*                            | youtube.com
        reddit.com                               | reddit.com
        example.*                                |
        sub.*.example.com                        |
        ex*mple.com                              |
        *.com                                    |
        *                                        |
        reddit.com/r/[a-z]                       |
        reddit.com/r/{all,popular}               |
        reddit.com/r/all\top                     |
        reddit.com/r/all top                     |
        youtube.com/shorts#section               |
        ftp://example.com/files                  |";
    check(normalize_website_rule, table);
}

#[test]
fn a_domain_matches_its_subdomains() {
    let table = "
        example.com       | example.com | yes
        a.b.example.com   | example.com | yes
        .example.com      | example.com | yes
        notexample.com    | example.com | no
        Example.com       | example.com | no
        example.com.      | example.com | no
                          | example.com | no
                          |             | yes
        com               | com         | yes
        example.com       | sub.example.com | no";
    check_pairs(domain_matches, table);
    // Looking it up in a set is the same.
    let words = ". .. com example.com sub.example.com a.b.c.example.com notexample.com \
                 sub.notexample.com Example.COM Sub.Example.COM .example.com ..example.com \
                 example.com. .example.com. a..b.com";
    let words: Vec<&str> = words.split(' ').chain([""]).collect();
    for rules in words
        .iter()
        .map(|rule| vec![*rule])
        .chain([vec![], vec!["", "example.com", "x"]])
    {
        let (hashed, sorted): (HashSet<&str>, BTreeSet<&str>) = (
            rules.iter().copied().collect(),
            rules.iter().copied().collect(),
        );
        for domain in &words {
            let expected = rules.iter().any(|rule| domain_matches(domain, rule));
            assert_eq!(
                domain_matches_set(domain, &hashed),
                expected,
                "{domain:?} {rules:?}"
            );
            assert_eq!(
                domain_matches_set(domain, &sorted),
                expected,
                "{domain:?} {rules:?}"
            );
        }
    }
}

#[test]
fn website_rules_cover_and_overlap_others() {
    let covered = "
        youtube.com/shorts        | youtube.com        | yes
        m.youtube.com/shorts      | youtube.com        | yes
        youtube.com               | youtube.com/shorts | no
        reddit.com/r/all/top      | reddit.com/r/*/top | yes
        reddit.com/r/all/top/week | reddit.com/r/*/top | yes
        reddit.com/r/all/new      | reddit.com/r/*/top | no";
    check_pairs(website_rule_covered_by, covered);
    let overlapping = "
        youtube.com         | m.youtube.com/shorts    | yes
        youtube.com/watch   | m.youtube.com           | yes
        youtube.com/watch   | m.youtube.com/watch/bad | yes
        reddit.com/r/all    | reddit.com/r/*/top      | yes
        youtube.com/@mitocw | m.youtube.com/shorts    | no
        example.com         | notexample.com          | no";
    check_pairs(website_rule_overlaps, overlapping);
    // An allowed site and a rule that blocks a part of it. Rules that block
    // all of it are what exceptions are for.
    let conflicts = "
        youtube.com            | youtube.com/shorts    | yes
        youtube.com/watch      | youtube.com/watch/bad | yes
        youtube.com/watch      | youtube.com/watch     | yes
        youtube.com            | m.youtube.com/shorts  | yes
        m.youtube.com          | youtube.com/shorts    | yes
        m.youtube.com/watch    | youtube.com/watch/bad | yes
        reddit.com/r/*         | reddit.com/r/all/top  | yes
        reddit.com/r/all       | reddit.com/r/*/top    | yes
        youtube.com/@mitocw    | youtube.com           | no
        youtube.com/watch/good | youtube.com/watch     | no
        youtube.com            | youtube.com           | no
        youtube.com/@mitocw    | youtube.com/shorts    | no
        notyoutube.com         | youtube.com/shorts    | no
        reddit.com/r/*/top     | reddit.com/u/*/top    | no";
    check_pairs(website_rule_has_narrower_conflict, conflicts);
}

#[test]
fn url_patterns_are_linear() {
    let table = r"
        /reddit\.com\/r\/news/ | /reddit\.com\/r\/news/
        ~^https?://.*video     | /^https?://.*video/
        /(?:ab[^\]c]{2,5}?)$/  | /(?:ab[^\]c]{2,5}?)$/
        *Gambling*             | *gambling*
        news*.com              | news*.com
        https://*.X.**/Watch** | *.x.*/Watch*
        *x*/*                  | *x*
                               |
        //                     |
        *                      |
        ***                    |
        example.com            |
        *a b*                  |
        *a*#b                  |
        *a[b]*                 |
        ftp://*a*              |
        /(a+)+/                |
        /(a*)*/                |
        /(a?)+/                |
        /a++/                  |
        /^*/                   |
        /*a/                   |
        /(?=foo)bar/           |
        /(?<!foo)bar/          |
        /(foo)\1/              |
        /(foo)\k/              |
        /[a\1]/                |
        /[unterminated/        |
        /(unterminated/        |
        /unopened)/            |
        /a{100}/               |
        /a{5,2}/               |
        /a{,2}/                |
        /a{2/                  |";
    check(normalize_url_pattern_rule, table);
    let nested = |depth: usize| format!("/{}a{}/", "(".repeat(depth), ")".repeat(depth));
    for bad in ["/(a|aa)+/", "/foo\nbar/", "/a\\/", &nested(17)] {
        assert!(normalize_url_pattern_rule(bad).is_err(), "{bad}");
    }
    for good in ["/(a|aa)?/", "/shorts|reels/", &nested(16)] {
        assert_eq!(normalize_url_pattern_rule(good).unwrap(), good);
    }
    for (length, ok) in [
        (MAX_URL_PATTERN_LEN - 2, true),
        (MAX_URL_PATTERN_LEN - 1, false),
    ] {
        let pattern = format!("/{}/", "a".repeat(length));
        assert_eq!(normalize_url_pattern_rule(&pattern).is_ok(), ok);
    }
    let found = normalize_regex_pattern(r"youtube\.com/watch\?v=abc").unwrap();
    assert_eq!(found, r"/youtube\.com/watch\?v=abc/");
    assert!(normalize_regex_pattern("").is_err());
}

#[test]
fn app_rules() {
    let table = r"
        Discord              | Discord
        C:/Games/x.exe       | C:\Games\x.exe
        cmd: net.minecraft   | cmd:net.minecraft
        cmd:/opt/game/run.sh | cmd:/opt/game/run.sh
        firefox              | firefox
        cmd:java             |
        dir/thing            |
                             |
        deepwork             |";
    check(normalize_app, table);
    let protected = if cfg!(windows) {
        r"Explorer.exe C:\Windows\System32\cmd.exe"
    } else if cfg!(target_os = "linux") {
        "bash /usr/bin/gnome-shell"
    } else {
        "bash"
    };
    for app in protected.split(' ') {
        assert!(normalize_app(app).is_err(), "{app}");
    }
}

#[test]
fn window_titles_need_enough_text() {
    let table = "
        *sports* | *sports*
        **News** | *News*
        abc      | abc
        *a b c*  | *a b c*
                 |
        *        |
        ***      |
        *ab*     |
        ab       |
        *   *    |
        *a b*    |";
    check(normalize_window_title, table);
    for bad in [
        "*foo\nbar*",
        "*foo\rbar*",
        "*foo\0bar*",
        &"a".repeat(MAX_WINDOW_TITLE_CHARS + 1),
    ] {
        assert!(normalize_window_title(bad).is_err(), "{bad:?}");
    }
    let table = "
        ESPN Sports News - Firefox  | *sports*        | yes
        SPORTS                      | *sports*        | yes
        GitHub - DeepWork           | *sports*        | no
        Sports Illustrated          | sports*         | yes
        My Sports                   | sports*         | no
        My Sports                   | *sports         | yes
        Sports Illustrated          | *sports         | no
        My Sports                   | sports          | yes
        Lofi - YouTube — Firefox    | YouTube         | yes
        GitHub - DeepWork           | YouTube         | no
        Play Steam - Counter-Strike | *steam*strike*  | yes
        Play Steam - Chess          | *steam*strike*  | no
                                    | *sports*        | no
                                    | YouTube         | no
        Sports                      |                 | no";
    check_pairs(window_title_matches, table);
}

#[test]
fn blocks_are_normalized() {
    let normalized = |fields: &str| validate_config(block(fields)).unwrap();
    let default = BlockConfig::default();
    for [entered, expected] in rows(
        r#"
        "website_exceptions": ["https://WWW.LinkedIn.com/feed", "linkedin.com/feed/", "linkedin.com", " "] | "website_exceptions": ["linkedin.com/feed", "linkedin.com"]
        "window_titles": [" *Sports* ", "*sports*", " ", "**Reddit**"] | "window_titles": ["*Sports*", "*Reddit*"]
        "random_length": 0      | "random_length": 24
        "random_length": 23     | "random_length": 24
        "random_length": 64     | "random_length": 64
        "random_length": 999    | "random_length": 500
        "break_every": 5000, "break_length": 5000, "long_break_length": 5000, "long_break_every": 5000 | "break_every": 1440, "break_length": 1440, "long_break_length": 1440, "long_break_every": 100
        "usage_limit_enabled": true, "usage_limit_minutes": 5000 | "usage_limit_enabled": true, "usage_limit_minutes": 1440
        "usage_limit_enabled": true, "usage_limit_minutes": 0 | "usage_limit_enabled": false, "usage_limit_minutes": 0
        "usage_limit_enabled": true, "usage_limit_minutes": 90, "usage_limit_period_minutes": 60 | "usage_limit_enabled": true, "usage_limit_minutes": 60, "usage_limit_period_minutes": 60
        "usage_limit_period_minutes": 0 | "usage_limit_period_minutes": 1440
        "block_message": "  Finish the report first!  " | "block_message": "Finish the report first!"
        "redirect_url": "  HTTPS://tasks.example.com/today?view=focus#top " | "redirect_url": "https://tasks.example.com/today?view=focus#top""#,
    ) {
        let expected = changed(&validate_config(default.clone()).unwrap(), expected);
        assert_eq!(normalized(entered), expected, "{entered}");
    }

    let one_too_many = |max: usize, rule: &str| {
        let rules = (0..=max).map(|i| rule.replace('#', &i.to_string()));
        rules.collect::<Vec<_>>()
    };
    for bad in [
        make!(BlockConfig, website_exceptions: ["not a domain"]),
        make!(BlockConfig, website_exceptions: one_too_many(MAX_WEBSITES, "s#.example")),
        make!(BlockConfig, window_titles: one_too_many(MAX_WINDOW_TITLES, "*rule-#*")),
        make!(BlockConfig, url_patterns: one_too_many(MAX_URL_PATTERNS, "*keyword#*")),
    ] {
        assert!(validate_config(bad).is_err());
    }

    let now = 1_700_000_000.0;
    let protect = |seconds: f64| {
        let block = make!(BlockConfig, lock: LockKind::Strict, protect_until: now + seconds);
        validate_config_at(block, now)
    };
    assert!(protect(MAX_PROTECT_SECONDS).is_ok());
    assert!(
        protect(MAX_PROTECT_SECONDS + 1.0)
            .unwrap_err()
            .0
            .contains("90 days")
    );
}

#[test]
fn files_of_older_versions_can_be_read() {
    let block: BlockConfig = serde_json::from_str(
        r#"{"name":"Focus","color":"blue","websites":["reddit.com"],"lock":"random",
            "random_length":8,"usage_limit_enabled":true,"usage_limit_minutes":30}"#,
    )
    .unwrap();
    let expected = make!(
        BlockConfig, name: "Focus", websites: ["reddit.com"], lock: LockKind::Random,
        random_length: 8, usage_limit_enabled: true, usage_limit_minutes: 30,
        usage_limit_period_minutes: DEFAULT_USAGE_LIMIT_PERIOD_MINUTES,
    );
    assert_eq!(block, expected);
    let settings = r#"{"block_doh":true,"https_filter":false,"warning_minutes":[5,1]}"#;
    assert_eq!(
        serde_json::from_str::<Settings>(settings).unwrap(),
        Settings::default()
    );
}

#[test]
fn a_locked_block_only_gets_stricter() {
    check_changes(
        r#""websites": ["a.com", "b.com"], "apps": ["Discord"], "schedule": [[0, 600]], "schedule_enabled": true, "lock": "random", "random_length": 40, "allowance_minutes": 5"#,
        r#"
        "websites": ["a.com", "b.com", "c.com"], "apps": ["discord", "steam"], "schedule": [[0, 900]], "random_length": 60, "allowance_minutes": 2, "name": "renamed" |
        "websites": ["a.com"] | remove websites
        "schedule": [[60, 600]] | shrink the schedule
        "schedule_enabled": false | turn off the schedule
        "lock": "none" | change the lock type
        "random_length": 30 | shorten the unlock text
        "allowance_minutes": 30, "break_every": 25, "break_length": 5 | increase the allowance, add or lengthen breaks"#,
    );
    check_changes(
        r#""websites": ["reddit.com"], "lists": ["social"], "website_exceptions": ["linkedin.com"]"#,
        r#"
        "website_exceptions": ["linkedin.com", "youtube.com"] | add website exceptions
        "website_exceptions": [] |"#,
    );
    check_changes(
        r#""website_mode": "allow", "websites": ["docs.rs", "rust-lang.org"]"#,
        r#"
        "websites": ["docs.rs", "rust-lang.org", "example.org"] | allow more websites
        "websites": ["docs.rs"] |
        "website_mode": "block" | switch between blocking and allowing websites"#,
    );
    // Paths.
    check_changes(
        r#""websites": ["youtube.com"]"#,
        r#"
        "websites": ["youtube.com/shorts"] | remove websites
        "website_exceptions": ["youtube.com/@mitocw"] | add website exceptions"#,
    );
    check_changes(
        r#""websites": ["youtube.com/shorts"]"#,
        r#"
        "websites": [] | remove websites
        "websites": ["youtube.com/shorts", "reddit.com/r/all"] |
        "websites": ["youtube.com"] |"#,
    );
    check_changes(
        r#""window_titles": ["*Sports*", "*Games*"], "lock": "strict""#,
        r#"
        "window_titles": ["*sports*", "*games*", "*chats*"] |
        "window_titles": ["*Sports*"] | remove window titles"#,
    );
    check_changes(
        r#""url_patterns": ["*gambling*", "/news\\.example\\.com/"], "url_pattern_exceptions": ["*allowed*"]"#,
        r#"
        "url_patterns": ["*gambling*"] | remove URL patterns
        "url_pattern_exceptions": ["*allowed*", "*another-allow*"] | add URL pattern exceptions
        "url_patterns": ["*gambling*", "/news\\.example\\.com/", "*betting*"], "url_pattern_exceptions": [] |"#,
    );
    check_changes(
        r#""usage_limit_enabled": true, "usage_limit_minutes": 30, "usage_limit_period_minutes": 120, "lock": "random""#,
        r#"
        "usage_limit_minutes": 15 |
        "usage_limit_minutes": 45 | increase the usage limit
        "usage_limit_period_minutes": 60 | shorten the usage limit reset period
        "usage_limit_period_minutes": 240 |
        "usage_limit_enabled": false | turn off the usage limit"#,
    );
    check_changes(
        "",
        r#""usage_limit_enabled": true, "usage_limit_minutes": 30 |"#,
    );
    check_changes(
        r#""break_every": 25, "break_length": 5"#,
        r#""long_break_length": 15, "long_break_every": 4 | add or lengthen breaks"#,
    );
    check_changes(
        r#""break_every": 25, "break_length": 5, "long_break_length": 15, "long_break_every": 4"#,
        r#"
        "long_break_length": 20 | add or lengthen breaks
        "long_break_every": 3 | add or lengthen breaks
        "long_break_length": 10 |
        "long_break_every": 6 |
        "long_break_length": 0, "long_break_every": 0 |"#,
    );
}

#[test]
fn a_first_lock_is_never_weaker() {
    let unlocked = r#""websites": ["example.com"], "lock": "none", "random_length": 40, "cooldown_minutes": 30"#;
    check_changes(
        unlocked,
        r#"
        "lock": "random", "random_length": 24 |
        "lock": "cooldown", "cooldown_minutes": 5 |
        "lock": "restart" |
        "lock": "strict" |
        "lock": "hardcore" |
        "lock": "hardcore", "websites": [] | remove websites"#,
    );
    let old = block(unlocked);
    let new = make!(BlockConfig, ..old.clone(), lock: LockKind::Password);
    assert_eq!(weakening_reasons(&old, &new, true), [""; 0]);
    assert_eq!(weakening_reasons(&new, &new, true), ["change the password"]);
}

#[test]
fn allow_only_apps() {
    let app = |name: &str| {
        if cfg!(target_os = "linux") {
            format!("/usr/bin/{name}")
        } else {
            name.to_string()
        }
    };
    let (meta, bash, firefox) = (app("project-meta"), app("bash"), app("firefox"));
    let old = format!(
        r#""apps": ["{meta}", "{bash}"], "app_mode": "allow", "lists": ["games"], "lock": "random""#
    );
    // System processes may be allowed (they are never closed anyway).
    let validated = validate_config(block(&old)).unwrap();
    assert_eq!(validated.allowed_apps().unwrap().len(), 2);
    // The block's own apps are the allowed ones; the lists' stay blocked.
    let blocked = validated.effective_apps();
    assert!(!blocked.contains(&meta) && blocked.iter().any(|a| a == "steam"));
    assert!(!block(r#""app_mode": "allow""#).blocks_nothing_with(&[]));
    // Allowing fewer apps is stricter, allowing more is not.
    let changes = format!(
        r#"
        "apps": ["{meta}"] |
        "apps": ["{meta}", "{bash}", "{firefox}"] | allow more applications"#
    );
    check_changes(&old, &changes);
    let changes =
        r#""app_mode": "block", "apps": ["x"] | switch between blocking and allowing applications"#;
    check_changes(&old, changes);
}

#[test]
fn linux_allow_rule_syntax() {
    let (flatpak, snap) = (LinuxAllowRule::Flatpak, |pkg, app| LinuxAllowRule::Snap {
        pkg,
        app,
    });
    for (rule, expected) in [
        ("/usr/bin/firefox", LinuxAllowRule::Path("/usr/bin/firefox")),
        ("/opt/app/.hidden", LinuxAllowRule::Path("/opt/app/.hidden")),
        (
            "flatpak:org.mozilla.firefox",
            flatpak("org.mozilla.firefox"),
        ),
        (
            "flatpak:com.1password.1Password",
            flatpak("com.1password.1Password"),
        ),
        ("snap:obsidian_obsidian", snap("obsidian", "obsidian")),
        ("snap:libre-office_writer", snap("libre-office", "writer")),
    ] {
        assert_eq!(parse_linux_allow_rule(rule), Some(expected));
        #[cfg(target_os = "linux")]
        assert_eq!(
            normalize_app_rule(&format!(" {rule} "), AppMode::Allow).unwrap(),
            rule
        );
    }
    let bad = r"
        /
        firefox
        org.mozilla.firefox
        cmd:firefox-browser
        cmd:flatpak:org.mozilla.firefox
        ./firefox
        usr/bin/firefox
        /usr/bin/
        /usr//bin/firefox
        /usr/./bin/firefox
        /usr/bin/.
        /usr/bin/../bin/firefox
        C:\Program Files\App\app.exe
        flatpak:
        flatpak:firefox
        flatpak:org.mozilla
        flatpak:1org.mozilla.firefox
        flatpak:org..firefox
        flatpak:org.mozilla.firefox/extra
        flatpak:../etc/passwd
        snap:
        snap:obsidian
        snap:_obsidian
        snap:obsidian_
        snap:Obsidian_obsidian
        snap:-obsidian_obsidian
        snap:obsidian-_obsidian
        snap:obs--idian_obsidian
        snap:123_app
        snap:obsidian_../evil
        snap:obsidian_app/bin";
    let odd = [
        "",
        "/usr/bin/a\nb",
        "/usr/bin/a\0b",
        "flatpak:org.mozilla.firefox\n",
    ];
    for rule in bad.lines().map(str::trim).chain(odd) {
        assert_eq!(parse_linux_allow_rule(rule), None, "{rule:?}");
        #[cfg(target_os = "linux")]
        assert!(
            normalize_app_rule(rule.trim_end(), AppMode::Allow).is_err()
                || rule.contains(".firefox\n")
        );
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::path::Path;

    use super::super::super::validation::Installed;
    use super::*;
    use crate::testing::temp_dir;

    /// A program has to exist and be root's. What somebody enters may be a
    /// link, a rule may not.
    #[test]
    fn allowed_programs_are_roots() {
        let dir = temp_dir();
        let dir = fs::canonicalize(&dir).unwrap();
        let shell = fs::canonicalize("/bin/sh").unwrap();
        let shell = shell.to_str().unwrap();
        let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
        fs::write(path("own"), "#!/bin/sh\n").unwrap();
        fs::create_dir(path("bad\nname")).unwrap();
        for (to, link) in [
            (shell, "shell"),
            ("/usr/bin", "folder"),
            ("own", "own-link"),
            ("bad\nname", "newline"),
        ] {
            symlink(to, path(link)).unwrap();
        }
        let own = if fs::metadata(path("own")).unwrap().uid() == 0 {
            ""
        } else {
            "not owned by root"
        };
        let missing = "/usr/bin/deepwork-definitely-missing-bin";
        let syntax = "must be canonical absolute executable paths";
        let not_canonical = "is not a canonical path (resolves to “";
        for (rule, strict, entered) in [
            (shell, "", ""),
            (
                missing,
                "does not exist or cannot be resolved",
                "does not exist or cannot be resolved",
            ),
            (
                "/usr/bin",
                "is not a regular executable file",
                "is not a regular executable file",
            ),
            (&path("shell"), not_canonical, ""),
            (
                &path("folder"),
                not_canonical,
                "is not a regular executable file",
            ),
            (&path("own"), own, own),
            (&path("own-link"), not_canonical, own),
            (
                &path("newline"),
                not_canonical,
                "does not resolve to a valid UTF-8 canonical path",
            ),
            ("firefox", syntax, syntax),
            ("./sh", syntax, syntax),
            ("flatpak:bad", syntax, syntax),
            ("snap:bad", syntax, syntax),
        ] {
            let check = |result: Result<String, ValidationError>, expected: &str| match result {
                Ok(path) => {
                    assert_eq!(expected, "", "{rule}");
                    assert_eq!(Path::new(&path), fs::canonicalize(rule).unwrap());
                }
                Err(err) => {
                    assert!(
                        err.0.starts_with(&format!("“{rule}”")) && err.0.contains(expected),
                        "{err}"
                    );
                    assert_ne!(expected, "", "{err}");
                }
            };
            check(verify_linux_allow_rule(rule).map(|()| rule.into()), strict);
            check(resolve_linux_allow_rule(rule), entered);
            check(resolve_linux_allow_rule(&format!("  {rule}\t\n")), entered);
        }
        assert!(verify_linux_allow_rule(&format!(" {shell} ")).is_err());
    }

    #[test]
    fn allowed_sandboxed_apps_are_installed() {
        let dir = temp_dir();
        let uid = fs::metadata(&dir).unwrap().uid();
        let (firefox, evil) = (
            "flatpak/app/org.mozilla.firefox",
            "flatpak/app/org.evil.Escape",
        );
        for folder in [
            &format!("{firefox}/x86_64/stable/abcdef"),
            &format!("{evil}/current"),
            "snap/obsidian/42/meta/gui",
            "snap/evil",
            "outside/meta",
        ] {
            fs::create_dir_all(dir.join(folder)).unwrap();
        }
        for (to, link) in [
            ("abcdef", &*format!("{firefox}/x86_64/stable/active")),
            ("x86_64/stable", &format!("{firefox}/current")),
            ("../../../../outside", &format!("{evil}/current/active")),
            ("42", "snap/obsidian/current"),
            ("../../outside", "snap/evil/current"),
        ] {
            symlink(to, dir.join(link)).unwrap();
        }
        let yaml =
            "name: x\napps:\n  obsidian:\n    command: bin/obsidian\n  evil:\n    command: x\n";
        for folder in ["snap/obsidian/42", "outside"] {
            fs::write(dir.join(folder).join("meta/snap.yaml"), yaml).unwrap();
        }
        fs::write(dir.join("snap/obsidian/42/meta/gui/helper.desktop"), "").unwrap();
        for [rule, problem] in rows(
            "
            flatpak:org.mozilla.firefox |
            flatpak:org.example.Missing | it is not installed for all users
            flatpak:org.evil.Escape     | no version of it is active
            snap:obsidian_obsidian      |
            snap:obsidian_helper        |
            snap:obsidian_nonexistent   | the snap does not have an app “nonexistent”
            snap:missing_missing        | it is not installed for all users
            snap:evil_evil              | no version of it is active",
        ) {
            let check = |uid| {
                let (flatpaks, snaps) = (&*dir.join("flatpak"), &*dir.join("snap"));
                Installed {
                    flatpaks,
                    snaps,
                    uid,
                }
                .check(&parse_linux_allow_rule(rule).unwrap())
            };
            let found = check(uid).err().unwrap_or_default();
            assert!(
                found.starts_with(problem) && found.is_empty() == problem.is_empty(),
                "{found}"
            );
            assert!(check(uid + 1).is_err_and(|e| e.starts_with("there is no root-owned")));
        }
    }

    #[test]
    fn parses_snap_yaml() {
        let yaml = "\
# Top-level comment
name: 'my-snap'
version: \"2.0\"

apps:
  # Comment before first app
  'primary-app':
    command-chain:
      # Comment inside command-chain
      - snap/command-chain/desktop-launch
      - $SNAP/bin/wrapper --flag
    command: ${SNAP}/bin/primary --arg
    plugs:
      - desktop
      - home
  \"secondary-app\":
    command-chain:
      - /usr/local/launch
  '':
    command: bin/ignored
  third-app:
    command: bin/third
    command-chain:
      - snap/chain-last
plugs:
  not-an-app:
    command: bin/should-not-parse
";
        let (name, apps) = parse_snap_yaml(yaml);
        assert_eq!(name, Some("my-snap"));
        let primary = vec![
            "snap/command-chain/desktop-launch",
            "bin/wrapper",
            "bin/primary",
        ];
        let expected = [
            ("primary-app", primary),
            ("secondary-app", vec!["usr/local/launch"]),
            ("third-app", vec!["bin/third", "snap/chain-last"]),
        ];
        assert_eq!(apps, expected.into());

        let outdented = "\
name: \"obsidian\"
apps:
    main:
      command: bin/obsidian
  outdented-sibling:
    command: bin/should-be-ignored
    another:
      command: bin/also-ignored
";
        let (name, apps) = parse_snap_yaml(outdented);
        assert_eq!(
            (name, apps),
            (Some("obsidian"), [("main", vec!["bin/obsidian"])].into())
        );
    }
}

#[test]
fn messages_and_addresses_for_the_block_page() {
    let settings = make!(
        Settings, block_message: "  Stay on track  ",
        block_quotes: ["  Deep work compounds. ", "   ", "Deep work compounds.", "Protect your attention."],
        redirect_url: "http://localhost:8080/tasks",
    );
    let expected = make!(
        Settings, block_message: "Stay on track",
        block_quotes: ["Deep work compounds.", "Protect your attention."],
        redirect_url: "http://localhost:8080/tasks",
    );
    assert_eq!(validate_settings(settings).unwrap(), expected);
    // Nobody can change the page of a locked block.
    let reasons = [
        "change the block message",
        "change the block quotes",
        "change the redirect URL",
    ];
    assert_eq!(settings_weakening(&Settings::default(), &expected), reasons);
    assert_eq!(settings_weakening(&expected, &Settings::default()), reasons);

    let host = |url| redirect_url_host(url).unwrap();
    assert_eq!(
        host("HTTPS://Tasks.Example.COM.:8443/today"),
        "tasks.example.com"
    );
    assert_eq!(host("http://[::1]:8080/board"), "::1");
    for bad in [
        "javascript:alert(1)",
        "data:text/html,<h1>hi</h1>",
        "ftp://example.com/file",
        "example.com/tasks",
        "https://",
        "https://user:pass@example.com/tasks",
        "https://example.com/has space",
        "https://example.com/\r\nX-Injected: 1",
        "https://example.com:0/tasks",
        "https://example.com:99999/tasks",
        "https://-bad.example.com",
        "https://[::1",
        "https://[]",
        "https://[::1]8080",
        &format!("https://example.com/{}", "a".repeat(MAX_REDIRECT_URL_CHARS)),
    ] {
        assert!(
            validate_config(make!(BlockConfig, redirect_url: bad)).is_err(),
            "{bad:?}"
        );
        assert!(
            validate_settings(make!(Settings, redirect_url: bad)).is_err(),
            "{bad:?}"
        );
        assert_eq!(redirect_url_host(bad), None);
    }
    for bad in [
        "line1\nline2",
        "line1\rline2",
        "a\tb",
        &"x".repeat(MAX_BLOCK_MESSAGE_CHARS + 1),
    ] {
        assert!(validate_block_message(bad).is_err() && validate_single_quote(bad).is_err());
        assert!(validate_block_quotes(&[bad.into()]).is_err());
    }
    assert!(validate_block_message(" ").is_ok() && validate_single_quote(" ").is_err());
    let quotes: Vec<String> = (0..=MAX_BLOCK_QUOTES)
        .map(|i| format!("Quote {i}"))
        .collect();
    assert!(validate_block_quotes(&quotes[1..]).is_ok() && validate_block_quotes(&quotes).is_err());
}

/// What the app says about a usage limit for a block, if anything.
fn usage_limit(os: &str, cfg: &BlockConfig, lists: &[CustomList]) -> String {
    let mut caps = Capabilities::all(os);
    (caps.usage_limit_apps, caps.apps) = (os != "BSD", os != "macOS");
    (caps.usage_limit_websites, caps.https_filter) = (os != "Windows", os != "macOS");
    let found = classify_usage_limit_meterability(cfg, lists, &caps);
    let (reason, notice) = (found.unsupported_reason(os), found.mixed_notice(os));
    assert_eq!(found.has_meterable_rules(), reason.is_none());
    assert!(reason.is_none() || notice.is_none());
    reason.or(notice).unwrap_or_default()
}

#[test]
fn people_learn_which_rules_a_usage_limit_times() {
    for [os, rules, expected] in rows(
        "
        Linux   |              | Add at least an app or a whole website (like reddit.com) before turning on a usage limit.
        Windows |              | Add at least an app before turning on a usage limit.
        BSD     |              | Add at least a whole website (like reddit.com) before turning on a usage limit.
        macOS   | app site     | Automatic usage limits aren't available on macOS yet.
        Windows | site         | Automatic website usage limits aren't available on Windows yet. Add an app to turn on a usage limit.
        BSD     | app          | Automatic app usage limits aren't available on BSD yet. Add a whole website (like reddit.com) to turn on a usage limit.
        Linux   | path         | URL path and wildcard rules don't support usage metering. Add an app or a whole website (like reddit.com) to turn on a usage limit.
        Linux   | title        | Window title rules don't support usage metering. Add an app or a whole website (like reddit.com) to turn on a usage limit.
        Linux   | url          | URL pattern rules enforce through the companion browser extension and don't support usage metering. Add an app or a whole website (like reddit.com) to turn on a usage limit.
        Linux   | path title   | URL path, wildcard, and window title rules don't support usage metering. Add an app or a whole website (like reddit.com) to turn on a usage limit.
        Linux   | url title    | Extension URL pattern and window title rules don't support usage metering. Add an app or a whole website (like reddit.com) to turn on a usage limit.
        Windows | site path    | URL path and wildcard rules don't support usage metering. Website usage metering isn't available on Windows yet. Add an app to turn on a usage limit.
        Windows | site title   | Window title rules don't support usage metering. Website usage metering isn't available on Windows yet. Add an app to turn on a usage limit.
        BSD     | app path title | URL path, wildcard, and window title rules don't support usage metering. App usage metering isn't available on BSD yet. Add a whole website (like reddit.com) to turn on a usage limit.
        BSD     | app url path | URL path, wildcard, and extension URL pattern rules don't support usage metering. App usage metering isn't available on BSD yet. Add a whole website (like reddit.com) to turn on a usage limit.
        Linux   | app site     |
        Linux   | site path    | Whole websites count toward the limit. URL path and wildcard rules can't be timed, so they're blocked only once the limit is reached.
        Windows | app site     | Apps count toward the limit. Websites (on Windows) can't be timed, so they're blocked only once the limit is reached.
        BSD     | app site url | Whole websites count toward the limit. Apps (on BSD) and URL pattern rules can't be timed, so they're blocked only once the limit is reached.
        Linux   | app site path url title | Apps and whole websites count toward the limit. URL path and wildcard rules, URL pattern rules, and window title rules can't be timed, so they're blocked only once the limit is reached.",
    ) {
        let mut cfg = BlockConfig::default();
        for rule in rules.split_whitespace() {
            match rule {
                "app" => cfg.apps = vec!["discord".into()],
                "site" => cfg.websites.push("reddit.com".into()),
                "path" => cfg.websites.extend(["youtube.com/shorts".into(), "reddit.com/r/*/top".into()]),
                "url" => cfg.url_patterns = vec!["*gambling*".into()],
                _ => cfg.window_titles = vec!["*sports*".into()],
            }
        }
        assert_eq!(usage_limit(os, &cfg, &[]), expected, "{os} {rules}");
    }
}

#[test]
fn lists_and_exceptions_count_for_usage_limits() {
    let list = |websites: &[&str]| CustomList {
        id: "custom:mine".into(),
        name: "Mine".into(),
        websites: websites.iter().map(ToString::to_string).collect(),
        source_url: None,
        last_refreshed: None,
    };
    let (path, both) = (
        list(&["youtube.com/shorts"]),
        list(&["example.org", "example.org/feed"]),
    );
    let listed = r#""lists": ["custom:mine"]"#;
    let excepted = r#""websites": ["reddit.com", "x.com/a"], "website_exceptions": ["reddit.com"]"#;
    let (nothing, some) = ("URL path and wildcard rules don't", "Whole websites count");
    for (fields, list, expected) in [
        (listed, &path, nothing),
        (listed, &both, some),
        (excepted, &path, nothing),
        (r#""website_mode": "allow""#, &path, ""),
        (r#""app_mode": "allow""#, &path, ""),
    ] {
        let found = usage_limit("Linux", &block(fields), std::slice::from_ref(list));
        assert!(
            found.starts_with(expected) && found.is_empty() == expected.is_empty(),
            "{found}"
        );
    }

    let cfg = block(
        r#""websites": ["reddit.com", "youtube.com/shorts", "excluded.com", "news.ycombinator.com"],
        "website_exceptions": ["excluded.com"], "lists": ["custom:mine"]"#,
    );
    let mut seen = Vec::new();
    cfg.visit_effective_websites_tagged(std::slice::from_ref(&both), |site, own| {
        seen.push((site.to_string(), own));
    });
    let expected = [
        ("reddit.com", true),
        ("youtube.com/shorts", true),
        ("news.ycombinator.com", true),
        ("example.org", false),
        ("example.org/feed", false),
    ];
    assert_eq!(seen, expected.map(|(site, own)| (site.to_string(), own)));
    // It stops when asked to.
    let mut visited = 0;
    let stopped = cfg.try_visit_effective_websites_tagged(&[], |site, _| {
        visited += 1;
        if is_bare_domain_rule(site) {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(visited)
        }
    });
    assert_eq!(stopped, ControlFlow::Break(2));
}

/// Exceptions don't apply to the VPN list of a hardcore block.
#[test]
fn hardcore_blocks_have_no_exceptions_for_vpns() {
    let vpns = crate::lists::get(HARDCORE_LIST).unwrap().websites;
    let exceptions: Vec<String> = vpns.iter().map(ToString::to_string).collect();
    assert!(!exceptions.is_empty());
    for (lock, lists, blocked) in [
        (LockKind::Hardcore, vec![], true),
        (LockKind::Random, vec![HARDCORE_LIST.to_string()], false),
    ] {
        let cfg = make!(
            BlockConfig, lock: lock, lists: lists, website_exceptions: exceptions.clone(),
        );
        let sites = cfg.effective_websites_with(&[]);
        assert_eq!(vpns.iter().all(|site| sites.contains(*site)), blocked);
        assert_eq!(sites.is_empty(), !blocked);
        let mut caps = Capabilities::all("Linux");
        caps.apps = false;
        let found = classify_usage_limit_meterability(&cfg, &[], &caps);
        assert_eq!(
            (found.websites, found.has_meterable_rules()),
            (blocked, blocked)
        );
    }
}

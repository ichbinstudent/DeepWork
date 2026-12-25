use deepwork_core::lists::parse_website_import_bytes;
use deepwork_core::model::{AppMode, BlockConfig, WebsiteMode};
use deepwork_core::protocol::Capabilities;
use deepwork_core::testing::{rows, temp_dir};
use gtk::gio::prelude::*;
use gtk::{gio, glib};

use super::import::{add, read};
use super::texts::{allow_only_texts, description, format_count, group_title};
use super::{PAGE_SIZE, Page, is_shown, says_found, says_shown};
use crate::editor::draft::{BlockDraft, Rules};
use crate::util::block_on;

#[test]
fn reads_lists_from_files() {
    let dir = temp_dir();
    let file = |name: &str, content: &str| {
        std::fs::write(dir.join(name), content).unwrap();
        gio::File::for_path(dir.join(name))
    };
    let hosts = file(
        "hosts.txt",
        "# comment\n0.0.0.0 ads.example.com\n||tracker.example.org^\n+docs.example.org\n@@allowed.example.com\nnot a domain\n",
    );
    let parsed = block_on(read(&hosts, 1 << 20)).unwrap();
    assert_eq!(parsed.domains, ["ads.example.com", "tracker.example.org"]);
    assert_eq!(
        parsed.exceptions,
        ["docs.example.org", "allowed.example.com"]
    );
    assert_eq!(parsed.skipped, 1);
    let cold_turkey = file(
        "cold-turkey.ctb",
        r#"{"name":"Social","web":["reddit.com","@@docs.reddit.com","youtube.com/shorts","/regex/"],"windowTitles":["Discord"],"apps":["steam"]}"#,
    );
    let parsed = block_on(read(&cold_turkey, 1 << 20)).unwrap();
    assert_eq!(parsed.domains, ["reddit.com", "youtube.com/shorts"]);
    assert_eq!(parsed.exceptions, ["docs.reddit.com"]);
    assert_eq!(parsed.url_patterns, ["/regex/"]);
    let others = [
        parsed.skipped,
        parsed.ignored_window_titles,
        parsed.ignored_apps,
    ];
    assert_eq!(others, [0, 1, 1]);
    assert_eq!(parsed.ignored_usage_limits, 0);

    let large = file("large.txt", &"a".repeat((1 << 20) + 1));
    let why = block_on(read(&large, 1 << 20)).unwrap_err();
    assert_eq!(
        why,
        "Couldn't read the file: file exceeds the 1 MiB import limit"
    );
    let missing = gio::File::for_path(dir.join("missing.txt"));
    let why = block_on(read(&missing, 1 << 20)).unwrap_err();
    assert!(why.starts_with("Couldn't read that file."), "{why}");
}

#[test]
fn an_import_can_be_cancelled_while_it_reads() {
    let dir = temp_dir();
    let lines = (0..40_000).map(|i| format!("0.0.0.0 tracker-{i}.example.com\n"));
    std::fs::write(dir.join("hosts"), lines.collect::<String>()).unwrap();
    let file = gio::File::for_path(dir.join("hosts"));
    let cancellable = gio::Cancellable::new();
    let import = gio::CancellableFuture::new(read(&file, 32 << 20), cancellable.clone());
    let result = block_on(async move {
        glib::MainContext::ref_thread_default().invoke_local(move || cancellable.cancel());
        import.await
    });
    assert!(result.is_err());
}

#[test]
fn says_what_was_imported() {
    let table = rows::<3>(
        "
        # the block | the list | what's said
        | a.com | Imported 1 website. Save to apply.
        | a.com b.com c.com d.com @@docs.a.com @@docs.b.com ? | Imported 4 websites and 2 exceptions, skipped 1 line. Save to apply.
        | a.com @@docs.a.com | Imported 1 website and 1 exception. Save to apply.
        | /regex/ | Imported 1 URL pattern. Save to apply.
        | ? | Imported 0 websites, skipped 1 line.
        allows | a.com b.com c.com @@docs.a.com @@docs.b.com ? | Imported 3 websites, ignored 2 exceptions (allow-only mode does not use exceptions), skipped 1 line. Save to apply.
        locked | a.com b.com @@docs.a.com | Imported 2 websites, ignored 1 exception (cannot add exceptions while locked). Save to apply.
        ",
    );
    for [block, list, text] in table {
        let mode = if block == "allows" {
            WebsiteMode::Allow
        } else {
            WebsiteMode::Block
        };
        let config = make!(BlockConfig, website_mode: mode);
        let list = parse_website_import_bytes(list.replace(' ', "\n").as_bytes());
        assert_eq!(
            add(&mut BlockDraft::new(config, block == "locked"), list),
            text
        );
    }

    let mut list = parse_website_import_bytes(b"a.com\nb.com");
    (
        list.ignored_window_titles,
        list.ignored_apps,
        list.ignored_usage_limits,
    ) = (1, 2, 1);
    let mut draft = BlockDraft::new(BlockConfig::default(), false);
    assert_eq!(
        add(&mut draft, list),
        "Imported 2 websites. Save to apply. 1 window title, 2 apps, and 1 usage limit can be imported via Settings backup import."
    );
    let mut list = parse_website_import_bytes(b"");
    list.ignored_apps = 3;
    assert_eq!(
        add(&mut draft, list),
        "Imported 0 websites. 3 apps can be imported via Settings backup import."
    );

    let sites = (0..20_001).map(|i| format!("site-{i}.com\n"));
    let list = parse_website_import_bytes((sites.collect::<String>() + "?\n?").as_bytes());
    assert_eq!(
        add(&mut draft, list),
        "Imported 19998 websites, 3 over the limit of 20000, skipped 2 lines. Save to apply."
    );
}

/// What the group of `kind` says and what its switch says, for a block with one
/// website.
fn texts(kind: Rules, allow_only: bool, site: &str, caps: &Capabilities) -> [String; 2] {
    let mut config = make!(BlockConfig, websites: [site]);
    if allow_only {
        (config.website_mode, config.app_mode) = (WebsiteMode::Allow, AppMode::Allow);
    }
    let text = description(kind, &BlockDraft::new(config, false), caps);
    [text, allow_only_texts(kind, caps).1]
}

const RESTART: &str = "Restart Firefox if it's already open.";

#[test]
fn says_which_browsers_block_websites() {
    // A service that is older than the app doesn't report the browsers.
    for (chromium, firefox, browsers) in [
        (true, true, "Chrome, Edge, Brave, Chromium, and Firefox"),
        (true, false, "Chrome, Edge, Brave, and Chromium"),
        (false, true, "Firefox"),
        (false, false, "supported browsers"),
    ] {
        // Where only browsers can block all but some websites.
        let caps = make!(
            Capabilities, os: "Windows", websites: true, website_allowlist: true,
            browser_policies: true, chromium_policies: chromium, firefox_policies: firefox,
        );
        let restart = if firefox || !chromium {
            format!(" {RESTART}")
        } else {
            String::new()
        };
        let every = format!(
            "Every other website is blocked in {browsers} while the block is on. Other browsers \
             and apps aren't filtered. Subdomains are included; websites of filter lists stay \
             blocked.{restart}"
        );
        for site in ["a.com", "a.com/b"] {
            let [text, switch] = texts(Rules::Sites, true, site, &caps);
            assert_eq!(text, every);
            assert_eq!(switch, format!("Works only in {browsers}"));
        }
        let [text, _] = texts(Rules::Sites, false, "a.com/b", &caps);
        let note = format!("Entries with a path or * work only in {browsers}.{restart}");
        assert_eq!(
            text,
            format!("Blocked in every browser. Subdomains are included. {note}")
        );
    }

    let linux = Capabilities::all("Linux");
    let [text, switch] = texts(Rules::Sites, true, "a.com", &linux);
    assert_eq!(switch, "Only the websites on the list may be reached");
    assert!(!text.contains("Other browsers") && !text.contains(RESTART));
    let [text, _] = texts(Rules::Sites, true, "a.com/b", &linux);
    assert!(text.ends_with(RESTART));
    let plain = "Blocked in every browser. Subdomains are included.";
    assert_eq!(texts(Rules::Sites, false, "a.com", &linux)[0], plain);
    let none = make!(Capabilities, os: "BSD");
    assert_eq!(
        texts(Rules::Sites, false, "a.com/b", &none)[0],
        format!("{plain} Entries with a path or * don't work on BSD.")
    );
    let [text, switch] = texts(Rules::Sites, true, "a.com", &none);
    assert!(text.starts_with("Blocking all websites except these isn't available on BSD yet."));
    assert!(switch.starts_with("Isn't available on BSD yet"));
}

#[test]
fn window_titles_are_explained_and_hidden_where_they_do_not_work() {
    let all = Capabilities::all("Linux");
    let wayland = make!(Capabilities, ..all.clone(), window_titles: false);
    let macos = make!(Capabilities, os: "macOS");
    for (caps, words, shown) in [
        (
            all,
            &[
                "Plain text matches anywhere in a title",
                "case-insensitive",
                "*",
            ][..],
            true,
        ),
        (wayland, &["Wayland", "Existing rules are kept"], false),
        (macos, &["macOS", "Existing rules are kept"], false),
    ] {
        let [text, _] = texts(Rules::WindowTitles, false, "a.com", &caps);
        assert!(words.iter().all(|word| text.contains(word)), "{text}");
        for (titles, shown) in [(vec![], shown), (vec!["YouTube".to_string()], true)] {
            let config = make!(BlockConfig, window_titles: titles);
            let draft = BlockDraft::new(config, false);
            assert_eq!(is_shown(Rules::WindowTitles, &draft, &caps), shown);
        }
    }
}

#[test]
fn allowed_apps_are_explained_without_jargon() {
    let caps = Capabilities::all("Linux");
    let [text, switch] = texts(Rules::Apps, true, "a.com", &caps);
    assert_eq!(switch, "Only the apps on the list may run");
    for jargon in [
        "flatpak:<app-id>",
        "snap:<pkg>_<app>",
        "root-owned",
        "symlink",
        "executable",
    ] {
        assert!(!text.to_ascii_lowercase().contains(jargon));
    }
    #[cfg(target_os = "linux")]
    for word in ["system-installed apps", "system Flatpaks", "Snaps"] {
        assert!(text.contains(word));
    }
}

#[test]
fn counts_rules() {
    for (n, text) in [
        (0, "0"),
        (42, "42"),
        (999, "999"),
        (1_000, "1,000"),
        (2_400, "2,400"),
        (20_000, "20,000"),
        (1_234_567, "1,234,567"),
    ] {
        assert_eq!(format_count(n), text);
    }
    for (kind, allow_only, count, text) in [
        (Rules::Sites, false, 0, "Websites"),
        (Rules::Sites, true, 2_500, "Allowed websites (2,500)"),
        (Rules::UrlPatterns, false, 0, "URL patterns (extension)"),
        (Rules::UrlPatterns, false, 3, "URL patterns (extension, 3)"),
        (Rules::Apps, true, 1, "Allowed applications (1)"),
    ] {
        assert_eq!(group_title(kind, allow_only, count), text);
    }
    let (sites, exceptions) = (Rules::Sites, Rules::Exceptions);
    for (said, text) in [
        (
            says_shown(sites, false, 200, 350),
            "Showing 200 of 350 websites",
        ),
        (
            says_shown(sites, true, 350, 350),
            "Showing all 350 allowed websites",
        ),
        (
            says_shown(exceptions, false, 1, 1),
            "Showing all 1 website exception",
        ),
        (
            says_found(sites, false, 0, 2_500),
            "No matching websites out of 2,500",
        ),
        (
            says_found(sites, false, 1, 2_500),
            "1 matching website out of 2,500",
        ),
        (
            says_found(sites, true, 1_200, 2_500),
            "1,200 matching allowed websites out of 2,500",
        ),
    ] {
        assert_eq!(said, text);
    }
}

#[test]
fn finds_rules_in_a_long_list() {
    let mut sites: Vec<_> = (0..20_000).map(|i| format!("site-{i:05}.test")).collect();
    sites[5] = "example.org".into();
    // The search, how many are shown at most, how many match, and the first and the last shown.
    for (query, limit, matched, first, last) in [
        ("", PAGE_SIZE, 20_000, "site-19999.test", "site-19900.test"),
        (
            "",
            2 * PAGE_SIZE,
            20_000,
            "site-19999.test",
            "site-19800.test",
        ),
        ("EXAMPLE.ORG", PAGE_SIZE, 1, "example.org", "example.org"),
        (
            "site-00",
            PAGE_SIZE,
            999,
            "site-00999.test",
            "site-00900.test",
        ),
        ("no-such-domain", PAGE_SIZE, 0, "", ""),
    ] {
        let page = Page::new(&sites, query, limit);
        assert_eq!(page.matched, matched);
        assert_eq!(page.shown.len(), matched.min(limit));
        let ends = [page.shown.first(), page.shown.last()];
        assert_eq!(ends.map(|site| *site.unwrap_or(&"")), [first, last]);
    }
}

use deepwork_core::lists::parse_website_import_bytes;
use deepwork_core::model::{AppMode, BlockConfig, WebsiteMode};
use deepwork_core::protocol::Capabilities;
use deepwork_core::testing::{rows, temp_dir};
use gtk::gio::prelude::*;
use gtk::{gio, glib};

use super::import::{add, read};
use super::{
    PAGE_SIZE, allow_only_subtitle, apps_group_description, filter_and_paginate, format_count,
    format_domain_search_announcement, format_group_title, format_show_more_announcement,
    format_show_more_label, should_show_window_titles, website_group_description,
    website_group_description_for_rules, window_title_group_description,
};
use crate::editor::draft::BlockDraft;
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

#[test]
fn format_show_more_announcement_handles_partial_and_complete_pages() {
    assert_eq!(
        format_show_more_announcement(200, 350, "website", "websites"),
        "Showing 200 of 350 websites"
    );
    assert_eq!(
        format_show_more_announcement(350, 350, "website", "websites"),
        "Showing all 350 websites"
    );
    assert_eq!(
        format_show_more_announcement(1, 1, "website exception", "website exceptions"),
        "Showing all 1 website exception"
    );
}

/// A platform where only browsers with policies can block all but some websites.
fn browser_only_caps(os: &str, chromium: bool, firefox: bool) -> Capabilities {
    make!(
        Capabilities, os: os, websites: true, website_allowlist: true,
        website_allowlist_network: false, browser_policies: true, chromium_policies: chromium,
        firefox_policies: firefox, https_filter: false,
    )
}

#[test]
fn allowlist_copy_names_the_browsers_it_works_in() {
    // A service that is older than the app doesn't report the browsers, so the last one is general.
    for (chromium, firefox, browsers) in [
        (true, true, "Chrome, Edge, Brave, Chromium, and Firefox"),
        (true, false, "Chrome, Edge, Brave, and Chromium"),
        (false, true, "Firefox"),
        (false, false, "supported browsers"),
    ] {
        let caps = browser_only_caps("Windows", chromium, firefox);
        let desc = website_group_description(WebsiteMode::Allow, &caps);
        assert!(
            desc.contains(&format!("blocked in {browsers} while")),
            "{desc}"
        );
        assert!(
            desc.contains("Other browsers and apps aren't filtered."),
            "{desc}"
        );
        assert_eq!(
            desc.contains("Restart Firefox if it's already open."),
            firefox || !chromium,
            "{desc}"
        );
        assert_eq!(
            allow_only_subtitle(&caps),
            format!("Works only in {browsers}")
        );
    }
}

#[test]
fn linux_full_allowlist_copy_reports_full_network_coverage() {
    let caps = Capabilities::all("Linux");
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(!desc.contains("Other browsers"));
    assert!(!desc.contains("Restart Firefox"));
    assert_eq!(sub, "Only the websites on the list may be reached");
}

#[test]
fn browser_scoped_rules_description_discloses_supported_browsers() {
    let linux = Capabilities::all("Linux");
    let plain = "Blocked in every browser. Subdomains are included.";
    assert_eq!(
        website_group_description_for_rules(WebsiteMode::Block, &linux, false),
        plain
    );
    assert_eq!(
        website_group_description_for_rules(WebsiteMode::Block, &linux, true),
        format!(
            "{plain} Entries with a path or * work only in Chrome, Edge, Brave, Chromium, and \
             Firefox. Restart Firefox if it's already open."
        )
    );
    assert_eq!(
        website_group_description_for_rules(
            WebsiteMode::Block,
            &browser_only_caps("macOS", false, true),
            true
        ),
        format!(
            "{plain} Entries with a path or * work only in Firefox. Restart Firefox if it's \
             already open."
        )
    );
    let none = make!(Capabilities, os: "BSD");
    assert_eq!(
        website_group_description_for_rules(WebsiteMode::Block, &none, true),
        format!("{plain} Entries with a path or * don't work on BSD.")
    );
}

#[test]
fn format_count_and_labels_include_thousands_separators() {
    assert_eq!(format_count(0), "0");
    assert_eq!(format_count(42), "42");
    assert_eq!(format_count(999), "999");
    assert_eq!(format_count(1_000), "1,000");
    assert_eq!(format_count(2_400), "2,400");
    assert_eq!(format_count(20_000), "20,000");

    assert_eq!(
        format_show_more_label(2_400),
        "Show 100 more (2,400 remaining)"
    );
    assert_eq!(format_show_more_label(37), "Show 37 more (37 remaining)");

    assert_eq!(format_group_title("Websites", 0, 0, false), "Websites");
    assert_eq!(
        format_group_title("Websites", 2_500, 2_500, false),
        "Websites (2,500)"
    );
    assert_eq!(
        format_group_title("Websites", 3, 2_500, true),
        "Websites (3 of 2,500)"
    );
    assert_eq!(
        format_group_title("Website exceptions", 0, 150, true),
        "Website exceptions (0 of 150)"
    );
}

#[test]
fn format_domain_search_announcement_covers_zero_one_many_and_cleared() {
    assert_eq!(
        format_domain_search_announcement(0, 2_500, "website", "websites", true),
        "No matching websites out of 2,500"
    );
    assert_eq!(
        format_domain_search_announcement(1, 2_500, "website", "websites", true),
        "1 matching website out of 2,500"
    );
    assert_eq!(
        format_domain_search_announcement(12, 2_500, "website", "websites", true),
        "12 matching websites out of 2,500"
    );
    assert_eq!(
        format_domain_search_announcement(2_500, 2_500, "website", "websites", false),
        "Showing all 2,500 websites"
    );
    assert_eq!(
        format_domain_search_announcement(1, 1, "website exception", "website exceptions", false),
        "Showing all 1 website exception"
    );
}

#[test]
fn filter_and_paginate_handles_pagination_search_and_20k_domains() {
    let items: Vec<String> = (0..20_000)
        .map(|i| {
            if i == 5 {
                "example.org".to_string()
            } else {
                format!("site-{i:05}.test")
            }
        })
        .collect();

    // Unfiltered first page shows newest 100 entries in reverse order.
    let page1 = filter_and_paginate(&items, "", PAGE_SIZE);
    assert!(!page1.filtering);
    assert_eq!(page1.total, 20_000);
    assert_eq!(page1.matched, 20_000);
    assert_eq!(page1.visible.len(), 100);
    assert_eq!(page1.visible[0], "site-19999.test");
    assert_eq!(page1.visible[99], "site-19900.test");
    assert_eq!(page1.remaining, 19_900);

    // Increasing limit reveals the next 100 entries.
    let page2 = filter_and_paginate(&items, "   ", PAGE_SIZE * 2);
    assert!(!page2.filtering);
    assert_eq!(page2.visible.len(), 200);
    assert_eq!(page2.visible[100], "site-19899.test");
    assert_eq!(page2.remaining, 19_800);

    // Case-insensitive trimmed search finds an entry beyond the 100th row.
    let found = filter_and_paginate(&items, "  EXAMPLE.ORG ", PAGE_SIZE);
    assert!(found.filtering);
    assert_eq!(found.total, 20_000);
    assert_eq!(found.matched, 1);
    assert_eq!(found.visible, ["example.org"]);
    assert_eq!(found.remaining, 0);

    // Broad search paginates matching subset without exceeding the page limit.
    let broad = filter_and_paginate(&items, "site-00", PAGE_SIZE);
    assert!(broad.filtering);
    assert_eq!(broad.matched, 999);
    assert_eq!(broad.visible.len(), 100);
    assert_eq!(broad.remaining, 899);

    // Zero matches reports empty visible list with filtering=true.
    let none = filter_and_paginate(&items, "no-such-domain", PAGE_SIZE);
    assert!(none.filtering);
    assert_eq!(none.total, 20_000);
    assert_eq!(none.matched, 0);
    assert!(none.visible.is_empty());
    assert_eq!(none.remaining, 0);
}

#[test]
fn window_title_copy_explains_plain_substring_and_wildcards_and_visibility_hides_empty_unsupported()
{
    let supported = Capabilities::all("Linux");
    let desc = window_title_group_description(&supported);
    assert!(desc.contains("Plain text matches anywhere in a title"));
    assert!(desc.contains("case-insensitive"));
    assert!(desc.contains('*'));
    assert!(should_show_window_titles(&supported, 0));
    assert!(should_show_window_titles(&supported, 2));

    let wayland = make!(Capabilities, ..Capabilities::all("Linux"), window_titles: false);
    let wayland_desc = window_title_group_description(&wayland);
    assert!(wayland_desc.contains("Wayland"));
    assert!(wayland_desc.contains("Existing rules are kept"));
    assert!(!should_show_window_titles(&wayland, 0));
    assert!(should_show_window_titles(&wayland, 1));

    let macos = make!(Capabilities, os: "macOS", window_titles: false);
    let macos_desc = window_title_group_description(&macos);
    assert!(macos_desc.contains("macOS"));
    assert!(macos_desc.contains("Existing rules are kept"));
    assert!(!should_show_window_titles(&macos, 0));
    assert!(should_show_window_titles(&macos, 1));
}

#[test]
fn linux_allow_apps_copy_uses_plain_language_without_sandbox_syntax_or_jargon() {
    let caps = Capabilities::all("Linux");
    let desc = apps_group_description(AppMode::Allow, &caps);
    let text = desc.to_ascii_lowercase();
    for jargon in [
        "flatpak:<app-id>",
        "snap:<pkg>_<app>",
        "root-owned",
        "symlink",
        "executable",
    ] {
        assert!(!text.contains(jargon));
    }
    #[cfg(target_os = "linux")]
    {
        assert!(desc.contains("system-installed apps"));
        assert!(desc.contains("system Flatpaks"));
        assert!(desc.contains("Snaps"));
    }
}

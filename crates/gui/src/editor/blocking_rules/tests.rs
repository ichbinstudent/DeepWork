use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use deepwork_core::model::{AppMode, WebsiteMode};
use deepwork_core::protocol::Capabilities;
use gtk::gio::prelude::*;
use gtk::{gio, glib};

use super::{
    IgnoredExceptionsReason, ImportFeedback, LINUX_ALLOW_TOGGLE_FALLBACK_ERROR, PAGE_SIZE,
    ReadImportError, allow_only_subtitle, apps_group_description, filter_and_paginate,
    format_count, format_domain_search_announcement, format_group_title, format_import_feedback,
    format_import_summary_with_exceptions, format_show_more_announcement, format_show_more_label,
    import_file_async, should_show_window_titles, website_group_description,
    website_group_description_for_rules, window_title_group_description,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_file_path(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "deepwork-import-test-{}-{n}-{name}",
        std::process::id()
    ))
}

fn block_on_isolated<F: std::future::Future>(fut: F) -> F::Output {
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| ctx.block_on(fut))
        .expect("thread-default MainContext")
}

#[test]
fn import_file_async_reads_and_parses_off_main_thread() {
    let path = temp_file_path("hosts.txt");
    fs::write(
        &path,
        "# comment\n0.0.0.0 ads.example.com\n||tracker.example.org^\n+docs.example.org\n@@allowed.example.com\nnot a domain\n",
    )
    .expect("write temp list");

    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    let result = block_on_isolated(import_file_async(file, 1024 * 1024, cancellable));
    let _ = fs::remove_file(&path);

    let parsed = result.expect("import should succeed");
    assert_eq!(
        parsed.domains,
        vec!["ads.example.com", "tracker.example.org"]
    );
    assert_eq!(
        parsed.exceptions,
        vec!["docs.example.org", "allowed.example.com"]
    );
    assert_eq!(parsed.skipped, 1);
}

#[test]
fn import_file_async_parses_cold_turkey_ctb_files() {
    let path = temp_file_path("cold-turkey.ctb");
    fs::write(
        &path,
        r#"{"name":"Social","web":["reddit.com","@@docs.reddit.com","youtube.com/shorts","/regex/"],"windowTitles":["Discord"],"apps":["steam"]}"#,
    )
    .expect("write temp ctb");

    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    let result = block_on_isolated(import_file_async(file, 1024 * 1024, cancellable));
    let _ = fs::remove_file(&path);

    let parsed = result.expect("ctb import should succeed");
    assert_eq!(parsed.domains, vec!["reddit.com", "youtube.com/shorts"]);
    assert_eq!(parsed.exceptions, vec!["docs.reddit.com"]);
    assert_eq!(parsed.url_patterns, vec!["/regex/"]);
    assert_eq!(parsed.skipped, 0);
    assert_eq!(parsed.ignored_window_titles, 1);
    assert_eq!(parsed.ignored_apps, 1);
    assert_eq!(parsed.ignored_usage_limits, 0);
}

#[test]
fn format_import_summary_with_exceptions_includes_exception_and_skipped_counts() {
    assert_eq!(
        format_import_summary_with_exceptions(4, 0, 2, 0, 1),
        "Imported 4 websites and 2 exceptions, skipped 1 line. Save to apply."
    );
    assert_eq!(
        format_import_summary_with_exceptions(1, 0, 1, 0, 0),
        "Imported 1 website and 1 exception. Save to apply."
    );
}

#[test]
fn format_import_feedback_separates_ignored_exceptions_and_non_website_rules() {
    let allow_mode = format_import_feedback(ImportFeedback {
        added_sites: 3,
        ignored_exceptions: 2,
        ignored_exceptions_reason: Some(IgnoredExceptionsReason::AllowOnlyMode),
        skipped: 1,
        ..ImportFeedback::default()
    });
    assert_eq!(
        allow_mode,
        "Imported 3 websites, ignored 2 exceptions (allow-only mode does not use exceptions), skipped 1 line. Save to apply."
    );

    let locked = format_import_feedback(ImportFeedback {
        added_sites: 2,
        ignored_exceptions: 1,
        ignored_exceptions_reason: Some(IgnoredExceptionsReason::LockedBlock),
        ..ImportFeedback::default()
    });
    assert_eq!(
        locked,
        "Imported 2 websites, ignored 1 exception (cannot add exceptions while locked). Save to apply."
    );

    let competitor_extras = format_import_feedback(ImportFeedback {
        added_sites: 2,
        ignored_window_titles: 1,
        ignored_apps: 2,
        ignored_usage_limits: 1,
        ..ImportFeedback::default()
    });
    assert_eq!(
        competitor_extras,
        "Imported 2 websites. Save to apply. 1 window title, 2 apps, and 1 usage limit can be imported via Settings backup import."
    );

    let apps_only = format_import_feedback(ImportFeedback {
        added_sites: 0,
        ignored_apps: 3,
        ..ImportFeedback::default()
    });
    assert_eq!(
        apps_only,
        "Imported 0 websites. 3 apps can be imported via Settings backup import."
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

#[test]
fn import_file_async_respects_pre_cancelled_cancellable() {
    let path = temp_file_path("precancel.txt");
    fs::write(&path, "0.0.0.0 example.com\n").expect("write temp list");

    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    cancellable.cancel();

    let result = block_on_isolated(import_file_async(file, 1024 * 1024, cancellable));
    let _ = fs::remove_file(&path);

    assert!(matches!(result, Err(ReadImportError::Cancelled)));
}

#[test]
fn import_file_async_cancels_in_flight_read() {
    let path = temp_file_path("inflight.txt");
    let mut body = String::new();
    for i in 0..40_000 {
        body.push_str(&format!("0.0.0.0 tracker-{i}.example.com\n"));
    }
    fs::write(&path, body).expect("write temp list");

    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    let cancel_trigger = cancellable.clone();

    let ctx = glib::MainContext::new();
    let result = ctx
        .with_thread_default(|| {
            // Cancel immediately on the first main-loop tick while async read / parse is in flight.
            ctx.invoke_local(move || {
                cancel_trigger.cancel();
            });
            ctx.block_on(import_file_async(file, 32 * 1024 * 1024, cancellable))
        })
        .expect("thread-default MainContext");
    let _ = fs::remove_file(&path);

    assert!(matches!(result, Err(ReadImportError::Cancelled)));
}

#[test]
fn import_file_async_enforces_size_limit() {
    let path = temp_file_path("toolarge.txt");
    fs::write(&path, vec![b'a'; 2048]).expect("write oversized file");

    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    let result = block_on_isolated(import_file_async(file, 1024, cancellable));
    let _ = fs::remove_file(&path);

    assert!(matches!(result, Err(ReadImportError::TooLarge(1024))));
}

#[test]
fn import_file_async_reports_io_error_for_missing_file() {
    let path = temp_file_path("missing.txt");
    let _ = fs::remove_file(&path);

    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    let result = block_on_isolated(import_file_async(file, 1024 * 1024, cancellable));

    assert!(matches!(result, Err(ReadImportError::Io(_))));
}

#[test]
fn windows_allowlist_copy_warns_about_unmanaged_browsers_and_firefox_restart() {
    let caps = Capabilities {
        os: "Windows".into(),
        websites: true,
        website_allowlist: true,
        website_allowlist_network: false,
        browser_policies: true,
        chromium_policies: true,
        firefox_policies: true,
        https_filter: false,
        ..Default::default()
    };
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(desc.contains("Chrome, Edge, Brave, Chromium, and Firefox"));
    assert!(desc.contains("unmanaged browsers"));
    assert!(desc.contains("Restart already-open Firefox windows"));
    assert!(sub.contains("Windows"));
    assert!(sub.contains("unmanaged browsers"));
    assert!(sub.contains("Firefox"));
}

#[test]
fn macos_allowlist_copy_states_firefox_only_and_warns_about_chromium_safari_and_restart() {
    let caps = Capabilities {
        os: "macOS".into(),
        websites: true,
        website_allowlist: true,
        website_allowlist_network: false,
        browser_policies: true,
        chromium_policies: false,
        firefox_policies: true,
        https_filter: false,
        ..Default::default()
    };
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(desc.contains("Firefox only"));
    assert!(desc.contains("Chrome, Edge, Brave, Safari"));
    assert!(desc.contains("unmanaged browsers"));
    assert!(desc.contains("Restart already-open Firefox windows"));
    assert!(sub.contains("Firefox only on macOS"));
    assert!(sub.contains("Chrome, Safari"));
    assert!(sub.contains("restart"));
}

#[test]
fn linux_full_allowlist_copy_reports_full_network_coverage() {
    let caps = Capabilities::all("Linux");
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(!desc.contains("unmanaged browsers"));
    assert!(!desc.contains("Restart already-open Firefox"));
    assert_eq!(sub, "Only the websites on the list may be reached");
}

#[test]
fn legacy_daemon_allowlist_copy_falls_back_gracefully() {
    let caps = Capabilities {
        os: "Windows".into(),
        websites: true,
        website_allowlist: true,
        browser_policies: true,
        https_filter: false,
        ..Default::default()
    };
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(desc.contains("supported browsers"));
    assert!(desc.contains("unmanaged browsers"));
    assert!(desc.contains("Restart already-open Firefox windows"));
    assert!(sub.contains("unmanaged browsers"));
    assert!(sub.contains("restart"));
}

#[test]
fn browser_scoped_rules_description_discloses_supported_browsers() {
    let linux = Capabilities::all("Linux");
    let plain = website_group_description_for_rules(WebsiteMode::Block, &linux, false);
    assert!(!plain.contains("unmanaged browsers"));

    let with_paths = website_group_description_for_rules(WebsiteMode::Block, &linux, true);
    assert!(with_paths.contains("Chrome, Edge, Brave, Chromium, and Firefox"));
    assert!(with_paths.contains("unmanaged browsers"));
    assert!(with_paths.contains("Restart already-open Firefox windows"));

    let macos = Capabilities {
        os: "macOS".into(),
        websites: true,
        browser_policies: true,
        chromium_policies: false,
        firefox_policies: true,
        ..Default::default()
    };
    let macos_desc = website_group_description_for_rules(WebsiteMode::Block, &macos, true);
    assert!(macos_desc.contains("Firefox only on macOS"));
    assert!(macos_desc.contains("Chrome, Edge, Brave, Safari"));
    assert!(macos_desc.contains("Restart already-open Firefox windows"));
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
    assert_eq!(found.visible, vec!["example.org"]);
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

    let wayland = Capabilities {
        window_titles: false,
        ..Capabilities::all("Linux")
    };
    let wayland_desc = window_title_group_description(&wayland);
    assert!(wayland_desc.contains("Wayland"));
    assert!(wayland_desc.contains("Existing rules are kept"));
    assert!(!should_show_window_titles(&wayland, 0));
    assert!(should_show_window_titles(&wayland, 1));

    let macos = Capabilities {
        os: "macOS".into(),
        window_titles: false,
        ..Default::default()
    };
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
    for text in [desc.as_str(), LINUX_ALLOW_TOGGLE_FALLBACK_ERROR] {
        assert!(!text.contains("flatpak:<app-id>"));
        assert!(!text.contains("snap:<pkg>_<app>"));
        assert!(!text.to_ascii_lowercase().contains("root-owned"));
        assert!(!text.to_ascii_lowercase().contains("symlink"));
        assert!(!text.to_ascii_lowercase().contains("executable"));
    }
    #[cfg(target_os = "linux")]
    {
        assert!(desc.contains("system-installed apps"));
        assert!(desc.contains("system Flatpaks"));
        assert!(desc.contains("Snaps"));
    }
}

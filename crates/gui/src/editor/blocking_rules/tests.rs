use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use deepwork_core::model::WebsiteMode;
use deepwork_core::protocol::Capabilities;
use gtk::gio::prelude::*;
use gtk::{gio, glib};

use super::{
    ReadImportError, allow_only_subtitle, format_import_summary_with_exceptions, import_file_async,
    website_group_description,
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
        r#"{"name":"Social","web":["reddit.com","@@docs.reddit.com","youtube.com/shorts"]}"#,
    )
    .expect("write temp ctb");

    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    let result = block_on_isolated(import_file_async(file, 1024 * 1024, cancellable));
    let _ = fs::remove_file(&path);

    let parsed = result.expect("ctb import should succeed");
    assert_eq!(parsed.domains, vec!["reddit.com"]);
    assert_eq!(parsed.exceptions, vec!["docs.reddit.com"]);
    assert_eq!(parsed.skipped, 1);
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

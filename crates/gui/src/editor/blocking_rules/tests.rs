use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk::gio::prelude::*;
use gtk::{gio, glib};

use super::{ReadImportError, import_file_async};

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
        "# comment\n0.0.0.0 ads.example.com\n||tracker.example.org^\nnot a domain\n",
    )
    .expect("write temp list");

    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    let result = block_on_isolated(import_file_async(file, 1024 * 1024, cancellable));
    let _ = fs::remove_file(&path);

    let (domains, skipped) = result.expect("import should succeed");
    assert_eq!(domains, vec!["ads.example.com", "tracker.example.org"]);
    assert_eq!(skipped, 1);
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

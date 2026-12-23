use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk::gio::prelude::*;
use gtk::{gio, glib};

use super::{ReadImportError, read_file_bounded_async, write_file_bytes_async};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_file_path(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "deepwork-file-io-test-{}-{n}-{name}",
        std::process::id()
    ))
}

fn block_on_isolated<F: std::future::Future>(fut: F) -> F::Output {
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| ctx.block_on(fut))
        .expect("thread-default MainContext")
}

#[test]
fn read_file_bounded_async_reads_exact_limit_and_rejects_oversized() {
    let limit = 128 * 1024;

    let exact_path = temp_file_path("exact.bin");
    let exact_data = vec![b'x'; limit];
    fs::write(&exact_path, &exact_data).expect("write exact-limit file");
    let exact_file = gio::File::for_path(&exact_path);
    let read_exact = block_on_isolated(read_file_bounded_async(
        &exact_file,
        limit,
        gio::Cancellable::NONE,
    ))
    .expect("file at exact limit should succeed");
    let _ = fs::remove_file(&exact_path);
    assert_eq!(read_exact.len(), limit);
    assert_eq!(read_exact, exact_data);

    // Oversized file (5x the limit): streaming stops immediately once the
    // limit is crossed instead of reading the entire file.
    let oversized_path = temp_file_path("oversized.bin");
    fs::write(&oversized_path, vec![b'y'; limit * 5]).expect("write oversized file");
    let oversized_file = gio::File::for_path(&oversized_path);
    let err = block_on_isolated(read_file_bounded_async(
        &oversized_file,
        limit,
        gio::Cancellable::NONE,
    ))
    .unwrap_err();
    let _ = fs::remove_file(&oversized_path);
    assert!(matches!(err, ReadImportError::TooLarge(n) if n == limit));
}

#[test]
fn read_file_bounded_async_handles_cancellation_and_missing_file() {
    let path = temp_file_path("precancel.bin");
    fs::write(&path, b"hello").expect("write temp file");
    let file = gio::File::for_path(&path);
    let cancellable = gio::Cancellable::new();
    cancellable.cancel();

    let err =
        block_on_isolated(read_file_bounded_async(&file, 1024, Some(&cancellable))).unwrap_err();
    let _ = fs::remove_file(&path);
    assert!(matches!(err, ReadImportError::Cancelled));

    let missing_path = temp_file_path("does-not-exist.bin");
    let _ = fs::remove_file(&missing_path);
    let missing_file = gio::File::for_path(&missing_path);
    let err = block_on_isolated(read_file_bounded_async(
        &missing_file,
        1024,
        gio::Cancellable::NONE,
    ))
    .unwrap_err();
    assert!(matches!(err, ReadImportError::Io(_)));
}

#[test]
fn write_file_bytes_async_creates_and_replaces_destination() {
    let path = temp_file_path("export.json");
    let _ = fs::remove_file(&path);
    let file = gio::File::for_path(&path);

    block_on_isolated(write_file_bytes_async(&file, b"{\"first\":1}\n".to_vec()))
        .expect("initial async write should succeed");
    assert_eq!(
        fs::read(&path).expect("read first write"),
        b"{\"first\":1}\n"
    );

    block_on_isolated(write_file_bytes_async(&file, b"{\"second\":2}\n".to_vec()))
        .expect("replace async write should succeed");
    assert_eq!(
        fs::read(&path).expect("read replaced write"),
        b"{\"second\":2}\n"
    );
    let _ = fs::remove_file(&path);
}

#[test]
fn write_file_bytes_async_reports_error_for_nonexistent_parent_dir() {
    let missing_dir = temp_file_path("no-such-dir");
    let path = missing_dir.join("child.json");
    let file = gio::File::for_path(&path);

    let err = block_on_isolated(write_file_bytes_async(&file, b"{}\n".to_vec())).unwrap_err();
    assert!(
        !err.message().is_empty(),
        "expected non-empty gio::Error message"
    );
}

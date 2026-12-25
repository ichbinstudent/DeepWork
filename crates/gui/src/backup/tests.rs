use deepwork_core::import::{CompetitorSummary, ImportDecodeError, decode_import_bytes};
use deepwork_core::lists::CompetitorFormat;
use deepwork_core::protocol::{ImportReport, MAX_IPC_FRAME};

use super::{format_competitor_confirm_body, format_decode_error, format_report_toast};

#[test]
fn format_report_toast_includes_settings_applied_and_counts() {
    assert_eq!(
        format_report_toast(&ImportReport::default()),
        "Configuration imported"
    );

    let report = ImportReport {
        blocks_added: 2,
        blocks_updated: 1,
        blocks_skipped: 3,
        settings_applied: true,
        stats_days_merged: 1,
        ..ImportReport::default()
    };
    assert_eq!(
        format_report_toast(&report),
        "Imported: 2 added, 1 updated, 3 unchanged, settings applied, 1 day of statistics merged"
    );

    let settings_only = ImportReport {
        settings_applied: true,
        ..ImportReport::default()
    };
    assert_eq!(
        format_report_toast(&settings_only),
        "Imported: settings applied"
    );
}

#[test]
fn format_competitor_confirm_body_preserves_gui_copy_and_uses_shared_clauses() {
    let summary = CompetitorSummary {
        format: CompetitorFormat::ColdTurkey,
        imported_domains: 1,
        imported_exceptions: 2,
        imported_url_patterns: 0,
        imported_url_pattern_exceptions: 0,
        imported_window_titles: 2,
        imported_apps: 1,
        imported_usage_limits: 0,
        skipped_rules: 1,
    };
    let body = format_competitor_confirm_body(1, &summary);
    assert!(
        body.starts_with(
            "Detected Cold Turkey Blocker export: 1 block (1 website, 2 exceptions, 2 window titles, 1 app, 1 unsupported rule skipped)."
        ),
        "unexpected body: {body}"
    );
    assert!(body.contains("Merge adds new blocks"));
    assert!(body.contains("Replace All removes existing blocks first"));

    let lb_summary = CompetitorSummary {
        format: CompetitorFormat::LeechBlock,
        imported_domains: 2,
        imported_exceptions: 0,
        imported_url_patterns: 0,
        imported_url_pattern_exceptions: 0,
        imported_window_titles: 0,
        imported_apps: 0,
        imported_usage_limits: 1,
        skipped_rules: 0,
    };
    let lb_body = format_competitor_confirm_body(1, &lb_summary);
    assert!(
        lb_body.starts_with("Detected LeechBlock NG export: 1 block (2 websites, 1 usage limit)."),
        "unexpected body: {lb_body}"
    );
}

#[test]
fn format_decode_error_matches_gui_toast_wording() {
    let too_large = ImportDecodeError::TooLarge {
        max_bytes: MAX_IPC_FRAME,
    };
    assert_eq!(
        format_decode_error(&too_large),
        "Backup file exceeds the 4 MiB transfer limit"
    );

    let bad_json = decode_import_bytes(br#"{"format_version":1,"blocks":"bad"}"#).unwrap_err();
    assert!(format_decode_error(&bad_json).starts_with("Invalid backup JSON: "));

    let unrecognized = ImportDecodeError::UnrecognizedFormat("Unsupported file".into());
    assert_eq!(format_decode_error(&unrecognized), "Unsupported file");
}

#[test]
fn load_import_file_async_handles_valid_oversized_and_missing_files() {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use gtk::{gio, glib};

    use super::{BackupLoadError, load_import_file_async};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let temp = |name: &str| {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "deepwork-backup-test-{}-{n}-{name}",
            std::process::id()
        ))
    };
    fn block_on_isolated<F: std::future::Future>(fut: F) -> F::Output {
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| ctx.block_on(fut))
            .expect("thread-default MainContext")
    }

    // Valid Cold Turkey .ctb file
    let ctb_path = temp("social.ctb");
    fs::write(&ctb_path, r#"{"name":"Social","web":["reddit.com"]}"#).expect("write ctb");
    let ctb_file = gio::File::for_path(&ctb_path);
    let loaded = block_on_isolated(load_import_file_async(&ctb_file, MAX_IPC_FRAME))
        .expect("ctb should load asynchronously");
    let _ = fs::remove_file(&ctb_path);
    assert_eq!(loaded.blocks.len(), 1);
    assert_eq!(
        loaded.competitor.map(|c| c.format),
        Some(CompetitorFormat::ColdTurkey)
    );

    // Oversized file exceeding MAX_IPC_FRAME (4 MiB)
    let big_path = temp("oversized.json");
    fs::write(&big_path, vec![b' '; MAX_IPC_FRAME + 128 * 1024]).expect("write oversized");
    let big_file = gio::File::for_path(&big_path);
    let err = block_on_isolated(load_import_file_async(&big_file, MAX_IPC_FRAME)).unwrap_err();
    let _ = fs::remove_file(&big_path);
    assert!(
        matches!(err, BackupLoadError::Message(ref msg) if msg == "Backup file exceeds the 4 MiB transfer limit"),
        "unexpected error: {err:?}"
    );

    // Missing file reports exact read error prefix
    let missing_path = temp("missing.json");
    let _ = fs::remove_file(&missing_path);
    let missing_file = gio::File::for_path(&missing_path);
    let err = block_on_isolated(load_import_file_async(&missing_file, MAX_IPC_FRAME)).unwrap_err();
    assert!(
        matches!(err, BackupLoadError::Message(ref msg) if msg.starts_with("Couldn't read backup file: ")),
        "unexpected error: {err:?}"
    );
}

#[test]
fn save_export_bundle_async_writes_pretty_json_with_trailing_newline() {
    use std::collections::BTreeMap;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use deepwork_core::model::Settings;
    use deepwork_core::protocol::{DayStats, EXPORT_FORMAT_VERSION, ExportBundle};
    use gtk::{gio, glib};

    use super::save_export_bundle_async;

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "deepwork-backup-save-{}-{n}-export.json",
        std::process::id()
    ));

    let mut stats = BTreeMap::new();
    stats.insert("2026-12-23".to_string(), DayStats::default());
    let bundle = ExportBundle {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: None,
        deepwork_version: None,
        blocks: Vec::new(),
        custom_lists: Vec::new(),
        settings: Settings::default(),
        stats: Some(stats),
        sessions: None,
    };

    let ctx = glib::MainContext::new();
    let msg = ctx
        .with_thread_default(|| {
            ctx.block_on(save_export_bundle_async(
                &gio::File::for_path(&path),
                bundle,
            ))
        })
        .expect("thread-default MainContext")
        .expect("async backup save should succeed");
    let written = fs::read_to_string(&path).expect("read exported json");
    let _ = fs::remove_file(&path);

    assert!(
        written.ends_with('\n'),
        "exported JSON should end with newline"
    );
    let parsed: ExportBundle = serde_json::from_str(&written).expect("valid exported JSON");
    assert_eq!(parsed.format_version, EXPORT_FORMAT_VERSION);
    assert!(
        msg.contains("Exported 0 blocks and 1 day of statistics to "),
        "unexpected toast message: {msg}"
    );
}

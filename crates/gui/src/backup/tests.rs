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
        "Imported: 2 added, 1 updated, 3 unchanged, settings applied, 1 stats day merged"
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
        skipped_rules: 1,
    };
    let body = format_competitor_confirm_body(1, &summary);
    assert!(
        body.starts_with(
            "Detected Cold Turkey Blocker export: 1 block (1 website, 2 exceptions, 1 unsupported rule skipped)."
        ),
        "unexpected body: {body}"
    );
    assert!(body.contains("Merge adds new blocks"));
    assert!(body.contains("Replace All removes existing blocks first"));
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

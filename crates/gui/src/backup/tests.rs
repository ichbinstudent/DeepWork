use deepwork_core::import::{CompetitorSummary, ImportDecodeError, decode_import_bytes};
use deepwork_core::lists::CompetitorFormat;
use deepwork_core::protocol::{DayStats, EXPORT_FORMAT_VERSION, ExportBundle, ImportReport};
use deepwork_core::testing::temp_dir;

use super::*;
use crate::util::block_on;

#[test]
fn says_what_was_imported() {
    let applied = make!(ImportReport, settings_applied: true);
    let all = make!(
        ImportReport, blocks_added: 2, blocks_updated: 1, blocks_skipped: 3,
        settings_applied: true, stats_days_merged: 1,
    );
    for (report, text) in [
        (ImportReport::default(), "Configuration imported"),
        (applied, "Imported: settings applied"),
        (
            all,
            "Imported: 2 added, 1 updated, 3 unchanged, settings applied, 1 day of statistics merged",
        ),
    ] {
        assert_eq!(format_report_toast(&report), text);
    }
}

#[test]
fn says_what_a_file_contains() {
    let cold_turkey = CompetitorSummary {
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
    let leech_block = CompetitorSummary {
        format: CompetitorFormat::LeechBlock,
        imported_domains: 2,
        imported_exceptions: 0,
        imported_window_titles: 0,
        imported_apps: 0,
        imported_usage_limits: 1,
        skipped_rules: 0,
        ..cold_turkey
    };
    for (blocks, days, competitor, text) in [
        (
            1,
            None,
            Some(cold_turkey),
            "Detected Cold Turkey Blocker export: 1 block (1 website, 2 exceptions, 2 window titles, 1 app, 1 unsupported rule skipped).",
        ),
        (
            1,
            None,
            Some(leech_block),
            "Detected LeechBlock NG export: 1 block (2 websites, 1 usage limit).",
        ),
        (
            2,
            None,
            None,
            "This backup contains 2 blocks and global settings.",
        ),
        (
            1,
            Some("3 days"),
            None,
            "This backup contains 1 block, global settings, and 3 days of statistics.",
        ),
    ] {
        let content = describe(blocks, days, competitor.as_ref());
        let (what, how) = content.split_once("\n\n").unwrap();
        assert_eq!(what, text);
        assert!(how.starts_with("Merge adds new blocks"), "{how}");
        assert!(
            how.contains("Replace All removes existing blocks first"),
            "{how}"
        );
    }
}

#[test]
fn says_what_is_wrong_with_a_file() {
    let dir = temp_dir();
    let load = |name: &str| block_on(load(&gio::File::for_path(dir.join(name))));
    let too_large = vec![b' '; MAX_IPC_FRAME + 128 * 1024];
    std::fs::write(dir.join("large.json"), too_large).unwrap();
    std::fs::write(
        dir.join("wrong.json"),
        r#"{"format_version":1,"blocks":"bad"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("social.ctb"),
        r#"{"name":"Social","web":["reddit.com"]}"#,
    )
    .unwrap();
    assert_eq!(
        load("large.json").unwrap_err(),
        "Backup file exceeds the 4 MiB transfer limit"
    );
    assert!(
        load("wrong.json")
            .unwrap_err()
            .starts_with("Invalid backup JSON: ")
    );
    assert!(
        load("missing.json")
            .unwrap_err()
            .starts_with("Couldn't read backup file: ")
    );
    let unknown = ImportDecodeError::UnrecognizedFormat("Unsupported file".into());
    assert_eq!(format_decode_error(&unknown), "Unsupported file");
    let social = load("social.ctb").unwrap();
    assert_eq!(social.blocks.len(), 1);
    assert_eq!(
        social.competitor.unwrap().format,
        CompetitorFormat::ColdTurkey
    );
}

#[test]
fn a_backup_can_be_read_again() {
    let dir = temp_dir();
    let stats = Some([("2026-12-23".to_string(), DayStats::default())].into());
    let bundle = make!(ExportBundle, format_version: EXPORT_FORMAT_VERSION, stats: stats);
    let file = gio::File::for_path(dir.join("export.json"));
    let done = block_on(save(&file, bundle)).unwrap();
    assert_eq!(
        done,
        "Exported 0 blocks and 1 day of statistics to export.json"
    );
    let written = std::fs::read_to_string(dir.join("export.json")).unwrap();
    assert!(written.ends_with("\n}\n"));
    let bundle = decode_import_bytes(written.as_bytes()).unwrap().bundle;
    assert_eq!(bundle.format_version, EXPORT_FORMAT_VERSION);
    assert_eq!(bundle.stats.unwrap().len(), 1);
}

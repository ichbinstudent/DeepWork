use std::io;

use super::*;

struct FailingReader;

impl io::Read for FailingReader {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))
    }
}

#[test]
fn decode_native_backup_succeeds_for_slice_and_reader() {
    let valid =
        br#"{"format_version":1,"blocks":[],"settings":{"block_doh":true,"https_filter":false}}"#;

    let from_slice = decode_import_bytes(valid).expect("valid native backup should decode");
    assert_eq!(from_slice.format_version, 1);
    assert!(from_slice.competitor.is_none());

    let from_reader = read_bounded_import(&valid[..]).expect("bounded reader should decode");
    assert_eq!(from_reader, from_slice);
}

#[test]
fn decode_rejects_oversized_input() {
    let oversized = vec![b' '; MAX_IPC_FRAME + 1];

    let slice_err = decode_import_bytes(&oversized).unwrap_err();
    assert!(matches!(
        slice_err,
        ImportDecodeError::TooLarge {
            max_bytes: MAX_IPC_FRAME
        }
    ));
    assert!(
        slice_err.to_string().contains("4 MiB"),
        "unexpected error: {slice_err}"
    );

    let reader_err = read_bounded_import(oversized.as_slice()).unwrap_err();
    assert!(matches!(
        reader_err,
        ImportDecodeError::TooLarge {
            max_bytes: MAX_IPC_FRAME
        }
    ));
    assert!(
        reader_err.to_string().contains("4 MiB"),
        "unexpected error: {reader_err}"
    );
}

#[test]
fn decode_selects_json_error_for_malformed_native_backup() {
    let bad_native = br#"{"format_version":1,"blocks":"oops"}"#;
    let err = decode_import_bytes(bad_native).unwrap_err();
    assert!(matches!(err, ImportDecodeError::InvalidBackupJson(_)));
    assert!(
        err.to_string().contains("invalid backup JSON"),
        "unexpected error: {err}"
    );
    assert!(std::error::Error::source(&err).is_some());
}

#[test]
fn decode_falls_back_to_cold_turkey_and_leechblock() {
    let ctb = br#"{
        "name": "Social",
        "web": ["reddit.com", "@@docs.reddit.com", "youtube.com/shorts"],
        "win": ["Discord"],
        "apps": ["steam"],
        "schedule": [{"day": "mon"}]
    }"#;
    let loaded = decode_import_bytes(ctb).expect("Cold Turkey .ctb should decode");
    assert_eq!(loaded.blocks.len(), 1);
    assert_eq!(
        loaded.blocks[0].config.websites,
        vec!["reddit.com", "youtube.com/shorts"]
    );
    assert_eq!(
        loaded.blocks[0].config.website_exceptions,
        vec!["docs.reddit.com"]
    );
    assert_eq!(loaded.blocks[0].config.window_titles, vec!["Discord"]);
    assert_eq!(loaded.blocks[0].config.apps, vec!["steam"]);
    assert_eq!(
        loaded.competitor,
        Some(CompetitorSummary {
            format: CompetitorFormat::ColdTurkey,
            imported_domains: 2,
            imported_exceptions: 1,
            imported_url_patterns: 0,
            imported_url_pattern_exceptions: 0,
            imported_window_titles: 1,
            imported_apps: 1,
            imported_usage_limits: 0,
            skipped_rules: 1,
        })
    );

    let lb =
        b"setName1=News\nsites1=cnn.com bbc.com +docs.bbc.com\nlimitMins1=30\ntimes1=0900-1700\n";
    let loaded = read_bounded_import(&lb[..]).expect("LeechBlockOptions.txt should decode");
    assert_eq!(loaded.blocks.len(), 1);
    assert_eq!(loaded.blocks[0].config.name, "News");
    assert_eq!(loaded.blocks[0].config.websites, vec!["cnn.com", "bbc.com"]);
    assert_eq!(
        loaded.blocks[0].config.website_exceptions,
        vec!["docs.bbc.com"]
    );
    assert!(loaded.blocks[0].config.usage_limit_enabled);
    assert_eq!(loaded.blocks[0].config.usage_limit_minutes, 30);
    assert_eq!(
        loaded.competitor,
        Some(CompetitorSummary {
            format: CompetitorFormat::LeechBlock,
            imported_domains: 2,
            imported_exceptions: 1,
            imported_url_patterns: 0,
            imported_url_pattern_exceptions: 0,
            imported_window_titles: 0,
            imported_apps: 0,
            imported_usage_limits: 1,
            skipped_rules: 1,
        })
    );
}

#[test]
fn decode_returns_unrecognized_for_invalid_or_non_utf8_input() {
    let err = decode_import_bytes(b"not json at all").unwrap_err();
    assert!(matches!(err, ImportDecodeError::UnrecognizedFormat(_)));

    let err = decode_import_bytes(&[0xff, 0xfe, 0x00]).unwrap_err();
    assert!(matches!(err, ImportDecodeError::UnrecognizedFormat(_)));
}

#[test]
fn read_bounded_import_propagates_io_errors() {
    let err = read_bounded_import(FailingReader).unwrap_err();
    assert!(matches!(err, ImportDecodeError::Io(_)));
    assert!(err.to_string().contains("cannot read input"));
    assert!(std::error::Error::source(&err).is_some());
}

#[test]
fn import_report_clauses_formats_all_fields_and_plurals() {
    assert!(import_report_clauses(&ImportReport::default()).is_empty());

    let single = ImportReport {
        blocks_added: 1,
        blocks_updated: 0,
        blocks_skipped: 0,
        settings_applied: true,
        stats_days_merged: 1,
        ..ImportReport::default()
    };
    assert_eq!(
        import_report_clauses(&single),
        vec!["1 added", "settings applied", "1 day of statistics merged"]
    );

    let full = ImportReport {
        blocks_added: 2,
        blocks_updated: 3,
        blocks_skipped: 4,
        settings_applied: true,
        stats_days_merged: 5,
        ..ImportReport::default()
    };
    assert_eq!(
        import_report_clauses(&full),
        vec![
            "2 added",
            "3 updated",
            "4 unchanged",
            "settings applied",
            "5 days of statistics merged",
        ]
    );
}

#[test]
fn competitor_summary_clauses_formats_optional_fields_and_nouns() {
    let minimal = CompetitorSummary {
        format: CompetitorFormat::ColdTurkey,
        imported_domains: 1,
        imported_exceptions: 0,
        imported_url_patterns: 0,
        imported_url_pattern_exceptions: 0,
        imported_window_titles: 0,
        imported_apps: 0,
        imported_usage_limits: 0,
        skipped_rules: 0,
    };
    assert_eq!(
        competitor_summary_clauses(&minimal, "domain", "domains"),
        vec!["1 domain"]
    );
    assert_eq!(
        competitor_summary_clauses(&minimal, "website", "websites"),
        vec!["1 website"]
    );

    let full = CompetitorSummary {
        format: CompetitorFormat::LeechBlock,
        imported_domains: 2,
        imported_exceptions: 1,
        imported_url_patterns: 0,
        imported_url_pattern_exceptions: 0,
        imported_window_titles: 1,
        imported_apps: 1,
        imported_usage_limits: 1,
        skipped_rules: 1,
    };
    assert_eq!(
        competitor_summary_clauses(&full, "domain", "domains"),
        vec![
            "2 domains",
            "1 exception",
            "1 window title",
            "1 app",
            "1 usage limit",
            "1 unsupported rule skipped",
        ]
    );

    let plural_all = CompetitorSummary {
        format: CompetitorFormat::ColdTurkey,
        imported_domains: 3,
        imported_exceptions: 2,
        imported_url_patterns: 0,
        imported_url_pattern_exceptions: 0,
        imported_window_titles: 2,
        imported_apps: 3,
        imported_usage_limits: 2,
        skipped_rules: 4,
    };
    assert_eq!(
        competitor_summary_clauses(&plural_all, "website", "websites"),
        vec![
            "3 websites",
            "2 exceptions",
            "2 window titles",
            "3 apps",
            "2 usage limits",
            "4 unsupported rules skipped",
        ]
    );

    let apps_only = CompetitorSummary {
        format: CompetitorFormat::ColdTurkey,
        imported_domains: 0,
        imported_exceptions: 0,
        imported_url_patterns: 0,
        imported_url_pattern_exceptions: 0,
        imported_window_titles: 1,
        imported_apps: 2,
        imported_usage_limits: 0,
        skipped_rules: 0,
    };
    assert_eq!(
        competitor_summary_clauses(&apps_only, "website", "websites"),
        vec!["1 window title", "2 apps"]
    );
}

#[test]
fn decode_strips_utf8_bom_for_native_and_cold_turkey() {
    let native_bom = b"\xEF\xBB\xBF  {\"format_version\":1,\"blocks\":[],\"settings\":{\"block_doh\":true,\"https_filter\":false}}";
    let loaded = decode_import_bytes(native_bom).expect("BOM native backup should decode");
    assert_eq!(loaded.format_version, 1);
    assert!(loaded.competitor.is_none());

    let ctb_bom = b"\xEF\xBB\xBF {\"name\":\"Social\",\"web\":[\"reddit.com\"]}";
    let loaded = decode_import_bytes(ctb_bom).expect("BOM Cold Turkey should decode");
    assert_eq!(loaded.blocks.len(), 1);
    assert_eq!(loaded.blocks[0].config.websites, vec!["reddit.com"]);
    assert_eq!(
        loaded.competitor.map(|c| c.format),
        Some(CompetitorFormat::ColdTurkey)
    );
}

#[test]
fn decode_preserves_malformed_format_version_errors_for_syntax_and_non_object() {
    let truncated_native = br#"{"format_version":1,"blocks":["#;
    let err = decode_import_bytes(truncated_native).unwrap_err();
    assert!(matches!(err, ImportDecodeError::InvalidBackupJson(_)));

    let array_with_format_version = br#"[{"format_version":1}]"#;
    let err = decode_import_bytes(array_with_format_version).unwrap_err();
    assert!(matches!(err, ImportDecodeError::InvalidBackupJson(_)));

    let ctb_only_unsupported =
        br#"{"name":"Empty","web":["chrome://settings","file:///etc/hosts"]}"#;
    let err = decode_import_bytes(ctb_only_unsupported).unwrap_err();
    assert!(
        matches!(err, ImportDecodeError::UnrecognizedFormat(ref msg) if msg.contains("2 unsupported rules skipped")),
        "unexpected error: {err:?}"
    );
}

#[test]
fn decode_large_cold_turkey_payload_single_pass() {
    let mut payload = String::from(r#"{"name":"Large","web":["#);
    for i in 0..42_000 {
        if i > 0 {
            payload.push(',');
        }
        payload.push_str(&format!("\"site-{i:05}.example.com\""));
    }
    payload.push_str("]}");
    assert!(
        payload.len() >= 1024 * 1024 && payload.len() <= MAX_IPC_FRAME,
        "unexpected fixture size: {}",
        payload.len()
    );

    let loaded = decode_import_bytes(payload.as_bytes()).expect("large .ctb should decode");
    assert_eq!(
        loaded.competitor.map(|c| c.format),
        Some(CompetitorFormat::ColdTurkey)
    );
    assert_eq!(loaded.blocks.len(), 1);
    assert!(!loaded.blocks[0].config.websites.is_empty());
}

use super::super::*;

#[test]
fn warning_minutes_validation_parsing_and_serde() {
    assert_eq!(Settings::default().warning_minutes, vec![5, 1]);

    // Backward compatibility: older JSON without warning_minutes uses default [5, 1].
    let legacy: Settings =
        serde_json::from_str(r#"{"block_doh":false,"https_filter":true}"#).unwrap();
    assert!(!legacy.block_doh);
    assert!(legacy.https_filter);
    assert_eq!(legacy.warning_minutes, vec![5, 1]);

    // Explicit empty array disables warnings.
    let disabled: Settings =
        serde_json::from_str(r#"{"block_doh":true,"https_filter":false,"warning_minutes":[]}"#)
            .unwrap();
    assert!(disabled.warning_minutes.is_empty());

    // Normalization: deduplicated and sorted descending.
    assert_eq!(
        validate_warning_minutes(&[1, 5, 5, 10]).unwrap(),
        vec![10, 5, 1]
    );
    assert_eq!(validate_warning_minutes(&[]).unwrap(), Vec::<u32>::new());
    assert_eq!(
        parse_warning_minutes(" 1 , 15, 5, 5 ").unwrap(),
        vec![15, 5, 1]
    );
    assert_eq!(parse_warning_minutes("   ").unwrap(), Vec::<u32>::new());
    assert_eq!(format_warning_minutes(&[15, 5, 1]), "15, 5, 1");
    assert_eq!(format_warning_minutes(&[]), "");

    // Invalid inputs rejected.
    assert!(validate_warning_minutes(&[0]).is_err());
    assert!(validate_warning_minutes(&[61]).is_err());
    assert!(validate_warning_minutes(&[1, 2, 3, 4, 5, 6]).is_err());
    assert!(parse_warning_minutes("abc").is_err());
    assert!(parse_warning_minutes("-5").is_err());
    assert!(parse_warning_minutes("5,,1").is_err());
    assert!(parse_warning_minutes("5,").is_err());
    assert!(parse_warning_minutes("0, 5").is_err());
    assert!(parse_warning_minutes("65").is_err());
    assert!(parse_warning_minutes("1, 2, 3, 4, 5, 6").is_err());

    // Changing warning_minutes is never considered weakening.
    let old = Settings::default();
    let new = Settings {
        warning_minutes: vec![],
        ..old.clone()
    };
    assert!(settings_weakening(&old, &new).is_empty());
}

use super::*;

#[test]
fn times() {
    let shape = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_digit() {
                    '9'
                } else if c.is_alphabetic() {
                    'a'
                } else {
                    c
                }
            })
            .collect()
    };
    assert_eq!(shape(&format_time(now())), "99:99");
    assert_eq!(shape(&format_time(now() + 3.0 * 86_400.0)), "aaa 99:99");
    let later = format_time(now() + 40.0 * 86_400.0);
    assert!(
        matches!(shape(&later).as_str(), "9 aaa 99:99" | "99 aaa 99:99"),
        "{later}"
    );
    assert_eq!(format_time(f64::MAX), "");
}

#[test]
fn schedule_descriptions() {
    let weekdays: Vec<[u32; 2]> = (0..5).map(|d| [d * 1440 + 540, d * 1440 + 1020]).collect();
    assert_eq!(describe_schedule(&weekdays), "Weekdays 09:00–17:00");
    assert_eq!(describe_schedule(&[[0, 7 * 1440]]), "Every day all day");
    assert_eq!(
        describe_schedule(&[[5 * 1440 + 600, 5 * 1440 + 720]]),
        "Sat 10:00–12:00"
    );
    assert_eq!(describe_schedule(&[[0, 60], [1440, 1560]]), "3 h per week");
}

#[test]
fn durations() {
    assert_eq!(format_duration(3900.0), "1 h 5 min");
    assert_eq!(format_duration(3600.0), "1 h");
    assert_eq!(format_duration(2.0 * 86_400.0), "2 d");
    assert_eq!(format_duration(2.0 * 86_400.0 + 3600.0), "2 d 1 h");
    assert_eq!(format_duration(59.0), "59 s");
    assert_eq!(format_clock(3725.0), "1:02:05");
    assert_eq!(format_clock(65.0), "01:05");
}

#[test]
fn response_codes_are_optional_and_forward_compatible() {
    use crate::protocol::{ErrorCode, Response};

    let old: Response = serde_json::from_str(r#"{"ok":false,"error":"Already locked"}"#).unwrap();
    assert_eq!(old.error_code, None);
    assert_eq!(old.error.as_deref(), Some("Already locked"));
    assert!(
        serde_json::to_value(&old)
            .unwrap()
            .get("error_code")
            .is_none()
    );

    let new = Response::refusal(ErrorCode::Locked, "Already locked");
    let value = serde_json::to_value(&new).unwrap();
    assert_eq!(value["error_code"], "locked");
    assert_eq!(value["error"], "Already locked");

    let future: Response =
        serde_json::from_str(r#"{"ok":false,"error":"Try later","error_code":"busy"}"#).unwrap();
    assert_eq!(future.error_code, Some(ErrorCode::Unknown));
    assert_eq!(future.error.as_deref(), Some("Try later"));
}

#[test]
fn status_request_is_backwards_compatible() {
    use crate::protocol::{Request, Status};

    // Older clients omit known_config_version.
    let old_req: Request = serde_json::from_str(r#"{"cmd":"status"}"#).unwrap();
    assert!(matches!(
        old_req,
        Request::Status {
            known_config_version: None
        }
    ));

    // New clients sending None emit the exact legacy wire payload.
    let wire_none = serde_json::to_string(&Request::Status {
        known_config_version: None,
    })
    .unwrap();
    assert_eq!(wire_none, r#"{"cmd":"status"}"#);

    // Versioned request round-trips known_config_version.
    let wire_some = serde_json::to_string(&Request::Status {
        known_config_version: Some(42),
    })
    .unwrap();
    let parsed: Request = serde_json::from_str(&wire_some).unwrap();
    assert!(matches!(
        parsed,
        Request::Status {
            known_config_version: Some(42)
        }
    ));

    // Legacy daemon status without new fields deserializes with defaults.
    let legacy_status: Status = serde_json::from_str(
        r#"{"version":"0.3.0","now":1.0,"frozen_until":0.0,"blocks":[{"id":"b1","config":{"name":"Work"}}]}"#,
    )
    .unwrap();
    assert_eq!(legacy_status.config_version, 0);
    assert!(!legacy_status.configs_omitted);
    assert_eq!(legacy_status.blocks.len(), 1);
    assert_eq!(legacy_status.blocks[0].effective_website_count, 0);
    assert_eq!(legacy_status.blocks[0].effective_app_count, 0);
}

#[test]
fn compares_semantic_versions_numerically() {
    use std::cmp::Ordering;

    assert_eq!(compare_versions("0.3.0", "0.3.0"), Some(Ordering::Equal));
    assert_eq!(compare_versions("0.2.9", "0.10.0"), Some(Ordering::Less));
    assert_eq!(
        compare_versions("1.0.0", "0.99.99"),
        Some(Ordering::Greater)
    );
    assert_eq!(compare_versions("0.3.1", "0.3.0"), Some(Ordering::Greater));
    assert_eq!(compare_versions("0.3.0", "dev"), None);
    assert_eq!(compare_versions("0.3", "0.3.0"), None);
    assert_eq!(compare_versions("0.3.0.1", "0.3.0"), None);
    assert_eq!(compare_versions("", "0.3.0"), None);
}

#[test]
fn capabilities_deserialization_is_backwards_compatible() {
    use crate::protocol::{Capabilities, WebsiteAllowlistCoverage};

    // Older daemon payload omitting chromium_policies, firefox_policies,
    // and website_allowlist_network must deserialize cleanly with defaults.
    let legacy_win: Capabilities = serde_json::from_str(
        r#"{"os":"Windows","websites":true,"website_allowlist":true,"browser_policies":true,"https_filter":false}"#,
    )
    .unwrap();
    assert!(legacy_win.website_allowlist);
    assert!(legacy_win.browser_policies);
    assert!(!legacy_win.chromium_policies);
    assert!(!legacy_win.firefox_policies);
    assert!(!legacy_win.website_allowlist_network);
    assert_eq!(
        legacy_win.website_allowlist_coverage(),
        WebsiteAllowlistCoverage::BrowserOnly
    );

    // Older Linux daemon payload with https_filter: true still reports Full coverage.
    let legacy_linux: Capabilities = serde_json::from_str(
        r#"{"os":"Linux","websites":true,"website_allowlist":true,"browser_policies":true,"https_filter":true}"#,
    )
    .unwrap();
    assert_eq!(
        legacy_linux.website_allowlist_coverage(),
        WebsiteAllowlistCoverage::Full
    );

    // Unsupported OS reports None coverage.
    let none = Capabilities {
        os: "Plan 9".into(),
        websites: true,
        ..Default::default()
    };
    assert_eq!(
        none.website_allowlist_coverage(),
        WebsiteAllowlistCoverage::None
    );

    // Capabilities::all sets all new flags to true.
    let all = Capabilities::all("Linux");
    assert!(all.chromium_policies);
    assert!(all.firefox_policies);
    assert!(all.website_allowlist_network);
    assert_eq!(
        all.website_allowlist_coverage(),
        WebsiteAllowlistCoverage::Full
    );
}

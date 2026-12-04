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
    assert_eq!(format_duration(3900.0), "1 h 05 min");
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

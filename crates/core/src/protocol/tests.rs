use std::fmt::Debug;

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::*;
use crate::testing::{changed, rows};

fn read<T: DeserializeOwned>(json: &str) -> T {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"))
}

/// `json` means `value`, which is written as `written`.
fn written<T: DeserializeOwned + Serialize + PartialEq + Debug>(
    json: &str,
    value: &T,
    written: &str,
) {
    assert_eq!(&read::<T>(json), value);
    assert_eq!(serde_json::to_string(value).unwrap(), written);
}

/// Nothing gets lost on the way.
fn round_trip<T: DeserializeOwned + Serialize + PartialEq + Debug + Default>(fields: &str) -> T {
    let value = changed(&T::default(), fields);
    assert_eq!(read::<T>(&serde_json::to_string(&value).unwrap()), value);
    let json = serde_json::to_value(&value).unwrap();
    let given: serde_json::Map<String, Value> = read(&format!("{{{fields}}}"));
    for (field, expected) in given {
        assert_eq!(json[&field], expected, "{field}");
    }
    value
}

/// Tools and apps of other versions leave fields out or send new ones.
#[test]
fn messages_of_other_versions() {
    let status: Status = read(
        r#"{"version": "0.3.0", "now": 1.0, "frozen_until": 0.0, "settings": {}, "net": {},
            "blocks": [{"id": "b1", "config": {"name": "Work"}}], "hardcore": {},
            "capabilities": {"os": "Linux", "browser_policies": true}}"#,
    );
    let config = make!(BlockConfig, name: "Work", lock: crate::model::LockKind::None);
    let expected = make!(
        Status, version: "0.3.0", now: 1.0,
        blocks: vec![make!(BlockStatus, id: "b1", config: config)],
        capabilities: make!(Capabilities, os: "Linux", browser_policies: true),
    );
    assert_eq!(status, expected);

    let day: DayStats =
        read(r#"{"focus_seconds": 900.0, "blocked_apps": 3, "apps": {"steam": 3}}"#);
    let apps = BTreeMap::from([("steam".into(), 3)]);
    assert_eq!(
        day,
        make!(DayStats, focus_seconds: 900.0, blocked_apps: 3, apps: apps)
    );

    let old = r#"{"ok":false,"error":"Already locked"}"#;
    let answer: Response = read(old);
    assert_eq!(
        (answer.error.as_deref(), answer.error_code),
        (Some("Already locked"), None)
    );
    assert!(
        !serde_json::to_string(&answer)
            .unwrap()
            .contains("error_code")
    );
    let new: Response = read(&old.replace('}', r#","error_code":"busy"}"#));
    assert_eq!(
        (new.error, new.error_code),
        (answer.error, Some(ErrorCode::Unknown))
    );
    let refused = serde_json::to_value(Response::refusal(ErrorCode::Locked, "Already locked"));
    let refused = refused.unwrap();
    assert_eq!(
        [&refused["error"], &refused["error_code"]],
        ["Already locked", "locked"]
    );

    let event = r#"{"seq":7,"ts":1.0,"kind":"frozen","title":"Frozen","body":"Locked"}"#;
    let parsed = make!(Event, seq: 7u64, ts: 1.0, kind: "frozen", title: "Frozen", body: "Locked");
    written(event, &parsed, event);
}

#[test]
fn requests_with_fewer_fields() {
    let table = r#"
        {"cmd":"status"}                      | {"cmd":"status"}
        {"cmd":"status","known_config_version":42} | {"cmd":"status","known_config_version":42}
        {"cmd":"stats","days":60}             | {"cmd":"stats","days":60}
        {"cmd":"dismiss_state_recovery"}      | {"cmd":"dismiss_state_recovery"}
        {"cmd":"unlock_challenge","id":"b1"}  | {"cmd":"unlock_challenge","id":"b1","scope":"session"}
        {"cmd":"unlock","id":"b1","response":"abc"} | {"cmd":"unlock","id":"b1","response":"abc","scope":"session"}
    "#;
    for [json, full] in rows(table) {
        assert_eq!(serde_json::to_string(&read::<Request>(json)).unwrap(), full);
    }
    assert_eq!(
        serde_json::to_string(&Request::status()).unwrap(),
        r#"{"cmd":"status"}"#
    );
}

#[test]
fn nothing_is_lost() {
    round_trip::<DayStats>(
        r#""focus_seconds": 3600.0, "blocked_apps": 1, "apps": {"discord": 1},
           "blocked_websites": 9, "websites": {"reddit.com": 7, "youtube.com": 2}"#,
    );
    round_trip::<Status>(
        r#""version": "0.3.1", "now": 1.0, "browser_policies": {
            "browsers": [{"name": "Chrome", "state": "enforcing"},
                         {"name": "Firefox", "state": "restart_required"}],
            "firefox_skipped_non_admin": true, "firefox_restart_required": true,
            "firefox_restart_to_unblock": true, "chromium_blocked_truncated": 25,
            "chromium_allowed_truncated": 3, "firefox_blocked_truncated": 24,
            "firefox_allowed_truncated": 4, "firefox_exceptions_suppressed": 2,
            "error": "permission denied"}"#,
    );
    for recovery in [
        r#""state_recovery": {"outcome": "restored_from_backup", "reason": "a", "corrupt_path": "/b"}"#,
        r#""state_recovery": {"outcome": "reset_to_empty", "reason": "a"}"#,
    ] {
        assert!(round_trip::<Status>(recovery).state_recovery.is_some());
    }
    assert!(
        !serde_json::to_string(&Status::default())
            .unwrap()
            .contains("state_recovery")
    );
    round_trip::<Event>(
        r#""seq": 8, "ts": 1.0, "kind": "block_started", "title": "Focus is on", "body": "b",
           "block_id": "b-123", "block_name": "Focus""#,
    );
    let record = r#"{"id":"s1","block_id":"b1","block_name":"Deep Work","trigger":"manual",
        "start_ts":1.0,"end_ts":2.0,"focus_seconds":1.0,"blocked_count":3,"note":"Done"}"#;
    let record: Value = read(record);
    let parsed: SessionRecord = serde_json::from_value(record.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), record);
}

#[test]
fn website_allowlist_coverage() {
    let old =
        r#"{"os": "OS", "websites": true, "website_allowlist": true, "browser_policies": true"#;
    for (os, https_filter, coverage) in [
        ("Windows", false, WebsiteAllowlistCoverage::BrowserOnly),
        ("Linux", true, WebsiteAllowlistCoverage::Full),
    ] {
        let json = old.replace("OS", os) + &format!(r#", "https_filter": {https_filter}}}"#);
        assert_eq!(
            read::<Capabilities>(&json).website_allowlist_coverage(),
            coverage
        );
    }
    let none = make!(Capabilities, os: "Plan 9", websites: true);
    assert_eq!(
        none.website_allowlist_coverage(),
        WebsiteAllowlistCoverage::None
    );

    let all = Capabilities::all("Linux");
    assert!(all.chromium_policies && all.firefox_policies && all.website_allowlist_network);
    assert_eq!(
        all.website_allowlist_coverage(),
        WebsiteAllowlistCoverage::Full
    );
}

/// An app goes on counting between two answers of the service.
#[test]
fn cooldown_phases() {
    use CooldownPhase::{Claimable, Idle, Pending};
    const WAIT: f64 = 1000.0;
    const END: f64 = WAIT + COOLDOWN_CLAIM_WINDOW;
    const LATER: f64 = END + COOLDOWN_CLAIM_WINDOW;
    for (unlock_at, claim_until, now, phase) in [
        (0.0, 0.0, WAIT, Idle),
        (WAIT, 0.0, WAIT - 1.0, Pending { unlock_at: WAIT }),
        (WAIT, 0.0, WAIT, Claimable { claim_until: END }),
        (WAIT, 0.0, END - 0.5, Claimable { claim_until: END }),
        (WAIT, 0.0, END, Idle),
        // The service's answer counts, such as after an extension.
        (WAIT, LATER, END + 10.0, Claimable { claim_until: LATER }),
        (WAIT, LATER, LATER, Idle),
    ] {
        let b =
            make!(BlockStatus, cooldown_unlock_at: unlock_at, cooldown_claim_until: claim_until);
        assert_eq!(
            b.cooldown_phase(now),
            phase,
            "{unlock_at} {claim_until} {now}"
        );
    }
}

#[test]
fn statistics_of_one_block() {
    let b1 = r#""focus_seconds": 1200.0, "blocked_apps": 3, "apps": {"steam": 2, "discord": 1},
                "blocked_websites": 5, "websites": {"reddit.com": 5}"#;
    let day: DayStats = read(&format!(
        r#"{{"focus_seconds": 1800.0, "blocked_apps": 4, "apps": {{"slack": 1, "steam": 2}},
             "blocked_websites": 7, "websites": {{"reddit.com": 5, "x.com": 2}},
             "blocks": {{"b1": {{{b1}}}, "b2": {{"focus_seconds": 600.0}}}}}}"#
    ));
    assert_eq!(day.project_block("b1", false), read(&format!("{{{b1}}}")));
    let with_itself = read(&format!(r#"{{{b1}, "blocks": {{"b1": {{{b1}}}}}}}"#));
    assert_eq!(day.project_block("b1", true), with_itself);
    for retain in [true, false] {
        assert_eq!(day.project_block("missing", retain), DayStats::default());
    }
}

/// Scripts rely on what `deepworkctl status --json` prints.
#[test]
fn the_status_has_fields_for_empty_values() {
    fn fields(value: &impl Serialize) -> String {
        let value = serde_json::to_value(value).unwrap();
        let fields: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        fields.join(" ")
    }
    let config = make!(BlockConfig, name: "Work");
    let block = make!(BlockStatus, id: "b1", config: config);
    assert_eq!(
        fields(&block),
        "active allowance_left break_cooldown_until config cooldown_claim_until \
         cooldown_unlock_at effective_app_count effective_website_count enforcing \
         exit_cooldown_until has_password id lock_reason locked on_break pause_until paused \
         pomodoro protected session_locked session_until settings_locked undo_grace_until \
         usage_exhausted usage_left usage_metering window_end window_start"
    );
    assert_eq!(
        fields(&Status::default()),
        "blocks browser_policies capabilities config_version custom_lists frozen_until \
         hardcore net now settings version"
    );
}

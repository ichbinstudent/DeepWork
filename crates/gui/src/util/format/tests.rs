use super::*;

#[test]
fn block_summary_omits_lock_for_none() {
    let cfg = BlockConfig {
        websites: vec!["example.com".into()],
        lock: LockKind::None,
        ..Default::default()
    };
    let summary = block_summary(&cfg);
    assert_eq!(summary, "1 website");
    assert!(!summary.contains("Lock:"));
}

#[test]
fn block_summary_includes_lock_label_for_all_locked_kinds() {
    for lock in LockKind::ALL {
        let cfg = BlockConfig {
            websites: vec!["example.com".into()],
            lock,
            ..Default::default()
        };
        let summary = block_summary(&cfg);
        if lock == LockKind::None {
            assert!(!summary.contains("Lock:"));
        } else {
            assert!(
                summary.ends_with(&format!(" · Lock: {}", lock.label())),
                "unexpected summary for {lock:?}: {summary}"
            );
        }
    }
}

#[test]
fn block_summary_empty_locked_block_keeps_empty_and_lock() {
    let cfg = BlockConfig {
        lock: LockKind::Strict,
        ..Default::default()
    };
    assert_eq!(block_summary(&cfg), "Empty · Lock: Strict");
}

#[test]
fn format_client_error_translates_transport_and_protocol_errors() {
    let refused = ClientError::Refused {
        message: "“Work” is locked, so you can't turn off encrypted DNS blocking right now.".into(),
        code: None,
    };
    assert_eq!(
        format_client_error(&refused),
        "“Work” is locked, so you can't turn off encrypted DNS blocking right now."
    );

    let not_running = format_client_error(&ClientError::ServiceNotRunning);
    assert!(not_running.contains("DeepWork service"));

    let denied = format_client_error(&ClientError::PermissionDenied);
    assert!(denied.to_ascii_lowercase().contains("permission"));

    let spoofed = format_client_error(&ClientError::SpoofedService);
    assert!(spoofed.contains("posing as"));

    let io_err = ClientError::Unavailable("Broken pipe (os error 32)".into());
    let io_msg = format_client_error(&io_err);
    assert!(!io_msg.contains("Broken pipe"));
    assert!(!io_msg.contains("os error"));
    assert!(io_msg.contains("DeepWork service"));

    let perm_err = ClientError::Unavailable("you aren't allowed to connect to it".into());
    assert!(
        format_client_error(&perm_err)
            .to_ascii_lowercase()
            .contains("permission")
    );

    let proto_err = ClientError::Protocol("EOF while parsing a value at line 1 column 0".into());
    let proto_msg = format_client_error(&proto_err);
    assert!(!proto_msg.contains("EOF"));
    assert!(!proto_msg.contains("Protocol error"));
    assert!(proto_msg.contains("DeepWork service"));
}

#[test]
fn list_summary_for_counts_only_os_relevant_apps() {
    let social = deepwork_core::lists::get("social").expect("social list");
    assert_eq!(
        list_summary_for(social, TargetOs::Linux),
        "22 websites · 2 apps"
    );
    assert_eq!(list_summary_for(social, TargetOs::MacOs), "22 websites");
    assert_eq!(
        list_summary_for(social, TargetOs::Windows),
        "22 websites · 5 apps"
    );

    let ai = deepwork_core::lists::get("ai").expect("ai list");
    assert_eq!(list_summary_for(ai, TargetOs::Linux), "12 websites");
    assert_eq!(
        list_summary_for(ai, TargetOs::MacOs),
        "12 websites · 2 apps"
    );
    assert_eq!(
        list_summary_for(ai, TargetOs::Windows),
        "12 websites · 2 apps"
    );
}

#[test]
fn glib_escape_escapes_pango_markup_characters() {
    assert_eq!(
        glib_escape("Focus & <Work> \"Now\" '1'"),
        "Focus &amp; &lt;Work&gt; &quot;Now&quot; &apos;1&apos;"
    );
}

#[test]
fn usage_limit_summary_quota_label_and_badge() {
    let cfg = BlockConfig {
        name: "Social".into(),
        websites: vec!["reddit.com".into()],
        lock: LockKind::None,
        usage_limit_enabled: true,
        usage_limit_minutes: 30,
        ..Default::default()
    };
    assert_eq!(block_summary(&cfg), "1 website · 30m/day limit");

    let mut st = BlockStatus {
        id: "b1".into(),
        config: cfg,
        usage_left: 1200.0,
        usage_metering: false,
        usage_exhausted: false,
        ..Default::default()
    };
    assert_eq!(usage_quota_label(&st).as_deref(), Some("20m left today"));
    assert_eq!(badge(&st).0, "Off");

    st.usage_metering = true;
    assert_eq!(usage_quota_label(&st).as_deref(), Some("20m left today"));
    assert_eq!(badge(&st).0, "Tracking");

    st.usage_metering = false;
    st.usage_left = 0.0;
    st.usage_exhausted = true;
    st.active = true;
    st.enforcing = true;
    assert_eq!(
        usage_quota_label(&st).as_deref(),
        Some("Daily limit reached")
    );
    assert_eq!(badge(&st).0, "Limit reached");
}

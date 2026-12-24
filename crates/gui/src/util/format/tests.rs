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
fn local_io_and_dialog_error_helpers_omit_raw_technical_details() {
    let read_msg = log_and_format_file_read_error(&"Error opening file /etc/shadow: EACCES");
    assert!(!read_msg.contains("/etc/shadow"));
    assert!(!read_msg.contains("EACCES"));
    assert!(read_msg.to_ascii_lowercase().contains("permission"));

    let save_msg = log_and_format_file_save_error(&"ENOSPC: No space left on device (os error 28)");
    assert!(!save_msg.contains("ENOSPC"));
    assert!(!save_msg.contains("os error"));
    assert!(save_msg.to_ascii_lowercase().contains("save"));

    let dialog_msg =
        log_and_format_export_dialog_error(&"GtkDialogError::Failed: portal unavailable");
    assert!(!dialog_msg.contains("GtkDialogError"));
    assert!(!dialog_msg.contains("portal"));
    assert!(dialog_msg.to_ascii_lowercase().contains("export dialog"));

    let json_msg =
        log_and_format_json_serialize_error(&"serde_json::Error: key must be a string at line 1");
    assert!(!json_msg.contains("serde_json"));
    assert!(!json_msg.contains("line 1"));
    assert!(json_msg.to_ascii_lowercase().contains("export"));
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
fn schedule_paused_pill_and_idle_summary() {
    let now = 1_794_214_500.0;
    let mut b = BlockStatus::default();
    b.config.name = "Work".into();
    b.config.websites = vec!["reddit.com".into()];
    b.config.schedule = vec![[540, 1020]];
    b.config.schedule_enabled = true;

    assert_eq!(schedule_paused_pill_text(&b, now), None);

    b.schedule_paused_until = now + 7200.0;
    b.next_weekly_start = Some(now + 10_800.0);
    let pill_text = schedule_paused_pill_text(&b, now).expect("paused pill");
    assert!(pill_text.starts_with("Paused until "), "got: {pill_text}");

    let summary = idle_block_summary(&b, now);
    assert!(summary.contains("Next: "), "got: {summary}");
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

#[test]
fn live_line_formats_pomodoro_cycles_long_breaks_and_legacy_fallback() {
    let now = 1_800_000_000.0;

    // Focus with long breaks configured shows Cycle X/Y and break countdown.
    let focus_block = BlockStatus {
        active: true,
        enforcing: true,
        window_end: Some(now + 3600.0),
        pomodoro: Some((false, 900.0)),
        pomodoro_detail: Some(PomodoroDetail {
            phase: PomodoroPhase::Focus,
            seconds_until_switch: 900.0,
            break_total_seconds: 0.0,
            cycle: 2,
            cycles_per_long_break: 4,
        }),
        ..Default::default()
    };
    let focus_line = live_line(&focus_block, now);
    assert!(
        focus_line.contains("Cycle 2/4 · break in 15:00"),
        "unexpected focus line: {focus_line}"
    );

    // Short break shows Pomodoro break and Cycle X/Y.
    let short_break = BlockStatus {
        active: true,
        on_break: true,
        pomodoro: Some((true, 240.0)),
        pomodoro_detail: Some(PomodoroDetail {
            phase: PomodoroPhase::ShortBreak,
            seconds_until_switch: 240.0,
            break_total_seconds: 300.0,
            cycle: 2,
            cycles_per_long_break: 4,
        }),
        ..Default::default()
    };
    assert_eq!(
        live_line(&short_break, now),
        "Pomodoro break · Cycle 2/4 · back in 04:00"
    );

    // Long break shows Long break label and Cycle 4/4.
    let long_break = BlockStatus {
        active: true,
        on_break: true,
        pomodoro: Some((true, 840.0)),
        pomodoro_detail: Some(PomodoroDetail {
            phase: PomodoroPhase::LongBreak,
            seconds_until_switch: 840.0,
            break_total_seconds: 900.0,
            cycle: 4,
            cycles_per_long_break: 4,
        }),
        ..Default::default()
    };
    assert_eq!(
        live_line(&long_break, now),
        "Long break · Cycle 4/4 · back in 14:00"
    );

    // Two-parameter Pomodoro (no long breaks) shows Cycle X without denominator.
    let no_long = BlockStatus {
        active: true,
        on_break: true,
        pomodoro: Some((true, 180.0)),
        pomodoro_detail: Some(PomodoroDetail {
            phase: PomodoroPhase::ShortBreak,
            seconds_until_switch: 180.0,
            break_total_seconds: 300.0,
            cycle: 3,
            cycles_per_long_break: 0,
        }),
        ..Default::default()
    };
    assert_eq!(
        live_line(&no_long, now),
        "Pomodoro break · Cycle 3 · back in 03:00"
    );

    // Legacy daemon without pomodoro_detail falls back cleanly.
    let legacy = BlockStatus {
        active: true,
        on_break: true,
        pomodoro: Some((true, 120.0)),
        pomodoro_detail: None,
        ..Default::default()
    };
    assert_eq!(live_line(&legacy, now), "Pomodoro break · back in 02:00");
}

#[test]
fn live_line_transitions_cooldown_to_claimable_at_zero_before_poll() {
    let now = 1_700_000_000.0;
    let mut b = BlockStatus {
        active: true,
        window_end: Some(now + 1800.0),
        cooldown_unlock_at: now + 60.0,
        cooldown_claim_until: 0.0,
        ..Default::default()
    };

    assert!(live_line(&b, now).contains("· cooldown 01:00"));
    assert!(live_line(&b, now + 60.0).contains("· confirm unlock within 05:00"));

    // After the derived claim window expires, cooldown suffix disappears.
    let expired = now + 60.0 + deepwork_core::model::COOLDOWN_CLAIM_WINDOW;
    assert!(!live_line(&b, expired).contains("cooldown"));
    assert!(!live_line(&b, expired).contains("confirm unlock"));

    // Explicit daemon-reported claim window takes precedence.
    b.cooldown_claim_until = expired + 120.0;
    assert!(live_line(&b, expired).contains("· confirm unlock within 02:00"));
}

#[test]
fn idle_block_summary_and_live_line_summarize_queued_sessions() {
    let now = 1_800_000_000.0;
    let s1 = now + 3600.0;
    let e1 = s1 + 5400.0; // 1h 30m
    let s2 = now + 10_800.0;
    let e2 = s2 + 1800.0; // 30m
    let s3 = now + 18_000.0;
    let e3 = s3 + 3600.0; // 1h

    let mut b = BlockStatus {
        config: BlockConfig {
            name: "Deep Work".into(),
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        active: false,
        window_end: Some(now + 1800.0),
        ..Default::default()
    };

    // 0 queued sessions: neither idle_block_summary nor live_line mentions Scheduled.
    assert!(!idle_block_summary(&b, now).contains("Scheduled:"));
    b.active = true;
    assert!(!live_line(&b, now).contains("Scheduled:"));

    // 1 queued session: shows start time and duration without "+N more".
    b.upcoming_sessions = vec![[s1, e1]];
    let expected_single = format!("Scheduled: {} (1h 30m)", format_time(s1));
    b.active = false;
    assert!(
        idle_block_summary(&b, now).contains(&expected_single),
        "idle summary: {}",
        idle_block_summary(&b, now)
    );
    b.active = true;
    assert!(
        live_line(&b, now).contains(&expected_single),
        "active live_line: {}",
        live_line(&b, now)
    );

    // Multiple queued sessions: shows next start time, duration, and "+N more".
    b.upcoming_sessions = vec![[s1, e1], [s2, e2], [s3, e3]];
    let expected_multi = format!("Scheduled: {} (1h 30m, +2 more)", format_time(s1));
    b.active = false;
    assert!(
        idle_block_summary(&b, now).contains(&expected_multi),
        "idle summary: {}",
        idle_block_summary(&b, now)
    );
    b.active = true;
    assert!(
        live_line(&b, now).contains(&expected_multi),
        "active live_line: {}",
        live_line(&b, now)
    );

    // Active block on a break also preserves queued session summary.
    b.paused = true;
    b.pause_until = now + 300.0;
    let break_line = live_line(&b, now);
    assert!(break_line.starts_with("On a break · back in 05:00"));
    assert!(
        break_line.contains(&expected_multi),
        "break live_line: {break_line}"
    );
}

#[test]
fn short_duration_leaves_out_zero_units() {
    let short = |secs: f64| short_duration(secs);
    assert_eq!(short(0.0), "0m");
    assert_eq!(short(59.0), "0m");
    assert_eq!(short(45.0 * 60.0), "45m");
    assert_eq!(short(3600.0), "1h");
    assert_eq!(short(3900.0), "1h 5m");
    assert_eq!(short(2.0 * 86_400.0), "2d");
    assert_eq!(short(2.0 * 86_400.0 + 3.0 * 3600.0), "2d 3h");
}

#[test]
fn focus_total_counts_in_hours() {
    assert_eq!(focus_total(-5.0), "0m");
    assert_eq!(focus_total(59.0), "0m");
    assert_eq!(focus_total(45.0 * 60.0), "45m");
    assert_eq!(focus_total(3600.0), "1h");
    assert_eq!(focus_total(3900.0), "1h 5m");
    // Two weeks of work are "28h 10m", not "1d 4h".
    assert_eq!(focus_total(28.0 * 3600.0 + 600.0), "28h 10m");
}

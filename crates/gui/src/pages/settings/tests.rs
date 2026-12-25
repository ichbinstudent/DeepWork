use deepwork_core::client::ClientError;
use deepwork_core::diagnostics::format_diagnostics;
use deepwork_core::model::{MAX_BLOCK_QUOTES, Settings};
use deepwork_core::protocol::{
    BlockStatus, BrowserEnforcementState, BrowserPolicyStatus, Capabilities, ExtensionStatus,
    NetStatus, Status,
};

use super::block_page::{
    format_remove_quote_a11y_label, should_sync_text_field, validate_quote_addition,
};
use super::display::{
    activity_settings_display, browser_protection_display, extension_status_display,
    firewall_status_display, should_clear_settings_error, website_blocking_visible,
};

fn net_available() -> NetStatus {
    NetStatus {
        firewall_available: true,
        ..Default::default()
    }
}

fn status_with(settings: Settings, locked: bool, enforcing: bool, frozen: bool) -> Status {
    let block = BlockStatus {
        locked,
        enforcing,
        ..Default::default()
    };
    Status {
        now: 100.0,
        frozen_until: if frozen { 200.0 } else { 0.0 },
        settings,
        blocks: vec![block],
        ..Default::default()
    }
}

#[test]
fn firewall_status_shows_off_when_both_switches_disabled() {
    let settings = Settings {
        block_doh: false,
        https_filter: false,
        ..Default::default()
    };
    let fw = firewall_status_display(&net_available(), &settings, "Linux");
    assert_eq!(fw.text, "Off");
    assert_eq!(fw.state_key, "off");
    assert_eq!(fw.spoken, "Website protection is off.");
    assert!(!fw.alert);
}

#[test]
fn firewall_status_shows_waiting_when_any_switch_enabled() {
    for settings in [
        Settings {
            block_doh: true,
            https_filter: false,
            ..Default::default()
        },
        Settings {
            block_doh: false,
            https_filter: true,
            ..Default::default()
        },
        Settings {
            block_doh: true,
            https_filter: true,
            ..Default::default()
        },
    ] {
        let fw = firewall_status_display(&net_available(), &settings, "Linux");
        assert_eq!(fw.text, "Waiting for the next website block");
        assert_eq!(fw.state_key, "waiting");
        assert!(!fw.alert);
    }
}

#[test]
fn firewall_status_hides_nft_and_raw_net_error_jargon() {
    let settings = Settings {
        block_doh: true,
        https_filter: false,
        ..Default::default()
    };
    let unavailable = NetStatus {
        firewall_available: false,
        ..Default::default()
    };
    let fw = firewall_status_display(&unavailable, &settings, "Linux");
    assert!(!fw.text.to_ascii_lowercase().contains("nft"));
    assert!(!fw.spoken.to_ascii_lowercase().contains("nft"));

    let errored = NetStatus {
        firewall_available: true,
        error: Some("nft: Error: Could not process rule: Operation not permitted\nline 2".into()),
        ..Default::default()
    };
    let fw = firewall_status_display(&errored, &settings, "Linux");
    assert!(!fw.text.to_ascii_lowercase().contains("nft"));
    assert!(!fw.text.contains("Operation not permitted"));
    assert!(!fw.spoken.to_ascii_lowercase().contains("nft"));
    assert!(fw.alert);
}

#[test]
fn settings_error_clears_on_unlock_freeze_end_or_settings_change() {
    let s_on = Settings {
        block_doh: true,
        https_filter: false,
        ..Default::default()
    };
    let s_off = Settings {
        block_doh: false,
        https_filter: false,
        ..Default::default()
    };

    // Remains visible while a locked block is still active and settings haven't changed.
    assert!(!should_clear_settings_error(
        &status_with(s_on.clone(), true, true, false),
        Some(s_on.clone()),
        true,
    ));

    // Clears once the locked block unlocks (even if still enforcing).
    assert!(should_clear_settings_error(
        &status_with(s_on.clone(), false, true, false),
        Some(s_on.clone()),
        true,
    ));

    // Remains visible while a freeze is active.
    assert!(!should_clear_settings_error(
        &status_with(s_on.clone(), false, false, true),
        Some(s_on.clone()),
        false,
    ));

    // Clears once the freeze ends and no block is locked/enforcing.
    assert!(should_clear_settings_error(
        &status_with(s_on.clone(), false, false, false),
        Some(s_on.clone()),
        false,
    ));

    // Clears immediately when daemon settings change externally.
    assert!(should_clear_settings_error(
        &status_with(s_off, true, true, false),
        Some(s_on),
        true,
    ));
}

#[test]
fn firewall_status_ignores_a_filter_that_does_not_exist_here() {
    let settings = Settings {
        block_doh: false,
        https_filter: true,
        ..Default::default()
    };
    let fw = firewall_status_display(&net_available(), &settings, "Windows");
    assert_eq!(fw.text, "Off");
}

#[test]
fn website_blocking_section_hidden_on_non_linux_without_firewall_capabilities() {
    for os in ["Windows", "macOS"] {
        let caps = Capabilities {
            os: os.into(),
            websites: true,
            browser_policies: true,
            encrypted_dns: false,
            https_filter: false,
            hardcore: false,
            ..Default::default()
        };
        assert!(!website_blocking_visible(&caps));

        let mut with_doh = caps.clone();
        with_doh.encrypted_dns = true;
        assert!(website_blocking_visible(&with_doh));

        let mut with_https = caps;
        with_https.https_filter = true;
        assert!(website_blocking_visible(&with_https));
    }

    let linux_without_fw = Capabilities {
        os: "Linux".into(),
        encrypted_dns: false,
        https_filter: false,
        ..Default::default()
    };
    assert!(website_blocking_visible(&linux_without_fw));
}

#[test]
fn browser_protection_display_formats_states_and_hides_raw_error_jargon() {
    use deepwork_core::protocol::BrowserEntry;

    let caps = Capabilities::all("Linux");

    // Enforcing browsers without warnings.
    let enforcing = BrowserPolicyStatus {
        browsers: vec![
            BrowserEntry {
                name: "Chrome".into(),
                state: BrowserEnforcementState::Enforcing,
            },
            BrowserEntry {
                name: "Brave".into(),
                state: BrowserEnforcementState::Enforcing,
            },
        ],
        ..Default::default()
    };
    let d = browser_protection_display(&enforcing, &caps);
    assert_eq!(d.summary, "Protecting 2 browsers");
    assert_eq!(d.rows.len(), 2);
    assert!(d.warnings.is_empty());
    assert!(!d.alert);

    // Firefox restart reminder + truncation counts.
    let warn = BrowserPolicyStatus {
        browsers: vec![
            BrowserEntry {
                name: "Chrome".into(),
                state: BrowserEnforcementState::Enforcing,
            },
            BrowserEntry {
                name: "Firefox".into(),
                state: BrowserEnforcementState::RestartRequired,
            },
        ],
        firefox_restart_required: true,
        chromium_blocked_truncated: 15,
        firefox_blocked_truncated: 15,
        ..Default::default()
    };
    let d = browser_protection_display(&warn, &caps);
    assert!(d.summary.contains("Restart Firefox"));
    assert!(d.alert);
    assert_eq!(d.warnings.len(), 3);
    assert!(d.warnings.iter().any(|(t, _)| t == "Restart Firefox"));
    assert!(
        d.warnings
            .iter()
            .any(|(t, s)| t == "Chromium domain limit reached" && s.contains("15 blocked"))
    );
    assert!(
        d.warnings
            .iter()
            .any(|(t, s)| t == "Firefox domain limit reached" && s.contains("15 blocked"))
    );

    // Truncation-only (e.g. large filter list): shown as warning without
    // firing an urgent startup alert on unrelated pages.
    let truncated_only = BrowserPolicyStatus {
        browsers: vec![BrowserEntry {
            name: "Chrome".into(),
            state: BrowserEnforcementState::Enforcing,
        }],
        chromium_blocked_truncated: 250,
        ..Default::default()
    };
    let d = browser_protection_display(&truncated_only, &caps);
    assert!(d.summary.contains("1,000-entry"));
    assert!(!d.alert);
    assert_eq!(d.warnings.len(), 1);

    // Skipped non-admin Firefox directory.
    let skipped = BrowserPolicyStatus {
        browsers: vec![BrowserEntry {
            name: "Firefox".into(),
            state: BrowserEnforcementState::SkippedNonAdmin,
        }],
        firefox_skipped_non_admin: true,
        ..Default::default()
    };
    let d = browser_protection_display(&skipped, &caps);
    assert!(d.summary.contains("Firefox was skipped"));
    assert!(d.alert);
    assert!(d.warnings.iter().any(|(t, _)| t == "Firefox skipped"));

    // Firefox suppressed conflicting exception notice.
    let suppressed = BrowserPolicyStatus {
        browsers: vec![BrowserEntry {
            name: "Firefox".into(),
            state: BrowserEnforcementState::Enforcing,
        }],
        firefox_exceptions_suppressed: 1,
        ..Default::default()
    };
    let d = browser_protection_display(&suppressed, &caps);
    assert!(d.summary.contains("stricter blocks"));
    assert!(!d.alert);
    assert!(d.warnings.iter().any(|(t, s)| {
        t == "Stricter Firefox rules active"
            && s.contains("1 exception was suppressed")
            && s.contains("allow-parent-minus-child-path")
    }));

    // Write error hides raw OS paths and errno jargon in primary status.
    let errored = BrowserPolicyStatus {
        browsers: vec![BrowserEntry {
            name: "Chrome".into(),
            state: BrowserEnforcementState::Error,
        }],
        error: Some(
            "/etc/opt/chrome/policies/managed/deepwork.json: EACCES Permission denied".into(),
        ),
        ..Default::default()
    };
    let d = browser_protection_display(&errored, &caps);
    assert!(!d.summary.contains("EACCES"));
    assert!(!d.summary.contains("/etc/opt/chrome"));
    assert!(!d.spoken.contains("EACCES"));
    assert!(d.alert);
    assert!(d.warnings.iter().any(|(t, _)| t == "Policy update failed"));
}

#[test]
fn diagnostics_report_includes_system_and_browser_status_and_excludes_private_data() {
    use deepwork_core::model::BlockConfig;
    use deepwork_core::protocol::BrowserEntry;

    let caps = Capabilities {
        os: "Windows".into(),
        websites: true,
        browser_policies: true,
        chromium_policies: true,
        firefox_policies: true,
        ..Default::default()
    };
    let status = Status {
        version: "0.3.1".into(),
        blocks: vec![BlockStatus {
            id: "blk-secret".into(),
            config: BlockConfig {
                name: "My Private Therapy Block".into(),
                websites: vec!["secret-diary.example".into()],
                ..Default::default()
            },
            has_password: true,
            active: true,
            enforcing: true,
            ..Default::default()
        }],
        net: NetStatus {
            firewall_available: false,
            ..Default::default()
        },
        browser_policies: BrowserPolicyStatus {
            browsers: vec![
                BrowserEntry {
                    name: "Chrome".into(),
                    state: BrowserEnforcementState::Enforcing,
                },
                BrowserEntry {
                    name: "Firefox".into(),
                    state: BrowserEnforcementState::RestartRequired,
                },
            ],
            firefox_skipped_non_admin: false,
            firefox_restart_required: true,
            firefox_restart_to_unblock: false,
            chromium_blocked_truncated: 42,
            chromium_allowed_truncated: 0,
            firefox_blocked_truncated: 42,
            firefox_allowed_truncated: 0,
            firefox_exceptions_suppressed: 1,
            error: Some("registry write failed".into()),
        },
        capabilities: caps.clone(),
        ..Default::default()
    };

    let report = format_diagnostics(Some(&status), &caps, None, "0.3.1");
    assert!(report.contains("OS: Windows"));
    assert!(report.contains("App version: 0.3.1"));
    assert!(report.contains("Service version: 0.3.1"));
    assert!(report.contains("browser_policies=true"));
    assert!(report.contains("Firewall: available=false"));
    assert!(report.contains("Chrome (enforcing)"));
    assert!(report.contains("Firefox (restart_required)"));
    assert!(report.contains("firefox_restart_required=true"));
    assert!(report.contains("firefox_exceptions_suppressed=1"));
    assert!(report.contains("chromium_blocked=42"));
    assert!(report.contains("Browser policy error: registry write failed"));

    // Must never leak block names, block IDs, domain lists, or passwords.
    assert!(!report.contains("My Private Therapy Block"));
    assert!(!report.contains("secret-diary.example"));
    assert!(!report.contains("blk-secret"));
    assert!(!report.to_ascii_lowercase().contains("password"));

    // Offline report includes classified error and falls back to host OS.
    let offline = format_diagnostics(
        None,
        &Capabilities::default(),
        Some(&ClientError::ServiceNotRunning),
        "0.3.1",
    );
    assert!(offline.contains(&format!("OS: {}", std::env::consts::OS)));
    assert!(offline.contains("Service version: unavailable"));
    assert!(offline.contains("Connection error: service_stopped"));
}

#[test]
fn activity_settings_display_reflects_capabilities_and_wayland_fallback() {
    let full = Capabilities::all("Linux");
    let d_full = activity_settings_display(&full);
    assert!(d_full.idle_sensitive);
    assert!(d_full.foreground_sensitive);
    assert!(d_full.foreground_subtitle.contains("active"));

    // Wayland: idle detection works via logind, foreground metering falls back.
    let wayland = Capabilities {
        os: "Linux".into(),
        idle_detection: true,
        foreground_metering: false,
        ..Default::default()
    };
    let d_wl = activity_settings_display(&wayland);
    assert!(d_wl.idle_sensitive);
    assert!(!d_wl.foreground_sensitive);
    assert!(
        d_wl.foreground_subtitle
            .contains("Active-window tracking is not available")
    );
    assert!(!d_wl.foreground_subtitle.contains("X11"));

    // Unsupported OS: both disabled.
    let unsupported = Capabilities {
        os: "macOS".into(),
        idle_detection: false,
        foreground_metering: false,
        ..Default::default()
    };
    let d_unsup = activity_settings_display(&unsupported);
    assert!(!d_unsup.idle_sensitive);
    assert!(!d_unsup.foreground_sensitive);
}

#[test]
fn extension_status_display_shows_install_guidance_and_connected_browsers() {
    let disconnected = extension_status_display(&ExtensionStatus::default());
    assert_eq!(disconnected.icon, "security-low-symbolic");
    assert!(disconnected.subtitle.contains("Not connected"));
    assert!(disconnected.subtitle.contains("extension"));
    assert!(disconnected.subtitle.contains("block page"));
    assert!(!disconnected.subtitle.contains("Manifest V3"));

    let connected = extension_status_display(&ExtensionStatus {
        connected: true,
        browsers: vec!["Chromium".into(), "Firefox".into()],
        version: Some("0.1.0".into()),
        last_seen_secs: 1_700_000_000,
    });
    assert_eq!(connected.icon, "security-high-symbolic");
    assert!(connected.subtitle.contains("Connected"));
    assert!(connected.subtitle.contains("Chromium, Firefox"));
    assert!(connected.subtitle.contains("v0.1.0"));
}

#[test]
fn validate_quote_addition_checks_validity_duplicates_and_limit() {
    let existing = vec!["Stay focused".to_string()];

    // Valid new quote (trimmed by validate_single_quote).
    assert_eq!(
        validate_quote_addition("  Keep shipping  ", &existing),
        Ok("Keep shipping".to_string())
    );

    // Invalid empty/whitespace quote.
    assert!(validate_quote_addition("   ", &existing).is_err());

    // Duplicate quote (including after trimming).
    assert_eq!(
        validate_quote_addition(" Stay focused ", &existing),
        Err("That quote is already in your list".to_string())
    );

    // At MAX_BLOCK_QUOTES limit: new quote rejected, duplicate still reported as duplicate.
    let full: Vec<String> = (0..MAX_BLOCK_QUOTES)
        .map(|i| format!("Quote #{i}"))
        .collect();
    assert_eq!(
        validate_quote_addition("One too many", &full),
        Err(format!("You can add at most {MAX_BLOCK_QUOTES} quotes"))
    );
    assert_eq!(
        validate_quote_addition("Quote #0", &full),
        Err("That quote is already in your list".to_string())
    );
}

#[test]
fn should_sync_text_field_respects_initial_load_and_focus() {
    // Initial load always syncs, even if the field already has focus or incoming is empty.
    assert!(should_sync_text_field(None, "", false));
    assert!(should_sync_text_field(None, "Stay on task", true));

    // Unchanged value never triggers a sync regardless of focus.
    assert!(!should_sync_text_field(
        Some("Stay on task"),
        "Stay on task",
        false
    ));
    assert!(!should_sync_text_field(
        Some("Stay on task"),
        "Stay on task",
        true
    ));

    // Changed value syncs when unfocused, but does not overwrite a focused entry.
    assert!(should_sync_text_field(Some("Old"), "New", false));
    assert!(!should_sync_text_field(Some("Old"), "New", true));
}

#[test]
fn format_remove_quote_a11y_label_includes_snippet_and_truncates_long_quotes() {
    assert_eq!(
        format_remove_quote_a11y_label("Stay focused"),
        "Remove quote: Stay focused"
    );
    assert_eq!(
        format_remove_quote_a11y_label("  Stay\n\t focused  "),
        "Remove quote: Stay focused"
    );
    assert_eq!(format_remove_quote_a11y_label("   "), "Remove quote");

    let long = "Deep work requires sustained focus without interruptions — keep building momentum every single day";
    let label = format_remove_quote_a11y_label(long);
    assert!(label.starts_with("Remove quote: "));
    assert!(label.ends_with('…'));
    assert!(label.chars().count() <= "Remove quote: ".len() + 61);
}

#[test]
fn dnd_status_view_handles_unsupported_available_and_error_states() {
    use crate::platform::dnd_model::{DndBackendKind, DndStatus, UNSUPPORTED_DND_DETAIL};
    use crate::prefs::DndPrefs;

    use super::notifications::build_dnd_status_view;

    let prefs_off = DndPrefs::default();
    let prefs_on = DndPrefs {
        enabled: true,
        pause_during_breaks: true,
    };

    // Unsupported desktop disables switches and surfaces the Automation hooks suggestion.
    let unsupported = DndStatus::unsupported(UNSUPPORTED_DND_DETAIL);
    let view = build_dnd_status_view(&unsupported, &prefs_on);
    assert!(!view.enable_sensitive);
    assert!(!view.pause_breaks_sensitive);
    let row = view.status_row.expect("status row shown when unsupported");
    assert_eq!(row.title, "Do Not Disturb unavailable");
    assert!(row.subtitle.contains("Automation hooks"));
    assert!(!row.is_error);

    // Supported desktop with DND disabled enables main toggle and disables break toggle.
    let available = DndStatus {
        backend: DndBackendKind::Gnome,
        available: true,
        active: false,
        detail: None,
        is_error: false,
    };
    let view_off = build_dnd_status_view(&available, &prefs_off);
    assert!(view_off.enable_sensitive);
    assert!(!view_off.pause_breaks_sensitive);
    assert!(view_off.status_row.is_none());

    // Supported desktop with DND enabled enables both toggles.
    let view_on = build_dnd_status_view(&available, &prefs_on);
    assert!(view_on.enable_sensitive);
    assert!(view_on.pause_breaks_sensitive);
    assert!(view_on.status_row.is_none());

    // Error state keeps switches sensitive and displays error status row.
    let errored = DndStatus {
        backend: DndBackendKind::KdePlasma,
        available: true,
        active: false,
        detail: Some("Could not update KDE Plasma Do Not Disturb.".into()),
        is_error: true,
    };
    let view_err = build_dnd_status_view(&errored, &prefs_on);
    assert!(view_err.enable_sensitive);
    assert!(view_err.pause_breaks_sensitive);
    let err_row = view_err.status_row.expect("error row shown");
    assert_eq!(err_row.title, "Do Not Disturb error");
    assert!(err_row.is_error);
}

#[test]
fn quotes_controller_render_preserves_focus_and_falls_back_to_add_row() {
    use std::cell::Cell;
    use std::rc::Rc;

    use adw::prelude::*;

    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![]);
        let group = adw::PreferencesGroup::new();
        let in_flight = Rc::new(Cell::new(false));
        let (add_row, quotes) = super::block_page::QuotesController::new(&ctx, &group, &in_flight);
        ctx.window.set_content(Some(&group));
        ctx.window.present();
        crate::util::tests::pump_events();

        fn find_remove_button(root: &gtk::Widget) -> Option<gtk::Button> {
            if let Some(btn) = root.downcast_ref::<gtk::Button>()
                && btn.widget_name().as_str() == "dw-ctrl:remove"
            {
                return Some(btn.clone());
            }
            let mut child = root.first_child();
            while let Some(c) = child {
                if let Some(found) = find_remove_button(&c) {
                    return Some(found);
                }
                child = c.next_sibling();
            }
            None
        }

        quotes.render(&["Stay focused".into(), "Keep building".into()]);
        crate::util::tests::pump_events();
        let first_row = quotes.list.row_at_index(0).expect("first quote row");
        let first_rm = find_remove_button(first_row.upcast_ref()).expect("first remove button");
        assert!(first_rm.grab_focus());
        crate::util::tests::pump_events();
        assert!(crate::util::has_focus_within(&first_rm));

        // Removing the focused first quote moves focus to the next surviving quote's remove button.
        quotes.render(&["Keep building".into()]);
        crate::util::tests::pump_events();
        let remaining_row = quotes.list.row_at_index(0).expect("remaining quote row");
        let remaining_rm =
            find_remove_button(remaining_row.upcast_ref()).expect("remaining remove button");
        assert!(
            crate::util::has_focus_within(&remaining_rm),
            "removing a quote should keep focus on the adjacent quote row's remove button"
        );

        // Removing the last quote moves focus to add_quote_row.
        quotes.render(&[]);
        crate::util::tests::pump_events();
        assert!(!quotes.list.is_visible());
        assert!(
            crate::util::has_focus_within(&add_row),
            "removing the final quote should move focus to add_quote_row"
        );

        ctx.window.close();
        crate::util::tests::pump_events();
    });
}

#[test]
fn diagnostic_report_export_restores_focus_without_stealing() {
    use adw::prelude::*;

    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![]);
        let box_ = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let trigger = gtk::Button::with_label("Save report…");
        let other = gtk::Button::with_label("Other control");
        box_.append(&trigger);
        box_.append(&other);
        ctx.window.set_content(Some(&box_));
        ctx.window.present();
        crate::util::tests::pump_events();

        let tmp = std::env::temp_dir().join(format!(
            "deepwork-diag-focus-test-{}.txt",
            std::process::id()
        ));
        let file = gtk::gio::File::for_path(&tmp);

        // 1. Focus returns to trigger when user does not move focus elsewhere.
        assert!(trigger.grab_focus());
        crate::util::tests::pump_events();
        let guard = crate::util::AsyncFocusGuard::capture(&trigger);
        super::sections::run_diagnostic_report_export(&ctx, &trigger, file.clone(), guard, || {
            "sample logs".to_string()
        });
        assert!(!trigger.is_sensitive());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !trigger.is_sensitive() && std::time::Instant::now() < deadline {
            crate::util::tests::pump_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        crate::util::tests::pump_events();
        assert!(trigger.is_sensitive());
        assert!(
            crate::util::has_focus_within(&trigger),
            "diagnostic report export should restore focus to trigger after completion"
        );

        // 2. Focus is NOT stolen if the user moved focus to another control while in flight.
        let guard2 = crate::util::AsyncFocusGuard::capture(&trigger);
        super::sections::run_diagnostic_report_export(&ctx, &trigger, file, guard2, || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            "sample logs 2".to_string()
        });
        assert!(!trigger.is_sensitive());
        assert!(other.grab_focus());
        crate::util::tests::pump_events();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !trigger.is_sensitive() && std::time::Instant::now() < deadline {
            crate::util::tests::pump_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        crate::util::tests::pump_events();
        assert!(trigger.is_sensitive());
        assert!(
            crate::util::has_focus_within(&other),
            "diagnostic report export must not steal focus if user moved elsewhere"
        );

        let _ = std::fs::remove_file(&tmp);
        ctx.window.close();
        crate::util::tests::pump_events();
    });
}

#[test]
fn hooks_section_has_short_description_and_collapsible_env_var_help() {
    use adw::prelude::*;

    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![]);
        let section = super::hooks::HooksSection::new(&ctx);
        let group = section.widget();

        let desc = group.description().expect("group should have description");
        assert!(
            !desc.contains("DEEPWORK_EVENT"),
            "group description should stay concise and not inline env var docs: {desc:?}"
        );

        fn collect_texts(root: &gtk::Widget, out: &mut Vec<String>) {
            if let Some(row) = root.downcast_ref::<adw::ActionRow>() {
                out.push(row.title().to_string());
                if let Some(sub) = row.subtitle() {
                    out.push(sub.to_string());
                }
            }
            if let Some(exp) = root.downcast_ref::<adw::ExpanderRow>() {
                out.push(exp.title().to_string());
                out.push(exp.subtitle().to_string());
            }
            let mut child = root.first_child();
            while let Some(c) = child {
                collect_texts(&c, out);
                child = c.next_sibling();
            }
        }

        fn find_expander(root: &gtk::Widget) -> Option<adw::ExpanderRow> {
            if let Some(exp) = root.downcast_ref::<adw::ExpanderRow>() {
                return Some(exp.clone());
            }
            let mut child = root.first_child();
            while let Some(c) = child {
                if let Some(found) = find_expander(&c) {
                    return Some(found);
                }
                child = c.next_sibling();
            }
            None
        }

        let expander = find_expander(group.upcast_ref())
            .expect("HooksSection should contain a collapsible ExpanderRow");
        assert!(
            !expander.is_expanded(),
            "help ExpanderRow should start collapsed"
        );

        let mut texts = Vec::new();
        collect_texts(expander.upcast_ref(), &mut texts);
        let joined = texts.join("\n");
        for expected in [
            "DEEPWORK_EVENT",
            "DEEPWORK_EVENT_SEQ",
            "DEEPWORK_EVENT_TS",
            "DEEPWORK_BLOCK_ID",
            "DEEPWORK_BLOCK_NAME",
            "deepworkctl events --json --follow",
        ] {
            assert!(
                joined.contains(expected),
                "ExpanderRow should document {expected}, got:\n{joined}"
            );
        }

        ctx.window.close();
        crate::util::tests::pump_events();
    });
}

#[test]
fn settings_page_uses_four_tabs_with_plain_copy_and_collapsed_developer_reference() {
    use adw::prelude::*;

    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        fn walk(root: &gtk::Widget, f: &mut impl FnMut(&gtk::Widget)) {
            f(root);
            let mut child = root.first_child();
            while let Some(c) = child {
                walk(&c, f);
                child = c.next_sibling();
            }
        }

        fn group_titles(root: &gtk::Widget) -> Vec<String> {
            let mut titles = Vec::new();
            walk(root, &mut |w| {
                if let Some(g) = w.downcast_ref::<adw::PreferencesGroup>() {
                    let t = g.title();
                    if !t.is_empty() {
                        titles.push(t.to_string());
                    }
                }
            });
            titles
        }

        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![]);
        let settings_root = super::build(&ctx);
        ctx.window.set_content(Some(&settings_root));
        ctx.window.present();
        crate::util::tests::pump_events();

        let mut stack: Option<adw::ViewStack> = None;
        let mut switcher: Option<adw::ViewSwitcher> = None;
        let mut switcher_bar: Option<adw::ViewSwitcherBar> = None;
        walk(&settings_root, &mut |w| {
            if stack.is_none()
                && let Some(s) = w.downcast_ref::<adw::ViewStack>()
            {
                stack = Some(s.clone());
            }
            if switcher.is_none()
                && let Some(sw) = w.downcast_ref::<adw::ViewSwitcher>()
            {
                switcher = Some(sw.clone());
            }
            if switcher_bar.is_none()
                && let Some(bar) = w.downcast_ref::<adw::ViewSwitcherBar>()
            {
                switcher_bar = Some(bar.clone());
            }
        });
        let stack = stack.expect("Settings should contain an adw::ViewStack");
        let switcher = switcher.expect("Settings should contain an adw::ViewSwitcher");
        let switcher_bar = switcher_bar.expect("Settings should contain an adw::ViewSwitcherBar");
        assert_eq!(switcher.stack().as_ref(), Some(&stack));
        assert_eq!(switcher_bar.stack().as_ref(), Some(&stack));

        // Verify the four tabs and their section assignments.
        let general = stack.child_by_name("general").expect("general tab");
        let protection = stack.child_by_name("protection").expect("protection tab");
        let backup_help = stack.child_by_name("backup_help").expect("backup_help tab");
        let advanced = stack.child_by_name("advanced").expect("advanced tab");
        assert_eq!(stack.visible_child_name().as_deref(), Some("general"));
        assert_eq!(stack.page(&general).title().as_deref(), Some("General"));
        assert_eq!(
            stack.page(&protection).title().as_deref(),
            Some("Protection")
        );
        assert_eq!(
            stack.page(&backup_help).title().as_deref(),
            Some("Backup & Help")
        );
        assert_eq!(stack.page(&advanced).title().as_deref(), Some("Advanced"));

        assert_eq!(
            group_titles(&general),
            vec![
                "Notifications",
                "Sound and ambience",
                "Activity and focus tracking",
                "Keyboard shortcuts",
            ]
        );
        assert_eq!(
            group_titles(&protection),
            vec![
                "Hardcore mode",
                "Website blocking",
                "Browser protection",
                "Block page",
            ]
        );
        assert_eq!(
            group_titles(&backup_help),
            vec!["Backup and transfer", "Help"]
        );
        assert_eq!(group_titles(&advanced), vec!["Automation hooks"]);

        // Top-level Settings descriptions and row labels/subtitles must not expose developer jargon.
        let forbidden = [
            "DEEPWORK_",
            "--background",
            "deepworkctl",
            "Manifest V3",
            "usage metering",
            "X11",
        ];
        walk(&settings_root, &mut |w| {
            if let Some(g) = w.downcast_ref::<adw::PreferencesGroup>() {
                for text in [
                    g.title().to_string(),
                    g.description().map(|d| d.to_string()).unwrap_or_default(),
                ] {
                    for term in forbidden {
                        assert!(
                            !text.contains(term),
                            "top-level PreferencesGroup text should not contain {term:?}: {text:?}"
                        );
                    }
                }
            }
            if let Some(row) = w.downcast_ref::<adw::ExpanderRow>() {
                for text in [row.title().to_string(), row.subtitle().to_string()] {
                    for term in forbidden {
                        assert!(
                            !text.contains(term),
                            "ExpanderRow header should not contain {term:?}: {text:?}"
                        );
                    }
                }
            }
        });

        // Verify Developer reference ExpanderRow starts collapsed and holds technical details inside.
        let mut dev_expander: Option<adw::ExpanderRow> = None;
        walk(&advanced, &mut |w| {
            if let Some(exp) = w.downcast_ref::<adw::ExpanderRow>()
                && exp.title() == "Developer reference"
            {
                dev_expander = Some(exp.clone());
            }
        });
        let dev_expander = dev_expander.expect("Developer reference ExpanderRow in Advanced");
        assert!(
            !dev_expander.is_expanded(),
            "Developer reference should be collapsed by default"
        );
        let mut nested_text = String::new();
        walk(dev_expander.upcast_ref(), &mut |w| {
            if let Some(row) = w.downcast_ref::<adw::ActionRow>() {
                nested_text.push_str(&row.title());
                nested_text.push(' ');
                if let Some(sub) = row.subtitle() {
                    nested_text.push_str(&sub);
                    nested_text.push(' ');
                }
            }
        });
        assert!(nested_text.contains("DEEPWORK_EVENT"));
        assert!(nested_text.contains("--background"));
        assert!(nested_text.contains("deepworkctl events --json --follow"));

        // Verify go_settings_tab switches to Protection.
        ctx.go_settings_tab("protection");
        assert_eq!(stack.visible_child_name().as_deref(), Some("protection"));

        // Verify activating the Blocking limits row opens the Blocking limits dialog.
        let mut limits_row: Option<adw::ActionRow> = None;
        walk(&backup_help, &mut |w| {
            if let Some(row) = w.downcast_ref::<adw::ActionRow>()
                && row.title() == "Blocking limits"
            {
                limits_row = Some(row.clone());
            }
        });
        let limits_row = limits_row.expect("Blocking limits ActionRow in Backup & Help");
        assert!(limits_row.is_activatable());
        adw::prelude::ActionRowExt::activate(&limits_row);
        crate::util::tests::pump_events();
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("Blocking limits dialog should open");
        assert_eq!(dialog.title(), "Blocking limits");
        dialog.force_close();
        crate::util::tests::pump_events();

        // Every category tab must fit within the 320px minimum window width.
        for tab in ["general", "protection", "backup_help", "advanced"] {
            ctx.go_settings_tab(tab);
            crate::util::tests::pump_events();
            let (min_w, _, _, _) = ctx.window.measure(gtk::Orientation::Horizontal, -1);
            assert!(
                min_w <= 320,
                "Settings tab {tab} minimum width {min_w}px exceeds 320px"
            );
        }

        ctx.window.close();
        crate::util::tests::pump_events();
    });
}

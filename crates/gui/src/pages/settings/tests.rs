use super::block_page::{
    format_remove_quote_a11y_label, should_sync_text_field, validate_quote_addition,
};
use super::display::{
    activity_settings_display, browser_protection_display, extension_status_display,
    firewall_status_display, should_clear_settings_error, website_blocking_visible,
};
use super::notifications::build_dnd_status_view;
use crate::platform::dnd_model::{DndBackendKind, DndStatus, UNSUPPORTED_DND_DETAIL};
use crate::prefs::DndPrefs;
use crate::util::tests::{
    Find, assert_accessible_label, assert_accessible_value_text, pump_events, run_on_gtk_thread,
};
use crate::util::vbox;
use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::coach::CoachStrictness;
use deepwork_core::diagnostics::format_diagnostics;
use deepwork_core::model::{BlockConfig, MAX_BLOCK_QUOTES, Settings};
use deepwork_core::protocol::{
    BlockStatus, BrowserEnforcementState, BrowserEntry, BrowserPolicyStatus, Capabilities,
    ExtensionStatus, NetStatus, Status,
};
use gtk::Orientation;
use std::cell::Cell;
use std::rc::Rc;

fn net_available() -> NetStatus {
    NetStatus {
        firewall_available: true,
        ..Default::default()
    }
}

fn status_with(settings: Settings, locked: bool, enforcing: bool, frozen: bool) -> Status {
    let block = make!(BlockStatus, locked: locked, enforcing: enforcing);
    make!(
        Status, now: 100.0, frozen_until: if frozen {200.0 } else {0.0 }, settings: settings,
        blocks: [block],
    )
}

#[test]
fn firewall_status_shows_off_when_both_switches_disabled() {
    let settings = make!(Settings, block_doh: false, https_filter: false);
    let fw = firewall_status_display(&net_available(), &settings, "Linux");
    assert_eq!(fw.text, "Off");
    assert_eq!(fw.state_key, "off");
    assert_eq!(fw.spoken, "Website protection is off.");
    assert!(!fw.alert);
}

#[test]
fn firewall_status_shows_waiting_when_any_switch_enabled() {
    for settings in [
        make!(Settings, block_doh: true, https_filter: false),
        make!(Settings, block_doh: false, https_filter: true),
        make!(Settings, block_doh: true, https_filter: true),
    ] {
        let fw = firewall_status_display(&net_available(), &settings, "Linux");
        assert_eq!(fw.text, "Waiting for the next website block");
        assert_eq!(fw.state_key, "waiting");
        assert!(!fw.alert);
    }
}

#[test]
fn firewall_status_hides_nft_and_raw_net_error_jargon() {
    let settings = make!(Settings, block_doh: true, https_filter: false);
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
    let s_on = make!(Settings, block_doh: true, https_filter: false);
    let s_off = make!(Settings, block_doh: false, https_filter: false);

    // Remains visible while a locked block is still active and settings haven't changed.
    assert!(!should_clear_settings_error(
        &status_with(s_on.clone(), true, true, false),
        Some(s_on.clone()),
        true
    ));

    // Clears once the locked block unlocks (even if still enforcing).
    assert!(should_clear_settings_error(
        &status_with(s_on.clone(), false, true, false),
        Some(s_on.clone()),
        true
    ));

    // Remains visible while a freeze is active.
    assert!(!should_clear_settings_error(
        &status_with(s_on.clone(), false, false, true),
        Some(s_on.clone()),
        false
    ));

    // Clears once the freeze ends and no block is locked/enforcing.
    assert!(should_clear_settings_error(
        &status_with(s_on.clone(), false, false, false),
        Some(s_on.clone()),
        false
    ));

    // Clears immediately when daemon settings change externally.
    assert!(should_clear_settings_error(
        &status_with(s_off, true, true, false),
        Some(s_on),
        true
    ));
}

#[test]
fn firewall_status_ignores_a_filter_that_does_not_exist_here() {
    let settings = make!(Settings, block_doh: false, https_filter: true);
    let fw = firewall_status_display(&net_available(), &settings, "Windows");
    assert_eq!(fw.text, "Off");
}

#[test]
fn website_blocking_section_hidden_on_non_linux_without_firewall_capabilities() {
    for os in ["Windows", "macOS"] {
        let caps = make!(
            Capabilities, os: os, websites: true, browser_policies: true,
            encrypted_dns: false, https_filter: false, hardcore: false,
        );
        assert!(!website_blocking_visible(&caps));

        let mut with_doh = caps.clone();
        with_doh.encrypted_dns = true;
        assert!(website_blocking_visible(&with_doh));

        let mut with_https = caps;
        with_https.https_filter = true;
        assert!(website_blocking_visible(&with_https));
    }

    let linux_without_fw = make!(
        Capabilities, os: "Linux", encrypted_dns: false, https_filter: false,
    );
    assert!(website_blocking_visible(&linux_without_fw));
}

#[test]
fn browser_protection_display_formats_states_and_hides_raw_error_jargon() {
    let caps = Capabilities::all("Linux");

    // Enforcing browsers without warnings.
    let enforcing = make!(
        BrowserPolicyStatus,
        browsers: vec![BrowserEntry { name: "Chrome".into(), state: BrowserEnforcementState::Enforcing, }, BrowserEntry { name: "Brave".into(), state: BrowserEnforcementState::Enforcing, }],
    );
    let d = browser_protection_display(&enforcing, &caps);
    assert_eq!(d.summary, "Protecting 2 browsers");
    assert_eq!(d.rows.len(), 2);
    assert!(d.warnings.is_empty());
    assert!(!d.alert);

    // Firefox restart reminder + truncation counts.
    let warn = make!(
        BrowserPolicyStatus,
        browsers: vec![BrowserEntry { name: "Chrome".into(), state: BrowserEnforcementState::Enforcing, }, BrowserEntry { name: "Firefox".into(), state: BrowserEnforcementState::RestartRequired, }],
        firefox_restart_required: true, chromium_blocked_truncated: 15,
        firefox_blocked_truncated: 15,
    );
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
    let truncated_only = make!(
        BrowserPolicyStatus,
        browsers: vec![BrowserEntry { name: "Chrome".into(), state: BrowserEnforcementState::Enforcing, }],
        chromium_blocked_truncated: 250,
    );
    let d = browser_protection_display(&truncated_only, &caps);
    assert!(d.summary.contains("1,000-entry"));
    assert!(!d.alert);
    assert_eq!(d.warnings.len(), 1);

    // Skipped non-admin Firefox directory.
    let skipped = make!(
        BrowserPolicyStatus,
        browsers: vec![BrowserEntry { name: "Firefox".into(), state: BrowserEnforcementState::SkippedNonAdmin, }],
        firefox_skipped_non_admin: true,
    );
    let d = browser_protection_display(&skipped, &caps);
    assert!(d.summary.contains("Firefox was skipped"));
    assert!(d.alert);
    assert!(d.warnings.iter().any(|(t, _)| t == "Firefox skipped"));

    // Firefox suppressed conflicting exception notice.
    let suppressed = make!(
        BrowserPolicyStatus,
        browsers: vec![BrowserEntry { name: "Firefox".into(), state: BrowserEnforcementState::Enforcing, }],
        firefox_exceptions_suppressed: 1,
    );
    let d = browser_protection_display(&suppressed, &caps);
    assert!(d.summary.contains("stricter blocks"));
    assert!(!d.alert);
    assert!(d.warnings.iter().any(|(t, s)| {
        t == "Stricter Firefox rules active"
            && s.contains("1 exception was suppressed")
            && s.contains("allow-parent-minus-child-path")
    }));

    // Write error hides raw OS paths and errno jargon in primary status.
    let errored = make!(
        BrowserPolicyStatus,
        browsers: vec![BrowserEntry { name: "Chrome".into(), state: BrowserEnforcementState::Error, }],
        error: Some( "/etc/opt/chrome/policies/managed/deepwork.json: EACCES Permission denied".into(), ),
    );
    let d = browser_protection_display(&errored, &caps);
    assert!(!d.summary.contains("EACCES"));
    assert!(!d.summary.contains("/etc/opt/chrome"));
    assert!(!d.spoken.contains("EACCES"));
    assert!(d.alert);
    assert!(d.warnings.iter().any(|(t, _)| t == "Policy update failed"));
}

#[test]
fn diagnostics_report_includes_system_and_browser_status_and_excludes_private_data() {
    let caps = make!(
        Capabilities, os: "Windows", websites: true, browser_policies: true,
        chromium_policies: true, firefox_policies: true,
    );
    let status = make!(
        Status, version: "0.3.1",
        blocks: [make!( BlockStatus, id: "blk-secret", config: make!( BlockConfig, name: "My Private Therapy Block", websites: ["secret-diary.example"], ), has_password: true, active: true, enforcing: true, )],
        net: NetStatus {firewall_available: false, ..Default::default() },
        browser_policies: BrowserPolicyStatus { browsers: vec![ BrowserEntry { name: "Chrome".into(), state: BrowserEnforcementState::Enforcing, }, BrowserEntry { name: "Firefox".into(), state: BrowserEnforcementState::RestartRequired, }, ], firefox_skipped_non_admin: false, firefox_restart_required: true, firefox_restart_to_unblock: false, chromium_blocked_truncated: 42, chromium_allowed_truncated: 0, firefox_blocked_truncated: 42, firefox_allowed_truncated: 0, firefox_exceptions_suppressed: 1, error: Some("registry write failed".into()), },
        capabilities: caps.clone(),
    );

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
    let wayland = make!(
        Capabilities, os: "Linux", idle_detection: true, foreground_metering: false,
    );
    let d_wl = activity_settings_display(&wayland);
    assert!(d_wl.idle_sensitive);
    assert!(!d_wl.foreground_sensitive);
    assert!(
        d_wl.foreground_subtitle
            .contains("Active-window tracking is not available")
    );
    assert!(!d_wl.foreground_subtitle.contains("X11"));

    // Unsupported OS: both disabled.
    let unsupported = make!(
        Capabilities, os: "macOS", idle_detection: false, foreground_metering: false,
    );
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
    let row = view.status_row.unwrap();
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
    let err_row = view_err.status_row.unwrap();
    assert_eq!(err_row.title, "Do Not Disturb error");
    assert!(err_row.is_error);
}

#[test]
fn quotes_controller_render_preserves_focus_and_falls_back_to_add_row() {
    run_on_gtk_thread(|| {
        let ctx = crate::window::tests::test_ctx([]);
        let group = adw::PreferencesGroup::new();
        let in_flight = Rc::new(Cell::new(false));
        let (add_row, quotes) = super::block_page::QuotesController::new(&ctx, &group, &in_flight);
        ctx.window.set_content(Some(&group));
        ctx.window.present();
        pump_events();

        quotes.render(&["Stay focused".into(), "Keep building".into()]);
        pump_events();
        let first_row = quotes.list.row_at_index(0).unwrap();
        let first_rm = first_row.control::<gtk::Button>("remove");
        assert!(first_rm.grab_focus());
        pump_events();
        assert!(crate::util::has_focus_within(&first_rm));

        // Removing the focused first quote moves focus to the next surviving quote's remove button.
        quotes.render(&["Keep building".into()]);
        pump_events();
        let remaining_row = quotes.list.row_at_index(0).unwrap();
        let remaining_rm = remaining_row.control::<gtk::Button>("remove");
        assert!(crate::util::has_focus_within(&remaining_rm));

        // Removing the last quote moves focus to add_quote_row.
        quotes.render(&[]);
        pump_events();
        assert!(!quotes.list.is_visible());
        assert!(crate::util::has_focus_within(&add_row));

        ctx.window.close();
        pump_events();
    });
}

#[test]
fn diagnostic_report_export_restores_focus_without_stealing() {
    run_on_gtk_thread(|| {
        let ctx = crate::window::tests::test_ctx([]);
        let box_ = vbox(8).build();
        let trigger = gtk::Button::with_label("Save report…");
        let other = gtk::Button::with_label("Other control");
        append!(box_; trigger, other);
        ctx.window.set_content(Some(&box_));
        ctx.window.present();
        pump_events();

        let tmp = std::env::temp_dir().join(format!(
            "deepwork-diag-focus-test-{}.txt",
            std::process::id()
        ));
        let file = gtk::gio::File::for_path(&tmp);

        // 1. Focus returns to trigger when user does not move focus elsewhere.
        assert!(trigger.grab_focus());
        pump_events();
        let guard = crate::util::AsyncFocusGuard::capture(&trigger);
        super::sections::run_diagnostic_report_export(&ctx, &trigger, file.clone(), guard, || {
            "sample logs".to_string()
        });
        assert!(!trigger.is_sensitive());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !trigger.is_sensitive() && std::time::Instant::now() < deadline {
            pump_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        pump_events();
        assert!(trigger.is_sensitive());
        assert!(crate::util::has_focus_within(&trigger));

        // 2. Focus is NOT stolen if the user moved focus to another control while in flight.
        let guard2 = crate::util::AsyncFocusGuard::capture(&trigger);
        super::sections::run_diagnostic_report_export(&ctx, &trigger, file, guard2, || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            "sample logs 2".to_string()
        });
        assert!(!trigger.is_sensitive());
        assert!(other.grab_focus());
        pump_events();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !trigger.is_sensitive() && std::time::Instant::now() < deadline {
            pump_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        pump_events();
        assert!(trigger.is_sensitive());
        assert!(crate::util::has_focus_within(&other));

        let _ = std::fs::remove_file(&tmp);
        ctx.window.close();
        pump_events();
    });
}

/// The slider for how strict Focus Coach is, and the text next to it.
struct Strictness {
    page: gtk::Widget,
    scale: gtk::Scale,
}

impl Strictness {
    fn new(ctx: &Rc<crate::window::Ctx>) -> Self {
        let page = super::build(ctx);
        ctx.window.set_content(Some(&page));
        let scale = page.group("Adaptive Focus Coach").only();
        Self { page, scale }
    }

    #[track_caller]
    fn shows(&self, position: f64, name: &str, times: &str) {
        assert_eq!(self.scale.value(), position);
        assert_accessible_value_text(&self.scale, name);
        assert!(self.page.says(times), "{times}");
    }
}

const LENIENT: &str = "A hint after 4 min on a distraction, a question after 7 min";
const NORMAL: &str = "A hint after 2 min on a distraction, a question after 3 min 30 s";
const STRICT: &str = "A hint after 1 min on a distraction, a question after 1 min 45 s";

fn status_with_strictness(coach_strictness: CoachStrictness) -> Status {
    let settings = make!(Settings, coach_strictness: coach_strictness);
    status_with(settings, false, false, false)
}

#[test]
fn the_strictness_follows_the_service_and_says_what_it_does() {
    run_on_gtk_thread(|| {
        let ctx = crate::window::tests::test_ctx([]);
        let slider = Strictness::new(&ctx);
        assert_accessible_label(&slider.scale, "Strictness");
        for (level, position, name, times) in [
            (CoachStrictness::Normal, 1.0, "Normal", NORMAL),
            (CoachStrictness::Strict, 2.0, "Strict", STRICT),
            (CoachStrictness::Lenient, 0.0, "Lenient", LENIENT),
        ] {
            let status = status_with_strictness(level);
            ctx.store.set_status(Ok(status), false);
            slider.shows(position, name, times);
        }

        crate::coach::open_start_dialog(&ctx);
        assert!(ctx.dialog().says(
            "Stay on a distracting site or app for 4 min and you get a hint, after 7 min a \
             question. It's only blocked if you carry on after that. Websites need the browser \
             extension."
        ));
    });
}

#[cfg(unix)]
#[test]
fn the_strictness_is_saved_where_the_slider_comes_to_rest() {
    use crate::store::Store;
    use crate::util::tests::wait_for;
    use deepwork_core::protocol::{Request, Response};
    use deepwork_core::testing::MockDaemon;
    use std::sync::{Arc, Mutex};

    run_on_gtk_thread(|| {
        let saved = Arc::new(Mutex::new(Vec::new()));
        let daemon = MockDaemon::start(with!([saved], move |request| {
            let mut saved = saved.lock().unwrap();
            match request {
                Request::Status { .. } => {
                    let level = saved.last().copied().unwrap_or_default();
                    Response::ok(status_with_strictness(level))
                }
                Request::SetSettings { settings } if saved.len() < 2 => {
                    saved.push(settings.coach_strictness);
                    Response::ok(())
                }
                _ => Response::err("Disk full"),
            }
        }));
        let store = Rc::new(Store::with_client(daemon.client()));
        let first = status_with_strictness(CoachStrictness::Lenient);
        let ctx = crate::window::tests::ctx_with(store, first);
        let slider = Strictness::new(&ctx);
        let saved = || saved.lock().unwrap().clone();

        // Older news don't move it back until it's saved.
        slider.scale.set_value(1.0);
        slider.scale.set_value(2.0);
        slider.shows(2.0, "Strict", STRICT);
        let older = status_with_strictness(CoachStrictness::Lenient);
        ctx.store.set_status(Ok(older), false);
        slider.shows(2.0, "Strict", STRICT);
        wait_for(|| {
            ctx.store.status().unwrap().settings.coach_strictness == CoachStrictness::Strict
        });
        assert_eq!(saved(), [CoachStrictness::Strict]);

        slider.scale.set_value(0.0);
        wait_for(|| saved().len() == 2);
        assert_eq!(saved()[1], CoachStrictness::Lenient);
        slider.scale.set_value(1.0);
        wait_for(|| slider.page.says("Disk full"));
        slider.shows(0.0, "Lenient", LENIENT);
    });
}

#[test]
fn settings_page_uses_four_tabs_with_plain_copy_and_collapsed_developer_reference() {
    run_on_gtk_thread(|| {
        fn group_titles(root: &gtk::Widget) -> Vec<String> {
            let groups = root.all::<adw::PreferencesGroup>();
            let titles = groups.iter().map(|g| g.title().to_string());
            titles.filter(|t| !t.is_empty()).collect()
        }

        let ctx = crate::window::tests::test_ctx([]);
        let settings_root = super::build(&ctx);
        ctx.window.set_content(Some(&settings_root));
        ctx.window.present();
        pump_events();

        let stack = settings_root.get(|_: &adw::ViewStack| true);
        let switcher = settings_root.get(|_: &adw::ViewSwitcher| true);
        let switcher_bar = settings_root.get(|_: &adw::ViewSwitcherBar| true);
        assert_eq!(switcher.stack().as_ref(), Some(&stack));
        assert_eq!(switcher_bar.stack().as_ref(), Some(&stack));

        // Verify the four tabs and their section assignments.
        let general = stack.child_by_name("general").unwrap();
        let protection = stack.child_by_name("protection").unwrap();
        let backup_help = stack.child_by_name("backup_help").unwrap();
        let advanced = stack.child_by_name("advanced").unwrap();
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
            [
                "Notifications",
                "Sound and ambience",
                "Activity and focus tracking",
                "Keyboard shortcuts",
                "Mini-timer",
                "Adaptive Focus Coach"
            ]
        );
        assert_eq!(
            group_titles(&protection),
            [
                "Hardcore mode",
                "Website blocking",
                "Browser protection",
                "Block page"
            ]
        );
        assert_eq!(group_titles(&backup_help), ["Backup and transfer", "Help"]);
        assert_eq!(group_titles(&advanced), ["Automation hooks"]);

        // Top-level Settings descriptions and row labels/subtitles must not expose developer jargon.
        let forbidden = [
            "DEEPWORK_",
            "--background",
            "deepworkctl",
            "Manifest V3",
            "usage metering",
            "X11",
        ];
        let mut texts = Vec::new();
        for g in settings_root.all::<adw::PreferencesGroup>() {
            texts.extend([g.title(), g.description().unwrap_or_default()]);
        }
        for row in settings_root.all::<adw::ExpanderRow>() {
            texts.extend([row.title(), row.subtitle()]);
        }
        for text in texts {
            for term in forbidden {
                assert!(!text.contains(term), "{term:?} at the top level: {text:?}");
            }
        }

        // Verify Developer reference ExpanderRow starts collapsed and holds technical details inside.
        let dev_expander: adw::ExpanderRow = advanced.titled("Developer reference");
        assert!(!dev_expander.is_expanded());
        let nested = dev_expander.all::<adw::ActionRow>();
        let nested_text: Vec<_> = nested
            .iter()
            .flat_map(|r| [r.title(), r.subtitle().unwrap_or_default()])
            .collect();
        let nested_text = nested_text.join(" ");
        assert!(nested_text.contains("DEEPWORK_EVENT"));
        assert!(nested_text.contains("--background"));
        assert!(nested_text.contains("deepworkctl events --json --follow"));

        // Verify go_settings_tab switches to Protection.
        ctx.go_settings_tab("protection");
        assert_eq!(stack.visible_child_name().as_deref(), Some("protection"));

        // Verify activating the Blocking limits row opens the Blocking limits dialog.
        let limits_row: adw::ActionRow = backup_help.titled("Blocking limits");
        assert!(limits_row.is_activatable());
        adw::prelude::ActionRowExt::activate(&limits_row);
        pump_events();
        let dialog = ctx.dialog();
        assert_eq!(dialog.title(), "Blocking limits");
        dialog.force_close();
        pump_events();

        // Every category tab must fit within the 320px minimum window width.
        for tab in ["general", "protection", "backup_help", "advanced"] {
            ctx.go_settings_tab(tab);
            pump_events();
            let (min_w, _, _, _) = ctx.window.measure(Orientation::Horizontal, -1);
            assert!(min_w <= 320, "{tab} {min_w}");
        }

        ctx.window.close();
        pump_events();
    });
}

#[test]
fn the_language_model_is_downloaded_first_and_then_titles_can_be_rated() {
    use super::coach::SemanticRows;
    use crate::coach::semantic::tests::{coach_without_model, install_model};
    use crate::util::tests::wait_for;
    use deepwork_core::testing::temp_dir;

    run_on_gtk_thread(|| {
        let (ctx, folder) = (crate::window::tests::test_ctx([]), temp_dir());
        let rows = |semantic| {
            let rows = SemanticRows::new(&ctx, &semantic);
            let list = gtk::ListBox::new();
            for row in [
                rows.switch.upcast_ref::<gtk::Widget>(),
                rows.model.upcast_ref(),
            ] {
                list.append(row);
            }
            ctx.window.set_content(Some(&list));
            rows
        };
        let shows = |rows: &SemanticRows, summary: &str, action: &str| {
            let summary_shown = rows.model.subtitle().unwrap_or_default();
            assert_eq!(
                (summary_shown.as_str(), rows.button.label().as_deref()),
                (summary, Some(action))
            );
        };

        // Its source doesn't answer.
        let first = rows(coach_without_model(&folder));
        shows(
            &first,
            "Needed for this: 33 MB from huggingface.co",
            "Download",
        );
        assert_accessible_label(&first.button, "Download the language model");
        assert!(!first.switch.is_sensitive() && !first.switch.is_active());
        first.button.emit_clicked();
        shows(&first, "Downloading… 0 of 33 MB", "Cancel");
        assert_accessible_label(&first.button, "Cancel the download");
        wait_for(|| first.button.label().as_deref() == Some("Download"));
        assert!(first.error.widget().get_visible());

        install_model(&folder);
        let semantic = coach_without_model(&folder);
        let second = rows(semantic.clone());
        shows(&second, "Downloaded, 33 MB", "Delete");
        assert!(second.switch.is_sensitive() && !second.switch.is_active());
        second.switch.set_active(true);
        assert!(semantic.is_on());
        second.button.emit_clicked();
        shows(
            &second,
            "Needed for this: 33 MB from huggingface.co",
            "Download",
        );
        assert!(!second.switch.is_sensitive() && !second.switch.is_active());
        assert!(!semantic.is_on() && !folder.exists());
    });
}

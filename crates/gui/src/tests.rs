use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use deepwork_core::client::{Client, ClientError};
use deepwork_core::model::LockKind;
use deepwork_core::protocol::{Capabilities, ErrorCode, Event, Status};
use gtk::gio;
use gtk::prelude::*;

use crate::audio::AudioController;
use crate::dnd::DndController;
use crate::hotkeys::HotkeyController;
use crate::prefs::AudioPrefs;
use crate::store::Store;

use crate::platform::NotificationUrgency;
use crate::platform::tray_menu::test_util::block;

use super::{
    APP_ACCELERATORS, Duration, Instant, Launch, TraySkipScheduleDecision, TrayStartDecision,
    USAGE, WINDOW_EDGE_CSS, WindowsNotificationFallback, about_version, build_notification,
    event_urgency, hook_failure_notification, is_cooldown_error, notification_default_action,
    notification_id, notification_priority, notification_target_page, parse_args, still_on_screen,
    toast_message, tray_skip_schedule_decision, tray_start_decision, windows_notification_fallback,
};

fn event(seq: u64, kind: &str) -> Event {
    Event {
        seq,
        ts: 1_800_000_000.0,
        kind: kind.into(),
        title: "Title".into(),
        body: "Body".into(),
        block_id: None,
        block_name: None,
    }
}

#[test]
fn event_urgency_allowlist_and_levels() {
    for kind in [
        "hardcore_break",
        "freeze_warning",
        "block_warning",
        "usage_limit_reached",
        "cooldown_ready",
        "frozen",
    ] {
        assert_eq!(
            event_urgency(kind),
            Some(NotificationUrgency::Warning),
            "expected Warning for {kind}"
        );
    }
    assert!(NotificationUrgency::Warning.is_urgent());
    assert!(NotificationUrgency::Error.is_urgent());
    assert!(!NotificationUrgency::Info.is_urgent());

    for kind in [
        "app_blocked",
        "site_blocked",
        "window_blocked",
        "block_started",
        "block_ended",
        "usage_warning",
        "break_started",
        "break_ended",
        "cooldown_expired",
        "thawed",
        "clock",
    ] {
        assert_eq!(
            event_urgency(kind),
            Some(NotificationUrgency::Info),
            "expected Info for {kind}"
        );
    }
    assert_eq!(event_urgency("unknown"), None);
    assert_eq!(event_urgency("unknown_event"), None);
}

#[test]
fn news_about_a_block_replaces_what_was_said_about_it_before() {
    let about = |seq, kind: &str, block: &str| {
        notification_id(&Event {
            block_id: Some(block.into()),
            ..event(seq, kind)
        })
    };
    let first = about(10, "block_warning", "a");
    for kind in [
        "block_warning",
        "block_started",
        "block_ended",
        "break_started",
        "break_ended",
        "usage_warning",
        "usage_limit_reached",
    ] {
        assert_eq!(about(11, kind, "a"), first, "{kind}");
        assert_ne!(about(11, kind, "b"), first, "{kind}");
    }
    assert_ne!(about(12, "hardcore_break", "a"), first);
}

#[test]
fn news_about_the_freeze_replaces_its_warning_and_opens_freeze() {
    let warning = notification_id(&event(20, "freeze_warning"));
    for kind in ["freeze_warning", "frozen", "thawed"] {
        assert_eq!(notification_id(&event(21, kind)), warning, "{kind}");
    }

    assert_eq!(
        notification_default_action("freeze_warning"),
        "app.open-freeze"
    );
    assert_eq!(notification_default_action("frozen"), "app.open-freeze");
    assert_eq!(
        notification_default_action("block_warning"),
        "app.open-focus"
    );

    let ev = event(22, "freeze_warning");
    let _notification = build_notification(
        &ev.title,
        &ev.body,
        NotificationUrgency::Warning,
        notification_default_action(&ev.kind),
    );
}

#[test]
fn windows_notification_fallback_routes_urgent_and_visible_info_alerts() {
    assert_eq!(notification_target_page("app.open-focus"), Some("focus"));
    assert_eq!(notification_target_page("app.open-freeze"), Some("freeze"));
    assert_eq!(notification_target_page("app.show"), None);

    // Delivered through the tray -> no fallback toast.
    assert_eq!(
        windows_notification_fallback(true, NotificationUrgency::Warning, Some("freeze"), false),
        WindowsNotificationFallback::None
    );

    // Undelivered urgent alerts present the window on the target page with an in-app toast.
    assert_eq!(
        windows_notification_fallback(false, NotificationUrgency::Warning, Some("freeze"), false),
        WindowsNotificationFallback::ShowWindowAndToast(Some("freeze"))
    );
    assert_eq!(
        windows_notification_fallback(false, NotificationUrgency::Error, Some("focus"), true),
        WindowsNotificationFallback::ShowWindowAndToast(Some("focus"))
    );

    // Undelivered Info alerts toast only when the window is already visible.
    assert_eq!(
        windows_notification_fallback(false, NotificationUrgency::Info, Some("focus"), true),
        WindowsNotificationFallback::ToastVisibleWindow
    );
    assert_eq!(
        windows_notification_fallback(false, NotificationUrgency::Info, Some("focus"), false),
        WindowsNotificationFallback::None
    );
}

#[test]
fn notification_id_is_unique_for_lifecycle_and_shared_for_blocked_events() {
    assert_eq!(
        notification_id(&event(1, "block_started")),
        "deepwork-block_started-1"
    );
    assert_eq!(
        notification_id(&event(2, "block_started")),
        "deepwork-block_started-2"
    );
    assert_eq!(
        notification_id(&event(3, "break_started")),
        "deepwork-break_started-3"
    );
    assert_eq!(
        notification_id(&event(4, "break_ended")),
        "deepwork-break_ended-4"
    );
    assert_eq!(
        notification_id(&event(5, "hardcore_break")),
        "deepwork-hardcore_break-5"
    );
    assert_eq!(
        notification_id(&event(10, "app_blocked")),
        "deepwork-app_blocked"
    );
    assert_eq!(
        notification_id(&event(11, "app_blocked")),
        "deepwork-app_blocked"
    );
    assert_eq!(
        notification_id(&event(12, "site_blocked")),
        "deepwork-site_blocked"
    );
    assert_eq!(
        notification_id(&event(13, "site_blocked")),
        "deepwork-site_blocked"
    );
    assert_eq!(
        notification_id(&event(14, "window_blocked")),
        "deepwork-window_blocked"
    );
    assert_eq!(
        notification_id(&event(15, "window_blocked")),
        "deepwork-window_blocked"
    );
}

#[test]
fn site_blocked_event_uses_single_replacement_id_and_focus_action() {
    let ev = event(1, "site_blocked");
    assert_eq!(event_urgency(&ev.kind), Some(NotificationUrgency::Info));
    assert_eq!(notification_id(&ev), "deepwork-site_blocked");
    assert_eq!(notification_default_action(&ev.kind), "app.open-focus");
    assert_eq!(notification_default_action("app_blocked"), "app.open-focus");
    assert_eq!(notification_default_action("block_started"), "app.show");

    // Constructing the gio::Notification with the default action succeeds headlessly.
    let _notification = build_notification(
        &ev.title,
        &ev.body,
        NotificationUrgency::Info,
        notification_default_action(&ev.kind),
    );
}

#[test]
fn window_blocked_and_enforcement_events_open_focus() {
    let first = event(20, "window_blocked");
    let second = event(21, "window_blocked");
    assert_eq!(event_urgency(&first.kind), Some(NotificationUrgency::Info));
    assert_eq!(notification_id(&first), "deepwork-window_blocked");
    assert_eq!(notification_id(&second), "deepwork-window_blocked");
    assert_eq!(notification_default_action(&first.kind), "app.open-focus");

    let _notification = build_notification(
        &first.title,
        &first.body,
        NotificationUrgency::Info,
        notification_default_action(&first.kind),
    );

    for kind in [
        "app_blocked",
        "window_blocked",
        "block_warning",
        "usage_warning",
        "usage_limit_reached",
    ] {
        assert_eq!(
            notification_default_action(kind),
            "app.open-focus",
            "expected app.open-focus for {kind}"
        );
    }
}

#[test]
fn cooldown_events_use_distinct_ids_and_open_focus_action() {
    for (kind, expected_urgency) in [
        ("cooldown_ready", NotificationUrgency::Warning),
        ("cooldown_expired", NotificationUrgency::Info),
    ] {
        let first = event(41, kind);
        let second = event(42, kind);
        assert_eq!(event_urgency(kind), Some(expected_urgency));
        assert_eq!(notification_id(&first), format!("deepwork-{kind}-41"));
        assert_eq!(notification_id(&second), format!("deepwork-{kind}-42"));
        assert_ne!(notification_id(&first), notification_id(&second));
        assert_eq!(notification_default_action(kind), "app.open-focus");

        let _notification = build_notification(
            &first.title,
            &first.body,
            expected_urgency,
            notification_default_action(&first.kind),
        );
    }
}

#[test]
fn a_repeated_notification_replaces_the_old_one_only_while_that_shows() {
    let first = Instant::now();
    assert!(still_on_screen(first, first));
    assert!(still_on_screen(first, first + Duration::from_secs(3)));
    assert!(!still_on_screen(first, first + Duration::from_secs(5)));
}

#[test]
fn notification_priority_and_build() {
    assert_eq!(
        notification_priority(NotificationUrgency::Info),
        gio::NotificationPriority::Normal
    );
    assert_eq!(
        notification_priority(NotificationUrgency::Warning),
        gio::NotificationPriority::Urgent
    );
    assert_eq!(
        notification_priority(NotificationUrgency::Error),
        gio::NotificationPriority::High
    );
    // Verify constructing gio::Notification with default action & priority works headlessly.
    let _ = build_notification("Title", "Body", NotificationUrgency::Info, "app.show");
    let _ = build_notification(
        "Hardcore",
        "Recovery window",
        NotificationUrgency::Warning,
        "app.show",
    );
    let _ = build_notification("DeepWork", "Error", NotificationUrgency::Error, "app.show");
}

#[test]
fn toast_message_formats_errors_and_alerts() {
    assert_eq!(
        toast_message("DeepWork", "Block is locked"),
        "Block is locked"
    );
    assert_eq!(toast_message("", "Block is locked"), "Block is locked");
    assert_eq!(toast_message("Headline", ""), "Headline");
    assert_eq!(
        toast_message(
            "Administrator rights are back for an hour",
            "Hardcore mode resumes after 15:00."
        ),
        "Administrator rights are back for an hour — Hardcore mode resumes after 15:00."
    );
}

#[test]
fn no_window_shadow_css_targets_csd_windows() {
    assert!(
        WINDOW_EDGE_CSS.contains("window.csd"),
        "must target GTK's CSD window node"
    );
    assert!(
        WINDOW_EDGE_CSS.contains("box-shadow: none"),
        "must clear the CSD window's box-shadow"
    );
}

#[test]
fn locked_blocks_require_confirmation_for_tray_start_and_add_time() {
    for lock in LockKind::ALL {
        let mut idle = block(false, false);
        idle.config.lock = lock;
        let expected_start = if lock == LockKind::None {
            TrayStartDecision::Execute(120)
        } else {
            TrayStartDecision::Confirm(120)
        };
        assert_eq!(tray_start_decision(&idle, 120, false), expected_start);

        let mut active = block(true, lock != LockKind::None);
        active.config.lock = lock;
        let expected_add = if lock == LockKind::None {
            TrayStartDecision::Execute(60)
        } else {
            TrayStartDecision::Confirm(60)
        };
        assert_eq!(tray_start_decision(&active, 60, true), expected_add);
    }

    // An active block marked locked requires confirmation even if lock is None.
    let mut locked_none = block(true, true);
    locked_none.config.lock = LockKind::None;
    assert_eq!(
        tray_start_decision(&locked_none, 15, true),
        TrayStartDecision::Confirm(15)
    );
}

#[test]
fn tray_skip_schedule_decision_opens_dialog_for_active_or_locked_blocks() {
    let mut idle_unlocked = block(false, false);
    idle_unlocked.config.lock = LockKind::None;
    assert_eq!(
        tray_skip_schedule_decision(&idle_unlocked),
        TraySkipScheduleDecision::Execute
    );

    // Idle block with a configured lock that is not currently locked executes directly.
    let mut idle_configured_lock = block(false, false);
    idle_configured_lock.config.lock = LockKind::Random;
    assert_eq!(
        tray_skip_schedule_decision(&idle_configured_lock),
        TraySkipScheduleDecision::Execute
    );

    // Idle block with locked settings opens the unlock dialog.
    let idle_settings_locked = block(false, true);
    assert_eq!(
        tray_skip_schedule_decision(&idle_settings_locked),
        TraySkipScheduleDecision::Dialog
    );

    // Active unlocked block opens the exit-cooldown dialog.
    let mut active_unlocked = block(true, false);
    active_unlocked.config.lock = LockKind::None;
    assert_eq!(
        tray_skip_schedule_decision(&active_unlocked),
        TraySkipScheduleDecision::Dialog
    );

    // Active locked block opens the unlock dialog.
    let active_locked = block(true, true);
    assert_eq!(
        tray_skip_schedule_decision(&active_locked),
        TraySkipScheduleDecision::Dialog
    );
}

#[test]
fn is_cooldown_error_only_matches_refused_cooldown_code() {
    assert!(is_cooldown_error(&ClientError::Refused {
        message: "Wait for cooldown".into(),
        code: Some(ErrorCode::Cooldown),
    }));

    for non_cooldown in [
        ClientError::Refused {
            message: "Locked".into(),
            code: Some(ErrorCode::Locked),
        },
        ClientError::Refused {
            message: "Not found".into(),
            code: Some(ErrorCode::NotFound),
        },
        ClientError::Refused {
            message: "Refused without code".into(),
            code: None,
        },
        ClientError::ServiceNotRunning,
        ClientError::PermissionDenied,
        ClientError::SpoofedService,
        ClientError::Unavailable("socket closed".into()),
        ClientError::Protocol("bad json".into()),
    ] {
        assert!(
            !is_cooldown_error(&non_cooldown),
            "expected false for {non_cooldown:?}"
        );
    }
}

#[test]
fn app_accelerators_define_all_unique_shortcuts() {
    assert_eq!(
        APP_ACCELERATORS,
        &[
            ("app.quit", &["<Control>q"][..]),
            ("app.shortcuts", &["<Control>question"][..]),
            ("window.close", &["<Control>w"][..]),
            ("win.new-block", &["<Control>n"][..]),
            ("win.focus-search", &["<Control>f"][..]),
            ("win.nav-focus", &["<Control>1"][..]),
            ("win.nav-freeze", &["<Control>2"][..]),
            ("win.nav-stats", &["<Control>3"][..]),
            ("win.nav-settings", &["<Control>4"][..]),
        ]
    );

    let mut actions = HashSet::new();
    let mut accels = HashSet::new();
    for &(action, keys) in APP_ACCELERATORS {
        assert!(actions.insert(action), "duplicate action: {action}");
        assert!(!keys.is_empty(), "empty accelerators for {action}");
        for &key in keys {
            assert!(accels.insert(key), "duplicate accelerator: {key}");
        }
    }
}

#[test]
fn about_version_marks_zero_major_releases_as_beta() {
    assert_eq!(about_version("0.1.0"), "0.1.0 (beta)");
    assert_eq!(about_version("0.12.3-rc1"), "0.12.3-rc1 (beta)");
    assert_eq!(about_version("1.0.0"), "1.0.0");
    assert_eq!(about_version("2.4.1"), "2.4.1");
}

#[test]
fn hook_failure_notification_uses_human_title_and_open_settings_action() {
    let failure = crate::hooks::HookFailure {
        event: "block_started".into(),
        title: "On block start".into(),
        summary: "Exited with status 2 — stderr: missing script".into(),
    };
    let (id, title, body, action) = hook_failure_notification(&failure);
    assert_eq!(id, "deepwork-hook-failure-block_started");
    assert_eq!(title, "Hook failed: On block start");
    assert!(!title.contains("block_started"));
    assert_eq!(body, "Exited with status 2 — stderr: missing script");
    assert_eq!(action, "app.open-settings");
    assert_eq!(notification_target_page(action), Some("settings"));

    let _notification = build_notification(&title, &body, NotificationUrgency::Error, action);
}

#[test]
fn command_line_options() {
    let parse = |args: &[&str]| parse_args(args.iter().map(ToString::to_string));
    assert_eq!(parse(&[]), Launch::Run { background: false });
    assert_eq!(parse(&["--background"]), Launch::Run { background: true });
    assert_eq!(parse(&["--help"]), Launch::Print(USAGE.into()));
    assert!(matches!(parse(&["--version"]), Launch::Print(v) if v.starts_with("deepwork ")));
    #[cfg(not(windows))]
    assert!(matches!(parse(&["--bogus"]), Launch::Wrong(m) if m.contains("“--bogus”")));
}

fn app_for_window_lifecycle() -> Rc<super::App> {
    let app = crate::window::tests::test_app();
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-gui-test.sock",
    )));
    store.set_ui_visible(true);
    store.set_status(
        Ok(Status {
            version: deepwork_core::VERSION.into(),
            capabilities: Capabilities::all("Linux"),
            config_version: 1,
            ..Default::default()
        }),
        false,
    );
    let (hook_runner, hook_failure_rx) = crate::hooks::HookRunner::new();
    Rc::new(super::App {
        app,
        store,
        hotkeys: HotkeyController::new(),
        dnd: DndController::new(),
        audio: AudioController::new_for_test(AudioPrefs::default()),
        ui: RefCell::new(None),
        mini_timer: RefCell::new(None),
        keep_running: Rc::new(Cell::new(true)),
        hook_runner,
        hook_failure_rx: RefCell::new(Some(hook_failure_rx)),
        hook_failure_throttle: RefCell::new(crate::hooks::HookFailureThrottle::new(
            crate::hooks::HOOK_FAILURE_THROTTLE_INTERVAL,
        )),
        #[cfg(not(windows))]
        sent: RefCell::default(),
    })
}

#[test]
fn show_reuses_hidden_window_and_rebuilds_destroyed_window() {
    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        let app = app_for_window_lifecycle();
        let first = app.show(None);
        crate::util::tests::pump_events();
        assert!(first.window.is_realized());

        first.window.close();
        crate::util::tests::pump_events();
        assert!(!first.window.is_visible());
        assert!(first.window.is_realized());

        let reopened = app.show(None);
        crate::util::tests::pump_events();
        assert!(Rc::ptr_eq(&first, &reopened));
        assert!(reopened.window.is_visible());

        reopened.window.destroy();
        crate::util::tests::pump_events();
        assert!(!reopened.window.is_realized());

        let rebuilt = app.show(None);
        crate::util::tests::pump_events();
        assert!(!Rc::ptr_eq(&reopened, &rebuilt));
        assert!(rebuilt.window.is_realized());
        assert!(rebuilt.window.is_visible());
        rebuilt.window.destroy();
        crate::util::tests::pump_events();
    });
}

#[test]
fn readable_font_scales_the_windows_system_font() {
    // 9 pt are 12 px and 10.5 pt are 14 px at 100 %.
    assert_eq!(
        crate::readable_font("Segoe UI 9").as_deref(),
        Some("Segoe UI 10.5")
    );
    // Text size at 200 % in the Windows settings
    assert_eq!(
        crate::readable_font("Segoe UI 18").as_deref(),
        Some("Segoe UI 21")
    );
    assert_eq!(crate::readable_font("Segoe UI"), None);
    assert_eq!(crate::readable_font("Segoe UI 12px"), None);
}

/// GTK recolours symbolic icons by filling every shape in them: lines would
/// turn into blots.
#[test]
fn symbolic_icons_only_use_filled_shapes() {
    let icons =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/icons/scalable/actions");
    let mut seen = 0;
    for entry in std::fs::read_dir(icons).unwrap() {
        let path = entry.unwrap().path();
        let svg = std::fs::read_to_string(&path).unwrap();
        assert!(!svg.contains("stroke"), "{}", path.display());
        seen += 1;
    }
    assert!(seen > 5);
}

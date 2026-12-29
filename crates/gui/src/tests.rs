mod monkey;

use super::*;
use crate::announce::capture_announcements;
use crate::prefs::AudioPrefs;
use crate::util::tests::{pump_events, run_on_gtk_thread, wait_for};
use deepwork_core::protocol::{Capabilities, Status};
use deepwork_core::testing::rows;
use std::collections::HashSet;

/// A block's id is that of the notification that news about it replaces, and
/// a number is that of the event, which nothing replaces.
#[test]
fn shows_events_as_notifications() {
    for [kind, urgency, id, action] in rows(
        "app_blocked         | Info    | app_blocked  | open-focus
         site_blocked        | Info    | site_blocked | open-focus
         window_blocked      | Info    | window_blocked | open-focus
         block_warning       | Warning | block-a      | open-focus
         block_started       | Info    | block-a      | show
         block_ended         | Info    | block-a      | show
         break_started       | Info    | block-a      | show
         break_ended         | Info    | block-a      | show
         usage_warning       | Info    | block-a      | open-focus
         usage_limit_reached | Warning | block-a      | open-focus
         freeze_warning      | Warning | freeze       | open-freeze
         frozen              | Warning | freeze       | open-freeze
         thawed              | Info    | freeze       | show
         hardcore_break      | Warning | hardcore_break-7   | show
         cooldown_ready      | Warning | cooldown_ready-7   | open-focus
         cooldown_expired    | Info    | cooldown_expired-7 | open-focus
         coach_ambient_drift | Info    | coach        | open-coach
         coach_break         | Info    | coach        | open-coach
         coach_hard_block    | Warning | coach-block  | open-coach
         coach_session_ended | Info    | coach-ended  | open-coach
         clock               | Info    | clock-7      | show",
    ) {
        let event = |block: Option<&str>| make!(Event, seq: 7, kind: kind, title: "Title", block_id: block.map(String::from));
        let (shown, replaces, opens) = notice(&event(Some("a"))).unwrap();
        assert_eq!(
            (format!("{shown:?}"), replaces),
            (urgency.into(), format!("deepwork-{id}"))
        );
        assert_eq!(opens, format!("app.{action}"));
        assert_eq!(target_page(opens), action.strip_prefix("open-"));
        // Older services don't name the block.
        let own = if id == "block-a" {
            format!("{kind}-7")
        } else {
            id.to_string()
        };
        assert_eq!(notice(&event(None)).unwrap().1, format!("deepwork-{own}"));
    }
    assert!(notice(&make!(Event, kind: "unknown")).is_none());
}

#[test]
fn urgent_notifications_have_a_high_priority() {
    use gio::NotificationPriority::{High, Normal, Urgent};
    for (urgency, is_urgent, priority) in [
        (NotificationUrgency::Info, false, Normal),
        (NotificationUrgency::Warning, true, Urgent),
        (NotificationUrgency::Error, true, High),
    ] {
        assert_eq!(urgency.is_urgent(), is_urgent);
        assert_eq!(notification_priority(urgency), priority);
        build_notification("Title", "Body", urgency, "app.show");
    }
}

#[test]
fn a_repeated_notification_replaces_the_old_one_only_while_that_shows() {
    let first = Instant::now();
    for (seconds, shows) in [(0, true), (3, true), (5, false)] {
        assert_eq!(
            still_on_screen(first, first + Duration::from_secs(seconds)),
            shows
        );
    }
}

#[test]
fn window_edges_replace_shadows() {
    assert!(WINDOW_EDGE_CSS.contains("window.csd { box-shadow: none; }"));
}

#[test]
fn shortcuts_are_unique() {
    for part in [|a: (&'static str, _)| a.0, |a: (_, &'static str)| a.1] {
        assert_eq!(
            HashSet::from(APP_ACCELERATORS.map(part)).len(),
            APP_ACCELERATORS.len()
        );
    }
}

#[test]
fn versions_before_1_are_beta() {
    for (version, shown) in [
        ("0.1.0", "0.1.0 (beta)"),
        ("0.12.3-rc1", "0.12.3-rc1 (beta)"),
        ("1.0.0", "1.0.0"),
        ("2.4.1", "2.4.1"),
    ] {
        assert_eq!(about_version(version), shown);
    }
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
    assert_eq!(target_page(action), Some("settings"));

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

fn app() -> Rc<App> {
    let store = Store::offline();
    store.set_ui_visible(true);
    let status = make!(
        Status, version: deepwork_core::VERSION, capabilities: Capabilities::all("Linux"),
        config_version: 1,
    );
    store.set_status(Ok(status), false);
    let audio = AudioController::new_for_test(AudioPrefs::default());
    App::new(crate::window::tests::test_app(), store, audio, true)
}

#[test]
fn what_the_coach_says_brings_up_the_mini_timer() {
    run_on_gtk_thread(|| {
        let app = app();
        let event = |kind: &str| {
            let (kind, title) = (kind.to_string(), "One hour without a break.".to_string());
            vec![make!(Event, kind: kind, title: title, body: "Stand up.")]
        };
        let shows = |app: &Rc<App>| app.store.mini_timer_visible();

        prefs::save_coach_pops_up(false);
        app.notify(event("coach_break"));
        assert!(!shows(&app));
        prefs::save_coach_pops_up(true);
        app.notify(event("block_started"));
        assert!(!shows(&app));
        app.notify(event("coach_break"));
        assert!(shows(&app));
        // Who opens the app knows by then.
        app.show(Some("coach"));
        assert!(!shows(&app));

        app.ui.borrow().iter().for_each(|ctx| ctx.window.destroy());
        pump_events();
    });
}

#[test]
fn show_reuses_hidden_window_and_rebuilds_destroyed_window() {
    run_on_gtk_thread(|| {
        let app = app();
        let first = app.show(None);
        pump_events();
        first.window.close();
        pump_events();
        assert!(!first.window.is_visible() && first.window.is_realized());
        let reopened = app.show(None);
        pump_events();
        assert!(Rc::ptr_eq(&first, &reopened) && reopened.window.is_visible());
        reopened.window.destroy();
        pump_events();
        assert!(!reopened.window.is_realized());
        let rebuilt = app.show(None);
        pump_events();
        assert!(!Rc::ptr_eq(&reopened, &rebuilt));
        assert!(rebuilt.window.is_realized() && rebuilt.window.is_visible());
        rebuilt.window.destroy();
        pump_events();
    });
}

#[test]
fn news_that_cannot_be_a_notification_shows_in_the_window() {
    run_on_gtk_thread(|| {
        use NotificationUrgency::{Error, Info, Warning};
        let app = app();
        let is_open = || {
            app.ui
                .borrow()
                .as_ref()
                .is_some_and(|ctx| ctx.window.is_visible())
        };
        let hide = || {
            let ctx = app.ui.borrow().clone();
            ctx.iter().for_each(|ctx| ctx.window.close());
            pump_events();
        };
        app.toast_instead("Break", "It's over", Info, None);
        assert!(!is_open());
        app.show(Some("stats"));
        for (is_hidden, urgency, page, [title, body], toast, shown) in [
            (
                false,
                Info,
                Some("focus"),
                ["Break", "It's over"],
                "Break — It's over",
                "stats",
            ),
            (
                true,
                Info,
                Some("focus"),
                ["Break", "It's over"],
                "",
                "stats",
            ),
            (
                true,
                Warning,
                Some("freeze"),
                ["Headline", ""],
                "Headline",
                "freeze",
            ),
            (
                false,
                Error,
                Some("focus"),
                ["DeepWork", "Block is locked"],
                "Block is locked",
                "focus",
            ),
            (
                true,
                Error,
                None,
                ["", "Block is locked"],
                "Block is locked",
                "focus",
            ),
        ] {
            wait_for(is_open);
            pump_events();
            if is_hidden {
                hide();
            }
            let heard = capture_announcements(|| {
                app.toast_instead(title, body, urgency, page);
                pump_events();
            });
            assert_eq!(is_open(), !toast.is_empty());
            let ctx = app.ui.borrow().clone().unwrap();
            assert_eq!(ctx.current_page(), shown);
            let heard: Vec<_> = heard.iter().map(|a| a.message.as_str()).collect();
            assert!(toast.is_empty() || heard.contains(&toast), "{heard:?}");
            app.show(None);
        }
        app.ui.borrow().iter().for_each(|ctx| ctx.window.destroy());
        pump_events();
    });
}

#[test]
fn readable_font_scales_the_windows_system_font() {
    // 9 pt are 12 px and 10.5 pt are 14 px at 100 %, and 18 pt come from a
    // text size of 200 % in the Windows settings.
    for (system, readable) in [
        ("Segoe UI 9", Some("Segoe UI 10.5")),
        ("Segoe UI 18", Some("Segoe UI 21")),
        ("Segoe UI", None),
        ("Segoe UI 12px", None),
    ] {
        assert_eq!(readable_font(system).as_deref(), readable);
    }
}

/// GTK recolours symbolic icons by filling every shape in them: lines would
/// turn into blots.
#[test]
fn symbolic_icons_only_use_filled_shapes() {
    let icons = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/resources/icons/scalable/actions"
    );
    let icons = std::fs::read_dir(icons).unwrap().map(|entry| {
        let path = entry.unwrap().path();
        let svg = std::fs::read_to_string(&path).unwrap();
        assert!(!svg.contains("stroke"), "{}", path.display());
    });
    assert!(icons.count() > 5);
}

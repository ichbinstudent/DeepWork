use std::cell::Cell;
use std::rc::Rc;

use deepwork_core::client::Client;
use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::{BlockStatus, Capabilities, HardcoreStatus, NetStatus, Status};

use super::*;
use crate::util::row_key;
use crate::util::tests::run_on_gtk_thread;

fn make_block(id: &str, name: &str, active: bool, locked: bool) -> BlockStatus {
    let now = deepwork_core::now();
    BlockStatus {
        id: id.into(),
        config: BlockConfig {
            name: name.into(),
            websites: vec!["example.com".into()],
            lock: if locked {
                LockKind::Random
            } else {
                LockKind::None
            },
            ..Default::default()
        },
        active,
        enforcing: active,
        locked,
        window_start: active.then_some(now - 60.0),
        window_end: active.then_some(now + 1800.0),
        session_until: if active { now + 1800.0 } else { 0.0 },
        effective_website_count: 1,
        ..Default::default()
    }
}

fn make_status(config_version: u64, blocks: Vec<BlockStatus>) -> Status {
    Status {
        version: deepwork_core::VERSION.into(),
        now: deepwork_core::now(),
        frozen_until: 0.0,
        freeze_skip_until: 0.0,
        freeze_exit_cooldown_until: 0.0,
        freeze_guard: Default::default(),
        blocks,
        settings: Default::default(),
        net: NetStatus::default(),
        browser_policies: Default::default(),
        extension: Default::default(),
        hardcore: HardcoreStatus::default(),
        capabilities: Capabilities::all("Linux"),
        config_version,
        configs_omitted: false,
        state_recovery: None,
        custom_lists: vec![],
    }
}

fn walk_widgets(root: &gtk::Widget, visit: &mut impl FnMut(&gtk::Widget)) {
    visit(root);
    let mut child = root.first_child();
    while let Some(c) = child {
        walk_widgets(&c, visit);
        child = c.next_sibling();
    }
}

fn find_stack_page(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(stack) = w.downcast_ref::<gtk::Stack>()
            && let Some(child) = stack.child_by_name(name)
        {
            found = Some(child);
        }
    });
    found
}

fn find_row_by_key(root: &gtk::Widget, key: &str) -> Option<gtk::ListBoxRow> {
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(row) = w.downcast_ref::<gtk::ListBoxRow>()
            && row_key(row).as_deref() == Some(key)
        {
            found = Some(row.clone());
        }
    });
    found
}

fn find_button_with_label(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(btn) = w.downcast_ref::<gtk::Button>()
            && btn.label().as_deref() == Some(label)
        {
            found = Some(btn.clone());
        }
    });
    found
}

/// Reuse a single registered `adw::Application` on the dedicated GTK test thread;
/// registering multiple `adw::Application` instances in the same process fails on Windows.
pub(crate) fn test_app() -> adw::Application {
    thread_local! {
        static APP: std::cell::LazyCell<adw::Application> = const {
            std::cell::LazyCell::new(|| {
                let app = adw::Application::builder()
                    .flags(gio::ApplicationFlags::NON_UNIQUE)
                    .build();
                app.register(gio::Cancellable::NONE).unwrap();
                app
            })
        };
    }
    APP.with(|app| (**app).clone())
}

pub(crate) fn build_test_ctx(blocks: Vec<BlockStatus>) -> (adw::Application, Rc<Store>, Rc<Ctx>) {
    let app = test_app();
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-gui-test.sock",
    )));
    store.set_ui_visible(true);
    store.set_status(Ok(make_status(1, blocks)), false);
    let ctx = build(&app, store.clone(), Rc::new(Cell::new(false)));
    (app, store, ctx)
}

#[test]
fn controls_are_exposed_to_assistive_technologies() {
    run_on_gtk_thread(|| {
        let idle = make_block("blk-idle", "Social", false, false);
        let running = make_block("blk-running", "Deep Focus", true, false);
        let (_app, _store, ctx) = build_test_ctx(vec![idle.clone(), running.clone()]);
        let check = || crate::util::tests::assert_controls_exposed(ctx.window.upcast_ref());
        for page in ["focus", "freeze", "stats", "settings"] {
            ctx.go(page);
            check();
        }
        ctx.go("focus");
        crate::dialogs::start(&ctx, &idle, None);
        check();
        crate::dialogs::start_session(&ctx, std::slice::from_ref(&idle));
        check();
        crate::dialogs::confirm_stop(&ctx, &running);
        check();
        crate::dialogs::choose_lists(&ctx, vec![], vec![], |_| {});
        check();
        crate::editor::open(&ctx, Some(&idle));
        check();
    });
}

#[test]
fn editor_pushes_onto_focus_without_switching_sidebar_page() {
    run_on_gtk_thread(|| {
        let idle = make_block("blk-idle", "Social", false, false);
        let locked = make_block("blk-locked", "Deep Focus", true, true);
        let unlocked = make_block("blk-locked", "Deep Focus", true, false);
        let (_app, _store, ctx) = build_test_ctx(vec![idle.clone(), locked.clone()]);

        // 1. Opening editor from Focus pushes onto Focus navigation view without changing page.
        assert_eq!(ctx.current_page(), "focus");
        assert!(find_stack_page(ctx.window.upcast_ref(), "blocks").is_none());
        crate::editor::open(&ctx, None);
        assert_eq!(ctx.current_page(), "focus");
        assert_ne!(
            ctx.blocks_nav
                .visible_page()
                .and_then(|p| p.tag())
                .as_deref(),
            Some("list")
        );
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(
            ctx.blocks_nav
                .visible_page()
                .and_then(|p| p.tag())
                .as_deref(),
            Some("list")
        );

        // 2. Opening editor for an existing block from Focus stays on Focus.
        crate::editor::open(&ctx, Some(&idle));
        assert_eq!(ctx.current_page(), "focus");
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");

        // 3. Unlock-and-reopen keeps Focus as the active page.
        crate::editor::open(&ctx, Some(&locked));
        assert_eq!(ctx.current_page(), "focus");
        assert!(ctx.blocks_nav.pop());
        crate::editor::open(&ctx, Some(&unlocked));
        assert_eq!(ctx.current_page(), "focus");
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");

        // 4. Opening editor from another sidebar page (e.g. Ctrl+N on stats) switches to Focus.
        ctx.go("stats");
        assert_eq!(ctx.current_page(), "stats");
        crate::editor::open(&ctx, None);
        assert_eq!(ctx.current_page(), "focus");
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");
    });
}

#[cfg(target_os = "linux")]
#[test]
fn editor_cold_cache_updates_rows_asynchronously_and_ignores_closed_editor() {
    run_on_gtk_thread(|| {
        let mut block = make_block("blk-apps", "Focus", false, false);
        block.config.apps = vec!["org.mozilla.firefox".into()];
        block.config.lists = vec!["social".into()];
        let (_app, _store, ctx) = build_test_ctx(vec![block.clone()]);

        let (tx, rx) = async_channel::bounded(1);
        crate::editor::open_with_pending_apps(&ctx, Some(&block), rx);

        // Before background discovery completes, the app row shows the raw rule name.
        let page = ctx.blocks_nav.visible_page().expect("editor page");
        let row = find_row_by_key(page.upcast_ref(), "org.mozilla.firefox")
            .and_then(|r| r.downcast::<adw::ActionRow>().ok())
            .expect("app action row");
        assert_eq!(row.title().as_str(), "org.mozilla.firefox");

        // Deliver the background scan snapshot and pump the GLib main context.
        let snapshot = vec![
            crate::platform::gio_apps::CachedApp {
                name: "Firefox".into(),
                icon: Some("application-x-executable".into()),
                rules: vec!["org.mozilla.firefox".into(), "firefox".into()],
                allow_path: None,
                detail: "org.mozilla.firefox, firefox".into(),
            },
            crate::platform::gio_apps::CachedApp {
                name: "Tokodon (Custom)".into(),
                icon: None,
                rules: vec!["org.kde.tokodon".into(), "tokodon".into()],
                allow_path: None,
                detail: "org.kde.tokodon, tokodon".into(),
            },
        ];
        tx.send_blocking(snapshot.clone()).unwrap();
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.iteration(false) {}

        // Open editor rows now show the resolved friendly name and filter list app name.
        let updated_row = find_row_by_key(page.upcast_ref(), "org.mozilla.firefox")
            .and_then(|r| r.downcast::<adw::ActionRow>().ok())
            .expect("updated app action row");
        assert_eq!(updated_row.title().as_str(), "Firefox");
        assert_eq!(
            updated_row.subtitle().as_deref(),
            Some("org.mozilla.firefox")
        );

        let mut list_has_custom_name = false;
        walk_widgets(page.upcast_ref(), &mut |w| {
            if let Some(action_row) = w.downcast_ref::<adw::ActionRow>()
                && action_row.title().as_str() == "Applications"
                && action_row
                    .subtitle()
                    .is_some_and(|s| s.contains("Tokodon (Custom)"))
            {
                list_has_custom_name = true;
            }
        });
        assert!(
            list_has_custom_name,
            "filter list Applications row should update with resolved installed app name"
        );

        assert!(ctx.blocks_nav.pop());

        // Closing the editor before the worker finishes causes no warnings or panics.
        let (tx2, rx2) = async_channel::bounded(1);
        crate::editor::open_with_pending_apps(&ctx, Some(&block), rx2);
        assert!(ctx.blocks_nav.pop());
        while main_ctx.iteration(false) {}
        tx2.send_blocking(snapshot).unwrap();
        while main_ctx.iteration(false) {}
    });
}

fn has_icon_named(root: &gtk::Widget, icon_name: &str) -> bool {
    let mut found = false;
    walk_widgets(root, &mut |w| {
        if !found
            && let Some(img) = w.downcast_ref::<gtk::Image>()
            && img.icon_name().as_deref() == Some(icon_name)
        {
            found = true;
        }
    });
    found
}

fn find_button_by_name(root: &gtk::Widget, name: &str) -> Option<gtk::Button> {
    let expected = format!("dw-ctrl:{name}");
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(btn) = w.downcast_ref::<gtk::Button>()
            && btn.widget_name() == expected
        {
            found = Some(btn.clone());
        }
    });
    found
}

#[test]
fn focus_page_renders_chevrons_quick_start_and_activates_running_rows() {
    run_on_gtk_thread(|| {
        let (_app, store, ctx) = build_test_ctx(vec![]);
        let focus_page =
            find_stack_page(ctx.window.upcast_ref(), "focus").expect("focus page in stack");

        // Empty state: Create Your First Block is visible, quick-start is hidden, no dropdown.
        let mut has_dropdown = false;
        walk_widgets(&focus_page, &mut |w| {
            if w.is::<gtk::DropDown>() {
                has_dropdown = true;
            }
        });
        assert!(!has_dropdown, "Focus hero must not render a DropDown");
        assert!(
            find_button_with_label(&focus_page, "Start…").is_none(),
            "Focus hero must not render duplicate Start… button"
        );
        let create_btn = find_button_with_label(&focus_page, "Create Your First Block")
            .expect("Create Your First Block button");
        assert!(create_btn.get_visible());
        let quick_start_btn = find_button_by_name(&focus_page, "quick-start")
            .expect("quick-start button exists in hero");
        assert!(!quick_start_btn.get_visible());

        // Idle state: quick-start button is visible and idle row has go-next chevron.
        let idle = make_block("blk-idle", "Social", false, false);
        store.set_status(Ok(make_status(2, vec![idle.clone()])), false);

        assert!(!create_btn.get_visible());
        assert!(quick_start_btn.get_visible());
        assert!(
            quick_start_btn
                .label()
                .is_some_and(|l| l.starts_with("Start Social · "))
        );
        let idle_row = find_row_by_key(&focus_page, "blk-idle").expect("idle row on focus");
        assert!(has_icon_named(idle_row.upcast_ref(), "go-next-symbolic"));
        assert!(find_button_with_label(idle_row.upcast_ref(), "Start").is_some());

        // Running state: quick-start is hidden, running row has go-next chevron and is activatable.
        let running = make_block("blk-run", "Deep Work", true, false);
        store.set_status(Ok(make_status(3, vec![running, idle])), false);

        assert!(!create_btn.get_visible());
        assert!(!quick_start_btn.get_visible());
        let running_row = find_row_by_key(&focus_page, "blk-run").expect("running row on focus");
        assert!(running_row.is_activatable());
        assert!(has_icon_named(running_row.upcast_ref(), "go-next-symbolic"));

        // Activating the running row pushes the editor on Focus without changing sidebar page.
        let running_list = running_row
            .parent()
            .and_then(|p| p.downcast::<gtk::ListBox>().ok())
            .expect("running row parent is ListBox");
        running_list.emit_by_name::<()>("row-activated", &[&running_row]);
        assert_eq!(ctx.current_page(), "focus");
        assert_ne!(
            ctx.blocks_nav
                .visible_page()
                .and_then(|p| p.tag())
                .as_deref(),
            Some("list")
        );
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");
    });
}

#[test]
fn focus_quick_start_opens_start_dialog_for_locked_block() {
    run_on_gtk_thread(|| {
        let locked_idle = make_block("blk-locked", "Deep Focus", false, true);
        let (_app, _store, ctx) = build_test_ctx(vec![locked_idle]);
        let focus_page =
            find_stack_page(ctx.window.upcast_ref(), "focus").expect("focus page in stack");

        let quick_start_btn = find_button_by_name(&focus_page, "quick-start")
            .expect("quick-start button exists in hero");
        assert!(quick_start_btn.get_visible());
        assert!(
            quick_start_btn
                .label()
                .is_some_and(|l| l.starts_with("Start Deep Focus · "))
        );

        quick_start_btn.emit_clicked();
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("quick-starting a locked block must open the Start confirmation dialog");
        assert_eq!(dialog.title(), "Start block");
        dialog.force_close();
    });
}

#[test]
fn editor_push_focuses_name_and_pop_restores_focus_list_focus_gtk() {
    if !crate::util::tests::has_display() {
        return;
    }
    run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        let pump = || {
            let ctx = gtk::glib::MainContext::default();
            while ctx.iteration(false) {}
        };

        let b1 = make_block("blk-1", "Work", false, false);
        let b2 = make_block("blk-2", "Social", false, false);
        let (_app, store, ctx) = build_test_ctx(vec![b1.clone(), b2.clone()]);
        ctx.window.present();
        pump();

        let focus_page =
            find_stack_page(ctx.window.upcast_ref(), "focus").expect("focus page in stack");
        let row2 = find_row_by_key(&focus_page, "blk-2").expect("blk-2 row");
        assert!(row2.grab_focus());
        pump();

        // 1. Pushing editor focuses the Name entry row.
        crate::editor::open(&ctx, Some(&b2));
        pump();
        let focused = RootExt::focus(&ctx.window).expect("editor should have focused widget");
        assert!(
            focused.is::<gtk::Text>(),
            "pushing block editor should focus the Name entry text delegate"
        );

        // 2. Popping editor returns focus to the matching block row (blk-2).
        assert!(ctx.blocks_nav.pop());
        pump();
        let row2 = find_row_by_key(&focus_page, "blk-2").expect("blk-2 row after pop");
        assert!(
            crate::util::has_focus_within(&row2),
            "popping editor should restore focus to the edited block row"
        );

        // 3. Deleting the edited block and popping focuses the nearest surviving row (blk-1).
        crate::editor::open(&ctx, Some(&b2));
        pump();
        store.set_status(Ok(make_status(2, vec![b1.clone()])), false);
        assert!(ctx.blocks_nav.pop());
        pump();
        let row1 = find_row_by_key(&focus_page, "blk-1").expect("blk-1 row");
        assert!(
            crate::util::has_focus_within(&row1),
            "deleting blk-2 and popping should focus surviving row blk-1"
        );

        // 4. Deleting the last block and popping focuses the empty-state Create Your First Block button.
        crate::editor::open(&ctx, Some(&b1));
        pump();
        store.set_status(Ok(make_status(3, vec![])), false);
        assert!(ctx.blocks_nav.pop());
        pump();
        let empty_btn = find_button_with_label(&focus_page, "Create Your First Block")
            .expect("Create Your First Block empty button");
        assert!(
            crate::util::has_focus_within(&empty_btn),
            "deleting last block and popping should focus empty-state Create Your First Block button"
        );

        ctx.window.destroy();
    });
}

#[test]
fn offline_presentation_tailors_copy_and_command_visibility() {
    let not_running = offline_presentation(Some(&ClientError::ServiceNotRunning));
    assert_eq!(not_running.command, Some(START_SERVICE));
    assert_eq!(not_running.icon, "dw-shield-symbolic");
    assert!(not_running.title.contains("isn't running"));

    let perm = offline_presentation(Some(&ClientError::PermissionDenied));
    assert_eq!(perm.command, Some(PERMISSION_CMD));
    assert_eq!(perm.icon, "changes-prevent-symbolic");
    assert!(perm.title.contains("denied"));
    assert!(perm.description.contains("permission"));

    let spoofed = offline_presentation(Some(&ClientError::SpoofedService));
    assert_eq!(spoofed.command, None);
    assert_eq!(spoofed.icon, "dialog-warning-symbolic");
    assert!(spoofed.title.contains("Security warning"));
    assert!(spoofed.description.contains("Restart the computer"));

    let proto = offline_presentation(Some(&ClientError::Protocol("bad <json> & eof".into())));
    assert_eq!(proto.command, None);
    assert_eq!(proto.icon, "dialog-error-symbolic");
    assert!(!proto.description.contains("bad"));
    assert!(!proto.description.contains("json"));
    assert!(!proto.description.contains("eof"));
    assert!(proto.description.contains("Restart or update"));

    let unavail = offline_presentation(Some(&ClientError::Unavailable(
        "Broken pipe (os error 32)".into(),
    )));
    assert_eq!(unavail.command, None);
    assert!(!unavail.description.contains("Broken pipe"));
    assert!(!unavail.description.contains("os error"));
    assert!(unavail.description.contains("currently unavailable"));

    let refused = offline_presentation(Some(&ClientError::Refused {
        message: "The service is busy & locked.".into(),
        code: None,
    }));
    assert_eq!(refused.command, None);
    assert_eq!(refused.description, "The service is busy &amp; locked.");

    let blank_refused = offline_presentation(Some(&ClientError::Refused {
        message: "   ".into(),
        code: None,
    }));
    assert!(blank_refused.description.contains("currently unavailable"));

    let states: std::collections::BTreeSet<&str> = [
        not_running.alert_state,
        perm.alert_state,
        spoofed.alert_state,
        proto.alert_state,
        unavail.alert_state,
    ]
    .into_iter()
    .collect();
    assert_eq!(states.len(), 5);
}

#[test]
fn offline_page_hides_command_row_when_no_command_and_shows_copy_controls() {
    run_on_gtk_thread(|| {
        let (_app, store, ctx) = build_test_ctx(vec![]);
        let offline =
            find_stack_page(ctx.window.upcast_ref(), "offline").expect("offline stack page");

        let copy_cmd =
            find_button_with_label(&offline, "Copy command").expect("Copy command button");
        let cmd_row = copy_cmd
            .parent()
            .expect("Copy command button is inside cmd_row");
        let copy_diag =
            find_button_with_label(&offline, "Copy diagnostics").expect("Copy diagnostics button");
        assert!(copy_diag.get_visible());

        // ServiceNotRunning shows command row with START_SERVICE.
        store.set_status(Err(ClientError::ServiceNotRunning), false);
        assert!(cmd_row.get_visible());
        assert!(copy_diag.get_visible());

        // PermissionDenied shows command row with PERMISSION_CMD.
        store.set_status(Err(ClientError::PermissionDenied), false);
        assert!(cmd_row.get_visible());

        // SpoofedService, Protocol, and Unavailable hide the entire command row.
        for err in [
            ClientError::SpoofedService,
            ClientError::Protocol("bad json".into()),
            ClientError::Unavailable("broken pipe".into()),
        ] {
            store.set_status(Err(err), false);
            assert!(
                !cmd_row.get_visible(),
                "command row must be hidden when presentation.command is None"
            );
            assert!(copy_diag.get_visible());
        }

        ctx.window.destroy();
    });
}

#[test]
fn version_mismatch_banner_handles_direction_equality_and_unparseable() {
    // Equal versions -> no banner.
    assert_eq!(version_mismatch_banner("0.4.0", "0.4.0"), None);
    // Empty service version -> no banner.
    assert_eq!(version_mismatch_banner("0.4.0", ""), None);

    // App older than service -> reopen app guidance with Quit button.
    let app_older = version_mismatch_banner("0.3.0", "0.10.0").expect("app older banner");
    assert!(app_older.show_quit_button);
    assert!(app_older.title.contains("Quit and reopen the app"));

    // Service older than app -> update/restart service guidance without Quit button.
    let svc_older = version_mismatch_banner("0.10.0", "0.3.0").expect("service older banner");
    assert!(!svc_older.show_quit_button);
    assert!(
        svc_older
            .title
            .contains("Update or restart the DeepWork service")
    );

    // Unparseable version -> neutral guidance without Quit button.
    let unknown = version_mismatch_banner("0.4.0", "dev-build").expect("unparseable banner");
    assert!(!unknown.show_quit_button);
    assert!(
        unknown
            .title
            .contains("Restart or update both the app and the service")
    );
}

fn windows_caps() -> Capabilities {
    Capabilities {
        os: "Windows".into(),
        websites: true,
        website_allowlist: true,
        website_allowlist_network: false,
        browser_policies: true,
        chromium_policies: true,
        firefox_policies: true,
        apps: true,
        app_allowlist: true,
        window_titles: true,
        encrypted_dns: false,
        https_filter: false,
        tunnels: false,
        freeze: false,
        restart_lock: true,
        hardcore: false,
        usage_limit_apps: true,
        usage_limit_websites: false,
        idle_detection: true,
        foreground_metering: true,
    }
}

fn macos_caps() -> Capabilities {
    Capabilities {
        os: "macOS".into(),
        websites: true,
        website_allowlist: false,
        website_allowlist_network: false,
        browser_policies: true,
        chromium_policies: false,
        firefox_policies: true,
        apps: false,
        app_allowlist: false,
        window_titles: false,
        encrypted_dns: false,
        https_filter: false,
        tunnels: false,
        freeze: false,
        restart_lock: true,
        hardcore: false,
        usage_limit_apps: false,
        usage_limit_websites: false,
        idle_detection: false,
        foreground_metering: false,
    }
}

fn status_with_hardcore(now: f64, until: f64) -> Status {
    Status {
        now,
        hardcore: HardcoreStatus {
            until,
            warnings: vec![],
        },
        ..Default::default()
    }
}

#[test]
fn windows_hides_freeze_keeps_settings_visible_and_falls_back_to_focus() {
    let s = status_with_hardcore(1000.0, 0.0);

    for caps in [windows_caps(), macos_caps()] {
        assert!(page_visible("focus", &caps, Some(&s)));
        assert!(!page_visible("blocks", &caps, Some(&s)));
        assert!(page_visible("stats", &caps, Some(&s)));
        assert!(!page_visible("freeze", &caps, Some(&s)));
        assert!(page_visible("settings", &caps, Some(&s)));

        assert_eq!(resolve_page("freeze", &caps, Some(&s)).name, "focus");
        assert_eq!(resolve_page("settings", &caps, Some(&s)).name, "settings");
        assert_eq!(resolve_page("blocks", &caps, Some(&s)).name, "focus");
        assert_eq!(resolve_page("unknown", &caps, Some(&s)).name, "focus");
    }
}

#[test]
fn settings_page_gates_sections_and_skips_firewall_announcements_on_windows_and_macos() {
    run_on_gtk_thread(|| {
        fn find_group(root: &gtk::Widget, title: &str) -> adw::PreferencesGroup {
            let mut found = None;
            walk_widgets(root, &mut |w| {
                if found.is_none()
                    && let Some(g) = w.downcast_ref::<adw::PreferencesGroup>()
                    && g.title() == title
                {
                    found = Some(g.clone());
                }
            });
            found.unwrap_or_else(|| panic!("PreferencesGroup '{title}' not found"))
        }

        for caps in [windows_caps(), macos_caps()] {
            let app = test_app();
            let store = Rc::new(Store::with_client(Client::new(
                "/nonexistent/deepwork-gui-test.sock",
            )));
            store.set_ui_visible(true);
            let mut status = make_status(1, vec![]);
            status.capabilities = caps.clone();
            status.net = NetStatus {
                firewall_available: false,
                error: Some("unexpected firewall error".into()),
                ..Default::default()
            };
            store.set_status(Ok(status), false);

            let ctx = build(&app, store.clone(), Rc::new(Cell::new(false)));
            ctx.go("settings");
            assert_eq!(ctx.current_page(), "settings");

            let settings_page = find_stack_page(ctx.window.upcast_ref(), "settings")
                .expect("settings stack page exists");
            assert!(find_group(&settings_page, "Notifications").get_visible());
            assert!(find_group(&settings_page, "Backup and transfer").get_visible());
            assert!(find_group(&settings_page, "Help").get_visible());
            assert!(!find_group(&settings_page, "Website blocking").get_visible());
            assert!(!find_group(&settings_page, "Hardcore mode").get_visible());
            assert!(
                !ctx.has_announcement_state("firewall"),
                "firewall announcements must not fire when Website blocking is hidden on {}",
                caps.os
            );

            // Switching to Linux reveals Website blocking and enables firewall announcements.
            let mut linux_status = make_status(2, vec![]);
            linux_status.capabilities = Capabilities::all("Linux");
            store.set_status(Ok(linux_status), false);
            assert!(find_group(&settings_page, "Website blocking").get_visible());
            assert!(ctx.has_announcement_state("firewall"));

            ctx.window.destroy();
        }
    });
}

#[test]
fn settings_visible_when_any_interactive_or_active_section_exists() {
    let s_idle = status_with_hardcore(1000.0, 0.0);

    // Windows with encrypted_dns enabled.
    let mut caps = windows_caps();
    caps.encrypted_dns = true;
    assert!(page_visible("settings", &caps, Some(&s_idle)));
    assert_eq!(
        resolve_page("settings", &caps, Some(&s_idle)).name,
        "settings"
    );

    // Windows with https_filter enabled.
    let mut caps = windows_caps();
    caps.https_filter = true;
    assert!(page_visible("settings", &caps, Some(&s_idle)));
    assert_eq!(
        resolve_page("settings", &caps, Some(&s_idle)).name,
        "settings"
    );

    // Windows with active hardcore mode.
    let caps = windows_caps();
    let s_hc = status_with_hardcore(1000.0, 2000.0);
    assert!(page_visible("settings", &caps, Some(&s_hc)));
    assert_eq!(
        resolve_page("settings", &caps, Some(&s_hc)).name,
        "settings"
    );

    // Linux even without encrypted_dns / https_filter (e.g. missing nftables).
    let linux_no_nft = Capabilities {
        os: "Linux".into(),
        freeze: true,
        ..Default::default()
    };
    assert!(page_visible("settings", &linux_no_nft, Some(&s_idle)));
    assert!(page_visible("freeze", &linux_no_nft, Some(&s_idle)));
}

#[test]
fn linux_and_legacy_daemons_keep_freeze_and_settings_visible() {
    let s = status_with_hardcore(1000.0, 0.0);
    for caps in [Capabilities::all("Linux"), Capabilities::all("")] {
        assert!(page_visible("freeze", &caps, Some(&s)));
        assert!(page_visible("settings", &caps, Some(&s)));
        assert_eq!(resolve_page("freeze", &caps, Some(&s)).name, "freeze");
        assert_eq!(resolve_page("settings", &caps, Some(&s)).name, "settings");
    }
}

#[test]
fn platform_limits_are_non_empty() {
    assert!(!pages::settings::LIMITS.is_empty());
}

#[test]
fn needs_hardcore_confirm_only_when_newly_selected() {
    assert!(crate::editor::needs_hardcore_confirm(
        LockKind::Hardcore,
        LockKind::None
    ));
    assert!(crate::editor::needs_hardcore_confirm(
        LockKind::Hardcore,
        LockKind::Strict
    ));
    assert!(!crate::editor::needs_hardcore_confirm(
        LockKind::Hardcore,
        LockKind::Hardcore
    ));
    assert!(!crate::editor::needs_hardcore_confirm(
        LockKind::Strict,
        LockKind::None
    ));
}

#[test]
fn format_import_summary_includes_counts_and_save_reminder() {
    assert_eq!(
        crate::editor::format_import_summary(1, 0, 0),
        "Imported 1 website. Save to apply."
    );
    assert_eq!(
        crate::editor::format_import_summary(12, 3, 2),
        format!(
            "Imported 12 websites, 3 over the limit of {}, skipped 2 lines. Save to apply.",
            deepwork_core::model::MAX_WEBSITES
        )
    );
}

#[test]
fn editor_schedule_labels_and_inline_validation_error() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        crate::editor::open(&ctx, None);
        let page = ctx.blocks_nav.visible_page().expect("editor page");

        let mut range_builder = None;
        walk_widgets(page.upcast_ref(), &mut |w| {
            if range_builder.is_none() && w.has_css_class("schedule-range-builder") {
                range_builder = Some(w.clone());
            }
        });
        let range_builder = range_builder.expect("schedule-range-builder box");

        // Visible labels match "Start time" and "End time" (no "From" / "to").
        let mut labels = Vec::new();
        let mut day_buttons = Vec::new();
        let mut spins = Vec::new();
        let mut day_box = None;
        let mut form_error_box = None;
        let mut overnight_hint = None;
        walk_widgets(&range_builder, &mut |w| {
            if let Some(lbl) = w.downcast_ref::<gtk::Label>() {
                let text = lbl.label().to_string();
                if text == "Overnight: continues into the next day" {
                    overnight_hint = Some(lbl.clone());
                }
                labels.push(text);
            }
            if let Some(btn) = w.downcast_ref::<gtk::ToggleButton>()
                && btn.has_css_class("schedule-day-btn")
            {
                day_buttons.push(btn.clone());
            }
            if let Some(spin) = w.downcast_ref::<gtk::SpinButton>() {
                spins.push(spin.clone());
            }
            if day_box.is_none() && w.is::<adw::WrapBox>() {
                day_box = Some(w.clone());
            }
            if form_error_box.is_none() && w.has_css_class("form-error") {
                form_error_box = Some(w.clone());
            }
        });
        assert!(labels.iter().any(|l| l == "Start time"));
        assert!(labels.iter().any(|l| l == "End time"));
        assert!(!labels.iter().any(|l| l == "From" || l == "to"));
        assert_eq!(day_buttons.len(), 7);
        assert_eq!(spins.len(), 2);

        let day_box = day_box.expect("day_box WrapBox");
        let err_box = form_error_box.expect("inline schedule FormError");
        let overnight_hint = overnight_hint.expect("overnight schedule hint label");
        let err_label = err_box
            .first_child()
            .and_then(|c| c.next_sibling())
            .and_then(|c| c.downcast::<gtk::Label>().ok())
            .expect("error label");
        let add_range_btn =
            find_button_with_label(&range_builder, "Add range").expect("Add range button");

        assert!(!err_box.get_visible());
        assert!(!overnight_hint.get_visible());

        // Unselect all days and click Add range -> persistent inline error on day_box.
        for btn in &day_buttons {
            btn.set_active(false);
        }
        add_range_btn.emit_clicked();
        assert!(err_box.get_visible());
        assert_eq!(err_label.label(), "Select at least one day");
        assert!(day_box.has_css_class("error"));

        // Toggling a day clears the error.
        day_buttons[0].set_active(true);
        assert!(!err_box.get_visible());
        assert!(!day_box.has_css_class("error"));

        let start_spin = &spins[0];
        let end_spin = &spins[1];
        assert_eq!(start_spin.text(), "09:00");
        assert_eq!(end_spin.text(), "17:00");

        // Invalid start text ("24:00") -> inline error on start_spin.
        start_spin.set_text("24:00");
        add_range_btn.emit_clicked();
        assert!(err_box.get_visible());
        assert_eq!(err_label.label(), "Start time must be before 24:00");
        assert!(start_spin.has_css_class("error"));

        // Editing start time clears the error.
        start_spin.set_text("17:00");
        assert!(!err_box.get_visible());
        assert!(!start_spin.has_css_class("error"));

        // Equal start and end times (17:00 == 17:00) -> inline error on end_spin.
        add_range_btn.emit_clicked();
        assert!(err_box.get_visible());
        assert_eq!(err_label.label(), "Start and end times must be different");
        assert!(end_spin.has_css_class("error"));

        // Changing end spin clears the error.
        end_spin.set_value(1080.0); // 18:00
        assert!(!err_box.get_visible());
        assert!(!end_spin.has_css_class("error"));

        // Invalid end text -> inline error on end_spin.
        end_spin.set_text("bad");
        add_range_btn.emit_clicked();
        assert!(err_box.get_visible());
        assert!(end_spin.has_css_class("error"));

        // Typing a minute-precision end time clears the error and adds the range.
        end_spin.set_text("17:45");
        assert!(!err_box.get_visible());
        assert!(!end_spin.has_css_class("error"));
        add_range_btn.emit_clicked();
        assert!(!err_box.get_visible());
        assert!(!end_spin.has_css_class("error"));

        // Overnight range (17:00 -> 09:00) shows the overnight hint and succeeds.
        end_spin.set_value(540.0); // 09:00
        assert!(overnight_hint.get_visible());
        add_range_btn.emit_clicked();
        assert!(!err_box.get_visible());
        assert!(!end_spin.has_css_class("error"));

        end_spin.set_value(1080.0); // 18:00
        assert!(!overnight_hint.get_visible());
    });
}

#[test]
fn editor_schedule_spinbutton_a11y_and_pause_label() {
    run_on_gtk_thread(|| {
        let mut block = make_block("blk-sched", "Focus Block", false, false);
        block.config.schedule_enabled = true;
        block.config.schedule = vec![[540, 1020]];
        let (_app, store, ctx) = build_test_ctx(vec![block.clone()]);
        crate::editor::open(&ctx, Some(&block));
        let page = ctx.blocks_nav.visible_page().expect("editor page");

        let mut range_builder = None;
        walk_widgets(page.upcast_ref(), &mut |w| {
            if range_builder.is_none() && w.has_css_class("schedule-range-builder") {
                range_builder = Some(w.clone());
            }
        });
        let range_builder = range_builder.expect("schedule-range-builder box");
        let pause_btn =
            find_button_with_label(page.upcast_ref(), "Pause schedule").expect("pause button");

        // Unpaused state: visible "Pause schedule" and accessible "Pause schedule for Focus Block".
        assert_eq!(pause_btn.label().as_deref(), Some("Pause schedule"));
        crate::util::tests::assert_accessible_label(&pause_btn, "Pause schedule for Focus Block");

        // Transition block to paused -> visible "Change…" and accessible "Change pause for Focus Block".
        let mut paused_block = block.clone();
        paused_block.schedule_paused_until = deepwork_core::now() + 3600.0;
        store.set_status(Ok(make_status(2, vec![paused_block])), false);
        assert_eq!(pause_btn.label().as_deref(), Some("Change…"));
        crate::util::tests::assert_accessible_label(&pause_btn, "Change pause for Focus Block");

        // Transition back to unpaused -> accessible label syncs back.
        store.set_status(Ok(make_status(3, vec![block])), false);
        assert_eq!(pause_btn.label().as_deref(), Some("Pause schedule"));
        crate::util::tests::assert_accessible_label(&pause_btn, "Pause schedule for Focus Block");

        // Verify SpinButton ValueText, DescribedBy format hint, and focus-out invalid text handling.
        let mut spins = Vec::new();
        let mut format_hint = None;
        let mut form_error_box = None;
        walk_widgets(&range_builder, &mut |w| {
            if let Some(spin) = w.downcast_ref::<gtk::SpinButton>() {
                spins.push(spin.clone());
            }
            if let Some(lbl) = w.downcast_ref::<gtk::Label>()
                && lbl.label().contains("24-hour times")
            {
                format_hint = Some(lbl.clone());
            }
            if form_error_box.is_none() && w.has_css_class("form-error") {
                form_error_box = Some(w.clone());
            }
        });
        assert_eq!(spins.len(), 2);
        let start_spin = &spins[0];
        let end_spin = &spins[1];
        let format_hint = format_hint.expect("visible 24-hour time hint label");
        assert!(format_hint.get_visible());

        crate::util::tests::assert_accessible_value_text(start_spin, "09:00");
        crate::util::tests::assert_accessible_value_text(end_spin, "17:00");
        for spin in [start_spin, end_spin] {
            let accessible = spin
                .upcast_ref::<gtk::Widget>()
                .upcast_ref::<gtk::Accessible>();
            assert!(gtk::test_accessible_has_relation(
                accessible,
                gtk::AccessibleRelation::DescribedBy
            ));
        }

        let err_box = form_error_box.expect("inline schedule FormError");
        let add_range_btn =
            find_button_with_label(&range_builder, "Add range").expect("Add range button");

        // Invalid text + focus-out update() + Add range -> preserves text and reports error.
        start_spin.set_text("9am");
        start_spin.update();
        assert_eq!(start_spin.text().as_str(), "9am");
        add_range_btn.emit_clicked();
        assert!(err_box.get_visible());
        assert!(start_spin.has_css_class("error"));
        assert_eq!(start_spin.text().as_str(), "9am");
        let start_a11y = start_spin
            .upcast_ref::<gtk::Widget>()
            .upcast_ref::<gtk::Accessible>();
        assert!(gtk::test_accessible_has_state(
            start_a11y,
            gtk::AccessibleState::Invalid
        ));
        assert!(gtk::test_accessible_has_relation(
            start_a11y,
            gtk::AccessibleRelation::ErrorMessage
        ));
    });
}

#[test]
fn editor_password_error_order_and_hardcore_save_confirmation() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        crate::editor::open(&ctx, None);
        let page = ctx.blocks_nav.visible_page().expect("editor page");

        // Locate lock_group (PreferencesGroup with title "Lock").
        let mut lock_group = None;
        walk_widgets(page.upcast_ref(), &mut |w| {
            if lock_group.is_none()
                && let Some(g) = w.downcast_ref::<adw::PreferencesGroup>()
                && g.title() == "Lock"
            {
                lock_group = Some(g.clone());
            }
        });
        let lock_group = lock_group.expect("Lock preferences group");

        // Locate the internal GtkListBox of lock_group and verify direct row order:
        // PasswordEntryRow -> form-error-row -> "Protect settings until".
        let mut listbox = None;
        walk_widgets(lock_group.upcast_ref(), &mut |w| {
            if listbox.is_none()
                && let Some(lb) = w.downcast_ref::<gtk::ListBox>()
            {
                listbox = Some(lb.clone());
            }
        });
        let listbox = listbox.expect("Lock preferences group ListBox");

        let mut order: Vec<&'static str> = Vec::new();
        let mut lock_row = None;
        let mut hardcore_row = None;
        let mut i = 0;
        while let Some(row) = listbox.row_at_index(i) {
            if row.is::<adw::PasswordEntryRow>() {
                order.push("password");
            } else if row.has_css_class("form-error-row") {
                order.push("password_error");
            } else if let Some(combo) = row.downcast_ref::<adw::ComboRow>()
                && combo.title() == "Lock type"
            {
                lock_row = Some(combo.clone());
            } else if let Some(action_row) = row.downcast_ref::<adw::ActionRow>() {
                if action_row.title() == "Protect settings until" {
                    order.push("protect_row");
                } else if action_row.title() == "Hardcore mode" {
                    hardcore_row = Some(action_row.clone());
                }
            }
            i += 1;
        }
        assert_eq!(
            order,
            vec!["password", "password_error", "protect_row"],
            "password_error must appear immediately after password and before protect_row"
        );

        let lock_row = lock_row.expect("Lock type ComboRow");
        let hardcore_row = hardcore_row.expect("Hardcore mode ActionRow");
        let hardcore_idx = LockKind::ALL
            .iter()
            .position(|k| *k == LockKind::Hardcore)
            .expect("Hardcore in LockKind::ALL") as u32;

        // Selecting Hardcore reveals inline hardcore_row without opening a modal dialog.
        assert!(!hardcore_row.get_visible());
        lock_row.set_selected(hardcore_idx);
        assert!(hardcore_row.get_visible());
        assert!(
            ctx.window.visible_dialog().is_none(),
            "selecting Hardcore in lock_row must not open a modal dialog"
        );

        // Clicking Create with Hardcore newly selected opens the Hardcore confirmation dialog.
        let create_btn =
            find_button_with_label(page.upcast_ref(), "Create").expect("Create button");
        create_btn.emit_clicked();
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("Create with Hardcore should open confirm_hardcore dialog");
        let alert = dialog
            .downcast::<adw::AlertDialog>()
            .expect("confirm_hardcore should be an AlertDialog");
        assert_eq!(alert.heading().as_deref(), Some("Use hardcore mode?"));
        alert.force_close();
    });
}

#[test]
fn unlock_random_challenge_is_selectable() {
    run_on_gtk_thread(|| {
        let locked = make_block("blk-rand", "Deep Focus", true, true);
        let (_app, _store, ctx) = build_test_ctx(vec![locked.clone()]);
        crate::dialogs::unlock(&ctx, &locked);
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("unlock_random should present a dialog");
        let mut shown = None;
        walk_widgets(dialog.upcast_ref(), &mut |w| {
            if shown.is_none()
                && let Some(lbl) = w.downcast_ref::<gtk::Label>()
                && lbl.has_css_class("challenge")
            {
                shown = Some(lbl.clone());
            }
        });
        let shown = shown.expect("challenge label in unlock_random dialog");
        assert!(
            shown.is_selectable(),
            "unlock_random challenge label must be selectable for caret navigation"
        );
        dialog.force_close();
    });
}

#[test]
fn debug_shot_retries_until_dimensions_node_and_renderer_are_ready() {
    use std::time::Duration;

    let before_deadline = Duration::from_millis(2500);

    // 0x0 allocation retries before deadline.
    let zero_size = DebugShotProbe {
        width: 0,
        height: 0,
        has_node: false,
        has_renderer: true,
    };
    assert_eq!(
        decide_debug_shot(zero_size, before_deadline, DEBUG_SHOT_DEADLINE),
        DebugShotAction::Retry
    );

    // Non-positive single dimension retries before deadline.
    let zero_height = DebugShotProbe {
        width: 1000,
        height: 0,
        has_node: true,
        has_renderer: true,
    };
    assert_eq!(
        decide_debug_shot(zero_height, before_deadline, DEBUG_SHOT_DEADLINE),
        DebugShotAction::Retry
    );

    // Allocated window without a render node retries before deadline.
    let missing_node = DebugShotProbe {
        width: 1000,
        height: 760,
        has_node: false,
        has_renderer: true,
    };
    assert_eq!(
        decide_debug_shot(missing_node, before_deadline, DEBUG_SHOT_DEADLINE),
        DebugShotAction::Retry
    );

    // Allocated window without a renderer retries before deadline.
    let missing_renderer = DebugShotProbe {
        width: 1000,
        height: 760,
        has_node: true,
        has_renderer: false,
    };
    assert_eq!(
        decide_debug_shot(missing_renderer, before_deadline, DEBUG_SHOT_DEADLINE),
        DebugShotAction::Retry
    );
}

#[test]
fn debug_shot_captures_when_ready_and_times_out_at_deadline() {
    use std::time::Duration;

    let ready = DebugShotProbe {
        width: 1000,
        height: 760,
        has_node: true,
        has_renderer: true,
    };
    assert_eq!(
        decide_debug_shot(ready, Duration::from_millis(2500), DEBUG_SHOT_DEADLINE),
        DebugShotAction::Capture
    );
    // If the frame becomes ready right at the deadline, still capture it.
    assert_eq!(
        decide_debug_shot(ready, DEBUG_SHOT_DEADLINE, DEBUG_SHOT_DEADLINE),
        DebugShotAction::Capture
    );

    let unready = DebugShotProbe {
        width: 0,
        height: 0,
        has_node: false,
        has_renderer: true,
    };
    assert_eq!(
        decide_debug_shot(unready, DEBUG_SHOT_DEADLINE, DEBUG_SHOT_DEADLINE),
        DebugShotAction::Timeout
    );
    assert_eq!(
        decide_debug_shot(
            unready,
            DEBUG_SHOT_DEADLINE + Duration::from_millis(250),
            DEBUG_SHOT_DEADLINE,
        ),
        DebugShotAction::Timeout
    );
}

#[test]
fn debug_shot_plan_parses_batch_pages_and_preserves_single_page_mode() {
    use std::path::PathBuf;

    assert_eq!(
        parse_debug_pages(" focus , blocks, , settings "),
        vec!["focus", "blocks", "settings"]
    );
    assert!(parse_debug_pages(" , , ").is_empty());

    // Missing or blank DEEPWORK_DEBUG_SHOT produces an empty plan.
    assert!(resolve_debug_shot_plan(Some("focus,settings"), None).is_empty());
    assert!(resolve_debug_shot_plan(Some("focus,settings"), Some("   ")).is_empty());

    // Batch mode maps each page to <dir>/<page>.png.
    let batch = resolve_debug_shot_plan(Some("focus, blocks, settings"), Some("/tmp/shots"));
    assert_eq!(
        batch,
        vec![
            DebugShotTarget {
                page: Some("focus".into()),
                path: PathBuf::from("/tmp/shots").join("focus.png"),
            },
            DebugShotTarget {
                page: Some("blocks".into()),
                path: PathBuf::from("/tmp/shots").join("blocks.png"),
            },
            DebugShotTarget {
                page: Some("settings".into()),
                path: PathBuf::from("/tmp/shots").join("settings.png"),
            },
        ]
    );

    // Unset or empty DEEPWORK_DEBUG_PAGES falls back to single-page file output.
    let single = resolve_debug_shot_plan(None, Some("/tmp/focus.png"));
    assert_eq!(
        single,
        vec![DebugShotTarget {
            page: None,
            path: PathBuf::from("/tmp/focus.png"),
        }]
    );
    let empty_pages = resolve_debug_shot_plan(Some(" , "), Some("/tmp/focus.png"));
    assert_eq!(empty_pages, single);
}

fn find_search_entry(root: &gtk::Widget, control_name: &str) -> Option<gtk::SearchEntry> {
    let target = format!("dw-ctrl:{control_name}");
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && w.widget_name().as_str() == target
            && let Some(entry) = w.downcast_ref::<gtk::SearchEntry>()
        {
            found = Some(entry.clone());
        }
    });
    found
}

fn find_remove_button(row: &gtk::ListBoxRow) -> Option<gtk::Button> {
    let mut found = None;
    walk_widgets(row.upcast_ref(), &mut |w| {
        if found.is_none()
            && w.widget_name().as_str() == "dw-ctrl:remove"
            && let Some(btn) = w.downcast_ref::<gtk::Button>()
        {
            found = Some(btn.clone());
        }
    });
    found
}

fn find_preferences_group_by_prefix(
    root: &gtk::Widget,
    prefix: &str,
) -> Option<adw::PreferencesGroup> {
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(group) = w.downcast_ref::<adw::PreferencesGroup>()
            && group.title().as_str().starts_with(prefix)
        {
            found = Some(group.clone());
        }
    });
    found
}

fn list_row_keys_in_group(group: &adw::PreferencesGroup) -> Vec<String> {
    let mut keys = Vec::new();
    walk_widgets(group.upcast_ref(), &mut |w| {
        if let Some(row) = w.downcast_ref::<gtk::ListBoxRow>()
            && let Some(key) = row_key(row)
        {
            keys.push(key);
        }
    });
    keys
}

fn set_search_query(entry: &gtk::SearchEntry, query: &str) {
    entry.set_text(query);
    entry.emit_by_name::<()>("search-changed", &[]);
}

#[test]
fn website_list_search_pagination_empty_state_and_clean_dirty_guard() {
    run_on_gtk_thread(|| {
        let mut block = make_block("blk-sites", "Large Block", false, false);
        block.config.websites = (0..250)
            .map(|i| {
                if i == 10 {
                    "target-old.example.org".to_string()
                } else {
                    format!("site-{i:03}.example.com")
                }
            })
            .collect();
        let (_app, _store, ctx) = build_test_ctx(vec![block.clone()]);

        crate::editor::open(&ctx, Some(&block));
        let page = ctx.blocks_nav.visible_page().expect("editor page");
        let sites_group =
            find_preferences_group_by_prefix(page.upcast_ref(), "Websites").expect("sites group");
        let search = find_search_entry(page.upcast_ref(), "sites-search").expect("sites search");

        assert!(search.property::<bool>("visible"));
        assert!(search.is_sensitive());
        assert_eq!(sites_group.title().as_str(), "Websites (250)");

        // Initial page renders 100 websites + Show more + Remove All Websites.
        let initial_keys = list_row_keys_in_group(&sites_group);
        assert_eq!(initial_keys.len(), 102);
        assert!(initial_keys.contains(&"site-249.example.com".to_string()));
        assert!(!initial_keys.contains(&"target-old.example.org".to_string()));
        assert_eq!(initial_keys[100], "__more__");
        assert_eq!(initial_keys[101], "__clear__");

        let more_row = find_row_by_key(sites_group.upcast_ref(), "__more__")
            .and_then(|r| r.downcast::<adw::ButtonRow>().ok())
            .expect("interactive Show more ButtonRow");
        assert_eq!(more_row.title().as_str(), "Show 100 more (150 remaining)");

        // Activating Show more reveals the next 100 entries.
        more_row.emit_by_name::<()>("activated", &[]);
        let page2_keys = list_row_keys_in_group(&sites_group);
        assert_eq!(page2_keys.len(), 202);
        let more_row2 = find_row_by_key(sites_group.upcast_ref(), "__more__")
            .and_then(|r| r.downcast::<adw::ButtonRow>().ok())
            .expect("second Show more ButtonRow");
        assert_eq!(more_row2.title().as_str(), "Show 50 more (50 remaining)");

        // Activating Show more again reveals all remaining entries and hides Show more.
        more_row2.emit_by_name::<()>("activated", &[]);
        let page3_keys = list_row_keys_in_group(&sites_group);
        assert_eq!(page3_keys.len(), 251);
        assert!(find_row_by_key(sites_group.upcast_ref(), "__more__").is_none());
        assert!(page3_keys.contains(&"target-old.example.org".to_string()));

        // Typing into search does NOT mark the editor dirty.
        set_search_query(&search, "TARGET-OLD");
        assert!(
            !ctx.has_unsaved_editor_changes(),
            "typing in website search must not mark editor dirty"
        );
        assert_eq!(sites_group.title().as_str(), "Websites (1 of 250)");
        let filtered_keys = list_row_keys_in_group(&sites_group);
        assert_eq!(filtered_keys, vec!["target-old.example.org", "__clear__"]);

        // Searching for a non-existent domain shows the empty-state row.
        set_search_query(&search, "does-not-exist");
        assert_eq!(sites_group.title().as_str(), "Websites (0 of 250)");
        assert!(find_row_by_key(sites_group.upcast_ref(), "__empty__").is_some());
        assert!(!ctx.has_unsaved_editor_changes());

        // Search back to target-old and remove only that domain; active filter stays intact.
        set_search_query(&search, "target-old");
        let target_row =
            find_row_by_key(sites_group.upcast_ref(), "target-old.example.org").expect("row");
        let rm = find_remove_button(&target_row).expect("remove button");
        assert!(rm.is_sensitive());
        rm.emit_clicked();

        assert_eq!(search.text().as_str(), "target-old");
        assert_eq!(sites_group.title().as_str(), "Websites (0 of 249)");
        assert!(find_row_by_key(sites_group.upcast_ref(), "__empty__").is_some());
        assert!(ctx.has_unsaved_editor_changes());

        // Clearing search resets pagination back to 100 rows.
        set_search_query(&search, "");
        assert_eq!(sites_group.title().as_str(), "Websites (249)");
        let reset_keys = list_row_keys_in_group(&sites_group);
        assert_eq!(reset_keys.len(), 102);

        assert!(ctx.blocks_nav.pop());
    });
}

#[test]
fn locked_block_mode_search_enforces_tighten_only_for_sites_and_exceptions() {
    run_on_gtk_thread(|| {
        let mut block = make_block("blk-locked-block", "Strict Block", true, true);
        block.settings_locked = true;
        block.config.websites = (0..130)
            .map(|i| {
                if i == 5 {
                    "original-old.example.com".to_string()
                } else {
                    format!("blocked-{i:03}.example.com")
                }
            })
            .collect();
        block.config.website_exceptions = (0..130)
            .map(|i| {
                if i == 3 {
                    "old-exception.example.org".to_string()
                } else {
                    format!("exc-{i:03}.example.org")
                }
            })
            .collect();
        let (_app, _store, ctx) = build_test_ctx(vec![block.clone()]);

        crate::editor::open(&ctx, Some(&block));
        let page = ctx.blocks_nav.visible_page().expect("editor page");
        let sites_group =
            find_preferences_group_by_prefix(page.upcast_ref(), "Websites").expect("sites group");
        let exc_group = find_preferences_group_by_prefix(page.upcast_ref(), "Website exceptions")
            .expect("exceptions group");
        let sites_search =
            find_search_entry(page.upcast_ref(), "sites-search").expect("sites search");
        let exc_search =
            find_search_entry(page.upcast_ref(), "exceptions-search").expect("exceptions search");

        assert!(sites_search.is_sensitive());
        assert!(exc_search.is_sensitive());

        // Original blocked website beyond row 100 is searchable, but Remove is disabled.
        set_search_query(&sites_search, "original-old");
        let orig_row = find_row_by_key(sites_group.upcast_ref(), "original-old.example.com")
            .expect("original old site");
        let orig_rm = find_remove_button(&orig_row).expect("remove button");
        assert!(
            !orig_rm.is_sensitive(),
            "locked blocked website must keep Remove disabled"
        );

        // Add a new unsaved website while locked; searching finds it with Remove enabled.
        let mut add_site_row = None;
        walk_widgets(sites_group.upcast_ref(), &mut |w| {
            if add_site_row.is_none()
                && let Some(entry) = w.downcast_ref::<adw::EntryRow>()
            {
                add_site_row = Some(entry.clone());
            }
        });
        let add_site = add_site_row.expect("add_site EntryRow");
        add_site.set_text("unsaved-new.example.net");
        add_site.emit_by_name::<()>("apply", &[]);

        set_search_query(&sites_search, "unsaved-new");
        let new_row = find_row_by_key(sites_group.upcast_ref(), "unsaved-new.example.net")
            .expect("newly added site");
        let new_rm = find_remove_button(&new_row).expect("remove button");
        assert!(
            new_rm.is_sensitive(),
            "unsaved website added while locked must be removable"
        );
        new_rm.emit_clicked();
        assert_eq!(sites_group.title().as_str(), "Websites (0 of 130)");

        // Older website exception beyond row 100 is searchable and removable while locked.
        set_search_query(&exc_search, "old-exception");
        assert_eq!(exc_group.title().as_str(), "Website exceptions (1 of 130)");
        let exc_row = find_row_by_key(exc_group.upcast_ref(), "old-exception.example.org")
            .expect("old exception row");
        let exc_rm = find_remove_button(&exc_row).expect("exception remove button");
        assert!(
            exc_rm.is_sensitive(),
            "website exceptions must stay removable while locked"
        );
        exc_rm.emit_clicked();
        assert_eq!(exc_group.title().as_str(), "Website exceptions (0 of 129)");
        assert!(find_row_by_key(exc_group.upcast_ref(), "__empty__").is_some());

        // Pagination on exceptions works too.
        set_search_query(&exc_search, "");
        assert_eq!(exc_group.title().as_str(), "Website exceptions (129)");
        let exc_more = find_row_by_key(exc_group.upcast_ref(), "__more__")
            .and_then(|r| r.downcast::<adw::ButtonRow>().ok())
            .expect("exceptions Show more row");
        assert_eq!(exc_more.title().as_str(), "Show 29 more (29 remaining)");
        exc_more.emit_by_name::<()>("activated", &[]);
        assert!(find_row_by_key(exc_group.upcast_ref(), "__more__").is_none());

        assert!(ctx.blocks_nav.pop());
    });
}

#[test]
fn locked_allow_mode_search_removes_older_allowed_website() {
    run_on_gtk_thread(|| {
        let mut block = make_block("blk-locked-allow", "Allow Only", true, true);
        block.settings_locked = true;
        block.config.website_mode = deepwork_core::model::WebsiteMode::Allow;
        block.config.websites = (0..125)
            .map(|i| {
                if i == 2 {
                    "docs.rs".to_string()
                } else {
                    format!("allowed-{i:03}.example.com")
                }
            })
            .collect();
        let (_app, _store, ctx) = build_test_ctx(vec![block.clone()]);

        crate::editor::open(&ctx, Some(&block));
        let page = ctx.blocks_nav.visible_page().expect("editor page");
        let sites_group = find_preferences_group_by_prefix(page.upcast_ref(), "Allowed websites")
            .expect("allowed websites group");
        let search = find_search_entry(page.upcast_ref(), "sites-search").expect("sites search");

        assert!(search.is_sensitive());
        set_search_query(&search, "docs.rs");
        assert_eq!(sites_group.title().as_str(), "Allowed websites (1 of 125)");

        let docs_row = find_row_by_key(sites_group.upcast_ref(), "docs.rs").expect("docs.rs row");
        let rm = find_remove_button(&docs_row).expect("remove button");
        assert!(
            rm.is_sensitive(),
            "allowed websites must be removable in locked Allow mode"
        );
        rm.emit_clicked();
        assert_eq!(sites_group.title().as_str(), "Allowed websites (0 of 124)");
        assert!(find_row_by_key(sites_group.upcast_ref(), "__empty__").is_some());

        assert!(ctx.blocks_nav.pop());
    });
}

#[test]
fn editor_duplicates_locked_block_into_unlocked_draft() {
    run_on_gtk_thread(|| {
        let mut locked = make_block("blk-locked", "Work", true, true);
        locked.settings_locked = true;
        locked.protected = true;
        locked.config.protect_until = deepwork_core::now() + 86_400.0;

        let (_app, _store, ctx) = build_test_ctx(vec![locked.clone()]);

        // Inside the locked block's editor, Duplicate Block is sensitive while Delete Block is not.
        crate::editor::open(&ctx, Some(&locked));
        let edit_page = ctx.blocks_nav.visible_page().expect("edit page pushed");
        let mut dup_row: Option<adw::ButtonRow> = None;
        let mut del_row: Option<adw::ButtonRow> = None;
        walk_widgets(edit_page.upcast_ref(), &mut |w| {
            if let Some(btn_row) = w.downcast_ref::<adw::ButtonRow>() {
                if btn_row.title() == "Duplicate Block" {
                    dup_row = Some(btn_row.clone());
                } else if btn_row.title() == "Delete Block" {
                    del_row = Some(btn_row.clone());
                }
            }
        });
        let dup_row = dup_row.expect("Duplicate Block button row exists");
        let del_row = del_row.expect("Delete Block button row exists");
        assert!(dup_row.is_sensitive());
        assert!(!del_row.is_sensitive());

        // Activating Duplicate Block replaces the locked editor with an unlocked new-block draft.
        dup_row.activate();
        let dup_page = ctx
            .blocks_nav
            .visible_page()
            .expect("duplicate editor page replaced edit page");
        assert_eq!(dup_page.title(), "New block");
        assert!(find_button_with_label(dup_page.upcast_ref(), "Create").is_some());
        let mut name_text = None;
        let mut banner_revealed = None;
        walk_widgets(dup_page.upcast_ref(), &mut |w| {
            if name_text.is_none()
                && let Some(entry) = w.downcast_ref::<adw::EntryRow>()
                && entry.title() == "Name"
            {
                name_text = Some(entry.text().to_string());
            }
            if banner_revealed.is_none()
                && let Some(banner) = w.downcast_ref::<gtk::Revealer>()
                && banner.has_css_class("locked-banner")
            {
                banner_revealed = Some(banner.reveals_child());
            }
        });
        assert_eq!(name_text.as_deref(), Some("Work (Copy)"));
        assert_eq!(banner_revealed, Some(false));
        ctx.blocks_nav.pop();
    });
}

fn find_switch_row_by_title(root: &gtk::Widget, title: &str) -> Option<adw::SwitchRow> {
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(row) = w.downcast_ref::<adw::SwitchRow>()
            && row.title() == title
        {
            found = Some(row.clone());
        }
    });
    found
}

fn find_entry_row_by_title(root: &gtk::Widget, title: &str) -> Option<adw::EntryRow> {
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(row) = w.downcast_ref::<adw::EntryRow>()
            && row.title() == title
        {
            found = Some(row.clone());
        }
    });
    found
}

fn find_preferences_group_by_title_prefix(
    root: &gtk::Widget,
    prefix: &str,
) -> Option<adw::PreferencesGroup> {
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(group) = w.downcast_ref::<adw::PreferencesGroup>()
            && group.title().starts_with(prefix)
        {
            found = Some(group.clone());
        }
    });
    found
}

fn find_remove_button_in_row(row: &gtk::ListBoxRow) -> Option<gtk::Button> {
    let mut found = None;
    walk_widgets(row.upcast_ref(), &mut |w| {
        if found.is_none()
            && let Some(btn) = w.downcast_ref::<gtk::Button>()
            && btn.icon_name().as_deref() == Some("user-trash-symbolic")
        {
            found = Some(btn.clone());
        }
    });
    found
}

#[test]
fn editor_mode_switches_stash_pending_inputs_and_clear_errors() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        ctx.go("focus");
        crate::editor::open(&ctx, None);

        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let root = page.upcast_ref::<gtk::Widget>();

        let site_switch = find_switch_row_by_title(root, "Block all websites except these")
            .expect("website allow-only switch exists");
        let add_site = find_entry_row_by_title(
            root,
            "Add website or URL path, e.g. reddit.com or youtube.com/shorts",
        )
        .expect("add_site entry exists");
        let app_switch = find_switch_row_by_title(root, "Block all apps except these")
            .expect("app allow-only switch exists");
        let add_app = find_entry_row_by_title(root, "Add by process name, e.g. steam")
            .expect("add_app entry exists");

        // Trigger a website validation error, then switch to Allow mode:
        // error clears immediately and pending text is stashed for Block mode.
        add_site.set_text("!!!!");
        add_site.emit_by_name::<()>("apply", &[]);
        assert!(add_site.has_css_class("error"));

        site_switch.set_active(true);
        assert_eq!(add_site.text(), "");
        assert!(!add_site.has_css_class("error"));

        // Switching back to Block restores the stashed Block-mode text.
        site_switch.set_active(false);
        assert_eq!(add_site.text(), "!!!!");

        // Valid pending text in Block and Allow modes swaps cleanly back and forth.
        add_site.set_text("reddit.com");
        site_switch.set_active(true);
        assert_eq!(add_site.text(), "");
        add_site.set_text("docs.rs");
        site_switch.set_active(false);
        assert_eq!(add_site.text(), "reddit.com");
        site_switch.set_active(true);
        assert_eq!(add_site.text(), "docs.rs");

        // App mode switch stashes Block-mode text, clears app_error, and restores on toggle back.
        add_app.set_text("steam");
        app_switch.set_active(true);
        assert_eq!(add_app.text(), "");

        // `cmd:abc` is invalid in Allow mode on every platform (< 6 chars after `cmd:`, and
        // not a canonical executable path on Linux).
        add_app.set_text("cmd:abc");
        add_app.emit_by_name::<()>("apply", &[]);
        assert!(add_app.has_css_class("error"));

        app_switch.set_active(false);
        assert_eq!(add_app.text(), "steam");
        assert!(!add_app.has_css_class("error"));

        // Applying a valid app commits it cleanly without a re-entrant RefCell borrow panic.
        add_app.emit_by_name::<()>("apply", &[]);
        assert_eq!(add_app.text(), "");
        assert!(find_row_by_key(root, "steam").is_some());

        ctx.blocks_nav.pop();
    });
}

#[test]
fn editor_exceptions_group_gates_on_website_lists_mode_and_saved_exceptions() {
    run_on_gtk_thread(|| {
        let is_group_visible = |g: &adw::PreferencesGroup| g.property::<bool>("visible");

        // 1. New manual-only block hides Website exceptions.
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        ctx.go("focus");
        crate::editor::open(&ctx, None);
        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let exceptions_group =
            find_preferences_group_by_title_prefix(page.upcast_ref(), "Website exceptions")
                .expect("exceptions_group exists");
        assert!(!is_group_visible(&exceptions_group));
        ctx.blocks_nav.pop();

        // 2. App-only filter list ("browsers") keeps Website exceptions hidden.
        let mut app_list_block = make_block("blk-browsers", "Offline", false, false);
        app_list_block.config.lists = vec!["browsers".into()];
        crate::editor::open(&ctx, Some(&app_list_block));
        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let exceptions_group =
            find_preferences_group_by_title_prefix(page.upcast_ref(), "Website exceptions")
                .expect("exceptions_group exists");
        assert!(!is_group_visible(&exceptions_group));
        ctx.blocks_nav.pop();

        // 3. Website filter list ("social") shows Website exceptions in Block mode,
        // hides it in Allow mode, and clears pending add_exception when the list is removed.
        let mut social_block = make_block("blk-social", "Social", false, false);
        social_block.config.lists = vec!["social".into()];
        crate::editor::open(&ctx, Some(&social_block));
        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let root = page.upcast_ref::<gtk::Widget>();
        let exceptions_group = find_preferences_group_by_title_prefix(root, "Website exceptions")
            .expect("exceptions_group exists");
        let add_exception =
            find_entry_row_by_title(root, "Add exception or path, e.g. youtube.com/@mitocw")
                .expect("add_exception entry exists");
        let site_switch = find_switch_row_by_title(root, "Block all websites except these")
            .expect("website allow-only switch exists");
        assert!(is_group_visible(&exceptions_group));

        site_switch.set_active(true);
        assert!(!is_group_visible(&exceptions_group));

        site_switch.set_active(false);
        assert!(is_group_visible(&exceptions_group));

        add_exception.set_text("linkedin.com");
        let list_row = find_row_by_key(root, "social").expect("social list row exists");
        find_remove_button_in_row(&list_row)
            .expect("remove button on social list row")
            .emit_clicked();
        assert!(!is_group_visible(&exceptions_group));
        assert_eq!(add_exception.text(), "");
        ctx.blocks_nav.pop();

        // 4. Removing the last filter list keeps Website exceptions visible while saved
        // exceptions remain, then hides it once the last saved exception is removed.
        let mut exc_block = make_block("blk-exc", "With Exceptions", false, false);
        exc_block.config.lists = vec!["social".into()];
        exc_block.config.website_exceptions = vec!["linkedin.com".into()];
        crate::editor::open(&ctx, Some(&exc_block));
        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let root = page.upcast_ref::<gtk::Widget>();
        let exceptions_group = find_preferences_group_by_title_prefix(root, "Website exceptions")
            .expect("exceptions_group exists");
        assert!(is_group_visible(&exceptions_group));

        let list_row = find_row_by_key(root, "social").expect("social list row exists");
        find_remove_button_in_row(&list_row)
            .expect("remove button on social list row")
            .emit_clicked();
        assert!(is_group_visible(&exceptions_group));

        let exc_row = find_row_by_key(root, "linkedin.com").expect("exception row exists");
        find_remove_button_in_row(&exc_row)
            .expect("remove button on exception row")
            .emit_clicked();
        assert!(!is_group_visible(&exceptions_group));
        ctx.blocks_nav.pop();
    });
}

fn find_name_entry(root: &gtk::Widget) -> adw::EntryRow {
    let mut found = None;
    walk_widgets(root, &mut |w| {
        if found.is_none()
            && let Some(entry) = w.downcast_ref::<adw::EntryRow>()
            && entry.title() == "Name"
        {
            found = Some(entry.clone());
        }
    });
    found.expect("Name entry row in editor")
}

fn activate_row_in_page(page: &gtk::Widget, key: &str) {
    let row = find_row_by_key(page, key).expect("block row in page");
    let list = row
        .parent()
        .and_then(|p| p.downcast::<gtk::ListBox>().ok())
        .expect("row parent is ListBox");
    list.emit_by_name::<()>("row-activated", &[&row]);
}

fn respond_discard_dialog(ctx: &Ctx, response: &str) {
    let dialog = ctx
        .window
        .visible_dialog()
        .expect("discard confirmation dialog should be visible");
    let alert = dialog
        .downcast::<adw::AlertDialog>()
        .expect("discard dialog should be an AlertDialog");
    assert_eq!(alert.heading().as_deref(), Some("Discard unsaved changes?"));
    alert.force_close();
    alert.emit_by_name::<()>("response", &[&response]);
    crate::util::tests::pump_events();
}

#[test]
fn single_editor_ctrl_n_reuses_clean_new_and_replaces_clean_existing() {
    run_on_gtk_thread(|| {
        let block = make_block("blk-1", "Social", false, false);
        let (_app, _store, ctx) = build_test_ctx(vec![block.clone()]);

        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 1);
        assert_eq!(ctx.active_editor_target(), None);

        // Open an existing block from Focus.
        crate::editor::open(&ctx, Some(&block));
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(
            ctx.active_editor_target(),
            Some(EditorTarget::Block("blk-1".into()))
        );

        // Pressing Ctrl+N (win.new-block) inside a clean existing-block editor
        // replaces it silently without stacking.
        assert!(WidgetExt::activate_action(&ctx.window, "win.new-block", None).is_ok());
        assert!(ctx.window.visible_dialog().is_none());
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(ctx.active_editor_target(), Some(EditorTarget::New));
        let new_page = ctx
            .blocks_nav
            .visible_page()
            .expect("new-block editor page");
        assert_eq!(new_page.title(), "New block");

        // Pressing Ctrl+N again while the clean new-block editor is active reuses it.
        assert!(WidgetExt::activate_action(&ctx.window, "win.new-block", None).is_ok());
        assert!(ctx.window.visible_dialog().is_none());
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(ctx.blocks_nav.visible_page().as_ref(), Some(&new_page));

        // Closing the editor returns to the Focus list and clears active_editor_target.
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 1);
        assert_eq!(ctx.active_editor_target(), None);
    });
}

#[test]
fn single_editor_ctrl_n_guards_dirty_editor() {
    run_on_gtk_thread(|| {
        let block = make_block("blk-1", "Social", false, false);
        let (_app, _store, ctx) = build_test_ctx(vec![block.clone()]);

        assert_eq!(ctx.current_page(), "focus");
        crate::editor::open(&ctx, Some(&block));
        let orig_page = ctx.blocks_nav.visible_page().expect("editor page");
        let name = find_name_entry(orig_page.upcast_ref());
        name.set_text("Social Edited");
        assert!(ctx.has_unsaved_editor_changes());

        // Ctrl+N on a dirty editor prompts to discard. Choosing Keep Editing
        // leaves the dirty draft active and intact.
        assert!(WidgetExt::activate_action(&ctx.window, "win.new-block", None).is_ok());
        respond_discard_dialog(&ctx, "keep");
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(ctx.blocks_nav.visible_page().as_ref(), Some(&orig_page));
        assert_eq!(name.text().as_str(), "Social Edited");
        assert!(ctx.has_unsaved_editor_changes());

        // Ctrl+N again and choosing Discard Changes replaces the dirty editor
        // with a clean new-block editor on a single-editor stack.
        assert!(WidgetExt::activate_action(&ctx.window, "win.new-block", None).is_ok());
        respond_discard_dialog(&ctx, "discard");
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(ctx.active_editor_target(), Some(EditorTarget::New));
        assert!(!ctx.has_unsaved_editor_changes());
        let new_page = ctx
            .blocks_nav
            .visible_page()
            .expect("replacement new-block page");
        assert_eq!(new_page.title(), "New block");

        // Closing the replacement editor returns to the Focus list.
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 1);
        assert_eq!(ctx.active_editor_target(), None);
    });
}

#[test]
fn single_editor_same_block_reuses_dirty_draft_and_different_block_guards() {
    run_on_gtk_thread(|| {
        let b1 = make_block("blk-1", "Work", true, false);
        let b2 = make_block("blk-2", "Social", false, false);
        let (_app, _store, ctx) = build_test_ctx(vec![b1.clone(), b2.clone()]);
        let focus_page =
            find_stack_page(ctx.window.upcast_ref(), "focus").expect("focus page in stack");

        // Open blk-1 from Focus and make it dirty.
        activate_row_in_page(&focus_page, "blk-1");
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        let b1_page = ctx.blocks_nav.visible_page().expect("blk-1 editor page");
        let name = find_name_entry(b1_page.upcast_ref());
        name.set_text("Work Draft");
        assert!(ctx.has_unsaved_editor_changes());

        // Switching to another sidebar page is allowed without a blocking dialog.
        ctx.go("settings");
        assert_eq!(ctx.current_page(), "settings");
        assert!(ctx.window.visible_dialog().is_none());
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);

        // Opening the same block (blk-1) switches back to Focus and reuses the
        // existing dirty editor without stacking or discarding edits.
        crate::editor::open(&ctx, Some(&b1));
        assert!(ctx.window.visible_dialog().is_none());
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(ctx.blocks_nav.visible_page().as_ref(), Some(&b1_page));
        assert_eq!(name.text().as_str(), "Work Draft");

        // Switching away and opening a different block (blk-2) prompts because
        // blk-1 is dirty; Keep Editing reveals blk-1 intact on Focus.
        ctx.go("settings");
        crate::editor::open(&ctx, Some(&b2));
        respond_discard_dialog(&ctx, "keep");
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(ctx.blocks_nav.visible_page().as_ref(), Some(&b1_page));
        assert_eq!(name.text().as_str(), "Work Draft");

        // Opening blk-2 again and choosing Discard Changes replaces blk-1
        // with blk-2 on a single-editor stack.
        ctx.go("settings");
        crate::editor::open(&ctx, Some(&b2));
        respond_discard_dialog(&ctx, "discard");
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(
            ctx.active_editor_target(),
            Some(EditorTarget::Block("blk-2".into()))
        );
        let b2_page = ctx.blocks_nav.visible_page().expect("blk-2 editor page");
        assert_eq!(b2_page.title(), "Social");
        assert!(!ctx.has_unsaved_editor_changes());

        // Switching away while blk-2 is clean and opening blk-1 replaces blk-2
        // silently without stacking.
        ctx.go("settings");
        crate::editor::open(&ctx, Some(&b1));
        assert!(ctx.window.visible_dialog().is_none());
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(
            ctx.active_editor_target(),
            Some(EditorTarget::Block("blk-1".into()))
        );

        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");
        assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 1);
        assert_eq!(ctx.active_editor_target(), None);
    });
}

#[test]
fn choose_app_shows_empty_placeholder_syncs_tabs_and_respects_locks() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        let make_app = |name: &str, rule: &str| crate::apps::AppEntry {
            name: name.into(),
            icon: crate::apps::LazyIcon::none(),
            rules: vec![rule.into()],
            allow_path: None,
            detail: rule.into(),
        };
        let installed = vec![
            make_app("Firefox", "firefox"),
            make_app("Discord", "discord"),
            make_app("Steam", "steam"),
        ];
        let running = vec![
            make_app("Firefox", "firefox"),
            make_app("Discord", "discord"),
        ];

        let state = Rc::new(std::cell::RefCell::new(vec!["steam".to_string()]));
        let state_cb = state.clone();
        let dialog = crate::dialogs::choose_app_with_lists(
            &ctx,
            &installed,
            &running,
            deepwork_core::model::AppMode::Block,
            vec!["steam".into()],
            vec!["steam".into()],
            move |entry, active| {
                let mut list = state_cb.borrow_mut();
                if active {
                    for r in &entry.rules {
                        if !list.iter().any(|x| x.eq_ignore_ascii_case(r)) {
                            list.push(r.clone());
                        }
                    }
                } else {
                    list.retain(|x| !entry.rules.iter().any(|r| x.eq_ignore_ascii_case(r)));
                }
                Ok(list.clone())
            },
        );

        let mut search: Option<gtk::SearchEntry> = None;
        let mut stack: Option<adw::ViewStack> = None;
        walk_widgets(dialog.upcast_ref(), &mut |w| {
            if search.is_none()
                && let Some(s) = w.downcast_ref::<gtk::SearchEntry>()
            {
                search = Some(s.clone());
            }
            if stack.is_none()
                && let Some(st) = w.downcast_ref::<adw::ViewStack>()
            {
                stack = Some(st.clone());
            }
        });
        let search = search.expect("search entry in choose_app");
        let stack = stack.expect("view stack in choose_app");

        let find_tab_list = |tab: &str| -> gtk::ListBox {
            let page = stack.child_by_name(tab).expect("tab page");
            let mut found = None;
            walk_widgets(page.upcast_ref(), &mut |w| {
                if found.is_none()
                    && let Some(lb) = w.downcast_ref::<gtk::ListBox>()
                {
                    found = Some(lb.clone());
                }
            });
            found.expect("listbox in tab")
        };

        let find_row_check =
            |list: &gtk::ListBox, title: &str| -> (adw::ActionRow, gtk::CheckButton) {
                let mut i = 0;
                while let Some(row) = list.row_at_index(i) {
                    if let Ok(action) = row.downcast::<adw::ActionRow>()
                        && action.title().as_str() == title
                    {
                        let check = action
                            .activatable_widget()
                            .and_then(|w| w.downcast::<gtk::CheckButton>().ok())
                            .expect("check button suffix");
                        return (action, check);
                    }
                    i += 1;
                }
                panic!("row {title} not found");
            };

        let installed_list = find_tab_list("installed");
        let running_list = find_tab_list("running");

        // 1. Locked app ("Steam") starts checked, insensitive, and has a lock tooltip.
        let (steam_row, steam_check) = find_row_check(&installed_list, "Steam");
        assert!(steam_check.is_active());
        assert!(!steam_check.is_sensitive());
        assert!(
            steam_row
                .tooltip_text()
                .is_some_and(|t| t.contains("locked"))
        );

        // 2. Toggling Firefox in Installed updates state live without closing dialog and syncs Running tab.
        let (_ff_inst_row, ff_inst_check) = find_row_check(&installed_list, "Firefox");
        let (_ff_run_row, ff_run_check) = find_row_check(&running_list, "Firefox");
        let (_disc_inst_row, disc_inst_check) = find_row_check(&installed_list, "Discord");
        let (_disc_run_row, disc_run_check) = find_row_check(&running_list, "Discord");

        assert!(!ff_inst_check.is_active());
        assert!(!ff_run_check.is_active());
        ff_inst_check.set_active(true);
        assert!(ff_run_check.is_active());
        assert!(state.borrow().iter().any(|r| r == "firefox"));

        // Toggling Discord in Running syncs back to Installed without closing dialog.
        disc_run_check.set_active(true);
        assert!(disc_inst_check.is_active());
        assert_eq!(state.borrow().len(), 3);

        // Unchecking Firefox in Running unchecks Installed and removes it from state.
        ff_run_check.set_active(false);
        assert!(!ff_inst_check.is_active());
        assert!(!state.borrow().iter().any(|r| r == "firefox"));

        let find_placeholder = |list: &gtk::ListBox| -> gtk::Label {
            let mut child = list.first_child();
            while let Some(c) = child {
                if let Ok(label) = c.clone().downcast::<gtk::Label>() {
                    return label;
                }
                child = c.next_sibling();
            }
            panic!("placeholder label not found on listbox");
        };

        // 3. Non-matching search updates placeholders on both Installed and Running tabs.
        search.set_text("zzzz-no-match");
        search.emit_by_name::<()>("search-changed", &[]);
        let installed_ph = find_placeholder(&installed_list);
        let running_ph = find_placeholder(&running_list);
        assert_eq!(installed_ph.label().as_str(), "No matching installed apps");
        assert_eq!(running_ph.label().as_str(), "No matching running apps");

        // Clearing search restores empty-list placeholder text.
        search.set_text("");
        search.emit_by_name::<()>("search-changed", &[]);
        assert_eq!(installed_ph.label().as_str(), "No installed apps found");
        assert_eq!(running_ph.label().as_str(), "No running apps found");

        dialog.close();
    });
}

#[test]
fn state_recovery_banner_formats_copy_and_optional_corrupt_path() {
    assert_eq!(state_recovery_banner(None), None);

    let with_path = StateRecoveryStatus {
        outcome: StateRecoveryOutcome::RestoredFromBackup,
        reason: "Saved state could not be read, so DeepWork restored the previous backup.".into(),
        corrupt_path: Some("/var/lib/deepwork/state.json.corrupt".into()),
    };
    let banner = state_recovery_banner(Some(&with_path)).expect("banner");
    assert!(banner.title.contains("restored the previous backup"));
    assert!(
        banner
            .title
            .contains("/var/lib/deepwork/state.json.corrupt")
    );

    let without_path = StateRecoveryStatus {
        outcome: StateRecoveryOutcome::ResetToEmpty,
        reason: String::new(),
        corrupt_path: None,
    };
    let fallback = state_recovery_banner(Some(&without_path)).expect("fallback banner");
    assert!(fallback.title.contains("started without saved blocks"));
    assert!(!fallback.title.contains("Unreadable file saved at"));
}

#[cfg(unix)]
#[test]
fn state_recovery_banner_shows_announces_and_dismisses() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;
    use std::time::{Duration, Instant};

    use deepwork_core::protocol::{Request, Response};

    run_on_gtk_thread(|| {
        let sock_path = std::env::temp_dir().join(format!(
            "dw-gui-recovery-test-{}-{:?}.sock",
            std::process::id(),
            thread::current().id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock socket");
        listener.set_nonblocking(true).expect("set_nonblocking");

        let notice = StateRecoveryStatus {
            outcome: StateRecoveryOutcome::RestoredFromBackup,
            reason: "Saved state could not be read, so DeepWork restored the previous backup."
                .into(),
            corrupt_path: Some("/var/lib/deepwork/state.json.corrupt".into()),
        };
        let recovery = Arc::new(Mutex::new(Some(notice.clone())));
        let recovery_bg = recovery.clone();
        let dismissed = Arc::new(AtomicBool::new(false));
        let dismissed_bg = dismissed.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut line = String::new();
                        while !stop_bg.load(Ordering::Relaxed) {
                            match reader.read_line(&mut line) {
                                Ok(0) => break,
                                Ok(_) => {}
                                Err(e)
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            }
                            let req: Request = serde_json::from_str(&line).unwrap();
                            let resp = match req {
                                Request::Status { .. } => {
                                    let mut status = make_status(1, vec![]);
                                    status.state_recovery = recovery_bg.lock().unwrap().clone();
                                    Response::ok(status)
                                }
                                Request::DismissStateRecovery => {
                                    dismissed_bg.store(true, Ordering::SeqCst);
                                    *recovery_bg.lock().unwrap() = None;
                                    Response::ok(())
                                }
                                _ => Response::err("unexpected request"),
                            };
                            let mut out = serde_json::to_vec(&resp).unwrap();
                            out.push(b'\n');
                            let _ = stream.write_all(&out);
                            line.clear();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            sock_path.to_string_lossy().into_owned(),
        )));
        store.set_ui_visible(true);
        let mut initial = make_status(1, vec![]);
        initial.state_recovery = Some(notice.clone());
        store.set_status(Ok(initial), false);
        let ctx = build(&app, store.clone(), Rc::new(Cell::new(false)));

        let mut banner_widget: Option<adw::Banner> = None;
        walk_widgets(ctx.window.upcast_ref(), &mut |w| {
            if banner_widget.is_none()
                && let Some(b) = w.downcast_ref::<adw::Banner>()
                && b.widget_name() == "state-recovery-banner"
            {
                banner_widget = Some(b.clone());
            }
        });
        let banner = banner_widget.expect("state-recovery-banner exists");
        assert!(banner.is_revealed());
        assert!(banner.title().contains("restored the previous backup"));
        assert!(
            banner
                .title()
                .contains("/var/lib/deepwork/state.json.corrupt")
        );
        assert_eq!(banner.button_label().as_deref(), Some("Dismiss"));

        // Verify the high-priority alert was already emitted for this state (deduplicated on repeat).
        let expected_banner = state_recovery_banner(Some(&notice)).unwrap();
        assert!(
            !ctx.announce_alert(
                "state_recovery",
                &expected_banner.alert_state,
                Some(&expected_banner.title),
                gtk::AccessibleAnnouncementPriority::High,
            ),
            "state_recovery alert should already have been recorded on initial status update"
        );

        // Clicking Dismiss sends DismissStateRecovery and hides the banner after refresh.
        banner.emit_by_name::<()>("button-clicked", &[]);
        let main_ctx = gtk::glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(3);
        while banner.is_revealed() && Instant::now() < deadline {
            main_ctx.iteration(false);
            thread::sleep(Duration::from_millis(10));
        }

        assert!(dismissed.load(Ordering::SeqCst));
        assert!(!banner.is_revealed());

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = std::fs::remove_file(&sock_path);
    });
}

#[test]
fn browser_policy_banner_prioritizes_warnings_and_hides_when_clean() {
    use deepwork_core::protocol::BrowserPolicyStatus;

    assert_eq!(browser_policy_banner(&BrowserPolicyStatus::default()), None);

    // All warnings active -> policy error takes highest priority.
    let mut bp = BrowserPolicyStatus {
        error: Some("write failed".into()),
        firefox_skipped_non_admin: true,
        firefox_restart_required: true,
        chromium_blocked_truncated: 4,
        firefox_exceptions_suppressed: 2,
        ..Default::default()
    };
    let b = browser_policy_banner(&bp).expect("error banner");
    assert!(b.title.contains("Couldn't update browser policies"));
    assert_eq!(b.priority, gtk::AccessibleAnnouncementPriority::High);

    // Clear error -> Firefox skipped takes priority.
    bp.error = None;
    let b = browser_policy_banner(&bp).expect("skipped banner");
    assert!(b.title.contains("Firefox was skipped"));
    assert_eq!(b.priority, gtk::AccessibleAnnouncementPriority::High);

    // Clear skipped -> Restart Firefox takes priority.
    bp.firefox_skipped_non_admin = false;
    let b = browser_policy_banner(&bp).expect("restart banner");
    assert!(b.title.contains("Restart Firefox"));
    assert_eq!(b.priority, gtk::AccessibleAnnouncementPriority::High);

    // The block is over, but Firefox still has it.
    let over = BrowserPolicyStatus {
        firefox_restart_to_unblock: true,
        ..Default::default()
    };
    let b = browser_policy_banner(&over).expect("unblock banner");
    assert!(b.title.contains("Restart Firefox to open"));
    assert_eq!(b.priority, gtk::AccessibleAnnouncementPriority::Medium);

    // Clear restart -> domain truncation takes priority.
    bp.firefox_restart_required = false;
    let b = browser_policy_banner(&bp).expect("truncation banner");
    assert!(b.title.contains("1,000-entry"));
    assert_eq!(b.priority, gtk::AccessibleAnnouncementPriority::Medium);

    // Clear truncation -> stricter Firefox rules takes priority.
    bp.chromium_blocked_truncated = 0;
    let b = browser_policy_banner(&bp).expect("suppressed banner");
    assert!(b.title.contains("stricter blocks"));
    assert_eq!(b.priority, gtk::AccessibleAnnouncementPriority::Medium);

    // Clear all -> None.
    bp.firefox_exceptions_suppressed = 0;
    assert_eq!(browser_policy_banner(&bp), None);
}

#[test]
fn browser_policy_banner_shows_announces_opens_settings_and_hides_when_resolved() {
    use deepwork_core::protocol::BrowserPolicyStatus;

    run_on_gtk_thread(|| {
        let (_app, store, ctx) = build_test_ctx(vec![]);
        let mut banner_widget: Option<adw::Banner> = None;
        walk_widgets(ctx.window.upcast_ref(), &mut |w| {
            if banner_widget.is_none()
                && let Some(b) = w.downcast_ref::<adw::Banner>()
                && b.widget_name() == "browser-policy-banner"
            {
                banner_widget = Some(b.clone());
            }
        });
        let banner = banner_widget.expect("browser-policy-banner exists");
        assert!(!banner.is_revealed());

        // Activate restart_required warning while on Focus page.
        let mut warned = make_status(2, vec![]);
        warned.browser_policies = BrowserPolicyStatus {
            firefox_restart_required: true,
            ..Default::default()
        };
        store.set_status(Ok(warned.clone()), false);
        assert!(banner.is_revealed());
        assert!(banner.title().contains("Restart Firefox"));
        assert_eq!(banner.button_label().as_deref(), Some("Open Settings"));

        // Verify announcement was emitted and deduplicates on repeat.
        let expected = browser_policy_banner(&warned.browser_policies).unwrap();
        assert!(
            !ctx.announce_alert(
                "browser_policy",
                &expected.alert_state,
                Some(&expected.title),
                expected.priority,
            ),
            "browser_policy alert should already have been recorded on status update"
        );

        // Clicking Open Settings navigates from Focus to Settings.
        assert_eq!(ctx.current_page(), "focus");
        banner.emit_by_name::<()>("button-clicked", &[]);
        assert_eq!(ctx.current_page(), "settings");

        // Resolving all warnings hides the banner automatically.
        store.set_status(Ok(make_status(3, vec![])), false);
        assert!(!banner.is_revealed());
    });
}

#[test]
fn focus_search_filters_idle_blocks_shows_empty_state_and_preserves_query_on_poll() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-test.sock",
        )));
        store.set_ui_visible(true);

        let mut video = make_block("b1", "Video Sites", false, false);
        video.config.websites = vec!["youtube.com".into()];
        let mut social = make_block("b2", "Social Media", false, false);
        social.config.lists = vec!["social".into()];
        let mut games = make_block("b3", "Games", false, true);
        games.config.apps = vec!["steam".into()];

        store.set_status(
            Ok(make_status(
                1,
                vec![video.clone(), social.clone(), games.clone()],
            )),
            false,
        );
        let ctx = build(&app, store.clone(), Rc::new(Cell::new(false)));

        let focus_page = find_stack_page(ctx.window.upcast_ref(), "focus").expect("focus page");

        // Start session button is visible with 3 idle blocks.
        let start_session_btn =
            find_button_with_label(&focus_page, "Start session").expect("Start session button");
        assert!(start_session_btn.get_visible());

        // Find SearchBar and SearchEntry.
        let mut search_bar: Option<gtk::SearchBar> = None;
        let mut search_entry: Option<gtk::SearchEntry> = None;
        walk_widgets(&focus_page, &mut |w| {
            if search_bar.is_none()
                && let Some(bar) = w.downcast_ref::<gtk::SearchBar>()
            {
                search_bar = Some(bar.clone());
            }
            if search_entry.is_none()
                && let Some(entry) = w.downcast_ref::<gtk::SearchEntry>()
            {
                search_entry = Some(entry.clone());
            }
        });
        let search_bar = search_bar.expect("search bar");
        let search_entry = search_entry.expect("search entry");

        // Activating win.focus-search opens the search bar.
        assert!(!search_bar.is_search_mode());
        WidgetExt::activate_action(&ctx.window, "win.focus-search", None).unwrap();
        assert!(search_bar.is_search_mode());

        // Typing "video" filters others_list to only Video Sites.
        search_entry.set_text("video");
        assert!(find_row_by_key(&focus_page, "b1").is_some());
        assert!(find_row_by_key(&focus_page, "b2").is_none());
        assert!(find_row_by_key(&focus_page, "b3").is_none());

        // Background status poll with unchanged config preserves active search text and filter.
        store.set_status(
            Ok(make_status(
                1,
                vec![video.clone(), social.clone(), games.clone()],
            )),
            false,
        );
        assert_eq!(search_entry.text().as_str(), "video");
        assert!(find_row_by_key(&focus_page, "b1").is_some());
        assert!(find_row_by_key(&focus_page, "b2").is_none());

        // Typing a non-matching query shows Clear search button and does not show onboarding create_btn.
        search_entry.set_text("zzzz-no-match");
        assert!(find_row_by_key(&focus_page, "b1").is_none());
        let clear_btn =
            find_button_with_label(&focus_page, "Clear search").expect("Clear search button");
        assert!(clear_btn.get_visible());
        let create_btn =
            find_button_with_label(&focus_page, "Create Your First Block").expect("create_btn");
        assert!(!create_btn.get_visible());

        // Clicking Clear search clears text, closes search bar, and restores all 3 idle blocks.
        clear_btn.emit_clicked();
        assert_eq!(search_entry.text().as_str(), "");
        assert!(!search_bar.is_search_mode());
        assert!(find_row_by_key(&focus_page, "b1").is_some());
        assert!(find_row_by_key(&focus_page, "b2").is_some());
        assert!(find_row_by_key(&focus_page, "b3").is_some());

        // Escape (stop-search) while searching clears query and closes search bar.
        WidgetExt::activate_action(&ctx.window, "win.focus-search", None).unwrap();
        search_entry.set_text("steam");
        assert!(find_row_by_key(&focus_page, "b3").is_some());
        assert!(find_row_by_key(&focus_page, "b1").is_none());
        search_entry.emit_by_name::<()>("stop-search", &[]);
        assert_eq!(search_entry.text().as_str(), "");
        assert!(!search_bar.is_search_mode());
        assert!(find_row_by_key(&focus_page, "b1").is_some());

        // With only 1 idle block, Start session button is hidden.
        store.set_status(Ok(make_status(2, vec![video])), false);
        assert!(!start_session_btn.get_visible());
    });
}

#[test]
fn focus_search_filters_running_and_idle_blocks_and_stays_available_when_all_run() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-test.sock",
        )));
        store.set_ui_visible(true);

        let mut running_video = make_block("r1", "Video Sprint", true, false);
        running_video.config.websites = vec!["youtube.com".into()];
        let mut running_news = make_block("r2", "News Lock", true, false);
        running_news.config.websites = vec!["news.ycombinator.com".into()];
        let mut idle_video = make_block("i1", "Video Evening", false, false);
        idle_video.config.websites = vec!["twitch.tv".into()];

        store.set_status(
            Ok(make_status(
                1,
                vec![
                    running_video.clone(),
                    running_news.clone(),
                    idle_video.clone(),
                ],
            )),
            false,
        );
        let ctx = build(&app, store.clone(), Rc::new(Cell::new(false)));
        let focus_page = find_stack_page(ctx.window.upcast_ref(), "focus").expect("focus page");

        let mut search_bar: Option<gtk::SearchBar> = None;
        let mut search_entry: Option<gtk::SearchEntry> = None;
        let mut search_btn: Option<gtk::ToggleButton> = None;
        let mut running_group: Option<adw::PreferencesGroup> = None;
        let mut others_group: Option<adw::PreferencesGroup> = None;
        walk_widgets(&focus_page, &mut |w| {
            if search_bar.is_none()
                && let Some(bar) = w.downcast_ref::<gtk::SearchBar>()
            {
                search_bar = Some(bar.clone());
            }
            if search_entry.is_none()
                && let Some(entry) = w.downcast_ref::<gtk::SearchEntry>()
            {
                search_entry = Some(entry.clone());
            }
            if search_btn.is_none()
                && let Some(btn) = w.downcast_ref::<gtk::ToggleButton>()
                && btn.icon_name().as_deref() == Some("system-search-symbolic")
            {
                search_btn = Some(btn.clone());
            }
            if let Some(group) = w.downcast_ref::<adw::PreferencesGroup>() {
                match group.title().as_str() {
                    "Running now" => running_group = Some(group.clone()),
                    "Your blocks" => others_group = Some(group.clone()),
                    _ => {}
                }
            }
        });
        let search_bar = search_bar.expect("search bar");
        let search_entry = search_entry.expect("search entry");
        let search_btn = search_btn.expect("search btn");
        let running_group = running_group.expect("Running now group");
        let others_group = others_group.expect("Your blocks group");

        // Search filters both Running now and Your blocks live.
        WidgetExt::activate_action(&ctx.window, "win.focus-search", None).unwrap();
        assert!(search_bar.is_search_mode());
        search_entry.set_text("video");
        assert!(running_group.get_visible());
        assert!(others_group.get_visible());
        assert!(find_row_by_key(&focus_page, "r1").is_some());
        assert!(find_row_by_key(&focus_page, "r2").is_none());
        assert!(find_row_by_key(&focus_page, "i1").is_some());

        // Live countdown subtitles continue updating for visible running blocks.
        let before_sub = {
            let row = find_row_by_key(&focus_page, "r1").expect("r1 row");
            let mut sub = String::new();
            walk_widgets(row.upcast_ref(), &mut |w| {
                if let Some(lbl) = w.downcast_ref::<gtk::Label>()
                    && lbl.has_css_class("subtitle")
                {
                    sub = lbl.label().to_string();
                }
            });
            sub
        };
        let mut updated_video = running_video.clone();
        updated_video.window_end = Some(deepwork_core::now() + 7200.0);
        store.set_status(
            Ok(make_status(
                1,
                vec![
                    updated_video.clone(),
                    running_news.clone(),
                    idle_video.clone(),
                ],
            )),
            false,
        );
        let after_sub = {
            let row = find_row_by_key(&focus_page, "r1").expect("r1 row");
            let mut sub = String::new();
            walk_widgets(row.upcast_ref(), &mut |w| {
                if let Some(lbl) = w.downcast_ref::<gtk::Label>()
                    && lbl.has_css_class("subtitle")
                {
                    sub = lbl.label().to_string();
                }
            });
            sub
        };
        assert_ne!(before_sub, after_sub);

        // Unmatched query hides both groups and shows a single "No blocks match" empty state.
        search_entry.set_text("unmatched-xyz");
        assert!(!running_group.get_visible());
        assert!(!others_group.get_visible());
        let mut has_no_blocks_match = false;
        walk_widgets(&focus_page, &mut |w| {
            if let Some(lbl) = w.downcast_ref::<gtk::Label>()
                && lbl.label().contains("No blocks match “unmatched-xyz”")
            {
                has_no_blocks_match = true;
            }
        });
        assert!(has_no_blocks_match);
        let clear_btn =
            find_button_with_label(&focus_page, "Clear search").expect("Clear search button");
        assert!(clear_btn.get_visible());
        clear_btn.emit_clicked();
        assert!(!search_bar.is_search_mode());
        assert!(running_group.get_visible());
        assert!(others_group.get_visible());

        // When ALL blocks are running, search_btn stays visible and Ctrl+F opens search.
        store.set_status(Ok(make_status(2, vec![updated_video, running_news])), false);
        assert!(search_btn.get_visible());
        assert!(!others_group.get_visible());
        WidgetExt::activate_action(&ctx.window, "win.focus-search", None).unwrap();
        assert!(search_bar.is_search_mode());
        search_entry.set_text("news");
        assert!(find_row_by_key(&focus_page, "r1").is_none());
        assert!(find_row_by_key(&focus_page, "r2").is_some());
    });
}

#[test]
fn start_session_select_all_scopes_to_visible_rows_and_reports_hidden_selections() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-test.sock",
        )));
        store.set_ui_visible(true);

        let mut work = make_block("b1", "Work", false, false);
        work.config.websites = vec!["slack.com".into()];
        let mut study = make_block("b2", "Study", false, false);
        study.config.websites = vec!["slack.com".into()];
        let mut social = make_block("b3", "Social", false, false);
        social.config.websites = vec!["reddit.com".into()];
        let blocks = vec![work, study, social];

        store.set_status(Ok(make_status(1, blocks.clone())), false);
        let ctx = build(&app, store, Rc::new(Cell::new(false)));

        ctx.window.present();
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        crate::dialogs::start_session(&ctx, &blocks);
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let dialog = ctx
            .window
            .visible_dialog()
            .expect("Start session dialog should be visible");
        let dialog_widget = dialog.upcast_ref::<gtk::Widget>();

        let mut filter_entry: Option<gtk::SearchEntry> = None;
        let mut selection_label: Option<gtk::Label> = None;
        let mut checks: Vec<(String, gtk::CheckButton)> = Vec::new();
        walk_widgets(dialog_widget, &mut |w| {
            if filter_entry.is_none()
                && let Some(entry) = w.downcast_ref::<gtk::SearchEntry>()
            {
                filter_entry = Some(entry.clone());
            }
            if selection_label.is_none()
                && let Some(lbl) = w.downcast_ref::<gtk::Label>()
                && lbl.label().contains("of 3 selected")
            {
                selection_label = Some(lbl.clone());
            }
            if let Some(row) = w.downcast_ref::<gtk::ListBoxRow>()
                && let Some(key) = row_key(row)
            {
                walk_widgets(row.upcast_ref(), &mut |rw| {
                    if let Some(cb) = rw.downcast_ref::<gtk::CheckButton>() {
                        checks.push((key.clone(), cb.clone()));
                    }
                });
            }
        });
        let filter_entry = filter_entry.expect("filter entry");
        let selection_label = selection_label.expect("selection label");
        let select_all_btn =
            find_button_with_label(dialog_widget, "Select all").expect("Select all button");
        let clear_btn = find_button_with_label(dialog_widget, "Clear").expect("Clear button");

        let is_checked = |id: &str| {
            checks
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, c)| c.is_active())
                .unwrap()
        };

        assert_eq!(selection_label.label().as_str(), "0 of 3 selected");
        assert!(select_all_btn.is_sensitive());
        assert!(!clear_btn.is_sensitive());

        // Filter to "slack" (matches Work and Study) and click Select all.
        filter_entry.set_text("slack");
        select_all_btn.emit_clicked();
        assert!(is_checked("b1"));
        assert!(is_checked("b2"));
        assert!(!is_checked("b3"));
        assert_eq!(selection_label.label().as_str(), "2 of 3 selected");
        assert!(!select_all_btn.is_sensitive());
        assert!(clear_btn.is_sensitive());

        // Clearing the filter immediately re-enables Select all without toggling any checkbox.
        filter_entry.set_text("");
        assert!(select_all_btn.is_sensitive());
        assert_eq!(selection_label.label().as_str(), "2 of 3 selected");

        // Filtering out checked blocks shows hidden selected count; Clear still unchecks all.
        filter_entry.set_text("reddit");
        assert_eq!(
            selection_label.label().as_str(),
            "2 of 3 selected (2 hidden)"
        );
        assert!(select_all_btn.is_sensitive());
        assert!(clear_btn.is_sensitive());

        clear_btn.emit_clicked();
        assert!(!is_checked("b1"));
        assert!(!is_checked("b2"));
        assert!(!is_checked("b3"));
        assert_eq!(selection_label.label().as_str(), "0 of 3 selected");
        assert!(select_all_btn.is_sensitive());
        assert!(!clear_btn.is_sensitive());

        dialog.close();
        ctx.window.close();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
    });
}

#[test]
fn toast_and_toast_error_emit_single_announcements_with_expected_priority() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-test.sock",
        )));
        store.set_ui_visible(true);
        store.set_status(Ok(make_status(1, vec![])), false);
        let ctx = build(&app, store, Rc::new(Cell::new(false)));

        ctx.window.present();
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let medium = crate::announce::capture_announcements(|| {
            ctx.toast("Exported 1 block to backup.json");
        });
        assert_eq!(medium.len(), 1);
        assert_eq!(medium[0].message, "Exported 1 block to backup.json");
        assert_eq!(
            medium[0].priority,
            gtk::AccessibleAnnouncementPriority::Medium
        );

        let high = crate::announce::capture_announcements(|| {
            ctx.toast_error("Couldn't save backup: permission denied");
        });
        assert_eq!(high.len(), 1);
        assert_eq!(high[0].message, "Couldn't save backup: permission denied");
        assert_eq!(high[0].priority, gtk::AccessibleAnnouncementPriority::High);

        ctx.window.close();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
    });
}

#[test]
fn choose_app_toggle_error_displays_inline_banner_and_announces_high() {
    run_on_gtk_thread(|| {
        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            "/nonexistent/deepwork-test.sock",
        )));
        store.set_ui_visible(true);
        store.set_status(Ok(make_status(1, vec![])), false);
        let ctx = build(&app, store, Rc::new(Cell::new(false)));

        ctx.window.present();
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let entry = crate::apps::AppEntry {
            name: "Steam".into(),
            rules: vec!["steam".into()],
            allow_path: None,
            detail: "steam".into(),
            icon: crate::apps::LazyIcon::none(),
        };
        let dialog = crate::dialogs::choose_app_with_lists(
            &ctx,
            std::slice::from_ref(&entry),
            &[],
            deepwork_core::model::AppMode::Block,
            vec![],
            vec![],
            |_entry, _active| Err("Maximum apps reached".into()),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !dialog.is_mapped() && std::time::Instant::now() < deadline {
            main_ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dialog.is_mapped(), "apps dialog should be mapped");

        let mut check: Option<gtk::CheckButton> = None;
        let mut form_error: Option<gtk::Box> = None;
        walk_widgets(dialog.upcast_ref(), &mut |w| {
            if check.is_none()
                && let Some(c) = w.downcast_ref::<gtk::CheckButton>()
            {
                check = Some(c.clone());
            }
            if form_error.is_none()
                && w.has_css_class("form-error")
                && let Some(b) = w.downcast_ref::<gtk::Box>()
            {
                form_error = Some(b.clone());
            }
        });
        let check = check.expect("app row check button");
        let form_error = form_error.expect("inline form-error banner inside apps dialog");
        assert!(!check.is_active());
        assert!(!form_error.is_visible());

        let announced = crate::announce::capture_announcements(|| {
            check.set_active(true);
        });
        assert!(
            !check.is_active(),
            "checkbox should revert when on_toggle returns Err"
        );
        assert!(
            form_error.is_visible(),
            "inline FormError should be visible inside the open dialog"
        );
        assert_eq!(announced.len(), 1);
        assert_eq!(announced[0].message, "Maximum apps reached");
        assert_eq!(
            announced[0].priority,
            gtk::AccessibleAnnouncementPriority::High
        );

        dialog.close();
        ctx.window.close();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
    });
}

#[cfg(unix)]
struct MockUnlockDaemon {
    sock_path: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl MockUnlockDaemon {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(deepwork_core::protocol::Request) -> deepwork_core::protocol::Response
            + Send
            + 'static,
    {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
        };
        use std::time::Duration;

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let sock_path = std::env::temp_dir().join(format!(
            "dw-gui-unlock-test-{}-{seq}.sock",
            std::process::id(),
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock unlock socket");
        listener.set_nonblocking(true).expect("set_nonblocking");

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut line = String::new();
                        while !stop_bg.load(Ordering::Relaxed) {
                            match reader.read_line(&mut line) {
                                Ok(0) => break,
                                Ok(_) => {}
                                Err(e)
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            }
                            let req: deepwork_core::protocol::Request =
                                serde_json::from_str(&line).unwrap();
                            let resp = handler(req);
                            let mut out = serde_json::to_vec(&resp).unwrap();
                            out.push(b'\n');
                            let _ = stream.write_all(&out);
                            line.clear();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            sock_path,
            stop,
            handle: Some(handle),
        }
    }
}

#[cfg(unix)]
impl Drop for MockUnlockDaemon {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.sock_path);
    }
}

fn pump_until(mut cond: impl FnMut() -> bool, timeout: std::time::Duration) -> bool {
    let main_ctx = gtk::glib::MainContext::default();
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
        if cond() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    while main_ctx.pending() {
        main_ctx.iteration(false);
    }
    cond()
}

#[cfg(unix)]
fn make_locked_block(id: &str, name: &str, lock: LockKind, active: bool) -> BlockStatus {
    let mut b = make_block(id, name, active, true);
    b.config.lock = lock;
    b.session_locked = active;
    b.settings_locked = true;
    b
}

#[cfg(unix)]
fn submit_password_unlock(dialog: &adw::Dialog, button_label: &str) {
    let mut pw: Option<adw::PasswordEntryRow> = None;
    walk_widgets(dialog.upcast_ref(), &mut |w| {
        if pw.is_none()
            && let Some(entry) = w.downcast_ref::<adw::PasswordEntryRow>()
        {
            pw = Some(entry.clone());
        }
    });
    let pw = pw.expect("password entry in unlock dialog");
    pw.set_text("secret");
    let go =
        find_button_with_label(dialog.upcast_ref(), button_label).expect("unlock submit button");
    go.emit_clicked();
}

#[cfg(unix)]
#[test]
fn standalone_unlock_emits_non_blocking_toast_without_alert_dialog() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use deepwork_core::protocol::{Request, Response, UnlockScope};

    run_on_gtk_thread(|| {
        let initial = make_locked_block("blk-pw", "Deep Focus", LockKind::Password, true);
        let state = Arc::new(Mutex::new(initial.clone()));
        let state_bg = state.clone();
        let daemon = MockUnlockDaemon::start(move |req| match req {
            Request::Status { .. } => {
                Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
            }
            Request::Unlock { scope, .. } => {
                let mut b = state_bg.lock().unwrap();
                match scope {
                    UnlockScope::Session => b.session_locked = false,
                    UnlockScope::Settings => b.settings_locked = false,
                }
                b.locked = b.session_locked || b.settings_locked;
                Response::ok(())
            }
            _ => Response::err("unexpected request"),
        });

        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            daemon.sock_path.to_string_lossy().into_owned(),
        )));
        store.set_ui_visible(true);
        store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
        let ctx = build(&app, store, Rc::new(Cell::new(false)));
        ctx.window.present();
        assert!(pump_until(
            || ctx.window.is_mapped(),
            Duration::from_secs(2)
        ));

        let announced = crate::announce::capture_announcements(|| {
            crate::dialogs::unlock(&ctx, &initial);
            let dialog = ctx
                .window
                .visible_dialog()
                .expect("password unlock dialog should open");
            assert!(dialog.downcast_ref::<adw::AlertDialog>().is_none());
            submit_password_unlock(&dialog, "Unlock Session");
            assert!(
                pump_until(
                    || ctx.window.visible_dialog().is_none(),
                    Duration::from_secs(2)
                ),
                "unlock dialog should close without presenting a blocking AlertDialog"
            );
        });

        assert!(ctx.window.visible_dialog().is_none());
        let unlock_announcements: Vec<_> = announced
            .iter()
            .filter(|a| a.message == "Session unlocked for “Deep Focus” (5 minutes)")
            .collect();
        assert_eq!(
            unlock_announcements.len(),
            1,
            "expected exactly one session unlock toast announcement, got: {announced:?}"
        );
        assert_eq!(
            unlock_announcements[0].priority,
            gtk::AccessibleAnnouncementPriority::Medium
        );

        ctx.window.close();
        pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
    });
}

#[cfg(unix)]
#[test]
fn pause_schedule_unlock_opens_pause_dialog_for_password_and_cooldown() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use deepwork_core::protocol::{Request, Response, UnlockScope};

    run_on_gtk_thread(|| {
        for (lock, button_label) in [
            (LockKind::Password, "Unlock Settings"),
            (LockKind::Cooldown, "Confirm Settings Unlock"),
        ] {
            let mut initial = make_locked_block("blk-pause", "Deep Focus", lock, false);
            if lock == LockKind::Cooldown {
                initial.config.cooldown_minutes = 5;
                initial.cooldown_claim_until = deepwork_core::now() + 240.0;
            }
            let state = Arc::new(Mutex::new(initial.clone()));
            let state_bg = state.clone();
            let daemon = MockUnlockDaemon::start(move |req| match req {
                Request::Status { .. } => {
                    Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
                }
                Request::Unlock { scope, .. } => {
                    let mut b = state_bg.lock().unwrap();
                    match scope {
                        UnlockScope::Session => b.session_locked = false,
                        UnlockScope::Settings => b.settings_locked = false,
                    }
                    b.locked = b.session_locked || b.settings_locked;
                    b.cooldown_claim_until = 0.0;
                    Response::ok(())
                }
                _ => Response::err("unexpected request"),
            });

            let app = test_app();
            let store = Rc::new(Store::with_client(Client::new(
                daemon.sock_path.to_string_lossy().into_owned(),
            )));
            store.set_ui_visible(true);
            store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
            let ctx = build(&app, store, Rc::new(Cell::new(false)));
            ctx.window.present();
            assert!(pump_until(
                || ctx.window.is_mapped(),
                Duration::from_secs(2)
            ));

            let announced = crate::announce::capture_announcements(|| {
                crate::dialogs::pause_schedule(&ctx, &initial);
                let unlock_dialog = ctx
                    .window
                    .visible_dialog()
                    .expect("unlock dialog should open before pause_schedule");
                if lock == LockKind::Password {
                    submit_password_unlock(&unlock_dialog, button_label);
                } else {
                    let btn = find_button_with_label(unlock_dialog.upcast_ref(), button_label)
                        .expect("cooldown confirm button");
                    btn.emit_clicked();
                }
                assert!(
                    pump_until(
                        || ctx
                            .window
                            .visible_dialog()
                            .is_some_and(|d| d.title() == "Pause schedule"),
                        Duration::from_secs(2)
                    ),
                    "pause_schedule should open Pause schedule dialog after {lock:?} unlock"
                );
            });

            let visible = ctx
                .window
                .visible_dialog()
                .expect("Pause schedule dialog should remain visible");
            assert!(
                visible.downcast_ref::<adw::AlertDialog>().is_none(),
                "no blocking AlertDialog should stack over Pause schedule for {lock:?}"
            );
            assert_eq!(visible.title(), "Pause schedule");
            assert!(
                announced.iter().any(|a| {
                    a.message == "Settings unlocked for “Deep Focus” (15 minutes)"
                        && a.priority == gtk::AccessibleAnnouncementPriority::Medium
                }),
                "expected polite settings unlock toast announcement for {lock:?}, got: {announced:?}"
            );

            visible.force_close();
            ctx.window.close();
            pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
        }
    });
}

#[cfg(unix)]
#[test]
fn skip_next_schedule_unlock_avoids_alert_and_preserves_outcome_toast_order() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;

    use deepwork_core::protocol::{ErrorCode, Request, Response, UnlockScope};

    run_on_gtk_thread(|| {
        // Case 1: skip_next_schedule succeeds immediately -> unlock toast precedes skip toast and
        // no AlertDialog is shown.
        {
            let initial = make_locked_block("blk-skip", "Deep Focus", LockKind::Password, false);
            let state = Arc::new(Mutex::new(initial.clone()));
            let state_bg = state.clone();
            let skipped = Arc::new(AtomicBool::new(false));
            let skipped_bg = skipped.clone();
            let daemon = MockUnlockDaemon::start(move |req| match req {
                Request::Status { .. } => {
                    Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
                }
                Request::Unlock { scope, .. } => {
                    let mut b = state_bg.lock().unwrap();
                    match scope {
                        UnlockScope::Session => b.session_locked = false,
                        UnlockScope::Settings => b.settings_locked = false,
                    }
                    b.locked = b.session_locked || b.settings_locked;
                    Response::ok(())
                }
                Request::SkipNextSchedule { .. } => {
                    skipped_bg.store(true, Ordering::SeqCst);
                    Response::ok(())
                }
                _ => Response::err("unexpected request"),
            });

            let app = test_app();
            let store = Rc::new(Store::with_client(Client::new(
                daemon.sock_path.to_string_lossy().into_owned(),
            )));
            store.set_ui_visible(true);
            store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
            let ctx = build(&app, store, Rc::new(Cell::new(false)));
            ctx.window.present();
            assert!(pump_until(
                || ctx.window.is_mapped(),
                Duration::from_secs(2)
            ));

            let announced = crate::announce::capture_announcements(|| {
                crate::dialogs::skip_next_schedule(&ctx, &initial);
                let dialog = ctx
                    .window
                    .visible_dialog()
                    .expect("unlock dialog should open before skip_next_schedule");
                submit_password_unlock(&dialog, "Unlock Settings");
                assert!(
                    pump_until(|| skipped.load(Ordering::SeqCst), Duration::from_secs(2)),
                    "skip_next_schedule RPC should execute after unlock"
                );
                pump_until(
                    || ctx.window.visible_dialog().is_none(),
                    Duration::from_secs(1),
                );
                // Give the skip RPC callback a moment to emit its outcome toast on the main loop.
                let _ = pump_until(|| false, Duration::from_millis(50));
            });

            assert!(ctx.window.visible_dialog().is_none());
            let messages: Vec<&str> = announced.iter().map(|a| a.message.as_str()).collect();
            let unlock_idx = messages
                .iter()
                .position(|m| *m == "Settings unlocked for “Deep Focus” (15 minutes)")
                .expect("unlock toast announcement should be emitted");
            let skip_idx = messages
                .iter()
                .position(|m| *m == "Skipped next scheduled window for “Deep Focus”")
                .expect("skip outcome toast announcement should be emitted");
            assert!(
                unlock_idx < skip_idx,
                "unlock toast must precede skip outcome toast so it does not clobber the result: {messages:?}"
            );

            ctx.window.close();
            pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
        }

        // Case 2: skip_next_schedule requires exit cooldown -> confirm_action_with_cooldown opens
        // with no blocking AlertDialog stacked over it.
        {
            let initial = make_locked_block("blk-skip-cd", "Deep Focus", LockKind::Password, true);
            let state = Arc::new(Mutex::new(initial.clone()));
            let state_bg = state.clone();
            let daemon = MockUnlockDaemon::start(move |req| match req {
                Request::Status { .. } => {
                    Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
                }
                Request::Unlock { scope, .. } => {
                    let mut b = state_bg.lock().unwrap();
                    match scope {
                        UnlockScope::Session => b.session_locked = false,
                        UnlockScope::Settings => b.settings_locked = false,
                    }
                    b.locked = b.session_locked || b.settings_locked;
                    Response::ok(())
                }
                Request::SkipNextSchedule { .. } => {
                    Response::refusal(Some(ErrorCode::Cooldown), "Cooldown required")
                }
                _ => Response::ok(()),
            });

            let app = test_app();
            let store = Rc::new(Store::with_client(Client::new(
                daemon.sock_path.to_string_lossy().into_owned(),
            )));
            store.set_ui_visible(true);
            store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
            let ctx = build(&app, store, Rc::new(Cell::new(false)));
            ctx.window.present();
            assert!(pump_until(
                || ctx.window.is_mapped(),
                Duration::from_secs(2)
            ));

            crate::dialogs::skip_next_schedule(&ctx, &initial);
            let unlock_dialog = ctx
                .window
                .visible_dialog()
                .expect("unlock dialog should open");
            submit_password_unlock(&unlock_dialog, "Unlock Settings");
            assert!(
                pump_until(
                    || ctx
                        .window
                        .visible_dialog()
                        .is_some_and(|d| d.title() == "Skip next window"),
                    Duration::from_secs(2)
                ),
                "confirm_action_with_cooldown should open after unlock"
            );
            let visible = ctx.window.visible_dialog().unwrap();
            assert!(visible.downcast_ref::<adw::AlertDialog>().is_none());
            assert_eq!(visible.title(), "Skip next window");

            visible.force_close();
            ctx.window.close();
            pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
        }
    });
}

#[cfg(unix)]
#[test]
fn locked_banner_unlock_reopens_editor_with_preserved_draft_and_no_alert() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use deepwork_core::protocol::{Request, Response, UnlockScope};

    run_on_gtk_thread(|| {
        let initial = make_locked_block("blk-ed", "Deep Focus", LockKind::Password, false);
        let state = Arc::new(Mutex::new(initial.clone()));
        let state_bg = state.clone();
        let daemon = MockUnlockDaemon::start(move |req| match req {
            Request::Status { .. } => {
                Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
            }
            Request::Unlock { scope, .. } => {
                let mut b = state_bg.lock().unwrap();
                match scope {
                    UnlockScope::Session => b.session_locked = false,
                    UnlockScope::Settings => b.settings_locked = false,
                }
                b.locked = b.session_locked || b.settings_locked;
                Response::ok(())
            }
            _ => Response::err("unexpected request"),
        });

        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            daemon.sock_path.to_string_lossy().into_owned(),
        )));
        store.set_ui_visible(true);
        store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
        let ctx = build(&app, store, Rc::new(Cell::new(false)));
        ctx.window.present();
        assert!(pump_until(
            || ctx.window.is_mapped(),
            Duration::from_secs(2)
        ));

        crate::editor::open(&ctx, Some(&initial));
        let editor_page = ctx
            .blocks_nav
            .visible_page()
            .expect("editor page should be visible");
        let name_entry = find_name_entry(editor_page.upcast_ref());
        name_entry.set_text("Deep Focus Draft");

        let mut locked_banner: Option<gtk::Revealer> = None;
        walk_widgets(editor_page.upcast_ref(), &mut |w| {
            if locked_banner.is_none()
                && let Some(r) = w.downcast_ref::<gtk::Revealer>()
                && r.has_css_class("locked-banner")
            {
                locked_banner = Some(r.clone());
            }
        });
        let locked_banner = locked_banner.expect("locked banner revealer");
        assert!(locked_banner.reveals_child());
        let unlock_btn = find_button_with_label(locked_banner.upcast_ref(), "Unlock…")
            .expect("locked banner Unlock… button");

        let announced = crate::announce::capture_announcements(|| {
            unlock_btn.emit_clicked();
            let dialog = ctx
                .window
                .visible_dialog()
                .expect("password unlock dialog should open from banner");
            submit_password_unlock(&dialog, "Unlock Settings");
            assert!(
                pump_until(
                    || ctx.window.visible_dialog().is_none(),
                    Duration::from_secs(2)
                ),
                "unlock dialog should close without presenting an AlertDialog over reopened editor"
            );
        });

        assert!(ctx.window.visible_dialog().is_none());
        let reopened_page = ctx
            .blocks_nav
            .visible_page()
            .expect("reopened editor page should be visible");
        let reopened_name = find_name_entry(reopened_page.upcast_ref());
        assert_eq!(reopened_name.text().as_str(), "Deep Focus Draft");

        let mut reopened_banner_revealed = false;
        walk_widgets(reopened_page.upcast_ref(), &mut |w| {
            if let Some(r) = w.downcast_ref::<gtk::Revealer>()
                && r.has_css_class("locked-banner")
                && r.reveals_child()
            {
                reopened_banner_revealed = true;
            }
        });
        assert!(
            !reopened_banner_revealed,
            "reopened editor should be unlocked"
        );
        assert!(
            announced.iter().any(|a| {
                a.message == "Settings unlocked for “Deep Focus” (15 minutes)"
                    && a.priority == gtk::AccessibleAnnouncementPriority::Medium
            }),
            "expected polite settings unlock toast announcement, got: {announced:?}"
        );

        ctx.window.close();
        pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
    });
}

#[test]
fn non_unlockable_locks_keep_blocking_explain_alert_dialog() {
    use deepwork_core::protocol::UnlockScope;

    run_on_gtk_thread(|| {
        let now = deepwork_core::now();
        let cases = [
            (LockKind::Strict, false, "Strict lock"),
            (LockKind::Hardcore, false, "Hardcore lock"),
            (LockKind::Restart, false, "Unlocks after a restart"),
            (LockKind::None, true, "Settings are protected"),
        ];
        for (lock, protected, expected_heading) in cases {
            let mut b = make_block("blk-nonunlock", "Deep Focus", !protected, true);
            b.config.lock = lock;
            b.protected = protected;
            if protected {
                b.config.protect_until = now + 3600.0;
            }
            let (_app, _store, ctx) = build_test_ctx(vec![b.clone()]);
            let scope = if protected {
                UnlockScope::Settings
            } else {
                UnlockScope::Session
            };
            crate::dialogs::unlock_then(&ctx, &b, scope, Rc::new(|| {}));
            let dialog = ctx
                .window
                .visible_dialog()
                .expect("non-unlockable lock should present explain AlertDialog");
            let alert = dialog
                .downcast::<adw::AlertDialog>()
                .expect("non-unlockable lock dialog should remain an AlertDialog");
            assert_eq!(alert.heading().as_deref(), Some(expected_heading));
            alert.force_close();
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "benchmark"]
fn bench_app_chooser_and_rule_sync() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        let make_entry = |i: usize| crate::apps::AppEntry {
            name: format!("App {i:03}"),
            icon: crate::apps::LazyIcon::from_bgra(32, 32, vec![128u8; 32 * 32 * 4]),
            rules: vec![format!("app-{i:03}")],
            allow_path: Some(format!("/usr/bin/app-{i:03}")),
            detail: format!("app-{i:03}"),
        };
        let installed: Vec<_> = (0..500).map(make_entry).collect();
        let running: Vec<_> = (0..50).map(make_entry).collect();
        let initial_selected: Vec<String> = (100..300).map(|i| format!("app-{i:03}")).collect();

        // 1. Benchmark opening the dialog with 500 installed + 50 running apps.
        let state = Rc::new(std::cell::RefCell::new(initial_selected.clone()));
        let state_cb = state.clone();
        let t_open = std::time::Instant::now();
        let dialog = crate::dialogs::choose_app_with_lists(
            &ctx,
            &installed,
            &running,
            deepwork_core::model::AppMode::Block,
            initial_selected.clone(),
            vec![],
            move |entry, active| {
                let mut list = state_cb.borrow_mut();
                if active {
                    for r in &entry.rules {
                        if !list.iter().any(|x| x.eq_ignore_ascii_case(r)) {
                            list.push(r.clone());
                        }
                    }
                } else {
                    list.retain(|x| !entry.rules.iter().any(|r| x.eq_ignore_ascii_case(r)));
                }
                Ok(list.clone())
            },
        );
        let open_elapsed = t_open.elapsed();

        // Collect first 50 checkboxes in the Installed tab.
        let mut stack: Option<adw::ViewStack> = None;
        walk_widgets(dialog.upcast_ref(), &mut |w| {
            if stack.is_none()
                && let Some(st) = w.downcast_ref::<adw::ViewStack>()
            {
                stack = Some(st.clone());
            }
        });
        let stack = stack.expect("view stack");
        let installed_page = stack.child_by_name("installed").expect("installed page");
        let mut checks = Vec::new();
        walk_widgets(installed_page.upcast_ref(), &mut |w| {
            if checks.len() < 50
                && let Some(c) = w.downcast_ref::<gtk::CheckButton>()
            {
                checks.push(c.clone());
            }
        });
        assert_eq!(checks.len(), 50);

        // 2. Benchmark 50 checkbox toggles.
        let t_toggles = std::time::Instant::now();
        for c in &checks {
            c.set_active(!c.is_active());
        }
        let toggles_elapsed = t_toggles.elapsed();
        dialog.force_close();

        // 3. Benchmark rendering 200 rules against 500 installed apps in the editor.
        let mut block = make_block("blk-bench", "Bench Block", false, false);
        block.config.apps = initial_selected;
        ctx.go("focus");
        let (tx, rx) = async_channel::bounded(1);
        crate::editor::open_with_pending_apps(&ctx, Some(&block), rx);
        let snapshot: Vec<_> = (0..500)
            .map(|i| crate::platform::gio_apps::CachedApp {
                name: format!("App {i:03}"),
                icon: None,
                rules: vec![format!("app-{i:03}")],
                allow_path: Some(format!("/usr/bin/app-{i:03}")),
                detail: format!("app-{i:03}"),
            })
            .collect();
        let t_render = std::time::Instant::now();
        let _ = tx.send_blocking(snapshot);
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
        let render_elapsed = t_render.elapsed();
        ctx.blocks_nav.pop();

        println!(
            "BENCH open_500={:?} toggles_50={:?} render_200x500={:?}",
            open_elapsed, toggles_elapsed, render_elapsed
        );
    });
}

#[test]
fn choose_app_paginates_500_entries_defers_icons_and_preserves_sync() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        ctx.window.present();
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let make_entry = |i: usize| crate::apps::AppEntry {
            name: format!("App {i:03}"),
            icon: crate::apps::LazyIcon::from_bgra(16, 16, vec![255u8; 16 * 16 * 4]),
            rules: if i == 1 {
                vec!["multi-a".into(), "multi-b".into()]
            } else {
                vec![format!("app-{i:03}")]
            },
            allow_path: None,
            detail: format!("app-{i:03}"),
        };
        let installed: Vec<_> = (0..500).map(make_entry).collect();
        let running = vec![make_entry(0), make_entry(1), make_entry(2)];

        // Rule `app-000` is in both `fixed` and `selected` (locked).
        let state = Rc::new(std::cell::RefCell::new(vec!["app-000".to_string()]));
        let state_cb = state.clone();
        let dialog = crate::dialogs::choose_app_with_lists(
            &ctx,
            &installed,
            &running,
            deepwork_core::model::AppMode::Block,
            vec!["app-000".into()],
            vec!["app-000".into()],
            move |entry, active| {
                let mut list = state_cb.borrow_mut();
                if active {
                    for r in &entry.rules {
                        if !list.iter().any(|x| x.eq_ignore_ascii_case(r)) {
                            list.push(r.clone());
                        }
                    }
                } else {
                    list.retain(|x| !entry.rules.iter().any(|r| x.eq_ignore_ascii_case(r)));
                }
                Ok(list.clone())
            },
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !dialog.is_mapped() && std::time::Instant::now() < deadline {
            main_ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dialog.is_mapped(), "choose_app dialog should map");

        let mut search: Option<gtk::SearchEntry> = None;
        let mut stack: Option<adw::ViewStack> = None;
        walk_widgets(dialog.upcast_ref(), &mut |w| {
            if search.is_none()
                && let Some(s) = w.downcast_ref::<gtk::SearchEntry>()
            {
                search = Some(s.clone());
            }
            if stack.is_none()
                && let Some(st) = w.downcast_ref::<adw::ViewStack>()
            {
                stack = Some(st.clone());
            }
        });
        let search = search.expect("search entry");
        let stack = stack.expect("view stack");

        let find_tab_list = |tab: &str| -> (gtk::ScrolledWindow, gtk::ListBox) {
            let page = stack.child_by_name(tab).expect("tab page");
            let mut sw = None;
            let mut lb = None;
            walk_widgets(page.upcast_ref(), &mut |w| {
                if sw.is_none()
                    && let Some(s) = w.downcast_ref::<gtk::ScrolledWindow>()
                {
                    sw = Some(s.clone());
                }
                if lb.is_none()
                    && let Some(l) = w.downcast_ref::<gtk::ListBox>()
                {
                    lb = Some(l.clone());
                }
            });
            (sw.expect("scrolled window"), lb.expect("listbox"))
        };

        let count_action_rows = |list: &gtk::ListBox| -> usize {
            let mut count = 0;
            let mut i = 0;
            while let Some(row) = list.row_at_index(i) {
                if row.is::<adw::ActionRow>() {
                    count += 1;
                }
                i += 1;
            }
            count
        };

        let find_row_check =
            |list: &gtk::ListBox, title: &str| -> Option<(adw::ActionRow, gtk::CheckButton)> {
                let mut i = 0;
                while let Some(row) = list.row_at_index(i) {
                    if let Ok(action) = row.downcast::<adw::ActionRow>()
                        && action.title().as_str() == title
                    {
                        let check = action
                            .activatable_widget()
                            .and_then(|w| w.downcast::<gtk::CheckButton>().ok())
                            .expect("check button suffix");
                        return Some((action, check));
                    }
                    i += 1;
                }
                None
            };

        let (installed_sw, installed_list) = find_tab_list("installed");
        let (_running_sw, running_list) = find_tab_list("running");

        // 1. Only the first page (50 rows) is materialized initially, and off-screen icons stay unresolved.
        assert_eq!(count_action_rows(&installed_list), 50);
        let first_row = installed_list
            .row_at_index(0)
            .expect("first materialized row");
        let row_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !first_row.is_mapped() && std::time::Instant::now() < row_deadline {
            main_ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(first_row.is_mapped(), "first page-1 row should be mapped");
        assert!(
            installed[0].icon.is_resolved(),
            "mapped page-1 icon should resolve"
        );
        assert!(
            installed[50..].iter().all(|e| !e.icon.is_resolved()),
            "off-screen entries must not resolve LazyIcon eagerly"
        );

        // 2. Locked rule in both `fixed` and `selected` stays checked and insensitive.
        let (locked_row, locked_check) =
            find_row_check(&installed_list, "App 000").expect("App 000 row");
        assert!(locked_check.is_active());
        assert!(!locked_check.is_sensitive());
        assert!(
            locked_row
                .tooltip_text()
                .is_some_and(|t| t.contains("locked"))
        );

        // 3. Multi-rule AppEntry toggles sync across Installed and Running tabs.
        let (_m_inst_row, m_inst_check) =
            find_row_check(&installed_list, "App 001").expect("App 001 installed");
        let (_m_run_row, m_run_check) =
            find_row_check(&running_list, "App 001").expect("App 001 running");
        assert!(!m_inst_check.is_active());
        assert!(!m_run_check.is_active());
        m_inst_check.set_active(true);
        assert!(m_run_check.is_active());
        assert!(state.borrow().iter().any(|r| r == "multi-a"));
        assert!(state.borrow().iter().any(|r| r == "multi-b"));
        m_run_check.set_active(false);
        assert!(!m_inst_check.is_active());
        assert!(!state.borrow().iter().any(|r| r == "multi-a"));
        assert!(!state.borrow().iter().any(|r| r == "multi-b"));

        // 4. Activating the Show more row appends page 2, and edge-reached appends page 3.
        let more_row = find_row_by_key(installed_list.upcast_ref(), "__more__")
            .and_then(|r| r.downcast::<adw::ButtonRow>().ok())
            .expect("Show more row exists");
        more_row.emit_by_name::<()>("activated", &[]);
        assert_eq!(count_action_rows(&installed_list), 100);
        assert!(
            installed[100..].iter().all(|e| !e.icon.is_resolved()),
            "entries beyond page 2 remain unresolved"
        );

        installed_sw.emit_by_name::<()>("edge-reached", &[&gtk::PositionType::Bottom]);
        assert_eq!(count_action_rows(&installed_list), 150);

        // 5. Searching finds entries beyond materialized pages, and clearing restores page 1.
        search.set_text("App 499");
        search.emit_by_name::<()>("search-changed", &[]);
        assert_eq!(count_action_rows(&installed_list), 1);
        assert!(find_row_check(&installed_list, "App 499").is_some());

        search.set_text("");
        search.emit_by_name::<()>("search-changed", &[]);
        assert_eq!(count_action_rows(&installed_list), 50);

        dialog.force_close();
        ctx.window.close();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn editor_choose_app_updates_app_rows_incrementally() {
    run_on_gtk_thread(|| {
        let mut block = make_block("blk-inc-apps", "Incremental Apps", false, false);
        block.config.apps = vec!["existing-app".into()];
        let (_app, _store, ctx) = build_test_ctx(vec![block.clone()]);
        ctx.go("focus");
        let (tx, rx) = async_channel::bounded(1);
        crate::editor::open_with_pending_apps(&ctx, Some(&block), rx);

        let snapshot = vec![
            crate::platform::gio_apps::CachedApp {
                name: "Existing App".into(),
                icon: None,
                rules: vec!["existing-app".into()],
                allow_path: None,
                detail: "existing-app".into(),
            },
            crate::platform::gio_apps::CachedApp {
                name: "Multi Rule App".into(),
                icon: None,
                rules: vec!["rule-one".into(), "rule-two".into()],
                allow_path: None,
                detail: "rule-one, rule-two".into(),
            },
        ];
        let _ = tx.send_blocking(snapshot);
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let page = ctx.blocks_nav.visible_page().expect("editor page");
        let root = page.upcast_ref::<gtk::Widget>();
        let apps_group = find_preferences_group_by_title_prefix(root, "Applications")
            .expect("apps preferences group");
        assert_eq!(apps_group.title().as_str(), "Applications (1)");
        assert_eq!(list_row_keys_in_group(&apps_group), vec!["existing-app"]);

        // Open Choose apps from the editor header suffix button.
        let mut choose_btn: Option<gtk::Button> = None;
        walk_widgets(apps_group.upcast_ref(), &mut |w| {
            if choose_btn.is_none()
                && let Some(btn) = w.downcast_ref::<gtk::Button>()
                && let Some(child) = btn.child()
                && let Some(content) = child.downcast_ref::<adw::ButtonContent>()
                && content.label().as_str() == "Choose apps"
            {
                choose_btn = Some(btn.clone());
            }
        });
        choose_btn.expect("Choose apps button").emit_clicked();

        let dialog = ctx
            .window
            .visible_dialog()
            .expect("choose_app dialog presented");
        let mut multi_check: Option<gtk::CheckButton> = None;
        walk_widgets(dialog.upcast_ref(), &mut |w| {
            if multi_check.is_none()
                && let Some(action) = w.downcast_ref::<adw::ActionRow>()
                && action.title().as_str() == "Multi Rule App"
            {
                multi_check = action
                    .activatable_widget()
                    .and_then(|aw| aw.downcast::<gtk::CheckButton>().ok());
            }
        });
        let multi_check = multi_check.expect("Multi Rule App check button");

        // Checking prepends both rules in exact reverse-config order (rule-two on top, then rule-one).
        multi_check.set_active(true);
        assert_eq!(apps_group.title().as_str(), "Applications (3)");
        assert_eq!(
            list_row_keys_in_group(&apps_group),
            vec!["rule-two", "rule-one", "existing-app"]
        );

        // Unchecking removes both rules incrementally and restores the previous row list and title.
        multi_check.set_active(false);
        assert_eq!(apps_group.title().as_str(), "Applications (1)");
        assert_eq!(list_row_keys_in_group(&apps_group), vec!["existing-app"]);

        dialog.force_close();
        ctx.blocks_nav.pop();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn editor_choose_app_refreshes_usage_limit_controls_incrementally() {
    run_on_gtk_thread(|| {
        fn usage_limit_widgets(
            root: &gtk::Widget,
        ) -> (adw::SwitchRow, adw::SpinRow, adw::ComboRow, adw::ActionRow) {
            let usage_group = find_preferences_group_by_title_prefix(root, "Usage limit")
                .expect("Daily usage limit group");
            let mut usage_switch = None;
            let mut usage_minutes = None;
            let mut usage_period = None;
            let mut usage_notice = None;
            walk_widgets(usage_group.upcast_ref(), &mut |w| {
                if usage_switch.is_none()
                    && let Some(sw) = w.downcast_ref::<adw::SwitchRow>()
                    && sw.title() == "Block after a usage limit"
                {
                    usage_switch = Some(sw.clone());
                } else if usage_minutes.is_none()
                    && let Some(sp) = w.downcast_ref::<adw::SpinRow>()
                    && sp.title() == "Allowed time (minutes)"
                {
                    usage_minutes = Some(sp.clone());
                } else if usage_period.is_none()
                    && let Some(cb) = w.downcast_ref::<adw::ComboRow>()
                    && cb.title() == "Reset period"
                {
                    usage_period = Some(cb.clone());
                } else if usage_notice.is_none()
                    && let Some(row) = w.downcast_ref::<adw::ActionRow>()
                    && !row.is::<adw::SwitchRow>()
                    && !row.is::<adw::SpinRow>()
                    && !row.is::<adw::ComboRow>()
                {
                    usage_notice = Some(row.clone());
                }
            });
            (
                usage_switch.expect("usage limit switch"),
                usage_minutes.expect("allowed time spinner"),
                usage_period.expect("Reset period selector"),
                usage_notice.expect("usage notice row"),
            )
        }

        fn open_choose_apps_dialog(
            ctx: &Rc<Ctx>,
            apps_group: &adw::PreferencesGroup,
        ) -> adw::Dialog {
            let mut choose_btn: Option<gtk::Button> = None;
            walk_widgets(apps_group.upcast_ref(), &mut |w| {
                if choose_btn.is_none()
                    && let Some(btn) = w.downcast_ref::<gtk::Button>()
                    && let Some(child) = btn.child()
                    && let Some(content) = child.downcast_ref::<adw::ButtonContent>()
                    && content.label().as_str() == "Choose apps"
                {
                    choose_btn = Some(btn.clone());
                }
            });
            choose_btn.expect("Choose apps button").emit_clicked();
            ctx.window
                .visible_dialog()
                .expect("choose_app dialog presented")
        }

        fn find_app_check(dialog: &adw::Dialog, app_name: &str) -> gtk::CheckButton {
            let mut check = None;
            walk_widgets(dialog.upcast_ref(), &mut |w| {
                if check.is_none()
                    && let Some(action) = w.downcast_ref::<adw::ActionRow>()
                    && action.title().as_str() == app_name
                {
                    check = action
                        .activatable_widget()
                        .and_then(|aw| aw.downcast::<gtk::CheckButton>().ok());
                }
            });
            check.expect("app check button")
        }

        let is_visible = |w: &gtk::Widget| w.property::<bool>("visible");
        let snapshot = vec![
            crate::platform::gio_apps::CachedApp {
                name: "Discord".into(),
                icon: None,
                rules: vec!["discord".into()],
                allow_path: None,
                detail: "discord".into(),
            },
            crate::platform::gio_apps::CachedApp {
                name: "Steam".into(),
                icon: None,
                rules: vec!["steam".into()],
                allow_path: None,
                detail: "steam".into(),
            },
        ];

        // 1. New empty block: checking an app via Choose apps enables Daily usage limit
        //    and hides the empty-rules notice; unchecking the last app disables an active switch.
        let (_app, store, ctx) = build_test_ctx(vec![]);
        ctx.go("focus");
        let (tx, rx) = async_channel::bounded(1);
        crate::editor::open_with_pending_apps(&ctx, None, rx);
        let _ = tx.send_blocking(snapshot.clone());
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let page = ctx.blocks_nav.visible_page().expect("editor page");
        let root = page.upcast_ref::<gtk::Widget>();
        let apps_group = find_preferences_group_by_title_prefix(root, "Applications")
            .expect("apps preferences group");
        let (usage_switch, usage_minutes, usage_period, usage_notice) = usage_limit_widgets(root);

        assert!(!usage_switch.is_sensitive());
        assert!(!usage_switch.is_active());
        assert!(is_visible(usage_notice.upcast_ref()));
        assert_eq!(usage_notice.title().as_str(), "Add a rule to track usage");

        let dialog = open_choose_apps_dialog(&ctx, &apps_group);
        let discord_check = find_app_check(&dialog, "Discord");

        discord_check.set_active(true);
        assert_eq!(list_row_keys_in_group(&apps_group), vec!["discord"]);
        assert!(usage_switch.is_sensitive());
        assert!(!is_visible(usage_notice.upcast_ref()));

        usage_switch.set_active(true);
        assert!(usage_switch.is_active());
        assert!(is_visible(usage_minutes.upcast_ref()));
        assert!(is_visible(usage_period.upcast_ref()));

        discord_check.set_active(false);
        assert!(list_row_keys_in_group(&apps_group).is_empty());
        assert!(!usage_switch.is_active());
        assert!(!usage_switch.is_sensitive());
        assert!(!is_visible(usage_minutes.upcast_ref()));
        assert!(!is_visible(usage_period.upcast_ref()));
        assert!(is_visible(usage_notice.upcast_ref()));
        assert_eq!(usage_notice.title().as_str(), "Add a rule to track usage");

        dialog.force_close();
        ctx.blocks_nav.pop();

        // 2. Persisted block with an existing usage limit keeps the switch active and sensitive
        //    when its only app is unchecked via Choose apps.
        let mut persisted = make_block("blk-persisted-usage", "Persisted Usage", false, false);
        persisted.config.websites.clear();
        persisted.config.apps = vec!["discord".into()];
        persisted.config.usage_limit_enabled = true;
        persisted.config.usage_limit_minutes = 30;
        store.set_status(Ok(make_status(2, vec![persisted.clone()])), false);

        let (tx, rx) = async_channel::bounded(1);
        crate::editor::open_with_pending_apps(&ctx, Some(&persisted), rx);
        let _ = tx.send_blocking(snapshot.clone());
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let page = ctx
            .blocks_nav
            .visible_page()
            .expect("persisted editor page");
        let root = page.upcast_ref::<gtk::Widget>();
        let apps_group = find_preferences_group_by_title_prefix(root, "Applications")
            .expect("apps preferences group");
        let (usage_switch, usage_minutes, _usage_period, usage_notice) = usage_limit_widgets(root);
        assert!(usage_switch.is_active());
        assert!(usage_switch.is_sensitive());

        let dialog = open_choose_apps_dialog(&ctx, &apps_group);
        let discord_check = find_app_check(&dialog, "Discord");
        discord_check.set_active(false);
        assert!(list_row_keys_in_group(&apps_group).is_empty());
        assert!(usage_switch.is_active());
        assert!(usage_switch.is_sensitive());
        assert!(is_visible(usage_minutes.upcast_ref()));
        assert!(is_visible(usage_notice.upcast_ref()));
        assert_eq!(usage_notice.title().as_str(), "Add a rule to track usage");

        dialog.force_close();
        ctx.blocks_nav.pop();

        // 3. Locked persisted block with an existing usage limit keeps the switch active
        //    and insensitive when another app is toggled via Choose apps.
        persisted.settings_locked = true;
        store.set_status(Ok(make_status(3, vec![persisted.clone()])), false);

        let (tx, rx) = async_channel::bounded(1);
        crate::editor::open_with_pending_apps(&ctx, Some(&persisted), rx);
        let _ = tx.send_blocking(snapshot);
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let page = ctx.blocks_nav.visible_page().expect("locked editor page");
        let root = page.upcast_ref::<gtk::Widget>();
        let apps_group = find_preferences_group_by_title_prefix(root, "Applications")
            .expect("apps preferences group");
        let (usage_switch, _usage_minutes, _usage_period, _usage_notice) =
            usage_limit_widgets(root);
        assert!(usage_switch.is_active());
        assert!(!usage_switch.is_sensitive());

        let dialog = open_choose_apps_dialog(&ctx, &apps_group);
        let steam_check = find_app_check(&dialog, "Steam");
        steam_check.set_active(true);
        assert_eq!(
            list_row_keys_in_group(&apps_group),
            vec!["steam", "discord"]
        );
        assert!(usage_switch.is_active());
        assert!(!usage_switch.is_sensitive());

        dialog.force_close();
        ctx.blocks_nav.pop();
    });
}

#[test]
fn stats_page_custom_date_range_error_uses_form_error_widget() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        ctx.go("stats");
        let stats_page = find_stack_page(ctx.window.upcast_ref(), "stats")
            .expect("stats page should exist in stack");

        // Find the Date range dropdown and switch to Custom range (index 5).
        let mut dropdowns = Vec::new();
        walk_widgets(&stats_page, &mut |w| {
            if let Some(dd) = w.downcast_ref::<gtk::DropDown>() {
                dropdowns.push(dd.clone());
            }
        });
        let range_dd = dropdowns
            .into_iter()
            .find(|dd| dd.selected() == 1)
            .expect("expected date-range dropdown defaulting to Last 14 days");
        range_dd.set_selected(5);

        // Locate start_entry (first gtk::Entry in custom date row) and Apply button.
        let mut entries = Vec::new();
        walk_widgets(&stats_page, &mut |w| {
            if let Some(entry) = w.downcast_ref::<gtk::Entry>() {
                entries.push(entry.clone());
            }
        });
        assert!(entries.len() >= 2, "expected start and end date entries");
        let start_entry = &entries[0];
        let apply_btn =
            find_button_with_label(&stats_page, "Apply").expect("expected Apply button");

        // Enter an invalid date and click Apply.
        start_entry.set_text("not-a-date");
        apply_btn.emit_clicked();

        // FormError container (.form-error) should be visible and bound to start_entry.
        let mut form_errors = Vec::new();
        walk_widgets(&stats_page, &mut |w| {
            if w.has_css_class("form-error") {
                form_errors.push(w.clone());
            }
        });
        assert!(
            form_errors.iter().any(|w| w.get_visible()),
            "expected FormError (.form-error) container to be visible on invalid custom date"
        );
        assert!(
            start_entry.has_css_class("error"),
            "expected start_entry to get .error class from FormError"
        );
        assert!(
            gtk::test_accessible_has_relation(
                start_entry
                    .upcast_ref::<gtk::Widget>()
                    .upcast_ref::<gtk::Accessible>(),
                gtk::AccessibleRelation::ErrorMessage,
            ),
            "expected start_entry to expose AccessibleRelation::ErrorMessage"
        );

        // Switching back to a preset clears FormError.
        range_dd.set_selected(1);
        assert!(
            !start_entry.has_css_class("error"),
            "switching away from Custom range should clear FormError"
        );
        assert!(
            form_errors.iter().all(|w| !w.get_visible()),
            "switching away from Custom range should hide FormError container"
        );
    });
}

#[test]
fn stats_page_stats_version_bump_updates_summary_tiles() {
    use deepwork_core::model::today_key;
    use deepwork_core::protocol::{DayStats, Stats};

    run_on_gtk_thread(|| {
        let (_app, store, ctx) = build_test_ctx(vec![]);
        ctx.go("stats");
        let stats_page = find_stack_page(ctx.window.upcast_ref(), "stats")
            .expect("stats page should exist in stack");

        let today = today_key(deepwork_core::now());
        let mut stats_v1 = Stats::new();
        stats_v1.insert(
            today.clone(),
            DayStats {
                focus_seconds: 1800.0, // 30m
                ..Default::default()
            },
        );
        store.set_stats(stats_v1);
        let v1 = store.stats_version();

        let has_label = |text: &str| {
            let mut found = false;
            walk_widgets(&stats_page, &mut |w| {
                if let Some(lbl) = w.downcast_ref::<gtk::Label>()
                    && lbl.label().as_str() == text
                {
                    found = true;
                }
            });
            found
        };
        assert!(has_label("30m"), "expected initial 30m summary tile");

        let mut stats_v2 = Stats::new();
        stats_v2.insert(
            today,
            DayStats {
                focus_seconds: 3600.0, // 1h
                ..Default::default()
            },
        );
        store.set_stats(stats_v2);
        assert!(
            store.stats_version() > v1,
            "stats_version should increment when focus_seconds changes"
        );
        assert!(
            has_label("1h"),
            "expected summary tile to update to 1h after stats_version bump"
        );
    });
}

#[test]
fn stats_custom_date_range_labels_hint_and_form_error() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        ctx.go("stats");
        let stats_page = find_stack_page(ctx.window.upcast_ref(), "stats")
            .expect("stats stack page should exist");

        let mut range_dropdown = None;
        walk_widgets(&stats_page, &mut |w| {
            if range_dropdown.is_none()
                && let Some(dd) = w.downcast_ref::<gtk::DropDown>()
                && let Some(model) = dd.model().and_downcast::<gtk::StringList>()
                && model.string(5).as_deref() == Some("Custom range")
            {
                range_dropdown = Some(dd.clone());
            }
        });
        let range_dropdown = range_dropdown.expect("date range dropdown should exist");
        range_dropdown.set_selected(5);

        let mut start_label = None;
        let mut end_label = None;
        let mut format_hint = None;
        let mut entries = Vec::new();
        let mut form_error_box = None;
        walk_widgets(&stats_page, &mut |w| {
            if let Some(lbl) = w.downcast_ref::<gtk::Label>() {
                match lbl.label().as_str() {
                    "Start date" => start_label = Some(lbl.clone()),
                    "End date" => end_label = Some(lbl.clone()),
                    "Format: YYYY-MM-DD" => format_hint = Some(lbl.clone()),
                    _ => {}
                }
            } else if let Some(entry) = w.downcast_ref::<gtk::Entry>()
                && entry.placeholder_text().as_deref() == Some("YYYY-MM-DD")
            {
                entries.push(entry.clone());
            } else if let Some(b) = w.downcast_ref::<gtk::Box>()
                && b.has_css_class("form-error")
            {
                form_error_box = Some(b.clone());
            }
        });

        let start_label = start_label.expect("visible Start date label should exist");
        let end_label = end_label.expect("visible End date label should exist");
        let format_hint = format_hint.expect("visible Format: YYYY-MM-DD hint should exist");
        assert!(start_label.get_visible());
        assert!(end_label.get_visible());
        assert!(format_hint.get_visible());
        assert_eq!(entries.len(), 2, "expected start and end date entries");
        let start_entry = &entries[0];
        let end_entry = &entries[1];
        assert!(!start_entry.text().is_empty(), "start date is pre-filled");
        assert!(!end_entry.text().is_empty(), "end date is pre-filled");
        for entry in [start_entry, end_entry] {
            let acc = entry.upcast_ref::<gtk::Accessible>();
            assert!(gtk::test_accessible_has_relation(
                acc,
                gtk::AccessibleRelation::LabelledBy
            ));
            assert!(gtk::test_accessible_has_relation(
                acc,
                gtk::AccessibleRelation::DescribedBy
            ));
        }

        let apply_btn = find_button_with_label(&stats_page, "Apply")
            .expect("Apply button should exist in custom date range");
        let form_error_box = form_error_box.expect("FormError container should exist");
        assert!(!form_error_box.get_visible());

        // Invalid end date marks end_entry invalid and links ErrorMessage.
        end_entry.set_text("not-a-date");
        apply_btn.emit_clicked();
        assert!(form_error_box.get_visible());
        assert!(end_entry.has_css_class("error"));
        assert!(!start_entry.has_css_class("error"));
        assert!(gtk::test_accessible_has_state(
            end_entry.upcast_ref::<gtk::Accessible>(),
            gtk::AccessibleState::Invalid
        ));
        assert!(gtk::test_accessible_has_relation(
            end_entry.upcast_ref::<gtk::Accessible>(),
            gtk::AccessibleRelation::ErrorMessage
        ));

        // Editing end_entry automatically clears FormError.
        end_entry.set_text("2026-12-16");
        assert!(!form_error_box.get_visible());
        assert!(!end_entry.has_css_class("error"));

        // Invalid start date marks start_entry invalid; switching preset clears it.
        start_entry.set_text("bad-start");
        apply_btn.emit_clicked();
        assert!(form_error_box.get_visible());
        assert!(start_entry.has_css_class("error"));
        assert!(!end_entry.has_css_class("error"));

        range_dropdown.set_selected(1);
        assert!(!form_error_box.get_visible());
        assert!(!start_entry.has_css_class("error"));
    });
}

#[test]
fn stats_export_dialog_restores_focus_to_export_button() {
    use std::time::Duration;

    if !crate::util::tests::has_display() {
        return;
    }
    run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        ctx.go("stats");
        ctx.window.present();
        pump_until(|| ctx.window.is_visible(), Duration::from_secs(1));

        let stats_page = find_stack_page(ctx.window.upcast_ref(), "stats")
            .expect("stats stack page should exist");
        let mut export_btn = None;
        walk_widgets(&stats_page, &mut |w| {
            if export_btn.is_none()
                && let Some(btn) = w.downcast_ref::<gtk::Button>()
                && btn.tooltip_text().as_deref() == Some("Export")
            {
                export_btn = Some(btn.clone());
            }
        });
        let export_btn = export_btn.expect("Export button should exist in stats header");
        assert!(export_btn.grab_focus());
        pump_until(
            || crate::util::has_focus_within(&export_btn),
            Duration::from_secs(1),
        );

        export_btn.emit_clicked();
        let alert = ctx
            .window
            .visible_dialog()
            .and_downcast::<adw::AlertDialog>()
            .expect("Export Statistics AlertDialog should be presented");
        assert_eq!(alert.heading().as_deref(), Some("Export Statistics"));

        alert.force_close();
        pump_until(
            || ctx.window.visible_dialog().is_none() && crate::util::has_focus_within(&export_btn),
            Duration::from_secs(2),
        );
        assert!(
            crate::util::has_focus_within(&export_btn),
            "closing Export dialog should restore focus to the Export button"
        );

        ctx.window.close();
        pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
    });
}

#[test]
fn stats_history_focus_preservation_and_note_editor_a11y() {
    use std::time::Duration;

    use deepwork_core::protocol::{SessionRecord, SessionTrigger};

    use crate::pages::stats::history::SessionHistorySection;
    use crate::util::AsyncFocusGuard;
    use crate::util::tests::assert_accessible_label;

    if !crate::util::tests::has_display() {
        return;
    }
    run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        let history = SessionHistorySection::new_for_test(&ctx);
        ctx.window.set_content(Some(history.test_widget()));
        ctx.window.present();
        pump_until(|| ctx.window.is_visible(), Duration::from_secs(1));

        let make_rec = |id: &str, name: &str, note: &str| SessionRecord {
            id: id.into(),
            block_id: format!("blk-{id}"),
            block_name: name.into(),
            trigger: SessionTrigger::Manual,
            start_ts: 1_797_422_400.0,
            end_ts: Some(1_797_424_200.0),
            focus_seconds: 1800.0,
            blocked_count: 1,
            note: note.into(),
        };

        history.apply_test_page(
            vec![
                make_rec("s1", "Deep Work", ""),
                make_rec("s2", "Writing", "Drafted intro"),
            ],
            3,
            true,
            false,
            None,
        );
        pump_until(
            || history.test_load_more().is_visible(),
            Duration::from_secs(1),
        );

        // Verify row keys and edit-note button accessible labels.
        let row1 = find_row_by_key(history.test_list().upcast_ref(), "s1")
            .expect("row s1 should be tagged with set_row_key");
        let mut edit_btn_1 = None;
        let mut cancel_btn_1 = None;
        let mut entry_1 = None;
        walk_widgets(row1.upcast_ref(), &mut |w| {
            if w.widget_name().as_str() == "dw-ctrl:edit-note"
                && let Some(b) = w.downcast_ref::<gtk::Button>()
            {
                edit_btn_1 = Some(b.clone());
            } else if let Some(b) = w.downcast_ref::<gtk::Button>()
                && b.label().as_deref() == Some("Cancel")
            {
                cancel_btn_1 = Some(b.clone());
            } else if let Some(e) = w.downcast_ref::<gtk::Entry>() {
                entry_1 = Some(e.clone());
            }
        });
        let edit_btn_1 = edit_btn_1.expect("edit_btn should be tagged with dw-ctrl:edit-note");
        let cancel_btn_1 = cancel_btn_1.expect("Cancel button should exist in inline editor");
        let entry_1 = entry_1.expect("Note entry should exist in inline editor");
        assert_eq!(edit_btn_1.tooltip_text().as_deref(), Some("Add note"));
        assert_accessible_label(&edit_btn_1, "Add note for Deep Work");

        // Opening inline editor focuses entry; Cancel hides it and returns focus to edit_btn.
        edit_btn_1.emit_clicked();
        pump_until(
            || crate::util::has_focus_within(&entry_1),
            Duration::from_secs(1),
        );
        assert!(crate::util::has_focus_within(&entry_1));

        cancel_btn_1.emit_clicked();
        pump_until(
            || crate::util::has_focus_within(&edit_btn_1),
            Duration::from_secs(1),
        );
        assert!(crate::util::has_focus_within(&edit_btn_1));

        // Load more focus preservation: stays on load_more when has_more remains true.
        let load_more = history.test_load_more();
        assert!(load_more.grab_focus());
        pump_until(
            || crate::util::has_focus_within(load_more),
            Duration::from_secs(1),
        );
        let guard = AsyncFocusGuard::capture(load_more);
        load_more.set_sensitive(false);
        history.apply_test_page(
            vec![
                make_rec("s1", "Deep Work", ""),
                make_rec("s2", "Writing", "Drafted intro"),
            ],
            3,
            true,
            true,
            Some(&guard),
        );
        pump_until(
            || crate::util::has_focus_within(load_more),
            Duration::from_secs(1),
        );
        assert!(crate::util::has_focus_within(load_more));

        // When pagination ends (has_more = false), focus moves into the list instead of dropping.
        let guard = AsyncFocusGuard::capture(load_more);
        load_more.set_sensitive(false);
        history.apply_test_page(
            vec![
                make_rec("s1", "Deep Work", ""),
                make_rec("s2", "Writing", "Drafted intro"),
            ],
            2,
            false,
            true,
            Some(&guard),
        );
        pump_until(
            || crate::util::has_focus_within(history.test_list()),
            Duration::from_secs(1),
        );
        assert!(crate::util::has_focus_within(history.test_list()));

        // Rebuilding to an empty list moves focus to the search entry.
        history.apply_test_page(vec![], 0, false, true, None);
        pump_until(
            || crate::util::has_focus_within(history.test_search()),
            Duration::from_secs(1),
        );
        assert!(crate::util::has_focus_within(history.test_search()));

        ctx.window.close();
        pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
    });
}

#[test]
fn editor_window_titles_group_hides_when_unsupported_and_empty_and_after_removing_last_rule() {
    run_on_gtk_thread(|| {
        let is_group_visible = |g: &adw::PreferencesGroup| g.property::<bool>("visible");
        let mut wayland_caps = Capabilities::all("Linux");
        wayland_caps.window_titles = false;

        // 1. Unsupported platform (Wayland) with no window title rules hides the group.
        let (_app, store, ctx) = build_test_ctx(vec![]);
        let mut status = make_status(1, vec![]);
        status.capabilities = wayland_caps;
        store.set_status(Ok(status), false);

        ctx.go("focus");
        crate::editor::open(&ctx, None);
        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let root = page.upcast_ref::<gtk::Widget>();
        let group = find_preferences_group_by_title_prefix(root, "Window titles")
            .expect("window_titles_group exists");
        assert!(!is_group_visible(&group));
        ctx.blocks_nav.pop();

        // 2. Unsupported platform with migrated rules shows the group, disables adding,
        //    and hides the group once the last unlocked rule is removed.
        let mut migrated = make_block("blk-migrated", "Focus", false, false);
        migrated.config.window_titles = vec!["YouTube".into()];
        let mut status = make_status(2, vec![migrated.clone()]);
        status.capabilities = macos_caps();
        store.set_status(Ok(status), false);

        crate::editor::open(&ctx, Some(&migrated));
        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let root = page.upcast_ref::<gtk::Widget>();
        let group = find_preferences_group_by_title_prefix(root, "Window titles")
            .expect("window_titles_group exists");
        assert!(is_group_visible(&group));
        assert!(
            group
                .description()
                .is_some_and(|d| d.contains("macOS") && d.contains("Existing rules are kept"))
        );
        let add_entry = find_entry_row_by_title(
            root,
            "Add keyword or wildcard pattern, e.g. YouTube or sports*",
        )
        .expect("add_window_title entry exists");
        assert!(!add_entry.is_sensitive());

        let row = find_row_by_key(root, "YouTube").expect("migrated rule row exists");
        find_remove_button_in_row(&row)
            .expect("remove button exists")
            .emit_clicked();
        assert!(!is_group_visible(&group));
        ctx.blocks_nav.pop();

        // 3. Supported platform shows the group even when empty and explains substring/wildcard matching.
        let status = make_status(3, vec![]);
        store.set_status(Ok(status), false);

        crate::editor::open(&ctx, None);
        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let root = page.upcast_ref::<gtk::Widget>();
        let group = find_preferences_group_by_title_prefix(root, "Window titles")
            .expect("window_titles_group exists");
        assert!(is_group_visible(&group));
        assert!(group.description().is_some_and(|d| {
            d.contains("Plain text matches anywhere in a title") && d.contains('*')
        }));
        let add_entry = find_entry_row_by_title(
            root,
            "Add keyword or wildcard pattern, e.g. YouTube or sports*",
        )
        .expect("add_window_title entry exists");
        assert!(add_entry.is_sensitive());
        ctx.blocks_nav.pop();
    });
}

#[test]
fn editor_usage_limit_placed_beside_schedule_and_updates_live_with_rules() {
    run_on_gtk_thread(|| {
        fn collect_widgets_by_type<T: IsA<gtk::Widget>>(root: &gtk::Widget, out: &mut Vec<T>) {
            if let Some(w) = root.downcast_ref::<T>() {
                out.push(w.clone());
            }
            let mut child = root.first_child();
            while let Some(c) = child {
                collect_widgets_by_type(&c, out);
                child = c.next_sibling();
            }
        }

        let is_visible = |w: &gtk::Widget| w.property::<bool>("visible");

        let (_app, store, ctx) = build_test_ctx(vec![]);
        let status = make_status(1, vec![]);
        store.set_status(Ok(status), false);

        ctx.go("focus");
        crate::editor::open(&ctx, None);
        let page = ctx.blocks_nav.visible_page().expect("editor page pushed");
        let root = page.upcast_ref::<gtk::Widget>();

        // 1. Verify section order: Daily usage limit is directly after Schedule,
        //    and Breaks contains only Daily break allowance and Pomodoro breaks.
        let mut groups: Vec<adw::PreferencesGroup> = Vec::new();
        collect_widgets_by_type(root, &mut groups);
        let titles: Vec<String> = groups.iter().map(|g| g.title().to_string()).collect();
        let sched_idx = titles
            .iter()
            .position(|t| t == "Schedule")
            .expect("Schedule group present");
        let usage_idx = titles
            .iter()
            .position(|t| t == "Usage limit")
            .expect("Daily usage limit group present");
        let breaks_idx = titles
            .iter()
            .position(|t| t == "Breaks")
            .expect("Breaks group present");
        assert_eq!(
            usage_idx,
            sched_idx + 1,
            "Daily usage limit should appear directly after Schedule, got {titles:?}"
        );
        assert!(breaks_idx > usage_idx);

        let breaks_group = &groups[breaks_idx];
        let mut breaks_switches: Vec<adw::SwitchRow> = Vec::new();
        collect_widgets_by_type(breaks_group.upcast_ref(), &mut breaks_switches);
        assert!(
            breaks_switches.is_empty(),
            "Breaks group should not contain Daily usage limit switch"
        );
        let mut breaks_spins: Vec<adw::SpinRow> = Vec::new();
        collect_widgets_by_type(breaks_group.upcast_ref(), &mut breaks_spins);
        assert!(
            breaks_spins
                .iter()
                .any(|s| s.title() == "Daily break allowance")
        );
        let mut breaks_expanders: Vec<adw::ExpanderRow> = Vec::new();
        collect_widgets_by_type(breaks_group.upcast_ref(), &mut breaks_expanders);
        assert!(
            breaks_expanders
                .iter()
                .any(|e| e.title() == "Pomodoro breaks")
        );

        // Locate Daily usage limit switch and notice row.
        let usage_group = &groups[usage_idx];
        let mut usage_switches: Vec<adw::SwitchRow> = Vec::new();
        collect_widgets_by_type(usage_group.upcast_ref(), &mut usage_switches);
        let usage_switch = usage_switches
            .into_iter()
            .find(|s| s.title() == "Block after a usage limit")
            .expect("usage limit switch exists");
        let mut usage_rows: Vec<adw::ActionRow> = Vec::new();
        collect_widgets_by_type(usage_group.upcast_ref(), &mut usage_rows);
        let usage_notice = usage_rows
            .into_iter()
            .find(|r| {
                r.upcast_ref::<gtk::Widget>() != usage_switch.upcast_ref::<gtk::Widget>()
                    && !r.is::<adw::SpinRow>()
                    && !r.is::<adw::ComboRow>()
            })
            .expect("usage notice row exists");

        // 2. Empty new block -> switch disabled, guidance visible.
        assert!(!usage_switch.is_sensitive());
        assert!(!usage_switch.is_active());
        assert!(is_visible(usage_notice.upcast_ref()));

        // 3. Add URL path rule -> still disabled with URL path warning.
        let add_site = find_entry_row_by_title(
            root,
            "Add website or URL path, e.g. reddit.com or youtube.com/shorts",
        )
        .expect("add_site exists");
        add_site.set_text("youtube.com/shorts");
        add_site.emit_by_name::<()>("apply", &[]);
        assert!(!usage_switch.is_sensitive());
        assert!(is_visible(usage_notice.upcast_ref()));
        assert!(
            usage_notice
                .subtitle()
                .is_some_and(|s| s.contains("URL path and wildcard"))
        );

        // 4. Add window title -> still disabled, notice mentions both path and window title.
        let add_title = find_entry_row_by_title(
            root,
            "Add keyword or wildcard pattern, e.g. YouTube or sports*",
        )
        .expect("add_window_title exists");
        add_title.set_text("*sports*");
        add_title.emit_by_name::<()>("apply", &[]);
        assert!(!usage_switch.is_sensitive());
        assert!(
            usage_notice
                .subtitle()
                .is_some_and(|s| s.contains("window title"))
        );

        // 5. Add bare domain -> switch immediately enabled, mixed notice shown once it's on.
        add_site.set_text("reddit.com");
        add_site.emit_by_name::<()>("apply", &[]);
        assert!(usage_switch.is_sensitive());
        assert!(!is_visible(usage_notice.upcast_ref()));
        usage_switch.set_active(true);
        assert!(usage_switch.is_active());
        assert!(is_visible(usage_notice.upcast_ref()));
        assert!(usage_notice.subtitle().is_some_and(|s| {
            s.contains("Whole websites count toward the limit")
                && s.contains("blocked only once the limit is reached")
        }));

        // Remove bare domain -> toggle automatically turns off and disables.
        let reddit_row = find_row_by_key(root, "reddit.com").expect("reddit.com row exists");
        find_remove_button_in_row(&reddit_row)
            .expect("remove button exists")
            .emit_clicked();
        assert!(!usage_switch.is_active());
        assert!(!usage_switch.is_sensitive());

        // 6. Add an app -> switch immediately enabled again, mixed notice names Apps.
        let add_app =
            find_entry_row_by_title(root, "Add by process name, e.g. steam").expect("add_app");
        add_app.set_text("discord");
        add_app.emit_by_name::<()>("apply", &[]);
        assert!(usage_switch.is_sensitive());
        usage_switch.set_active(true);
        assert!(
            usage_notice
                .subtitle()
                .is_some_and(|s| s.contains("Apps count toward the limit"))
        );
        ctx.blocks_nav.pop();

        // 7. Existing persisted block with active usage limit and path-only rule remains
        //    editable without forcing the toggle off; locked block keeps switch insensitive.
        let mut legacy = make_block("blk-legacy", "Legacy", false, false);
        legacy.config.websites = vec!["youtube.com/shorts".into()];
        legacy.config.usage_limit_enabled = true;
        legacy.config.usage_limit_minutes = 30;
        let status = make_status(2, vec![legacy.clone()]);
        store.set_status(Ok(status), false);

        crate::editor::open(&ctx, Some(&legacy));
        let page = ctx.blocks_nav.visible_page().expect("legacy editor page");
        let root = page.upcast_ref::<gtk::Widget>();
        let usage_group =
            find_preferences_group_by_title_prefix(root, "Usage limit").expect("usage group");
        let mut usage_switches: Vec<adw::SwitchRow> = Vec::new();
        collect_widgets_by_type(usage_group.upcast_ref(), &mut usage_switches);
        let legacy_switch = &usage_switches[0];
        assert!(legacy_switch.is_active());
        assert!(legacy_switch.is_sensitive());
        ctx.blocks_nav.pop();

        legacy.settings_locked = true;
        let status = make_status(3, vec![legacy.clone()]);
        store.set_status(Ok(status), false);
        crate::editor::open(&ctx, Some(&legacy));
        let page = ctx.blocks_nav.visible_page().expect("locked editor page");
        let root = page.upcast_ref::<gtk::Widget>();
        let usage_group =
            find_preferences_group_by_title_prefix(root, "Usage limit").expect("usage group");
        let mut usage_switches: Vec<adw::SwitchRow> = Vec::new();
        collect_widgets_by_type(usage_group.upcast_ref(), &mut usage_switches);
        assert!(usage_switches[0].is_active());
        assert!(!usage_switches[0].is_sensitive());
        ctx.blocks_nav.pop();
    });
}

#[cfg(unix)]
#[test]
fn expired_exit_cooldown_dialog_restarts_handles_errors_and_completes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use deepwork_core::model::EXIT_COOLDOWN_GRACE;
    use deepwork_core::protocol::{ErrorCode, ExitCooldownAction, Request, Response};

    run_on_gtk_thread(|| {
        // Case 1: Expired ready window with non-zero local exit_cooldown_until ->
        // shows Restart Cooldown, hides Extend 1 min, disables Stop Block;
        // clicking Restart Cooldown sends CancelExit then StopBlock, transitions
        // back to Counting, hides Restart Cooldown, and moves focus to Keep Running.
        {
            let mut initial = make_block("blk-restart", "Deep Focus", true, false);
            initial.exit_cooldown_until = deepwork_core::now() - EXIT_COOLDOWN_GRACE - 5.0;
            initial.exit_cooldown_action = Some(ExitCooldownAction::Stop);

            let state = Arc::new(Mutex::new(initial.clone()));
            let state_bg = state.clone();
            let calls = Arc::new(Mutex::new(Vec::<&'static str>::new()));
            let calls_bg = calls.clone();
            let daemon = MockUnlockDaemon::start(move |req| match req {
                Request::Status { .. } => {
                    Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
                }
                Request::CancelExit { .. } => {
                    calls_bg.lock().unwrap().push("cancel_exit");
                    let mut b = state_bg.lock().unwrap();
                    b.exit_cooldown_until = 0.0;
                    b.exit_cooldown_action = None;
                    Response::ok(())
                }
                Request::StopBlock { .. } => {
                    calls_bg.lock().unwrap().push("stop_block");
                    let mut b = state_bg.lock().unwrap();
                    b.exit_cooldown_until = deepwork_core::now() + 30.0;
                    b.exit_cooldown_action = Some(ExitCooldownAction::Stop);
                    Response::refusal(Some(ErrorCode::Cooldown), "Cooldown required")
                }
                _ => Response::ok(()),
            });

            let app = test_app();
            let store = Rc::new(Store::with_client(Client::new(
                daemon.sock_path.to_string_lossy().into_owned(),
            )));
            store.set_ui_visible(true);
            store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
            let ctx = build(&app, store, Rc::new(Cell::new(false)));
            ctx.window.present();
            assert!(pump_until(
                || ctx.window.is_mapped(),
                Duration::from_secs(2)
            ));

            crate::dialogs::confirm_stop(&ctx, &initial);
            assert!(pump_until(
                || ctx
                    .window
                    .visible_dialog()
                    .is_some_and(|d| d.title() == "Stop block"),
                Duration::from_secs(2)
            ));
            let dialog = ctx.window.visible_dialog().unwrap();
            let root = dialog.upcast_ref::<gtk::Widget>();
            let restart =
                find_button_with_label(root, "Restart Cooldown").expect("Restart Cooldown button");
            let extend = find_button_with_label(root, "Extend 1 min").expect("Extend 1 min button");
            let confirm = find_button_with_label(root, "Stop Block").expect("Stop Block button");
            let keep = find_button_with_label(root, "Keep Running").expect("Keep Running button");

            assert!(restart.is_visible());
            assert!(restart.is_sensitive());
            assert!(restart.has_css_class("pill"));
            assert!(!restart.has_css_class("destructive-action"));
            assert!(!restart.has_css_class("suggested-action"));
            assert!(!extend.is_visible());
            assert!(!confirm.is_sensitive());
            assert!(keep.has_css_class("suggested-action"));
            assert_eq!(
                dialog.default_widget().as_ref(),
                Some(keep.upcast_ref::<gtk::Widget>())
            );

            assert!(restart.grab_focus());
            restart.emit_clicked();

            assert!(
                pump_until(|| !restart.is_visible(), Duration::from_secs(2)),
                "Restart Cooldown should hide once a fresh countdown begins"
            );
            assert_eq!(
                *calls.lock().unwrap(),
                vec!["cancel_exit", "stop_block"],
                "restart should cancel stale local cooldown before re-arming"
            );
            assert!(!confirm.is_sensitive());
            assert!(!extend.is_visible());
            assert!(
                crate::util::has_focus_within(&keep),
                "keyboard focus should move to Keep Running when Restart Cooldown hides"
            );

            dialog.force_close();
            ctx.window.close();
            pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
        }

        // Case 2: Unexpected RPC error keeps the dialog open with Restart Cooldown available
        // for retry; subsequent Ok(()) (block no longer gated) closes the dialog and runs on_success.
        {
            let mut initial = make_block("blk-restart-err", "Deep Focus", true, false);
            initial.exit_cooldown_until = deepwork_core::now() - EXIT_COOLDOWN_GRACE - 5.0;
            initial.exit_cooldown_action = Some(ExitCooldownAction::Stop);

            let state = Arc::new(Mutex::new(initial.clone()));
            let state_bg = state.clone();
            let fail_next = Arc::new(AtomicBool::new(true));
            let fail_bg = fail_next.clone();
            let daemon = MockUnlockDaemon::start(move |req| match req {
                Request::Status { .. } => {
                    Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
                }
                Request::CancelExit { .. } => {
                    let mut b = state_bg.lock().unwrap();
                    b.exit_cooldown_until = 0.0;
                    b.exit_cooldown_action = None;
                    Response::ok(())
                }
                Request::StopBlock { .. } => {
                    if fail_bg.swap(false, Ordering::SeqCst) {
                        Response::refusal(None, "Service temporarily busy")
                    } else {
                        state_bg.lock().unwrap().active = false;
                        Response::ok(())
                    }
                }
                _ => Response::ok(()),
            });

            let app = test_app();
            let store = Rc::new(Store::with_client(Client::new(
                daemon.sock_path.to_string_lossy().into_owned(),
            )));
            store.set_ui_visible(true);
            store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
            let ctx = build(&app, store, Rc::new(Cell::new(false)));
            ctx.window.present();
            assert!(pump_until(
                || ctx.window.is_mapped(),
                Duration::from_secs(2)
            ));

            let succeeded = Rc::new(Cell::new(false));
            let succeeded_cb = Rc::clone(&succeeded);
            let id_op = initial.id.clone();
            crate::dialogs::confirm_action_with_cooldown(
                &ctx,
                initial.id.clone(),
                crate::dialogs::CooldownDialogSpec {
                    action: ExitCooldownAction::Stop,
                    window_title: "Stop block".into(),
                    heading: "Stop “Deep Focus”?".into(),
                    description: "Cooldown test".into(),
                    confirm_label: "Stop Block".into(),
                    ready_detail: "Ready to stop.".into(),
                    destructive: true,
                    arm_on_open: true,
                },
                Arc::new(move |c| c.stop_block(&id_op)),
                move || succeeded_cb.set(true),
            );
            assert!(pump_until(
                || ctx
                    .window
                    .visible_dialog()
                    .is_some_and(|d| d.title() == "Stop block"),
                Duration::from_secs(2)
            ));
            let dialog = ctx.window.visible_dialog().unwrap();
            let root = dialog.upcast_ref::<gtk::Widget>();
            let restart =
                find_button_with_label(root, "Restart Cooldown").expect("Restart Cooldown button");

            // First click fails with unexpected error -> stays open and retryable.
            restart.emit_clicked();
            assert!(
                pump_until(
                    || !fail_next.load(Ordering::SeqCst) && restart.is_sensitive(),
                    Duration::from_secs(2)
                ),
                "Restart Cooldown should become sensitive again for retry after an unexpected error"
            );
            assert!(restart.is_visible());
            assert!(ctx.window.visible_dialog().is_some());
            assert!(!succeeded.get());

            // Second click succeeds -> closes dialog and runs on_success.
            restart.emit_clicked();
            assert!(
                pump_until(|| succeeded.get(), Duration::from_secs(2)),
                "on_success should run when restart RPC completes cleanly"
            );
            assert!(pump_until(
                || ctx.window.visible_dialog().is_none(),
                Duration::from_secs(2)
            ));

            ctx.window.close();
            pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
        }
    });
}

#[cfg(unix)]
#[test]
fn unlock_cooldown_zero_crossing_before_poll_confirms_unlock_without_idle_flash() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use deepwork_core::protocol::{Request, Response, UnlockScope};

    run_on_gtk_thread(|| {
        let now = deepwork_core::now();
        let mut initial = make_locked_block("blk-cd-zero", "Deep Focus", LockKind::Cooldown, true);
        initial.config.cooldown_minutes = 5;
        // Simulate local time crossing cooldown_unlock_at before the next daemon poll sets cooldown_claim_until.
        initial.cooldown_unlock_at = now - 1.0;
        initial.cooldown_claim_until = 0.0;

        let state = Arc::new(Mutex::new(initial.clone()));
        let state_bg = state.clone();
        let seen_requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_bg = seen_requests.clone();
        let daemon = MockUnlockDaemon::start(move |req| match req {
            Request::Status { .. } => {
                Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
            }
            Request::Unlock { scope, .. } => {
                seen_bg.lock().unwrap().push(format!("unlock:{scope:?}"));
                let mut b = state_bg.lock().unwrap();
                if scope == UnlockScope::Session {
                    b.session_locked = false;
                }
                b.locked = b.session_locked || b.settings_locked;
                b.cooldown_unlock_at = 0.0;
                b.cooldown_claim_until = 0.0;
                Response::ok(())
            }
            Request::RequestCooldownUnlock { .. } => {
                seen_bg.lock().unwrap().push("request_cooldown".into());
                Response::ok(deepwork_core::now() + 300.0)
            }
            _ => Response::err("unexpected request"),
        });

        let app = test_app();
        let store = Rc::new(Store::with_client(Client::new(
            daemon.sock_path.to_string_lossy().into_owned(),
        )));
        store.set_ui_visible(true);
        store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
        let ctx = build(&app, store, Rc::new(Cell::new(false)));
        ctx.window.present();
        assert!(pump_until(
            || ctx.window.is_mapped(),
            Duration::from_secs(2)
        ));

        crate::dialogs::unlock(&ctx, &initial);
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("cooldown unlock dialog should open");
        let root = dialog.upcast_ref::<gtk::Widget>();

        assert!(
            find_button_with_label(root, "Start Cooldown").is_none(),
            "dialog must not flash Start Cooldown after crossing cooldown_unlock_at"
        );
        let confirm_btn = find_button_with_label(root, "Confirm Session Unlock")
            .expect("Confirm Session Unlock button should be rendered immediately");
        assert!(confirm_btn.is_visible());

        confirm_btn.emit_clicked();
        assert!(
            pump_until(
                || ctx.window.visible_dialog().is_none(),
                Duration::from_secs(2)
            ),
            "dialog should close after confirming unlock"
        );
        let reqs = seen_requests.lock().unwrap().clone();
        assert_eq!(reqs, vec!["unlock:Session".to_string()]);

        ctx.window.close();
        pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
    });
}

#[cfg(unix)]
#[test]
fn unlock_cooldown_start_and_cancel_errors_render_inline_without_window_toast() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use deepwork_core::protocol::{Request, Response};

    run_on_gtk_thread(|| {
        // Case 1: Start Cooldown failure displays inline in FormError, keeps dialog open, emits no window toast.
        {
            let mut initial =
                make_locked_block("blk-cd-start-err", "Deep Focus", LockKind::Cooldown, true);
            initial.config.cooldown_minutes = 5;
            let state = Arc::new(Mutex::new(initial.clone()));
            let state_bg = state.clone();
            let daemon = MockUnlockDaemon::start(move |req| match req {
                Request::Status { .. } => {
                    Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
                }
                Request::RequestCooldownUnlock { .. } => {
                    Response::err("Cannot start cooldown while frozen")
                }
                _ => Response::err("unexpected request"),
            });

            let app = test_app();
            let store = Rc::new(Store::with_client(Client::new(
                daemon.sock_path.to_string_lossy().into_owned(),
            )));
            store.set_ui_visible(true);
            store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
            let ctx = build(&app, store, Rc::new(Cell::new(false)));
            ctx.window.present();
            assert!(pump_until(
                || ctx.window.is_mapped(),
                Duration::from_secs(2)
            ));

            crate::dialogs::unlock(&ctx, &initial);
            let dialog = ctx
                .window
                .visible_dialog()
                .expect("cooldown unlock dialog should open");
            let root = dialog.upcast_ref::<gtk::Widget>();

            let mut form_error: Option<gtk::Box> = None;
            walk_widgets(root, &mut |w| {
                if form_error.is_none()
                    && w.has_css_class("form-error")
                    && let Some(b) = w.downcast_ref::<gtk::Box>()
                {
                    form_error = Some(b.clone());
                }
            });
            let form_error = form_error.expect("inline form-error banner inside cooldown dialog");
            assert!(!form_error.is_visible());

            let start_btn =
                find_button_with_label(root, "Start Cooldown").expect("Start Cooldown button");
            assert!(pump_until(|| start_btn.is_mapped(), Duration::from_secs(2)));
            let announced = crate::announce::capture_announcements(|| {
                start_btn.emit_clicked();
                assert!(
                    pump_until(
                        || form_error.is_visible() && start_btn.is_sensitive(),
                        Duration::from_secs(2)
                    ),
                    "inline FormError should appear and Start Cooldown should re-enable"
                );
            });

            assert!(
                ctx.window.visible_dialog().is_some(),
                "dialog must stay open on start cooldown error"
            );
            let mut err_texts = Vec::new();
            walk_widgets(form_error.upcast_ref(), &mut |w| {
                if let Some(lbl) = w.downcast_ref::<gtk::Label>() {
                    err_texts.push(lbl.text().to_string());
                }
            });
            assert!(
                err_texts
                    .iter()
                    .any(|t| t.contains("Cannot start cooldown while frozen")),
                "expected inline error text, got {err_texts:?}"
            );
            // Only the single inline FormError announcement should fire (no parent window toast announcement).
            assert_eq!(
                announced.len(),
                1,
                "expected only inline FormError announcement without parent toast, got {announced:?}"
            );
            assert_eq!(announced[0].message, "Cannot start cooldown while frozen");
            assert_ne!(
                announced[0].widget,
                ctx.window.clone().upcast::<gtk::Widget>(),
                "error must be announced by inline FormError, not a parent window toast"
            );

            dialog.close();
            ctx.window.close();
            pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
        }

        // Case 2: Cancel Cooldown failure displays inline in FormError, keeps dialog open, emits no window toast.
        {
            let mut initial =
                make_locked_block("blk-cd-cancel-err", "Deep Focus", LockKind::Cooldown, true);
            initial.config.cooldown_minutes = 5;
            initial.cooldown_unlock_at = deepwork_core::now() + 300.0;
            let state = Arc::new(Mutex::new(initial.clone()));
            let state_bg = state.clone();
            let daemon = MockUnlockDaemon::start(move |req| match req {
                Request::Status { .. } => {
                    Response::ok(make_status(2, vec![state_bg.lock().unwrap().clone()]))
                }
                Request::CancelCooldownUnlock { .. } => {
                    Response::err("Cannot cancel cooldown right now")
                }
                _ => Response::err("unexpected request"),
            });

            let app = test_app();
            let store = Rc::new(Store::with_client(Client::new(
                daemon.sock_path.to_string_lossy().into_owned(),
            )));
            store.set_ui_visible(true);
            store.set_status(Ok(make_status(1, vec![initial.clone()])), false);
            let ctx = build(&app, store, Rc::new(Cell::new(false)));
            ctx.window.present();
            assert!(pump_until(
                || ctx.window.is_mapped(),
                Duration::from_secs(2)
            ));

            crate::dialogs::unlock(&ctx, &initial);
            let dialog = ctx
                .window
                .visible_dialog()
                .expect("cooldown unlock dialog should open");
            let root = dialog.upcast_ref::<gtk::Widget>();

            let mut form_error: Option<gtk::Box> = None;
            walk_widgets(root, &mut |w| {
                if form_error.is_none()
                    && w.has_css_class("form-error")
                    && let Some(b) = w.downcast_ref::<gtk::Box>()
                {
                    form_error = Some(b.clone());
                }
            });
            let form_error = form_error.expect("inline form-error banner inside cooldown dialog");
            assert!(!form_error.is_visible());

            let cancel_btn =
                find_button_with_label(root, "Cancel Cooldown").expect("Cancel Cooldown button");
            assert!(pump_until(
                || cancel_btn.is_mapped(),
                Duration::from_secs(2)
            ));
            let announced = crate::announce::capture_announcements(|| {
                cancel_btn.emit_clicked();
                assert!(
                    pump_until(
                        || form_error.is_visible() && cancel_btn.is_sensitive(),
                        Duration::from_secs(2)
                    ),
                    "inline FormError should appear and Cancel Cooldown should re-enable"
                );
            });

            assert!(
                ctx.window.visible_dialog().is_some(),
                "dialog must stay open on cancel cooldown error"
            );
            let mut err_texts = Vec::new();
            walk_widgets(form_error.upcast_ref(), &mut |w| {
                if let Some(lbl) = w.downcast_ref::<gtk::Label>() {
                    err_texts.push(lbl.text().to_string());
                }
            });
            assert!(
                err_texts
                    .iter()
                    .any(|t| t.contains("Cannot cancel cooldown right now")),
                "expected inline error text, got {err_texts:?}"
            );
            assert_eq!(
                announced.len(),
                1,
                "expected only inline FormError announcement without parent toast, got {announced:?}"
            );
            assert_eq!(announced[0].message, "Cannot cancel cooldown right now");
            assert_ne!(
                announced[0].widget,
                ctx.window.clone().upcast::<gtk::Widget>(),
                "error must be announced by inline FormError, not a parent window toast"
            );

            dialog.close();
            ctx.window.close();
            pump_until(|| !ctx.window.is_visible(), Duration::from_secs(1));
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn choose_app_linux_allow_mode_partitions_incompatible_apps_and_auto_expands_on_search() {
    run_on_gtk_thread(|| {
        let (_app, _store, ctx) = build_test_ctx(vec![]);
        ctx.window.present();
        let main_ctx = gtk::glib::MainContext::default();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        let installed = vec![
            crate::apps::AppEntry {
                name: "Firefox".into(),
                icon: crate::apps::LazyIcon::none(),
                rules: vec!["org.mozilla.firefox".into()],
                allow_path: Some("flatpak:org.mozilla.firefox".into()),
                detail: "org.mozilla.firefox".into(),
            },
            crate::apps::AppEntry {
                name: "Obsidian".into(),
                icon: crate::apps::LazyIcon::none(),
                rules: vec!["obsidian_obsidian".into()],
                allow_path: Some("snap:obsidian_obsidian".into()),
                detail: "obsidian_obsidian".into(),
            },
            crate::apps::AppEntry {
                name: "Local Tool".into(),
                icon: crate::apps::LazyIcon::none(),
                rules: vec!["local-tool".into()],
                allow_path: None,
                detail: "local-tool".into(),
            },
            crate::apps::AppEntry {
                name: "User Script".into(),
                icon: crate::apps::LazyIcon::none(),
                rules: vec!["user-script".into()],
                allow_path: None,
                detail: "user-script".into(),
            },
        ];

        let state = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let state_cb = state.clone();
        let dialog = crate::dialogs::choose_app_with_lists(
            &ctx,
            &installed,
            &[],
            deepwork_core::model::AppMode::Allow,
            vec![],
            vec![],
            move |entry, active| {
                let mut list = state_cb.borrow_mut();
                let path = entry
                    .allow_path
                    .clone()
                    .ok_or_else(|| "unavailable".to_string())?;
                if active {
                    if !list.contains(&path) {
                        list.push(path);
                    }
                } else {
                    list.retain(|x| x != &path);
                }
                Ok(list.clone())
            },
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !dialog.is_mapped() && std::time::Instant::now() < deadline {
            main_ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dialog.is_mapped(), "choose_app dialog should map");

        let mut search: Option<gtk::SearchEntry> = None;
        let mut stack: Option<adw::ViewStack> = None;
        walk_widgets(dialog.upcast_ref(), &mut |w| {
            if search.is_none()
                && let Some(s) = w.downcast_ref::<gtk::SearchEntry>()
            {
                search = Some(s.clone());
            }
            if stack.is_none()
                && let Some(st) = w.downcast_ref::<adw::ViewStack>()
            {
                stack = Some(st.clone());
            }
        });
        let search = search.expect("search entry");
        let stack = stack.expect("view stack");
        let installed_page = stack.child_by_name("installed").expect("installed tab");

        let mut listboxes: Vec<gtk::ListBox> = Vec::new();
        let mut expander: Option<adw::ExpanderRow> = None;
        walk_widgets(installed_page.upcast_ref(), &mut |w| {
            if let Some(lb) = w.downcast_ref::<gtk::ListBox>()
                && lb.has_css_class("boxed-list")
            {
                listboxes.push(lb.clone());
            }
            if expander.is_none()
                && let Some(exp) = w.downcast_ref::<adw::ExpanderRow>()
            {
                expander = Some(exp.clone());
            }
        });
        assert_eq!(
            listboxes.len(),
            2,
            "expected primary list and unavailable section list"
        );
        let primary_list = &listboxes[0];
        let unavailable_list = &listboxes[1];
        let expander = expander.expect("unavailable expander row");

        // Primary list contains only the 2 compatible apps with clean subtitles.
        let mut primary_rows = Vec::new();
        let mut i = 0;
        while let Some(row) = primary_list.row_at_index(i) {
            let action = row
                .downcast::<adw::ActionRow>()
                .expect("primary row should be ActionRow");
            primary_rows.push((
                action.title().to_string(),
                action.subtitle().map(|s| s.to_string()).unwrap_or_default(),
                action.is_activatable(),
            ));
            i += 1;
        }
        assert_eq!(primary_rows.len(), 2);
        assert_eq!(primary_rows[0].0, "Firefox");
        assert_eq!(primary_rows[0].1, "Flatpak · org.mozilla.firefox");
        assert!(primary_rows[0].2);
        assert_eq!(primary_rows[1].0, "Obsidian");
        assert_eq!(primary_rows[1].1, "Snap · obsidian");
        assert!(primary_rows[1].2);

        // Toggling a compatible app adds its verified allow rule.
        let first_action = primary_list
            .row_at_index(0)
            .and_downcast::<adw::ActionRow>()
            .expect("first primary row");
        let first_check = first_action
            .activatable_widget()
            .and_downcast::<gtk::CheckButton>()
            .expect("compatible app check button");
        first_check.set_active(true);
        assert_eq!(*state.borrow(), vec!["flatpak:org.mozilla.firefox"]);

        // Unavailable section starts collapsed with count in title.
        assert!(unavailable_list.is_visible());
        assert!(!expander.is_expanded());
        assert_eq!(
            expander.title().as_str(),
            "Unavailable in allow-only mode (2)"
        );

        // Searching for an unavailable app auto-expands the unavailable section.
        set_search_query(&search, "Local Tool");
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
        assert!(primary_list.row_at_index(0).is_none());
        assert!(unavailable_list.is_visible());
        assert!(
            expander.is_expanded(),
            "unavailable section should auto-expand when only unavailable apps match"
        );
        assert_eq!(
            expander.title().as_str(),
            "Unavailable in allow-only mode (1)"
        );

        let mut unavailable_rows = Vec::new();
        walk_widgets(expander.upcast_ref(), &mut |w| {
            if let Some(action) = w.downcast_ref::<adw::ActionRow>()
                && action.title() != expander.title()
            {
                unavailable_rows.push(action.clone());
            }
        });
        assert_eq!(unavailable_rows.len(), 1);
        assert_eq!(unavailable_rows[0].title().as_str(), "Local Tool");
        assert_eq!(
            unavailable_rows[0].subtitle().as_deref(),
            Some("Only system-installed apps can be verified for allow-only mode")
        );
        assert!(!unavailable_rows[0].is_activatable());
        assert!(!unavailable_rows[0].is_sensitive());

        // Searching for a compatible app hides the unavailable section.
        set_search_query(&search, "Firefox");
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
        assert!(primary_list.row_at_index(0).is_some());
        assert!(!unavailable_list.is_visible());

        // Clearing search collapses the unavailable section again and restores full counts.
        set_search_query(&search, "");
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
        assert!(unavailable_list.is_visible());
        assert!(!expander.is_expanded());
        assert_eq!(
            expander.title().as_str(),
            "Unavailable in allow-only mode (2)"
        );

        dialog.close();
        ctx.window.close();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
    });
}

#[test]
fn messages_show_block_names_as_they_are_gtk() {
    if !crate::util::tests::has_display() {
        return;
    }
    run_on_gtk_thread(|| {
        let toast = super::ctx::plain_toast("R&D <3 is on");
        assert!(!toast.uses_markup());
        assert_eq!(toast.title().as_deref(), Some("R&D <3 is on"));
    });
}

#[test]
fn narrow_action_rows_use_wrap_box_for_reflow() {
    run_on_gtk_thread(|| {
        let (_app, store, ctx) = build_test_ctx(vec![]);
        let mut status = make_status(1, vec![]);
        status.settings.block_quotes = vec!["Stay focused".into()];
        store.set_status(Ok(status), false);

        // 1. Offline page cmd_row is a centered adw::WrapBox with 8px spacing.
        let offline =
            find_stack_page(ctx.window.upcast_ref(), "offline").expect("offline stack page");
        let copy_cmd =
            find_button_with_label(&offline, "Copy command").expect("Copy command button");
        let cmd_row = copy_cmd
            .parent()
            .and_downcast::<adw::WrapBox>()
            .expect("offline cmd_row should be an adw::WrapBox");
        assert_eq!(cmd_row.child_spacing(), 8);
        assert_eq!(cmd_row.line_spacing(), 8);
        assert_eq!(cmd_row.align(), 0.5);
        let (min_w, _, _, _) = cmd_row.measure(gtk::Orientation::Horizontal, -1);
        assert!(
            min_w <= 320,
            "offline cmd_row minimum width ({min_w}) should fit in 320px"
        );

        // 2. Freeze schedule action_bar is an end-aligned adw::WrapBox with 8px spacing.
        let save_sched = find_button_with_label(ctx.window.upcast_ref(), "Save schedule")
            .expect("Save schedule button");
        let action_bar = save_sched
            .parent()
            .and_downcast::<adw::WrapBox>()
            .expect("freeze schedule action_bar should be an adw::WrapBox");
        assert_eq!(action_bar.child_spacing(), 8);
        assert_eq!(action_bar.line_spacing(), 8);
        assert_eq!(action_bar.align(), 1.0);
        let (min_w, _, _, _) = action_bar.measure(gtk::Orientation::Horizontal, -1);
        assert!(
            min_w <= 320,
            "freeze action_bar minimum width ({min_w}) should fit in 320px"
        );

        // 3. Settings block page quote remove button has a quote-specific accessible label.
        let mut remove_quote_btn = None;
        walk_widgets(ctx.window.upcast_ref(), &mut |w| {
            if remove_quote_btn.is_none()
                && let Some(btn) = w.downcast_ref::<gtk::Button>()
                && btn.tooltip_text().as_deref() == Some("Remove quote")
            {
                remove_quote_btn = Some(btn.clone());
            }
        });
        let remove_quote_btn = remove_quote_btn.expect("Remove quote button should be rendered");
        crate::util::tests::assert_accessible_label(
            &remove_quote_btn,
            "Remove quote: Stay focused",
        );

        // 4. Session history row header and note editor use adw::WrapBox.
        let history = crate::pages::stats::history::SessionHistorySection::new_for_test(&ctx);
        let now = deepwork_core::now();
        history.apply_test_page(
            vec![deepwork_core::protocol::SessionRecord {
                id: "s-wrap".into(),
                block_id: "b1".into(),
                block_name: "Deep Work".into(),
                start_ts: now - 1800.0,
                end_ts: Some(now),
                focus_seconds: 1800.0,
                trigger: deepwork_core::protocol::SessionTrigger::Manual,
                blocked_count: 2,
                note: "Finished draft".into(),
            }],
            1,
            false,
            false,
            None,
        );
        let row = find_row_by_key(history.test_list().upcast_ref(), "s-wrap")
            .expect("history row s-wrap");
        let mut edit_btn = None;
        let mut entry = None;
        walk_widgets(row.upcast_ref(), &mut |w| {
            if w.widget_name().as_str() == "dw-ctrl:edit-note"
                && let Some(b) = w.downcast_ref::<gtk::Button>()
            {
                edit_btn = Some(b.clone());
            } else if let Some(e) = w.downcast_ref::<gtk::Entry>() {
                entry = Some(e.clone());
            }
        });
        let edit_btn = edit_btn.expect("edit-note button");
        let actions_wrap = edit_btn
            .parent()
            .and_downcast::<adw::WrapBox>()
            .expect("history header actions should be an adw::WrapBox");
        let header_wrap = actions_wrap
            .parent()
            .and_downcast::<adw::WrapBox>()
            .expect("history row header should be an adw::WrapBox");
        let (min_w, _, _, _) = header_wrap.measure(gtk::Orientation::Horizontal, -1);
        assert!(
            min_w <= 320,
            "history row header minimum width ({min_w}) should fit in 320px"
        );

        let entry = entry.expect("note entry");
        let editor_wrap = entry
            .parent()
            .and_downcast::<adw::WrapBox>()
            .expect("history note editor should be an adw::WrapBox");
        assert!(entry.hexpands());
        assert_eq!(entry.width_chars(), 12);
        editor_wrap.set_visible(true);
        let (min_w, _, _, _) = editor_wrap.measure(gtk::Orientation::Horizontal, -1);
        assert!(
            min_w <= 320,
            "history note editor minimum width ({min_w}) should fit in 320px"
        );

        ctx.window.destroy();
    });
}

#[test]
fn app_and_list_chooser_checkbuttons_expose_contextual_accessible_labels() {
    if !crate::util::tests::has_display() {
        return;
    }
    run_on_gtk_thread(|| {
        let (_app, store, ctx) = build_test_ctx(vec![]);
        let mut status = make_status(1, vec![]);
        status.custom_lists = vec![deepwork_core::model::CustomList {
            id: "cl-news".into(),
            name: "News".into(),
            websites: vec!["news.example.com".into()],
            source_url: None,
            last_refreshed: None,
        }];
        store.set_status(Ok(status), false);
        ctx.window.present();
        let main_ctx = gtk::glib::MainContext::default();

        // 1. App chooser in Block mode labels checkbox "Block Firefox".
        let entries = vec![crate::apps::AppEntry {
            name: "Firefox".into(),
            icon: crate::apps::LazyIcon::none(),
            rules: vec!["firefox".into()],
            allow_path: Some("flatpak:org.mozilla.firefox".into()),
            detail: "firefox".into(),
        }];
        let block_dialog = crate::dialogs::choose_app_with_lists(
            &ctx,
            &entries,
            &[],
            deepwork_core::model::AppMode::Block,
            vec![],
            vec![],
            |_, _| Ok(vec![]),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !block_dialog.is_mapped() && std::time::Instant::now() < deadline {
            main_ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut block_check = None;
        walk_widgets(block_dialog.upcast_ref(), &mut |w| {
            if block_check.is_none()
                && let Some(cb) = w.downcast_ref::<gtk::CheckButton>()
            {
                block_check = Some(cb.clone());
            }
        });
        let block_check = block_check.expect("Block mode app CheckButton");
        crate::util::tests::assert_accessible_label(&block_check, "Block Firefox");
        block_dialog.close();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        // 2. App chooser in Allow mode labels checkbox "Allow Firefox".
        let allow_dialog = crate::dialogs::choose_app_with_lists(
            &ctx,
            &entries,
            &[],
            deepwork_core::model::AppMode::Allow,
            vec![],
            vec![],
            |_, _| Ok(vec![]),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !allow_dialog.is_mapped() && std::time::Instant::now() < deadline {
            main_ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut allow_check = None;
        walk_widgets(allow_dialog.upcast_ref(), &mut |w| {
            if allow_check.is_none()
                && let Some(cb) = w.downcast_ref::<gtk::CheckButton>()
            {
                allow_check = Some(cb.clone());
            }
        });
        let allow_check = allow_check.expect("Allow mode app CheckButton");
        crate::util::tests::assert_accessible_label(&allow_check, "Allow Firefox");
        allow_dialog.close();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }

        // 3. Filter lists chooser labels both custom list and built-in list checkboxes.
        crate::dialogs::choose_lists(&ctx, vec![], vec![], |_| {});
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while ctx.window.visible_dialog().is_none() && std::time::Instant::now() < deadline {
            main_ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let lists_dialog = ctx
            .window
            .visible_dialog()
            .expect("choose_lists dialog should be visible");
        let mut checks = Vec::new();
        walk_widgets(lists_dialog.upcast_ref(), &mut |w| {
            if let Some(cb) = w.downcast_ref::<gtk::CheckButton>() {
                checks.push(cb.clone());
            }
        });
        assert!(
            checks.len() >= 2,
            "expected custom list and built-in list checkboxes"
        );
        crate::util::tests::assert_accessible_label(&checks[0], "Select custom list News");
        let first_builtin = deepwork_core::lists::LISTS[0].name;
        crate::util::tests::assert_accessible_label(
            &checks[1],
            &format!("Select filter list {first_builtin}"),
        );
        lists_dialog.close();
        ctx.window.close();
        while main_ctx.pending() {
            main_ctx.iteration(false);
        }
    });
}

#[test]
fn editor_queued_one_off_sessions_section_syncs_live_and_handles_locks() {
    run_on_gtk_thread(|| {
        let s1 = deepwork_core::now() + 3600.0;
        let s2 = s1 + 7200.0;
        let block = make_block("blk-queued", "Deep Focus", false, false);
        let (_app, store, ctx) = build_test_ctx(vec![block.clone()]);

        crate::editor::open(&ctx, Some(&block));
        ctx.window.present();
        crate::util::tests::pump_events();
        let page = ctx.blocks_nav.visible_page().expect("editor page");
        let root = page.upcast_ref::<gtk::Widget>();

        let find_section_heading = |w: &gtk::Widget| -> Option<gtk::Label> {
            let mut found = None;
            walk_widgets(w, &mut |child| {
                if found.is_none()
                    && let Some(lbl) = child.downcast_ref::<gtk::Label>()
                    && lbl.label().starts_with("Scheduled one-off sessions")
                {
                    found = Some(lbl.clone());
                }
            });
            found
        };

        let count_cancel_buttons = |section: &gtk::Widget| -> usize {
            let mut count = 0;
            walk_widgets(section, &mut |child| {
                if let Some(btn) = child.downcast_ref::<gtk::Button>()
                    && btn.label().as_deref() == Some("Cancel")
                {
                    count += 1;
                }
            });
            count
        };

        let count_locked_pills = |section: &gtk::Widget| -> usize {
            let mut count = 0;
            walk_widgets(section, &mut |child| {
                if let Some(lbl) = child.downcast_ref::<gtk::Label>()
                    && lbl.has_css_class("pill-label")
                    && lbl.has_css_class("locked")
                    && lbl.label() == "Locked"
                {
                    count += 1;
                }
            });
            count
        };

        let heading = find_section_heading(root).expect("queued sessions heading exists");
        let section = heading.parent().expect("queued sessions section box");

        // 1. Starts hidden when there are 0 queued one-off sessions.
        assert!(!section.is_visible());

        // 2. Live status update with 2 queued sessions shows section with 2 Cancel buttons.
        let mut with_two = block.clone();
        with_two.upcoming_sessions = vec![[s1, s1 + 1800.0], [s2, s2 + 3600.0]];
        store.set_status(Ok(make_status(2, vec![with_two.clone()])), false);
        assert_eq!(
            heading.label().as_str(),
            "Scheduled one-off sessions (2)",
            "heading did not update; section visible={}",
            section.is_visible()
        );
        assert!(section.is_visible());
        assert_eq!(count_cancel_buttons(&section), 2);
        assert_eq!(count_locked_pills(&section), 0);

        // 3. Strict lock keeps sessions visible and replaces Cancel buttons with Locked pills.
        let mut strict_locked = with_two.clone();
        strict_locked.config.lock = deepwork_core::model::LockKind::Strict;
        strict_locked.settings_locked = true;
        store.set_status(Ok(make_status(3, vec![strict_locked])), false);
        assert!(section.is_visible());
        assert_eq!(count_cancel_buttons(&section), 0);
        assert_eq!(count_locked_pills(&section), 2);

        // 4. Removing all queued sessions hides the section immediately.
        store.set_status(Ok(make_status(4, vec![block])), false);
        assert!(!section.is_visible());

        ctx.window.close();
        crate::util::tests::pump_events();
    });
}

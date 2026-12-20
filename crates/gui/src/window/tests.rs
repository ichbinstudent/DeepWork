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
        blocks,
        settings: Default::default(),
        net: NetStatus::default(),
        hardcore: HardcoreStatus::default(),
        capabilities: Capabilities::all("Linux"),
        config_version,
        configs_omitted: false,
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

fn build_test_ctx(blocks: Vec<BlockStatus>) -> (adw::Application, Rc<Store>, Rc<Ctx>) {
    let app = adw::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let store = Rc::new(Store::with_client(Client::new(
        "/nonexistent/deepwork-gui-test.sock",
    )));
    store.set_ui_visible(true);
    store.set_status(Ok(make_status(1, blocks)), false);
    let ctx = build(&app, store.clone(), Rc::new(Cell::new(false)));
    (app, store, ctx)
}

#[test]
fn editor_returns_to_originating_page_and_preserves_across_unlock() {
    run_on_gtk_thread(|| {
        let idle = make_block("blk-idle", "Social", false, false);
        let locked = make_block("blk-locked", "Deep Focus", true, true);
        let unlocked = make_block("blk-locked", "Deep Focus", true, false);
        let (_app, _store, ctx) = build_test_ctx(vec![idle.clone(), locked.clone()]);

        // 1. Opening editor from Focus and popping returns to Focus.
        assert_eq!(ctx.current_page(), "focus");
        crate::editor::open(&ctx, None);
        assert_eq!(ctx.current_page(), "blocks");
        assert_ne!(
            ctx.blocks_nav
                .visible_page()
                .and_then(|p| p.tag())
                .as_deref(),
            Some("list")
        );
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");

        // 2. Opening editor from Blocks and popping stays on Blocks.
        ctx.go("blocks");
        assert_eq!(ctx.current_page(), "blocks");
        crate::editor::open(&ctx, Some(&idle));
        assert_eq!(ctx.current_page(), "blocks");
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "blocks");

        // 3. Unlock-and-reopen from Focus keeps Focus as the return page.
        ctx.go("focus");
        crate::editor::open(&ctx, Some(&locked));
        assert_eq!(ctx.current_page(), "blocks");

        let return_page = ctx.take_editor_return_page();
        assert_eq!(return_page.as_deref(), Some("focus"));
        assert!(ctx.blocks_nav.pop());
        // Popping for reopen did not prematurely jump back to Focus.
        assert_eq!(ctx.current_page(), "blocks");
        crate::editor::open_with_return(&ctx, Some(&unlocked), return_page);
        assert_eq!(ctx.current_page(), "blocks");

        // Closing the reopened editor returns to Focus.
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

#[test]
fn blocks_page_renders_start_and_add_time_and_updates_when_active_changes() {
    run_on_gtk_thread(|| {
        let idle = make_block("blk-idle", "Social", false, false);
        let running = make_block("blk-run", "Work", true, false);
        let (_app, store, ctx) = build_test_ctx(vec![idle.clone(), running.clone()]);

        let blocks_page =
            find_stack_page(ctx.window.upcast_ref(), "blocks").expect("blocks page in stack");

        let idle_row = find_row_by_key(&blocks_page, "blk-idle").expect("idle row");
        assert!(find_button_with_label(idle_row.upcast_ref(), "Start").is_some());
        assert!(find_button_with_label(idle_row.upcast_ref(), "Add time").is_none());

        let running_row = find_row_by_key(&blocks_page, "blk-run").expect("running row");
        assert!(find_button_with_label(running_row.upcast_ref(), "Add time").is_some());
        assert!(find_button_with_label(running_row.upcast_ref(), "Start").is_none());

        // Flip blk-idle to active and blk-run to idle; verify buttons update.
        let now_active = make_block("blk-idle", "Social", true, false);
        let now_idle = make_block("blk-run", "Work", false, false);
        store.set_status(Ok(make_status(1, vec![now_active, now_idle])), false);

        let updated_active = find_row_by_key(&blocks_page, "blk-idle").expect("updated active row");
        assert!(find_button_with_label(updated_active.upcast_ref(), "Add time").is_some());
        assert!(find_button_with_label(updated_active.upcast_ref(), "Start").is_none());

        let updated_idle = find_row_by_key(&blocks_page, "blk-run").expect("updated idle row");
        assert!(find_button_with_label(updated_idle.upcast_ref(), "Start").is_some());
        assert!(find_button_with_label(updated_idle.upcast_ref(), "Add time").is_none());
    });
}

#[test]
fn focus_page_omits_hero_dropdown_and_activates_running_rows() {
    run_on_gtk_thread(|| {
        let (_app, store, ctx) = build_test_ctx(vec![]);
        let focus_page =
            find_stack_page(ctx.window.upcast_ref(), "focus").expect("focus page in stack");

        // Empty state: Create Your First Block is visible, no dropdown or Start… button.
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

        // Populated state: Create Your First Block is hidden, running row is activatable.
        let running = make_block("blk-run", "Deep Work", true, false);
        let idle = make_block("blk-idle", "Social", false, false);
        store.set_status(Ok(make_status(2, vec![running, idle])), false);

        assert!(!create_btn.get_visible());
        let running_row = find_row_by_key(&focus_page, "blk-run").expect("running row on focus");
        assert!(running_row.is_activatable());

        // Activating the running row opens the editor and popping returns to Focus.
        let running_list = running_row
            .parent()
            .and_then(|p| p.downcast::<gtk::ListBox>().ok())
            .expect("running row parent is ListBox");
        running_list.emit_by_name::<()>("row-activated", &[&running_row]);
        assert_eq!(ctx.current_page(), "blocks");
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
    assert!(proto.description.contains("&lt;json&gt; &amp; eof"));
    assert!(proto.description.contains("Restart or update"));

    let unavail = offline_presentation(Some(&ClientError::Unavailable("timed out".into())));
    assert_eq!(unavail.command, None);
    assert!(unavail.description.contains("timed out"));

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
        encrypted_dns: false,
        https_filter: false,
        tunnels: false,
        freeze: false,
        restart_lock: true,
        hardcore: false,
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
fn windows_hides_freeze_and_empty_settings_and_falls_back_to_focus() {
    let caps = windows_caps();
    let s = status_with_hardcore(1000.0, 0.0);

    assert!(page_visible("focus", &caps, Some(&s)));
    assert!(page_visible("blocks", &caps, Some(&s)));
    assert!(page_visible("stats", &caps, Some(&s)));
    assert!(!page_visible("freeze", &caps, Some(&s)));
    assert!(!page_visible("settings", &caps, Some(&s)));

    assert_eq!(resolve_page("freeze", &caps, Some(&s)).name, "focus");
    assert_eq!(resolve_page("settings", &caps, Some(&s)).name, "focus");
    assert_eq!(resolve_page("blocks", &caps, Some(&s)).name, "blocks");
    assert_eq!(resolve_page("unknown", &caps, Some(&s)).name, "focus");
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

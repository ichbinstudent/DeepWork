mod dialogs;
mod editor;

use super::*;
use crate::announce::capture_announcements;
use crate::util::has_focus_within;
use crate::util::tests::{Find, activate, assert_controls_exposed, pump_events};
use crate::util::tests::{run_on_gtk_thread, wait_for};
use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::{
    BlockStatus, BrowserPolicyStatus, Capabilities, HardcoreStatus, NetStatus, Status, UnlockScope,
};
use gtk::AccessibleAnnouncementPriority as Priority;
use std::cell::Cell;
use std::ops::Deref;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;
#[cfg(unix)]
use {
    deepwork_core::protocol::{Request, Response},
    deepwork_core::testing::MockDaemon,
    std::sync::{Arc, Mutex},
};

/// A block of example.com.
pub(crate) fn block(id: &str, name: &str) -> BlockStatus {
    let config = make!(BlockConfig, name: name, websites: ["example.com"], lock: LockKind::None);
    make!(BlockStatus, id: id, config: config, effective_website_count: 1)
}

pub(crate) fn locked(mut block: BlockStatus) -> BlockStatus {
    (block.locked, block.config_mut().lock) = (true, LockKind::Random);
    block
}

/// The same with half an hour left.
pub(crate) fn running(id: &str, name: &str) -> BlockStatus {
    let now = deepwork_core::now();
    make!(
        BlockStatus, ..block(id, name), active: true, enforcing: true, window_start: Some(now - 60.0),
        window_end: Some(now + 1800.0), session_until: now + 1800.0,
    )
}

pub(crate) fn status(config_version: u64, blocks: impl Into<Vec<BlockStatus>>) -> Status {
    make!(
        Status, version: deepwork_core::VERSION, now: deepwork_core::now(), blocks: blocks.into(),
        capabilities: Capabilities::all("Linux"), config_version: config_version,
    )
}

/// Reuse a single registered `adw::Application` on the dedicated GTK test thread;
/// registering multiple `adw::Application` instances in the same process fails on Windows.
pub(crate) fn test_app() -> adw::Application {
    thread_local! {
        static APP: adw::Application = {
            let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
            app.register(gio::Cancellable::NONE).unwrap();
            app
        };
    }
    APP.with(Clone::clone)
}

/// The app's window, until the end of a test.
pub(crate) struct TestCtx(Rc<Ctx>);

impl Deref for TestCtx {
    type Target = Rc<Ctx>;

    fn deref(&self) -> &Rc<Ctx> {
        &self.0
    }
}

impl Drop for TestCtx {
    fn drop(&mut self) {
        while let Some(dialog) = self.window.visible_dialog() {
            dialog.force_close();
        }
        self.window.destroy();
        pump_events();
    }
}

pub(crate) fn ctx_with(store: Rc<Store>, status: Status) -> TestCtx {
    store.set_ui_visible(true);
    store.set_status(Ok(status), false);
    TestCtx(build(&test_app(), store, Rc::new(Cell::new(false))))
}

pub(crate) fn test_ctx(blocks: impl Into<Vec<BlockStatus>>) -> TestCtx {
    ctx_with(Store::offline(), status(1, blocks))
}

/// An open window and a service with `block`, which anyone can unlock. It
/// answers other requests with `answer`.
#[cfg(unix)]
pub(crate) fn with_service(
    block: &BlockStatus,
    mut answer: impl FnMut(&mut BlockStatus, Request) -> Response + Send + 'static,
) -> (MockDaemon, TestCtx) {
    let state = Mutex::new(block.clone());
    let daemon = MockDaemon::start(move |request| {
        let mut b = state.lock().unwrap();
        match request {
            Request::Status { .. } => Response::ok(status(2, [b.clone()])),
            Request::Unlock { scope, .. } => {
                match scope {
                    UnlockScope::Session => b.session_locked = false,
                    UnlockScope::Settings => b.settings_locked = false,
                }
                b.locked = b.session_locked || b.settings_locked;
                (b.cooldown_unlock_at, b.cooldown_claim_until) = (0.0, 0.0);
                Response::ok(())
            }
            request => answer(&mut b, request),
        }
    });
    let store = Rc::new(Store::with_client(daemon.client()));
    let ctx = ctx_with(store, status(1, [block.clone()]));
    ctx.open();
    (daemon, ctx)
}

impl Ctx {
    pub(crate) fn open(&self) {
        self.window.present();
        wait_for(|| self.window.is_mapped());
    }

    /// The page on top of the list of blocks, such as an editor.
    pub(crate) fn page(&self) -> adw::NavigationPage {
        self.blocks_nav.visible_page().unwrap()
    }

    pub(crate) fn at_list(&self) -> bool {
        self.page().tag().as_deref() == Some("list")
    }

    pub(crate) fn edit<'a>(
        self: &Rc<Self>,
        block: impl Into<Option<&'a BlockStatus>>,
    ) -> adw::NavigationPage {
        crate::editor::open(self, block.into());
        self.page()
    }

    #[track_caller]
    pub(crate) fn dialog(&self) -> adw::Dialog {
        self.window.visible_dialog().unwrap()
    }

    #[track_caller]
    pub(crate) fn alert(&self, heading: &str) -> adw::AlertDialog {
        let alert = self.dialog().downcast::<adw::AlertDialog>().unwrap();
        assert_eq!(alert.heading().as_deref(), Some(heading));
        alert
    }

    fn run(&self, action: &str) {
        WidgetExt::activate_action(&self.window, action, None).unwrap();
    }

    fn banner(&self, name: &str) -> adw::Banner {
        self.window.get(|b: &adw::Banner| b.widget_name() == name)
    }
}

impl Store {
    pub(crate) fn show(self: &Rc<Self>, version: u64, blocks: impl Into<Vec<BlockStatus>>) {
        self.set_status(Ok(status(version, blocks)), false);
    }
}

#[test]
fn controls_are_exposed_to_assistive_technologies() {
    run_on_gtk_thread(|| {
        let (idle, running) = (
            block("blk-idle", "Social"),
            running("blk-running", "Deep Focus"),
        );
        let ctx = test_ctx([idle.clone(), running.clone()]);
        let check = || assert_controls_exposed(ctx.window.upcast_ref());
        for page in ["focus", "coach", "freeze", "stats", "settings"] {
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
        crate::dialogs::extension_setup(&ctx);
        check();
        ctx.edit(&idle);
        check();
    });
}

#[test]
fn focus_page_renders_chevrons_quick_start_and_activates_running_rows() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let focus = ctx.window.stack_page("focus");
        assert!(!focus.has(|_: &gtk::DropDown| true));
        assert!(focus.find_button("Start…").is_none());
        let create = focus.button("Create Your First Block");
        let quick_start: gtk::Button = focus.control("quick-start");
        assert!(create.get_visible() && !quick_start.get_visible());

        let idle = block("blk-idle", "Social");
        ctx.store.show(2, [idle.clone()]);
        assert!(!create.get_visible() && quick_start.get_visible());
        assert!(quick_start.label().unwrap().starts_with("Start Social · "));
        let row = focus.row("blk-idle");
        assert!(row.has_icon("go-next-symbolic"));
        assert!(row.find_button("Start").is_some());

        ctx.store.show(3, [running("blk-run", "Deep Work"), idle]);
        assert!(!create.get_visible() && !quick_start.get_visible());
        let row = focus.row("blk-run");
        assert!(row.is_activatable());
        assert!(row.has_icon("go-next-symbolic"));

        // A running row leads to the editor, on the same sidebar page.
        activate(&row);
        assert_eq!(ctx.current_page(), "focus");
        assert!(!ctx.at_list());
        assert!(ctx.blocks_nav.pop());
        assert_eq!(ctx.current_page(), "focus");
    });
}

#[test]
fn focus_quick_start_opens_start_dialog_for_locked_block() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([locked(block("blk-locked", "Deep Focus"))]);
        let quick_start: gtk::Button = ctx.window.stack_page("focus").control("quick-start");
        assert!(quick_start.get_visible());
        assert!(
            quick_start
                .label()
                .unwrap()
                .starts_with("Start Deep Focus · ")
        );
        quick_start.emit_clicked();
        assert_eq!(ctx.dialog().title(), "Start block");
    });
}

#[test]
fn offline_presentation_tailors_copy_and_command_visibility() {
    let refused = |message: &str| ClientError::Refused {
        message: message.into(),
        code: None,
    };
    let broken_pipe = || ClientError::Unavailable("Broken pipe (os error 32)".into());
    let proto = || ClientError::Protocol("bad <json> & eof".into());
    let mut states = std::collections::BTreeSet::new();
    for (error, command, icon, title, description) in [
        (
            ClientError::ServiceNotRunning,
            Some(START_SERVICE),
            "dw-shield-symbolic",
            "isn't running",
            "",
        ),
        (
            ClientError::PermissionDenied,
            Some(PERMISSION_CMD),
            "changes-prevent-symbolic",
            "denied",
            "permission",
        ),
        (
            ClientError::SpoofedService,
            None,
            "dialog-warning-symbolic",
            "Security warning",
            "Restart the computer",
        ),
        (
            proto(),
            None,
            "dialog-error-symbolic",
            "",
            "Restart or update",
        ),
        (broken_pipe(), None, "", "", "currently unavailable"),
    ] {
        let page = offline_presentation(Some(&error));
        assert_eq!(page.command, command, "{error:?}");
        assert!(
            icon.is_empty() || page.icon == icon,
            "{error:?}: {}",
            page.icon
        );
        assert!(page.title.contains(title), "{}", page.title);
        assert!(
            page.description.contains(description),
            "{}",
            page.description
        );
        for detail in ["bad", "eof", "Broken pipe", "os error"] {
            assert!(!page.description.contains(detail), "{}", page.description);
        }
        states.insert(page.alert_state);
    }
    assert_eq!(states.len(), 5);

    let page = offline_presentation(Some(&refused("The service is busy & locked.")));
    assert_eq!(page.command, None);
    assert_eq!(page.description, "The service is busy &amp; locked.");
    let page = offline_presentation(Some(&refused("   ")));
    assert!(page.description.contains("currently unavailable"));
}

#[test]
fn offline_page_hides_command_row_when_no_command_and_shows_copy_controls() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let offline = ctx.window.stack_page("offline");
        let command = offline.button("Copy command").parent().unwrap();
        let diagnostics = offline.button("Copy diagnostics");
        for (error, has_command) in [
            (ClientError::ServiceNotRunning, true),
            (ClientError::PermissionDenied, true),
            (ClientError::SpoofedService, false),
            (ClientError::Protocol("bad json".into()), false),
            (ClientError::Unavailable("broken pipe".into()), false),
        ] {
            ctx.store.set_status(Err(error), false);
            assert_eq!(command.get_visible(), has_command);
            assert!(diagnostics.get_visible());
        }
    });
}

#[test]
fn version_mismatch_banner_handles_direction_equality_and_unparseable() {
    assert_eq!(version_mismatch_banner("0.4.0", "0.4.0"), None);
    assert_eq!(version_mismatch_banner("0.4.0", ""), None);
    for (app, service, quit, text) in [
        ("0.3.0", "0.10.0", true, "Quit and reopen the app"),
        (
            "0.10.0",
            "0.3.0",
            false,
            "Update or restart the DeepWork service",
        ),
        (
            "0.4.0",
            "dev-build",
            false,
            "Restart or update both the app and the service",
        ),
    ] {
        let banner = version_mismatch_banner(app, service).unwrap();
        assert_eq!(banner.show_quit_button, quit);
        assert!(banner.title.contains(text), "{}", banner.title);
    }
}

fn windows_caps() -> Capabilities {
    make!(
        Capabilities, os: "Windows", websites: true, website_allowlist: true, browser_policies: true,
        chromium_policies: true, firefox_policies: true, apps: true, app_allowlist: true,
        window_titles: true, restart_lock: true, usage_limit_apps: true, idle_detection: true,
        foreground_metering: true,
    )
}

fn macos_caps() -> Capabilities {
    make!(
        Capabilities, os: "macOS", websites: true, browser_policies: true, firefox_policies: true,
        restart_lock: true,
    )
}

#[test]
fn pages_and_settings_are_there_when_they_have_something_to_offer() {
    let idle = make!(Status, now: 1000.0);
    let hardcore = HardcoreStatus {
        until: 2000.0,
        warnings: vec![],
    };
    let hardcore = make!(Status, now: 1000.0, hardcore: hardcore);
    let check = |caps: Capabilities, status: &Status, freeze: bool| {
        let resolved = |page| resolve_page(page, &caps, Some(status)).name;
        for (page, visible) in [
            ("focus", true),
            ("coach", true),
            ("blocks", false),
            ("stats", true),
            ("settings", true),
            ("freeze", freeze),
        ] {
            assert_eq!(
                page_visible(page, &caps, Some(status)),
                visible,
                "{} {page}",
                caps.os
            );
            assert_eq!(resolved(page), if visible { page } else { "focus" });
        }
        assert_eq!(resolved("unknown"), "focus");
    };
    check(windows_caps(), &idle, false);
    check(macos_caps(), &idle, false);
    check(
        make!(Capabilities, ..windows_caps(), encrypted_dns: true),
        &idle,
        false,
    );
    check(
        make!(Capabilities, ..windows_caps(), https_filter: true),
        &idle,
        false,
    );
    check(windows_caps(), &hardcore, false);
    // Linux without nftables, with it, and an old service that doesn't say.
    check(make!(Capabilities, os: "Linux", freeze: true), &idle, true);
    check(Capabilities::all("Linux"), &idle, true);
    check(Capabilities::all(""), &idle, true);
    assert!(!pages::settings::LIMITS.is_empty());
}

#[test]
fn settings_page_gates_sections_and_skips_firewall_announcements_on_windows_and_macos() {
    run_on_gtk_thread(|| {
        for caps in [windows_caps(), macos_caps()] {
            let error = Some("unexpected firewall error".to_string());
            let net = make!(NetStatus, firewall_available: false, error: error);
            let status = make!(Status, ..status(1, []), capabilities: caps.clone(), net: net);
            let ctx = ctx_with(Store::offline(), status);
            ctx.go("settings");
            assert_eq!(ctx.current_page(), "settings");

            let settings = ctx.window.stack_page("settings");
            for (group, visible) in [
                ("Notifications", true),
                ("Backup and transfer", true),
                ("Help", true),
                ("Website blocking", false),
                ("Hardcore mode", false),
            ] {
                assert_eq!(
                    settings.group(group).get_visible(),
                    visible,
                    "{} {group}",
                    caps.os
                );
            }
            assert!(!ctx.has_announcement_state("firewall"), "{}", caps.os);

            // A service on Linux does have a firewall.
            ctx.store.show(2, []);
            assert!(settings.group("Website blocking").get_visible());
            assert!(ctx.has_announcement_state("firewall"));
        }
    });
}

#[test]
fn debug_shot_waits_until_it_is_ready_or_out_of_time() {
    let probe = |size: (i32, i32), has_node, has_renderer| DebugShotProbe {
        width: size.0,
        height: size.1,
        has_node,
        has_renderer,
    };
    let decide = |probe, elapsed| decide_debug_shot(probe, elapsed, DEBUG_SHOT_DEADLINE);
    let (early, late) = (Duration::from_millis(2500), DEBUG_SHOT_DEADLINE);
    let (ready, unready) = (probe((1000, 760), true, true), probe((0, 0), false, true));
    for probe in [
        unready,
        probe((1000, 0), true, true),
        probe((1000, 760), false, true),
        probe((1000, 760), true, false),
    ] {
        assert_eq!(decide(probe, early), DebugShotAction::Retry);
    }
    assert_eq!(decide(ready, early), DebugShotAction::Capture);
    assert_eq!(decide(ready, late), DebugShotAction::Capture);
    assert_eq!(decide(unready, late), DebugShotAction::Timeout);
    assert_eq!(
        decide(unready, late + Duration::from_millis(250)),
        DebugShotAction::Timeout
    );
}

#[test]
fn debug_shot_plan_parses_batch_pages_and_preserves_single_page_mode() {
    assert_eq!(
        parse_debug_pages(" focus , blocks, , settings "),
        ["focus", "blocks", "settings"]
    );
    assert!(parse_debug_pages(" , , ").is_empty());
    assert!(resolve_debug_shot_plan(Some("focus,settings"), None).is_empty());
    assert!(resolve_debug_shot_plan(Some("focus,settings"), Some("   ")).is_empty());

    // Each page has its own file in a folder.
    let dir = Path::new("/tmp/shots");
    let target = |page: &str| DebugShotTarget {
        page: Some(page.into()),
        path: dir.join(format!("{page}.png")),
    };
    let batch = resolve_debug_shot_plan(Some("focus, blocks, settings"), Some("/tmp/shots"));
    assert_eq!(batch, ["focus", "blocks", "settings"].map(target));

    // Without pages there is a single file.
    for pages in [None, Some(" , ")] {
        let single = resolve_debug_shot_plan(pages, Some("/tmp/focus.png"));
        assert_eq!(
            single,
            [DebugShotTarget {
                page: None,
                path: "/tmp/focus.png".into()
            }]
        );
    }
}

#[test]
fn state_recovery_banner_formats_copy_and_optional_corrupt_path() {
    assert_eq!(state_recovery_banner(None), None);
    let fallback = StateRecoveryStatus {
        outcome: StateRecoveryOutcome::ResetToEmpty,
        reason: String::new(),
        corrupt_path: None,
    };
    let fallback = state_recovery_banner(Some(&fallback)).unwrap();
    assert!(fallback.title.contains("started without saved blocks"));
    assert!(!fallback.title.contains("Unreadable file saved at"));
}

#[cfg(unix)]
#[test]
fn state_recovery_banner_shows_announces_and_dismisses() {
    run_on_gtk_thread(|| {
        let notice = StateRecoveryStatus {
            outcome: StateRecoveryOutcome::RestoredFromBackup,
            reason: "Saved state could not be read, so DeepWork restored the previous backup."
                .into(),
            corrupt_path: Some("/var/lib/deepwork/state.json.corrupt".into()),
        };
        let recovery = Arc::new(Mutex::new(Some(notice.clone())));
        let known = recovery.clone();
        let daemon = MockDaemon::start(move |request| match request {
            Request::Status { .. } => {
                let recovery = known.lock().unwrap().clone();
                Response::ok(make!(Status, ..status(1, []), state_recovery: recovery))
            }
            Request::DismissStateRecovery => {
                *known.lock().unwrap() = None;
                Response::ok(())
            }
            _ => Response::err("unexpected request"),
        });
        let store = Rc::new(Store::with_client(daemon.client()));
        let initial = make!(Status, ..status(1, []), state_recovery: Some(notice.clone()));
        let ctx = ctx_with(store, initial);

        let banner = ctx.banner("state-recovery-banner");
        assert!(banner.is_revealed());
        assert!(banner.title().contains("restored the previous backup"));
        assert!(
            banner
                .title()
                .contains("/var/lib/deepwork/state.json.corrupt")
        );
        assert_eq!(banner.button_label().as_deref(), Some("Dismiss"));
        // It was announced already.
        let shown = state_recovery_banner(Some(&notice)).unwrap();
        let (state, title) = (&shown.alert_state, Some(shown.title.as_str()));
        assert!(!ctx.announce_alert("state_recovery", state, title, Priority::High));

        banner.emit_by_name::<()>("button-clicked", &[]);
        wait_for(|| !banner.is_revealed());
        assert!(recovery.lock().unwrap().is_none());
    });
}

#[test]
fn browser_policy_banner_prioritizes_warnings_and_hides_when_clean() {
    let check = |status: &BrowserPolicyStatus, text: &str, priority| {
        let banner = browser_policy_banner(status).unwrap();
        assert!(banner.title.contains(text), "{}", banner.title);
        assert_eq!(banner.priority, priority);
    };
    // The most important warning is shown first.
    let mut status = make!(
        BrowserPolicyStatus, error: Some("write failed".into()), firefox_skipped_non_admin: true,
        firefox_restart_required: true, chromium_blocked_truncated: 4,
        firefox_exceptions_suppressed: 2,
    );
    check(&status, "Couldn't update browser policies", Priority::High);
    status.error = None;
    check(&status, "Firefox was skipped", Priority::High);
    status.firefox_skipped_non_admin = false;
    check(&status, "Restart Firefox", Priority::High);
    status.firefox_restart_required = false;
    check(&status, "1,000-entry", Priority::Medium);
    status.chromium_blocked_truncated = 0;
    check(&status, "stricter blocks", Priority::Medium);
    status.firefox_exceptions_suppressed = 0;
    assert_eq!(browser_policy_banner(&status), None);

    // The block is over, but Firefox still has it.
    let over = make!(BrowserPolicyStatus, firefox_restart_to_unblock: true);
    check(&over, "Restart Firefox to open", Priority::Medium);
}

#[test]
fn browser_policy_banner_shows_announces_opens_settings_and_hides_when_resolved() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let banner = ctx.banner("browser-policy-banner");
        assert!(!banner.is_revealed());

        let policies = make!(BrowserPolicyStatus, firefox_restart_required: true);
        let warned = make!(Status, ..status(2, []), browser_policies: policies.clone());
        ctx.store.set_status(Ok(warned), false);
        assert!(banner.is_revealed());
        assert!(banner.title().contains("Restart Firefox"));
        assert_eq!(banner.button_label().as_deref(), Some("Open Settings"));
        // It was announced already.
        let shown = browser_policy_banner(&policies).unwrap();
        let (state, title) = (&shown.alert_state, Some(shown.title.as_str()));
        assert!(!ctx.announce_alert("browser_policy", state, title, shown.priority));

        assert_eq!(ctx.current_page(), "focus");
        banner.emit_by_name::<()>("button-clicked", &[]);
        assert_eq!(ctx.current_page(), "settings");
        ctx.store.show(3, []);
        assert!(!banner.is_revealed());
    });
}

/// The tests with a service of its own are for Unix only.
#[cfg(unix)]
#[test]
fn sync_banner_tells_that_nothing_arrives_for_days() {
    use crate::sync::tests::sync_reports;
    use deepwork_core::sync::{Problem, Report};
    use deepwork_core::testing::stop_clock;

    run_on_gtk_thread(|| {
        /// 2027-01-15T08:00:00Z
        const NOW: f64 = 1_800_000_000.0;
        stop_clock(NOW);
        let ctx = test_ctx([]);
        let banner = ctx.banner("sync-banner");
        let place = || Some(Problem::Place("The folder isn't there".into()));
        let report = |problem, days: f64| {
            let worked_at = NOW - days * 86_400.0;
            sync_reports(
                &ctx.sync,
                make!(Report, problem: problem, worked_at: worked_at),
            );
            banner.is_revealed()
        };
        assert!(!report(None, 9.0) && !report(place(), 2.0));
        // It never worked: the user is still setting it up.
        assert!(!report(place(), NOW / 86_400.0));
        assert!(report(place(), 4.0));
        assert_eq!(
            banner.title(),
            "Your computers haven't synced since Jan 11."
        );

        banner.emit_by_name::<()>("button-clicked", &[]);
        assert_eq!(ctx.current_page(), "settings");
        assert!(!report(place(), 4.0), "the user knows");
        assert!(report(Some(Problem::Outdated("Laptop".into())), 0.0));
        assert!(banner.title().contains("“Laptop” has a newer DeepWork"));
        assert!(!report(None, 0.0));
    });
}

fn with_sites(mut block: BlockStatus, sites: &[&str]) -> BlockStatus {
    block.config_mut().websites = sites.iter().map(|s| s.to_string()).collect();
    block
}

#[test]
fn focus_search_filters_idle_blocks_shows_empty_state_and_preserves_query_on_poll() {
    run_on_gtk_thread(|| {
        let video = with_sites(block("b1", "Video Sites"), &["youtube.com"]);
        let mut social = block("b2", "Social Media");
        social.config_mut().lists = vec!["social".into()];
        let mut games = locked(block("b3", "Games"));
        games.config_mut().apps = vec!["steam".into()];
        let blocks = [video.clone(), social, games];
        let ctx = test_ctx(blocks.clone());
        let focus = ctx.window.stack_page("focus");
        let start_session = focus.button("Start session");
        assert!(start_session.get_visible());

        let (bar, entry) = (
            focus.only::<gtk::SearchBar>(),
            focus.only::<gtk::SearchEntry>(),
        );
        let found = || ["b1", "b2", "b3"].map(|id| focus.find_row(id).is_some());
        let searching = || (bar.is_search_mode(), entry.text());
        assert!(!bar.is_search_mode());
        ctx.run("win.focus-search");
        assert!(bar.is_search_mode());
        entry.set_text("video");
        assert_eq!(found(), [true, false, false]);
        // The next status leaves the search as it is.
        ctx.store.show(1, blocks);
        assert_eq!(entry.text(), "video");
        assert_eq!(found(), [true, false, false]);

        entry.set_text("zzzz-no-match");
        assert_eq!(found(), [false; 3]);
        let clear = focus.button("Clear search");
        assert!(clear.get_visible());
        assert!(!focus.button("Create Your First Block").get_visible());
        clear.emit_clicked();
        assert_eq!(searching(), (false, "".into()));
        assert_eq!(found(), [true; 3]);

        // Escape does the same.
        ctx.run("win.focus-search");
        entry.set_text("steam");
        assert_eq!(found(), [false, false, true]);
        entry.emit_by_name::<()>("stop-search", &[]);
        assert_eq!(searching(), (false, "".into()));
        assert_eq!(found(), [true; 3]);

        // A session needs more than one block.
        ctx.store.show(2, [video]);
        assert!(!start_session.get_visible());
    });
}

#[test]
fn focus_search_filters_running_and_idle_blocks_and_stays_available_when_all_run() {
    run_on_gtk_thread(|| {
        let mut video = with_sites(running("r1", "Video Sprint"), &["youtube.com"]);
        let news = with_sites(running("r2", "News Lock"), &["news.ycombinator.com"]);
        let idle = with_sites(block("i1", "Video Evening"), &["twitch.tv"]);
        let ctx = test_ctx([video.clone(), news.clone(), idle.clone()]);
        let focus = ctx.window.stack_page("focus");
        let (bar, entry) = (
            focus.only::<gtk::SearchBar>(),
            focus.only::<gtk::SearchEntry>(),
        );
        let (now, others) = (focus.group("Running now"), focus.group("Your blocks"));
        let groups = || (now.get_visible(), others.get_visible());
        let found = || ["r1", "r2", "i1"].map(|id| focus.find_row(id).is_some());

        ctx.run("win.focus-search");
        assert!(bar.is_search_mode());
        entry.set_text("video");
        assert_eq!(groups(), (true, true));
        assert_eq!(found(), [true, false, true]);

        // The time left goes on.
        let subtitle = || {
            let labels = focus.row("r1").all::<gtk::Label>();
            labels
                .iter()
                .rfind(|l| l.has_css_class("subtitle"))
                .unwrap()
                .label()
        };
        let before = subtitle();
        video.window_end = Some(deepwork_core::now() + 7200.0);
        ctx.store.show(1, [video.clone(), news.clone(), idle]);
        assert_ne!(subtitle(), before);

        entry.set_text("unmatched-xyz");
        assert_eq!(groups(), (false, false));
        assert!(focus.has(|l: &gtk::Label| l.label().contains("No blocks match “unmatched-xyz”")));
        let clear = focus.button("Clear search");
        assert!(clear.get_visible());
        clear.emit_clicked();
        assert!(!bar.is_search_mode());
        assert_eq!(groups(), (true, true));

        // When all blocks are running, there is still something to search.
        ctx.store.show(2, [video, news]);
        let icon = Some("system-search-symbolic");
        let button = focus.get(|b: &gtk::ToggleButton| b.icon_name().as_deref() == icon);
        assert!(button.get_visible() && !others.get_visible());
        ctx.run("win.focus-search");
        assert!(bar.is_search_mode());
        entry.set_text("news");
        assert_eq!(found(), [false, true, false]);
    });
}

#[test]
fn toast_and_toast_error_emit_single_announcements_with_expected_priority() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        ctx.open();
        let (saved, failed) = ("Exported 1 block to backup.json", "Couldn't save: denied");
        let announced = capture_announcements(|| ctx.toast(saved));
        assert_eq!(announced.len(), 1);
        assert_eq!(
            (announced[0].message.as_str(), announced[0].priority),
            (saved, Priority::Medium)
        );
        let announced = capture_announcements(|| ctx.toast_error(failed));
        assert_eq!(announced.len(), 1);
        assert_eq!(
            (announced[0].message.as_str(), announced[0].priority),
            (failed, Priority::High)
        );

        let toast = super::ctx::plain_toast("R&D <3 is on");
        assert!(!toast.uses_markup());
        assert_eq!(toast.title().as_deref(), Some("R&D <3 is on"));
    });
}

/// On a narrow window buttons go to a second line.
#[test]
fn narrow_action_rows_use_wrap_box_for_reflow() {
    run_on_gtk_thread(|| {
        let mut status = status(1, []);
        status.settings.block_quotes = vec!["Stay focused".into()];
        let ctx = ctx_with(Store::offline(), status);
        for (button, align) in [("Copy command", 0.5), ("Save schedule", 1.0)] {
            let row = ctx
                .window
                .button(button)
                .parent()
                .and_downcast::<adw::WrapBox>()
                .unwrap();
            assert_eq!(
                (row.child_spacing(), row.line_spacing(), row.align()),
                (8, 8, align)
            );
            assert_fits(&row);
        }
        let remove = ctx
            .window
            .get(|b: &gtk::Button| b.tooltip_text().as_deref() == Some("Remove quote"));
        crate::util::tests::assert_accessible_label(&remove, "Remove quote: Stay focused");
    });
}

pub(crate) fn assert_fits(row: &adw::WrapBox) {
    let (min, ..) = row.measure(gtk::Orientation::Horizontal, -1);
    assert!(min <= 320, "{min}");
}

#[test]
fn a_menu_left_open_is_closed_with_its_page() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([block("social", "Social")]);
        ctx.open();
        ctx.go("stats");
        let period: gtk::DropDown = ctx
            .window
            .get(|menu: &gtk::DropDown| menu.is_mapped() && menu.selected() == 1);
        period.only::<gtk::ToggleButton>().emit_clicked();
        let menu = period.only::<gtk::Popover>();
        wait_for(|| menu.is_mapped() && has_focus_within(&period));
        ctx.go("focus");
        assert!(!menu.get_visible());
        assert!(!has_focus_within(&period));
        ctx.go("stats");
        pump_events();
        assert!(!menu.get_visible());
    });
}

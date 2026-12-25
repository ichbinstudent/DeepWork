use super::*;
use crate::apps::{AppEntry, LazyIcon};
use crate::dialogs;
use crate::util::has_focus_within;
use crate::util::tests::{assert_accessible_label, search};
use deepwork_core::lists::LISTS;
use deepwork_core::model::{AppMode, CustomList};
use std::cell::RefCell;

fn app(name: &str, rules: &[&str]) -> AppEntry {
    AppEntry {
        name: name.into(),
        icon: LazyIcon::none(),
        rules: rules.iter().map(|r| r.to_string()).collect(),
        allow_path: None,
        detail: rules.join(", "),
    }
}

/// The rules that a dialog has chosen.
type Rules = Rc<RefCell<Vec<String>>>;

/// Choose apps. The rules in `locked` have to stay.
fn choose(
    ctx: &TestCtx,
    installed: &[AppEntry],
    running: &[AppEntry],
    mode: AppMode,
    locked: &[&str],
) -> (adw::Dialog, Rules) {
    let locked: Vec<String> = locked.iter().map(|r| r.to_string()).collect();
    let chosen = Rc::new(RefCell::new(locked.clone()));
    let toggle = with!([chosen], move |rules: &[String], add| {
        let mut chosen = chosen.borrow_mut();
        chosen.retain(|r| !rules.contains(r));
        if add {
            chosen.extend_from_slice(rules);
        }
        Ok(chosen.clone())
    });
    let start = [&locked[..], &locked];
    let dialog = dialogs::choose_app(ctx, installed, Some(running), mode, start, toggle);
    (dialog, chosen)
}

/// The lists of installed and running apps.
fn tabs(dialog: &adw::Dialog) -> [gtk::Widget; 2] {
    let stack: adw::ViewStack = dialog.only();
    ["installed", "running"].map(|tab| stack.child_by_name(tab).unwrap())
}

#[track_caller]
fn assert_locked(tab: &gtk::Widget, name: &str) {
    let check = tab.check(name);
    assert!(check.is_active() && !check.is_sensitive());
    let tooltip = tab.titled::<adw::ActionRow>(name).tooltip_text();
    assert!(tooltip.unwrap().contains("locked"));
}

#[test]
fn choose_app_shows_empty_placeholder_syncs_tabs_and_respects_locks() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let apps = [
            app("Firefox", &["firefox"]),
            app("Discord", &["discord"]),
            app("Steam", &["steam"]),
        ];
        let (dialog, rules) = choose(&ctx, &apps, &apps[..2], AppMode::Block, &["steam"]);
        let [installed, running] = tabs(&dialog);
        assert_locked(&installed, "Steam");

        // Both lists show the same choice.
        let checks = |name: &str| [installed.check(name), running.check(name)];
        let (firefox, discord) = (checks("Firefox"), checks("Discord"));
        let active = |checks: &[gtk::CheckButton; 2]| checks.each_ref().map(|c| c.is_active());
        assert_eq!(active(&firefox), [false; 2]);
        firefox[0].set_active(true);
        assert_eq!(active(&firefox), [true; 2]);
        assert_eq!(*rules.borrow(), ["steam", "firefox"]);
        discord[1].set_active(true);
        assert_eq!(active(&discord), [true; 2]);
        assert_eq!(*rules.borrow(), ["steam", "firefox", "discord"]);
        firefox[1].set_active(false);
        assert_eq!(active(&firefox), [false; 2]);
        assert_eq!(*rules.borrow(), ["steam", "discord"]);

        // The first label in an empty list says why.
        let entry: gtk::SearchEntry = dialog.only();
        for (query, text) in [
            ("zzzz-no-match", ["No matching", "apps"]),
            ("", ["No", "apps found"]),
        ] {
            search(&entry, query);
            for (tab, name) in [(&installed, "installed"), (&running, "running")] {
                assert!(tab.says(&format!("{} {name} {}", text[0], text[1])));
            }
        }
    });
}

#[test]
fn choose_app_toggle_error_displays_inline_banner_and_announces_high() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        ctx.open();
        let steam = [app("Steam", &["steam"])];
        let full = |_: &[String], _| Err("Maximum apps reached".into());
        let none = [&[][..], &[]];
        let dialog = dialogs::choose_app(&ctx, &steam, Some(&[]), AppMode::Block, none, full);
        wait_for(|| dialog.is_mapped());
        let check = dialog.check("Steam");
        let error: gtk::Box = dialog.with_class("form-error");
        assert!(!check.is_active() && !error.is_visible());
        let announced = capture_announcements(|| check.set_active(true));
        assert!(!check.is_active() && error.is_visible());
        assert_eq!(announced.len(), 1);
        let announced = (announced[0].message.as_str(), announced[0].priority);
        assert_eq!(announced, ("Maximum apps reached", Priority::High));
    });
}

#[test]
fn choose_app_paginates_500_entries_defers_icons_and_preserves_sync() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        ctx.open();
        let app = |i: usize| {
            let rule = format!("app-{i:03}");
            let rules: &[&str] = if i == 1 {
                &["multi-a", "multi-b"]
            } else {
                &[&rule]
            };
            let icon = LazyIcon::from_bgra(16, 16, vec![255; 16 * 16 * 4]);
            AppEntry {
                icon,
                ..app(&format!("App {i:03}"), rules)
            }
        };
        let apps: Vec<_> = (0..500).map(app).collect();
        let (dialog, rules) = choose(&ctx, &apps, &apps[..3], AppMode::Block, &["app-000"]);
        wait_for(|| dialog.is_mapped());
        let [installed, running] = tabs(&dialog);
        let count = || installed.all::<adw::ActionRow>().len();
        let resolved = |apps: &[AppEntry]| apps.iter().any(|a| a.icon.is_resolved());

        // There are 50 rows at first, and only icons that can be seen.
        assert_eq!(count(), 50);
        let first: adw::ActionRow = installed.titled("App 000");
        wait_for(|| first.is_mapped());
        assert!(apps[0].icon.is_resolved());
        assert!(!resolved(&apps[50..]));
        assert_locked(&installed, "App 000");

        // An app with two rules.
        let multi = [&installed, &running].map(|tab| tab.check("App 001"));
        let active = || multi.each_ref().map(|c| c.is_active());
        assert_eq!(active(), [false; 2]);
        multi[0].set_active(true);
        assert_eq!(active(), [true; 2]);
        assert_eq!(*rules.borrow(), ["app-000", "multi-a", "multi-b"]);
        multi[1].set_active(false);
        assert_eq!(active(), [false; 2]);
        assert_eq!(*rules.borrow(), ["app-000"]);

        installed
            .row("__more__")
            .emit_by_name::<()>("activated", &[]);
        assert_eq!(count(), 100);
        assert!(!resolved(&apps[100..]));
        let scrolled: gtk::ScrolledWindow = installed.only();
        scrolled.emit_by_name::<()>("edge-reached", &[&gtk::PositionType::Bottom]);
        assert_eq!(count(), 150);

        // The search knows all of them.
        let entry: gtk::SearchEntry = dialog.only();
        search(&entry, "aPP 499");
        assert_eq!(count(), 1);
        installed.check("App 499");
        search(&entry, "app 1");
        assert_eq!(count(), 50);
        let more: adw::ButtonRow = installed.row("__more__").downcast().unwrap();
        assert_eq!(more.title(), "Show 50 more (50 remaining)");
        search(&entry, "");
        assert_eq!(count(), 50);
    });
}

#[test]
fn more_apps_get_the_focus_and_are_announced() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        ctx.open();
        let app = |i| app(&format!("App {i:03}"), &[&format!("app-{i}")]);
        let apps: Vec<_> = (0..105).map(app).collect();
        for (mode, more, kind) in [
            (AppMode::Block, "__more__", ""),
            (AppMode::Allow, "__more_unavailable__", "unavailable "),
        ] {
            if mode == AppMode::Allow && !cfg!(target_os = "linux") {
                continue;
            }
            let (dialog, _) = choose(&ctx, &apps, &[], mode, &[]);
            wait_for(|| dialog.is_mapped());
            let expander = dialog.find(|_: &adw::ExpanderRow| true);
            if let Some(expander) = &expander {
                expander.set_expanded(true);
            }
            wait_for(|| dialog.row(more).is_mapped());
            // The next page also comes when the end of the list is in view.
            let heard = capture_announcements(|| {
                while let Some(more) = dialog.find_row(more) {
                    more.grab_focus();
                    more.emit_by_name::<()>("activated", &[]);
                    pump_events();
                }
            });
            let heard = heard.iter().filter(|a| a.message.starts_with("Loaded"));
            let heard: Vec<_> = heard.map(|a| (&*a.message, a.priority)).collect();
            let texts = [
                "50 more # apps, showing 100 of 105",
                "5 more # apps, showing all 105",
            ]
            .map(|text| format!("Loaded {}", text.replace("# ", kind)));
            assert_eq!(heard, texts.each_ref().map(|t| (&**t, Priority::Medium)));
            // The rows of apps that can't be allowed can't have the focus.
            let focus = gtk::prelude::GtkWindowExt::focus(&ctx.window).unwrap();
            let row = focus.ancestor(adw::PreferencesRow::static_type());
            assert!(row.is_some() || focus.is::<adw::PreferencesRow>());
            assert!(expander.is_none_or(|e| has_focus_within(&e)));
            dialog.force_close();
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn choose_app_linux_allow_mode_partitions_incompatible_apps_and_auto_expands_on_search() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        ctx.open();
        let packaged = |name: &str, kind: &str, id: &str| {
            let allow_path = Some(format!("{kind}:{id}"));
            AppEntry {
                allow_path,
                ..app(name, &[id])
            }
        };
        let apps = [
            packaged("Firefox", "flatpak", "org.mozilla.firefox"),
            packaged("Obsidian", "snap", "obsidian_obsidian"),
            app("Local Tool", &["local-tool"]),
            app("User Script", &["user-script"]),
        ];
        let (dialog, allowed) = choose(&ctx, &apps, &[], AppMode::Allow, &[]);
        wait_for(|| dialog.is_mapped());
        let [installed, _] = tabs(&dialog);
        let mut lists = installed.all::<gtk::ListBox>();
        lists.retain(|l| l.has_css_class("boxed-list"));
        let [available, unavailable] = &lists[..] else {
            panic!()
        };
        let expander: adw::ExpanderRow = installed.only();
        // The apps that can be allowed, and how many can't, if that is shown.
        let check = |apps: &[&str], others: Option<usize>, expanded: bool| {
            let rows = available.all::<adw::ActionRow>();
            assert!(rows.iter().all(|r| r.is_activatable()));
            let text = |r: &adw::ActionRow| format!("{}: {}", r.title(), r.subtitle().unwrap());
            assert_eq!(rows.iter().map(text).collect::<Vec<_>>(), apps);
            assert_eq!(unavailable.is_visible(), others.is_some());
            if let Some(others) = others {
                assert_eq!(
                    expander.title(),
                    format!("Unavailable in allow-only mode ({others})")
                );
                assert_eq!(expander.is_expanded(), expanded);
            }
        };
        let (firefox, obsidian) = (
            "Firefox: Flatpak · org.mozilla.firefox",
            "Obsidian: Snap · obsidian",
        );
        check(&[firefox, obsidian], Some(2), false);
        available.check("Firefox").set_active(true);
        assert_eq!(*allowed.borrow(), ["flatpak:org.mozilla.firefox"]);

        // The rest is shown when it is searched for.
        let entry: gtk::SearchEntry = dialog.only();
        let find = |query: &str| {
            search(&entry, query);
            pump_events();
        };
        find("Local Tool");
        check(&[], Some(1), true);
        let row: adw::ActionRow = unavailable.titled("Local Tool");
        let why = "Only system-installed apps can be verified for allow-only mode";
        assert_eq!(row.subtitle().as_deref(), Some(why));
        assert!(!row.is_activatable() && !row.is_sensitive());
        find("Firefox");
        check(&[firefox], None, false);
        find("");
        check(&[firefox, obsidian], Some(2), false);
    });
}

#[test]
fn app_and_list_chooser_checkbuttons_expose_contextual_accessible_labels() {
    run_on_gtk_thread(|| {
        let news = make!(CustomList, id: "cl-news", name: "News", websites: ["news.example.com"]);
        let ctx = ctx_with(
            Store::offline(),
            make!(Status, ..status(1, []), custom_lists: [news]),
        );
        ctx.open();
        let allow_path = Some("flatpak:org.mozilla.firefox".into());
        let apps = [AppEntry {
            allow_path,
            ..app("Firefox", &["firefox"])
        }];
        for (mode, label) in [
            (AppMode::Block, "Block Firefox"),
            (AppMode::Allow, "Allow Firefox"),
        ] {
            let (dialog, _) = choose(&ctx, &apps, &[], mode, &[]);
            wait_for(|| dialog.is_mapped());
            assert_accessible_label(&dialog.only::<gtk::CheckButton>(), label);
            dialog.force_close();
        }
        dialogs::choose_lists(&ctx, vec![], vec![], |_| {});
        let checks = ctx.dialog().all::<gtk::CheckButton>();
        assert_accessible_label(&checks[0], "Select custom list News");
        assert_accessible_label(&checks[1], &format!("Select filter list {}", LISTS[0].name));
    });
}

#[test]
fn start_session_select_all_scopes_to_visible_rows_and_reports_hidden_selections() {
    run_on_gtk_thread(|| {
        let blocks = [
            with_sites(block("b1", "Work"), &["slack.com"]),
            with_sites(block("b2", "Study"), &["slack.com"]),
            with_sites(block("b3", "Social"), &["reddit.com"]),
        ];
        let ctx = test_ctx(blocks.clone());
        ctx.open();
        dialogs::start_session(&ctx, &blocks);
        pump_events();
        let dialog = ctx.dialog();
        let (all, clear) = (dialog.button("Select all"), dialog.button("Clear"));
        let check = |checked: [bool; 3], text: &str, sensitive: (bool, bool)| {
            let is_checked = |id| dialog.row(id).only::<gtk::CheckButton>().is_active();
            assert_eq!(["b1", "b2", "b3"].map(is_checked), checked);
            assert!(dialog.says(text), "{text}");
            assert_eq!((all.is_sensitive(), clear.is_sensitive()), sensitive);
        };
        check([false; 3], "0 of 3 selected", (true, false));

        let filter: gtk::SearchEntry = dialog.only();
        filter.set_text("slack");
        all.emit_clicked();
        // The rows that the filter hides are still there.
        filter.set_text("");
        check([true, true, false], "2 of 3 selected", (true, true));
        filter.set_text("slack");
        assert!(dialog.says("2 of 3 selected"));
        assert!(!all.is_sensitive() && clear.is_sensitive());
        filter.set_text("reddit");
        assert!(dialog.says("2 of 3 selected (2 hidden)"));
        assert!(all.is_sensitive() && clear.is_sensitive());
        clear.emit_clicked();
        filter.set_text("");
        check([false; 3], "0 of 3 selected", (true, false));
    });
}

#[test]
fn unlock_random_challenge_is_selectable() {
    run_on_gtk_thread(|| {
        let locked = locked(running("blk-rand", "Deep Focus"));
        let ctx = test_ctx([locked.clone()]);
        dialogs::unlock(&ctx, &locked);
        assert!(
            ctx.dialog()
                .with_class::<gtk::Label>("challenge")
                .is_selectable()
        );
    });
}

#[test]
fn non_unlockable_locks_keep_blocking_explain_alert_dialog() {
    run_on_gtk_thread(|| {
        for (lock, heading) in [
            (LockKind::Strict, "Strict lock"),
            (LockKind::Hardcore, "Hardcore lock"),
            (LockKind::Restart, "Unlocks after a restart"),
            (LockKind::None, "Settings are protected"),
        ] {
            let mut b = make!(BlockStatus, ..running("blk-nonunlock", "Deep Focus"), locked: true);
            b.config_mut().lock = lock;
            let mut scope = UnlockScope::Session;
            if lock == LockKind::None {
                b = make!(BlockStatus, ..block("blk-nonunlock", "Deep Focus"), locked: true, protected: true);
                b.config_mut().protect_until = deepwork_core::now() + 3600.0;
                scope = UnlockScope::Settings;
            }
            let ctx = test_ctx([b.clone()]);
            crate::util::spawn(with!([ctx = *ctx], async move {
                drop(dialogs::unlock_block(&ctx, &b, scope).await)
            }));
            ctx.alert(heading);
        }
    });
}

#[cfg(unix)]
mod service {
    use super::*;
    use deepwork_core::model::EXIT_COOLDOWN_GRACE;
    use deepwork_core::protocol::{ErrorCode, ExitCooldownAction};
    use std::time::Instant;

    fn locked_by(lock: LockKind, active: bool) -> BlockStatus {
        let make = if active { running } else { block };
        let mut b = make!(
            BlockStatus, ..make("blk-locked", "Deep Focus"), locked: true, session_locked: active,
            settings_locked: true,
        );
        b.config_mut().lock = lock;
        b.config_mut().cooldown_minutes = 5;
        b
    }

    fn unexpected(_: &mut BlockStatus, request: Request) -> Response {
        Response::err(format!("unexpected {request:?}"))
    }

    impl TestCtx {
        fn wait_for_dialog(&self, title: &str) -> adw::Dialog {
            wait_for(|| {
                self.window
                    .visible_dialog()
                    .is_some_and(|d| d.title() == title)
            });
            assert!(!self.dialog().is::<adw::AlertDialog>());
            self.dialog()
        }

        fn wait_for_no_dialog(&self) {
            wait_for(|| self.window.visible_dialog().is_none());
        }

        fn enter_password(&self, button: &str) {
            let dialog = self.dialog();
            assert!(!dialog.is::<adw::AlertDialog>());
            dialog.only::<adw::PasswordEntryRow>().set_text("secret");
            dialog.press(button);
        }
    }

    const SETTINGS_UNLOCKED: &str = "Settings unlocked for “Deep Focus” (15 minutes)";

    /// What was announced politely, in this order.
    fn polite(announce: impl FnOnce()) -> Vec<String> {
        let mut announced = capture_announcements(announce);
        announced.retain(|a| a.priority == Priority::Medium);
        announced.into_iter().map(|a| a.message).collect()
    }

    #[test]
    fn standalone_unlock_emits_non_blocking_toast_without_alert_dialog() {
        run_on_gtk_thread(|| {
            let block = locked_by(LockKind::Password, true);
            let (_daemon, ctx) = with_service(&block, unexpected);
            let announced = polite(|| {
                dialogs::unlock(&ctx, &block);
                ctx.enter_password("Unlock Session");
                ctx.wait_for_no_dialog();
            });
            let unlocked = "Session unlocked for “Deep Focus” (5 minutes)";
            assert_eq!(
                announced.iter().filter(|a| *a == unlocked).count(),
                1,
                "{announced:?}"
            );
        });
    }

    #[test]
    fn pause_schedule_unlock_opens_pause_dialog_for_password_and_cooldown() {
        run_on_gtk_thread(|| {
            for lock in [LockKind::Password, LockKind::Cooldown] {
                let mut block = locked_by(lock, false);
                if lock == LockKind::Cooldown {
                    block.cooldown_claim_until = deepwork_core::now() + 240.0;
                }
                let (_daemon, ctx) = with_service(&block, unexpected);
                let announced = polite(|| {
                    dialogs::pause_schedule(&ctx, &block);
                    if lock == LockKind::Password {
                        ctx.enter_password("Unlock Settings");
                    } else {
                        ctx.dialog().press("Confirm Settings Unlock");
                    }
                    ctx.wait_for_dialog("Pause schedule");
                });
                assert!(
                    announced.iter().any(|a| a == SETTINGS_UNLOCKED),
                    "{announced:?}"
                );
            }
        });
    }

    #[test]
    fn skip_next_schedule_unlock_avoids_alert_and_preserves_outcome_toast_order() {
        run_on_gtk_thread(|| {
            let block = locked_by(LockKind::Password, false);
            let (_daemon, ctx) = with_service(&block, |b, request| match request {
                Request::SkipNextSchedule { .. } => Response::ok(()),
                request => unexpected(b, request),
            });
            let skipped = "Skipped next scheduled window for “Deep Focus”";
            let announced = polite(|| {
                dialogs::skip_next_schedule(&ctx, &block);
                ctx.enter_password("Unlock Settings");
                ctx.wait_for_no_dialog();
                // The next toast comes with the answer of the service.
                let start = Instant::now();
                wait_for(|| start.elapsed() > Duration::from_millis(100));
            });
            assert_eq!(announced, [SETTINGS_UNLOCKED, skipped]);

            // While it runs, there is another dialog to wait in.
            let block = locked_by(LockKind::Password, true);
            let (_daemon, ctx) = with_service(&block, |_, request| match request {
                Request::SkipNextSchedule { .. } => {
                    Response::refusal(Some(ErrorCode::Cooldown), "Cooldown required")
                }
                _ => Response::ok(()),
            });
            dialogs::skip_next_schedule(&ctx, &block);
            ctx.enter_password("Unlock Settings");
            ctx.wait_for_dialog("Skip next window");
        });
    }

    #[test]
    fn locked_banner_unlock_reopens_editor_with_preserved_draft_and_no_alert() {
        run_on_gtk_thread(|| {
            let block = locked_by(LockKind::Password, false);
            let (_daemon, ctx) = with_service(&block, unexpected);
            let page = ctx.edit(&block);
            page.titled::<adw::EntryRow>("Name")
                .set_text("Deep Focus Draft");
            let banner: gtk::Revealer = page.with_class("locked-banner");
            assert!(banner.reveals_child());
            let announced = polite(|| {
                banner.press("Unlock…");
                ctx.enter_password("Unlock Settings");
                ctx.wait_for_no_dialog();
            });
            assert!(
                announced.iter().any(|a| a == SETTINGS_UNLOCKED),
                "{announced:?}"
            );
            let page = ctx.page();
            assert_eq!(
                page.titled::<adw::EntryRow>("Name").text(),
                "Deep Focus Draft"
            );
            assert!(
                !page
                    .with_class::<gtk::Revealer>("locked-banner")
                    .reveals_child()
            );
        });
    }

    /// The time to stop this block ran out.
    fn expired() -> BlockStatus {
        make!(
            BlockStatus, ..running("blk-restart", "Deep Focus"),
            exit_cooldown_until: deepwork_core::now() - EXIT_COOLDOWN_GRACE - 5.0,
            exit_cooldown_action: Some(ExitCooldownAction::Stop),
        )
    }

    #[test]
    fn expired_exit_cooldown_dialog_restarts() {
        run_on_gtk_thread(|| {
            let calls = Arc::new(Mutex::new(vec![]));
            let block = expired();
            let (_daemon, ctx) = with_service(
                &block,
                with!([calls], move |b, request| {
                    let mut calls = calls.lock().unwrap();
                    match request {
                        Request::CancelExit { .. } => {
                            calls.push("cancel_exit");
                            (b.exit_cooldown_until, b.exit_cooldown_action) = (0.0, None);
                            Response::ok(())
                        }
                        Request::StopBlock { .. } => {
                            calls.push("stop_block");
                            b.exit_cooldown_until = deepwork_core::now() + 30.0;
                            b.exit_cooldown_action = Some(ExitCooldownAction::Stop);
                            Response::refusal(Some(ErrorCode::Cooldown), "Cooldown required")
                        }
                        _ => Response::ok(()),
                    }
                }),
            );
            dialogs::confirm_stop(&ctx, &block);
            let dialog = ctx.wait_for_dialog("Stop block");
            let [restart, extend, stop, keep] = [
                "Restart Cooldown",
                "Extend 1 min",
                "Stop Block",
                "Keep Running",
            ]
            .map(|label| dialog.button(label));
            assert!(restart.is_visible() && restart.is_sensitive());
            for (button, class, has) in [
                (&restart, "pill", true),
                (&restart, "destructive-action", false),
                (&restart, "suggested-action", false),
                (&keep, "suggested-action", true),
            ] {
                assert_eq!(button.has_css_class(class), has, "{class}");
            }
            assert!(!extend.is_visible() && !stop.is_sensitive());
            assert_eq!(dialog.default_widget().as_ref(), Some(keep.upcast_ref()));

            // It counts again, and the focus goes on to a button that is there.
            assert!(restart.grab_focus());
            restart.emit_clicked();
            wait_for(|| !restart.is_visible());
            assert_eq!(*calls.lock().unwrap(), ["cancel_exit", "stop_block"]);
            assert!(!extend.is_visible() && !stop.is_sensitive());
            assert!(has_focus_within(&keep));
        });
    }

    #[test]
    fn expired_exit_cooldown_dialog_handles_errors_and_completes() {
        run_on_gtk_thread(|| {
            let block = expired();
            let refused = Arc::new(Mutex::new(false));
            let (_daemon, ctx) = with_service(
                &block,
                with!([refused], move |b, request| {
                    let mut refused = refused.lock().unwrap();
                    match request {
                        Request::StopBlock { .. } if !*refused => {
                            *refused = true;
                            return Response::refusal(None, "Service temporarily busy");
                        }
                        Request::StopBlock { .. } => b.active = false,
                        _ => (b.exit_cooldown_until, b.exit_cooldown_action) = (0.0, None),
                    }
                    Response::ok(())
                }),
            );
            dialogs::confirm_stop(&ctx, &block);
            let restart = ctx.wait_for_dialog("Stop block").button("Restart Cooldown");
            restart.emit_clicked();
            wait_for(|| *refused.lock().unwrap() && restart.is_sensitive());
            assert!(restart.is_visible() && ctx.window.visible_dialog().is_some());
            assert!(ctx.store.block(&block.id).unwrap().active);
            restart.emit_clicked();
            ctx.wait_for_no_dialog();
        });
    }

    #[test]
    fn unlock_cooldown_zero_crossing_before_poll_confirms_unlock_without_idle_flash() {
        run_on_gtk_thread(|| {
            // The cooldown is over, but the service didn't say so yet.
            let mut block = locked_by(LockKind::Cooldown, true);
            block.cooldown_unlock_at = deepwork_core::now() - 1.0;
            let (_daemon, ctx) = with_service(&block, unexpected);
            dialogs::unlock(&ctx, &block);
            let dialog = ctx.dialog();
            assert!(dialog.find_button("Start Cooldown").is_none());
            let confirm = dialog.button("Confirm Session Unlock");
            assert!(confirm.is_visible());
            confirm.emit_clicked();
            ctx.wait_for_no_dialog();
        });
    }

    #[test]
    fn the_time_to_confirm_can_be_extended_or_given_up() {
        run_on_gtk_thread(|| {
            for (dialog, extend, extended, cancel, requests) in [
                (
                    "Stop block",
                    "Extend 1 min",
                    "Ready window extended by 1 minute",
                    "Keep Running",
                    ["extend", "cancel exit"],
                ),
                (
                    "Session cooldown unlock",
                    "Extend 5 min",
                    "Unlock claim window extended by 5 minutes",
                    "Cancel Cooldown",
                    ["extend", "cancel unlock"],
                ),
            ] {
                let now = deepwork_core::now();
                let block = if dialog == "Stop block" {
                    make!(
                        BlockStatus, ..running("b1", "Deep Focus"),
                        exit_cooldown_until: now - 1.0,
                        exit_cooldown_action: Some(ExitCooldownAction::Stop),
                    )
                } else {
                    make!(
                        BlockStatus, ..locked_by(LockKind::Cooldown, true),
                        cooldown_claim_until: now + 240.0,
                        cooldown_can_extend: true,
                    )
                };
                let calls = Arc::new(Mutex::new(vec![]));
                let (_daemon, ctx) = with_service(
                    &block,
                    with!([calls], move |b, request| {
                        let call = match request {
                            Request::ExtendExit { .. } => {
                                b.exit_cooldown_until = deepwork_core::now();
                                "extend"
                            }
                            Request::ExtendCooldownUnlock { .. } => {
                                b.cooldown_claim_until += 300.0;
                                "extend"
                            }
                            Request::CancelExit { .. } => "cancel exit",
                            Request::CancelCooldownUnlock { .. } => "cancel unlock",
                            request => return unexpected(b, request),
                        };
                        calls.lock().unwrap().push(call);
                        Response::ok(())
                    }),
                );
                if block.locked {
                    dialogs::unlock(&ctx, &block);
                } else {
                    dialogs::confirm_stop(&ctx, &block);
                }
                let dialog = ctx.wait_for_dialog(dialog);
                let announced = polite(|| {
                    wait_for(|| dialog.button(extend).is_mapped());
                    dialog.press(extend);
                    wait_for(|| calls.lock().unwrap().len() == 1);
                    wait_for(|| dialog.button(extend).is_sensitive());
                });
                assert!(announced.iter().any(|a| a == extended), "{announced:?}");
                dialog.press(cancel);
                ctx.wait_for_no_dialog();
                wait_for(|| calls.lock().unwrap().len() == 2);
                assert_eq!(*calls.lock().unwrap(), requests);
            }
        });
    }

    #[test]
    fn unlock_cooldown_start_and_cancel_errors_render_inline_without_window_toast() {
        run_on_gtk_thread(|| {
            for (label, message, left) in [
                ("Start Cooldown", "Cannot start cooldown while frozen", 0.0),
                ("Cancel Cooldown", "Cannot cancel cooldown right now", 300.0),
            ] {
                let mut block = locked_by(LockKind::Cooldown, true);
                if left > 0.0 {
                    block.cooldown_unlock_at = deepwork_core::now() + left;
                }
                let (_daemon, ctx) = with_service(&block, move |_, request| match request {
                    Request::RequestCooldownUnlock { .. } if left == 0.0 => Response::err(message),
                    Request::CancelCooldownUnlock { .. } if left > 0.0 => Response::err(message),
                    _ => Response::err("unexpected request"),
                });
                dialogs::unlock(&ctx, &block);
                let dialog = ctx.dialog();
                let error: gtk::Box = dialog.with_class("form-error");
                assert!(!error.is_visible());
                let button = dialog.button(label);
                wait_for(|| button.is_mapped());
                let announced = capture_announcements(|| {
                    button.emit_clicked();
                    wait_for(|| error.is_visible() && button.is_sensitive());
                });
                assert_eq!(ctx.dialog(), dialog);
                assert!(error.has(|l: &gtk::Label| l.text().contains(message)));
                // Only the dialog speaks, not the window behind it.
                assert_eq!(announced.len(), 1, "{announced:?}");
                assert_eq!(announced[0].message, message);
                assert_ne!(announced[0].widget, *ctx.window.upcast_ref::<gtk::Widget>());
            }
        });
    }
}

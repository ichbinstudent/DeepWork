use super::apps::*;
use super::lists::{Field, armed_blocks, prepare_fetched, toggle_list, validate_custom_list};
use super::unlock::{check_challenge, why_locked};
use super::{choose_lists, dialog_box, dialog_shell, dialog_shell_with_footer};
use crate::util::has_focus_within;
use crate::util::tests::{Find, assert_accessible_level, pump_events, run_on_gtk_thread};
use crate::window::tests::{ctx_with, test_ctx};
use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::lists::{LISTS, RemoteListFetch};
use deepwork_core::model::{BlockConfig, CustomList, LockKind, MAX_WEBSITES};
use deepwork_core::protocol::{BlockStatus, ExitCooldownAction, Status, UnlockScope};
use deepwork_core::testing::rows;
use gtk::AccessibleRole;
#[cfg(unix)]
use {crate::announce::capture_announcements, crate::util::tests::wait_for, std::rc::Rc};

fn domains(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("s{i}.example")).collect()
}

fn with_lists(id: &str, lists: &[&str]) -> BlockStatus {
    let lists: Vec<String> = lists.iter().map(|s| s.to_string()).collect();
    make!(BlockStatus, id: id, config: make!(BlockConfig, lists: lists))
}

fn focus(widget: &impl IsA<gtk::Widget>) {
    assert!(widget.grab_focus());
    pump_events();
    assert!(has_focus_within(widget));
}

#[test]
fn lists_from_the_web_are_cut_to_the_limit() {
    let max = MAX_WEBSITES;
    for (count, skipped, kept, left_out) in [
        (3, 0, 3, String::new()),
        (12, 3, 12, ", 3 lines skipped".into()),
        (max, 1, max, ", 1 line skipped".into()),
        (max + 7, 0, max, format!(", 7 over limit of {max}")),
        (
            max + 4,
            2,
            max,
            format!(", 4 over limit of {max}, 2 lines skipped"),
        ),
    ] {
        let fetched = RemoteListFetch {
            domains: domains(count),
            skipped,
            bytes_read: 128,
        };
        assert_eq!(prepare_fetched(fetched), (domains(kept), 128, left_out));
    }
}

#[test]
fn finds_blocks_that_count_down_to_a_change_of_a_list() {
    use ExitCooldownAction::{Stop, Update};
    let blocks = [
        ("b1", "custom:1", 120.0, Some(Update)),
        ("b2", "custom:1", 120.0, Some(Stop)),
        ("b3", "custom:1", 0.0, Some(Update)),
        ("b4", "custom:2", 120.0, Some(Update)),
        ("b5", "custom:1", 130.0, None),
    ];
    let blocks = blocks.map(|(id, list, until, action)| {
        make!(
            BlockStatus, ..with_lists(id, &[list]), exit_cooldown_until: until,
            exit_cooldown_action: action,
        )
    });
    assert_eq!(armed_blocks(&blocks, "custom:1"), ["b1", "b5"]);
}

#[test]
fn says_why_a_block_cannot_be_unlocked() {
    use LockKind::{Cooldown, Hardcore, None as NoLock, Password, Random, Restart, Strict};
    use UnlockScope::{Session, Settings};
    let (protect_until, start) = (1_800_003_600.0, Some(1_800_001_800.0));
    let (until, starts) = (format_time(protect_until), format_time(1_800_001_800.0));
    let active = |lock| {
        let config =
            make!(BlockConfig, name: "Deep Focus", lock: lock, protect_until: protect_until);
        make!(BlockStatus, config: config, active: true)
    };
    let protected = |lock| make!(BlockStatus, ..active(lock), active: false, protected: true);
    let committed = |lock, start: Option<f64>| {
        make!(
            BlockStatus, ..active(lock), active: false, commitment_locked: true,
            next_sched_start: start,
        )
    };
    let (soon, restart) = ("Scheduled window committed", "Unlocks after a restart");
    let ends = "can't be unlocked. It ends on its own when the time is up.";
    let never = "blocks can't be skipped, paused, or weakened once committed.";
    let restarted = "is committed until you restart your computer.";
    for (block, scope, heading, why) in [
        (active(Strict), Session, "Strict lock", ends.into()),
        (active(Hardcore), Session, "Hardcore lock", ends.into()),
        (
            protected(Strict),
            Settings,
            "Strict lock",
            format!("is strict, so its settings stay protected until {until}."),
        ),
        (
            committed(Hardcore, start),
            Settings,
            soon,
            format!("starts soon ({starts}) and is locked in. Hardcore {never}"),
        ),
        (
            committed(Hardcore, None),
            Settings,
            soon,
            format!("starts soon and is locked in. Hardcore {never}"),
        ),
        (
            committed(Strict, None),
            Settings,
            soon,
            format!("starts soon and is locked in. Strict {never}"),
        ),
        (
            active(Restart),
            Session,
            restart,
            "unlocks after you restart your computer. Blocking stays on until then.".into(),
        ),
        (
            protected(Restart),
            Settings,
            restart,
            format!("stays protected until you restart your computer (or until {until})."),
        ),
        (
            committed(Restart, start),
            Settings,
            restart,
            format!("starts soon ({starts}) and {restarted}"),
        ),
        (
            committed(Restart, None),
            Settings,
            restart,
            format!("starts soon and {restarted}"),
        ),
        (
            protected(NoLock),
            Settings,
            "Settings are protected",
            format!("is protected until {until}."),
        ),
    ] {
        assert_eq!(
            why_locked(&block, scope),
            Some((heading, format!("“Deep Focus” {why}")))
        );
    }
    // The others have a dialog to unlock them, or no lock.
    for lock in [NoLock, Random, Password, Cooldown] {
        assert_eq!(why_locked(&active(lock), Session), None, "{lock:?}");
    }
}

#[test]
fn compares_typed_text_with_the_challenge() {
    for (before, after, correct, wrong) in [
        ("", "A", 1, None),
        ("Ab", "Abx", 2, Some(3)),
        ("Abx", "Ab", 2, None),
        ("Ab3!", "Ab3!z", 5, None),
        ("Ab3!z", "Ab3!z?", 5, Some(6)),
    ] {
        let wrong = wrong.map(|n| format!("Character {n} doesn't match the challenge text."));
        assert_eq!(
            check_challenge(before, after, "Ab3!z"),
            Some((correct, wrong))
        );
    }
    // More than a character at once was pasted.
    for (before, after) in [("", "Ab"), ("A", "Ab3")] {
        assert_eq!(check_challenge(before, after, "Ab3!z"), None);
    }
}

#[test]
fn checks_custom_lists_before_they_are_saved() {
    let too_many = domains(MAX_WEBSITES + 1).join("\n");
    let limit = format!(
        "at most {MAX_WEBSITES} websites (currently {})",
        MAX_WEBSITES + 1
    );
    for (name, url, sites, field, message) in [
        (
            "   ",
            "",
            "example.com",
            Field::Name,
            "Enter a name for the custom list",
        ),
        (
            "News",
            "http://example.com/list.txt",
            "example.com",
            Field::Url,
            "https://",
        ),
        ("Huge", "", &too_many, Field::Websites, &limit),
    ] {
        let error = validate_custom_list(name, url, sites).unwrap_err();
        assert!(error.0 == field && error.1.contains(message), "{}", error.1);
    }
    let url = "https://example.com/hosts.txt";
    let sites = "# comment\n0.0.0.0 ads.example.com\nnot a domain!!!\ntracker.example.org\n";
    let list = make!(
        CustomList, name: "Ads & Trackers", source_url: Some(url.into()),
        websites: ["ads.example.com", "tracker.example.org"],
    );
    let saved = validate_custom_list("  Ads & Trackers  ", &format!("  {url}  "), sites);
    assert_eq!(saved.unwrap(), (list, 1));
    let list = make!(CustomList, name: "Manual", websites: ["example.com"]);
    assert_eq!(
        validate_custom_list("Manual", "   ", "example.com").unwrap(),
        (list, 0)
    );
}

#[test]
fn chosen_lists_keep_the_order_in_which_they_are_shown() {
    let (first, second) = (LISTS[0].id, LISTS[1].id);
    let custom = ["custom-a", "custom-b"].map(|id| make!(CustomList, id: id));
    // Lists that are gone are left out.
    let mut chosen = vec!["deleted".to_string()];
    for (list, on, expected) in [
        ("custom-b", true, &["custom-b"][..]),
        (second, true, &[second, "custom-b"]),
        ("custom-a", true, &[second, "custom-a", "custom-b"]),
        (first, true, &[first, second, "custom-a", "custom-b"]),
        ("custom-a", true, &[first, second, "custom-a", "custom-b"]),
        (first, false, &[second, "custom-a", "custom-b"]),
    ] {
        chosen = toggle_list(&chosen, list, on, &custom);
        assert_eq!(chosen, expected);
    }
}

fn check_heading(heading: &gtk::Label) {
    assert_eq!(heading.accessible_role(), AccessibleRole::Heading);
    assert_accessible_level(heading, 2);
    assert!(heading.has_css_class("heading") && heading.xalign() == 0.0);
}

#[test]
fn the_dialog_for_filter_lists_has_headings_and_asks_before_deleting() {
    run_on_gtk_thread(|| {
        let custom = [
            ("custom-0", "Unused"),
            ("custom-1", "News"),
            ("custom-2", "Both"),
        ]
        .map(|(id, name)| make!(CustomList, id: id, name: name));
        let blocks = [
            with_lists("b1", &["social", "custom-1"]),
            with_lists("b2", &["custom-2"]),
            with_lists("b3", &["custom-2", "custom-1"]),
            with_lists("b4", &["custom-2"]),
        ];
        let status = make!(Status, custom_lists: custom, blocks: blocks);
        let ctx = ctx_with(crate::store::Store::offline(), status);
        ctx.open();
        choose_lists(&ctx, vec![], vec!["custom-2".into()], |_| {});
        let dialog = ctx.dialog();
        for text in ["Custom lists", "Built-in lists"] {
            check_heading(&dialog.get(|l: &gtk::Label| l.label() == text));
        }
        for (id, name, from) in [
            ("custom-0", "Unused", ""),
            ("custom-1", "News", " and removes it from 2 blocks"),
        ] {
            dialog
                .row(id)
                .control::<gtk::Button>("delete")
                .emit_clicked();
            pump_events();
            let alert = ctx.alert(&format!("Delete “{name}”?"));
            let text =
                format!("This permanently deletes the custom list{from}. This can't be undone.");
            assert_eq!(alert.body(), text);
            alert.force_close();
            pump_events();
        }
        // A locked block keeps its lists.
        assert!(
            !dialog
                .row("custom-2")
                .control::<gtk::Button>("delete")
                .is_sensitive()
        );
        ctx.store.set_status(Ok(Status::default()), false);
        dialog.force_close();
        choose_lists(&ctx, vec![], vec![], |_| {});
        assert!(ctx.dialog().says("No custom lists yet"));
    });
}

#[cfg(unix)]
#[test]
fn a_new_custom_list_is_checked_and_saved() {
    use deepwork_core::protocol::{Capabilities, Request, Response};
    run_on_gtk_thread(|| {
        let mut lists: Vec<CustomList> = vec![];
        let daemon = deepwork_core::testing::MockDaemon::start(move |request| match request {
            Request::Status { .. } => Response::ok(make!(
                Status, version: deepwork_core::VERSION, custom_lists: lists.clone(),
                capabilities: Capabilities::all("Linux"), config_version: 1 + lists.len() as u64,
            )),
            Request::CreateCustomList { list } if list.name == "Full" => Response::err("Disk full"),
            Request::CreateCustomList { list } => {
                lists.push(CustomList {
                    id: "custom-1".into(),
                    ..list
                });
                Response::ok("custom-1")
            }
            request => Response::err(format!("unexpected {request:?}")),
        });
        let ctx = ctx_with(
            Rc::new(crate::store::Store::with_client(daemon.client())),
            Status::default(),
        );
        ctx.open();
        let chosen = Rc::new(std::cell::RefCell::new(vec![]));
        choose_lists(
            &ctx,
            vec![],
            vec![],
            with!([chosen], move |lists| *chosen.borrow_mut() = lists),
        );
        let is_new = |b: &gtk::Button| {
            b.find(|l: &gtk::Label| l.label() == "New custom list")
                .is_some()
        };
        ctx.dialog().get(is_new).emit_clicked();
        wait_for(|| ctx.dialog().title() == "New custom list");
        let dialog = ctx.dialog();
        wait_for(|| dialog.is_mapped());
        let view: gtk::TextView = dialog.only();
        check_heading(
            &dialog.get(|l: &gtk::Label| l.label().starts_with("Websites (one per line")),
        );
        // Tab leaves the field, but tabs in pasted hosts files stay.
        assert!(!view.accepts_tab() && view.relates(gtk::AccessibleRelation::LabelledBy));
        view.buffer()
            .set_text("0.0.0.0\tads.example.com\nnot a site!\n???");

        let name: adw::EntryRow = dialog.titled("List name");
        let url: adw::EntryRow = dialog.titled("HTTPS address of a list (optional)");
        let refused = |button: &str, field: &adw::EntryRow, why: &str| {
            dialog.press(button);
            wait_for(|| field.has_css_class("error"));
            assert!(
                has_focus_within(field) && dialog.has(|l: &gtk::Label| l.label().contains(why))
            );
        };
        refused("Create List", &name, "Enter a name");
        name.set_text("Full");
        assert!(!name.has_css_class("error"));
        url.set_text("http://example.com/list.txt");
        refused("Create List", &url, "https://");
        refused("Fetch", &url, "https://");
        url.set_text("");
        assert!(!url.has_css_class("error"));
        let save = dialog.button("Create List");
        pump_events();
        focus(&save);
        save.emit_clicked();
        wait_for(|| dialog.says("Disk full"));
        assert!(save.is_sensitive() && has_focus_within(&save));

        name.set_text("Ads");
        let heard = capture_announcements(|| {
            save.emit_clicked();
            wait_for(|| ctx.dialog().title() == "Filter lists");
        });
        assert!(
            heard
                .iter()
                .any(|a| a.message == "Created “Ads” (2 lines skipped)"),
            "{heard:?}"
        );
        assert_eq!(*chosen.borrow(), ["custom-1"]);
        let row = ctx.dialog().row("custom-1");
        assert!(row.only::<gtk::CheckButton>().is_active() && row.says("1 website"));
    });
}

#[test]
fn says_how_many_apps_there_are() {
    for [search, count, others, tab, text] in rows(
        " | 0  | 0 | installed | No installed apps found
         | 1  | 0 | running   | Loaded 1 running app
         | 12 | 0 | installed | Loaded 12 installed apps
         | 0  | 2 | installed | No selectable installed apps found, 2 unavailable
         | 1  | 3 | running   | Loaded 1 selectable running app, 3 unavailable
         | 4  | 2 | installed | Loaded 4 selectable installed apps, 2 unavailable
        x | 0 | 0 | installed | No matching installed apps
        x | 1 | 0 | running   | 1 matching running app
        x | 2 | 0 | installed | 2 matching installed apps
        x | 0 | 1 | installed | No matching selectable installed apps, 1 unavailable app shown
        x | 0 | 3 | installed | No matching selectable installed apps, 3 unavailable apps shown
        x | 1 | 2 | running   | 1 matching running app, 2 unavailable
        x | 3 | 1 | installed | 3 matching installed apps, 1 unavailable",
    ) {
        let [count, others] = [count, others].map(|n| n.parse().unwrap());
        assert_eq!(summary(count, others, tab, !search.is_empty()), text);
    }
}

#[test]
fn describes_apps_that_may_run_without_jargon() {
    for [rule, text] in rows(
        "flatpak:org.mozilla.firefox | Flatpak · org.mozilla.firefox
        snap:obsidian_obsidian       | Snap · obsidian
        snap:chromium_chromedriver   | Snap · chromium (chromedriver)
        /usr/bin/firefox             | /usr/bin/firefox",
    ) {
        assert_eq!(describe_allowed(rule), text);
    }
    let unavailable = UNAVAILABLE.to_lowercase();
    for jargon in ["flatpak:", "snap:", "root-owned", "executable"] {
        assert!(!unavailable.contains(jargon));
    }
}

#[test]
fn dialog_shell_wraps_plain_content_once_and_preserves_existing_scroller() {
    run_on_gtk_thread(|| {
        let scroller = |dialog: &adw::Dialog| {
            let view = dialog.child().and_downcast::<adw::ToolbarView>().unwrap();
            view.content()
                .and_downcast::<gtk::ScrolledWindow>()
                .unwrap()
        };
        let dialog = dialog_shell("Plain", 420, &dialog_box(12));
        assert_eq!(
            scroller(&dialog).hscrollbar_policy(),
            gtk::PolicyType::Never
        );
        assert!(scroller(&dialog).propagates_natural_height());
        assert!(dialog.follows_content_size());

        // A footer sits below the scroller, so it's always in view.
        let button = gtk::Button::with_label("Start");
        let dialog = dialog_shell_with_footer("Footer", 420, &dialog_box(12), &widgets![button]);
        assert!(button.is_ancestor(&dialog.child().unwrap()));
        assert!(
            button
                .ancestor(gtk::ScrolledWindow::static_type())
                .is_none()
        );

        let existing = gtk::ScrolledWindow::builder()
            .child(&dialog_box(12))
            .build();
        assert_eq!(
            scroller(&dialog_shell("Scrolled", 480, &existing)),
            existing
        );
    });
}

#[test]
fn explain_alert_dialog_restores_focus_on_dismiss() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let trigger = gtk::Button::with_label("Trigger Explain");
        ctx.window.set_content(Some(&trigger));
        ctx.open();
        focus(&trigger);
        super::explain(&ctx, "Heads up", "Details");
        pump_events();
        ctx.alert("Heads up").force_close();
        pump_events();
        assert!(has_focus_within(&trigger));
    });
}

#[test]
fn dialogs_grow_with_the_text_size() {
    run_on_gtk_thread(|| {
        let settings = gtk::Settings::default().unwrap();
        let before = settings.gtk_xft_dpi();
        for (scale, width) in [(1, 420), (2, 840)] {
            settings.set_gtk_xft_dpi(96 * 1024 * scale);
            assert_eq!(
                dialog_shell("Text", 420, &dialog_box(12)).content_width(),
                width
            );
        }
        settings.set_gtk_xft_dpi(before);
    });
}

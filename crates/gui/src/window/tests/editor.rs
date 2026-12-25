use super::*;
#[cfg(unix)]
use crate::editor;
use crate::util::row_key;
use crate::util::tests::{assert_accessible_label, assert_accessible_value_text, enter, search};
use deepwork_core::model::WebsiteMode;
use gtk::{AccessibleRelation, AccessibleState};

const ADD_SITE: &str = "Add website or URL path, e.g. reddit.com or youtube.com/shorts";
const ADD_TITLE: &str = "Add keyword or wildcard pattern, e.g. YouTube or sports*";
const ADD_APP: &str = "Add by process name, e.g. steam";
const ADD_PATTERN: &str = "Add pattern, e.g. /reddit\\.com\\/r\\/news/ or *gambling*";
const ADD_PATTERN_EXCEPTION: &str =
    "Add URL pattern exception, e.g. /youtube\\.com\\/watch\\?v=edu/";

/// Whether a part of a page that isn't open is shown there.
fn shown(widget: &impl IsA<gtk::Widget>) -> bool {
    widget.property("visible")
}

#[test]
fn editor_pushes_onto_focus_without_switching_sidebar_page() {
    run_on_gtk_thread(|| {
        let idle = block("blk-idle", "Social");
        let unlocked = running("blk-locked", "Deep Focus");
        let locked = locked(unlocked.clone());
        let ctx = test_ctx([idle.clone(), locked.clone()]);
        assert!(
            !ctx.window
                .has(|s: &gtk::Stack| s.child_by_name("blocks").is_some())
        );
        for (from, block) in [
            ("focus", None),
            ("focus", Some(&idle)),
            ("focus", Some(&locked)),
            ("focus", Some(&unlocked)),
            ("stats", None),
        ] {
            ctx.go(from);
            assert_eq!(ctx.current_page(), from);
            ctx.edit(block);
            assert_eq!(ctx.current_page(), "focus");
            assert!(!ctx.at_list());
            assert!(ctx.blocks_nav.pop());
            assert_eq!(ctx.current_page(), "focus");
            assert!(ctx.at_list());
        }
    });
}

#[test]
fn editor_push_focuses_name_and_pop_restores_focus_list_focus_gtk() {
    run_on_gtk_thread(|| {
        let (b1, b2) = (block("blk-1", "Work"), block("blk-2", "Social"));
        let ctx = test_ctx([b1.clone(), b2.clone()]);
        ctx.open();
        let focus = ctx.window.stack_page("focus");
        assert!(focus.row("blk-2").grab_focus());
        let edit = |block: &BlockStatus| {
            ctx.edit(block);
            pump_events();
            assert!(RootExt::focus(&ctx.window).unwrap().is::<gtk::Text>());
        };
        let back = || {
            assert!(ctx.blocks_nav.pop());
            pump_events();
        };
        edit(&b2);
        back();
        assert!(has_focus_within(&focus.row("blk-2")));
        // When the block is gone, the next one gets the focus, and then the
        // button for the first block.
        edit(&b2);
        ctx.store.show(2, [b1.clone()]);
        back();
        assert!(has_focus_within(&focus.row("blk-1")));
        edit(&b1);
        ctx.store.show(3, []);
        back();
        assert!(has_focus_within(&focus.button("Create Your First Block")));
    });
}

/// The part of an editor that adds hours to a schedule.
struct Hours {
    builder: gtk::Widget,
    error: gtk::Widget,
    start: gtk::SpinButton,
    end: gtk::SpinButton,
}

impl Hours {
    fn of(page: &adw::NavigationPage) -> Self {
        let builder: gtk::Widget = page.with_class("schedule-range-builder");
        let [start, end] = builder.all().try_into().unwrap();
        Self {
            error: builder.with_class("form-error"),
            builder,
            start,
            end,
        }
    }

    /// The error that is shown on `field`.
    fn error(&self, field: &impl IsA<gtk::Widget>) -> Option<String> {
        assert_eq!(self.error.get_visible(), field.has_css_class("error"));
        let shown = self.error.get_visible();
        shown.then(|| self.error.only::<gtk::Label>().label().into())
    }

    fn add(&self) {
        self.builder.press("Add range");
    }
}

#[test]
fn editor_schedule_labels_and_inline_validation_error() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let hours = Hours::of(&ctx.edit(None));
        let (start, end) = (&hours.start, &hours.end);
        for (text, there) in [
            ("Start time", true),
            ("End time", true),
            ("From", false),
            ("to", false),
        ] {
            assert_eq!(hours.builder.says(text), there);
        }
        let overnight = |l: &gtk::Label| l.label() == "Overnight: continues into the next day";
        let overnight = hours.builder.get(overnight);
        let days: adw::WrapBox = hours.builder.only();
        let mut buttons = hours.builder.all::<gtk::ToggleButton>();
        buttons.retain(|b| b.has_css_class("schedule-day-btn"));
        assert_eq!(buttons.len(), 7);
        assert_eq!(hours.error(&days), None);
        assert!(!overnight.get_visible());

        buttons.iter().for_each(|b| b.set_active(false));
        hours.add();
        assert_eq!(hours.error(&days).unwrap(), "Select at least one day");
        buttons[0].set_active(true);
        assert_eq!(hours.error(&days), None);

        assert_eq!(
            (start.text().as_str(), end.text().as_str()),
            ("09:00", "17:00")
        );
        start.set_text("24:00");
        hours.add();
        assert_eq!(
            hours.error(start).unwrap(),
            "Start time must be before 24:00"
        );
        start.set_text("17:00");
        assert_eq!(hours.error(start), None);
        hours.add();
        assert_eq!(
            hours.error(end).unwrap(),
            "Start and end times must be different"
        );
        end.set_value(1080.0);
        assert_eq!(hours.error(end), None);
        end.set_text("bad");
        hours.add();
        assert!(hours.error(end).is_some());
        // Any minute will do.
        end.set_text("17:45");
        assert_eq!(hours.error(end), None);
        hours.add();
        assert_eq!(hours.error(end), None);

        end.set_value(540.0);
        assert!(overnight.get_visible());
        hours.add();
        assert_eq!(hours.error(end), None);
        end.set_value(1080.0);
        assert!(!overnight.get_visible());
    });
}

#[test]
fn editor_schedule_spinbutton_a11y_and_pause_label() {
    run_on_gtk_thread(|| {
        let mut block = block("blk-sched", "Focus Block");
        block.config_mut().schedule_enabled = true;
        block.config_mut().schedule = vec![[540, 1020]];
        let ctx = test_ctx([block.clone()]);
        let page = ctx.edit(&block);
        let pause = page.button("Pause schedule");
        let check = |label: &str, spoken: &str| {
            assert_eq!(pause.label().as_deref(), Some(label));
            assert_accessible_label(&pause, spoken);
        };
        check("Pause schedule", "Pause schedule for Focus Block");
        let until = deepwork_core::now() + 3600.0;
        let paused = make!(BlockStatus, ..block.clone(), schedule_paused_until: until);
        ctx.store.show(2, [paused]);
        check("Change…", "Change pause for Focus Block");
        ctx.store.show(3, [block]);
        check("Pause schedule", "Pause schedule for Focus Block");

        let hours = Hours::of(&page);
        let hint = |l: &gtk::Label| l.label().contains("24-hour times");
        assert!(hours.builder.get(hint).get_visible());
        for (spin, time) in [(&hours.start, "09:00"), (&hours.end, "17:00")] {
            assert_accessible_value_text(spin, time);
            assert!(spin.relates(AccessibleRelation::DescribedBy));
        }

        // Leaving the field keeps a text that is no time, for a later error.
        hours.start.set_text("9am");
        hours.start.update();
        assert_eq!(hours.start.text(), "9am");
        hours.add();
        assert!(hours.error(&hours.start).is_some());
        assert_eq!(hours.start.text(), "9am");
        assert!(gtk::test_accessible_has_state(
            &hours.start,
            AccessibleState::Invalid
        ));
        assert!(hours.start.relates(AccessibleRelation::ErrorMessage));
    });
}

#[test]
fn editor_password_error_order_and_hardcore_save_confirmation() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = ctx.edit(None);
        let group = page.group("Lock");
        let place = |test: &dyn Fn(&gtk::ListBoxRow) -> bool| {
            let index = group.get(|r: &gtk::ListBoxRow| test(r)).index();
            assert!(index >= 0);
            index
        };
        let password = place(&|r| r.is::<adw::PasswordEntryRow>());
        let error = place(&|r| r.has_css_class("form-error-row"));
        let until: adw::ActionRow = group.titled("Protect settings until");
        assert!(password < error && error < until.index());

        // Hardcore mode explains itself in the page and asks when saving.
        let explained: adw::ActionRow = group.titled("Hardcore mode");
        assert!(!explained.get_visible());
        let hardcore = LockKind::ALL.iter().position(|k| *k == LockKind::Hardcore);
        group
            .titled::<adw::ComboRow>("Lock type")
            .set_selected(hardcore.unwrap() as u32);
        assert!(explained.get_visible());
        assert!(ctx.window.visible_dialog().is_none());
        page.press("Create");
        ctx.alert("Use hardcore mode?");
    });
}

/// `count` websites below `domain`, one of them called `name`.
fn sites(count: usize, domain: &str, index: usize, name: &str) -> Vec<String> {
    let site = |i| {
        if i == index {
            name.into()
        } else {
            format!("site-{i:03}.{domain}")
        }
    };
    (0..count).map(site).collect()
}

fn show_more(group: &adw::PreferencesGroup, title: &str) {
    let more: adw::ButtonRow = group.titled(title);
    assert_eq!(
        crate::util::row_key(more.upcast_ref()).as_deref(),
        Some("__more__")
    );
    more.emit_by_name::<()>("activated", &[]);
}

#[test]
fn website_list_search_pagination_empty_state_and_clean_dirty_guard() {
    run_on_gtk_thread(|| {
        let old = "target-old.example.org";
        let mut block = block("blk-sites", "Large Block");
        block.config_mut().websites = sites(250, "example.com", 10, old);
        let ctx = test_ctx([block.clone()]);
        let page = ctx.edit(&block);
        let group = page.group("Websites");
        let entry: gtk::SearchEntry = page.control("sites-search");
        assert!(shown(&entry) && entry.is_sensitive());

        // The newest hundred come first.
        assert_eq!(group.title(), "Websites (250)");
        let keys = group.keys();
        assert_eq!(keys.len(), 102);
        assert_eq!(keys[0], "site-249.example.com");
        assert_eq!(keys[100..], ["__more__", "__clear__"]);
        assert!(group.find_row(old).is_none());
        show_more(&group, "Show 100 more (150 remaining)");
        assert_eq!(group.keys().len(), 202);
        show_more(&group, "Show 50 more (50 remaining)");
        assert_eq!(group.keys().len(), 251);
        assert!(group.find_row("__more__").is_none());
        assert!(group.find_row(old).is_some());

        // A search is no change to the block.
        search(&entry, "TARGET-OLD");
        assert_eq!(group.title(), "Websites (1 of 250)");
        assert_eq!(group.keys(), [old, "__clear__"]);
        search(&entry, "does-not-exist");
        assert_eq!(group.title(), "Websites (0 of 250)");
        assert!(group.find_row("__empty__").is_some());
        assert!(!ctx.has_unsaved_editor_changes());

        // Removing what was found keeps the search.
        search(&entry, "target-old");
        group.remove_row(old);
        assert_eq!(entry.text(), "target-old");
        assert_eq!(group.title(), "Websites (0 of 249)");
        assert!(group.find_row("__empty__").is_some());
        assert!(ctx.has_unsaved_editor_changes());
        search(&entry, "");
        assert_eq!(group.title(), "Websites (249)");
        assert_eq!(group.keys().len(), 102);
    });
}

#[test]
fn locked_block_mode_search_enforces_tighten_only_for_sites_and_exceptions() {
    run_on_gtk_thread(|| {
        let (old, new, exception) = (
            "original-old.example.com",
            "unsaved-new.example.net",
            "old-exception.example.org",
        );
        let mut block = make!(BlockStatus, ..locked(running("blk-locked-block", "Strict Block")), settings_locked: true);
        block.config_mut().websites = sites(130, "example.com", 5, old);
        block.config_mut().website_exceptions = sites(130, "example.org", 3, exception);
        let ctx = test_ctx([block.clone()]);
        let page = ctx.edit(&block);
        let group = page.group("Websites");
        let exceptions = page.group("Website exceptions");
        let entry: gtk::SearchEntry = page.control("sites-search");
        let exceptions_entry: gtk::SearchEntry = page.control("exceptions-search");
        assert!(entry.is_sensitive() && exceptions_entry.is_sensitive());
        let removable = |key: &str| {
            page.row(key)
                .control::<gtk::Button>("remove")
                .is_sensitive()
        };

        // What was blocked stays, unless it isn't saved yet.
        search(&entry, "original-old");
        assert!(!removable(old));
        enter(&group.only(), new);
        search(&entry, "unsaved-new");
        assert!(removable(new));
        group.remove_row(new);
        assert_eq!(group.title(), "Websites (0 of 130)");

        // An exception can go.
        search(&exceptions_entry, "old-exception");
        assert_eq!(exceptions.title(), "Website exceptions (1 of 130)");
        assert!(removable(exception));
        exceptions.remove_row(exception);
        assert_eq!(exceptions.title(), "Website exceptions (0 of 129)");
        assert!(exceptions.find_row("__empty__").is_some());
        search(&exceptions_entry, "");
        assert_eq!(exceptions.title(), "Website exceptions (129)");
        show_more(&exceptions, "Show 29 more (29 remaining)");
        assert!(exceptions.find_row("__more__").is_none());
    });
}

#[test]
fn locked_allow_mode_search_removes_older_allowed_website() {
    run_on_gtk_thread(|| {
        let mut block = make!(BlockStatus, ..locked(running("blk-locked-allow", "Allow Only")), settings_locked: true);
        block.config_mut().website_mode = WebsiteMode::Allow;
        block.config_mut().websites = sites(125, "example.com", 2, "docs.rs");
        let ctx = test_ctx([block.clone()]);
        let page = ctx.edit(&block);
        let group = page.group("Allowed websites");
        let entry: gtk::SearchEntry = page.control("sites-search");
        assert!(entry.is_sensitive());
        search(&entry, "docs.rs");
        assert_eq!(group.title(), "Allowed websites (1 of 125)");
        assert!(
            group
                .row("docs.rs")
                .control::<gtk::Button>("remove")
                .is_sensitive()
        );
        group.remove_row("docs.rs");
        assert_eq!(group.title(), "Allowed websites (0 of 124)");
        assert!(group.find_row("__empty__").is_some());
    });
}

#[test]
fn editor_duplicates_locked_block_into_unlocked_draft() {
    run_on_gtk_thread(|| {
        let mut locked = make!(
            BlockStatus, ..locked(running("blk-locked", "Work")), settings_locked: true,
            protected: true,
        );
        locked.config_mut().protect_until = deepwork_core::now() + 86_400.0;
        let ctx = test_ctx([locked.clone()]);
        let page = ctx.edit(&locked);
        let duplicate: adw::ButtonRow = page.titled("Duplicate Block");
        assert!(duplicate.is_sensitive());
        assert!(!page.titled::<adw::ButtonRow>("Delete Block").is_sensitive());

        duplicate.activate();
        let copy = ctx.page();
        assert_eq!(copy.title(), "New block");
        assert!(copy.find_button("Create").is_some());
        assert_eq!(copy.titled::<adw::EntryRow>("Name").text(), "Work (Copy)");
        assert!(
            !copy
                .with_class::<gtk::Revealer>("locked-banner")
                .reveals_child()
        );
    });
}

#[test]
fn editor_mode_switches_stash_pending_inputs_and_clear_errors() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = ctx.edit(None);
        let only_these: adw::SwitchRow = page.titled("Block all websites except these");
        let add_site: adw::EntryRow = page.titled(ADD_SITE);
        enter(&add_site, "!!!!");
        assert!(add_site.has_css_class("error"));
        // Each mode has its own text.
        only_these.set_active(true);
        assert_eq!(add_site.text(), "");
        assert!(!add_site.has_css_class("error"));
        only_these.set_active(false);
        assert_eq!(add_site.text(), "!!!!");
        add_site.set_text("reddit.com");
        only_these.set_active(true);
        assert_eq!(add_site.text(), "");
        add_site.set_text("docs.rs");
        only_these.set_active(false);
        assert_eq!(add_site.text(), "reddit.com");
        only_these.set_active(true);
        assert_eq!(add_site.text(), "docs.rs");

        let only_these: adw::SwitchRow = page.titled("Block all apps except these");
        let add_app: adw::EntryRow = page.titled(ADD_APP);
        add_app.set_text("steam");
        only_these.set_active(true);
        assert_eq!(add_app.text(), "");
        // This can't be allowed on any platform: too short, and no path.
        enter(&add_app, "cmd:abc");
        assert!(add_app.has_css_class("error"));
        only_these.set_active(false);
        assert_eq!(add_app.text(), "steam");
        assert!(!add_app.has_css_class("error"));
        enter(&add_app, "steam");
        assert_eq!(add_app.text(), "");
        assert!(page.find_row("steam").is_some());
    });
}

#[test]
fn rules_of_every_kind_can_be_added_and_removed() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = ctx.edit(None);
        for (title, wrong, rule) in [
            (ADD_SITE, "bad!!", "reddit.com"),
            (ADD_PATTERN, "/(/", "/news/"),
            (ADD_PATTERN_EXCEPTION, "/(/", "/edu/"),
            (ADD_APP, "a/b\\c", "steam"),
            (ADD_TITLE, "*", "YouTube"),
        ] {
            let entry: adw::EntryRow = page.titled(title);
            enter(&entry, wrong);
            assert_eq!(entry.text(), wrong);
            assert!(entry.has_css_class("error"), "{title}");
            enter(&entry, rule);
            assert_eq!(entry.text(), "");
            assert!(!entry.has_css_class("error"), "{title}");
            assert!(ctx.has_unsaved_editor_changes());
            page.remove_row(rule);
            let is_rule = |row: &gtk::ListBoxRow| row_key(row).as_deref() == Some(rule);
            assert!(!page.has(is_rule));
            assert!(!ctx.has_unsaved_editor_changes(), "{title}");
        }
    });
}

#[test]
fn typed_text_is_an_unsaved_change() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = ctx.edit(None);
        for title in [
            ADD_SITE,
            ADD_APP,
            ADD_TITLE,
            ADD_PATTERN,
            ADD_PATTERN_EXCEPTION,
        ] {
            let entry: adw::EntryRow = page.titled(title);
            for (text, unsaved) in [("  ", false), ("reddit.com", true), ("", false)] {
                entry.set_text(text);
                assert_eq!(ctx.has_unsaved_editor_changes(), unsaved, "{title} {text}");
            }
        }
        // Every character of a password counts.
        page.titled::<adw::PasswordEntryRow>("Password")
            .set_text(" ");
        assert!(ctx.has_unsaved_editor_changes());
    });
}

#[test]
fn editor_exceptions_group_gates_on_website_lists_mode_and_saved_exceptions() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let edit = |list: &str, exceptions: &[&str]| {
            let mut block = block("blk-exc", "With a list");
            block.config_mut().lists = vec![list.into()];
            block.config_mut().website_exceptions =
                exceptions.iter().map(|e| e.to_string()).collect();
            ctx.blocks_nav.pop();
            ctx.edit(&block)
        };
        let exceptions = |page: &adw::NavigationPage| shown(&page.group("Website exceptions"));
        // Exceptions are for lists of websites.
        assert!(!exceptions(&ctx.edit(None)));
        assert!(!exceptions(&edit("browsers", &[])));
        let page = edit("social", &[]);
        assert!(exceptions(&page));
        let only_these: adw::SwitchRow = page.titled("Block all websites except these");
        only_these.set_active(true);
        assert!(!exceptions(&page));
        only_these.set_active(false);
        assert!(exceptions(&page));
        let add: adw::EntryRow = page.titled("Add exception or path, e.g. youtube.com/@mitocw");
        add.set_text("linkedin.com");
        page.remove_row("social");
        assert!(!exceptions(&page));
        assert_eq!(add.text(), "");

        // Without the list they stay until the last one is removed.
        let page = edit("social", &["linkedin.com"]);
        assert!(exceptions(&page));
        page.remove_row("social");
        assert!(exceptions(&page));
        page.remove_row("linkedin.com");
        assert!(!exceptions(&page));
    });
}

impl TestCtx {
    /// There is one editor, for `target`, and what it says is saved or not.
    #[track_caller]
    fn assert_editing(&self, target: EditorTarget, unsaved: bool) {
        assert_eq!(self.current_page(), "focus");
        assert!(self.window.visible_dialog().is_none());
        assert_eq!(self.blocks_nav.navigation_stack().n_items(), 2);
        assert_eq!(self.active_editor_target(), Some(target));
        assert_eq!(self.has_unsaved_editor_changes(), unsaved);
    }

    #[track_caller]
    fn assert_no_editor(&self) {
        assert_eq!(self.current_page(), "focus");
        assert_eq!(self.blocks_nav.navigation_stack().n_items(), 1);
        assert_eq!(self.active_editor_target(), None);
    }

    fn discard(&self, response: &str) {
        self.alert("Discard unsaved changes?").press(response);
        wait_for(|| self.window.visible_dialog().is_none());
        pump_events();
    }
}

#[test]
fn single_editor_ctrl_n_reuses_clean_new_and_replaces_other_editors() {
    run_on_gtk_thread(|| {
        let block = block("blk-1", "Social");
        let existing = || EditorTarget::Block("blk-1".into());
        let ctx = test_ctx([block.clone()]);
        ctx.assert_no_editor();
        ctx.edit(&block);
        ctx.assert_editing(existing(), false);
        ctx.run("win.new-block");
        ctx.assert_editing(EditorTarget::New, false);
        let page = ctx.page();
        assert_eq!(page.title(), "New block");
        ctx.run("win.new-block");
        ctx.assert_editing(EditorTarget::New, false);
        assert_eq!(ctx.page(), page);
        assert!(ctx.blocks_nav.pop());
        ctx.assert_no_editor();

        // Changes are only discarded when that is wanted.
        let page = ctx.edit(&block);
        let name: adw::EntryRow = page.titled("Name");
        name.set_text("Social Edited");
        ctx.run("win.new-block");
        ctx.discard("Keep Editing");
        ctx.assert_editing(existing(), true);
        assert_eq!(ctx.page(), page);
        assert_eq!(name.text(), "Social Edited");
        ctx.run("win.new-block");
        ctx.discard("Discard Changes");
        ctx.assert_editing(EditorTarget::New, false);
        assert_eq!(ctx.page().title(), "New block");
        assert!(ctx.blocks_nav.pop());
        ctx.assert_no_editor();
    });
}

#[test]
fn single_editor_same_block_reuses_dirty_draft_and_different_block_guards() {
    run_on_gtk_thread(|| {
        let (b1, b2) = (running("blk-1", "Work"), block("blk-2", "Social"));
        let target = |id: &str| EditorTarget::Block(id.into());
        let ctx = test_ctx([b1.clone(), b2.clone()]);
        activate(&ctx.window.stack_page("focus").row("blk-1"));
        let page = ctx.page();
        let name: adw::EntryRow = page.titled("Name");
        name.set_text("Work Draft");
        ctx.assert_editing(target("blk-1"), true);
        // Other pages can be opened meanwhile.
        let leave = || {
            ctx.go("settings");
            assert_eq!(ctx.current_page(), "settings");
            assert!(ctx.window.visible_dialog().is_none());
            assert_eq!(ctx.blocks_nav.navigation_stack().n_items(), 2);
        };
        let still_there = || {
            ctx.assert_editing(target("blk-1"), true);
            assert_eq!(ctx.page(), page);
            assert_eq!(name.text(), "Work Draft");
        };
        leave();
        ctx.edit(&b1);
        still_there();
        leave();
        ctx.edit(&b2);
        ctx.discard("Keep Editing");
        still_there();
        leave();
        ctx.edit(&b2);
        ctx.discard("Discard Changes");
        ctx.assert_editing(target("blk-2"), false);
        assert_eq!(ctx.page().title(), "Social");
        leave();
        ctx.edit(&b1);
        ctx.assert_editing(target("blk-1"), false);
        assert!(ctx.blocks_nav.pop());
        ctx.assert_no_editor();
    });
}

#[test]
fn editor_window_titles_group_hides_when_unsupported_and_empty_and_after_removing_last_rule() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let edit = |capabilities: Capabilities, block: Option<&BlockStatus>| {
            let blocks: Vec<_> = block.cloned().into_iter().collect();
            let status = make!(Status, ..status(2, blocks), capabilities: capabilities);
            ctx.store.set_status(Ok(status), false);
            ctx.blocks_nav.pop();
            let page = ctx.edit(block);
            let group = page.group("Window titles");
            let explained = group.description().unwrap_or_default();
            (page.titled::<adw::EntryRow>(ADD_TITLE), group, explained)
        };
        // Such as on Wayland.
        let unsupported = make!(Capabilities, ..Capabilities::all("Linux"), window_titles: false);
        let (_, group, _) = edit(unsupported, None);
        assert!(!shown(&group));

        // Rules from another computer can be removed.
        let mut migrated = block("blk-migrated", "Focus");
        migrated.config_mut().window_titles = vec!["YouTube".into()];
        let (add, group, explained) = edit(macos_caps(), Some(&migrated));
        assert!(shown(&group) && !add.is_sensitive());
        assert!(explained.contains("macOS") && explained.contains("Existing rules are kept"));
        group.remove_row("YouTube");
        assert!(!shown(&group));

        let (add, group, explained) = edit(Capabilities::all("Linux"), None);
        assert!(shown(&group) && add.is_sensitive());
        assert!(explained.contains("Plain text matches anywhere in a title"));
        assert!(explained.contains('*'));
    });
}

/// The part of an editor with a limit for each day or week.
struct Limit {
    switch: adw::SwitchRow,
    minutes: adw::SpinRow,
    period: adw::ComboRow,
    notice: adw::ActionRow,
}

impl Limit {
    fn of(page: &adw::NavigationPage) -> Self {
        let group = page.group("Usage limit");
        let notice = |r: &adw::ActionRow| r.type_() == adw::ActionRow::static_type();
        Self {
            switch: group.titled("Block after a usage limit"),
            minutes: group.titled("Allowed time (minutes)"),
            period: group.titled("Reset period"),
            notice: group.get(notice),
        }
    }

    /// Whether the limit can be changed, whether it is on, and the notice.
    #[track_caller]
    fn assert(&self, sensitive: bool, active: bool, notice: Option<&str>) {
        assert_eq!(
            (self.switch.is_sensitive(), self.switch.is_active()),
            (sensitive, active)
        );
        assert_eq!(
            (shown(&self.minutes), shown(&self.period)),
            (active, active)
        );
        assert_eq!(shown(&self.notice), notice.is_some());
        let text = format!(
            "{} {}",
            self.notice.title(),
            self.notice.subtitle().unwrap_or_default()
        );
        assert!(text.contains(notice.unwrap_or_default()), "{text}");
    }
}

#[test]
fn editor_usage_limit_placed_beside_schedule_and_updates_live_with_rules() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = ctx.edit(None);
        let groups = page.all::<adw::PreferencesGroup>();
        let place = |title: &str| groups.iter().position(|g| g.title() == title).unwrap();
        assert_eq!(place("Usage limit"), place("Schedule") + 1);
        assert!(place("Breaks") > place("Usage limit"));
        let breaks = &groups[place("Breaks")];
        assert!(!breaks.has(|_: &adw::SwitchRow| true));
        breaks.titled::<adw::SpinRow>("Daily break allowance");
        breaks.titled::<adw::ExpanderRow>("Pomodoro breaks");

        let limit = Limit::of(&page);
        let add_site: adw::EntryRow = page.titled(ADD_SITE);
        limit.assert(false, false, Some("Add a rule to track usage"));
        // Time on a path or with a title can't be counted.
        enter(&add_site, "youtube.com/shorts");
        limit.assert(false, false, Some("URL path and wildcard"));
        enter(&page.titled(ADD_TITLE), "*sports*");
        limit.assert(false, false, Some("window title"));
        enter(&add_site, "reddit.com");
        limit.assert(true, false, None);
        limit.switch.set_active(true);
        limit.assert(true, true, Some("Whole websites count toward the limit"));
        limit.assert(true, true, Some("blocked only once the limit is reached"));
        page.remove_row("reddit.com");
        limit.assert(false, false, Some(""));
        enter(&page.titled(ADD_APP), "discord");
        limit.assert(true, false, None);
        limit.switch.set_active(true);
        limit.assert(true, true, Some("Apps count toward the limit"));
        assert!(ctx.blocks_nav.pop());

        // A limit that was saved without such a rule stays on.
        let mut legacy = block("blk-legacy", "Legacy");
        legacy.config_mut().websites = vec!["youtube.com/shorts".into()];
        legacy.config_mut().usage_limit_enabled = true;
        legacy.config_mut().usage_limit_minutes = 30;
        for locked in [false, true] {
            legacy.settings_locked = locked;
            ctx.store.show(2 + locked as u64, [legacy.clone()]);
            Limit::of(&ctx.edit(&legacy)).assert(!locked, true, Some(""));
            assert!(ctx.blocks_nav.pop());
        }
    });
}

#[cfg(target_os = "linux")]
mod apps {
    use super::*;
    use crate::platform::gio_apps::CachedApp;

    fn app(name: &str, rules: &[&str]) -> CachedApp {
        CachedApp {
            name: name.into(),
            icon: None,
            rules: rules.iter().map(|r| r.to_string()).collect(),
            allow_path: None,
            detail: rules.join(", "),
        }
    }

    /// An editor that learns of the installed apps later.
    fn edit<'a>(
        ctx: &TestCtx,
        block: impl Into<Option<&'a BlockStatus>>,
    ) -> (adw::NavigationPage, impl Fn(&[CachedApp])) {
        let (tx, rx) = async_channel::bounded(1);
        editor::open_with_pending_apps(ctx, block.into(), rx);
        let found = move |apps: &[CachedApp]| {
            let _ = tx.send_blocking(apps.to_vec());
            pump_events();
        };
        (ctx.page(), found)
    }

    fn choose_apps(ctx: &TestCtx) -> adw::Dialog {
        let choose = |b: &gtk::Button| {
            let content = b.child().and_downcast::<adw::ButtonContent>();
            content.is_some_and(|c| c.label() == "Choose apps")
        };
        ctx.page().group("Applications").get(choose).emit_clicked();
        ctx.dialog()
    }

    #[test]
    fn editor_cold_cache_updates_rows_asynchronously_and_ignores_closed_editor() {
        run_on_gtk_thread(|| {
            let id = "org.mozilla.firefox";
            let mut block = block("blk-apps", "Focus");
            block.config_mut().apps = vec![id.into()];
            block.config_mut().lists = vec!["social".into()];
            let ctx = test_ctx([block.clone()]);
            let (page, found) = edit(&ctx, &block);
            let row = || page.row(id).downcast::<adw::ActionRow>().unwrap();
            assert_eq!(row().title(), id);
            let mut firefox = app("Firefox", &[id, "firefox"]);
            firefox.icon = Some("application-x-executable".into());
            let apps = [
                firefox,
                app("Tokodon (Custom)", &["org.kde.tokodon", "tokodon"]),
            ];
            found(&apps);
            assert_eq!(
                (row().title().as_str(), row().subtitle().as_deref()),
                ("Firefox", Some(id))
            );
            let in_list: adw::ActionRow = page.titled("Applications");
            assert!(in_list.subtitle().unwrap().contains("Tokodon (Custom)"));
            assert!(ctx.blocks_nav.pop());

            let (_, found) = edit(&ctx, &block);
            assert!(ctx.blocks_nav.pop());
            pump_events();
            found(&apps);
        });
    }

    #[test]
    fn editor_choose_app_updates_app_rows_incrementally() {
        run_on_gtk_thread(|| {
            let mut block = block("blk-inc-apps", "Incremental Apps");
            block.config_mut().apps = vec!["existing-app".into()];
            let ctx = test_ctx([block.clone()]);
            let (page, found) = edit(&ctx, &block);
            found(&[
                app("Existing App", &["existing-app"]),
                app("Multi Rule App", &["rule-one", "rule-two"]),
            ]);
            let group = page.group("Applications");
            let check = |title: &str, keys: &[&str]| {
                assert_eq!(group.title(), title);
                assert_eq!(group.keys(), keys);
            };
            check("Applications (1)", &["existing-app"]);
            let app = choose_apps(&ctx).check("Multi Rule App");
            app.set_active(true);
            check(
                "Applications (3)",
                &["rule-two", "rule-one", "existing-app"],
            );
            app.set_active(false);
            check("Applications (1)", &["existing-app"]);
        });
    }

    #[test]
    fn editor_choose_app_refreshes_usage_limit_controls_incrementally() {
        run_on_gtk_thread(|| {
            let apps = [app("Discord", &["discord"]), app("Steam", &["steam"])];
            let no_rule = Some("Add a rule to track usage");
            let ctx = test_ctx([]);
            let edit = |block: Option<&BlockStatus>| {
                let (page, found) = edit(&ctx, block);
                found(&apps);
                (
                    page.group("Applications"),
                    Limit::of(&page),
                    choose_apps(&ctx),
                )
            };
            let (group, limit, dialog) = edit(None);
            limit.assert(false, false, no_rule);
            let discord = dialog.check("Discord");
            discord.set_active(true);
            assert_eq!(group.keys(), ["discord"]);
            limit.assert(true, false, None);
            limit.switch.set_active(true);
            limit.assert(true, true, None);
            discord.set_active(false);
            assert!(group.keys().is_empty());
            limit.assert(false, false, no_rule);
            dialog.force_close();
            ctx.blocks_nav.pop();

            // A saved limit stays on without its app.
            let mut saved = block("blk-persisted-usage", "Persisted Usage");
            *saved.config_mut() = make!(
                BlockConfig, name: "Persisted Usage", apps: ["discord"], usage_limit_enabled: true,
                usage_limit_minutes: 30,
            );
            ctx.store.show(2, [saved.clone()]);
            let (group, limit, dialog) = edit(Some(&saved));
            limit.assert(true, true, None);
            dialog.check("Discord").set_active(false);
            assert!(group.keys().is_empty());
            limit.assert(true, true, no_rule);
            dialog.force_close();
            ctx.blocks_nav.pop();

            saved.settings_locked = true;
            ctx.store.show(3, [saved.clone()]);
            let (group, limit, dialog) = edit(Some(&saved));
            limit.assert(false, true, None);
            dialog.check("Steam").set_active(true);
            assert_eq!(group.keys(), ["steam", "discord"]);
            limit.assert(false, true, None);
        });
    }
}

#[test]
fn editor_queued_one_off_sessions_section_syncs_live_and_handles_locks() {
    run_on_gtk_thread(|| {
        let block = block("blk-queued", "Deep Focus");
        let ctx = test_ctx([block.clone()]);
        let page = ctx.edit(&block);
        ctx.open();
        let heading =
            page.get(|l: &gtk::Label| l.label().starts_with("Scheduled one-off sessions"));
        let section = heading.parent().unwrap();
        let count = |cancel: usize, locked: usize| {
            let buttons = section.all::<gtk::Button>();
            let buttons = buttons
                .iter()
                .filter(|b| b.label().as_deref() == Some("Cancel"));
            let mut pills = section.all::<gtk::Label>();
            pills.retain(|l| l.has_css_class("pill-label") && l.has_css_class("locked"));
            assert!(pills.iter().all(|l| l.label() == "Locked"));
            assert_eq!((buttons.count(), pills.len()), (cancel, locked));
            assert_eq!(section.is_visible(), cancel + locked > 0);
        };
        count(0, 0);
        let at = deepwork_core::now() + 3600.0;
        let sessions = [[at, at + 1800.0], [at + 7200.0, at + 10_800.0]];
        let mut queued = make!(BlockStatus, ..block.clone(), upcoming_sessions: sessions);
        ctx.store.show(2, [queued.clone()]);
        assert_eq!(heading.label(), "Scheduled one-off sessions (2)");
        count(2, 0);
        queued.config_mut().lock = LockKind::Strict;
        queued.settings_locked = true;
        ctx.store.show(3, [queued]);
        count(0, 2);
        ctx.store.show(4, [block]);
        assert!(!section.is_visible());
    });
}

//! The dialog to choose installed or running apps.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use deepwork_core::model::{AppMode, FLATPAK_PREFIX, SNAP_PREFIX, parse_snap_app_id};
use gtk::{AccessibleAnnouncementPriority as Priority, Align, gio, glib};

use super::{DEBOUNCE, loading_view};
use crate::a11y;
use crate::announce::announce_widget;
use crate::apps::{self, AppEntry};
use crate::util::{
    Debounce, FormError, Margins, boxed_list, decorative_gicon, glib_escape, has_focus_within,
    plural, present_dialog_with_focus, set_row_key, spawn, text_px, vbox, wire_search_escape,
};
use crate::window::Ctx;

/// How many apps are added at a time.
pub(super) const PAGE_SIZE: usize = 50;

pub(super) const UNAVAILABLE: &str =
    "Only system-installed apps can be verified for allow-only mode";

/// Adds rules to a block or removes them, and returns all of its rules.
type OnToggle = Box<dyn Fn(&[String], bool) -> Result<Vec<String>, String>>;

/// What a screen reader says about the apps in a tab, and about the `others`
/// that can't be chosen.
pub(super) fn summary(count: usize, others: usize, tab: &str, is_search: bool) -> String {
    let kind = if others > 0 { "selectable " } else { "" };
    let apps = |kind| {
        let one = format!("{kind}{tab} app");
        plural(count, &one, &format!("{one}s"))
    };
    let text = match (is_search, count) {
        (false, 0) => format!("No {kind}{tab} apps found"),
        (false, _) => format!("Loaded {}", apps(kind)),
        (true, 0) => format!("No matching {kind}{tab} apps"),
        (true, _) => apps("matching "),
    };
    match others {
        0 => text,
        _ if is_search && count == 0 => {
            let others = plural(others, "unavailable app", "unavailable apps");
            format!("{text}, {others} shown")
        }
        _ => format!("{text}, {others} unavailable"),
    }
}

/// Describes a rule for an app that may run (Linux).
pub(super) fn describe_allowed(rule: &str) -> String {
    if let Some(id) = rule.strip_prefix(FLATPAK_PREFIX) {
        return format!("Flatpak · {id}");
    }
    let Some(id) = rule.strip_prefix(SNAP_PREFIX) else {
        return rule.to_string();
    };
    match parse_snap_app_id(id) {
        Some((package, app)) if package != app => format!("Snap · {package} ({app})"),
        Some((package, _)) => format!("Snap · {package}"),
        None => format!("Snap · {id}"),
    }
}

fn lower(rules: &[String]) -> Vec<String> {
    rules.iter().map(|r| r.to_ascii_lowercase()).collect()
}

/// Apps that are shown page by page.
struct Section {
    picker: Weak<Picker>,
    apps: Vec<AppEntry>,
    list: gtk::ListBox,
    /// The row in `list` around the apps that can't be chosen, and whether the
    /// user has opened it.
    expander: Option<adw::ExpanderRow>,
    is_open: Cell<bool>,
    /// The apps that match the search. The first ones have rows.
    found: RefCell<Vec<usize>>,
    rows: RefCell<Vec<adw::ActionRow>>,
    more: RefCell<Option<adw::ButtonRow>>,
}

impl Section {
    fn add(&self, row: &impl IsA<gtk::Widget>) {
        match &self.expander {
            Some(expander) => expander.add_row(row),
            None => self.list.append(row),
        }
    }

    fn remove(&self, row: &impl IsA<gtk::Widget>) {
        match &self.expander {
            Some(expander) => expander.remove(row),
            None => self.list.remove(row),
        }
    }

    /// Shows the first apps that match, and returns how many there are. The
    /// apps that can't be chosen stay hidden unless there are no others.
    fn find(self: &Rc<Self>, query: &str, is_only: bool) -> usize {
        self.rows.take().iter().for_each(|row| self.remove(row));
        self.more.take().iter().for_each(|row| self.remove(row));
        let query = query.to_lowercase();
        let is_allowing = (self.picker.upgrade()).is_some_and(|p| p.mode == AppMode::Allow);
        let matches = |app: &AppEntry| {
            let path = app.allow_path.as_deref().filter(|_| is_allowing);
            let text = format!("{} {} {}", app.name, path.unwrap_or_default(), app.detail);
            text.to_lowercase().contains(&query)
        };
        let found: Vec<_> = (0..self.apps.len())
            .filter(|&i| matches(&self.apps[i]))
            .collect();
        let count = found.len();
        self.found.replace(found);
        if let Some(expander) = &self.expander {
            self.list.set_visible(count > 0);
            expander.set_title(&format!("Unavailable in allow-only mode ({count})"));
            let is_open = self.is_open.get();
            expander.set_expanded(is_open || is_only && count > 0 && !query.is_empty());
            self.is_open.set(is_open);
        }
        self.show_first();
        count
    }

    fn show_first(self: &Rc<Self>) {
        if self.rows.borrow().is_empty() {
            self.show_more();
        }
    }

    fn show_more(self: &Rc<Self>) {
        let is_closed = self.expander.as_ref().is_some_and(|e| !e.is_expanded());
        let total = self.found.borrow().len();
        let before = self.rows.borrow().len();
        let shown = total.min(before + PAGE_SIZE);
        let Some(picker) = self.picker.upgrade() else {
            return;
        };
        if is_closed || shown == before {
            return;
        }
        let more = self.more.take();
        let had_focus = more.as_ref().is_some_and(has_focus_within);
        more.iter().for_each(|row| self.remove(row));
        for &app in &self.found.borrow()[before..shown] {
            let row = picker.row(&self.apps[app]);
            self.add(&row);
            self.rows.borrow_mut().push(row);
        }
        let left = total - shown;
        if left > 0 {
            let next = left.min(PAGE_SIZE);
            let row = adw::ButtonRow::builder()
                .title(format!("Show {next} more ({left} remaining)"))
                .build();
            row.connect_activated(weak!([this = self], |_| this.show_more()));
            let key = match self.expander {
                Some(_) => "__more_unavailable__",
                None => "__more__",
            };
            set_row_key(&row, key);
            self.add(&row);
            self.more.replace(Some(row));
        }
        if more.is_none() {
            return;
        }
        if had_focus {
            let first = self.rows.borrow()[before].clone();
            match &self.expander {
                Some(expander) => expander.grab_focus(),
                None => first.grab_focus(),
            };
        }
        let added = shown - before;
        let added = match self.expander {
            Some(_) => plural(added, "more unavailable app", "more unavailable apps"),
            None => plural(added, "more app", "more apps"),
        };
        let text = match left {
            0 => format!("Loaded {added}, showing all {total}"),
            _ => format!("Loaded {added}, showing {shown} of {total}"),
        };
        announce_widget(&self.list, &text, Priority::Medium);
    }
}

/// The apps in a tab.
struct Content {
    scroller: gtk::ScrolledWindow,
    empty: gtk::Label,
    available: Rc<Section>,
    unavailable: Option<Rc<Section>>,
    /// How many of them match the search.
    counts: Cell<(usize, usize)>,
}

struct Tab {
    name: &'static str,
    page: adw::Bin,
    /// Set when the apps are known.
    content: OnceCell<Content>,
}

struct Picker {
    ctx: Rc<Ctx>,
    mode: AppMode,
    on_toggle: OnToggle,
    /// The rules of the block, in lower case. Some can't be removed, because
    /// the block is locked.
    chosen: RefCell<HashSet<String>>,
    fixed: HashSet<String>,
    checks: RefCell<Vec<(Vec<String>, glib::WeakRef<gtk::CheckButton>)>>,
    is_changing: Cell<bool>,
    error: FormError,
    search: gtk::SearchEntry,
    stack: adw::ViewStack,
    installed: Tab,
    running: Tab,
    announcing: Debounce,
}

impl Picker {
    fn section(
        self: &Rc<Self>,
        apps: Vec<AppEntry>,
        list: &gtk::ListBox,
        expander: Option<adw::ExpanderRow>,
    ) -> Rc<Section> {
        list.set_valign(Align::Start);
        let section = Rc::new(Section {
            picker: Rc::downgrade(self),
            apps,
            list: list.clone(),
            expander,
            is_open: Cell::default(),
            found: RefCell::default(),
            rows: RefCell::default(),
            more: RefCell::default(),
        });
        if let Some(expander) = &section.expander {
            expander.connect_expanded_notify(weak!([section], |expander| {
                section.is_open.set(expander.is_expanded());
                section.show_first();
            }));
        }
        section
    }

    fn fill(self: &Rc<Self>, tab: &Tab, apps: &[AppEntry]) {
        let (apps, others): (Vec<_>, Vec<_>) = apps
            .iter()
            .cloned()
            .partition(|app| app.rules_for(self.mode).is_some());
        let empty = gtk::Label::builder()
            .margin_top(24)
            .margin_bottom(24)
            .css_classes(["muted-text"])
            .build();
        let list = boxed_list(tab.name);
        // The placeholder counts as the last child, so the last row keeps its
        // separator, which would stick out of the rounded corners.
        list.set_overflow(gtk::Overflow::Hidden);
        list.set_placeholder(Some(&empty));
        let lists = vbox(18).margins(12, 12).margin_bottom(24).build();
        lists.append(&list);
        let available = self.section(apps, &list, None);
        let unavailable = (!others.is_empty()).then(|| {
            let expander = adw::ExpanderRow::builder()
                .subtitle("Only system-installed apps can be verified")
                .build();
            let list = boxed_list("Unavailable apps");
            list.append(&expander);
            lists.append(&list);
            self.section(others, &list, Some(expander))
        });
        let scroller = gtk::ScrolledWindow::builder()
            .child(&adw::Clamp::builder().child(&lists).build())
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        scroller.connect_edge_reached(weak!([available], |_, edge| {
            if edge == gtk::PositionType::Bottom {
                available.show_more();
            }
        }));
        tab.page.set_child(Some(&scroller));
        let _ = tab.content.set(Content {
            scroller,
            empty,
            available,
            unavailable,
            counts: Cell::default(),
        });
        self.find(tab);
    }

    /// Shows the apps in a tab that match the search.
    fn find(&self, tab: &Tab) {
        let Some(content) = tab.content.get() else {
            return;
        };
        let query = self.search.text();
        content.scroller.vadjustment().set_value(0.0);
        let count = content.available.find(&query, true);
        let others = content.unavailable.as_ref();
        let others = others.map_or(0, |others| others.find(&query, count == 0));
        content.counts.set((count, others));
        let kind = if others > 0 { "selectable" } else { tab.name };
        let text = summary(0, 0, kind, !query.is_empty());
        content.empty.set_label(&text);
        let mut checks = self.checks.borrow_mut();
        checks.retain(|(_, check)| check.upgrade().is_some());
    }

    /// Says how many apps the open tab has.
    fn announce(&self) {
        let is_running = self.stack.visible_child_name().as_deref() == Some(self.running.name);
        let tab = if is_running {
            &self.running
        } else {
            &self.installed
        };
        if let Some(content) = tab.content.get() {
            let (count, others) = content.counts.get();
            let is_search = !self.search.text().is_empty();
            let text = summary(count, others, tab.name, is_search);
            self.ctx.announce(&text, Priority::Medium);
        }
    }

    fn announce_soon(self: &Rc<Self>) {
        self.announcing
            .run(weak!([this = self], || this.announce()));
    }

    fn row(self: &Rc<Self>, app: &AppEntry) -> adw::ActionRow {
        let rules = app.rules_for(self.mode);
        let subtitle = match rules {
            None => UNAVAILABLE.into(),
            Some([rule]) if app.allow_path.as_ref() == Some(rule) => describe_allowed(rule),
            Some(_) => app.detail.clone(),
        };
        let row = adw::ActionRow::builder()
            .title(glib_escape(&app.name))
            .subtitle(glib_escape(&subtitle))
            .activatable(rules.is_some())
            .sensitive(rules.is_some())
            .build();
        let icon = decorative_gicon(None, "application-x-executable-symbolic", 32);
        row.add_prefix(&icon);
        // Icons are loaded when they are first seen.
        let shown = Cell::new(Some(app.clone()));
        row.connect_map(move |_| {
            if let Some(image) = shown.take().and_then(|app| app.icon()) {
                icon.set_from_gicon(&image);
            }
        });
        let Some(rules) = rules.map(<[_]>::to_vec) else {
            return row;
        };
        let keys = lower(&rules);
        let is_fixed = keys.iter().any(|rule| self.fixed.contains(rule));
        let check = gtk::CheckButton::builder()
            .active(self.is_chosen(&keys))
            .sensitive(!is_fixed)
            .valign(Align::Center)
            .build();
        if is_fixed {
            row.set_tooltip_text(Some("The block is locked, so this app can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        let verb = match self.mode {
            AppMode::Block => "Block",
            AppMode::Allow => "Allow",
        };
        a11y::set_label(&check, &format!("{verb} {}", app.name));
        check.connect_toggled(weak!([this = self], |check| this.toggle(check, &rules)));
        self.checks.borrow_mut().push((keys, check.downgrade()));
        row
    }

    fn is_chosen(&self, rules: &[String]) -> bool {
        let chosen = self.chosen.borrow();
        let mut rules = rules.iter();
        rules.any(|rule| self.fixed.contains(rule) || chosen.contains(rule))
    }

    fn toggle(&self, check: &gtk::CheckButton, rules: &[String]) {
        if self.is_changing.replace(true) {
            return;
        }
        match (self.on_toggle)(rules, check.is_active()) {
            Ok(chosen) => {
                self.error.clear();
                self.chosen.replace(lower(&chosen).into_iter().collect());
                // Several rows can stand for the same rule.
                for (rules, check) in &*self.checks.borrow() {
                    if let Some(check) = check.upgrade() {
                        check.set_active(self.is_chosen(rules));
                    }
                }
            }
            Err(why) => {
                check.set_active(!check.is_active());
                self.error.set(&why);
            }
        }
        self.is_changing.set(false);
    }

    /// Looks for the apps that aren't known yet.
    async fn load(self: Rc<Self>, installed: Option<Vec<AppEntry>>) {
        let is_known = installed.is_some();
        let this = Rc::downgrade(&self);
        drop(self);
        let scan = move || {
            let installed = (!is_known).then(apps::scan_installed);
            (installed, apps::scan_running())
        };
        let (Ok((scanned, running)), Some(this)) =
            (gio::spawn_blocking(scan).await, this.upgrade())
        else {
            return;
        };
        let installed = installed.unwrap_or_else(|| {
            let installed = scanned.map(apps::resolve_installed).unwrap_or_default();
            this.fill(&this.installed, &installed);
            installed
        });
        this.fill(&this.running, &apps::resolve_running(running, &installed));
        let is_running = this.stack.visible_child_name().as_deref() == Some("running");
        if !is_known || is_running {
            match this.search.text().is_empty() {
                true => this.announce(),
                false => this.announce_soon(),
            }
        }
    }
}

/// Choose installed or running apps. `chosen` rules start checked. The `fixed`
/// ones can't be unchecked (the block is locked). `on_toggle` changes the rules
/// while the dialog stays open. `running` apps are looked for if not given.
pub fn choose_app(
    ctx: &Rc<Ctx>,
    installed: &[AppEntry],
    running: Option<&[AppEntry]>,
    mode: AppMode,
    [chosen, fixed]: [&[String]; 2],
    on_toggle: impl Fn(&[String], bool) -> Result<Vec<String>, String> + 'static,
) -> adw::Dialog {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search apps")
        .hexpand(true)
        .build();
    a11y::set_label(&search, "Search apps");
    let tab = |name| Tab {
        name,
        page: adw::Bin::builder().vexpand(true).build(),
        content: OnceCell::new(),
    };
    let picker = Rc::new(Picker {
        ctx: ctx.clone(),
        mode,
        on_toggle: Box::new(on_toggle),
        chosen: RefCell::new(lower(chosen).into_iter().collect()),
        fixed: lower(fixed).into_iter().collect(),
        checks: RefCell::default(),
        is_changing: Cell::default(),
        error: FormError::unbound(),
        search: search.clone(),
        stack: adw::ViewStack::new(),
        installed: tab("installed"),
        running: tab("running"),
        announcing: Debounce::new(DEBOUNCE),
    });
    let stack = &picker.stack;
    for (tab, title, icon) in [
        (&picker.installed, "Installed", "view-app-grid-symbolic"),
        (&picker.running, "Running", "media-playback-start-symbolic"),
    ] {
        let loading = loading_view(&format!("Loading {} apps…", tab.name));
        tab.page.set_child(Some(&loading));
        stack.add_titled_with_icon(&tab.page, Some(tab.name), title, icon);
    }
    let is_known = running.is_some() || !installed.is_empty() || apps::is_installed_cached();
    if is_known {
        picker.fill(&picker.installed, installed);
    }
    match running {
        Some(running) => picker.fill(&picker.running, running),
        None => spawn(picker.clone().load(is_known.then(|| installed.to_vec()))),
    }
    search.connect_search_changed(weak!([picker], |_| {
        picker.find(&picker.installed);
        picker.find(&picker.running);
        picker.announce_soon();
    }));
    stack.connect_visible_child_name_notify(weak!([picker], |_| {
        if !picker.search.text().is_empty() {
            picker.announce_soon();
        }
    }));

    let switcher = adw::ViewSwitcher::builder()
        .stack(stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let narrow = adw::BreakpointCondition::parse("max-width: 420sp").expect("condition");
    let narrow = adw::Breakpoint::new(narrow);
    let policy = adw::ViewSwitcherPolicy::Narrow.to_value();
    narrow.add_setter(&switcher, "policy", Some(&policy));
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    let search_box = vbox(6).margins(0, 12).margin_top(6).build();
    append!(search_box; search, picker.error.widget());
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.add_top_bar(&search_box);
    view.set_content(Some(stack));
    let dialog = adw::Dialog::builder()
        .title("Choose apps")
        .content_width(text_px(520))
        .content_height(text_px(640))
        .width_request(280)
        .height_request(240)
        .child(&view)
        .build();
    dialog.add_breakpoint(narrow);
    let shown = dialog.downgrade();
    wire_search_escape(&search, move || {
        if let Some(dialog) = shown.upgrade() {
            dialog.close();
        }
    });
    present_dialog_with_focus(&dialog, &ctx.window, Some(&search));
    dialog.connect_closed(move |_| picker.announcing.cancel());
    dialog
}

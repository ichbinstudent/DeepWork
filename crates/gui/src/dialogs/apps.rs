use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{AppMode, FLATPAK_PREFIX, SNAP_PREFIX, parse_snap_app_id};
use gtk::glib;

use super::timers::DebounceTimer;
use super::{DEBOUNCE, loading_view};
use crate::a11y;
use crate::announce::{announce_widget, count_search_matches, format_search_announcement};
use crate::apps::{self, AppEntry};
use crate::util::{
    FormError, decorative_gicon, glib_escape, has_focus_within, plural, present_dialog_with_focus,
    set_row_key, wire_search_escape,
};
use crate::window::Ctx;

pub(crate) const APP_CHOOSER_PAGE_SIZE: usize = 50;

type OnAppToggle = Rc<dyn Fn(&AppEntry, bool) -> Result<Vec<String>, String>>;

pub(crate) const LINUX_ALLOW_UNAVAILABLE_SUBTITLE: &str =
    "Only system-installed apps can be verified for allow-only mode";

pub(crate) fn format_apps_loaded_announcement(count: usize, tab_label: &str) -> String {
    match count {
        0 => format!("No {tab_label} apps found"),
        1 => format!("Loaded 1 {tab_label} app"),
        n => format!("Loaded {n} {tab_label} apps"),
    }
}

pub(crate) fn format_allow_apps_loaded_announcement(
    compatible: usize,
    unavailable: usize,
    tab_label: &str,
) -> String {
    if unavailable == 0 {
        return format_apps_loaded_announcement(compatible, tab_label);
    }
    match compatible {
        0 => format!("No selectable {tab_label} apps found, {unavailable} unavailable"),
        1 => format!("Loaded 1 selectable {tab_label} app, {unavailable} unavailable"),
        n => format!("Loaded {n} selectable {tab_label} apps, {unavailable} unavailable"),
    }
}

pub(crate) fn format_allow_search_announcement(
    compatible: usize,
    unavailable: usize,
    tab_label: &str,
) -> String {
    if unavailable == 0 {
        return format_search_announcement(compatible, tab_label);
    }
    match compatible {
        0 => match unavailable {
            1 => format!("No matching selectable {tab_label} apps, 1 unavailable app shown"),
            n => format!("No matching selectable {tab_label} apps, {n} unavailable apps shown"),
        },
        1 => format!("1 matching {tab_label} app, {unavailable} unavailable"),
        n => format!("{n} matching {tab_label} apps, {unavailable} unavailable"),
    }
}

pub(crate) fn format_unavailable_section_title(count: usize) -> String {
    format!("Unavailable in allow-only mode ({count})")
}

pub(crate) fn format_more_apps_loaded_announcement(
    added: usize,
    shown: usize,
    total: usize,
    unavailable: bool,
) -> String {
    let what = if unavailable {
        plural(added, "more unavailable app", "more unavailable apps")
    } else {
        plural(added, "more app", "more apps")
    };
    if shown >= total {
        format!("Loaded {what}, showing all {total}")
    } else {
        format!("Loaded {what}, showing {shown} of {total}")
    }
}

struct CheckEntry {
    rules: Rc<[String]>,
    check: glib::WeakRef<gtk::CheckButton>,
}

struct PickerState {
    selected: HashSet<String>,
    fixed: HashSet<String>,
    checks_by_rule: HashMap<String, Vec<Rc<CheckEntry>>>,
}

struct PickerController {
    syncing: Cell<bool>,
    state: RefCell<PickerState>,
    error: FormError,
}

impl PickerController {
    fn new(selected: Vec<String>, fixed: Vec<String>, error: FormError) -> Self {
        Self {
            syncing: Cell::new(false),
            state: RefCell::new(PickerState {
                selected: selected
                    .into_iter()
                    .map(|r| r.to_ascii_lowercase())
                    .collect(),
                fixed: fixed.into_iter().map(|r| r.to_ascii_lowercase()).collect(),
                checks_by_rule: HashMap::new(),
            }),
            error,
        }
    }

    fn is_locked_and_checked(&self, lower_rules: &[String]) -> (bool, bool) {
        let st = self.state.borrow();
        let locked = !lower_rules.is_empty() && lower_rules.iter().any(|r| st.fixed.contains(r));
        let checked = locked
            || (!lower_rules.is_empty() && lower_rules.iter().any(|r| st.selected.contains(r)));
        (locked, checked)
    }

    fn register_check(&self, lower_rules: Vec<String>, check: &gtk::CheckButton) {
        if lower_rules.is_empty() {
            return;
        }
        let mut unique_rules = Vec::with_capacity(lower_rules.len());
        for rule in lower_rules {
            if !unique_rules.contains(&rule) {
                unique_rules.push(rule);
            }
        }
        let entry = Rc::new(CheckEntry {
            rules: Rc::from(unique_rules.as_slice()),
            check: check.downgrade(),
        });
        let mut st = self.state.borrow_mut();
        for rule in unique_rules {
            let bucket = st.checks_by_rule.entry(rule).or_default();
            bucket.retain(|existing| existing.check.upgrade().is_some());
            bucket.push(entry.clone());
        }
    }

    fn update_selected_and_sync(&self, updated: Vec<String>) {
        let updates: Vec<(gtk::CheckButton, bool)> = {
            let mut st_guard = self.state.borrow_mut();
            let st = &mut *st_guard;
            let new_selected: HashSet<String> = updated
                .into_iter()
                .map(|r| r.to_ascii_lowercase())
                .collect();
            let changed: Vec<String> = st
                .selected
                .symmetric_difference(&new_selected)
                .cloned()
                .collect();
            st.selected = new_selected;
            let mut out = Vec::new();
            for rule in changed {
                let mut empty = false;
                if let Some(entries) = st.checks_by_rule.get_mut(&rule) {
                    entries.retain(|entry| {
                        let Some(check) = entry.check.upgrade() else {
                            return false;
                        };
                        let locked = entry.rules.iter().any(|r| st.fixed.contains(r));
                        let active = locked || entry.rules.iter().any(|r| st.selected.contains(r));
                        if check.is_active() != active {
                            out.push((check, active));
                        }
                        true
                    });
                    empty = entries.is_empty();
                }
                if empty {
                    st.checks_by_rule.remove(&rule);
                }
            }
            out
        };
        for (check, active) in updates {
            if check.is_active() != active {
                check.set_active(active);
            }
        }
    }
}

pub(crate) fn entry_effective_rules(entry: &AppEntry, mode: AppMode) -> Option<Vec<String>> {
    if cfg!(target_os = "linux") && mode == AppMode::Allow {
        entry.allow_path.as_ref().map(|path| vec![path.clone()])
    } else {
        Some(entry.rules.clone())
    }
}

pub(crate) fn app_list_placeholder_text(query: &str, tab_label: &str) -> String {
    if query.is_empty() {
        format!("No {tab_label} apps found")
    } else {
        format_search_announcement(0, tab_label)
    }
}

fn app_list_placeholder_text_with_unavailable(
    query: &str,
    tab_label: &str,
    unavailable_matches: usize,
) -> String {
    if unavailable_matches == 0 {
        return app_list_placeholder_text(query, tab_label);
    }
    if query.is_empty() {
        "No selectable apps found".to_string()
    } else {
        "No matching selectable apps".to_string()
    }
}

#[derive(Clone)]
struct TabSearchIndex {
    compatible: Rc<Vec<String>>,
    unavailable: Rc<Vec<String>>,
}

fn partition_entries_for_mode(
    entries: &[AppEntry],
    mode: AppMode,
) -> (Vec<AppEntry>, Vec<AppEntry>) {
    if cfg!(target_os = "linux") && mode == AppMode::Allow {
        let mut compatible = Vec::with_capacity(entries.len());
        let mut unavailable = Vec::new();
        for entry in entries {
            if entry.allow_path.is_some() {
                compatible.push(entry.clone());
            } else {
                unavailable.push(entry.clone());
            }
        }
        (compatible, unavailable)
    } else {
        (entries.to_vec(), Vec::new())
    }
}

fn app_haystacks(entries: &[AppEntry], mode: AppMode) -> Rc<Vec<String>> {
    let linux_allow = cfg!(target_os = "linux") && mode == AppMode::Allow;
    Rc::new(
        entries
            .iter()
            .map(|e| {
                if linux_allow {
                    format!(
                        "{} {} {}",
                        e.name,
                        e.allow_path.as_deref().unwrap_or(""),
                        e.detail
                    )
                    .to_lowercase()
                } else {
                    format!("{} {}", e.name, e.detail).to_lowercase()
                }
            })
            .collect(),
    )
}

pub(crate) fn format_allow_subtitle(rule: &str) -> String {
    if let Some(id) = rule.strip_prefix(FLATPAK_PREFIX) {
        format!("Flatpak · {id}")
    } else if let Some(id) = rule.strip_prefix(SNAP_PREFIX) {
        match parse_snap_app_id(id) {
            Some((pkg, app)) if pkg == app => format!("Snap · {pkg}"),
            Some((pkg, app)) => format!("Snap · {pkg} ({app})"),
            None => format!("Snap · {id}"),
        }
    } else {
        rule.to_string()
    }
}

pub(super) struct PagedEntries {
    entries: Vec<AppEntry>,
    haystacks: Rc<Vec<String>>,
    matching: Vec<usize>,
    materialized: usize,
}

impl PagedEntries {
    pub(super) fn new(entries: Vec<AppEntry>, haystacks: Rc<Vec<String>>) -> Self {
        let cap = entries.len();
        Self {
            entries,
            haystacks,
            matching: Vec::with_capacity(cap),
            materialized: 0,
        }
    }

    pub(super) fn reset_filter(&mut self, query: &str) -> usize {
        let needle = query.to_lowercase();
        self.matching.clear();
        if needle.is_empty() {
            self.matching.extend(0..self.entries.len());
        } else {
            for (idx, hay) in self.haystacks.iter().enumerate() {
                if hay.contains(needle.as_str()) {
                    self.matching.push(idx);
                }
            }
        }
        self.materialized = 0;
        self.matching.len()
    }

    pub(super) fn reset_materialized(&mut self) {
        self.materialized = 0;
    }

    pub(super) fn has_more(&self) -> bool {
        self.materialized < self.matching.len()
    }

    pub(super) fn remaining(&self) -> usize {
        self.matching.len().saturating_sub(self.materialized)
    }

    pub(super) fn materialized(&self) -> usize {
        self.materialized
    }

    pub(super) fn total_matching(&self) -> usize {
        self.matching.len()
    }

    pub(super) fn take_next_page(&mut self, page_size: usize) -> (&[AppEntry], &[usize]) {
        let start = self.materialized;
        let end = (start + page_size).min(self.matching.len());
        self.materialized = end;
        (&self.entries, &self.matching[start..end])
    }
}

fn build_more_row(remaining: usize, key: &str, on_activate: impl Fn() + 'static) -> adw::ButtonRow {
    let next = remaining.min(APP_CHOOSER_PAGE_SIZE);
    let more = adw::ButtonRow::builder()
        .title(format!("Show {next} more ({remaining} remaining)"))
        .build();
    set_row_key(&more, key);
    more.connect_activated(move |_| on_activate());
    more
}

struct TabBuildContext {
    mode: AppMode,
    controller: Rc<PickerController>,
    on_toggle: OnAppToggle,
    search: gtk::SearchEntry,
}

struct AppListPager {
    paged: PagedEntries,
    more_row: Option<adw::ButtonRow>,
    list: gtk::ListBox,
    mode: AppMode,
    controller: Rc<PickerController>,
    on_toggle: OnAppToggle,
}

struct UnavailableSectionState {
    paged: PagedEntries,
    rows: Vec<gtk::Widget>,
    more_row: Option<adw::ButtonRow>,
    expander: adw::ExpanderRow,
    container: gtk::ListBox,
    mode: AppMode,
    controller: Rc<PickerController>,
    on_toggle: OnAppToggle,
    user_expanded: bool,
}

impl UnavailableSectionState {
    fn clear_rows(&mut self) {
        for row in self.rows.drain(..) {
            self.expander.remove(&row);
        }
        if let Some(more) = self.more_row.take() {
            self.expander.remove(&more);
        }
        self.paged.reset_materialized();
    }
}

struct UnavailableSection {
    container: gtk::ListBox,
    state: Rc<RefCell<UnavailableSectionState>>,
    programmatic_expand: Rc<Cell<bool>>,
    initial_matches: usize,
}

struct ChooseAppTabs {
    installed_bin: adw::Bin,
    running_bin: adw::Bin,
    installed_names: Rc<RefCell<Option<TabSearchIndex>>>,
    running_names: Rc<RefCell<Option<TabSearchIndex>>>,
    stack: adw::ViewStack,
}

fn build_chooser_row(
    e: &AppEntry,
    mode: AppMode,
    controller: &Rc<PickerController>,
    on_toggle: &OnAppToggle,
) -> adw::ActionRow {
    let linux_allow = cfg!(target_os = "linux") && mode == AppMode::Allow;
    let effective_rules = entry_effective_rules(e, mode);
    let (subtitle, compatible) = if linux_allow {
        match &e.allow_path {
            Some(path) => (glib_escape(&format_allow_subtitle(path)), true),
            None => (glib_escape(LINUX_ALLOW_UNAVAILABLE_SUBTITLE), false),
        }
    } else {
        (glib_escape(&e.detail), true)
    };
    let row = adw::ActionRow::builder()
        .title(glib_escape(&e.name))
        .subtitle(subtitle)
        .activatable(compatible)
        .build();
    let icon_img = decorative_gicon(None, "application-x-executable-symbolic", 32);
    row.add_prefix(&icon_img);
    {
        let loaded = Cell::new(false);
        let e = e.clone();
        let icon_img = icon_img.clone();
        row.connect_map(move |_| {
            if loaded.replace(true) {
                return;
            }
            if let Some(gicon) = e.icon() {
                icon_img.set_from_gicon(&gicon);
            }
        });
    }
    if let Some(rules) = effective_rules {
        let lower_rules: Vec<String> = rules.into_iter().map(|r| r.to_ascii_lowercase()).collect();
        let (locked, checked) = controller.is_locked_and_checked(&lower_rules);
        let check = gtk::CheckButton::builder()
            .active(checked)
            .valign(gtk::Align::Center)
            .build();
        let verb = match mode {
            AppMode::Block => "Block",
            AppMode::Allow => "Allow",
        };
        if locked {
            check.set_sensitive(false);
            row.set_tooltip_text(Some("The block is locked, so this app can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
        a11y::set_label(&check, &format!("{verb} {}", e.name));
        controller.register_check(lower_rules, &check);
        let (e, controller, on_toggle) = (e.clone(), controller.clone(), on_toggle.clone());
        check.connect_toggled(move |c| {
            if controller.syncing.get() {
                return;
            }
            controller.syncing.set(true);
            let active = c.is_active();
            match on_toggle(&e, active) {
                Ok(updated) => {
                    controller.error.clear();
                    controller.update_selected_and_sync(updated);
                }
                Err(msg) => {
                    if c.is_active() == active {
                        c.set_active(!active);
                    }
                    controller.error.set(&msg);
                }
            }
            controller.syncing.set(false);
        });
    } else {
        row.set_sensitive(false);
    }
    row
}

fn append_next_page(pager: &Rc<RefCell<AppListPager>>) {
    let (list, focus_target, announcement) = {
        let mut p = pager.borrow_mut();
        if !p.paged.has_more() {
            return;
        }
        let had_more = p.more_row.is_some();
        let more_had_focus = p.more_row.as_ref().is_some_and(has_focus_within);
        if let Some(row) = p.more_row.take() {
            p.list.remove(&row);
        }
        let (mode, controller, on_toggle, list) = (
            p.mode,
            p.controller.clone(),
            p.on_toggle.clone(),
            p.list.clone(),
        );
        let mut first_sensitive_row: Option<gtk::Widget> = None;
        let added_count = {
            let (entries, page) = p.paged.take_next_page(APP_CHOOSER_PAGE_SIZE);
            for &idx in page {
                let row = build_chooser_row(&entries[idx], mode, &controller, &on_toggle);
                if first_sensitive_row.is_none() && row.is_sensitive() {
                    first_sensitive_row = Some(row.clone().upcast());
                }
                list.append(&row);
            }
            page.len()
        };
        let remaining = p.paged.remaining();
        let next_more = if remaining > 0 {
            let pager_weak = Rc::downgrade(pager);
            let more = build_more_row(remaining, "__more__", move || {
                if let Some(pager) = pager_weak.upgrade() {
                    append_next_page(&pager);
                }
            });
            p.list.append(&more);
            p.more_row = Some(more.clone());
            Some(more.upcast::<gtk::Widget>())
        } else {
            None
        };
        let focus_target = more_had_focus
            .then(|| first_sensitive_row.or(next_more))
            .flatten();
        let announcement = (had_more && added_count > 0).then(|| {
            format_more_apps_loaded_announcement(
                added_count,
                p.paged.materialized(),
                p.paged.total_matching(),
                false,
            )
        });
        (list, focus_target, announcement)
    };
    if let Some(target) = focus_target {
        let _ = target.grab_focus();
    }
    if let Some(msg) = announcement {
        announce_widget(&list, &msg, gtk::AccessibleAnnouncementPriority::Medium);
    }
}

fn reset_filter_and_render(pager: &Rc<RefCell<AppListPager>>, query: &str) -> usize {
    let matched = {
        let mut p = pager.borrow_mut();
        let count = p.paged.reset_filter(query);
        while let Some(row) = p.list.row_at_index(0) {
            p.list.remove(&row);
        }
        p.more_row = None;
        count
    };
    append_next_page(pager);
    matched
}

fn append_next_unavailable_page(section: &Rc<RefCell<UnavailableSectionState>>) {
    let (expander, focus_target, announcement) = {
        let mut s = section.borrow_mut();
        if !s.expander.is_expanded() || !s.paged.has_more() {
            return;
        }
        let had_more = s.more_row.is_some();
        let more_had_focus = s.more_row.as_ref().is_some_and(has_focus_within);
        if let Some(more) = s.more_row.take() {
            s.expander.remove(&more);
        }
        let (mode, controller, on_toggle, expander) = (
            s.mode,
            s.controller.clone(),
            s.on_toggle.clone(),
            s.expander.clone(),
        );
        let mut added_rows = Vec::new();
        let mut first_sensitive_row: Option<gtk::Widget> = None;
        {
            let (entries, page) = s.paged.take_next_page(APP_CHOOSER_PAGE_SIZE);
            for &idx in page {
                let row = build_chooser_row(&entries[idx], mode, &controller, &on_toggle);
                if first_sensitive_row.is_none() && row.is_sensitive() {
                    first_sensitive_row = Some(row.clone().upcast());
                }
                expander.add_row(&row);
                added_rows.push(row.upcast());
            }
        }
        let added_count = added_rows.len();
        s.rows.extend(added_rows);
        let remaining = s.paged.remaining();
        if remaining > 0 {
            let section_weak = Rc::downgrade(section);
            let more = build_more_row(remaining, "__more_unavailable__", move || {
                if let Some(section) = section_weak.upgrade() {
                    append_next_unavailable_page(&section);
                }
            });
            s.expander.add_row(&more);
            s.more_row = Some(more);
        }
        let focus_target = more_had_focus
            .then(|| first_sensitive_row.unwrap_or_else(|| expander.clone().upcast()));
        let announcement = (had_more && added_count > 0).then(|| {
            format_more_apps_loaded_announcement(
                added_count,
                s.paged.materialized(),
                s.paged.total_matching(),
                true,
            )
        });
        (expander, focus_target, announcement)
    };
    if let Some(target) = focus_target {
        let _ = target.grab_focus();
    }
    if let Some(msg) = announcement {
        announce_widget(&expander, &msg, gtk::AccessibleAnnouncementPriority::Medium);
    }
}

fn reset_unavailable_filter(
    section: &Rc<RefCell<UnavailableSectionState>>,
    programmatic_expand: &Rc<Cell<bool>>,
    query: &str,
    compatible_matches: usize,
) -> usize {
    let (count, target_expanded, expander) = {
        let mut s = section.borrow_mut();
        s.clear_rows();
        let count = s.paged.reset_filter(query);
        s.container.set_visible(count > 0);
        s.expander
            .set_title(&glib_escape(&format_unavailable_section_title(count)));
        let auto_expand = !query.is_empty() && compatible_matches == 0 && count > 0;
        let target_expanded = auto_expand || s.user_expanded;
        (count, target_expanded, s.expander.clone())
    };
    if expander.is_expanded() != target_expanded {
        programmatic_expand.set(true);
        expander.set_expanded(target_expanded);
        programmatic_expand.set(false);
    }
    if expander.is_expanded() {
        append_next_unavailable_page(section);
    }
    count
}

fn build_unavailable_section(
    unavailable_entries: Vec<AppEntry>,
    haystacks: Rc<Vec<String>>,
    tab_ctx: &TabBuildContext,
    initial_query: &str,
    initial_compatible_matches: usize,
) -> UnavailableSection {
    let container = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    container.add_css_class("boxed-list");
    a11y::set_label(&container, "Unavailable apps");

    let expander = adw::ExpanderRow::builder()
        .title(glib_escape(&format_unavailable_section_title(
            unavailable_entries.len(),
        )))
        .subtitle(glib_escape("Only system-installed apps can be verified"))
        .expanded(false)
        .build();
    container.append(&expander);

    let programmatic_expand = Rc::new(Cell::new(false));
    let state = Rc::new(RefCell::new(UnavailableSectionState {
        paged: PagedEntries::new(unavailable_entries, haystacks),
        rows: Vec::new(),
        more_row: None,
        expander: expander.clone(),
        container: container.clone(),
        mode: tab_ctx.mode,
        controller: tab_ctx.controller.clone(),
        on_toggle: tab_ctx.on_toggle.clone(),
        user_expanded: false,
    }));
    {
        let section = state.clone();
        let programmatic_expand = programmatic_expand.clone();
        expander.connect_expanded_notify(move |exp| {
            if !programmatic_expand.get() {
                section.borrow_mut().user_expanded = exp.is_expanded();
            }
            if exp.is_expanded() {
                append_next_unavailable_page(&section);
            }
        });
    }
    let initial_matches = reset_unavailable_filter(
        &state,
        &programmatic_expand,
        initial_query,
        initial_compatible_matches,
    );
    UnavailableSection {
        container,
        state,
        programmatic_expand,
        initial_matches,
    }
}

fn app_list(
    compatible_entries: Vec<AppEntry>,
    unavailable_entries: Vec<AppEntry>,
    index: TabSearchIndex,
    tab_label: &'static str,
    tab_ctx: &TabBuildContext,
) -> gtk::Widget {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        // The placeholder counts as the last child, so the last row keeps its
        // separator, which would stick out of the rounded corners.
        .overflow(gtk::Overflow::Hidden)
        .build();
    list.add_css_class("boxed-list");
    a11y::set_label(&list, tab_label);

    let initial_query = tab_ctx.search.text();
    let placeholder = gtk::Label::builder()
        .label(app_list_placeholder_text(initial_query.as_str(), tab_label))
        .margin_top(24)
        .margin_bottom(24)
        .css_classes(["muted-text"])
        .build();
    list.set_placeholder(Some(&placeholder));

    let pager = Rc::new(RefCell::new(AppListPager {
        paged: PagedEntries::new(compatible_entries, index.compatible),
        more_row: None,
        list: list.clone(),
        mode: tab_ctx.mode,
        controller: tab_ctx.controller.clone(),
        on_toggle: tab_ctx.on_toggle.clone(),
    }));
    let initial_compatible_matches = reset_filter_and_render(&pager, initial_query.as_str());

    let unavailable_section = if !unavailable_entries.is_empty() {
        let section = build_unavailable_section(
            unavailable_entries,
            index.unavailable,
            tab_ctx,
            initial_query.as_str(),
            initial_compatible_matches,
        );
        placeholder.set_label(&app_list_placeholder_text_with_unavailable(
            initial_query.as_str(),
            tab_label,
            section.initial_matches,
        ));
        Some(section)
    } else {
        None
    };

    let clamp = adw::Clamp::builder()
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    if let Some(ref section) = unavailable_section {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .build();
        content.append(&list);
        content.append(&section.container);
        clamp.set_child(Some(&content));
    } else {
        clamp.set_child(Some(&list));
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    {
        let pager = pager.clone();
        scrolled.connect_edge_reached(move |_, pos| {
            if pos == gtk::PositionType::Bottom {
                append_next_page(&pager);
            }
        });
    }
    {
        let pager = pager.clone();
        let scrolled_weak = scrolled.downgrade();
        let unavailable_pair =
            unavailable_section.map(|section| (section.state, section.programmatic_expand));
        tab_ctx.search.connect_search_changed(move |s| {
            let text = s.text();
            if let Some(scrolled) = scrolled_weak.upgrade() {
                scrolled.vadjustment().set_value(0.0);
            }
            let compatible_matches = reset_filter_and_render(&pager, text.as_str());
            let unavailable_matches = match &unavailable_pair {
                Some((section, programmatic_expand)) => reset_unavailable_filter(
                    section,
                    programmatic_expand,
                    text.as_str(),
                    compatible_matches,
                ),
                None => 0,
            };
            placeholder.set_label(&app_list_placeholder_text_with_unavailable(
                text.as_str(),
                tab_label,
                unavailable_matches,
            ));
        });
    }
    scrolled.upcast()
}

fn populate_app_bin(
    bin: &adw::Bin,
    names: &Rc<RefCell<Option<TabSearchIndex>>>,
    entries: &[AppEntry],
    tab_label: &'static str,
    tab_ctx: &TabBuildContext,
) {
    let (compatible, unavailable) = partition_entries_for_mode(entries, tab_ctx.mode);
    let index = TabSearchIndex {
        compatible: app_haystacks(&compatible, tab_ctx.mode),
        unavailable: app_haystacks(&unavailable, tab_ctx.mode),
    };
    *names.borrow_mut() = Some(index.clone());
    bin.set_child(Some(&app_list(
        compatible,
        unavailable,
        index,
        tab_label,
        tab_ctx,
    )));
}

fn build_search_announcer(
    ctx: &Rc<Ctx>,
    dialog: &adw::Dialog,
    search: &gtk::SearchEntry,
    tabs: &ChooseAppTabs,
) -> impl Fn() + Clone + 'static {
    let debounce = DebounceTimer::new(dialog, DEBOUNCE);
    let (ctx, search, stack, installed_names, running_names) = (
        ctx.clone(),
        search.clone(),
        tabs.stack.clone(),
        tabs.installed_names.clone(),
        tabs.running_names.clone(),
    );
    move || {
        let (ctx, search, stack, installed_names, running_names) = (
            ctx.clone(),
            search.clone(),
            stack.clone(),
            installed_names.clone(),
            running_names.clone(),
        );
        debounce.schedule(move || {
            let query = search.text();
            let (index, tab_label) = match stack.visible_child_name().as_deref() {
                Some("running") => (running_names.borrow().clone(), "running"),
                _ => (installed_names.borrow().clone(), "installed"),
            };
            let Some(index) = index else {
                return;
            };
            let compatible_count = count_search_matches(&index.compatible, query.as_str());
            let unavailable_count = count_search_matches(&index.unavailable, query.as_str());
            let msg =
                format_allow_search_announcement(compatible_count, unavailable_count, tab_label);
            ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
        });
    }
}

fn spawn_app_scan_hydration(
    ctx: &Rc<Ctx>,
    dialog: &adw::Dialog,
    tabs: &ChooseAppTabs,
    tab_ctx: &TabBuildContext,
    cached_installed: Option<Vec<AppEntry>>,
    schedule_announce: impl Fn() + 'static,
) {
    let installed_cached = cached_installed.is_some();
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        // Picker opened before startup preloading finished: load both off the UI thread.
        let scanned_installed = (!installed_cached).then(apps::scan_installed);
        let scanned_running = apps::scan_running();
        let _ = tx.send_blocking((scanned_installed, scanned_running));
    });

    let dialog_weak = dialog.downgrade();
    let installed_weak = tabs.installed_bin.downgrade();
    let running_weak = tabs.running_bin.downgrade();
    let search_weak = tab_ctx.search.downgrade();
    let stack_weak = tabs.stack.downgrade();
    let installed_names = tabs.installed_names.clone();
    let running_names = tabs.running_names.clone();
    let mode = tab_ctx.mode;
    let controller = tab_ctx.controller.clone();
    let on_toggle = tab_ctx.on_toggle.clone();
    let ctx_load = ctx.clone();

    glib::spawn_future_local(async move {
        let Ok((scanned_installed, scanned_running)) = rx.recv().await else {
            return;
        };
        if dialog_weak.upgrade().is_none() {
            return;
        }
        let (Some(running_bin), Some(search)) = (running_weak.upgrade(), search_weak.upgrade())
        else {
            return;
        };
        let hydrated_ctx = TabBuildContext {
            mode,
            controller,
            on_toggle,
            search: search.clone(),
        };
        let resolved_installed = match scanned_installed {
            Some(scanned) => {
                let Some(installed_bin) = installed_weak.upgrade() else {
                    return;
                };
                let resolved = apps::resolve_installed(scanned);
                populate_app_bin(
                    &installed_bin,
                    &installed_names,
                    &resolved,
                    "installed",
                    &hydrated_ctx,
                );
                resolved
            }
            None => cached_installed.unwrap_or_default(),
        };
        let resolved_running = apps::resolve_running(scanned_running, &resolved_installed);
        populate_app_bin(
            &running_bin,
            &running_names,
            &resolved_running,
            "running",
            &hydrated_ctx,
        );
        let visible_tab = stack_weak.upgrade().and_then(|s| s.visible_child_name());
        let is_running_tab = visible_tab.as_deref() == Some("running");
        let visible_just_loaded = is_running_tab || !installed_cached;
        if visible_just_loaded {
            if !search.text().is_empty() {
                schedule_announce();
            } else {
                let (index, tab_label) = if is_running_tab {
                    (running_names.borrow().clone(), "running")
                } else {
                    (installed_names.borrow().clone(), "installed")
                };
                let (compatible, unavailable) = index
                    .map(|idx| (idx.compatible.len(), idx.unavailable.len()))
                    .unwrap_or((0, 0));
                let msg = format_allow_apps_loaded_announcement(compatible, unavailable, tab_label);
                ctx_load.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
            }
        }
    });
}

fn attach_choose_app_layout(
    dialog: &adw::Dialog,
    stack: &adw::ViewStack,
    search: &gtk::SearchEntry,
    error: &FormError,
) {
    let switcher = adw::ViewSwitcher::builder()
        .stack(stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let compact_bp = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 420sp").expect("condition"),
    );
    compact_bp.add_setter(
        &switcher,
        "policy",
        Some(&adw::ViewSwitcherPolicy::Narrow.to_value()),
    );
    dialog.add_breakpoint(compact_bp);
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    let search_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_start(12)
        .margin_end(12)
        .margin_top(6)
        .build();
    search_box.append(search);
    search_box.append(error.widget());
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.add_top_bar(&search_box);
    tv.set_content(Some(stack));
    dialog.set_child(Some(&tv));
}

fn build_choose_app_dialog(
    ctx: &Rc<Ctx>,
    installed: &[AppEntry],
    preloaded_running: Option<&[AppEntry]>,
    mode: AppMode,
    selected: Vec<String>,
    fixed: Vec<String>,
    on_toggle: OnAppToggle,
) -> adw::Dialog {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search apps")
        .hexpand(true)
        .build();
    a11y::set_label(&search, "Search apps");
    let dialog = adw::Dialog::builder()
        .title("Choose apps")
        .content_width(crate::util::text_px(520))
        .content_height(crate::util::text_px(640))
        .width_request(280)
        .height_request(240)
        .build();
    let error = FormError::unbound();
    let tab_ctx = TabBuildContext {
        mode,
        controller: Rc::new(PickerController::new(selected, fixed, error.clone())),
        on_toggle,
        search: search.clone(),
    };
    let tabs = ChooseAppTabs {
        installed_bin: adw::Bin::builder().vexpand(true).build(),
        running_bin: adw::Bin::builder().vexpand(true).build(),
        installed_names: Rc::default(),
        running_names: Rc::default(),
        stack: adw::ViewStack::new(),
    };
    let schedule_announce = build_search_announcer(ctx, &dialog, &search, &tabs);

    let installed_cached =
        preloaded_running.is_some() || !installed.is_empty() || apps::is_installed_cached();
    if installed_cached {
        populate_app_bin(
            &tabs.installed_bin,
            &tabs.installed_names,
            installed,
            "installed",
            &tab_ctx,
        );
    } else {
        tabs.installed_bin
            .set_child(Some(&loading_view("Loading installed apps…")));
    }
    if let Some(running) = preloaded_running {
        populate_app_bin(
            &tabs.running_bin,
            &tabs.running_names,
            running,
            "running",
            &tab_ctx,
        );
    } else {
        tabs.running_bin
            .set_child(Some(&loading_view("Loading running apps…")));
    }
    tabs.stack.add_titled_with_icon(
        &tabs.installed_bin,
        Some("installed"),
        "Installed",
        "view-app-grid-symbolic",
    );
    tabs.stack.add_titled_with_icon(
        &tabs.running_bin,
        Some("running"),
        "Running",
        "media-playback-start-symbolic",
    );

    if preloaded_running.is_none() {
        spawn_app_scan_hydration(
            ctx,
            &dialog,
            &tabs,
            &tab_ctx,
            installed_cached.then(|| installed.to_vec()),
            schedule_announce.clone(),
        );
    }
    {
        let schedule_announce = schedule_announce.clone();
        search.connect_search_changed(move |_| schedule_announce());
    }
    {
        let search = search.clone();
        tabs.stack.connect_visible_child_name_notify(move |_| {
            if !search.text().is_empty() {
                schedule_announce();
            }
        });
    }

    {
        let dialog = dialog.downgrade();
        wire_search_escape(&search, move || {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
    }
    attach_choose_app_layout(&dialog, &tabs.stack, &search, &error);
    present_dialog_with_focus(&dialog, &ctx.window, Some(&search));
    dialog
}

/// Pick installed or running apps. `selected` rules start checked; `fixed`
/// rules are shown checked and can't be unchecked (the block is locked).
/// Toggling updates rules live via `on_toggle` without closing the dialog.
pub fn choose_app(
    ctx: &Rc<Ctx>,
    installed: &[AppEntry],
    mode: AppMode,
    selected: Vec<String>,
    fixed: Vec<String>,
    on_toggle: impl Fn(&AppEntry, bool) -> Result<Vec<String>, String> + 'static,
) {
    let _ = build_choose_app_dialog(
        ctx,
        installed,
        None,
        mode,
        selected,
        fixed,
        Rc::new(on_toggle),
    );
}

#[cfg(test)]
pub(crate) fn choose_app_with_lists(
    ctx: &Rc<Ctx>,
    installed: &[AppEntry],
    running: &[AppEntry],
    mode: AppMode,
    selected: Vec<String>,
    fixed: Vec<String>,
    on_toggle: impl Fn(&AppEntry, bool) -> Result<Vec<String>, String> + 'static,
) -> adw::Dialog {
    build_choose_app_dialog(
        ctx,
        installed,
        Some(running),
        mode,
        selected,
        fixed,
        Rc::new(on_toggle),
    )
}

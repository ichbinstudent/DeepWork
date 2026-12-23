use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{AppMode, FLATPAK_PREFIX, SNAP_PREFIX};
use gtk::glib;

use super::timers::DebounceTimer;
use super::{DEBOUNCE, loading_view};
use crate::a11y;
use crate::announce::{count_search_matches, format_search_announcement};
use crate::apps::{self, AppEntry};
use crate::util::{
    FormError, decorative_gicon, glib_escape, present_dialog_with_focus, set_row_key,
};
use crate::window::Ctx;

pub(crate) const APP_CHOOSER_PAGE_SIZE: usize = 50;

type OnAppToggle = Rc<dyn Fn(&AppEntry, bool) -> Result<Vec<String>, String>>;

pub(crate) fn format_apps_loaded_announcement(count: usize, tab_label: &str) -> String {
    match count {
        0 => format!("No {tab_label} apps found"),
        1 => format!("Loaded 1 {tab_label} app"),
        n => format!("Loaded {n} {tab_label} apps"),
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
        "Nothing here".to_string()
    } else {
        format_search_announcement(0, tab_label)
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

fn format_allow_subtitle(rule: &str) -> String {
    if rule.starts_with(FLATPAK_PREFIX) {
        format!("Flatpak · {rule}")
    } else if rule.starts_with(SNAP_PREFIX) {
        format!("Snap · {rule}")
    } else {
        rule.to_string()
    }
}

struct AppListPager {
    entries: Rc<Vec<AppEntry>>,
    haystacks: Rc<Vec<String>>,
    matching: Vec<usize>,
    materialized: usize,
    more_row: Option<adw::ButtonRow>,
    list: gtk::ListBox,
    mode: AppMode,
    controller: Rc<PickerController>,
    on_toggle: OnAppToggle,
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
            None => (
                glib_escape(
                    "Requires a root-owned system executable, system Flatpak, or Snap for allow-only mode",
                ),
                false,
            ),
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
        if locked {
            check.set_sensitive(false);
            row.set_tooltip_text(Some("The block is locked, so this app can't be removed"));
        }
        row.add_suffix(&check);
        row.set_activatable_widget(Some(&check));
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
    let mut p = pager.borrow_mut();
    if p.materialized >= p.matching.len() {
        return;
    }
    if let Some(row) = p.more_row.take() {
        p.list.remove(&row);
    }
    let end = (p.materialized + APP_CHOOSER_PAGE_SIZE).min(p.matching.len());
    for i in p.materialized..end {
        let entry = &p.entries[p.matching[i]];
        let row = build_chooser_row(entry, p.mode, &p.controller, &p.on_toggle);
        p.list.append(&row);
    }
    p.materialized = end;
    let remaining = p.matching.len() - p.materialized;
    if remaining > 0 {
        let next = remaining.min(APP_CHOOSER_PAGE_SIZE);
        let more = adw::ButtonRow::builder()
            .title(format!("Show {next} more ({remaining} remaining)"))
            .build();
        set_row_key(&more, "__more__");
        let pager_weak = Rc::downgrade(pager);
        more.connect_activated(move |_| {
            if let Some(pager) = pager_weak.upgrade() {
                append_next_page(&pager);
            }
        });
        p.list.append(&more);
        p.more_row = Some(more);
    }
}

fn reset_filter_and_render(pager: &Rc<RefCell<AppListPager>>, query: &str) {
    {
        let mut p_guard = pager.borrow_mut();
        let p = &mut *p_guard;
        let needle = query.to_lowercase();
        p.matching.clear();
        if needle.is_empty() {
            p.matching.extend(0..p.entries.len());
        } else {
            for (idx, hay) in p.haystacks.iter().enumerate() {
                if hay.contains(needle.as_str()) {
                    p.matching.push(idx);
                }
            }
        }
        while let Some(row) = p.list.row_at_index(0) {
            p.list.remove(&row);
        }
        p.materialized = 0;
        p.more_row = None;
    }
    append_next_page(pager);
}

fn app_list(
    entries: &[AppEntry],
    names: Rc<Vec<String>>,
    tab_label: &'static str,
    mode: AppMode,
    controller: Rc<PickerController>,
    on_toggle: OnAppToggle,
    search: &gtk::SearchEntry,
) -> gtk::Widget {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    list.add_css_class("boxed-list");

    let initial_query = search.text();
    let placeholder = gtk::Label::builder()
        .label(app_list_placeholder_text(initial_query.as_str(), tab_label))
        .margin_top(24)
        .margin_bottom(24)
        .css_classes(["muted-text"])
        .build();
    list.set_placeholder(Some(&placeholder));

    let pager = Rc::new(RefCell::new(AppListPager {
        entries: Rc::new(entries.to_vec()),
        haystacks: names,
        matching: Vec::with_capacity(entries.len()),
        materialized: 0,
        more_row: None,
        list: list.clone(),
        mode,
        controller,
        on_toggle,
    }));
    reset_filter_and_render(&pager, initial_query.as_str());

    let clamp = adw::Clamp::builder()
        .child(&list)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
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
        search.connect_search_changed(move |s| {
            let text = s.text();
            placeholder.set_label(&app_list_placeholder_text(text.as_str(), tab_label));
            if let Some(scrolled) = scrolled_weak.upgrade() {
                scrolled.vadjustment().set_value(0.0);
            }
            reset_filter_and_render(&pager, text.as_str());
        });
    }
    scrolled.upcast()
}

#[allow(clippy::too_many_arguments)]
fn populate_app_bin(
    bin: &adw::Bin,
    names: &Rc<RefCell<Option<Rc<Vec<String>>>>>,
    entries: &[AppEntry],
    tab_label: &'static str,
    mode: AppMode,
    controller: Rc<PickerController>,
    on_toggle: OnAppToggle,
    search: &gtk::SearchEntry,
) {
    let haystacks = app_haystacks(entries, mode);
    *names.borrow_mut() = Some(haystacks.clone());
    bin.set_child(Some(&app_list(
        entries, haystacks, tab_label, mode, controller, on_toggle, search,
    )));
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
    let stack = adw::ViewStack::new();
    let dialog = adw::Dialog::builder()
        .title("Choose apps")
        .content_width(520)
        .content_height(640)
        .width_request(280)
        .height_request(240)
        .build();
    let error = FormError::unbound();
    let state = Rc::new(PickerController::new(selected, fixed, error.clone()));
    let installed_names: Rc<RefCell<Option<Rc<Vec<String>>>>> = Rc::default();
    let running_names: Rc<RefCell<Option<Rc<Vec<String>>>>> = Rc::default();
    let debounce = DebounceTimer::new(&dialog, DEBOUNCE);
    let schedule_announce = {
        let (ctx, search, stack, installed_names, running_names, debounce) = (
            ctx.clone(),
            search.clone(),
            stack.clone(),
            installed_names.clone(),
            running_names.clone(),
            debounce,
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
                let (haystacks, tab_label) = match stack.visible_child_name().as_deref() {
                    Some("running") => (running_names.borrow().clone(), "running"),
                    _ => (installed_names.borrow().clone(), "installed"),
                };
                let Some(haystacks) = haystacks else {
                    return;
                };
                let count = count_search_matches(&haystacks, query.as_str());
                let msg = format_search_announcement(count, tab_label);
                ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
            });
        }
    };

    let installed_cached =
        preloaded_running.is_some() || !installed.is_empty() || apps::is_installed_cached();
    let installed_bin = adw::Bin::builder().vexpand(true).build();
    if installed_cached {
        populate_app_bin(
            &installed_bin,
            &installed_names,
            installed,
            "installed",
            mode,
            state.clone(),
            on_toggle.clone(),
            &search,
        );
    } else {
        installed_bin.set_child(Some(&loading_view("Loading installed apps…")));
    }
    let running_bin = adw::Bin::builder().vexpand(true).build();
    if let Some(running) = preloaded_running {
        populate_app_bin(
            &running_bin,
            &running_names,
            running,
            "running",
            mode,
            state.clone(),
            on_toggle.clone(),
            &search,
        );
    } else {
        running_bin.set_child(Some(&loading_view("Loading running apps…")));
    }
    stack.add_titled_with_icon(
        &installed_bin,
        Some("installed"),
        "Installed",
        "view-app-grid-symbolic",
    );
    stack.add_titled_with_icon(
        &running_bin,
        Some("running"),
        "Running",
        "media-playback-start-symbolic",
    );

    if preloaded_running.is_none() {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            // Picker opened before startup preloading finished: load both off the UI thread.
            let scanned_installed = (!installed_cached).then(apps::scan_installed);
            let scanned_running = apps::scan_running();
            let _ = tx.send_blocking((scanned_installed, scanned_running));
        });
        let cached_installed = installed_cached.then(|| installed.to_vec());
        let dialog_weak = dialog.downgrade();
        let installed_weak = installed_bin.downgrade();
        let running_weak = running_bin.downgrade();
        let search_weak = search.downgrade();
        let stack_weak = stack.downgrade();
        let installed_names = installed_names.clone();
        let running_names = running_names.clone();
        let schedule_announce = schedule_announce.clone();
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
                        mode,
                        state.clone(),
                        on_toggle.clone(),
                        &search,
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
                mode,
                state,
                on_toggle,
                &search,
            );
            let visible_tab = stack_weak.upgrade().and_then(|s| s.visible_child_name());
            let is_running_tab = visible_tab.as_deref() == Some("running");
            let visible_just_loaded = is_running_tab || !installed_cached;
            if visible_just_loaded {
                if !search.text().is_empty() {
                    schedule_announce();
                } else {
                    let (count, tab_label) = if is_running_tab {
                        (resolved_running.len(), "running")
                    } else {
                        (resolved_installed.len(), "installed")
                    };
                    let msg = format_apps_loaded_announcement(count, tab_label);
                    ctx_load.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
                }
            }
        });
    }
    {
        let schedule_announce = schedule_announce.clone();
        search.connect_search_changed(move |_| schedule_announce());
    }
    {
        let (search, schedule_announce) = (search.clone(), schedule_announce);
        stack.connect_visible_child_name_notify(move |_| {
            if !search.text().is_empty() {
                schedule_announce();
            }
        });
    }

    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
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
    search_box.append(&search);
    search_box.append(error.widget());
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.add_top_bar(&search_box);
    tv.set_content(Some(&stack));
    dialog.set_child(Some(&tv));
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

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{AppMode, FLATPAK_PREFIX, SNAP_PREFIX};
use gtk::glib;

use super::timers::DebounceTimer;
use super::{DEBOUNCE, loading_view};
use crate::a11y;
use crate::announce::{count_search_matches, format_search_announcement};
use crate::apps::{self, AppEntry};
use crate::util::{FormError, decorative_gicon, glib_escape, present_dialog_with_focus};
use crate::window::Ctx;

type OnAppToggle = Rc<dyn Fn(&AppEntry, bool) -> Result<Vec<String>, String>>;

pub(crate) fn format_apps_loaded_announcement(count: usize, tab_label: &str) -> String {
    match count {
        0 => format!("No {tab_label} apps found"),
        1 => format!("Loaded 1 {tab_label} app"),
        n => format!("Loaded {n} {tab_label} apps"),
    }
}

struct PickerState {
    selected: Vec<String>,
    fixed: Vec<String>,
    checks: Vec<(Vec<String>, glib::WeakRef<gtk::CheckButton>)>,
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
                selected,
                fixed,
                checks: Vec::new(),
            }),
            error,
        }
    }

    fn sync_checks(&self) {
        let updates: Vec<(gtk::CheckButton, bool)> = {
            let mut st = self.state.borrow_mut();
            let mut out = Vec::new();
            let fixed = st.fixed.clone();
            let selected = st.selected.clone();
            st.checks.retain(|(rules, weak)| {
                let Some(check) = weak.upgrade() else {
                    return false;
                };
                let locked = is_entry_matched(rules, &fixed);
                let active = locked || is_entry_matched(rules, &selected);
                if check.is_active() != active {
                    out.push((check, active));
                }
                true
            });
            out
        };
        for (check, active) in updates {
            check.set_active(active);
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

pub(crate) fn is_entry_matched(rules: &[String], target: &[String]) -> bool {
    !rules.is_empty()
        && rules
            .iter()
            .any(|r| target.iter().any(|t| t.eq_ignore_ascii_case(r)))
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

fn app_list(
    entries: &[AppEntry],
    names: Rc<Vec<String>>,
    tab_label: &'static str,
    mode: AppMode,
    controller: Rc<PickerController>,
    on_toggle: OnAppToggle,
    search: &gtk::SearchEntry,
) -> gtk::Widget {
    let linux_allow = cfg!(target_os = "linux") && mode == AppMode::Allow;
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    list.add_css_class("boxed-list");
    for e in entries {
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
        row.add_prefix(&decorative_gicon(
            e.icon().as_ref(),
            "application-x-executable-symbolic",
            32,
        ));
        if let Some(rules) = effective_rules {
            let (checked, locked) = {
                let st = controller.state.borrow();
                let locked = is_entry_matched(&rules, &st.fixed);
                let checked = locked || is_entry_matched(&rules, &st.selected);
                (checked, locked)
            };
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
            controller
                .state
                .borrow_mut()
                .checks
                .push((rules, check.downgrade()));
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
                        controller.state.borrow_mut().selected = updated;
                        controller.sync_checks();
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
        list.append(&row);
    }

    let initial_query = search.text();
    let placeholder = gtk::Label::builder()
        .label(app_list_placeholder_text(initial_query.as_str(), tab_label))
        .margin_top(24)
        .margin_bottom(24)
        .css_classes(["muted-text"])
        .build();
    list.set_placeholder(Some(&placeholder));

    let query = Rc::new(RefCell::new(initial_query.to_lowercase()));
    {
        let (q, names) = (query.clone(), names.clone());
        list.set_filter_func(move |row| {
            let q = q.borrow();
            q.is_empty()
                || names
                    .get(row.index() as usize)
                    .is_some_and(|n| n.contains(q.as_str()))
        });
    }
    {
        let list = list.clone();
        search.connect_search_changed(move |s| {
            let text = s.text();
            placeholder.set_label(&app_list_placeholder_text(text.as_str(), tab_label));
            *query.borrow_mut() = text.to_lowercase();
            list.invalidate_filter();
        });
    }
    let clamp = adw::Clamp::builder()
        .child(&list)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    gtk::ScrolledWindow::builder()
        .child(&clamp)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build()
        .upcast()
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

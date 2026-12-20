use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::AppMode;

use super::{DEBOUNCE, glib_escape, loading_view};
use crate::a11y;
use crate::announce::{count_search_matches, format_search_announcement};
use crate::apps::{self, AppEntry};
use crate::util::{decorative_gicon, decorative_icon, present_dialog_with_focus};
use crate::window::Ctx;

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

fn app_list(
    entries: &[AppEntry],
    names: Rc<Vec<String>>,
    mode: AppMode,
    on_pick: Rc<dyn Fn(&AppEntry)>,
    search: &gtk::SearchEntry,
) -> gtk::Widget {
    let linux_allow = cfg!(target_os = "linux") && mode == AppMode::Allow;
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .valign(gtk::Align::Start)
        .build();
    list.add_css_class("boxed-list");
    for e in entries {
        let (subtitle, compatible) = if linux_allow {
            match &e.allow_path {
                Some(path) => (glib_escape(path), true),
                None => (
                    glib_escape("Requires a root-owned system executable for allow-only mode"),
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
        if compatible {
            row.add_suffix(&decorative_icon("list-add-symbolic"));
            let (e, f) = (e.clone(), on_pick.clone());
            row.connect_activated(move |_| f(&e));
        } else {
            row.set_sensitive(false);
        }
        list.append(&row);
    }
    if entries.is_empty() {
        list.set_placeholder(Some(
            &gtk::Label::builder()
                .label("Nothing here")
                .margin_top(24)
                .margin_bottom(24)
                .css_classes(["muted-text"])
                .build(),
        ));
    }
    let query = Rc::new(RefCell::new(search.text().to_lowercase()));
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
            *query.borrow_mut() = s.text().to_lowercase();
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

fn populate_app_bin(
    bin: &adw::Bin,
    names: &Rc<RefCell<Option<Rc<Vec<String>>>>>,
    entries: &[AppEntry],
    mode: AppMode,
    pick: Rc<dyn Fn(&AppEntry)>,
    search: &gtk::SearchEntry,
) {
    let haystacks = app_haystacks(entries, mode);
    *names.borrow_mut() = Some(haystacks.clone());
    bin.set_child(Some(&app_list(entries, haystacks, mode, pick, search)));
}

pub fn choose_app(
    ctx: &Rc<Ctx>,
    installed: &[AppEntry],
    mode: AppMode,
    on_pick: impl Fn(&AppEntry) + 'static,
) {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search apps")
        .hexpand(true)
        .build();
    a11y::set_label(&search, "Search apps");
    let stack = adw::ViewStack::new();
    let dialog = adw::Dialog::builder()
        .title("Choose an app")
        .content_width(520)
        .content_height(640)
        .build();
    let pick: Rc<dyn Fn(&AppEntry)> = {
        let dialog = dialog.clone();
        Rc::new(move |e: &AppEntry| {
            on_pick(e);
            dialog.close();
        })
    };
    let installed_names: Rc<RefCell<Option<Rc<Vec<String>>>>> = Rc::default();
    let running_names: Rc<RefCell<Option<Rc<Vec<String>>>>> = Rc::default();
    let debounce: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
    let schedule_announce = {
        let (ctx, search, stack, installed_names, running_names, debounce) = (
            ctx.clone(),
            search.clone(),
            stack.clone(),
            installed_names.clone(),
            running_names.clone(),
            debounce.clone(),
        );
        move || {
            if let Some(id) = debounce.borrow_mut().take() {
                id.remove();
            }
            let (ctx, search, stack, installed_names, running_names, debounce_cb) = (
                ctx.clone(),
                search.clone(),
                stack.clone(),
                installed_names.clone(),
                running_names.clone(),
                debounce.clone(),
            );
            let id = gtk::glib::timeout_add_local_once(DEBOUNCE, move || {
                debounce_cb.borrow_mut().take();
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
            *debounce.borrow_mut() = Some(id);
        }
    };

    let installed_cached = !installed.is_empty() || apps::is_installed_cached();
    let installed_bin = adw::Bin::builder().vexpand(true).build();
    if installed_cached {
        populate_app_bin(
            &installed_bin,
            &installed_names,
            installed,
            mode,
            pick.clone(),
            &search,
        );
    } else {
        installed_bin.set_child(Some(&loading_view("Loading installed apps…")));
    }
    let running_bin = adw::Bin::builder()
        .vexpand(true)
        .child(&loading_view("Loading running apps…"))
        .build();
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

    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        // Picker opened before startup preloading finished: load both off the UI thread.
        let scanned_installed = (!installed_cached).then(apps::scan_installed);
        let scanned_running = apps::scan_running();
        let _ = tx.send_blocking((scanned_installed, scanned_running));
    });
    {
        let cached_installed = installed_cached.then(|| installed.to_vec());
        let dialog_weak = dialog.downgrade();
        let installed_weak = installed_bin.downgrade();
        let running_weak = running_bin.downgrade();
        let search_weak = search.downgrade();
        let stack_weak = stack.downgrade();
        let installed_names = installed_names.clone();
        let running_names = running_names.clone();
        let schedule_announce = schedule_announce.clone();
        gtk::glib::spawn_future_local(async move {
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
                        mode,
                        pick.clone(),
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
                mode,
                pick,
                &search,
            );
            if !search.text().is_empty()
                && (!installed_cached
                    || stack_weak
                        .upgrade()
                        .and_then(|s| s.visible_child_name())
                        .as_deref()
                        == Some("running"))
            {
                schedule_announce();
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
    {
        let debounce = debounce.clone();
        dialog.connect_closed(move |_| {
            if let Some(id) = debounce.borrow_mut().take() {
                id.remove();
            }
        });
    }

    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    let search_box = gtk::Box::builder()
        .margin_start(12)
        .margin_end(12)
        .margin_top(6)
        .build();
    search_box.append(&search);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.add_top_bar(&search_box);
    tv.set_content(Some(&stack));
    dialog.set_child(Some(&tv));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&search));
}

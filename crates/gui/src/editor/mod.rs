//! Create / edit a block.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::{AppMode, BlockConfig, COLORS, LockKind, WebsiteMode};
use deepwork_core::protocol::{BlockStatus, UnlockScope};
use gtk::{gio, glib};

use crate::a11y;
use crate::apps::{self, AppEntry};
use crate::dialogs;
use crate::util::{FormError, FormStatus, dot, has_focus_within, icon_button};
use crate::window::{Ctx, EditorReturnTarget};

mod blocking_rules;
mod breaks;
mod draft;
mod filter_lists;
mod lock;
mod save;
mod schedule;

#[cfg(test)]
pub(crate) use blocking_rules::format_import_summary;
use blocking_rules::{PAGE_SIZE, build_app_group, build_website_group, render_apps};
use breaks::build_breaks_group;
use draft::BlockDraft;
use filter_lists::{build_lists_group, render_lists};
use lock::build_lock_group;
pub(crate) use lock::needs_hardcore_confirm;
use save::{build_delete_group, wire_discard_guard, wire_save_button};
use schedule::build_schedule_group;

struct Editor {
    ctx: Rc<Ctx>,
    id: Option<String>,
    draft: RefCell<BlockDraft>,
    sites: gtk::ListBox,
    exceptions: gtk::ListBox,
    apps: gtk::ListBox,
    sites_group: adw::PreferencesGroup,
    exceptions_group: adw::PreferencesGroup,
    apps_group: adw::PreferencesGroup,
    sites_search: gtk::SearchEntry,
    exceptions_search: gtk::SearchEntry,
    sites_limit: Cell<usize>,
    exceptions_limit: Cell<usize>,
    sites_announce_debounce: RefCell<Option<glib::SourceId>>,
    exceptions_announce_debounce: RefCell<Option<glib::SourceId>>,
    add_site: adw::EntryRow,
    import_sites: gtk::Button,
    add_exception: adw::EntryRow,
    add_app: adw::EntryRow,
    password: adw::PasswordEntryRow,
    site_error: FormError,
    site_status: FormStatus,
    exception_error: FormError,
    app_error: FormError,
    choose_app: gtk::Button,
    lists: gtk::ListBox,
    lists_group: adw::PreferencesGroup,
    add_lists: gtk::Button,
    installed: RefCell<Vec<AppEntry>>,
    discard_dialog_open: Cell<bool>,
    importing: Cell<bool>,
    import_cancellable: RefCell<Option<gio::Cancellable>>,
}

impl Editor {
    fn is_dirty(&self) -> bool {
        self.draft.borrow().is_dirty(
            self.add_site.text().as_str(),
            self.add_exception.text().as_str(),
            self.add_app.text().as_str(),
            self.password.text().as_str(),
        )
    }

    pub(super) fn cancel_import(&self) {
        if let Some(cancellable) = self.import_cancellable.borrow_mut().take() {
            cancellable.cancel();
        }
        self.importing.set(false);
    }

    pub(super) fn cancel_search_announcements(&self) {
        if let Some(id) = self.sites_announce_debounce.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.exceptions_announce_debounce.borrow_mut().take() {
            id.remove();
        }
    }
}

struct PreservedDraft {
    config: BlockConfig,
    add_site: String,
    add_exception: String,
    add_app: String,
    password: String,
}

fn group(title: &str, description: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title(title).build();
    if !description.is_empty() {
        g.set_description(Some(description));
    }
    g
}

fn boxed_list() -> gtk::ListBox {
    let l = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .margin_top(12)
        .build();
    l.add_css_class("boxed-list");
    l
}

fn capture_return_target(ctx: &Ctx, existing: Option<&BlockStatus>) -> EditorReturnTarget {
    let focused = gtk::prelude::GtkWindowExt::focus(&ctx.window);
    let row_index = focused
        .as_ref()
        .and_then(|w| {
            let mut cur = Some(w.clone());
            while let Some(node) = cur {
                if let Some(row) = node.downcast_ref::<gtk::ListBoxRow>() {
                    return Some(row.index());
                }
                cur = node.parent();
            }
            None
        })
        .unwrap_or(0);
    EditorReturnTarget {
        block_id: existing.map(|b| b.id.clone()),
        row_index,
        trigger: focused.map(|w| w.downgrade()),
    }
}

fn attach_async_app_refresh(
    page: &adw::NavigationPage,
    ed: &Rc<Editor>,
    rx: async_channel::Receiver<apps::InstalledSnapshot>,
) {
    let page_weak = page.downgrade();
    let ed_weak = Rc::downgrade(ed);
    glib::spawn_future_local(async move {
        let Ok(scanned) = rx.recv().await else {
            return;
        };
        let (Some(_page), Some(ed)) = (page_weak.upgrade(), ed_weak.upgrade()) else {
            return;
        };
        *ed.installed.borrow_mut() = apps::resolve_installed(scanned);
        render_apps(&ed);
        render_lists(&ed);
    });
}

pub fn open(ctx: &Rc<Ctx>, existing: Option<&BlockStatus>) {
    let return_target = capture_return_target(ctx, existing);
    open_with_draft_and_return(
        ctx,
        existing,
        None,
        Some(ctx.current_page()),
        Some(return_target),
        None,
    );
}

/// Open the block editor for a brand-new block pre-filled with `cfg` without
/// saving it to the daemon until the user clicks Create.
pub fn open_draft(ctx: &Rc<Ctx>, cfg: BlockConfig) {
    let return_target = capture_return_target(ctx, None);
    open_inner(
        ctx,
        None,
        cfg,
        None,
        Some(ctx.current_page()),
        Some(return_target),
        None,
    );
}

#[cfg(test)]
pub(crate) fn open_with_return(
    ctx: &Rc<Ctx>,
    existing: Option<&BlockStatus>,
    return_page: Option<String>,
) {
    let return_target = capture_return_target(ctx, existing);
    open_with_draft_and_return(ctx, existing, None, return_page, Some(return_target), None);
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn open_with_pending_apps(
    ctx: &Rc<Ctx>,
    existing: Option<&BlockStatus>,
    pending_apps: async_channel::Receiver<apps::InstalledSnapshot>,
) {
    let return_target = capture_return_target(ctx, existing);
    open_with_draft_and_return(
        ctx,
        existing,
        None,
        Some(ctx.current_page()),
        Some(return_target),
        Some(pending_apps),
    );
}

fn open_with_draft_and_return(
    ctx: &Rc<Ctx>,
    existing: Option<&BlockStatus>,
    preserved: Option<PreservedDraft>,
    return_page: Option<String>,
    return_target: Option<EditorReturnTarget>,
    pending_apps: Option<async_channel::Receiver<apps::InstalledSnapshot>>,
) {
    let original = existing.map(|b| b.config.clone()).unwrap_or_default();
    open_inner(
        ctx,
        existing,
        original,
        preserved,
        return_page,
        return_target,
        pending_apps,
    );
}

fn open_inner(
    ctx: &Rc<Ctx>,
    existing: Option<&BlockStatus>,
    original: BlockConfig,
    preserved: Option<PreservedDraft>,
    return_page: Option<String>,
    return_target: Option<EditorReturnTarget>,
    pending_apps: Option<async_channel::Receiver<apps::InstalledSnapshot>>,
) {
    let cfg = preserved
        .as_ref()
        .map(|p| p.config.clone())
        .unwrap_or_else(|| original.clone());
    let locked = existing.is_some_and(|b| b.settings_locked);
    let has_password = existing.is_some_and(|b| b.has_password);
    let add_site = adw::EntryRow::builder()
        .title("Add website, e.g. reddit.com")
        .show_apply_button(true)
        .build();
    let sites_search = gtk::SearchEntry::builder()
        .placeholder_text("Search websites")
        .hexpand(true)
        .margin_top(12)
        .build();
    let exceptions_search = gtk::SearchEntry::builder()
        .placeholder_text("Search website exceptions")
        .hexpand(true)
        .margin_top(12)
        .build();
    let add_exception = adw::EntryRow::builder()
        .title("Add exception, e.g. linkedin.com")
        .show_apply_button(true)
        .build();
    let add_app = adw::EntryRow::builder().show_apply_button(true).build();
    let password = adw::PasswordEntryRow::builder()
        .title(if has_password {
            "New password (leave empty to keep)"
        } else {
            "Password"
        })
        .build();
    if let Some(p) = &preserved {
        add_site.set_text(&p.add_site);
        add_exception.set_text(&p.add_exception);
        add_app.set_text(&p.add_app);
        password.set_text(&p.password);
    }
    let import_sites = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .label("Import…")
                .icon_name("document-open-symbolic")
                .build(),
        )
        .tooltip_text("Import websites from a text, hosts or adblock list")
        .build();
    let site_error = FormError::new(&add_site);
    let site_status = FormStatus::new();
    site_status.set_dismiss_focus_fallback(&import_sites);
    let exception_error = FormError::new(&add_exception);
    let app_error = FormError::new(&add_app);
    let (initial_installed, needs_app_scan) = if pending_apps.is_some() {
        (Vec::new(), false)
    } else {
        let cached_apps = apps::cached_installed();
        let needs_scan = cached_apps.is_none();
        (
            cached_apps.map(apps::resolve_installed).unwrap_or_default(),
            needs_scan,
        )
    };
    let ed = Rc::new(Editor {
        ctx: ctx.clone(),
        id: existing.map(|b| b.id.clone()),
        draft: RefCell::new(BlockDraft::from_baseline(
            original.clone(),
            cfg.clone(),
            locked,
        )),
        sites: boxed_list(),
        exceptions: boxed_list(),
        apps: boxed_list(),
        lists: boxed_list(),
        lists_group: group(
            "Filter lists",
            "Ready-made collections of websites and apps, kept up to date with DeepWork.",
        ),
        sites_group: group(
            "Websites",
            "Blocked in every browser. Subdomains are included.",
        ),
        exceptions_group: group(
            "Website exceptions",
            "Domains excluded from this block's filter lists. Subdomains are included; \
             hardcore blocks still block VPNs.",
        ),
        apps_group: group("Applications", ""),
        sites_search,
        exceptions_search,
        sites_limit: Cell::new(PAGE_SIZE),
        exceptions_limit: Cell::new(PAGE_SIZE),
        sites_announce_debounce: RefCell::new(None),
        exceptions_announce_debounce: RefCell::new(None),
        add_site,
        import_sites,
        add_exception,
        add_app,
        password,
        site_error,
        site_status,
        exception_error,
        app_error,
        choose_app: gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .label("Choose app")
                    .icon_name("view-app-grid-symbolic")
                    .build(),
            )
            .build(),
        add_lists: gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .label("Add lists")
                    .icon_name("view-list-symbolic")
                    .build(),
            )
            .build(),
        installed: RefCell::new(initial_installed),
        discard_dialog_open: Cell::new(false),
        importing: Cell::new(false),
        import_cancellable: RefCell::new(None),
    });
    // Features the service can't provide on this OS.
    let caps = ctx.store.capabilities();
    for (group, ok, what) in [
        (
            &ed.sites_group,
            caps.websites || caps.website_allowlist,
            "Blocking websites",
        ),
        (&ed.exceptions_group, caps.websites, "Website exceptions"),
        (&ed.apps_group, caps.apps, "Blocking applications"),
    ] {
        if !ok {
            group.set_description(Some(&format!("{what} isn't available on {} yet.", caps.os)));
            group.set_sensitive(false);
        }
    }

    let page_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let locked_hint = match (cfg.website_mode, cfg.app_mode) {
        (WebsiteMode::Block, AppMode::Block) => {
            "You can add lists, websites, apps and times, but not remove anything."
        }
        (WebsiteMode::Block, AppMode::Allow) => {
            "You can add lists, websites and times, or remove allowed apps, but not weaken the block."
        }
        (WebsiteMode::Allow, AppMode::Block) => {
            "You can add lists, apps and times, or remove allowed websites, but not weaken the block."
        }
        (WebsiteMode::Allow, AppMode::Allow) => {
            "You can add lists and times, or remove allowed websites or apps, but not weaken the block."
        }
    };
    let banner = adw::Banner::new(&match existing {
        Some(b) if b.settings_locked && !b.active && b.protected => format!(
            "Protected until {}. {locked_hint}",
            format_time(b.config.protect_until)
        ),
        _ => format!("This block is locked. {locked_hint}"),
    });
    banner.set_revealed(locked);
    if let Some(b) = existing.filter(|b| {
        b.settings_locked
            && matches!(
                b.config.lock,
                LockKind::Random | LockKind::Password | LockKind::Cooldown
            )
    }) {
        banner.set_button_label(Some("Unlock…"));
        let (ctx, b, ed_unlock) = (ctx.clone(), b.clone(), ed.clone());
        banner.connect_button_clicked(move |_| {
            let ctx2 = ctx.clone();
            let id = b.id.clone();
            let ed2 = ed_unlock.clone();
            // Reopen the editor so it reflects the unlocked state while keeping
            // unsaved edits and the original return page.
            let reopen: Rc<dyn Fn()> = Rc::new(move || {
                let preserved = PreservedDraft {
                    config: ed2.draft.borrow().config.clone(),
                    add_site: ed2.add_site.text().to_string(),
                    add_exception: ed2.add_exception.text().to_string(),
                    add_app: ed2.add_app.text().to_string(),
                    password: ed2.password.text().to_string(),
                };
                let return_page = ctx2.take_editor_return_page();
                let return_target = ctx2.take_editor_return_target();
                ctx2.blocks_nav.pop();
                if let Some(fresh) = ctx2.store.block(&id) {
                    open_with_draft_and_return(
                        &ctx2,
                        Some(&fresh),
                        Some(preserved),
                        return_page,
                        return_target,
                        None,
                    );
                } else if let Some(target) = return_page
                    && target != ctx2.current_page()
                {
                    ctx2.go(&target);
                }
            });
            dialogs::unlock_then(&ctx, &b, UnlockScope::Settings, reopen);
        });
    }
    page_box.append(&banner);
    let prefs = adw::PreferencesPage::new();
    prefs.set_vexpand(true);
    page_box.append(&prefs);

    // ------------------------------------------------------------- general
    let general = group("", "");
    let name = adw::EntryRow::builder()
        .title("Name")
        .text(&cfg.name)
        .build();
    {
        let ed = ed.clone();
        name.connect_changed(move |e| ed.draft.borrow_mut().config.name = e.text().to_string());
    }
    general.add(&name);
    let color_row = adw::ActionRow::builder().title("Color").build();
    let colors = a11y::radio_group(4, &color_row);
    colors.set_valign(gtk::Align::Center);
    colors.set_align(1.0);
    a11y::set_label(colors.upcast_ref::<gtk::Widget>(), "Color");
    let mut first: Option<gtk::ToggleButton> = None;
    for c in COLORS {
        let b = a11y::radio_toggle(&dot(c), &format!("Color: {c}"));
        b.add_css_class("color-choice");
        if let Some(f) = &first {
            b.set_group(Some(f));
        } else {
            first = Some(b.clone());
        }
        b.set_active(cfg.color == *c);
        let (ed, c) = (ed.clone(), c.to_string());
        b.connect_toggled(move |b| {
            if b.is_active() {
                ed.draft.borrow_mut().config.color = c.clone();
            }
        });
        colors.append(&b);
    }
    color_row.add_suffix(&colors);
    general.add(&color_row);
    prefs.add(&general);

    build_lists_group(&ed);
    prefs.add(&ed.lists_group);

    build_website_group(&ed, &caps);
    prefs.add(&ed.sites_group);
    prefs.add(&ed.exceptions_group);
    build_app_group(&ed, &caps);
    prefs.add(&ed.apps_group);

    let (sched_group, sched_hint) = build_schedule_group(&ed);
    prefs.add(&sched_group);

    let (lock_group, password_error) = build_lock_group(&ed, &caps, &sched_hint);
    prefs.add(&lock_group);

    prefs.add(&build_breaks_group(&ed));

    if existing.is_some() {
        prefs.add(&build_delete_group(&ed));
    }

    render_lists(&ed);

    // ------------------------------------------------------------- header + save
    let save = gtk::Button::builder()
        .label(if existing.is_some() { "Save" } else { "Create" })
        .build();
    save.add_css_class("suggested-action");
    let header = adw::HeaderBar::new();
    header.set_show_back_button(false);
    let back_btn = icon_button("go-previous-symbolic", "Back");
    header.pack_start(&back_btn);
    header.pack_end(&save);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&page_box));
    let title = if existing.is_some() {
        cfg.name.clone()
    } else {
        "New block".into()
    };
    let page = adw::NavigationPage::builder()
        .title(&title)
        .child(&tv)
        .can_pop(false)
        .build();
    {
        let ed_cancel = Rc::downgrade(&ed);
        page.connect_hidden(move |_| {
            if let Some(ed) = ed_cancel.upgrade() {
                ed.cancel_import();
                ed.cancel_search_announcements();
            }
        });
    }
    {
        let ed_cancel = Rc::downgrade(&ed);
        page.connect_destroy(move |_| {
            if let Some(ed) = ed_cancel.upgrade() {
                ed.cancel_import();
                ed.cancel_search_announcements();
            }
        });
    }

    wire_discard_guard(&ed, &page, &back_btn, &prefs, &name);
    wire_save_button(&ed, &page, &save, password_error, has_password);

    ctx.set_editor_return_page(return_page);
    ctx.set_editor_return_target(return_target);
    ctx.go("blocks");
    ctx.blocks_nav.push(&page);
    let _ = name.grab_focus();
    let name_weak = name.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(name) = name_weak.upgrade()
            && name.is_visible()
            && name.is_sensitive()
            && name.is_mapped()
            && !has_focus_within(&name)
        {
            let _ = name.grab_focus();
        }
    });

    if let Some(rx) = pending_apps {
        attach_async_app_refresh(&page, &ed, rx);
    } else if needs_app_scan {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(apps::scan_installed());
        });
        attach_async_app_refresh(&page, &ed, rx);
    }
}

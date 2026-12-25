//! Create / edit a block.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{BlockConfig, least_used_color};
use deepwork_core::protocol::BlockStatus;
use gtk::{gio, glib};

use crate::apps::{self, AppEntry};
use crate::prefs::{self, HookSet};
use crate::util::{FormError, FormStatus, has_focus_within, wire_search_escape};
use crate::window::{Ctx, EditorReturnTarget, EditorTarget};

mod banner;
mod blocking_rules;
mod breaks;
mod draft;
mod filter_lists;
mod general;
mod hooks;
mod lock;
mod save;
mod schedule;
mod usage_limit;

use banner::build_locked_banner;
#[cfg(test)]
pub(crate) use blocking_rules::format_import_summary;
use blocking_rules::{
    PAGE_SIZE, build_app_group, build_url_pattern_group, build_website_group,
    build_window_title_group, render_apps,
};
use breaks::build_breaks_group;
use draft::BlockDraft;
use filter_lists::{build_lists_group, render_lists};
use general::{build_block_page_group, build_general_group};
use hooks::build_hooks_group;
use lock::build_lock_group;
pub(crate) use lock::needs_hardcore_confirm;
use save::{build_actions_group, build_editor_page};
use schedule::build_schedule_group;
use usage_limit::{UsageLimitControls, build_usage_limit_group, refresh_usage_limit};

struct Editor {
    ctx: Rc<Ctx>,
    id: Option<String>,
    draft: RefCell<BlockDraft>,
    original_hooks: HookSet,
    hooks: RefCell<HookSet>,
    sites: gtk::ListBox,
    exceptions: gtk::ListBox,
    url_patterns: gtk::ListBox,
    url_pattern_exceptions: gtk::ListBox,
    apps: gtk::ListBox,
    window_titles: gtk::ListBox,
    sites_group: adw::PreferencesGroup,
    exceptions_group: adw::PreferencesGroup,
    url_patterns_group: adw::PreferencesGroup,
    apps_group: adw::PreferencesGroup,
    window_titles_group: adw::PreferencesGroup,
    sites_search: gtk::SearchEntry,
    exceptions_search: gtk::SearchEntry,
    sites_limit: Cell<usize>,
    exceptions_limit: Cell<usize>,
    sites_announce_debounce: RefCell<Option<glib::SourceId>>,
    exceptions_announce_debounce: RefCell<Option<glib::SourceId>>,
    add_site: adw::EntryRow,
    import_sites: gtk::Button,
    add_exception: adw::EntryRow,
    add_url_pattern: adw::EntryRow,
    add_url_pattern_exception: adw::EntryRow,
    add_app: adw::EntryRow,
    add_window_title: adw::EntryRow,
    password: adw::PasswordEntryRow,
    site_error: FormError,
    site_status: FormStatus,
    exception_error: FormError,
    url_pattern_error: FormError,
    url_pattern_exception_error: FormError,
    app_error: FormError,
    window_title_error: FormError,
    choose_app: gtk::Button,
    lists: gtk::ListBox,
    lists_group: adw::PreferencesGroup,
    add_lists: gtk::Button,
    installed: RefCell<Vec<AppEntry>>,
    installed_index: RefCell<apps::AppRuleIndex>,
    discard_dialog_open: Cell<bool>,
    importing: Cell<bool>,
    import_cancellable: RefCell<Option<gio::Cancellable>>,
    usage_limit: UsageLimitControls,
}

impl Editor {
    fn new(
        ctx: &Rc<Ctx>,
        existing: Option<&BlockStatus>,
        original: BlockConfig,
        cfg: &BlockConfig,
        preserved: Option<&PreservedDraft>,
        has_pending_apps: bool,
    ) -> (Rc<Self>, bool) {
        let locked = existing.is_some_and(|b| b.settings_locked);
        let has_password = existing.is_some_and(|b| b.has_password);
        let add_site = adw::EntryRow::builder()
            .title("Add website or URL path, e.g. reddit.com or youtube.com/shorts")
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
        wire_search_escape(&sites_search, || {});
        wire_search_escape(&exceptions_search, || {});
        let add_exception = adw::EntryRow::builder()
            .title("Add exception or path, e.g. youtube.com/@mitocw")
            .show_apply_button(true)
            .build();
        let add_url_pattern = adw::EntryRow::builder()
            .title("Add pattern, e.g. /reddit\\.com\\/r\\/news/ or *gambling*")
            .show_apply_button(true)
            .build();
        let add_url_pattern_exception = adw::EntryRow::builder()
            .title("Add URL pattern exception, e.g. /youtube\\.com\\/watch\\?v=edu/")
            .show_apply_button(true)
            .build();
        let add_app = adw::EntryRow::builder().show_apply_button(true).build();
        let add_window_title = adw::EntryRow::builder()
            .title("Add keyword or wildcard pattern, e.g. YouTube or sports*")
            .show_apply_button(true)
            .build();
        let password = adw::PasswordEntryRow::builder()
            .title(if has_password {
                "New password (leave empty to keep)"
            } else {
                "Password"
            })
            .build();
        if let Some(p) = preserved {
            add_site.set_text(&p.add_site);
            add_exception.set_text(&p.add_exception);
            add_app.set_text(&p.add_app);
            add_window_title.set_text(&p.add_window_title);
            password.set_text(&p.password);
        }
        let import_sites = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .child(
                &adw::ButtonContent::builder()
                    .label("Import…")
                    .icon_name("document-open-symbolic")
                    .build(),
            )
            .tooltip_text(
                "Import websites from a text, hosts, adblock, Cold Turkey (.ctb), or LeechBlock file",
            )
            .build();
        let site_error = FormError::new(&add_site);
        let site_status = FormStatus::new();
        site_status.set_dismiss_focus_fallback(&import_sites);
        let exception_error = FormError::new(&add_exception);
        let url_pattern_error = FormError::new(&add_url_pattern);
        let url_pattern_exception_error = FormError::new(&add_url_pattern_exception);
        let app_error = FormError::new(&add_app);
        let window_title_error = FormError::new(&add_window_title);
        let (initial_installed, needs_app_scan) = if has_pending_apps {
            (Vec::new(), false)
        } else {
            let cached_apps = apps::cached_installed();
            let needs_scan = cached_apps.is_none();
            (
                cached_apps.map(apps::resolve_installed).unwrap_or_default(),
                needs_scan,
            )
        };
        let original_hooks = existing
            .map(|b| prefs::load_block_hooks(&b.id))
            .unwrap_or_default();
        let initial_hooks = preserved
            .map(|p| p.hooks.clone())
            .unwrap_or_else(|| original_hooks.clone());
        let ed = Rc::new(Self {
            ctx: ctx.clone(),
            id: existing.map(|b| b.id.clone()),
            draft: RefCell::new(BlockDraft::from_baseline(original, cfg.clone(), locked)),
            original_hooks,
            hooks: RefCell::new(initial_hooks),
            sites: boxed_list("Blocked websites"),
            exceptions: boxed_list("Website exceptions"),
            url_patterns: boxed_list("URL patterns"),
            url_pattern_exceptions: boxed_list("URL pattern exceptions"),
            apps: boxed_list("Applications"),
            window_titles: boxed_list("Window titles"),
            lists: boxed_list("Filter lists"),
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
                "Left open even if a list or website above would block them. Subdomains are \
                 included.",
            ),
            url_patterns_group: group(
                "URL patterns (extension)",
                "Block addresses that match a regular expression (/pattern/), and websites with a \
                 keyword in their name (*keyword*). Needs the DeepWork browser extension.",
            ),
            apps_group: group("Applications", ""),
            window_titles_group: group("Window titles", ""),
            sites_search,
            exceptions_search,
            sites_limit: Cell::new(PAGE_SIZE),
            exceptions_limit: Cell::new(PAGE_SIZE),
            sites_announce_debounce: RefCell::new(None),
            exceptions_announce_debounce: RefCell::new(None),
            add_site,
            import_sites,
            add_exception,
            add_url_pattern,
            add_url_pattern_exception,
            add_app,
            add_window_title,
            password,
            site_error,
            site_status,
            exception_error,
            url_pattern_error,
            url_pattern_exception_error,
            app_error,
            window_title_error,
            choose_app: gtk::Button::builder()
                .valign(gtk::Align::Center)
                .child(
                    &adw::ButtonContent::builder()
                        .label("Choose apps")
                        .icon_name("view-app-grid-symbolic")
                        .build(),
                )
                .build(),
            add_lists: gtk::Button::builder()
                .valign(gtk::Align::Center)
                .child(
                    &adw::ButtonContent::builder()
                        .label("Add lists")
                        .icon_name("dw-list-symbolic")
                        .build(),
                )
                .build(),
            installed_index: RefCell::new(apps::AppRuleIndex::build(&initial_installed)),
            installed: RefCell::new(initial_installed),
            discard_dialog_open: Cell::new(false),
            importing: Cell::new(false),
            import_cancellable: RefCell::new(None),
            usage_limit: UsageLimitControls::new(cfg, &ctx.store.capabilities()),
        });
        (ed, needs_app_scan)
    }

    fn is_dirty(&self) -> bool {
        let draft = self.draft.borrow();
        let pending_exception = if draft.should_show_exceptions() {
            self.add_exception.text()
        } else {
            glib::GString::from("")
        };
        let pending_window_title = if self.add_window_title.is_sensitive() {
            self.add_window_title.text()
        } else {
            glib::GString::from("")
        };
        draft.is_dirty(
            self.add_site.text().as_str(),
            pending_exception.as_str(),
            self.add_app.text().as_str(),
            pending_window_title.as_str(),
            self.password.text().as_str(),
        ) || !self.add_url_pattern.text().trim().is_empty()
            || !self.add_url_pattern_exception.text().trim().is_empty()
            || self.hooks.borrow().normalized() != self.original_hooks.normalized()
    }

    pub(super) fn set_installed(&self, installed: Vec<AppEntry>) {
        let index = apps::AppRuleIndex::build(&installed);
        *self.installed.borrow_mut() = installed;
        *self.installed_index.borrow_mut() = index;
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

    pub(super) fn refresh_usage_limit(&self) {
        refresh_usage_limit(self);
    }
}

struct PreservedDraft {
    config: BlockConfig,
    hooks: HookSet,
    add_site: String,
    add_exception: String,
    add_app: String,
    add_window_title: String,
    password: String,
}

fn group(title: &str, description: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title(title).build();
    if !description.is_empty() {
        g.set_description(Some(description));
    }
    g
}

/// `name` is for screen readers.
fn boxed_list(name: &str) -> gtk::ListBox {
    let l = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .overflow(gtk::Overflow::Hidden)
        .margin_top(12)
        .build();
    crate::a11y::set_label(&l, name);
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
        ed.set_installed(apps::resolve_installed(scanned));
        render_apps(&ed);
        render_lists(&ed);
    });
}

fn replace_or_open(
    ctx: &Rc<Ctx>,
    existing: Option<&BlockStatus>,
    open_fn: impl Fn(&Rc<Ctx>, Option<EditorReturnTarget>) + 'static,
) {
    let existing_is_some = existing.is_some();
    let invoked_target = capture_return_target(ctx, existing);
    if !ctx.has_active_editor() {
        open_fn(ctx, Some(invoked_target));
        return;
    }
    let ctx_replace = ctx.clone();
    ctx.confirm_discard_editor(Rc::new(move || {
        // Clear return target before popping so `blocks_nav.connect_popped`
        // does not consume it mid-replacement.
        let prev_return_target = ctx_replace.take_editor_return_target();
        ctx_replace.blocks_nav.pop_to_tag("list");
        let return_target = if existing_is_some {
            Some(invoked_target.clone())
        } else {
            prev_return_target.or_else(|| Some(invoked_target.clone()))
        };
        open_fn(&ctx_replace, return_target);
    }));
}

pub fn open(ctx: &Rc<Ctx>, existing: Option<&BlockStatus>) {
    let requested_target = existing
        .map(|b| EditorTarget::Block(b.id.clone()))
        .unwrap_or(EditorTarget::New);
    let reuse_active = match (&requested_target, ctx.active_editor_target()) {
        (EditorTarget::Block(id), Some(EditorTarget::Block(active_id))) => *id == active_id,
        (EditorTarget::New, Some(EditorTarget::New)) => !ctx.has_unsaved_editor_changes(),
        _ => false,
    };
    if reuse_active {
        ctx.focus_active_editor();
        return;
    }

    let existing_owned = existing.cloned();
    replace_or_open(ctx, existing, move |ctx, return_target| {
        let fresh = existing_owned
            .as_ref()
            .map(|b| ctx.store.block(&b.id).unwrap_or_else(|| b.clone()));
        open_with_draft_and_return(ctx, fresh.as_ref(), None, return_target, None);
    });
}

struct OpenRequest<'a> {
    existing: Option<&'a BlockStatus>,
    original: BlockConfig,
    preserved: Option<PreservedDraft>,
    target: EditorTarget,
    return_target: Option<EditorReturnTarget>,
    pending_apps: Option<async_channel::Receiver<apps::InstalledSnapshot>>,
}

/// Open the block editor for a brand-new block pre-filled with `cfg` without
/// saving it to the daemon until the user clicks Create.
pub fn open_draft(ctx: &Rc<Ctx>, cfg: BlockConfig) {
    replace_or_open(ctx, None, move |ctx, return_target| {
        open_inner(
            ctx,
            OpenRequest {
                existing: None,
                original: cfg.clone(),
                preserved: None,
                target: EditorTarget::Draft,
                return_target,
                pending_apps: None,
            },
        );
    });
}

pub(super) fn open_duplicate_with_return(
    ctx: &Rc<Ctx>,
    source: &BlockConfig,
    return_target: Option<EditorReturnTarget>,
) {
    let status = ctx.store.status();
    let existing_names = status
        .iter()
        .flat_map(|s| s.blocks.iter().map(|b| b.config.name.as_str()));
    let cfg = source.duplicate(existing_names);
    open_inner(
        ctx,
        OpenRequest {
            existing: None,
            original: cfg,
            preserved: None,
            target: EditorTarget::Draft,
            return_target,
            pending_apps: None,
        },
    );
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn open_with_pending_apps(
    ctx: &Rc<Ctx>,
    existing: Option<&BlockStatus>,
    pending_apps: async_channel::Receiver<apps::InstalledSnapshot>,
) {
    let return_target = capture_return_target(ctx, existing);
    open_with_draft_and_return(ctx, existing, None, Some(return_target), Some(pending_apps));
}

fn open_with_draft_and_return(
    ctx: &Rc<Ctx>,
    existing: Option<&BlockStatus>,
    preserved: Option<PreservedDraft>,
    return_target: Option<EditorReturnTarget>,
    pending_apps: Option<async_channel::Receiver<apps::InstalledSnapshot>>,
) {
    let original = existing.map_or_else(
        || BlockConfig {
            color: ctx.store.status().map_or_else(
                || BlockConfig::default().color,
                |s| least_used_color(s.blocks.iter().map(|b| b.config.color.as_str())).into(),
            ),
            ..BlockConfig::default()
        },
        |b| b.config.clone(),
    );
    let target = existing
        .map(|b| EditorTarget::Block(b.id.clone()))
        .unwrap_or(EditorTarget::New);
    open_inner(
        ctx,
        OpenRequest {
            existing,
            original,
            preserved,
            target,
            return_target,
            pending_apps,
        },
    );
}

fn open_inner(ctx: &Rc<Ctx>, req: OpenRequest<'_>) {
    let OpenRequest {
        existing,
        original,
        preserved,
        target,
        return_target,
        pending_apps,
    } = req;
    let cfg = preserved
        .as_ref()
        .map(|p| p.config.clone())
        .unwrap_or_else(|| original.clone());
    let locked = existing.is_some_and(|b| b.settings_locked);
    let has_password = existing.is_some_and(|b| b.has_password);
    let (ed, needs_app_scan) = Editor::new(
        ctx,
        existing,
        original,
        &cfg,
        preserved.as_ref(),
        pending_apps.is_some(),
    );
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
    page_box.append(&build_locked_banner(&ed, existing, &cfg, locked));
    let prefs = adw::PreferencesPage::new();
    prefs.set_vexpand(true);
    page_box.append(&prefs);

    let (general, name) = build_general_group(&ed, &cfg);
    prefs.add(&general);

    build_lists_group(&ed);
    prefs.add(&ed.lists_group);

    build_website_group(&ed, &caps);
    prefs.add(&ed.sites_group);
    prefs.add(&ed.exceptions_group);
    build_app_group(&ed, &caps);
    prefs.add(&ed.apps_group);
    build_url_pattern_group(&ed);
    prefs.add(&ed.url_patterns_group);
    build_window_title_group(&ed, &caps);
    prefs.add(&ed.window_titles_group);

    let (sched_group, sched_hint) = build_schedule_group(&ed);
    prefs.add(&sched_group);

    prefs.add(&build_usage_limit_group(&ed));

    let (lock_group, password_error) = build_lock_group(&ed, &caps, &sched_hint);
    prefs.add(&lock_group);

    prefs.add(&build_breaks_group(&ed));

    let block_page = build_block_page_group(&ed, &cfg);
    prefs.add(&block_page.group);
    prefs.add(&build_hooks_group(&ed));

    if existing.is_some() {
        prefs.add(&build_actions_group(&ed));
    }

    render_lists(&ed);

    let page = build_editor_page(
        &ed,
        &page_box,
        &prefs,
        &name,
        password_error,
        has_password,
        block_page,
    );

    let focus_editor: Rc<dyn Fn()> = {
        let name = name.clone();
        Rc::new(move || {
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
        })
    };

    ctx.set_editor_return_target(return_target);
    ctx.set_active_editor(&page, target, focus_editor.clone());
    if ctx.current_page() != "focus" {
        ctx.go("focus");
    }
    ctx.blocks_nav.push(&page);
    focus_editor();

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
